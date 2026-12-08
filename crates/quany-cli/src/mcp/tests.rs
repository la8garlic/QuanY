//! End-to-end tests for the stdio MCP server: real JSON-RPC frames in, real frames out, with a
//! scripted bridge standing in for the editor.

use super::{sanitize_source, serve_io, BridgeClient, McpOptions};
use quany_protocol::{AgentCommand, Failure, Target};
use serde_json::{json, Value};
use std::{cell::RefCell, collections::VecDeque, io, time::Duration};

#[derive(Default)]
struct MockBridge {
    calls: RefCell<Vec<AgentCommand>>,
    replies: RefCell<VecDeque<Result<Value, Failure>>>,
}

impl MockBridge {
    fn new() -> Self {
        Self::default()
    }

    /// Queue one successful bridge result.
    fn with(self, value: Value) -> Self {
        self.replies.borrow_mut().push_back(Ok(value));
        self
    }

    /// Queue one bridge refusal.
    fn with_failure(self, failure: Failure) -> Self {
        self.replies.borrow_mut().push_back(Err(failure));
        self
    }
}

impl BridgeClient for MockBridge {
    fn call(&self, command: AgentCommand) -> Result<Value, Failure> {
        self.calls.borrow_mut().push(command);
        self.replies
            .borrow_mut()
            .pop_front()
            .unwrap_or(Ok(json!({})))
    }
}

fn options() -> McpOptions {
    McpOptions {
        workspace: None,
        dev: false,
        timeout: Duration::from_millis(500),
        source: None,
        read_only: false,
        allow_publish: false,
    }
}

fn request(id: i64, method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
}

fn input(requests: &[String]) -> String {
    let mut text = String::new();
    for line in requests {
        text.push_str(line);
        text.push('\n');
    }
    text
}

fn single(request: String) -> String {
    input(&[request])
}

/// Drive the server and return every frame it emitted, in order.
fn frames(text: &str, options: McpOptions, bridge: &MockBridge) -> Vec<Value> {
    let mut output = Vec::new();
    serve_io(
        io::Cursor::new(text.as_bytes()),
        &mut output,
        options,
        bridge,
    )
    .expect("the MCP loop terminates cleanly");
    let written = String::from_utf8(output).expect("the server writes UTF-8");
    assert!(
        written.is_empty() || written.ends_with('\n'),
        "every frame must be newline terminated: {written:?}"
    );
    written
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("every frame is one JSON object"))
        .collect()
}

fn tool_names(options: McpOptions, bridge: &MockBridge) -> Vec<String> {
    let out = frames(
        &single(request(1, "tools/list", json!({}))),
        options,
        bridge,
    );
    out[0]["result"]["tools"]
        .as_array()
        .expect("a tool list")
        .iter()
        .map(|tool| {
            tool["name"]
                .as_str()
                .expect("every tool has a name")
                .to_string()
        })
        .collect()
}

fn text_of(frame: &Value) -> String {
    frame["result"]["content"][0]["text"]
        .as_str()
        .expect("an isError result carries text")
        .to_string()
}

#[test]
fn initialize_negotiates_the_protocol_version() {
    let bridge = MockBridge::new();
    let out = frames(
        &input(&[
            request(
                1,
                "initialize",
                json!({"protocolVersion": "2024-11-05", "clientInfo": {"name": "x"}}),
            ),
            request(
                2,
                "initialize",
                json!({"protocolVersion": "1999-01-01", "clientInfo": {"name": "x"}}),
            ),
            request(
                3,
                "initialize",
                json!({"protocolVersion": "2025-03-26", "clientInfo": {"name": "x"}}),
            ),
        ]),
        options(),
        &bridge,
    );
    assert_eq!(out.len(), 3);
    assert_eq!(
        out[0]["result"]["protocolVersion"].as_str(),
        Some("2024-11-05")
    );
    assert_eq!(
        out[1]["result"]["protocolVersion"].as_str(),
        Some("2025-03-26")
    );
    assert_eq!(
        out[2]["result"]["protocolVersion"].as_str(),
        Some("2025-03-26")
    );
    assert_eq!(
        out[0]["result"]["serverInfo"]["name"].as_str(),
        Some("quany")
    );
    assert!(out[0]["result"]["capabilities"]["tools"].is_object());
    assert!(out[0]["result"]["capabilities"]["resources"].is_object());
    assert!(out[0]["result"]["instructions"]
        .as_str()
        .expect("instructions")
        .contains("patch_document"));
    assert!(bridge.calls.borrow().is_empty());
}

