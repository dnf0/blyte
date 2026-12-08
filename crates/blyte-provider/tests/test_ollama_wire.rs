//! The Ollama Cloud / custom host request/response wire mapping and model discovery, tested without a network.
//!
//! Wire translations are tested offline to verify formatting, role mappings, tool handling,
//! token usage accounting, and model listing without requiring live credentials or network access.

use std::sync::Mutex;

use blyte_provider::ollama::Ollama;
use blyte_provider::{Message, Provider, ProviderError, Request, ToolSpec, Usage, UserPart};
use serde_json::json;

/// Lock to serialize tests modifying process-wide environment variables.
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn ollama_cloud() -> Ollama {
    std::env::set_var("OLLAMA_API_KEY", "test-key-not-real");
    std::env::remove_var("OLLAMA_HOST");
    std::env::remove_var("BLYTE_MODEL");
    Ollama::from_env().unwrap()
}

fn tool() -> ToolSpec {
    ToolSpec {
        name: "bash".into(),
        description: "Run a bash command".into(),
        parameters: json!({"type":"object","properties":{"cmd":{"type":"string"}}}),
    }
}

#[test]
fn system_instruction_is_placed_in_messages_array_when_present() {
    let _guard = ENV_LOCK.lock().unwrap();
    let req = Request {
        system: "You are a helpful coding assistant.".into(),
        messages: vec![Message::User("hi".into())],
        ..Default::default()
    };
    let b = ollama_cloud().body(&req);
    let msgs = b["messages"].as_array().expect("messages must be an array");
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0]["role"], "system");
    assert_eq!(msgs[0]["content"], "You are a helpful coding assistant.");
    assert_eq!(msgs[1]["role"], "user");
    assert_eq!(msgs[1]["content"], "hi");
    assert_eq!(b["model"], "qwen2.5-coder:32b");
    assert_eq!(b["stream"], false);
}

#[test]
fn empty_system_instruction_is_omitted_from_messages() {
    let _guard = ENV_LOCK.lock().unwrap();
    let req = Request {
        system: "   ".into(),
        messages: vec![Message::User("hi".into())],
        ..Default::default()
    };
    let b = ollama_cloud().body(&req);
    let msgs = b["messages"].as_array().expect("messages must be an array");
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0]["role"], "user");
    assert_eq!(msgs[0]["content"], "hi");
}

#[test]
fn user_and_assistant_messages_wire_formatting() {
    let _guard = ENV_LOCK.lock().unwrap();
    let req = Request {
        messages: vec![
            Message::User("hello".into()),
            Message::Assistant("world".into()),
        ],
        ..Default::default()
    };
    let b = ollama_cloud().body(&req);
    let msgs = b["messages"].as_array().unwrap();
    assert_eq!(msgs[0]["role"], "user");
    assert_eq!(msgs[0]["content"], "hello");
    assert_eq!(msgs[1]["role"], "assistant");
    assert_eq!(msgs[1]["content"], "world");
}

#[test]
fn tool_call_and_tool_result_wire_shape() {
    let _guard = ENV_LOCK.lock().unwrap();
    let req = Request {
        messages: vec![
            Message::User("run ls".into()),
            Message::ToolCall {
                id: "call_123".into(),
                name: "bash".into(),
                arguments: json!({"cmd": "ls -la"}),
                signature: None,
            },
            Message::ToolResult {
                id: "call_123".into(),
                name: "bash".into(),
                content: "Cargo.toml\nsrc\n".into(),
                is_error: false,
                images: Vec::new(),
            },
        ],
        tools: vec![tool()],
        ..Default::default()
    };
    let b = ollama_cloud().body(&req);

    // Assistant tool_calls message
    let msgs = b["messages"].as_array().unwrap();
    assert_eq!(msgs[1]["role"], "assistant");
    assert_eq!(msgs[1]["content"], "");
    let tool_calls = msgs[1]["tool_calls"].as_array().unwrap();
    assert_eq!(tool_calls.len(), 1);
    assert_eq!(tool_calls[0]["id"], "call_123");
    assert_eq!(tool_calls[0]["type"], "function");
    assert_eq!(tool_calls[0]["function"]["name"], "bash");
    assert_eq!(
        tool_calls[0]["function"]["arguments"],
        json!({"cmd": "ls -la"})
    );

    // Tool result message
    assert_eq!(msgs[2]["role"], "tool");
    assert_eq!(msgs[2]["tool_call_id"], "call_123");
    assert_eq!(msgs[2]["content"], "Cargo.toml\nsrc\n");

    // Tools schema
    let tools = b["tools"].as_array().expect("tools must be present");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["type"], "function");
    assert_eq!(tools[0]["function"]["name"], "bash");
    assert_eq!(tools[0]["function"]["description"], "Run a bash command");
    assert_eq!(
        tools[0]["function"]["parameters"],
        json!({"type":"object","properties":{"cmd":{"type":"string"}}})
    );
}

