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
    PredictionPrefix {
        url,
        api_key: "fixture".into(),
        cache_key: "parent".into(),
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
