use super::*;
use crate::api::{ChatRequestParams, http_client_builder, stream_parent};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

const GUARD: Duration = Duration::from_secs(3);
const SSE: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";

fn client() -> reqwest::Client {
    http_client_builder().no_proxy().build().unwrap()
}

async fn accept(listener: &TcpListener) -> (TcpStream, String, Value) {
    timeout(GUARD, async {
        let mut stream = BufReader::new(listener.accept().await.unwrap().0);
        let mut headers = String::new();
        loop {
            assert_ne!(stream.read_line(&mut headers).await.unwrap(), 0);
            if headers.ends_with("\r\n\r\n") {
                break;
            }
        }
        let headers = headers.to_ascii_lowercase();
        assert!(headers.starts_with("post /v1/chat/completions "));
        assert!(headers.contains("authorization: bearer fixture\r\n"));
        assert!(headers.contains("x-prompt-cache-key: parent\r\n"));
        let length = headers
            .lines()
            .find_map(|line| line.strip_prefix("content-length: "))
            .unwrap();
        let mut body = vec![0; length.parse().unwrap()];
        stream.read_exact(&mut body).await.unwrap();
        (
            stream.into_inner(),
            headers,
            serde_json::from_slice(&body).unwrap(),
        )
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn prediction_replays_successful_retry_with_new_lineage_and_collects_usage_trailer() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let params = ChatRequestParams {
        api_key: "fixture".into(),
        base_url: format!("http://{}/v1", listener.local_addr().unwrap()),
        model: "prediction-fixture".into(),
        messages: vec![],
        system_prompt: "instructions".into(),
        temperature: 0.2,
        reasoning_effort: "high".into(),
        stream_include_usage: true,
        timeout_ms: 10_000,
        tools: Some(vec![
            json!({"type":"function","function":{"name":"read_file"}}),
        ]),
        tool_choice: None,
        protocol: ApiProtocol::ChatCompletions,
        chatgpt_auth: None,
        cache_key: None,
        codex_turn_state: None,
    };
    let (tx, mut events) = tokio::sync::mpsc::channel(4);
    let (snapshot, mut rx) = oneshot::channel();
    let parent = tokio::spawn(stream_parent(
        client(),
        params,
        Default::default(),
        tx,
        "parent".into(),
        snapshot,
    ));
    let (mut first, _, body) = accept(&listener).await;
    assert_eq!(body["reasoning_effort"], "high");
    first.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\nUnknown parameter: reasoning_effort").await.unwrap();
    drop(first);
    let (mut second, headers, effective) = accept(&listener).await;
    assert!(headers.contains("x-session-id: parent\r\n"));
    assert_eq!(effective["prompt_cache_key"], "parent");
    assert!(effective.get("reasoning_effort").is_none());
    second.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"choices\":[{\"message\":{\"content\":\"answer\"}}]}").await.unwrap();
    drop(second);
    assert!(matches!(
        timeout(GUARD, events.recv()).await.unwrap(),
        Some(StreamEvent::Delta(_))
    ));
    assert!(matches!(
        timeout(GUARD, events.recv()).await.unwrap(),
        Some(StreamEvent::Done)
    ));
    let prefix = rx.try_recv().unwrap();
    parent.await.unwrap();
    let (_cancel, cancel_rx) = oneshot::channel();
    let task = tokio::spawn(run_ephemeral_turn(
        client(),
        prefix,
        "answer".into(),
        "predict".into(),
        10_000,
        cancel_rx,
    ));
    let (mut side, headers, mut payload) = accept(&listener).await;
    assert!(headers.contains("x-session-id: parent:side:"));
    let messages = payload["messages"].as_array_mut().unwrap();
    let prompt = messages.pop().unwrap();
    assert_eq!(prompt["role"], "user");
    assert!(
        prompt["content"]
            .as_str()
            .unwrap()
            .starts_with("predict\nDo not call")
    );
    assert_eq!(
        messages.pop().unwrap(),
        json!({"role":"assistant","content":"answer"})
    );
    assert_eq!(payload, effective);
    side.write_all(SSE.as_bytes()).await.unwrap();
    side.write_all(br#"data: {"choices":[{"delta":{"reasoning":"private","content":"<think>private</think>Try "}}]}

data: {"choices":[{"delta":{"content":"again"},"finish_reason":"stop"}]}

data: {"choices":[],"usage":{"total_tokens":53}}

data: [DONE]

"#).await.unwrap();
    let result = timeout(GUARD, task).await.unwrap().unwrap();
    assert_eq!(result.stop_reason, "stop");
    assert_eq!(result.reply, "Try again");
    assert_eq!(result.usage.unwrap().total_tokens, Some(53));
    assert!(result.ttft.is_some_and(|ms| ms <= result.duration));
}

fn prefix(url: String, effort: &str) -> PredictionPrefix {
    let base_url = url
        .strip_suffix("/chat/completions")
        .unwrap_or(&url)
        .to_string();
    PredictionPrefix {
        url,
        base_url,
        api_key: "fixture".into(),
        cache_key: "parent".into(),
        turn_state: None,
        parent_reasoning: Vec::new(),
        payload: json!({"model":"fixture", "reasoning_effort":effort, "messages":[], "stream":true}),
        protocol: ApiProtocol::ChatCompletions,
    }
}

#[tokio::test]
async fn prediction_rejects_even_valid_tool_calls_and_preserves_request_wide_effort() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let (_cancel, rx) = oneshot::channel();
    let task = tokio::spawn(run_ephemeral_turn(
        client(),
        prefix(url, "high"),
        "done".into(),
        "predict".into(),
        10_000,
        rx,
    ));
    let (mut side, _, payload) = accept(&listener).await;
    assert_eq!(payload["reasoning_effort"], "high");
    assert!(payload.get("max_tokens").is_none());
    side.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n",
    )
    .await
    .unwrap();
    side.write_all(br#"{"choices":[{"message":{"content":"suggestion","tool_calls":[{"function":{"name":"run","arguments":"{}"}}]},"finish_reason":"tool_calls"}],"usage":{"total_tokens":7}}"#).await.unwrap();
    drop(side);
    let result = timeout(GUARD, task).await.unwrap().unwrap();
    assert_eq!(result.stop_reason, "tool_calls");
    assert!(result.reply.is_empty());
    assert_eq!(result.usage.unwrap().total_tokens, Some(7));
}

#[tokio::test]
async fn prediction_cancellation_and_timeout_close_unfinished_streams() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    for reason in ["cancelled", "timeout"] {
        let url = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        );
        let (cancel, rx) = oneshot::channel();
        let task = tokio::spawn(run_ephemeral_turn(
            client(),
            prefix(url, "none"),
            "done".into(),
            "predict".into(),
            10_000,
            rx,
        ));
        let (mut side, _, payload) = accept(&listener).await;
        assert_eq!(payload["max_tokens"], 4096);
        side.write_all(SSE.as_bytes()).await.unwrap();
        if reason == "cancelled" {
            cancel.send(()).unwrap();
        } else {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(11)).await;
            tokio::time::resume();
        }
        let result = timeout(GUARD, task).await.unwrap().unwrap();
        assert_eq!(result.stop_reason, reason);
        assert!(result.reply.is_empty());
        let read = timeout(GUARD, side.read(&mut [0])).await.unwrap();
        assert!(matches!(read, Ok(0) | Err(_)));
    }
}

