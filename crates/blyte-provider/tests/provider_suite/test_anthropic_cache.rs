//! Anthropic caches only what a request marks. The adapter marks the last tool and the newest
//! message block, so each turn reads the previous turn's prefix from cache; cache writes count.

use blyte_provider::anthropic::Anthropic;
use blyte_provider::{Message, Request, ToolSpec};
use serde_json::json;

fn anthropic() -> Anthropic {
    Anthropic::new("test-key-not-real").with_model("claude-sonnet-5")
}

fn tool(name: &str) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        description: "d".into(),
        parameters: json!({"type": "object"}),
    }
}

fn req(messages: Vec<Message>) -> Request {
    Request {
        system: "sys".into(),
        messages,
        tools: vec![tool("read"), tool("bash")],
        max_output_tokens: None,
        timeout: None,
    }
}

const EPHEMERAL: &str = "ephemeral";

#[test]
fn the_last_tool_is_a_cache_breakpoint() {
    let b = anthropic().body(&req(vec![Message::User("hi".into())]));
    assert!(b["tools"][0].get("cache_control").is_none());
    assert_eq!(b["tools"][1]["cache_control"]["type"], EPHEMERAL);
}

#[test]
fn the_newest_message_block_is_a_cache_breakpoint() {
    let b = anthropic().body(&req(vec![
        Message::User("fix it".into()),
        Message::ToolCall {
            id: "t1".into(),
            name: "read".into(),
            arguments: json!({"path": "a"}),
            signature: None,
        },
        Message::ToolResult {
            id: "t1".into(),
            name: "read".into(),
            content: "A".into(),
            is_error: false,
            images: Vec::new(),
        },
    ]));
    let msgs = b["messages"].as_array().unwrap();
    let first = msgs[0]["content"].as_array().unwrap();
    let last = msgs.last().unwrap()["content"].as_array().unwrap();
    assert_eq!(first.last().unwrap()["cache_control"]["type"], EPHEMERAL);
    assert_eq!(last.last().unwrap()["cache_control"]["type"], EPHEMERAL);
    assert_eq!(b["system"][0]["cache_control"]["type"], EPHEMERAL);
    assert_eq!(b.to_string().matches("\"cache_control\"").count(), 4, "{b}");
}

#[test]
fn system_prompt_is_cached_as_content_block_array() {
    let b = anthropic().body(&Request {
        system: "sys prompt".into(),
        messages: vec![Message::User("hi".into())],
        tools: vec![],
        max_output_tokens: None,
        timeout: None,
    });
    assert_eq!(
        b["system"],
        json!([{
            "type": "text",
            "text": "sys prompt",
            "cache_control": {"type": "ephemeral"},
        }])
    );
    assert_eq!(b.to_string().matches("\"cache_control\"").count(), 2, "{b}");
}

#[test]
fn rolling_breakpoints_stay_within_four_limit_for_large_tool_turns() {
    let mut messages = vec![Message::User("start".into())];
    for i in 0..25 {
        messages.push(Message::ToolCall {
            id: format!("t{i}"),
            name: "read".into(),
            arguments: json!({"path": format!("f{i}")}),
            signature: None,
        });
    }
    for i in 0..25 {
        messages.push(Message::ToolResult {
            id: format!("t{i}"),
            name: "read".into(),
            content: format!("content-{i}"),
            is_error: false,
            images: Vec::new(),
        });
    }
    messages.push(Message::Assistant("analyzed".into()));
    messages.push(Message::User("next step".into()));

    let b = anthropic().body(&req(messages));
    let msgs = b["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 5);
    assert!(msgs[0]["content"][0].get("cache_control").is_none());
    let prior_turn = msgs[2]["content"].as_array().unwrap();
    assert_eq!(
        prior_turn.last().unwrap()["cache_control"]["type"],
        EPHEMERAL
    );
    let newest_turn = msgs[4]["content"].as_array().unwrap();
    assert_eq!(
        newest_turn.last().unwrap()["cache_control"]["type"],
        EPHEMERAL
    );
    assert_eq!(b["system"][0]["cache_control"]["type"], EPHEMERAL);
    assert_eq!(b["tools"][1]["cache_control"]["type"], EPHEMERAL);
    assert_eq!(b.to_string().matches("\"cache_control\"").count(), 4, "{b}");
}

#[test]
fn an_empty_conversation_still_marks_the_tools() {
    let b = anthropic().body(&Request {
        system: "sys".into(),
        messages: vec![],
        tools: vec![tool("read")],
        max_output_tokens: None,
        timeout: None,
    });
    assert_eq!(b["tools"][0]["cache_control"]["type"], EPHEMERAL);
}

#[test]
fn cache_writes_populate_cache_write_field() {
    let r = Anthropic::parse(&json!({
        "content": [{"type": "text", "text": "ok"}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 50, "cache_creation_input_tokens": 3000,
                  "cache_read_input_tokens": 12000, "output_tokens": 20}
    }))
    .unwrap();
    assert_eq!(
        r.usage.input, 50,
        "fresh input excludes tokens written to the cache"
    );
    assert_eq!(r.usage.cache_write, 3000);
    assert_eq!(r.usage.cached, 12000);
    assert_eq!(r.usage.output, 20);
}

#[test]
fn empty_text_only_messages_are_skipped_for_cache_control() {
    let b = anthropic().body(&req(vec![
        Message::User("first".into()),
        Message::Assistant("r1".into()),
        Message::User(String::new()),
        Message::Assistant("r2".into()),
        Message::User("last".into()),
    ]));
    let msgs = b["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 5);
    assert!(msgs[2]["content"][0].get("cache_control").is_none());
    assert_eq!(msgs[1]["content"][0]["cache_control"]["type"], EPHEMERAL);
    assert_eq!(msgs[4]["content"][0]["cache_control"]["type"], EPHEMERAL);
    assert_eq!(b.to_string().matches("\"cache_control\"").count(), 4, "{b}");

    let b_last_empty = anthropic().body(&req(vec![
        Message::User("first".into()),
        Message::Assistant("r1".into()),
        Message::User(String::new()),
    ]));
    let msgs_last_empty = b_last_empty["messages"].as_array().unwrap();
    assert!(msgs_last_empty[2]["content"][0]
        .get("cache_control")
        .is_none());
    assert_eq!(
        msgs_last_empty[1]["content"][0]["cache_control"]["type"],
        EPHEMERAL
    );

    let b_all_empty = anthropic().body(&Request {
        system: String::new(),
        messages: vec![Message::User(String::new())],
        tools: vec![],
        max_output_tokens: None,
        timeout: None,
    });
    assert!(b_all_empty["messages"][0]["content"][0]
        .get("cache_control")
        .is_none());
    assert_eq!(
        b_all_empty.to_string().matches("\"cache_control\"").count(),
        0
    );
}