#[test]
fn tools_omitted_when_empty() {
    let _guard = ENV_LOCK.lock().unwrap();
    let b = ollama_cloud().body(&Request {
        messages: vec![Message::User("hi".into())],
        ..Default::default()
    });
    assert!(b.get("tools").is_none());
}

#[test]
fn parses_text_response_and_usage() {
    let v = json!({
        "model": "qwen2.5-coder:32b",
        "created_at": "2026-09-23T10:00:00Z",
        "message": {
            "role": "assistant",
            "content": "Hello! I can help you code."
        },
        "done": true,
        "done_reason": "stop",
        "prompt_eval_count": 42,
        "eval_count": 18
    });
    let r = Ollama::parse(&v).expect("parsing response should succeed");
    assert_eq!(r.text, "Hello! I can help you code.");
    assert!(r.tool_calls.is_empty());
    assert_eq!(r.finish_reason.as_deref(), Some("stop"));
    assert_eq!(
        r.usage,
        Usage {
            input: 42,
            cached: 0,
            cache_write: 0,
            output: 18,
            thinking: 0,
        }
    );
}

#[test]
fn parses_tool_calls_with_object_arguments() {
    let v = json!({
        "model": "qwen2.5-coder:32b",
        "message": {
            "role": "assistant",
            "content": "",
            "tool_calls": [
                {
                    "id": "call_abc",
                    "type": "function",
                    "function": {
                        "name": "bash",
                        "arguments": {
                            "cmd": "git status"
                        }
                    }
                }
            ]
        },
        "done": true,
        "done_reason": "stop"
    });
    let r = Ollama::parse(&v).expect("should parse tool calls");
    assert_eq!(r.tool_calls.len(), 1);
    assert_eq!(r.tool_calls[0].id, "call_abc");
    assert_eq!(r.tool_calls[0].name, "bash");
    assert_eq!(r.tool_calls[0].arguments, json!({"cmd": "git status"}));
    assert_eq!(r.tool_calls[0].signature, None);
}

#[test]
fn parses_tool_calls_with_string_arguments_and_fallback_id() {
    let v = json!({
        "model": "qwen2.5-coder:32b",
        "message": {
            "role": "assistant",
            "content": "Running command...",
            "tool_calls": [
                {
                    "function": {
                        "name": "bash",
                        "arguments": "{\"cmd\":\"cargo test\"}"
                    }
                }
            ]
        },
        "done": true,
        "done_reason": "stop"
    });
    let r = Ollama::parse(&v).expect("should parse string-encoded arguments");
    assert_eq!(r.text, "Running command...");
    assert_eq!(r.tool_calls.len(), 1);
    assert_eq!(r.tool_calls[0].id, "call_0");
    assert_eq!(r.tool_calls[0].name, "bash");
    assert_eq!(r.tool_calls[0].arguments, json!({"cmd": "cargo test"}));
}

#[test]
fn parses_error_response_fails() {
    let v = json!({
        "error": "model 'nonexistent-model' not found"
    });
    let err = Ollama::parse(&v);
    assert!(err.is_err(), "response with error field must fail parsing");
}

#[test]
fn parse_models_list_extracts_models_and_details() {
    let v = json!({
        "models": [
            {
                "name": "qwen2.5-coder:32b",
                "model": "qwen2.5-coder:32b",
                "modified_at": "2026-09-20T00:00:00Z",
                "size": 19284093,
                "details": {
                    "format": "gguf",
                    "family": "qwen2",
                    "parameter_size": "32B",
                    "quantization_level": "Q4_K_M"
                }
            },
            {
                "name": "llama3.3:70b",
                "model": "llama3.3:70b",
                "details": {
                    "parameter_size": "70B"
                }
            }
        ]
    });
    let models = Ollama::parse_models_list(&v).expect("parsing models list should succeed");
    assert_eq!(models.len(), 2);

    assert_eq!(models[0].id, "qwen2.5-coder:32b");
    assert_eq!(models[0].display_name, "qwen2.5-coder:32b");
    assert_eq!(models[0].provider, "ollama");
    assert_eq!(models[0].description.as_deref(), Some("32B, Q4_K_M"));

    assert_eq!(models[1].id, "llama3.3:70b");
    assert_eq!(models[1].display_name, "llama3.3:70b");
    assert_eq!(models[1].provider, "ollama");
    assert_eq!(models[1].description.as_deref(), Some("70B"));
}