#[test]
fn sanitize_source_produces_a_legal_slug() {
    assert_eq!(sanitize_source("Claude Desktop"), "claude-desktop");
    assert_eq!(sanitize_source("  A  "), "a");
    assert_eq!(sanitize_source("QuanY_2"), "quany_2");
    assert_eq!(sanitize_source(""), "mcp-client");
    assert_eq!(sanitize_source("!!!"), "mcp-client");
    assert_eq!(sanitize_source(&"x".repeat(40)), "x".repeat(32));
    assert_eq!(sanitize_source("-lead-"), "lead");
}

#[test]
fn initialize_derives_the_source_from_the_client_name() {
    let bridge = MockBridge::new().with(json!({"doc_id": 3, "doc_version": 2}));
    let out = frames(
        &input(&[
            request(
                1,
                "initialize",
                json!({"protocolVersion": "2025-03-26", "clientInfo": {"name": "Claude Desktop"}}),
            ),
            request(
                2,
                "tools/call",
                json!({
                    "name": "patch_document",
                    "arguments": {"base_version": 1, "edits": [{"from": 0, "to": 0, "insert": "x"}]},
                }),
            ),
        ]),
        options(),
        &bridge,
    );
    assert_eq!(out.len(), 2);
    let calls = bridge.calls.borrow();
    assert_eq!(calls.len(), 1);
    assert!(matches!(
        calls[0],
        AgentCommand::Patch { source: Some(ref source), publish: false, dry_run: false, .. }
            if source == "claude-desktop"
    ));
}

#[test]
fn an_explicit_source_wins_over_the_client_name() {
    let bridge = MockBridge::new().with(json!({"doc_id": 3, "doc_version": 2}));
    let mut options = options();
    options.source = Some("my-agent".to_string());
    let out = frames(
        &input(&[
            request(
                1,
                "initialize",
                json!({"protocolVersion": "2025-03-26", "clientInfo": {"name": "Claude Desktop"}}),
            ),
            request(
                2,
                "tools/call",
                json!({
                    "name": "patch_document",
                    "arguments": {"base_version": 1, "edits": [{"from": 0, "to": 0, "insert": "x"}]},
                }),
            ),
        ]),
        options,
        &bridge,
    );
    assert_eq!(out.len(), 2);
    let calls = bridge.calls.borrow();
    assert!(matches!(
        calls[0],
        AgentCommand::Patch { source: Some(ref source), .. } if source == "my-agent"
    ));
}

#[test]
fn notifications_never_get_a_reply() {
    let bridge = MockBridge::new();
    let out = frames(
        "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n\
         {\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":1}}\n\
         {\"jsonrpc\":\"2.0\",\"method\":\"notifications/roots/list_changed\"}\n\
         \n",
        options(),
        &bridge,
    );
    assert!(out.is_empty(), "a notification must not be answered");
    assert!(bridge.calls.borrow().is_empty());
}

