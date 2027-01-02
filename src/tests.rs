use crate::app_text::Language;
use crate::attachments::message_for_model;
use crate::book::{
    BookCoverage, DEFAULT_BOOK_STUDY_PROMPT, analyze_book_query, build_book_model_messages,
    compute_book_context_budget, index_book, parse_book_pages, parse_book_scout_response,
    parse_number_token, select_book_context,
};
use crate::code_file::{code_filename, is_previewable, parse_code_info, sanitize_filename};
use crate::commands::{SlashCommandId, match_slash_menu, parse_slash_command};
use crate::compaction::{
    COMPACTION_ACK, ModelMessage, build_model_messages, estimate_tokens,
    fit_messages_for_compaction, format_transcript_for_compaction, strip_inline_thinking,
};
use crate::model_filter::{is_unsupported_reasoning_param, supports_reasoning_effort};
use crate::models::{AttachmentFile, CompactionState, Conversation, Message, Role, SkillId};
use crate::skills::{BOOK_SKILL_PROMPT, FILE_OUTPUT_PROMPT, compose_system_prompt};
use crate::sse::SseParser;
use crate::storage::{
    ImportConflictPolicy, export_all_json, export_conversation_markdown,
    merge_imported_conversations_with_policy, read_import_json, sanitize_chat_id,
};
use crate::title::title_from;
use crate::ui::markdown::safe_http_url;

#[test]
fn test_sse_parser_handles_chunks_crlf_and_comments() {
    let mut parser = SseParser::new();
    let e1 = parser.push(b": ping\r\ndata: {\"delta\":\"hel");
    assert!(e1.is_empty());
    let e2 = parser.push(b"lo\"}\r\n\r\ndata: [DONE]\n\n");
    assert_eq!(e2, vec!["{\"delta\":\"hello\"}", "[DONE]"]);
    let e3 = parser.push(b"data: tail");
    assert!(e3.is_empty());
    assert_eq!(parser.flush(), vec!["tail"]);
}

#[test]
fn test_sse_parser_joins_multi_data_line_events() {
    // Per the SSE spec, consecutive `data:` lines of one event are joined
    // with a newline before parsing — a provider splitting a JSON payload
    // across two lines must reassemble into one parseable event.
    let mut parser = SseParser::new();
    let events = parser.push(b"data: {\"delta\":\ndata: 1}\n\n");
    assert_eq!(events, vec!["{\"delta\":\n1}"]);
    assert!(serde_json::from_str::<serde_json::Value>(&events[0]).is_ok());
}

#[test]
fn test_sse_parser_preserves_field_whitespace_empty_data_and_bom_boundaries() {
    let mut parser = SseParser::new();
    let events = parser.push(b"data:  leading and trailing  \ndata:\ndata\ndata:\tindented\t\n\n");
    assert_eq!(events, vec![" leading and trailing  \n\n\n\tindented\t"]);

    let mut parser = SseParser::new();
    assert_eq!(parser.push(b"data:\n\n"), vec![""]);

    let bytes = b"\xEF\xBB\xBFdata: ok\n\ndata: \xEF\xBB\xBFkeep\n\n";
    for split in 0..=bytes.len() {
        let mut parser = SseParser::new();
        let mut events = parser.push(&bytes[..split]);
        events.extend(parser.push(&bytes[split..]));
        assert_eq!(
            events,
            vec!["ok", "\u{FEFF}keep"],
            "corrupted at byte boundary {split}"
        );
    }
}

#[test]
fn test_sse_parser_flags_overflow() {
    let mut parser = SseParser::new();
    let huge = vec![b'a'; 5 * 1024 * 1024];
    let events = parser.push(&huge);
    assert!(events.is_empty());
    assert!(parser.overflowed());
}

#[test]
fn test_sse_parser_reassembles_multibyte_utf8_split_at_every_boundary() {
    let line = "Здраво";
    let bytes = format!("data: {line}\n\n");
    for split in 0..=bytes.len() {
        let mut parser = SseParser::new();
        let mut events = parser.push(&bytes.as_bytes()[..split]);
        events.extend(parser.push(&bytes.as_bytes()[split..]));
        assert_eq!(events, vec![line], "corrupted at byte boundary {split}");
    }

    // Without the trailing newline the final flush must still decode exactly.
    let tail = format!("data: {line}");
    for split in 0..=tail.len() {
        let mut parser = SseParser::new();
        let mut events = parser.push(&tail.as_bytes()[..split]);
        events.extend(parser.push(&tail.as_bytes()[split..]));
        events.extend(parser.flush());
        assert_eq!(
            events,
            vec![line],
            "flush corrupted at byte boundary {split}"
        );
    }
}

#[test]
fn test_streamed_tool_call_assembly_from_sse_fragments() {
    use crate::api::{ToolCallAccumulator, apply_tool_call_delta, flush_tool_calls};
    use crate::models::ToolCallData;
    use std::collections::HashMap;

    let events = [
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_ab","type":"function","function":{"name":"read_","arguments":""}}]}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"file","arguments":"{\"path\": \"src/m"}}]}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"ain.rs\"}"}}]}}]}"#,
        r#"{"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        "[DONE]",
    ];
    let mut stream = String::new();
    for ev in events {
        stream.push_str("data: ");
        stream.push_str(ev);
        stream.push_str("\n\n");
    }

    let mut parser = SseParser::new();
    let mut accum: HashMap<u16, ToolCallAccumulator> = HashMap::new();
    let mut calls: Vec<ToolCallData> = Vec::new();
    let mut saw_done = false;

    for data in parser.push(stream.as_bytes()) {
        if data == "[DONE]" {
            saw_done = true;
            break;
        }
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&data) else {
            continue;
        };
        if let Some(choice) = val.get("choices").and_then(|c| c.get(0)) {
            if let Some(delta) = choice.get("delta") {
                apply_tool_call_delta(&mut accum, delta);
            }
            if choice.get("finish_reason").and_then(|v| v.as_str()) == Some("tool_calls") {
                calls.extend(flush_tool_calls(&mut accum));
            }
        }
    }
    assert!(saw_done);
    // Stream end must also flush anything left over (here: nothing).
    calls.extend(flush_tool_calls(&mut accum));

    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "call_ab");
    assert_eq!(calls[0].call_type, "function");
    assert_eq!(calls[0].name, "read_file");
    assert_eq!(calls[0].arguments, "{\"path\": \"src/main.rs\"}");
    let args: serde_json::Value = serde_json::from_str(&calls[0].arguments).unwrap();
    assert_eq!(args["path"], "src/main.rs");
}

#[test]
fn test_tool_name_delta_cumulative_and_repeated_fragments() {
    use crate::api::{ToolCallAccumulator, apply_tool_call_delta, flush_tool_calls};
    use std::collections::HashMap;

    let cases: &[(&[&str], &str)] = &[
        (&["read_", "file"], "read_file"),
        (&["read", "read_file"], "read_file"),
        (&["read_file", "read_file"], "read_file"),
    ];
    for (fragments, expected) in cases {
        let mut accum: HashMap<u16, ToolCallAccumulator> = HashMap::new();
        for name in *fragments {
            assert!(apply_tool_call_delta(
                &mut accum,
                &serde_json::json!({"tool_calls": [{
                    "index": 0,
                    "id": "call",
                    "function": {"name": name, "arguments": ""}
                }]})
            ));
        }
        let calls = flush_tool_calls(&mut accum);
        assert_eq!(calls.len(), 1);
        assert_eq!(&calls[0].name, expected, "fragments: {fragments:?}");
    }
}

#[test]
fn test_model_tool_call_serializes_to_openai_wire_format() {
    use crate::compaction::{ModelToolCall, ModelToolFunction};

    let call = ModelToolCall {
        id: "call_xy".into(),
        call_type: "function".into(),
        function: ModelToolFunction {
            name: "list_dir".into(),
            arguments: "{\"path\":\".\"}".into(),
        },
    };
    assert_eq!(
        serde_json::to_value(&call).unwrap(),
        serde_json::json!({
            "id": "call_xy",
            "type": "function",
            "function": { "name": "list_dir", "arguments": "{\"path\":\".\"}" }
        })
    );
}

#[test]
fn test_build_api_messages_tool_and_assistant_wire_shapes() {
    use crate::api::build_api_messages;
    use crate::compaction::{ModelToolCall, ModelToolFunction};

    let tool_result = ModelMessage {
        role: Role::Tool,
        content: "file contents".into(),
        images: Vec::new(),
        tool_call_id: Some("call_1".into()),
        tool_calls: None,
        responses_reasoning: None,
    };
    let assistant_call = ModelMessage {
        role: Role::Assistant,
        content: String::new(),
        images: Vec::new(),
        tool_call_id: None,
        tool_calls: Some(vec![ModelToolCall {
            id: "call_1".into(),
            call_type: "function".into(),
            function: ModelToolFunction {
                name: "read_file".into(),
                arguments: "{\"path\":\"src/main.rs\"}".into(),
            },
        }]),
        responses_reasoning: None,
    };
    let user = ModelMessage {
        role: Role::User,
        content: "open it".into(),
        images: Vec::new(),
        tool_call_id: None,
        tool_calls: None,
        responses_reasoning: None,
    };

    let arr = build_api_messages(
        "You are Utter",
        &[tool_result.clone(), assistant_call.clone(), user.clone()],
    );
    let arr = arr.as_array().unwrap();
    assert_eq!(arr.len(), 4);
    assert_eq!(
        arr[0],
        serde_json::json!({"role":"system","content":"You are Utter"})
    );
    assert_eq!(
        arr[1],
        serde_json::json!({"role":"tool","tool_call_id":"call_1","content":"file contents"})
    );
    assert_eq!(
        arr[2],
        serde_json::json!({
            "role": "assistant",
            "content": "",
            "tool_calls": [
                {"id":"call_1","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"src/main.rs\"}"}}
            ]
        })
    );
    assert_eq!(
        arr[3],
        serde_json::json!({"role":"user","content":"open it"})
    );

    // Empty system prompt must not add a system entry.
    let no_sys = build_api_messages("   ", &[tool_result.clone(), user.clone()]);
    assert_eq!(no_sys.as_array().unwrap().len(), 2);

    // Literal <image_data_url> tags in user prose must stay literal text (never injected
    // as multimodal image parts or silently stripped), while structured `images` serialize
    // as `image_url` parts.
    let literal_tag = ModelMessage {
        role: Role::User,
        content: "Keep <image_data_url>not-an-image</image_data_url> intact.".into(),
        images: Vec::new(),
        tool_call_id: None,
        tool_calls: None,
        responses_reasoning: None,
    };
    let structured_img = ModelMessage {
        role: Role::User,
        content: "See attached".into(),
        images: vec!["data:image/png;base64,AAAA".into()],
        tool_call_id: None,
        tool_calls: None,
        responses_reasoning: None,
    };
    let wire = build_api_messages("", &[literal_tag, structured_img]);
    let items = wire.as_array().unwrap();
    assert_eq!(
        items[0]["content"],
        serde_json::json!("Keep <image_data_url>not-an-image</image_data_url> intact.")
    );
    let parts = items[1]["content"].as_array().unwrap();
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0]["type"], "text");
    assert_eq!(parts[1]["type"], "image_url");
}

#[test]
fn test_title_from_cleans_filler_and_truncates_safely() {
    assert_eq!(title_from("   "), "New chat");
    assert_eq!(
        title_from("Hey please tell me how Rust borrows work."),
        "How Rust borrows work"
    );
    let long = title_from(
        "Explain the complete architectural differences between asynchronous executors in Rust and Go",
    );
    assert!(long.ends_with('…'));
    assert!(long.chars().count() <= 33);
}