#[test]
fn parse_models_list_handles_empty_or_missing_models() {
    let empty = json!({"models": []});
    let models = Ollama::parse_models_list(&empty).expect("empty models array should succeed");
    assert!(models.is_empty());

    let missing = json!({});
    let models = Ollama::parse_models_list(&missing).expect("missing models key should succeed");
    assert!(models.is_empty());
}

#[test]
fn from_env_requires_api_key_or_host() {
    let _guard = ENV_LOCK.lock().unwrap();
    std::env::remove_var("OLLAMA_API_KEY");
    std::env::remove_var("OLLAMA_HOST");
    std::env::remove_var("BLYTE_MODEL");
    assert!(matches!(
        Ollama::from_env(),
        Err(ProviderError::MissingKey("OLLAMA_API_KEY"))
    ));

    std::env::set_var("OLLAMA_API_KEY", "test-key");
    let o = Ollama::from_env().expect("succeeds with API key");
    assert_eq!(o.api_root(), "https://ollama.com/api");
    assert_eq!(o.api_key(), Some("test-key"));
    assert_eq!(o.model_id(), "ollama/qwen2.5-coder:32b");

    std::env::remove_var("OLLAMA_API_KEY");
    std::env::set_var("OLLAMA_HOST", "http://localhost:11434/");
    let o2 = Ollama::from_env().expect("succeeds with host even if key unset");
    assert_eq!(o2.api_root(), "http://localhost:11434/api");
    assert_eq!(o2.api_key(), None);

    std::env::remove_var("OLLAMA_HOST");
}

#[test]
fn from_env_honors_blyte_model() {
    let _guard = ENV_LOCK.lock().unwrap();
    std::env::set_var("OLLAMA_API_KEY", "test-key");
    std::env::set_var("BLYTE_MODEL", "deepseek-coder:33b");
    let o = Ollama::from_env().expect("from_env should succeed");
    assert_eq!(o.model_id(), "ollama/deepseek-coder:33b");

    std::env::remove_var("BLYTE_MODEL");
    let o_default = Ollama::from_env().expect("from_env defaults to qwen2.5-coder:32b");
    assert_eq!(o_default.model_id(), "ollama/qwen2.5-coder:32b");
}

#[test]
fn builder_methods_work() {
    let _guard = ENV_LOCK.lock().unwrap();
    let o = ollama_cloud()
        .with_model("llama3.1:8b")
        .with_api_root("https://custom.ollama.local/api/")
        .with_api_key("custom-key");
    assert_eq!(o.model_id(), "ollama/llama3.1:8b");
    assert_eq!(o.api_root(), "https://custom.ollama.local/api");
    assert_eq!(o.api_key(), Some("custom-key"));
}

#[test]
fn user_parts_wire_shape() {
    let _guard = ENV_LOCK.lock().unwrap();
    let req = Request {
        messages: vec![Message::UserParts(vec![
            UserPart::Text("look".into()),
            UserPart::Image {
                mime_type: "image/png".into(),
                data: std::sync::Arc::from("QUJD"),
            },
        ])],
        ..Default::default()
    };
    let b = ollama_cloud().body(&req);
    assert_eq!(
        b["messages"][0],
        json!({
            "role": "user",
            "content": "look",
            "images": ["QUJD"]
        })
    );
}

#[test]
fn max_output_tokens_sets_options_num_predict_and_streaming_body_sets_stream_true() {
    let _guard = ENV_LOCK.lock().unwrap();
    let p = ollama_cloud();

    let without_limit = p.body(&Request {
        messages: vec![Message::User("hi".into())],
        max_output_tokens: None,
        ..Default::default()
    });
    assert!(without_limit.get("options").is_none());
    assert_eq!(without_limit["stream"], false);

    let with_limit_req = Request {
        messages: vec![Message::User("hi".into())],
        max_output_tokens: Some(12_345),
        ..Default::default()
    };
    let with_limit = p.body(&with_limit_req);
    assert_eq!(with_limit["options"]["num_predict"], 12_345);
    assert_eq!(with_limit["stream"], false);

    let streaming = p.streaming_body(&with_limit_req);
    assert_eq!(streaming["stream"], true);
    assert_eq!(streaming["options"]["num_predict"], 12_345);
}