#[test]
fn tool_registry_follows_the_permission_tier() {
    let read_only_tier = tool_names(options(), &MockBridge::new());
    assert_eq!(read_only_tier.len(), 11);
    assert!(!read_only_tier.iter().any(|name| name == "publish_document"));

    let mut read_only = options();
    read_only.read_only = true;
    let closed = tool_names(read_only, &MockBridge::new());
    assert_eq!(
        closed,
        [
            "get_workspace_overview",
            "read_document",
            "get_outline",
            "get_workspace_tree",
            "search_documents",
            "get_revisions",
        ]
    );

    let mut publishing = options();
    publishing.allow_publish = true;
    let publishing = tool_names(publishing, &MockBridge::new());
    assert_eq!(publishing.len(), 12);
    assert_eq!(publishing[11], "publish_document");

    // A tool that is not in the current tier is never listed, yet it is still known: an unknown
    // name is a caller bug and must be reported as invalid params instead.
    let out = frames(
        &single(request(
            1,
            "tools/call",
            json!({"name": "publish_document", "arguments": {}}),
        )),
        options(),
        &MockBridge::new(),
    );
    assert_eq!(out[0]["result"]["isError"].as_bool(), Some(true));

    let out = frames(
        &single(request(2, "tools/call", json!({"name": "no_such_tool"}))),
        options(),
        &MockBridge::new(),
    );
    assert_eq!(out[0]["error"]["code"].as_i64(), Some(-32602));
}

#[test]
fn read_only_mode_refuses_writes_with_an_explanation() {
    let bridge = MockBridge::new();
    let mut options = options();
    options.read_only = true;
    let out = frames(
        &single(request(
            1,
            "tools/call",
            json!({
                "name": "patch_document",
                "arguments": {"base_version": 1, "edits": [{"start_line": 1, "end_line": 1, "insert": "x"}]},
            }),
        )),
        options,
        &bridge,
    );
    assert_eq!(out[0]["result"]["isError"].as_bool(), Some(true));
    let text = text_of(&out[0]);
    assert!(text.contains("只读"), "{text}");
    assert!(text.contains("--read-only"), "{text}");
    assert!(bridge.calls.borrow().is_empty());
}

#[test]
fn patches_are_staged_and_never_published() {
    let bridge = MockBridge::new().with(json!({
        "doc_id": 7,
        "doc_version": 9,
        "applied_edits": 1,
        "snapshot_seq": 4,
        "pending": true,
        "published": false,
    }));
    let out = frames(
        &single(request(
            1,
            "tools/call",
            json!({
                "name": "patch_document",
                "arguments": {
                    "doc_id": 7,
                    "base_version": 3,
                    "edits": [{"start_line": 2, "end_line": 2, "insert": "改"}],
                },
            }),
        )),
        options(),
        &bridge,
    );
    assert_eq!(out[0]["result"]["isError"].as_bool(), Some(false));
    let calls = bridge.calls.borrow();
    assert_eq!(calls.len(), 1);
    assert!(matches!(
        calls[0],
        AgentCommand::Patch {
            target: Target::Doc(7),
            base_version: 3,
            publish: false,
            dry_run: false,
            ..
        }
    ));
}

#[test]
fn a_dry_run_patch_is_forwarded_as_a_dry_run() {
    let bridge = MockBridge::new().with(json!({
        "doc_id": 7,
        "base_version": 3,
        "dry_run": true,
        "valid": true,
        "applied_edits": 1,
        "edits": [],
    }));
    let out = frames(
        &single(request(
            1,
            "tools/call",
            json!({
                "name": "patch_document",
                "arguments": {
                    "base_version": 3,
                    "edits": [{"from": 0, "to": 0, "insert": "x"}],
                    "dry_run": true,
                },
            }),
        )),
        options(),
        &bridge,
    );
    let text = text_of(&out[0]);
    assert!(text.contains("预演"), "{text}");
    assert!(matches!(
        bridge.calls.borrow()[0],
        AgentCommand::Patch {
            target: Target::Active,
            dry_run: true,
            publish: false,
            ..
        }
    ));
}