#[tokio::test]
async fn responses_prediction_clamps_effort_strips_include_and_reuses_codex_affinity() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let params = ChatRequestParams {
        api_key: "fixture".into(),
        base_url,
        model: "gpt-6.3-astra".into(),
        messages: vec![crate::compaction::ModelMessage {
            role: crate::models::Role::User,
            content: "hello".into(),
            images: Vec::new(),
            tool_call_id: None,
            tool_calls: None,
            responses_reasoning: None,
        }],
        system_prompt: "instructions".into(),
        temperature: 0.2,
        reasoning_effort: "xhigh".into(),
        stream_include_usage: true,
        timeout_ms: 10_000,
        tools: None,
        tool_choice: None,
        protocol: ApiProtocol::OpenAiResponses,
        chatgpt_auth: None,
        cache_key: Some("chat-42".into()),
        codex_turn_state: None,
    };
    let (tx, mut events) = tokio::sync::mpsc::channel(16);
    let (snapshot, mut rx) = oneshot::channel();
    let parent = tokio::spawn(stream_parent(
        client(),
        params,
        Default::default(),
        tx,
        "chat-42".into(),
        snapshot,
    ));

    async fn accept_responses(listener: &TcpListener) -> (TcpStream, String, Value) {
        timeout(GUARD, async {
            let mut stream = BufReader::new(listener.accept().await.unwrap().0);
            let mut headers = String::new();
            loop {
                assert_ne!(stream.read_line(&mut headers).await.unwrap(), 0);
                if headers.ends_with("\r\n\r\n") {
                    break;
                }
            }
            let headers = headers.to_ascii_lowercase();
            assert!(headers.starts_with("post /v1/responses "));
            let length = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .unwrap();
            let mut body = vec![0; length.parse().unwrap()];
            stream.read_exact(&mut body).await.unwrap();
            (
                stream.into_inner(),
                headers,
                serde_json::from_slice::<Value>(&body).unwrap(),
            )
        })
        .await
        .unwrap()
    }

    let (mut first, headers, body) = accept_responses(&listener).await;
    assert!(headers.contains("session_id: chat-42\r\n"), "{headers}");
    assert!(
        headers.contains("conversation_id: chat-42\r\n"),
        "{headers}"
    );
    assert_eq!(body["prompt_cache_key"], "chat-42");
    assert_eq!(body["reasoning"]["effort"], "xhigh");
    assert_eq!(body["reasoning"]["summary"], "auto");
    assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
    let parent_sse = concat!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nx-codex-turn-state: turn_tok_7\r\nConnection: close\r\n\r\n",
        "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"reasoning\",\"id\":\"rs_1\",\"summary\":[{\"type\":\"summary_text\",\"text\":\"step\"}],\"encrypted_content\":\"enc_blob_1\"}}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"done\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":50,\"output_tokens\":10,\"total_tokens\":60}}}\n\n"
    );
    first.write_all(parent_sse.as_bytes()).await.unwrap();
    drop(first);

    let mut saw_turn_state = false;
    let mut saw_reasoning = false;
    while let Some(ev) = timeout(GUARD, events.recv()).await.unwrap() {
        match ev {
            StreamEvent::CodexTurnState(ts) if ts == "turn_tok_7" => saw_turn_state = true,
            StreamEvent::ReasoningItems(r) if r.0.len() == 1 => saw_reasoning = true,
            StreamEvent::Done => break,
            _ => {}
        }
    }
    assert!(saw_turn_state);
    assert!(saw_reasoning);
    let prefix = rx.try_recv().unwrap();
    parent.await.unwrap();

    let (_cancel, cancel_rx) = oneshot::channel();
    let task = tokio::spawn(run_ephemeral_turn(
        client(),
        prefix,
        "done".into(),
        "predict".into(),
        10_000,
        cancel_rx,
    ));
    let (mut side, side_headers, side_body) = accept_responses(&listener).await;
    assert!(
        side_headers.contains("session_id: chat-42\r\n"),
        "{side_headers}"
    );
    assert!(
        side_headers.contains("conversation_id: chat-42\r\n"),
        "{side_headers}"
    );
    assert!(
        side_headers.contains("x-codex-turn-state: turn_tok_7\r\n"),
        "{side_headers}"
    );
    assert!(side_headers.contains("x-session-id: chat-42:side:"));
    assert_eq!(side_body["prompt_cache_key"], "chat-42");
    assert_eq!(side_body["reasoning"]["effort"], "low");
    assert!(side_body["reasoning"].get("summary").is_none());
    assert!(side_body.get("include").is_none());
    let input = side_body["input"].as_array().unwrap();
    assert_eq!(input[1]["type"], "reasoning");
    assert_eq!(input[1]["encrypted_content"], "enc_blob_1");
    assert_eq!(input[2]["role"], "assistant");
    assert_eq!(input[3]["role"], "user");

    let side_sse = concat!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Run tests\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":60,\"input_tokens_details\":{\"cached_tokens\":48},\"output_tokens\":4,\"total_tokens\":64}}}\n\n"
    );
    side.write_all(side_sse.as_bytes()).await.unwrap();
    drop(side);

    let result = timeout(GUARD, task).await.unwrap().unwrap();
    assert_eq!(result.stop_reason, "stop");
    assert_eq!(result.reply, "Run tests");
    assert_eq!(result.usage.unwrap().cached_tokens, Some(48));
}