#[test]
fn test_model_filter_and_reasoning_support() {
    let base = "https://example.test/v1";
    assert!(!supports_reasoning_effort(base, "codestral-latest"));
    assert!(supports_reasoning_effort(base, "deepseek-v4-1-flash-1017"));
    crate::model_filter::mark_model_without_reasoning("https://EXAMPLE.test:443/v1/", "chat");
    assert!(!supports_reasoning_effort(base, "chat"));
    assert!(supports_reasoning_effort(base, "other"));
    assert!(supports_reasoning_effort("https://example.test/v2", "chat"));
    assert!(supports_reasoning_effort(
        "https://example.test:8765/v1",
        "chat"
    ));
    assert!(supports_reasoning_effort("https://other.test/v1", "chat"));

    assert!(is_unsupported_reasoning_param(
        400,
        "Unknown parameter: reasoning_effort"
    ));
    assert!(!is_unsupported_reasoning_param(
        500,
        "Unknown parameter: reasoning_effort"
    ));
}

#[test]
fn test_subq_savant_provider_guards() {
    use crate::model_filter::{effective_temperature, is_chat_capable_model, is_subq_savant_model};

    // Savant models are recognized regardless of version suffix.
    assert!(is_subq_savant_model("SubQ-Savant-1.4"));
    assert!(!is_subq_savant_model("subq-snap-1.3"));

    // Snap decision endpoints never appear as BYOM chat models.
    assert!(!is_chat_capable_model("subq-snap-1.3"));
    assert!(is_chat_capable_model("subq-savant-latest"));

    // Savant requires temperature exactly 1; other models pass the slider through.
    assert_eq!(effective_temperature("subq-savant-latest", 0.7), 1.0);
    assert_eq!(effective_temperature("subq-savant-latest", 0.0), 1.0);
    assert_eq!(effective_temperature("deepseek-v4-1-flash-1017", 0.7), 0.7);
    assert_eq!(effective_temperature("zai-glm-5-3", 9.0), 2.0);

    // SubQ Savant env defaults.
    assert_eq!(
        crate::models::DEFAULT_SUBQ_API_BASE_URL,
        "https://api.subq.ai/v1"
    );
    assert_eq!(crate::models::DEFAULT_SUBQ_MODEL, "subq-savant-latest");

    // Settings no longer carry a SubQ toggle: routing is model-driven, and a
    // stale persisted `"subq": true` from an older build is simply ignored.
    let parsed: crate::models::Settings =
        serde_json::from_str(r#"{"subq": true, "model": "subq-savant-latest"}"#).unwrap();
    assert_eq!(parsed.model, "subq-savant-latest");
}

#[test]
fn test_subq_model_driven_routing_guards() {
    use crate::models::EnvConfig;

    // With SUBQ_API_KEY unset, subq_enabled() is false and Savant models route
    // through the primary provider like any other model id.
    let mut env = EnvConfig::load();
    env.subq_api_key = String::new();
    assert!(!env.subq_enabled());
    assert_eq!(env.effective_subq_base_url(), "https://api.subq.ai/v1");
    assert_eq!(env.effective_subq_model(), "subq-savant-latest");

    env.subq_api_key = "sk-test".to_string();
    assert!(env.subq_enabled());
    // Trimmed for transport, never persisted into state.json.
    assert_eq!(env.effective_subq_key(), "sk-test");
}

mod completion_http {
    use super::*;
    use crate::api::{ChatRequestParams, StreamEvent, stream_chat};
    use crate::app_text::Notice;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::timeout;

    const GUARD: Duration = Duration::from_secs(3);
    const SSE: &str =
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
    const JSON: &str =
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n";
    const TEXT: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n";
    const CALL: &str = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"name\":\"list_dir\",\"arguments\":\"{}\"}}]}}]}\n\n";
    const TOOL_FINISH: &str = "data: {\"choices\":[{\"finish_reason\":\"tool_calls\"}]}\n\n";

    struct Chat {
        listener: TcpListener,
        events: tokio::sync::mpsc::Receiver<StreamEvent>,
        cancel: Arc<AtomicBool>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Chat {
        async fn start(model: &str, timeout_ms: u64) -> Self {
            Self::with_tools(model, timeout_ms, None).await
        }

        async fn with_tools(
            model: &str,
            timeout_ms: u64,
            tools: Option<Vec<serde_json::Value>>,
        ) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let params = ChatRequestParams {
                api_key: "local-test".into(),
                base_url: format!("http://{}/v1", listener.local_addr().unwrap()),
                model: model.into(),
                messages: vec![ModelMessage {
                    role: Role::User,
                    content: "Hello".into(),
                    images: Vec::new(),
                    tool_call_id: None,
                    tool_calls: None,
                    responses_reasoning: None,
                }],
                system_prompt: String::new(),
                temperature: 0.7,
                reasoning_effort: "high".into(),
                stream_include_usage: true,
                timeout_ms,
                tools,
                tool_choice: None,
                protocol: crate::provider::ApiProtocol::ChatCompletions,
                chatgpt_auth: None,
                cache_key: None,
                codex_turn_state: None,
            };
            let (tx, events) = tokio::sync::mpsc::channel(32);
            let cancel = Arc::new(AtomicBool::new(false));
            let client = crate::api::http_client_builder()
                .no_proxy()
                .build()
                .unwrap();
            let task = tokio::spawn(stream_chat(client, params, cancel.clone(), tx));
            Self {
                listener,
                events,
                cancel,
                task,
            }
        }

        async fn accept(&self) -> (TcpStream, serde_json::Value) {
            timeout(GUARD, async {
                let (stream, _) = self.listener.accept().await.unwrap();
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                let mut length = None;
                loop {
                    line.clear();
                    assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((key, value)) = line.split_once(':')
                        && key.eq_ignore_ascii_case("content-length")
                    {
                        length = Some(value.trim().parse::<usize>().unwrap());
                    }
                }
                let mut body = vec![0; length.unwrap()];
                reader.read_exact(&mut body).await.unwrap();
                (reader.into_inner(), serde_json::from_slice(&body).unwrap())
            })
            .await
            .expect("expected a completion request")
        }

        async fn next(&mut self) -> StreamEvent {
            timeout(GUARD, self.events.recv()).await.unwrap().unwrap()
        }

        async fn finish(mut self) -> Vec<StreamEvent> {
            timeout(GUARD, self.task)
                .await
                .expect("stream did not terminate")
                .unwrap();
            let mut events = Vec::new();
            while let Some(event) = self.events.recv().await {
                events.push(event);
            }
            events
        }

        async fn respond(self, headers: &str, body: &str) -> Vec<StreamEvent> {
            let (mut stream, _) = self.accept().await;
            stream
                .write_all(format!("{headers}{body}").as_bytes())
                .await
                .unwrap();
            drop(stream);
            self.finish().await
        }
    }

    // Pause only while jumping the clock: an idle paused runtime would otherwise
    // advance to the deadline while waiting for real loopback I/O.
    async fn elapse(seconds: u64) {
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(seconds)).await;
        tokio::time::resume();
    }

    #[tokio::test]
    async fn fallback_and_partial_stream_share_one_generation_deadline() {
        let mut chat = Chat::start("retry-fixture", 120_000).await;
        let (mut first, body) = chat.accept().await;
        assert_eq!(body["reasoning_effort"], "high");
        elapse(100).await;
        first.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\nUnknown parameter: reasoning_effort").await.unwrap();
        drop(first);
        let (mut second, retry) = chat.accept().await;
        assert!(retry.get("reasoning_effort").is_none());
        assert_eq!(body["messages"], retry["messages"]);
        second
            .write_all(format!("{SSE}{TEXT}").as_bytes())
            .await
            .unwrap();
        assert!(matches!(chat.next().await, StreamEvent::Delta(s) if s == "Hi"));
        elapse(25).await;
        assert!(matches!(
            chat.finish().await.as_slice(),
            [StreamEvent::Incomplete(reason @ Notice::CompletionTimeout), StreamEvent::Done]
                if reason.render(Language::English) == "The response exceeded the request time limit."
        ));
    }

    #[tokio::test]
    async fn first_byte_can_take_book_budget_but_idle_streams_time_out() {
        let mut chat = Chat::start("book", 240_000).await;
        let (mut stream, _) = chat.accept().await;
        elapse(150).await;
        stream
            .write_all(format!("{SSE}{TEXT}data: [DONE]\n\n").as_bytes())
            .await
            .unwrap();
        assert!(matches!(chat.next().await, StreamEvent::Delta(s) if s == "Hi"));
        assert!(matches!(
            chat.finish().await.as_slice(),
            [StreamEvent::Done]
        ));

        let mut chat = Chat::start("idle", 240_000).await;
        let (mut stream, _) = chat.accept().await;
        stream
            .write_all(format!("{SSE}{TEXT}").as_bytes())
            .await
            .unwrap();
        assert!(matches!(chat.next().await, StreamEvent::Delta(_)));
        elapse(125).await;
        assert!(matches!(
            chat.finish().await.as_slice(),
            [StreamEvent::Incomplete(reason @ Notice::StreamIdleTimeout), StreamEvent::Done]
                if reason.render(Language::English) == "The provider stopped sending data and the connection timed out."
        ));
    }

    #[tokio::test]
    async fn timeout_before_output_and_cancel_during_body_are_distinct() {
        let chat = Chat::start("deadline", 10_000).await;
        let (_stream, _) = chat.accept().await;
        elapse(12).await;
        assert!(matches!(
            chat.finish().await.as_slice(),
            [
                StreamEvent::Error(Notice::CompletionTimeout),
                StreamEvent::Done
            ]
        ));

        let mut chat = Chat::start("cancel", 120_000).await;
        let (mut stream, _) = chat.accept().await;
        let thought = r#"{"choices":[{"delta":{"reasoning":"thinking"}}]}"#;
        stream
            .write_all(format!("{SSE}data: {thought}\n\n{CALL}").as_bytes())
            .await
            .unwrap();
        assert!(matches!(chat.next().await, StreamEvent::Thinking(_)));
        chat.cancel.store(true, Ordering::Relaxed);
        assert!(matches!(
            chat.finish().await.as_slice(),
            [StreamEvent::Done]
        ));
    }

    #[tokio::test]
    async fn test_sse_payload_drops_subq_reasoning_blobs() {
        let body = "data: {\"choices\":[{\"delta\":{\"reasoning\":\"rt1.prd1.opaqueblob\",\"content\":\"Hi\"}}]}\n\ndata: [DONE]\n\n";
        let savant = Chat::start("subq-savant-latest", 120_000)
            .await
            .respond(SSE, body)
            .await;
        assert!(
            matches!(savant.as_slice(), [StreamEvent::Delta(t), StreamEvent::Done] if t == "Hi")
        );
        let regular = Chat::start("regular", 120_000)
            .await
            .respond(SSE, body)
            .await;
        assert!(
            matches!(regular.as_slice(), [StreamEvent::Thinking(_), StreamEvent::Delta(t), StreamEvent::Done] if t == "Hi")
        );
    }

    #[tokio::test]
    async fn malformed_and_truncated_streams_retain_partial_output() {
        for (tail, reason) in [
            (
                "",
                "The connection closed before the response was complete.",
            ),
            (
                "data: {oops}\n\ndata: [DONE]\n\n",
                "The provider sent invalid response data.",
            ),
            (
                "data: {\"choices\":[{\"delta\":5}]}\n\ndata: [DONE]",
                "The provider sent invalid response data.",
            ),
            (
                "data: {\"choices\":[{\"finish_reason\":\"length\"}]}\n\n",
                "The model reached its token limit.",
            ),
            (
                "data: {\"choices\":[{\"finish_reason\":\"content_filter\"}]}\n\n",
                "The provider’s content filter stopped the response.",
            ),
        ] {
            let events = Chat::start("partial", 120_000)
                .await
                .respond(SSE, &format!("{TEXT}{tail}"))
                .await;
            assert!(
                matches!(events.as_slice(),
                    [StreamEvent::Delta(t), StreamEvent::Incomplete(r), StreamEvent::Done]
                        if t == "Hi" && r.render(Language::English) == reason
                ),
                "{events:?}"
            );
        }
    }

    #[tokio::test]
    async fn provider_notices_keep_bounded_utf8_diagnostics() {
        let detail = format!("{} ", "é".repeat(399));
        let events = Chat::start("rejection", 120_000)
            .await
            .respond(
                "HTTP/1.1 429 Too Many Requests\r\nConnection: close\r\n\r\n",
                &format!("  {detail}discarded \r\n"),
            )
            .await;
        let [
            StreamEvent::Error(
                notice @ Notice::Provider {
                    status: Some(429),
                    detail: rejection,
                },
            ),
            StreamEvent::Done,
        ] = events.as_slice()
        else {
            panic!("{events:?}");
        };
        assert_eq!(rejection, &detail);
        assert_eq!(
            notice.render(Language::English).as_ref(),
            format!("Provider error (429): {detail}")
        );

        let reason = format!(" {}", "界".repeat(79));
        let finish =
            serde_json::json!({"choices":[{"finish_reason": format!("{reason}discarded")}]});
        let events = Chat::start("finish", 120_000)
            .await
            .respond(SSE, &format!("{TEXT}data: {finish}\n\n"))
            .await;
        let [
            StreamEvent::Delta(text),
            StreamEvent::Incomplete(notice @ Notice::UnexpectedFinish { reason: finish }),
            StreamEvent::Done,
        ] = events.as_slice()
        else {
            panic!("{events:?}");
        };
        assert_eq!(text, "Hi");
        assert_eq!(finish, &reason);
        assert_eq!(
            notice.render(Language::English).as_ref(),
            format!("The provider stopped the response: {reason}")
        );
    }

    async fn tool_chat() -> Chat {
        let schemas = crate::harness::shared_default_registry().wire_schemas();
        Chat::with_tools("tool", 120_000, Some(schemas)).await
    }

    #[tokio::test]
    async fn tools_off_request_never_emits_unsolicited_calls() {
        for tools in [None, Some(Vec::new())] {
            let chat = Chat::with_tools("no-tools", 120_000, tools).await;
            let (mut stream, body) = chat.accept().await;
            assert!(body.get("tools").is_none());
            stream
                .write_all(format!("{SSE}{TEXT}{CALL}{TOOL_FINISH}").as_bytes())
                .await
                .unwrap();
            drop(stream);
            let events = chat.finish().await;
            assert!(matches!(
                events.as_slice(),
                [StreamEvent::Delta(text), StreamEvent::Done] if text == "Hi"
            ));
        }
    }

    #[tokio::test]
    async fn tools_are_committed_only_after_a_valid_terminal_batch() {
        let truncated = r#"{"choices":[{"delta":{"tool_calls":[{"index":1,"function":{"name":"read_file","arguments":"{"}}]}}]}"#;
        let length = r#"{"choices":[{"finish_reason":"length"}]}"#;
        for body in [
            CALL.to_owned(),
            format!("{CALL}data: [DONE]\n\n"),
            format!("{CALL}data: {length}\n\n"),
            format!("{CALL}{TOOL_FINISH}data: malformed\n\ndata: [DONE]\n\n"),
            format!("{CALL}data: {truncated}\n\n{TOOL_FINISH}"),
        ] {
            let events = tool_chat().await.respond(SSE, &body).await;
            assert!(
                matches!(
                    events.as_slice(),
                    [StreamEvent::Incomplete(_), StreamEvent::Done]
                ),
                "{events:?}"
            );
        }
        let calls = tool_chat()
            .await
            .respond(SSE, &format!("{CALL}{TOOL_FINISH}"))
            .await;
        assert!(
            matches!(calls.as_slice(), [StreamEvent::ToolCall(call), StreamEvent::Done] if call.name == "list_dir" && call.arguments == "{}")
        );
    }

    #[tokio::test]
    async fn provider_finish_without_done_preserves_trailing_usage() {
        let tail = "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":40,\"prompt_tokens_details\":{\"cached_tokens\":32},\"total_tokens\":42}}";
        let events = Chat::start("usage", 120_000)
            .await
            .respond(SSE, &format!("{TEXT}{tail}"))
            .await;
        assert!(
            matches!(events.as_slice(), [StreamEvent::Delta(t), StreamEvent::Usage(usage), StreamEvent::Done] if t == "Hi" && usage.total_tokens == Some(42) && usage.cached_tokens == Some(32))
        );
    }

    #[tokio::test]
    async fn cache_usage_survives_stream_options_rejection_and_json_fallback() {
        let chat = Chat::start("cache-fixture", 120_000).await;
        let (mut first, body) = chat.accept().await;
        assert_eq!(body["stream_options"]["include_usage"], true);
        first.write_all(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\nUnknown field stream_options").await.unwrap();
        drop(first);
        let (mut second, retry) = chat.accept().await;
        assert!(retry.get("stream_options").is_none());
        let response = r#"{"choices":[{"message":{"content":"OK"}}],"usage":{"prompt_cache_hit_tokens":27,"prompt_cache_miss_tokens":3,"completion_tokens":5}}"#;
        second
            .write_all(format!("{JSON}{response}").as_bytes())
            .await
            .unwrap();
        drop(second);
        let events = chat.finish().await;
        assert!(
            matches!(events.as_slice(), [StreamEvent::Usage(u), StreamEvent::Delta(_), StreamEvent::Done]
            if u.prompt_tokens == Some(30) && u.cached_tokens == Some(27))
        );
    }

    #[tokio::test]
    async fn json_proxy_requires_complete_tool_arguments() {
        let body = r#"{"choices":[{"message":{"tool_calls":[{"function":{"name":"list_dir","arguments":"{}"}}]}}]}"#;
        let events = tool_chat().await.respond(JSON, body).await;
        assert!(
            matches!(events.as_slice(), [StreamEvent::ToolCall(call), StreamEvent::Done] if call.name == "list_dir")
        );
        let events = tool_chat()
            .await
            .respond(JSON, &body.replace("{}", "{"))
            .await;
        assert!(matches!(
            events.as_slice(),
            [StreamEvent::Incomplete(_), StreamEvent::Done]
        ));
        let events = tool_chat()
            .await
            .respond(JSON, &body.replace("{}", ""))
            .await;
        assert!(matches!(
            events.as_slice(),
            [StreamEvent::Incomplete(_), StreamEvent::Done]
        ));
    }

    #[tokio::test]
    async fn malformed_utf8_cannot_rewrite_a_tool_name() {
        let chat = Chat::start("tool", 120_000).await;
        let (mut stream, _) = chat.accept().await;
        let mut response = format!("{SSE}{CALL}{TOOL_FINISH}").into_bytes();
        let name = response.windows(8).position(|s| s == b"list_dir").unwrap();
        response[name] = 0xff;
        stream.write_all(&response).await.unwrap();
        drop(stream);
        assert!(matches!(
            chat.finish().await.as_slice(),
            [StreamEvent::Incomplete(_), StreamEvent::Done]
        ));
    }
}

/// Live smoke test for the SubQ Savant provider wiring: streams one real
/// completion through `api::stream_chat` using the SUBQ_* values from `.env`.
/// Ignored by default so regular test runs never touch the network:
/// `cargo test subq_savant_live_smoke -- --ignored --nocapture`
#[test]
#[ignore = "live smoke test — hits api.subq.ai; requires SUBQ_API_KEY in .env"]
fn subq_savant_live_smoke() {
    use crate::api::{ChatRequestParams, StreamEvent, build_http_client, stream_chat};
    use crate::compaction::ModelMessage;
    use crate::models::{EnvConfig, Role};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    let env = EnvConfig::load();
    assert!(env.subq_enabled(), "SUBQ_API_KEY must be set in .env");

    let params = ChatRequestParams {
        api_key: env.effective_subq_key().to_string(),
        base_url: env.effective_subq_base_url().to_string(),
        model: env.effective_subq_model().to_string(),
        messages: vec![ModelMessage {
            role: Role::User,
            content: "In one sentence, what makes SubQ Savant different from \
                      typical chat models?"
                .to_string(),
            images: Vec::new(),
            tool_call_id: None,
            tool_calls: None,
            responses_reasoning: None,
        }],
        system_prompt: String::new(),
        // Deliberately non-1: `effective_temperature` must force 1 for Savant
        // or the provider answers HTTP 400 ("'temperature' must be 1").
        temperature: 0.7,
        reasoning_effort: "high".to_string(),
        stream_include_usage: false,
        timeout_ms: 60_000,
        tools: None,
        tool_choice: None,
        protocol: crate::provider::ApiProtocol::ChatCompletions,
        chatgpt_auth: None,
        cache_key: None,
        codex_turn_state: None,
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("tokio runtime");
    let (tx, mut rx) = tokio::sync::mpsc::channel::<StreamEvent>(128);
    let cancel = Arc::new(AtomicBool::new(false));
    rt.spawn(stream_chat(build_http_client(), params, cancel, tx));

    let mut answer = String::new();
    let mut thinking = String::new();
    while let Some(ev) = rx.blocking_recv() {
        match ev {
            StreamEvent::Delta(t) => answer.push_str(&t),
            StreamEvent::Thinking(t) => thinking.push_str(&t),
            StreamEvent::Error(notice) | StreamEvent::Incomplete(notice) => {
                panic!("SubQ stream error: {}", notice.render(Language::English));
            }
            StreamEvent::ResponseTooLarge => panic!("SubQ response too large"),
            StreamEvent::Done => break,
            _ => {}
        }
    }
    println!("SubQ Savant says: {answer}");
    assert!(!answer.trim().is_empty(), "empty answer from SubQ Savant");
    // Opaque reasoning token blobs must be dropped for Savant, so the
    // thinking panel stays clean.
    assert!(thinking.is_empty(), "reasoning leaked: {thinking}");
}

#[test]
fn test_slash_commands() {
    let (q, cmds) = match_slash_menu("/bo").unwrap();
    assert_eq!(q, "bo");
    assert_eq!(cmds.len(), 1);
    assert_eq!(cmds[0].id, SlashCommandId::Book);

    assert!(match_slash_menu("/book hello").is_none());

    let parsed = parse_slash_command("/compact focus on API keys").unwrap();
    assert_eq!(parsed.id, SlashCommandId::Compact);
    assert_eq!(parsed.args, "focus on API keys");
    assert!(parse_slash_command("/unknown something").is_none());
}

#[test]
fn test_skills_compose_system_prompt() {
    let p = compose_system_prompt("", "Default Utter", Some(SkillId::Book), "2026-12-14");
    assert!(p.contains("Default Utter"));
    assert!(p.contains(BOOK_SKILL_PROMPT));
    assert!(p.contains(FILE_OUTPUT_PROMPT));
    assert!(p.contains("Current date: 2026-12-14."));

    let custom = compose_system_prompt("Custom persona", "Default Utter", None, "2026-12-14");
    assert!(custom.contains("Custom persona"));
    assert!(!custom.contains("Default Utter"));
    assert!(!custom.contains(BOOK_SKILL_PROMPT));

    let goal = compose_system_prompt("", "Default Utter", Some(SkillId::Goal), "2026-12-14");
    assert!(goal.contains("Goal Mode"));
    assert!(!goal.contains(BOOK_SKILL_PROMPT));
}

#[test]
fn test_code_file_helpers() {
    let i1 = parse_code_info("html index.html");
    assert_eq!(i1.lang, "html");
    assert_eq!(i1.filename.as_deref(), Some("index.html"));
    assert!(is_previewable(&i1));

    let i2 = parse_code_info("python title=\"main.py\"");
    assert_eq!(i2.lang, "python");
    assert_eq!(code_filename(&i2), "main.py");
    assert!(!is_previewable(&i2));

    let i3 = parse_code_info("rust");
    assert_eq!(code_filename(&i3), "snippet.rs");

    assert_eq!(
        sanitize_filename("../dir/bad:name?.txt").as_deref(),
        Some("badname.txt")
    );
}

#[test]
fn test_compaction_pipeline() {
    assert_eq!(estimate_tokens(400), 100);
    assert_eq!(
        strip_inline_thinking("<think>secret</think>\nFinal brief"),
        "Final brief"
    );

    let msgs = vec![
        Message {
            id: "1".into(),
            role: Role::User,
            content: "Old question".into(),
            created_at: None,
            error: None,
            interruption: None,
            notice: None,
            thinking: None,
            thought_ms: None,
            work_ms: None,
            model: None,
            usage: None,
            reasoning_effort: None,
            tokens_per_second: None,
            attachments: vec![],
            tool_calls: None,
            tool_call_id: None,
            tool_info: None,
        },
        Message {
            id: "2".into(),
            role: Role::Assistant,
            content: "Old answer".into(),
            created_at: None,
            error: None,
            interruption: None,
            notice: None,
            thinking: None,
            thought_ms: None,
            work_ms: None,
            model: None,
            usage: None,
            reasoning_effort: None,
            tokens_per_second: None,
            attachments: vec![],
            tool_calls: None,
            tool_call_id: None,
            tool_info: None,
        },
        Message {
            id: "3".into(),
            role: Role::User,
            content: "New question".into(),
            created_at: None,
            error: None,
            interruption: None,
            notice: None,
            thinking: None,
            thought_ms: None,
            work_ms: None,
            model: None,
            usage: None,
            reasoning_effort: None,
            tokens_per_second: None,
            attachments: vec![],
            tool_calls: None,
            tool_call_id: None,
            tool_info: None,
        },
    ];

    let comp = CompactionState {
        summary: "- Goal: test compaction".into(),
        through_message_id: "2".into(),
        created_at: 1,
        saved_tokens: 42,
        focus: None,
    };

    let out = build_model_messages(&msgs, Some(&comp), |m| message_for_model(m, false), None);
    assert_eq!(out.len(), 3);
    assert_eq!(out[0].role, Role::User);
    assert!(out[0].content.contains("Goal: test compaction"));
    assert_eq!(out[1].content, COMPACTION_ACK);
    assert_eq!(out[2].content, "New question");

    let fitted = fit_messages_for_compaction(
        &[ModelMessage {
            role: Role::User,
            content: "a".repeat(2000),
            images: Vec::new(),
            tool_call_id: None,
            tool_calls: None,
            responses_reasoning: None,
        }],
        500,
    );
    assert!(fitted[0].content.chars().count() <= 550);
    let transcript = format_transcript_for_compaction(&fitted, Some("keep API"), 1000);
    assert!(transcript.contains("keep API"));
}

#[test]
fn test_safe_http_url_basic() {
    assert!(safe_http_url("https://example.com/path").is_some());
    assert!(safe_http_url("javascript:alert(1)").is_none());
    assert!(safe_http_url("file:///etc/passwd").is_none());
}

#[test]
fn test_legacy_message_suggestions_are_ignored() {
    for kind in ["web-search", "abliterated"] {
        let legacy: Message = serde_json::from_value(serde_json::json!({
            "id": "m1",
            "role": "assistant",
            "content": "hi",
            "sources": [{ "title": "Old", "url": "https://example.com" }],
            "suggestion": {
                "kind": kind,
                "title": "Retry?",
                "description": "desc",
                "primaryLabel": "Enable",
                "onceLabel": "Once"
            }
        }))
        .unwrap();
        assert_eq!(legacy.content, "hi");
        assert!(
            serde_json::to_value(legacy)
                .unwrap()
                .get("suggestion")
                .is_none()
        );
    }
}

#[test]
fn test_book_indexing_and_retrieval() {
    assert_eq!(parse_number_token("nine"), Some(9));
    assert_eq!(parse_number_token("IV"), Some(4));
    assert_eq!(parse_number_token("12"), Some(12));

    let raw = "[Page 1]\nChapter 1: Foundations\nRust ownership rules prevent data races.\n\n[Page 2]\nChapter 2: GPUI\nGPUI renders at 120fps on DirectX 11 and Metal.\n\n[Page 3]\nChapter 3: Book Mode\nBM25 lexical search finds exact passages.";
    let pages = parse_book_pages(raw);
    assert_eq!(pages.len(), 3);

    let att = AttachmentFile {
        id: "book-1".into(),
        name: "rust_gpui_guide.pdf".into(),
        kind: "PDF".into(),
        size: 1000,
        chars: raw.len(),
        text: raw.into(),
        truncated: None,
        book_meta: None,
        error: None,
    };

    let idx = index_book(&att);
    assert_eq!(idx.total_pages, 3);
    assert_eq!(idx.chapters.len(), 3);

    let analysis = analyze_book_query(std::slice::from_ref(&idx), "What happens in Chapter 2?");
    assert_eq!(analysis.explicit_chapters, vec![2]);

    let full = select_book_context(
        std::slice::from_ref(&idx),
        DEFAULT_BOOK_STUDY_PROMPT,
        100_000,
        None,
    );
    assert_eq!(full.coverage, BookCoverage::FullVerbatim);

    let targeted = select_book_context(
        std::slice::from_ref(&idx),
        "Explain Chapter 2",
        100_000,
        None,
    );
    assert_eq!(targeted.coverage, BookCoverage::TargetedChapters);
    assert!(targeted.context_block.contains("DirectX 11"));

    let scout = parse_book_scout_response(
        "```json\n{\"scope\":\"chapters\",\"chapterIndices\":[2],\"reasoning\":\"low\"}\n```",
    );
    assert_eq!(scout.scope, "chapters");
    assert_eq!(scout.chapter_indices, vec![2]);
    assert_eq!(scout.reasoning.as_deref(), Some("low"));

    let msg = Message {
        id: "m1".into(),
        role: Role::User,
        content: "Explain Chapter 2".into(),
        created_at: None,
        error: None,
        interruption: None,
        notice: None,
        thinking: None,
        thought_ms: None,
        work_ms: None,
        model: None,
        usage: None,
        reasoning_effort: None,
        tokens_per_second: None,
        attachments: vec![att],
        tool_calls: None,
        tool_call_id: None,
        tool_info: None,
    };
    let built = build_book_model_messages(&[msg], None, &targeted, None, &Default::default());
    assert_eq!(built.len(), 1);
    assert!(built[0].content.contains("<book_study_context"));
}

#[test]
fn test_storage_export_import() {
    let conv = Conversation {
        id: "c1".into(),
        title: "Test Chat".into(),
        messages: vec![Message {
            id: "m1".into(),
            role: Role::User,
            content: "Hello Utter".into(),
            created_at: None,
            error: None,
            interruption: None,
            notice: None,
            thinking: None,
            thought_ms: None,
            work_ms: None,
            model: None,
            usage: None,
            reasoning_effort: None,
            tokens_per_second: None,
            attachments: vec![],
            tool_calls: None,
            tool_call_id: None,
            tool_info: None,
        }],
        created_at: 100,
        updated_at: 200,
        skill: None,
        compaction: None,
        goal: None,
        prediction_usage: Vec::new(),
        pinned: false,
        folder: None,
        tags: Vec::new(),
        forked_from: None,
        model_pick: None,
        auto_approve: None,
        unloaded_meta: None,
    };

    let md = export_conversation_markdown(&conv);
    assert!(md.contains("# Test Chat"));
    assert!(md.contains("Hello Utter"));

    let conv = std::sync::Arc::new(conv);
    let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    export_all_json(&path, std::slice::from_ref(&conv)).unwrap();
    let parsed = read_import_json(&path).unwrap();
    assert_eq!(parsed.len(), 1);

    let mut existing = vec![conv.clone()];
    let outcome = merge_imported_conversations_with_policy(
        &mut existing,
        parsed,
        ImportConflictPolicy::KeepNewer,
    );
    assert_eq!(outcome.added, 0);
    assert_eq!(outcome.replaced, 0);
    assert_eq!(outcome.kept_local, 1);

    let parsed = read_import_json(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    let mut replace_existing = vec![conv];
    let outcome = merge_imported_conversations_with_policy(
        &mut replace_existing,
        parsed,
        ImportConflictPolicy::Replace,
    );
    assert_eq!(outcome.replaced, 1);
}

#[test]
fn test_theme_easing_curves_and_color_mix() {
    use crate::theme::{UtterTheme, color_mix, ease_smooth, ease_spring};

    assert!((ease_smooth(0.0) - 0.0).abs() < 1e-5);
    assert!((ease_smooth(1.0) - 1.0).abs() < 1e-5);
    assert!((ease_smooth(-0.5) - 0.0).abs() < 1e-5);
    assert!((ease_smooth(1.5) - 1.0).abs() < 1e-5);

    // ease_smooth must be strictly monotonically increasing on [0, 1]
    let mut prev = 0.0_f32;
    for i in 1..=20 {
        let t = i as f32 / 20.0;
        let v = ease_smooth(t);
        assert!(v >= prev, "ease_smooth decreased at t={t}: {v} < {prev}");
        prev = v;
    }

    // ease_spring must overshoot > 1.0 mid-curve and settle to 1.0
    assert!((ease_spring(0.0) - 0.0).abs() < 1e-5);
    assert!((ease_spring(1.0) - 1.0).abs() < 1e-5);
    let max_spring = (1..20)
        .map(|i| ease_spring(i as f32 / 20.0))
        .fold(0.0_f32, f32::max);
    assert!(
        max_spring > 1.05,
        "ease_spring did not overshoot: {max_spring}"
    );

    let light = UtterTheme::light();
    let mid = color_mix(light.accent, light.surface, 0.5);
    assert!((mid.r - (light.accent.r + light.surface.r) * 0.5).abs() < 1e-4);
    assert_eq!(light.shadow_pill_violet_active().len(), 2);
}

#[test]
fn test_matrix_intensity_bounds_and_loop_continuity() {
    use crate::models::AgentPhase;
    use crate::ui::animations::matrix_intensity;

    let phases = [
        (AgentPhase::Thinking, 2.4_f32),
        (AgentPhase::Reasoning, 1.7_f32),
        (AgentPhase::Writing, 1.1_f32),
    ];

    for (phase, period) in phases {
        let mut any_lit = false;
        for row in 0..7 {
            for col in 0..7 {
                let start = matrix_intensity(phase, row, col, 0.0);
                let end = matrix_intensity(phase, row, col, period);
                assert!(
                    (0.0..=1.0).contains(&start) && (0.0..=1.0).contains(&end),
                    "out of bounds for {phase:?} ({row},{col}): {start}, {end}"
                );
                assert!(
                    (start - end).abs() < 1e-3,
                    "loop discontinuity for {phase:?} ({row},{col}): {start} vs {end}"
                );
                if matrix_intensity(phase, row, col, period * 0.35) > 0.3 {
                    any_lit = true;
                }
            }
        }
        assert!(any_lit, "expected active dots for {phase:?}");
    }

    // Done checkmark must reach full intensity on check nodes after 0.6s and 0 on non-check nodes
    assert!((matrix_intensity(AgentPhase::Done, 2, 6, 0.6) - 1.0).abs() < 1e-3);
    assert_eq!(matrix_intensity(AgentPhase::Done, 0, 0, 0.6), 0.0);
}

#[test]
fn test_dna_and_star_border_state_physics() {
    use crate::models::MotionMode;
    use crate::ui::animations::{DnaState, StarBorderState, rounded_rect_point};

    let mut dna = DnaState::new();
    for _ in 0..30 {
        dna.tick(0.016, MotionMode::Full);
    }
    let spin_before = dna.spin;
    dna.set_active(true);
    // Activating should trigger an immediate flash without jumping spin
    assert_eq!(dna.spin, spin_before);
    dna.tick(0.06, MotionMode::Full);
    assert!(
        dna.heat > 0.2,
        "expected DNA flash heat > 0.2, got {}",
        dna.heat
    );

    let mut star = StarBorderState::new();
    star.set_hovered(true);
    assert!(star.lap >= 0.0, "hovering should start a lap boost");
    star.trigger_pulse();
    assert_eq!(star.pulses.len(), 1);
    assert!((star.flash - 1.0).abs() < 1e-4);
    for _ in 0..70 {
        star.tick(0.016);
    }
    assert!(star.lap < 0.0, "hover lap should complete within 1.1s");
    assert!(
        star.pulses.is_empty(),
        "click pulse should expire after 0.65s"
    );

    // Rounded rect perimeter must stay within [0, w] x [0, h] and wrap seamlessly
    let (x0, y0) = rounded_rect_point(36.0, 36.0, 7.0, 0.0);
    for step in 0..=40 {
        let (x, y) = rounded_rect_point(36.0, 36.0, 7.0, step as f32 * 4.0);
        assert!((-0.01..=36.01).contains(&x) && (-0.01..=36.01).contains(&y));
    }
    assert!((x0 - 7.0).abs() < 1e-3 && y0.abs() < 1e-3);
}

#[test]
fn test_markdown_parser_rich_blocks_and_cache() {
    use crate::ui::markdown::{Block, markdown_blocks, parse_markdown};

    assert!(parse_markdown("").is_empty());

    let sample = "# Title\n\nHello **bold** and `code` with [safe](https://gpui.rs) and [bad](javascript:alert(1)).\n\n> Quoted **text**\n\n- [x] Done item\n- Second\n\n```rust main.rs\nfn main() {}\n```\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n---";
    let blocks = parse_markdown(sample);
    assert!(matches!(&blocks[0], Block::Heading { level: 1, .. }));

    if let Block::Paragraph { spans } = &blocks[1] {
        assert!(spans.iter().any(|s| s.bold && s.text == "bold"));
        assert!(spans.iter().any(|s| s.code && s.text == "code"));
        assert!(
            spans
                .iter()
                .any(|s| s.link.as_deref() == Some("https://gpui.rs/"))
        );
        assert!(
            !spans
                .iter()
                .any(|s| s.link.as_deref().is_some_and(|u| u.contains("javascript")))
        );
    } else {
        panic!("expected paragraph block at index 1");
    }

    assert!(matches!(&blocks[2], Block::BlockQuote { spans } if spans.iter().any(|s| s.bold)));
    assert!(matches!(&blocks[3], Block::List { ordered: false, items } if items.len() == 2));
    assert!(
        matches!(&blocks[4], Block::CodeBlock { info, code } if info == "rust main.rs" && code == "fn main() {}")
    );
    assert!(
        matches!(&blocks[5], Block::Table { headers, rows } if headers.len() == 2 && rows.len() == 1)
    );
    assert!(matches!(&blocks[6], Block::Rule));

    // A repeat lookup for the same message and text is a cache hit
    let c1 = markdown_blocks("rich-sample", sample);
    let c2 = markdown_blocks("rich-sample", sample);
    assert_eq!(*c1, blocks);
    assert!(std::sync::Arc::ptr_eq(&c1, &c2));

    // Nested bullet + ordered lists must preserve ALL outer & inner items with accurate depths
    let nested = "- Parent 1\n  - Child A\n  - Child B\n    1. Grandchild 1\n    2. Grandchild 2\n- Parent 2";
    let nested_blocks = parse_markdown(nested);
    assert_eq!(nested_blocks.len(), 1);
    if let Block::List { items, .. } = &nested_blocks[0] {
        assert_eq!(items.len(), 6, "all 6 nested items must survive: {items:?}");
        assert_eq!(items[0].depth, 0);
        assert_eq!(items[0].spans[0].text, "Parent 1");
        assert_eq!(items[1].depth, 1);
        assert_eq!(items[1].spans[0].text, "Child A");
        assert_eq!(items[2].depth, 1);
        assert_eq!(items[2].spans[0].text, "Child B");
        assert_eq!(items[3].depth, 2);
        assert!(items[3].ordered && items[3].index == 1);
        assert_eq!(items[4].depth, 2);
        assert!(items[4].ordered && items[4].index == 2);
        assert_eq!(items[5].depth, 0);
        assert_eq!(items[5].spans[0].text, "Parent 2");
    } else {
        panic!("expected nested Block::List");
    }

    // Multi-paragraph list item must separate paragraphs with a newline
    let multi_para = "- First paragraph\n\n  Second paragraph\n- Next item";
    let mp_blocks = parse_markdown(multi_para);
    if let Block::List { items, .. } = &mp_blocks[0] {
        assert_eq!(items.len(), 2);
        let first_text: String = items[0].spans.iter().map(|s| s.text.as_str()).collect();
        assert!(
            first_text.contains('\n'),
            "expected newline separator between list item paragraphs, got {first_text:?}"
        );
    } else {
        panic!("expected multi-paragraph Block::List");
    }
}

#[test]
fn test_text_buffer_selection_navigation_and_clipboard() {
    use crate::ui::text_input::TextBuffer;

    let mut buf = TextBuffer::new(false);
    assert!(!buf.has_selection());
    assert_eq!(buf.copy_selection(), None);
    assert_eq!(buf.cut_selection(), None);
    assert!(!buf.backspace());
    assert!(!buf.delete_forward());

    assert!(buf.insert_str("hello brave world"));
    assert_eq!(buf.value, "hello brave world");
    assert_eq!(buf.cursor, 17);
    assert_eq!(buf.selection_anchor, 17);

    // Shift+Ctrl+Left selects "world" backwards (anchor=17, cursor=12)
    buf.move_word_left(true);
    assert_eq!(buf.selection_range(), 12..17);
    assert_eq!(buf.selected_text(), "world");
    assert_eq!(buf.copy_selection().as_deref(), Some("world"));

    // Replacing a backward selection replaces only the selected range
    assert!(buf.insert_str("GPUI"));
    assert_eq!(buf.value, "hello brave GPUI");
    assert!(!buf.has_selection());
    assert_eq!(buf.cursor, 16);

    // Move Home, then Shift+Right 5 times -> selects "hello"
    buf.move_home(false);
    assert_eq!(buf.cursor, 0);
    for _ in 0..5 {
        buf.move_right(true);
    }
    assert_eq!(buf.selected_text(), "hello");

    // Non-shift Left collapses to start; Right after selection collapses to end
    buf.move_right(false);
    assert!(!buf.has_selection());
    assert_eq!(buf.cursor, 5);
    buf.move_word_right(true);
    assert_eq!(buf.selected_text(), " ");
    buf.move_left(false);
    assert_eq!(buf.cursor, 5);

    // Cut a partial range in the middle
    buf.set_cursor(6, false);
    buf.set_cursor(12, true);
    assert_eq!(buf.selected_text(), "brave ");
    assert_eq!(buf.cut_selection().as_deref(), Some("brave "));
    assert_eq!(buf.value, "hello GPUI");
    assert_eq!(buf.cursor, 6);

    // Select to End (Shift+End) and delete via Backspace
    buf.move_end(true);
    assert_eq!(buf.selected_text(), "GPUI");
    assert!(buf.backspace());
    assert_eq!(buf.value, "hello ");

    // Ctrl+A selects all; Delete clears it
    buf.select_all();
    assert_eq!(buf.selected_text(), "hello ");
    assert!(buf.delete_forward());
    assert_eq!(buf.value, "");
    assert_eq!(buf.cursor, 0);

    // Masked buffer never leaks via copy or cut
    buf.masked = true;
    buf.set_value("sk-secret-key");
    buf.select_all();
    assert_eq!(buf.copy_selection(), None);
    assert_eq!(buf.cut_selection(), None);
    assert_eq!(buf.value, "sk-secret-key");
}

#[test]
fn test_text_buffer_unicode_multiline_word_line_and_masked_mapping() {
    use crate::ui::text_input::TextBuffer;

    // Single-line strips newlines into spaces and respects max_len without clobbering tail
    let mut single = TextBuffer::new(false);
    single.max_len = Some(10);
    assert!(single.insert_str("ab\ncd"));
    assert_eq!(single.value, "ab cd");
    single.set_cursor(2, false);
    single.set_cursor(3, true); // select the space
    assert!(single.insert_str("1234567890"));
    assert_eq!(single.value, "ab123456cd");
    assert_eq!(single.value.chars().count(), 10);
    assert_eq!(single.cursor, 8);

    // Multiline UTF-8 (Macedonian Cyrillic + emoji)
    let mut multi = TextBuffer::new(true);
    assert!(multi.insert_str("Здраво 👋 свету\r\nВтор ред"));
    assert_eq!(multi.value, "Здраво 👋 свету\nВтор ред");

    // Home / End operate on the current logical line in multiline mode
    multi.move_home(false);
    let line2_start = multi.value.find('\n').unwrap() + 1;
    assert_eq!(multi.cursor, line2_start);
    multi.move_end(true);
    assert_eq!(multi.selected_text(), "Втор ред");

    // Ctrl+Home / Ctrl+End span the full document
    multi.move_doc_start(false);
    assert_eq!(multi.cursor, 0);
    multi.move_doc_end(true);
    assert_eq!(multi.selected_text(), multi.value);

    // Word and line ranges on Cyrillic text
    let word0 = multi.word_range_at(2);
    assert_eq!(&multi.value[word0], "Здраво");
    let line0 = multi.line_range_at(2);
    assert_eq!(&multi.value[line0], "Здраво 👋 свету");

    // Vertical logical navigation with Shift extension
    multi.set_cursor(line2_start, false);
    assert!(multi.move_vertical_logical(true, true));
    assert_eq!(multi.cursor, 0);
    assert_eq!(multi.selected_text(), "Здраво 👋 свету\n");
    assert!(!multi.move_vertical_logical(true, false));

    // Masked display byte <-> value byte mapping roundtrips cleanly for multi-byte UTF-8
    let mut masked = TextBuffer::new(false);
    masked.masked = true;
    masked.set_value("aШ👋z");
    assert_eq!(masked.display_text(), "••••");
    for (byte_idx, _) in masked.value.char_indices() {
        let disp = masked.value_byte_to_display_byte(byte_idx);
        assert_eq!(masked.display_byte_to_value_byte(disp), byte_idx);
    }
    let end_disp = masked.value_byte_to_display_byte(masked.value.len());
    assert_eq!(end_disp, masked.display_text().len());
    assert_eq!(
        masked.display_byte_to_value_byte(end_disp),
        masked.value.len()
    );
}

#[test]
fn test_titlebar_colorref_conversion() {
    use crate::theme::{UtterTheme, rgba_to_colorref};

    let light = UtterTheme::light();
    // sidebar #edf2f7 -> R=0xed, G=0xf2, B=0xf7 -> COLORREF 0x00F7F2ED
    assert_eq!(rgba_to_colorref(light.sidebar), 0x00F7_F2ED);
    // fg #0a2540 -> R=0x0a, G=0x25, B=0x40 -> COLORREF 0x0040250A
    assert_eq!(rgba_to_colorref(light.fg), 0x0040_250A);

    let dark = UtterTheme::dark();
    // sidebar #071c31 -> R=0x07, G=0x1c, B=0x31 -> COLORREF 0x00311C07
    assert_eq!(rgba_to_colorref(dark.sidebar), 0x0031_1C07);
    // fg #f6f9fc -> R=0xf6, G=0xf9, B=0xfc -> COLORREF 0x00FCF9F6
    assert_eq!(rgba_to_colorref(dark.fg), 0x00FC_F9F6);
}

#[test]
fn test_syntax_highlighter_utf8_boundaries_and_languages() {
    use crate::theme::UtterTheme;
    use crate::ui::syntax::CodeText;

    let theme = UtterTheme::light();
    let cases = [
        ("python", "\"\"\"😀"),
        ("python", "\"\"\"a\\З"),
        ("python", "'''unterminated — doc"),
        ("python", "def f():\n    \"\"\"ok\"\"\"\n    return 42"),
        ("html", "<p>Don't panic</p>"),
        ("yaml", "msg: it's fine\nkey: value"),
        (
            "rust",
            "let c = '•'; let u = '\\u{2009}'; let s = r#\"a \"b\" c\"#; #[doc = \"a]b\"] fn f<'a>() {}",
        ),
        ("c++", "int main() { return 0; }"),
    ];
    for (lang, code) in cases {
        let runs = CodeText::new(code, lang).runs(theme);
        let mut offset = 0usize;
        for run in &runs {
            offset += run.len;
            assert!(
                code.is_char_boundary(offset),
                "run broke UTF-8 boundary at {offset} for ({lang}, {code:?})"
            );
        }
        assert_eq!(
            offset,
            code.len(),
            "run sum mismatch for ({lang}, {code:?})"
        );
    }
}

#[test]
fn test_attachments_image_budget_and_epub_html() {
    use crate::attachments::{fit_attachments_to_budget, strip_html_text};

    let big_img = format!("data:image/png;base64,{}", "A".repeat(160_000));
    let mut atts = vec![
        AttachmentFile {
            id: "img1".into(),
            name: "shot.png".into(),
            kind: "IMAGE".into(),
            size: 120_000,
            chars: 0,
            text: big_img.as_str().into(),
            truncated: None,
            book_meta: None,
            error: None,
        },
        AttachmentFile {
            id: "txt1".into(),
            name: "notes.txt".into(),
            kind: "TXT".into(),
            size: 100,
            chars: 11,
            text: "hello world".into(),
            truncated: None,
            book_meta: None,
            error: None,
        },
    ];
    let trimmed = fit_attachments_to_budget(&mut atts, false);
    assert!(!trimmed);
    assert_eq!(atts[0].text.len(), big_img.len());
    assert_eq!(&*atts[1].text, "hello world");

    // HTML5 void tags and named HTML entities must not drop chapter text.
    let html = r#"<html><head><meta charset="utf-8"><link rel="stylesheet"></head><body><p>Hello&nbsp;&mdash; world&rsquo;s best<br>line two</p></body></html>"#;
    let stripped = strip_html_text(html);
    assert!(
        stripped.contains("Hello — world’s best"),
        "got: {stripped:?}"
    );
    assert!(stripped.contains("line two"), "got: {stripped:?}");
}

#[test]
fn test_markdown_blocks_in_lists_nested_quotes_and_tables() {
    use crate::ui::markdown::{Block, MarkdownCache, parse_markdown};

    let list_with_code = "1. First step:\n\n   ```bash\n   cargo test\n   ```\n\n2. Second step";
    let blocks = parse_markdown(list_with_code);
    assert!(
        matches!(&blocks[0], Block::List { .. }),
        "list item must precede nested code block: {blocks:?}"
    );
    assert!(
        matches!(&blocks[1], Block::CodeBlock { .. }),
        "code block must appear after leading list item: {blocks:?}"
    );

    let nested_quote = "> Outer start\n>> Inner quote\n> Outer end";
    let q_blocks = parse_markdown(nested_quote);
    assert_eq!(q_blocks.len(), 1);
    if let Block::BlockQuote { spans } = &q_blocks[0] {
        let joined: String = spans.iter().map(|s| s.text.as_str()).collect();
        assert!(
            joined.contains("Outer start")
                && joined.contains("Inner quote")
                && joined.contains("Outer end")
        );
    } else {
        panic!("expected single merged BlockQuote");
    }

    let table = "| Name | Value |\n|---|---|\n| **Bold** | `code`<br>next |";
    let t_blocks = parse_markdown(table);
    if let Block::Table { headers, rows } = &t_blocks[0] {
        assert_eq!(headers.len(), 2);
        assert!(rows[0][0].iter().any(|s| s.bold && s.text == "Bold"));
        assert!(rows[0][1].iter().any(|s| s.code && s.text == "code"));
        assert!(rows[0][1].iter().any(|s| s.text == "\n"));
    } else {
        panic!("expected Block::Table");
    }

    // The cache stays within its byte budget however many messages it sees
    let budget = 16 * 1024;
    let mut cache = MarkdownCache::new(budget);
    for i in 0..520 {
        let text = format!("Paragraph number {i}\n\n{}", "word ".repeat(40));
        assert_eq!(
            *cache.blocks(&format!("m{i}"), &text),
            parse_markdown(&text)
        );
        assert!(cache.bytes() <= budget);
    }
}

#[test]
fn test_text_buffer_undo_redo_and_max_len_safety() {
    use crate::ui::text_input::TextBuffer;

    let mut buf = TextBuffer::new(false);
    buf.max_len = Some(5);
    assert!(buf.insert_str("abc"));
    assert!(buf.insert_str("de"));
    assert_eq!(buf.value, "abcde");
    assert!(buf.undo());
    assert_eq!(buf.value, "abc");
    assert!(buf.redo());
    assert_eq!(buf.value, "abcde");
    // Typing when already at max_len must not modify buffer or wipe redo after undo
    assert!(buf.undo());
    assert!(buf.redo());
    assert!(!buf.insert_str("z"));
    assert_eq!(buf.value, "abcde");

    // Word deletion
    let mut b2 = TextBuffer::new(false);
    b2.set_value("hello world rust");
    assert!(b2.delete_word_backward());
    assert_eq!(b2.value, "hello world ");
    b2.set_cursor(0, false);
    assert!(b2.delete_word_forward());
    assert_eq!(b2.value, "world ");
}

#[test]
fn test_hover_set_read_only_idle_and_easing() {
    use crate::models::MotionMode;
    use crate::ui::animations::{HOVER_CONTROL, HoverSet};

    let mut hs = HoverSet::default();
    assert_eq!(hs.progress("btn:1", HOVER_CONTROL), 0.0);
    assert!(!hs.is_animating());

    hs.set("btn:1", true);
    assert!(hs.is_animating());
    hs.tick(0.08, MotionMode::Full);
    let mid = hs.progress("btn:1", HOVER_CONTROL);
    assert!(mid > 0.0 && mid <= 1.0);

    hs.set("btn:1", false);
    for _ in 0..30 {
        hs.tick(0.05, MotionMode::Full);
    }
    assert_eq!(hs.progress("btn:1", HOVER_CONTROL), 0.0);
    assert!(!hs.is_animating());
}

#[test]
fn test_security_and_edge_case_regressions() {
    use crate::api::{ToolCallAccumulator, apply_tool_call_delta, flush_tool_calls};
    use crate::compaction::sanitize_tool_pairing;
    use crate::harness::fs_read::glob_to_regex;
    use crate::harness::permission::{Decision, Effect, PermissionEngine, Rule, Scope, glob_match};
    use serde_json::json;
    use std::collections::HashMap;

    // 1. Windows reserved filenames (DOS device names are Windows-only; Unix allows e.g. aux.rs)
    if cfg!(windows) {
        assert_eq!(sanitize_filename("CON.html").as_deref(), Some("_CON.html"));
        assert_eq!(sanitize_filename("nul").as_deref(), Some("_nul"));
    } else {
        assert_eq!(sanitize_filename("CON.html").as_deref(), Some("CON.html"));
        assert_eq!(sanitize_filename("nul").as_deref(), Some("nul"));
    }

    // 2. Title preserves snake_case and capitalizes Cyrillic
    assert_eq!(
        title_from("Fix build_api_messages bug"),
        "Fix build_api_messages bug"
    );
    assert_eq!(title_from("здраво свету"), "Здраво свету");

    // 3. URL safety: reject loopback/private/userinfo
    assert!(safe_http_url("http://127.0.0.1:8080/admin").is_none());
    assert!(safe_http_url("http://localhost/secret").is_none());
    assert!(safe_http_url("https://user:pass@example.com/").is_none());

    // 5. Tool call delta without index & repeated name
    let mut accum: HashMap<u16, ToolCallAccumulator> = HashMap::new();
    apply_tool_call_delta(
        &mut accum,
        &json!({
            "tool_calls": [
                {"id": "c1", "function": {"name": "read_file", "arguments": "{\"path\":"}},
                {"id": "c2", "function": {"name": "list_dir", "arguments": "{}"}}
            ]
        }),
    );
    apply_tool_call_delta(
        &mut accum,
        &json!({
            "tool_calls": [
                {"id": "c1", "function": {"name": "read_file", "arguments": "\"a.rs\"}"}}
            ]
        }),
    );
    let calls = flush_tool_calls(&mut accum);
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].name, "read_file");
    assert_eq!(calls[1].name, "list_dir");

    // 6. Orphaned Role::Tool stripped by sanitize_tool_pairing
    let cleaned = sanitize_tool_pairing(vec![
        ModelMessage {
            role: Role::Tool,
            content: "orphan".into(),
            images: Vec::new(),
            tool_call_id: Some("call_x".into()),
            tool_calls: None,
            responses_reasoning: None,
        },
        ModelMessage {
            role: Role::User,
            content: "hi".into(),
            images: Vec::new(),
            tool_call_id: None,
            tool_calls: None,
            responses_reasoning: None,
        },
    ]);
    assert_eq!(cleaned.len(), 1);
    assert_eq!(cleaned[0].role, Role::User);

    // 7. Harness permission engine hardening
    assert!(!glob_match("*a*a*a*a*a*a*a*a*a*b", &"a".repeat(60)));
    let dir = std::env::temp_dir().join(format!("utter-sec-test-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let root_s = dir.to_string_lossy().to_string();
    let mut engine = PermissionEngine::new(
        vec![dir.clone()],
        vec![
            Rule::new("read_file", &format!("{root_s}\\*"), Effect::Allow),
            Rule::new("read_file", "*.env", Effect::Deny),
            Rule::new("bash", "*", Effect::Allow),
        ],
    );
    // Deny rule beats longer Allow rule
    assert_eq!(
        engine.decide(
            "read_file",
            &json!({"path": dir.join(".env").to_string_lossy()})
        ),
        Decision::Deny
    );
    // Optional path on list_dir/glob/grep defaults to root (Ask, not Deny)
    assert_eq!(engine.decide("list_dir", &json!({})), Decision::Ask);
    assert_eq!(
        engine.decide("glob", &json!({"pattern": "**/*.rs"})),
        Decision::Ask
    );
    // Chained shell command always forces Ask
    assert_eq!(
        engine.decide("bash", &json!({"command": "git status; rm -rf ."})),
        Decision::Ask
    );
    // Bash refuses Scope::Always
    assert!(
        engine
            .grant("bash", &json!({"command": "git status"}), Scope::Always)
            .is_none()
    );
    // glob_to_regex handles **.rs, src/**, and backslashes
    assert!(glob_to_regex("**.rs").unwrap().is_match("src/main.rs"));
    assert!(glob_to_regex("src/**").unwrap().is_match("src/a/b.rs"));
    assert!(
        glob_to_regex(r"src\**\*.rs")
            .unwrap()
            .is_match("src/ui/app.rs")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_motion_theme_crossfade_keeps_workspace_ink_legible() {
    use crate::theme::{UtterTheme, blend_themes};
    use gpui::Rgba;

    fn luma(color: Rgba) -> f32 {
        let [r, g, b] = [color.r, color.g, color.b].map(|c| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    for dark in [
        UtterTheme::dark(),
        UtterTheme::midnight(),
        UtterTheme::cursor(),
        UtterTheme::cursor().with_contrast(true),
    ] {
        let light = UtterTheme::light();
        for (from, to) in [(light, dark), (dark, light)] {
            for frame in 1..64 {
                let theme = blend_themes(from, to, frame as f32 / 64.0);
                for ink in [theme.fg, theme.muted, theme.accent_ink] {
                    for surface in [
                        theme.bg,
                        theme.sidebar,
                        theme.surface,
                        theme.surface_2,
                        theme.card_bg,
                    ] {
                        let (y, z) = (luma(ink), luma(surface));
                        let ratio = (y.max(z) + 0.05) / (y.min(z) + 0.05);
                        assert!(ratio >= 4.0, "lost ink contrast at frame {frame}: {ratio}");
                    }
                }
            }
        }
    }
}

#[test]
fn test_theme_blend_dark_factor_and_smooth_shadows() {
    use crate::theme::{UtterTheme, blend_themes};

    let light = UtterTheme::light();
    let dark = UtterTheme::dark();
    for &t in &[0.0f32, 0.25, 0.5, 0.75, 1.0] {
        let blended = blend_themes(light, dark, t);
        assert!(
            (blended.dark_factor - t).abs() < 1e-4,
            "dark_factor mismatch at t={t}: {}",
            blended.dark_factor
        );
    }

    let before = blend_themes(light, dark, 0.45);
    let after = blend_themes(light, dark, 0.55);
    for (s_a, s_b) in [
        (before.shadow_md(), after.shadow_md()),
        (before.shadow_cta(), after.shadow_cta()),
    ] {
        assert_eq!(s_a.len(), s_b.len());
        for (a, b) in s_a.iter().zip(s_b.iter()) {
            assert!((a.color.a - b.color.a).abs() < 0.10);
            assert!((a.color.l - b.color.l).abs() < 0.10);
        }
    }
}

#[test]
fn test_normalize_shortcut_key_ascii_and_passthrough() {
    use crate::ui::text_input::normalize_shortcut_key;

    assert_eq!(normalize_shortcut_key("K").as_ref(), "k");
    assert_eq!(normalize_shortcut_key("f").as_ref(), "f");
    assert_eq!(normalize_shortcut_key("escape").as_ref(), "escape");
}

#[test]
fn test_text_buffer_char_class_word_boundaries_and_space_undo() {
    use crate::ui::text_input::TextBuffer;

    let mut path_buf = TextBuffer::new(false);
    path_buf.set_value("src/ui/app.rs");
    path_buf.set_cursor("src/ui/app.rs".len(), false);

    assert!(path_buf.delete_word_backward());
    assert_eq!(path_buf.value, "src/ui/app.");
    assert!(path_buf.delete_word_backward());
    assert_eq!(path_buf.value, "src/ui/app");
    assert!(path_buf.delete_word_backward());
    assert_eq!(path_buf.value, "src/ui/");
    assert!(path_buf.delete_word_backward());
    assert_eq!(path_buf.value, "src/ui");

    let mut typed = TextBuffer::new(false);
    for ch in ["h", "i", " ", "t", "h", "e", "r", "e"] {
        assert!(typed.insert_str(ch));
    }
    assert_eq!(typed.value, "hi there");
    assert!(typed.undo());
    assert_eq!(typed.value, "hi ");
    assert!(typed.undo());
    assert_eq!(typed.value, "");
    assert!(!typed.undo());
    assert!(typed.redo());
    assert_eq!(typed.value, "hi ");
    assert!(typed.redo());
    assert_eq!(typed.value, "hi there");
}

#[test]
fn test_restore_backup_file_roundtrip_and_rejects_outside_backups_dir() {
    use crate::harness::fs_write::{EditTool, RestoreOutcome, restore_backup_file};
    use crate::harness::registry::{Tool, ToolContext};
    use crate::harness::test_unique_id;
    use serde_json::json;
    use std::sync::{Arc, atomic::AtomicBool};
    use std::time::{Duration, Instant};

    let dir = std::env::temp_dir().join(format!(
        "utter-restore-test-{}-{}",
        std::process::id(),
        test_unique_id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dunce::canonicalize(dir).unwrap();
    let engine = crate::harness::PermissionEngine::new(vec![dir.clone()], Vec::new());
    let target = dir.join("sample.txt");
    let outside_backup = dir.join("outside.bak");
    std::fs::write(&target, "alpha\nbeta\ngamma\n").unwrap();
    std::fs::write(&outside_backup, "evil\n").unwrap();

    assert!(
        restore_backup_file(&engine, &target, &outside_backup, None, None, false, None).is_err()
    );
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "alpha\nbeta\ngamma\n"
    );

    let ctx = ToolContext {
        roots: vec![dir.clone()],
        cancel: Arc::new(AtomicBool::new(false)),
        deadline: Instant::now() + Duration::from_secs(10),
        shell_timeout: Duration::from_secs(10),
        web: Default::default(),
    };
    let res = EditTool
        .execute(
            &json!({
                "path": target.to_string_lossy(),
                "old_string": "beta",
                "new_string": "BETA"
            }),
            &ctx,
        )
        .unwrap();
    assert!(!res.is_error);
    assert!(
        res.target_path.is_some(),
        "missing target_path; content={:?}, data_dir={:?}",
        res.content,
        crate::storage::data_dir()
    );
    let backup = res.backup_path.expect("backup_path");
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "alpha\nBETA\ngamma\n"
    );

    let outcome = restore_backup_file(
        &engine,
        &target,
        std::path::Path::new(&backup),
        res.pre_write_hash,
        res.post_write_hash,
        false,
        None,
    )
    .unwrap();
    assert!(matches!(outcome, RestoreOutcome::Restored(None)));
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "alpha\nbeta\ngamma\n"
    );

    let _ = std::fs::remove_file(&backup);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_safe_http_url_blocks_ipv4_mapped_and_obfuscated_hosts() {
    for url in [
        "http://[::ffff:127.0.0.1]/",
        "http://[::ffff:192.168.0.1]/",
        "http://[::127.0.0.1]/", // deprecated IPv4-compatible form
        "http://localhost./x",
        "http://localhost/",
        "http://2130706433/",
        "http://0x7f000001/",
        "http://0177.0.0.1/",
        "http://10.0.0.1/",
    ] {
        assert!(safe_http_url(url).is_none(), "{url} should be rejected");
    }
    assert!(safe_http_url("https://example.com/path").is_some());
    assert!(safe_http_url("https://[2606:4700::6810:85e5]/").is_some());
}

#[test]
fn test_null_error_is_not_fatal_and_tool_delta_guards() {
    use crate::api::{
        ToolCallAccumulator, apply_tool_call_delta, extract_error_message, flush_tool_calls,
    };
    use std::collections::HashMap;

    // `"error": null` on a healthy chunk is not an error — and neither are the
    // other gateway-echo shapes (`{}`, `""`, `0`, `false`, `{"message": null}`).
    let val = serde_json::json!({"error": null, "choices": []});
    assert_eq!(extract_error_message(&val), None);
    for err in [
        serde_json::json!({}),
        serde_json::json!(""),
        serde_json::json!(0),
        serde_json::json!(false),
        serde_json::json!({"message": null}),
        serde_json::json!({"message": ""}),
    ] {
        let val = serde_json::json!({ "error": err });
        assert_eq!(extract_error_message(&val), None, "err: {err}");
    }
    let val = serde_json::json!({"error": {"message": "boom"}});
    assert_eq!(extract_error_message(&val), Some("boom"));
    let val = serde_json::json!({"error": "rate limited"});
    assert_eq!(extract_error_message(&val), Some("rate limited"));

    // An index wider than u16 is dropped, not wrapped onto slot 0.
    let mut accum: HashMap<u16, ToolCallAccumulator> = HashMap::new();
    apply_tool_call_delta(
        &mut accum,
        &serde_json::json!({
            "tool_calls": [
                {"index": 65536, "id": "x", "function": {"name": "read_file", "arguments": "{}"}}
            ]
        }),
    );
    assert!(accum.is_empty());

    // Slot-space saturation terminates instead of spinning forever.
    let mut accum: HashMap<u16, ToolCallAccumulator> = HashMap::new();
    for i in 0..5000u32 {
        apply_tool_call_delta(
            &mut accum,
            &serde_json::json!({
                "tool_calls": [
                    {"id": format!("c{i}"), "function": {"name": "read_file", "arguments": "{}"}}
                ]
            }),
        );
    }
    assert_eq!(accum.len(), 4096);

    // Synthetic tool-call ids differ across flushes (strict providers reject
    // duplicate tool_call ids in one request with HTTP 400).
    let mut accum: HashMap<u16, ToolCallAccumulator> = HashMap::new();
    apply_tool_call_delta(
        &mut accum,
        &serde_json::json!({"tool_calls": [{"function": {"name": "read_file", "arguments": "{}"}}]}),
    );
    let first = flush_tool_calls(&mut accum);
    apply_tool_call_delta(
        &mut accum,
        &serde_json::json!({"tool_calls": [{"function": {"name": "read_file", "arguments": "{}"}}]}),
    );
    let second = flush_tool_calls(&mut accum);
    assert_eq!(first.len(), 1);
    assert_eq!(second.len(), 1);
    assert_ne!(first[0].id, second[0].id);
    assert!(first[0].id.starts_with("call_"));

    // Index-less AND id-less continuation fragments merge into the single
    // pending call (providers that omit `index` send id+name once, then bare
    // argument chunks) — they must not allocate name-less slots whose
    // arguments get dropped at flush.
    let mut accum: HashMap<u16, ToolCallAccumulator> = HashMap::new();
    apply_tool_call_delta(
        &mut accum,
        &serde_json::json!({"tool_calls": [
            {"id": "c9", "function": {"name": "read_file", "arguments": "{\"pa"}}
        ]}),
    );
    apply_tool_call_delta(
        &mut accum,
        &serde_json::json!({"tool_calls": [
            {"function": {"arguments": "th\": \"a.rs\"}"}}
        ]}),
    );
    apply_tool_call_delta(
        &mut accum,
        &serde_json::json!({"tool_calls": [
            {"function": {"arguments": " // tail"}}
        ]}),
    );
    let calls = flush_tool_calls(&mut accum);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "c9");
    assert_eq!(calls[0].arguments, "{\"path\": \"a.rs\"} // tail");
}

#[test]
fn test_sanitize_tool_pairing_dedupes_duplicate_tool_replies() {
    use crate::compaction::{ModelToolCall, ModelToolFunction, sanitize_tool_pairing};

    let tool = |content: &str| ModelMessage {
        role: Role::Tool,
        content: content.into(),
        images: Vec::new(),
        tool_call_id: Some("call_1".into()),
        tool_calls: None,
        responses_reasoning: None,
    };
    let cleaned = sanitize_tool_pairing(vec![
        ModelMessage {
            role: Role::Assistant,
            content: String::new(),
            images: Vec::new(),
            tool_call_id: None,
            tool_calls: Some(vec![ModelToolCall {
                id: "call_1".into(),
                call_type: "function".into(),
                function: ModelToolFunction {
                    name: "read_file".into(),
                    arguments: "{}".into(),
                },
            }]),
            responses_reasoning: None,
        },
        tool("first reply"),
        tool("duplicate reply"),
        ModelMessage {
            role: Role::User,
            content: "next".into(),
            images: Vec::new(),
            tool_call_id: None,
            tool_calls: None,
            responses_reasoning: None,
        },
    ]);
    // Assistant + exactly one tool reply + user.
    assert_eq!(cleaned.len(), 3);
    assert_eq!(cleaned.iter().filter(|m| m.role == Role::Tool).count(), 1);
    assert_eq!(cleaned[1].content, "first reply");
}

#[test]
fn test_book_context_budget_respects_conversation_cap() {
    // Window-derived budget (3 chars/token) clamped to [48k, 760k].
    assert_eq!(compute_book_context_budget(None, 0), 720_000);
    assert_eq!(compute_book_context_budget(Some(100_000), 0), 300_000);
    // Near the 820k ceiling the hard cap wins: the 48k floor must not push
    // the conversation past its budget.
    let used = 820_000 - 24_000 - 10;
    assert_eq!(compute_book_context_budget(None, used), 10);
}

#[test]
fn test_sanitize_chat_id_caps_stem_length() {
    let long_a = "a".repeat(250);
    let long_b = "b".repeat(250);
    let sa = sanitize_chat_id(&long_a);
    let sb = sanitize_chat_id(&long_b);
    // Stems are capped so the filename stays well under MAX_PATH...
    assert!(sa.chars().count() <= 64 + 9, "stem too long: {sa}");
    // ...but distinct long ids still map to distinct files.
    assert_ne!(sa, sb);
    // Short ids keep their exact form (no spurious hash suffix).
    assert_eq!(sanitize_chat_id("my-chat_01"), "my-chat_01");
}

#[test]
fn test_theme_modes_and_new_settings() {
    use crate::models::{PersistedState, Settings};
    use crate::theme::{ThemeLook, ThemeMode, UtterTheme};

    // Auto resolves via the OS appearance; explicit modes resolve to themselves.
    assert_eq!(ThemeMode::Auto.resolve(true), ThemeLook::Dark);
    assert_eq!(ThemeMode::Auto.resolve(false), ThemeLook::Light);
    assert_eq!(ThemeMode::Midnight.resolve(false), ThemeLook::Midnight);
    assert_eq!(ThemeMode::Cursor.resolve(false), ThemeLook::Cursor);
    assert_eq!(ThemeMode::Paper.resolve(true), ThemeLook::Paper);
    assert_eq!(ThemeMode::Stone.resolve(true), ThemeLook::Stone);
    assert_eq!(ThemeMode::Graphite.resolve(false), ThemeLook::Graphite);
    assert_eq!(ThemeMode::Espresso.resolve(false), ThemeLook::Espresso);
    assert_eq!(ThemeMode::Pine.resolve(false), ThemeLook::Pine);
    assert_eq!(ThemeMode::Arctic.resolve(false), ThemeLook::Arctic);
    assert_eq!(ThemeMode::Obsidian.resolve(false), ThemeLook::Obsidian);
    assert_eq!(ThemeMode::Light.resolve(true), ThemeLook::Light);

    // Quick toggle always lands on an explicit mode.
    assert_eq!(ThemeMode::Paper.quick_toggle(true), ThemeMode::Dark);
    assert_eq!(ThemeMode::Stone.quick_toggle(true), ThemeMode::Dark);
    assert_eq!(ThemeMode::Dark.quick_toggle(false), ThemeMode::Light);
    assert_eq!(ThemeMode::Midnight.quick_toggle(false), ThemeMode::Light);
    assert_eq!(ThemeMode::Cursor.quick_toggle(false), ThemeMode::Light);
    assert_eq!(ThemeMode::Graphite.quick_toggle(false), ThemeMode::Light);
    assert_eq!(ThemeMode::Espresso.quick_toggle(false), ThemeMode::Light);
    assert_eq!(ThemeMode::Pine.quick_toggle(false), ThemeMode::Light);
    assert_eq!(ThemeMode::Arctic.quick_toggle(false), ThemeMode::Light);
    assert_eq!(ThemeMode::Obsidian.quick_toggle(false), ThemeMode::Light);
    assert_eq!(ThemeMode::Auto.quick_toggle(true), ThemeMode::Light);
    assert_eq!(ThemeMode::Auto.quick_toggle(false), ThemeMode::Dark);

    assert!(ThemeMode::Paper.is_light_preset());
    assert!(ThemeMode::Stone.is_light_preset());
    assert!(ThemeMode::Obsidian.is_dark_preset());
    assert!(!ThemeMode::Obsidian.is_light_preset());

    // Midnight is a distinct dark palette in the same family; Cursor is neutral obsidian + warm peach.
    let mid = UtterTheme::midnight();
    let dark = UtterTheme::dark();
    let cursor = UtterTheme::cursor();
    assert!(mid.is_dark());
    assert_eq!(mid.mode, ThemeLook::Midnight);
    assert_ne!(mid.bg, dark.bg);
    assert_eq!(mid.accent, dark.accent);
    assert_eq!(mid.dark_factor, dark.dark_factor);
    assert!(cursor.is_dark());
    assert_eq!(cursor.mode, ThemeLook::Cursor);
    assert_eq!(UtterTheme::hex_rgb(cursor.bg), "#101010");
    assert_eq!(UtterTheme::hex_rgb(cursor.fg), "#FFFFFF");
    assert_eq!(UtterTheme::hex_rgb(cursor.accent), "#FFC799");
    assert_eq!(cursor.dark_factor, dark.dark_factor);

    // Persisted preference serializes to the lowercase slug.
    assert_eq!(serde_json::to_string(&ThemeMode::Auto).unwrap(), "\"auto\"");
    assert_eq!(
        serde_json::to_string(&ThemeMode::Midnight).unwrap(),
        "\"midnight\""
    );
    assert_eq!(
        serde_json::to_string(&ThemeMode::Cursor).unwrap(),
        "\"cursor\""
    );
    assert_eq!(
        serde_json::from_str::<ThemeMode>("\"cursor\"").unwrap(),
        ThemeMode::Cursor
    );
    assert_eq!(
        serde_json::to_string(&ThemeMode::Obsidian).unwrap(),
        "\"obsidian\""
    );
    assert_eq!(
        serde_json::from_str::<ThemeMode>("\"obsidian\"").unwrap(),
        ThemeMode::Obsidian
    );
    // Legacy persisted values still deserialize.
    assert_eq!(
        serde_json::from_str::<ThemeMode>("\"dark\"").unwrap(),
        ThemeMode::Dark
    );

    // PersistedState roundtrips open tabs; a missing field defaults empty.
    let state = serde_json::json!({
        "conversations": [], "activeId": null, "settings": {}, "theme": "auto",
        "sidebarCollapsed": false, "introSeen": true,
        "openTabs": ["a", "b"],
    });
    let parsed: PersistedState = serde_json::from_value(state).unwrap();
    assert_eq!(parsed.open_tabs, vec!["a".to_string(), "b".to_string()]);
    let no_tabs = serde_json::json!({
        "conversations": [], "activeId": null, "settings": {}, "theme": "light",
        "sidebarCollapsed": false, "introSeen": false,
    });
    let parsed: PersistedState = serde_json::from_value(no_tabs).unwrap();
    assert!(parsed.open_tabs.is_empty());

    // send_on_enter defaults to true when absent.
    let s: Settings = serde_json::from_value(serde_json::json!({})).unwrap();
    assert!(s.send_on_enter);
    let s: Settings = serde_json::from_value(serde_json::json!({ "sendOnEnter": false })).unwrap();
    assert!(!s.send_on_enter);
}

#[test]
fn test_new_slash_commands_parse_and_match() {
    let p = parse_slash_command("/theme midnight").unwrap();
    assert_eq!(p.id, SlashCommandId::Theme);
    assert_eq!(p.args, "midnight");
    let p = parse_slash_command("/new").unwrap();
    assert_eq!(p.id, SlashCommandId::New);
    assert!(p.args.is_empty());
    let p = parse_slash_command("/rename My Trip").unwrap();
    assert_eq!(p.id, SlashCommandId::Rename);
    assert_eq!(p.args, "My Trip");
    let p = parse_slash_command("/fork Alt Approach").unwrap();
    assert_eq!(p.id, SlashCommandId::Fork);
    assert_eq!(p.args, "Alt Approach");
    let p = parse_slash_command("/export").unwrap();
    assert_eq!(p.id, SlashCommandId::Export);
    let p = parse_slash_command("/goal ship tests and verify").unwrap();
    assert_eq!(p.id, SlashCommandId::Goal);
    assert_eq!(p.args, "ship tests and verify");
    let p = parse_slash_command("/switch luna-6").unwrap();
    assert_eq!(p.id, SlashCommandId::Switch);
    assert_eq!(p.args, "luna-6");
    let p = parse_slash_command("/effort high").unwrap();
    assert_eq!(p.id, SlashCommandId::Effort);
    assert_eq!(p.args, "high");
    let p = parse_slash_command("/usage accounts").unwrap();
    assert_eq!(p.id, SlashCommandId::Usage);
    assert_eq!(p.args, "accounts");
    assert!(parse_slash_command("/unknown-thing").is_none());

    // Menu fuzzy matching covers the new commands.
    let (q, cmds) = match_slash_menu("/th").unwrap();
    assert_eq!(q, "th");
    assert!(cmds.iter().any(|c| c.id == SlashCommandId::Theme));
    let (_, cmds) = match_slash_menu("/re").unwrap();
    assert!(cmds.iter().any(|c| c.id == SlashCommandId::Rename));
    let (_, cmds) = match_slash_menu("/fo").unwrap();
    assert!(cmds.iter().any(|c| c.id == SlashCommandId::Fork));
    let (_, cmds) = match_slash_menu("/e").unwrap();
    assert!(cmds.iter().any(|c| c.id == SlashCommandId::Export));
    assert!(cmds.iter().any(|c| c.id == SlashCommandId::Effort));
    let (_, cmds) = match_slash_menu("/go").unwrap();
    assert!(cmds.iter().any(|c| c.id == SlashCommandId::Goal));
    let (_, cmds) = match_slash_menu("/sw").unwrap();
    assert!(cmds.iter().any(|c| c.id == SlashCommandId::Switch));
    let (_, cmds) = match_slash_menu("/us").unwrap();
    assert!(cmds.iter().any(|c| c.id == SlashCommandId::Usage));
    // Every command has a distinct trigger.
    let mut triggers: Vec<&str> = crate::commands::SLASH_COMMANDS
        .iter()
        .map(|c| c.trigger)
        .collect();
    triggers.sort_unstable();
    triggers.dedup();
    assert_eq!(
        triggers.len(),
        crate::commands::SLASH_COMMANDS.len(),
        "duplicate slash triggers"
    );
}

#[test]
fn test_settings_slash_command() {
    let p = parse_slash_command("/settings").unwrap();
    assert_eq!(p.id, SlashCommandId::Settings);
    assert!(p.args.is_empty());

    let p = parse_slash_command("/settings appearance").unwrap();
    assert_eq!(p.id, SlashCommandId::Settings);
    assert_eq!(p.args, "appearance");

    let (q, cmds) = match_slash_menu("/set").unwrap();
    assert_eq!(q, "set");
    assert!(cmds.iter().any(|c| c.id == SlashCommandId::Settings));
}

#[test]
fn imports_discard_system_messages_and_local_restore_capabilities() {
    let raw = r#"[{"id":"chat","createdAt":1,"updatedAt":2,"title":"Test","folder":"Work","messages":[
        {"id":"one","role":"system","content":"private instructions"},
        {"id":"two","role":"assistant","content":"result","toolInfo":{"name":"edit","args":"file","running":true,"isError":false,"targetPath":"local","backupPath":"backup","createdFile":true,"accepted":true}}
    ]}]"#;
    let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::write(&path, raw).unwrap();
    let chats = read_import_json(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(chats[0].folder.is_none());
    let messages = &chats[0].messages;
    assert_eq!(messages.len(), 1);
    assert_ne!(messages[0].id, "two");
    let info = messages[0].tool_info.as_ref().unwrap();
    assert!(!info.running && info.target_path.is_none() && info.backup_path.is_none());
    assert!(!info.created_file && !info.accepted);
}

#[test]
fn upgraded_docx_and_epub_readers_preserve_entities() {
    use std::io::Write;
    use zip::{ZipWriter, write::SimpleFileOptions};
    for (extension, files) in [
        (
            "docx",
            vec![(
                "word/document.xml",
                "<w:p><w:t>A &amp; B &#x3C; C</w:t></w:p>",
            )],
        ),
        (
            "epub",
            vec![
                (
                    "META-INF/container.xml",
                    r#"<rootfile full-path="index.opf"/>"#,
                ),
                (
                    "index.opf",
                    r#"<package><title>One &amp; Two</title><item id="a" href="a.xhtml"/><itemref idref="a"/></package>"#,
                ),
                ("a.xhtml", "<p>A &amp; B &#x3C; C</p>"),
            ],
        ),
    ] {
        let path = std::env::temp_dir().join(format!("{}.{}", uuid::Uuid::new_v4(), extension));
        let mut writer = ZipWriter::new(std::fs::File::create(&path).unwrap());
        for (name, contents) in files {
            writer
                .start_file(name, SimpleFileOptions::default())
                .unwrap();
            writer.write_all(contents.as_bytes()).unwrap();
        }
        drop(writer.finish().unwrap());
        let result = crate::attachments::extract_attachment(&path, true).unwrap();
        std::fs::remove_file(path).unwrap();
        assert!(result.text.contains("A & B < C"), "{}", result.text);
        if extension == "epub" {
            assert_eq!(
                result.book_meta.unwrap().title.as_deref(),
                Some("One & Two")
            );
        }
    }
}