#[test]
fn read_document_adds_a_gutter_and_pages_long_documents() {
    let short = json!({
        "doc_id": 7,
        "doc_version": 3,
        "name": "笔记",
        "path": null,
        "is_draft": false,
        "pending": false,
        "encoding": "utf8",
        "place": null,
        "line_count": 2,
        "char_count": 8,
        "start_line": 1,
        "end_line": 2,
        "truncated": false,
        "cursor_line": 1,
        "selection_end_line": 1,
        "body": "第一行\n第二行",
    });
    let bridge = MockBridge::new().with(short);
    let out = frames(
        &single(request(
            1,
            "tools/call",
            json!({"name": "read_document", "arguments": {}}),
        )),
        options(),
        &bridge,
    );
    let text = text_of(&out[0]);
    assert!(text.contains("doc_id: 7"), "{text}");
    assert!(text.contains("showing_lines: 1-2"), "{text}");
    assert!(text.contains("   1 | 第一行"), "{text}");
    assert!(text.contains("   2 | 第二行"), "{text}");
    assert!(!text.contains("get_outline"), "{text}");
    assert!(matches!(
        bridge.calls.borrow()[0],
        AgentCommand::Read {
            target: Target::Active,
            start_line: Some(1),
            end_line: Some(500),
        }
    ));

    let body_500 = (1..=500)
        .map(|line| format!("第{line}行"))
        .collect::<Vec<_>>()
        .join("\n");
    let long = json!({
        "doc_id": 7,
        "doc_version": 3,
        "name": "长文",
        "path": null,
        "is_draft": false,
        "pending": false,
        "encoding": "utf8",
        "place": null,
        "line_count": 900,
        "char_count": 40000,
        "start_line": 1,
        "end_line": 500,
        "truncated": true,
        "cursor_line": 1,
        "selection_end_line": 1,
        "body": body_500,
    });
    let bridge = MockBridge::new().with(long);
    let out = frames(
        &single(request(
            1,
            "tools/call",
            json!({"name": "read_document", "arguments": {"doc_id": 7}}),
        )),
        options(),
        &bridge,
    );
    let calls = bridge.calls.borrow();
    assert_eq!(calls.len(), 1);
    assert!(matches!(
        calls[0],
        AgentCommand::Read {
            target: Target::Doc(7),
            start_line: Some(1),
            end_line: Some(500),
        }
    ));
    let text = text_of(&out[0]);
    assert!(text.contains("get_outline"), "{text}");
    assert!(text.contains("showing_lines: 1-200"), "{text}");
    assert!(text.contains(" 200 | 第200行"), "{text}");
    assert!(!text.contains(" 201 | 第201行"), "{text}");
    assert_eq!(out[0]["result"]["structuredContent"]["end_line"], 200);
    assert_eq!(out[0]["result"]["structuredContent"]["truncated"], true);
    assert!(text.contains("200"), "{text}");
    assert!(text.contains("showing_lines: 1-200"), "{text}");
}

#[test]
fn version_conflict_explains_how_to_recover() {
    let bridge = MockBridge::new().with_failure(Failure::version_conflict(9, 7));
    let out = frames(
        &single(request(
            1,
            "tools/call",
            json!({
                "name": "patch_document",
                "arguments": {"base_version": 7, "edits": [{"from": 0, "to": 0, "insert": "x"}]},
            }),
        )),
        options(),
        &bridge,
    );
    assert_eq!(out[0]["result"]["isError"].as_bool(), Some(true));
    let text = text_of(&out[0]);
    assert!(text.contains('9'), "{text}");
    assert!(text.contains('7'), "{text}");
    assert!(text.contains("read_document"), "{text}");
    assert!(text.contains("doc_version"), "{text}");
}