#[test]
fn retarget_to_compact_model_strips_tools_reasoning_and_trims_history() {
    let mut p = PredictionPrefix {
        url: "https://chatgpt.com/backend-api/codex/responses".into(),
        base_url: "https://chatgpt.com/backend-api/codex".into(),
        api_key: "oauth".into(),
        payload: serde_json::json!({
            "model": "gpt-6.3-astra",
            "instructions": "Huge system prompt",
            "tools": [{"type": "function", "name": "bash"}],
            "tool_choice": "auto",
            "include": ["reasoning.encrypted_content"],
            "prompt_cache_key": "chat-1",
            "reasoning": {"effort": "xhigh", "summary": "auto"},
            "input": [
                {"role": "user", "content": "u1"},
                {"type": "function_call", "call_id": "c1", "name": "bash", "arguments": "{}"},
                {"type": "function_call_output", "call_id": "c1", "output": "huge output"},
                {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "a1"}]},
                {"role": "user", "content": "u2"}
            ]
        }),
        cache_key: "chat-1".into(),
        turn_state: Some("ts-1".into()),
        parent_reasoning: vec![
            serde_json::json!({"type": "reasoning", "encrypted_content": "enc"}),
        ],
        protocol: ApiProtocol::OpenAiResponses,
    };

    p.retarget_to_compact_model("gpt-6-luna");
    assert_eq!(p.payload["model"], "gpt-6-luna");
    assert!(p.payload.get("tools").is_none());
    assert!(p.payload.get("tool_choice").is_none());
    assert!(p.payload.get("include").is_none());
    assert!(p.payload.get("prompt_cache_key").is_none());
    assert!(p.turn_state.is_none());
    assert!(p.parent_reasoning.is_empty());
    let input = p.payload["input"].as_array().unwrap();
    assert_eq!(input.len(), 3);
    assert_eq!(input[0]["content"], "u1");
    assert_eq!(input[1]["content"][0]["text"], "a1");
    assert_eq!(input[2]["content"], "u2");
}