#[test]
fn parse_ndjson_reader_handles_content_thinking_tool_calls_usage_and_errors() {
    let ndjson = concat!(
        "{\"model\":\"qwen3:14b\",\"message\":{\"role\":\"assistant\",\"content\":\"\",\"thinking\":\"considering...\"},\"done\":false}\n",
        "{\"model\":\"qwen3:14b\",\"message\":{\"role\":\"assistant\",\"content\":\"Hello\"},\"done\":false}\n",
        "{\"model\":\"qwen3:14b\",\"message\":{\"role\":\"assistant\",\"content\":\" world\"},\"done\":false}\n",
        "{\"model\":\"qwen3:14b\",\"message\":{\"role\":\"assistant\",\"content\":\"\",\"tool_calls\":[{\"function\":{\"name\":\"bash\",\"arguments\":{\"cmd\":\"pwd\"}}}]},\"done\":false}\n",
        "{\"model\":\"qwen3:14b\",\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":77,\"eval_count\":23}\n"
    );

    let mut deltas = Vec::new();
    let resp = Ollama::parse_ndjson_reader(std::io::Cursor::new(ndjson.as_bytes()), &mut |d| {
        deltas.push(d.to_string())
    })
    .expect("NDJSON parsing should succeed");

    assert_eq!(deltas, vec!["Hello", " world"]);
    assert_eq!(resp.text, "Hello world");
    assert_eq!(resp.finish_reason.as_deref(), Some("stop"));
    assert_eq!(resp.tool_calls.len(), 1);
    assert_eq!(resp.tool_calls[0].id, "call_0");
    assert_eq!(resp.tool_calls[0].name, "bash");
    assert_eq!(resp.tool_calls[0].arguments, json!({"cmd": "pwd"}));
    assert_eq!(
        resp.usage,
        Usage {
            input: 77,
            cached: 0,
            cache_write: 0,
            output: 23,
            thinking: 0,
        }
    );

    let truncated = "{\"model\":\"qwen3:14b\",\"message\":{\"role\":\"assistant\",\"content\":\"cut\"},\"done\":false}\n";
    let trunc_err =
        Ollama::parse_ndjson_reader(std::io::Cursor::new(truncated.as_bytes()), &mut |_| {})
            .unwrap_err();
    assert!(matches!(trunc_err, ProviderError::Parse(_)));

    let err_stream = "{\"error\":\"model not found\"}\n";
    let err = Ollama::parse_ndjson_reader(std::io::Cursor::new(err_stream.as_bytes()), &mut |_| {})
        .unwrap_err();
    assert!(matches!(err, ProviderError::Parse(ref m) if m.contains("model not found")));
}

#[test]
fn parse_ndjson_reader_rejects_missing_or_non_string_tool_call_name() {
    for payload in [
        "{\"message\":{\"role\":\"assistant\",\"content\":\"\",\"tool_calls\":[{\"function\":{\"arguments\":{}}}]},\"done\":true}\n",
        "{\"message\":{\"role\":\"assistant\",\"content\":\"\",\"tool_calls\":[{\"function\":{\"name\":123,\"arguments\":{}}}]},\"done\":true}\n",
        "{\"message\":{\"role\":\"assistant\",\"content\":\"\",\"tool_calls\":[{\"function\":{\"name\":\"\",\"arguments\":{}}}]},\"done\":true}\n",
    ] {
        let err =
            Ollama::parse_ndjson_reader(std::io::Cursor::new(payload.as_bytes()), &mut |_| {})
                .unwrap_err();
        match err {
            ProviderError::Parse(msg) => {
                assert!(
                    msg.contains("function.name"),
                    "expected error naming function.name, got: {msg}"
                );
            }
            other => panic!("expected Parse error for invalid function.name, got {other:?}"),
        }
    }
}

#[test]
fn parse_ndjson_reader_rejects_invalid_tool_call_arguments_json() {
    let payload = "{\"message\":{\"role\":\"assistant\",\"content\":\"\",\"tool_calls\":[{\"function\":{\"name\":\"bash\",\"arguments\":\"{invalid json\"}}]},\"done\":true}\n";
    let err = Ollama::parse_ndjson_reader(std::io::Cursor::new(payload.as_bytes()), &mut |_| {})
        .unwrap_err();
    match err {
        ProviderError::Parse(msg) => {
            assert!(
                msg.contains("arguments") && msg.contains("bash"),
                "expected error naming tool call arguments and tool name, got: {msg}"
            );
        }
        other => panic!("expected Parse error for invalid tool call arguments, got {other:?}"),
    }
}