#[test]
fn open_or_focus_covers_every_target_shape() {
    let bridge = MockBridge::new()
        .with(json!({"opened": [1]}))
        .with(json!({"window_id": "editor-1", "doc_id": 7, "line": 12}))
        .with(json!({"window_id": "editor-1", "doc_id": 7, "line": 5}));
    let out = frames(
        &input(&[
            request(
                1,
                "tools/call",
                json!({"name": "open_or_focus", "arguments": {"paths": ["a.txt"], "line": 3}}),
            ),
            request(
                2,
                "tools/call",
                json!({"name": "open_or_focus", "arguments": {"doc_id": 7, "line": 12}}),
            ),
            request(
                3,
                "tools/call",
                json!({"name": "open_or_focus", "arguments": {"line": 5}}),
            ),
        ]),
        options(),
        &bridge,
    );
    assert_eq!(out.len(), 3);
    let calls = bridge.calls.borrow();
    assert_eq!(calls.len(), 3);
    assert!(matches!(
        calls[0],
        AgentCommand::Open { ref paths, line: Some(3), .. } if paths.len() == 1
    ));
    assert!(matches!(
        calls[1],
        AgentCommand::Focus {
            target: Target::Doc(7),
            line: Some(12),
        }
    ));
    assert!(matches!(
        calls[2],
        AgentCommand::Focus {
            target: Target::Active,
            line: Some(5),
        }
    ));

    let bridge = MockBridge::new();
    let out = frames(
        &single(request(
            4,
            "tools/call",
            json!({"name": "open_or_focus", "arguments": {"doc_id": 1, "paths": ["a.txt"]}}),
        )),
        options(),
        &bridge,
    );
    assert_eq!(out[0]["error"]["code"].as_i64(), Some(-32602));
    assert!(bridge.calls.borrow().is_empty());
}

#[test]
fn resources_are_listed_templated_and_read() {
    let bridge = MockBridge::new();
    let out = frames(
        &input(&[
            request(1, "resources/list", json!({})),
            request(2, "resources/templates/list", json!({})),
        ]),
        options(),
        &bridge,
    );
    assert_eq!(
        out[0]["result"]["resources"]
            .as_array()
            .expect("a resource list")
            .len(),
        4
    );
    assert_eq!(
        out[1]["result"]["resourceTemplates"]
            .as_array()
            .expect("a template list")
            .len(),
        3
    );

    let bridge = MockBridge::new().with(json!({"doc_id": 7, "body": "正文"}));
    let out = frames(
        &single(request(
            3,
            "resources/read",
            json!({"uri": "quany://doc/7"}),
        )),
        options(),
        &bridge,
    );
    assert_eq!(
        out[0]["result"]["contents"][0]["uri"].as_str(),
        Some("quany://doc/7")
    );
    assert_eq!(
        out[0]["result"]["contents"][0]["mimeType"].as_str(),
        Some("text/plain")
    );
    assert_eq!(
        out[0]["result"]["contents"][0]["text"].as_str(),
        Some("正文")
    );
    assert!(matches!(
        bridge.calls.borrow()[0],
        AgentCommand::Read {
            target: Target::Doc(7),
            start_line: None,
            end_line: None,
        }
    ));

    for uri in ["quany://nope", "quany://doc/abc", "quany://doc/0"] {
        let bridge = MockBridge::new();
        let out = frames(
            &single(request(9, "resources/read", json!({"uri": uri}))),
            options(),
            &bridge,
        );
        assert_eq!(out[0]["error"]["code"].as_i64(), Some(-32602), "{uri}");
        assert!(bridge.calls.borrow().is_empty(), "{uri}");
    }
}

#[test]
fn malformed_and_unknown_messages_map_to_standard_errors() {
    let bridge = MockBridge::new();
    let out = frames(
        "{\n\
         []\n\
         {\"jsonrpc\":\"2.0\"}\n\
         {\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"nope\"}\n\
         {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{}}\n\
         {\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"prompts/list\"}\n",
        options(),
        &bridge,
    );
    let codes: Vec<Option<i64>> = out
        .iter()
        .map(|frame| frame["error"]["code"].as_i64())
        .collect();
    assert_eq!(
        codes,
        [
            Some(-32700),
            Some(-32600),
            Some(-32600),
            Some(-32601),
            Some(-32602),
            Some(-32601),
        ]
    );
    assert_eq!(out[3]["id"].as_i64(), Some(1));
    assert_eq!(out[4]["id"].as_i64(), Some(2));
    assert!(bridge.calls.borrow().is_empty());
}

#[test]
fn ping_is_answered_with_an_empty_result() {
    let out = frames(
        &single(request(1, "ping", json!({}))),
        options(),
        &MockBridge::new(),
    );
    assert!(
        out[0]["result"]
            .as_object()
            .is_some_and(|result| result.is_empty()),
        "ping returns an empty result object"
    );
    assert_eq!(out[0]["id"].as_i64(), Some(1));
}

#[test]
fn search_reports_numeric_skipped_large_and_rejects_bad_arguments() {
    let bridge = MockBridge::new().with(json!({
        "scope": "folder",
        "window_id": "editor-1",
        "root": "D:\\notes",
        "hits": [{"relative": "a.txt", "line": 4, "snippet": "夜渡", "matches": 1}],
        "truncated": false,
        "skipped_large": 3,
        "errors": [],
    }));
    let out = frames(
        &input(&[
            request(
                1,
                "tools/call",
                json!({"name": "search_documents", "arguments": {"term": "夜渡"}}),
            ),
            request(
                2,
                "tools/call",
                json!({"name": "search_documents", "arguments": {"term": "   "}}),
            ),
            request(
                3,
                "tools/call",
                json!({"name": "read_document", "arguments": {"start_line": 20, "end_line": 10}}),
            ),
            request(
                4,
                "tools/call",
                json!({"name": "open_or_focus", "arguments": {"paths": ["   "]}}),
            ),
        ]),
        options(),
        &bridge,
    );
    assert_eq!(out.len(), 4);
    let text = text_of(&out[0]);
    assert!(text.contains("跳过了 3 个过大文件"), "{text}");
    assert_eq!(out[1]["error"]["code"].as_i64(), Some(-32602));
    assert_eq!(out[2]["error"]["code"].as_i64(), Some(-32602));
    assert_eq!(out[3]["error"]["code"].as_i64(), Some(-32602));
    assert_eq!(bridge.calls.borrow().len(), 1);
}

#[test]
fn repeated_initialize_cannot_overwrite_session_source() {
    let bridge = MockBridge::new().with(json!({"doc_id": 1, "doc_version": 2}));
    let out = frames(
        &input(&[
            request(
                1,
                "initialize",
                json!({"protocolVersion": "2025-03-26", "clientInfo": {"name": "First Agent"}}),
            ),
            request(
                2,
                "initialize",
                json!({"protocolVersion": "2025-03-26", "clientInfo": {"name": "Second Agent"}}),
            ),
            request(
                3,
                "tools/call",
                json!({
                    "name": "patch_document",
                    "arguments": {"base_version": 1, "edits": [{"from": 0, "to": 0, "insert": "x"}]},
                }),
            ),
        ]),
        options(),
        &bridge,
    );
    assert_eq!(out.len(), 3);
    assert!(matches!(
        bridge.calls.borrow()[0],
        AgentCommand::Patch { source: Some(ref source), .. } if source == "first-agent"
    ));
}

#[test]
fn unknown_tool_keys_and_unknown_patch_edit_keys_are_rejected() {
    let bridge = MockBridge::new();
    let mut opts = options();
    opts.allow_publish = true;
    let out = frames(
        &input(&[
            request(
                1,
                "tools/call",
                json!({"name": "publish_document", "arguments": {"path": "other.txt"}}),
            ),
            request(
                2,
                "tools/call",
                json!({"name": "get_workspace_overview", "arguments": {"extra": true}}),
            ),
            request(
                3,
                "tools/call",
                json!({
                    "name": "patch_document",
                    "arguments": {
                        "base_version": 1,
                        "edits": [{"start_line": 5, "end_line": 5, "text": "foo"}],
                    }
                }),
            ),
        ]),
        opts,
        &bridge,
    );
    assert_eq!(out.len(), 3);
    for frame in &out {
        assert_eq!(frame["error"]["code"].as_i64(), Some(-32602));
    }
    assert!(bridge.calls.borrow().is_empty());
}