#[test]
fn assistant_prose_and_consecutive_tool_calls_merge_into_single_assistant_messages() {
    let _guard = ENV_LOCK.lock().unwrap();
    let req = Request {
        messages: vec![
            Message::User("inspect".into()),
            Message::Assistant("Inspecting files.".into()),
            Message::ToolCall {
                id: "c1".into(),
                name: "read".into(),
                arguments: json!({"path": "a.rs"}),
                signature: None,
            },
            Message::ToolCall {
                id: "c2".into(),
                name: "bash".into(),
                arguments: json!({"cmd": "ls"}),
                signature: None,
            },
            Message::ToolResult {
                id: "c1".into(),
                name: "read".into(),
                content: "fn a() {}".into(),
                is_error: false,
                images: Vec::new(),
            },
            Message::ToolResult {
                id: "c2".into(),
                name: "bash".into(),
                content: "a.rs".into(),
                is_error: false,
                images: Vec::new(),
            },
            Message::ToolCall {
                id: "c3".into(),
                name: "read".into(),
                arguments: json!({"path": "b.rs"}),
                signature: None,
            },
            Message::ToolCall {
                id: "c4".into(),
                name: "bash".into(),
                arguments: json!({"cmd": "pwd"}),
                signature: None,
            },
        ],
        ..Default::default()
    };

    let b = ollama_cloud().body(&req);
    let msgs = b["messages"].as_array().unwrap();
    assert_eq!(
        msgs.len(),
        5,
        "user, merged prose+calls, 2 tool results, merged standalone calls: {msgs:?}"
    );

    assert_eq!(msgs[1]["role"], "assistant");
    assert_eq!(msgs[1]["content"], "Inspecting files.");
    let first_calls = msgs[1]["tool_calls"].as_array().unwrap();
    assert_eq!(first_calls.len(), 2);
    assert_eq!(first_calls[0]["id"], "c1");
    assert_eq!(first_calls[0]["function"]["name"], "read");
    assert_eq!(
        first_calls[0]["function"]["arguments"],
        json!({"path": "a.rs"})
    );
    assert_eq!(first_calls[1]["id"], "c2");
    assert_eq!(first_calls[1]["function"]["name"], "bash");
    assert_eq!(
        first_calls[1]["function"]["arguments"],
        json!({"cmd": "ls"})
    );

    assert_eq!(msgs[4]["role"], "assistant");
    assert_eq!(msgs[4]["content"], "");
    let second_calls = msgs[4]["tool_calls"].as_array().unwrap();
    assert_eq!(second_calls.len(), 2);
    assert_eq!(second_calls[0]["id"], "c3");
    assert_eq!(second_calls[1]["id"], "c4");
}

#[test]
fn tool_result_images_wire_shape() {
    use blyte_provider::ImagePart;

    let _guard = ENV_LOCK.lock().unwrap();
    let empty_body = ollama_cloud().body(&Request {
        messages: vec![
            Message::User("check page".into()),
            Message::ToolCall {
                id: "c1".into(),
                name: "browser_screenshot".into(),
                arguments: json!({}),
                signature: None,
            },
            Message::ToolResult {
                id: "c1".into(),
                name: "browser_screenshot".into(),
                content: "text only".into(),
                is_error: false,
                images: Vec::new(),
            },
        ],
        ..Default::default()
    });
    assert_eq!(
        empty_body["messages"][2],
        json!({
            "role": "tool",
            "tool_call_id": "c1",
            "content": "text only"
        })
    );
    assert!(empty_body["messages"][2].get("images").is_none());

    let img_body = ollama_cloud().body(&Request {
        messages: vec![
            Message::User("check page".into()),
            Message::ToolCall {
                id: "c1".into(),
                name: "browser_screenshot".into(),
                arguments: json!({}),
                signature: None,
            },
            Message::ToolResult {
                id: "c1".into(),
                name: "browser_screenshot".into(),
                content: "captured viewport".into(),
                is_error: false,
                images: vec![ImagePart::new("image/png", "QUJD")],
            },
        ],
        ..Default::default()
    });
    assert_eq!(
        img_body["messages"][2],
        json!({
            "role": "tool",
            "tool_call_id": "c1",
            "content": "captured viewport",
            "images": ["QUJD"]
        })
    );
}