#[test]
fn every_tool_schema_forbids_additional_properties_and_matches_runtime_whitelist() {
    let mut opts = options();
    opts.allow_publish = true;
    let defs = super::tools::definitions(&opts);
    assert_eq!(defs.len(), 12);
    for def in defs {
        let name = def["name"].as_str().expect("tool name");
        let schema = &def["inputSchema"];
        assert_eq!(
            schema["additionalProperties"].as_bool(),
            Some(false),
            "{name} schema must set additionalProperties: false"
        );
        let props: Vec<&str> = schema["properties"]
            .as_object()
            .expect("properties")
            .keys()
            .map(String::as_str)
            .collect();
        let allowed = super::tools::allowed_keys(name);
        assert_eq!(props.len(), allowed.len(), "{name} key count mismatch");
        for prop in props {
            assert!(allowed.contains(&prop), "{name} missing {prop}");
        }
    }
}

#[test]
fn publish_document_reports_error_when_published_is_false() {
    let bridge = MockBridge::new().with(json!({
        "doc_id": 4,
        "doc_version": 2,
        "path": "C:\\notes\\a.txt",
        "pending": true,
        "published": false,
    }));
    let mut opts = options();
    opts.allow_publish = true;
    let out = frames(
        &single(request(
            1,
            "tools/call",
            json!({"name": "publish_document", "arguments": {"doc_id": 4}}),
        )),
        opts,
        &bridge,
    );
    assert_eq!(out[0]["result"]["isError"].as_bool(), Some(true));
    let text = text_of(&out[0]);
    assert!(text.contains("冲突"), "{text}");
}

#[test]
fn open_or_focus_enforces_create_permission_unc_ban_and_confined_flag() {
    let bridge = MockBridge::new().with(json!({"opened": [1]}));
    let out = frames(
        &input(&[
            request(
                1,
                "tools/call",
                json!({"name": "open_or_focus", "arguments": {"paths": ["a.txt"], "create": true}}),
            ),
            request(
                2,
                "tools/call",
                json!({"name": "open_or_focus", "arguments": {"paths": ["\\\\server\\share\\a.txt"]}}),
            ),
            request(
                3,
                "tools/call",
                json!({"name": "open_or_focus", "arguments": {"paths": ["a.txt"]}}),
            ),
        ]),
        options(),
        &bridge,
    );
    assert_eq!(out[0]["result"]["isError"].as_bool(), Some(true));
    assert!(text_of(&out[0]).contains("--allow-publish"));
    assert_eq!(out[1]["result"]["isError"].as_bool(), Some(true));
    assert!(text_of(&out[1]).contains("UNC"));
    assert_eq!(out[2]["result"]["isError"].as_bool(), Some(false));
    let calls = bridge.calls.borrow();
    assert_eq!(calls.len(), 1);
    assert!(matches!(
        calls[0],
        AgentCommand::Open {
            confined: true,
            create: false,
            ..
        }
    ));

    let bridge = MockBridge::new().with(json!({"opened": [1]}));
    let mut opts = options();
    opts.allow_publish = true;
    let out = frames(
        &single(request(
            1,
            "tools/call",
            json!({"name": "open_or_focus", "arguments": {"paths": ["a.txt"], "create": true}}),
        )),
        opts,
        &bridge,
    );
    assert_eq!(out[0]["result"]["isError"].as_bool(), Some(false));
    assert!(matches!(
        bridge.calls.borrow()[0],
        AgentCommand::Open {
            confined: true,
            create: true,
            ..
        }
    ));
}

#[test]
fn body_too_large_message_covers_reads_without_write_only_advice() {
    let bridge = MockBridge::new().with_failure(Failure::new(
        "body_too_large",
        "Document exceeds the 4 MiB agent body limit",
    ));
    let out = frames(
        &single(request(
            1,
            "tools/call",
            json!({"name": "read_document", "arguments": {}}),
        )),
        options(),
        &bridge,
    );
    let text = text_of(&out[0]);
    assert!(text.contains("start_line"), "{text}");
    assert!(!text.contains("请拆小后再写。"), "{text}");
}
