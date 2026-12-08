//! The twelve MCP tools, grouped into three permission tiers.
//!
//! Tier 1 (always registered) only reads. Tier 2 stages reviews (`publish: false`) and needs the
//! server to be started without `--read-only`. Tier 3 (`publish_document`) is the only tool that
//! can reach the disk and needs `--allow-publish` as well.

use super::{
    boolean_argument, integer_argument, positive_argument, pretty, required_integer,
    required_string, string_argument, string_array, BridgeClient, McpOptions, RpcError, Session,
};
use quany_protocol::{AgentCommand, Failure, PatchEdit, Target, BODY_LIMIT};
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf, Prefix};

const OVERVIEW: &str = "get_workspace_overview";
const READ: &str = "read_document";
const OUTLINE: &str = "get_outline";
const TREE: &str = "get_workspace_tree";
const SEARCH: &str = "search_documents";
const REVISIONS: &str = "get_revisions";
const PATCH: &str = "patch_document";
const WRITE: &str = "write_document";
const DRAFT: &str = "create_draft";
const OPEN: &str = "open_or_focus";
const STATUS: &str = "set_status_slot";
const PUBLISH: &str = "publish_document";

/// `read_document` returns at most this many lines when the caller gave no range.
const AUTO_PAGE: usize = 200;
/// Above this many lines an unbounded read is truncated and the caller is told to page.
const AUTO_PAGE_THRESHOLD: u64 = 500;
const MAX_EDITS: usize = 256;
const MAX_PATHS: usize = 64;

#[derive(Clone, Copy, Eq, PartialEq)]
enum Tier {
    Read,
    ReviewWrite,
    Publish,
}

fn tier(name: &str) -> Option<Tier> {
    match name {
        OVERVIEW | READ | OUTLINE | TREE | SEARCH | REVISIONS => Some(Tier::Read),
        PATCH | WRITE | DRAFT | OPEN | STATUS => Some(Tier::ReviewWrite),
        PUBLISH => Some(Tier::Publish),
        _ => None,
    }
}

fn permitted(name: &str, options: &McpOptions) -> bool {
    match tier(name) {
        Some(Tier::Read) => true,
        Some(Tier::ReviewWrite) => !options.read_only,
        Some(Tier::Publish) => options.allow_publish && !options.read_only,
        None => false,
    }
}

/// The tool registry for this permission profile. A tool outside the profile is never listed.
pub(crate) fn definitions(options: &McpOptions) -> Vec<Value> {
    let mut tools = vec![
        tool(
            OVERVIEW,
            "Workspace overview",
            "One call that returns the bridge status plus every open editor window. Start here: it \
             tells you which document is active and which workspace folder is bound.",
            json!({"type": "object", "properties": {}, "additionalProperties": false}),
            read_annotations(),
        ),
        tool(
            READ,
            "Read document",
            "Read a document, optionally a 1-based inclusive line range. Long documents are \
             truncated to the first 200 lines unless start_line/end_line are given; use get_outline \
             plus paged reads instead of one huge read. The returned doc_version is the \
             base_version every write needs.",
            json!({
                "type": "object",
                "properties": {
                    "doc_id": {"type": "integer", "minimum": 1, "description": "Document id. Defaults to the active document."},
                    "path": {"type": "string", "description": "File path; alternative to doc_id."},
                    "start_line": {"type": "integer", "minimum": 1, "description": "First line to return."},
                    "end_line": {"type": "integer", "minimum": 1, "description": "Last line to return (inclusive)."},
                    "numbered": {"type": "boolean", "default": true, "description": "Prefix every line with its line number."}
                },
                "additionalProperties": false,
            }),
            read_annotations(),
        ),
        tool(
            OUTLINE,
            "Document outline",
            "Headings/chapters of a document with 1-based line numbers, for planning a paged read \
             or a targeted patch.",
            json!({
                "type": "object",
                "properties": {
                    "doc_id": {"type": "integer", "minimum": 1},
                    "path": {"type": "string"}
                },
                "additionalProperties": false,
            }),
            read_annotations(),
        ),
        tool(
            TREE,
            "Workspace tree",
            "Directory and file listing of the workspace folder bound to a window, together with \
             file metadata and per-entry errors.",
            json!({
                "type": "object",
                "properties": {
                    "window_id": {"type": "string", "description": "Defaults to the active window."}
                },
                "additionalProperties": false,
            }),
            read_annotations(),
        ),
        tool(
            SEARCH,
            "Search documents",
            "Literal text search inside one document, or across the bound workspace folder when no \
             document selector is given.",
            json!({
                "type": "object",
                "properties": {
                    "term": {"type": "string", "description": "Literal text to find."},
                    "doc_id": {"type": "integer", "minimum": 1},
                    "path": {"type": "string"},
                    "active_document": {"type": "boolean", "description": "Search the active document."},
                    "window_id": {"type": "string", "description": "Scopes a folder search to one window."},
                    "max_hits": {"type": "integer", "minimum": 1}
                },
                "required": ["term"],
                "additionalProperties": false,
            }),
            read_annotations(),
        ),
        tool(
            REVISIONS,
            "Revisions",
            "List the revision snapshots of a document, or read one snapshot body with seq.",
            json!({
                "type": "object",
                "properties": {
                    "doc_id": {"type": "integer", "minimum": 1},
                    "path": {"type": "string"},
                    "seq": {"type": "integer", "minimum": 1, "description": "Snapshot number; omit to list."}
                },
                "additionalProperties": false,
            }),
            read_annotations(),
        ),
    ];
    if !options.read_only {
        tools.extend(review_tools());
    }
    if options.allow_publish && !options.read_only {
        tools.push(tool(
            PUBLISH,
            "Publish document",
            "Write a pending document to its linked disk file. Destructive: this is the only tool \
             that changes the bytes on disk.",
            json!({
                "type": "object",
                "properties": {
                    "doc_id": {"type": "integer", "minimum": 1, "description": "Defaults to the active document."}
                },
                "additionalProperties": false,
            }),
            json!({
                "readOnlyHint": false,
                "destructiveHint": true,
                "idempotentHint": false,
                "openWorldHint": false,
            }),
        ));
    }
    tools
}

fn review_tools() -> Vec<Value> {
    vec![
        tool(
            PATCH,
            "Patch document",
            "Preferred way to edit: apply 1-256 incremental edits on top of base_version. Edits are \
             either {start_line,end_line,insert} (omit insert to delete) or {from,to,insert} in \
             UTF-16 units. The result stays pending in the app; nothing is written to disk unless \
             the user publishes.",
            json!({
                "type": "object",
                "properties": {
                    "doc_id": {"type": "integer", "minimum": 1, "description": "Defaults to the active document."},
                    "base_version": {"type": "integer", "minimum": 0, "description": "doc_version from the last read."},
                    "edits": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MAX_EDITS,
                        "items": {
                            "anyOf": [
                                {
                                    "type": "object",
                                    "properties": {
                                        "start_line": {"type": "integer", "minimum": 1},
                                        "end_line": {"type": "integer", "minimum": 0},
                                        "insert": {"type": "string"}
                                    },
                                    "required": ["start_line", "end_line"],
                                    "additionalProperties": false
                                },
                                {
                                    "type": "object",
                                    "properties": {
                                        "from": {"type": "integer", "minimum": 0},
                                        "to": {"type": "integer", "minimum": 0},
                                        "insert": {"type": "string"}
                                    },
                                    "required": ["from", "to", "insert"],
                                    "additionalProperties": false
                                }
                            ]
                        }
                    },
                    "dry_run": {"type": "boolean", "default": false, "description": "Validate only; write and snapshot nothing."}
                },
                "required": ["base_version", "edits"],
                "additionalProperties": false,
            }),
            json!({
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": false,
            }),
        ),
        tool(
            WRITE,
            "Write document",
            "Replace the whole body. Only for creating small new content or a deliberate rewrite; \
             prefer patch_document so untouched lines are not resent. The result stays pending.",
            json!({
                "type": "object",
                "properties": {
                    "doc_id": {"type": "integer", "minimum": 1, "description": "Defaults to the active document."},
                    "base_version": {"type": "integer", "minimum": 0, "description": "doc_version from the last read."},
                    "body": {"type": "string", "description": "Full new body, at most 4 MiB."}
                },
                "required": ["base_version", "body"],
                "additionalProperties": false,
            }),
            json!({
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": false,
            }),
        ),
        tool(
            DRAFT,
            "Create draft",
            "Create an unsaved draft document holding the given body.",
            json!({
                "type": "object",
                "properties": {
                    "body": {"type": "string", "description": "Initial body, at most 4 MiB."},
                    "new_window": {"type": "boolean", "default": false}
                },
                "required": ["body"],
                "additionalProperties": false,
            }),
            json!({
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": false,
                "openWorldHint": false,
            }),
        ),
        tool(
            OPEN,
            "Open or focus",
            "Open one or more files (paths), or focus a document/tab by doc_id, optionally jumping to \
             a line. Passing no selector focuses the active document at line.",
            json!({
                "type": "object",
                "properties": {
                    "doc_id": {"type": "integer", "minimum": 1, "description": "Mutually exclusive with paths."},
                    "paths": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MAX_PATHS,
                        "items": {"type": "string"},
                        "description": "Files to open; resolved to absolute paths. Mutually exclusive with doc_id."
                    },
                    "line": {"type": "integer", "minimum": 1},
                    "new_window": {"type": "boolean", "default": false},
                    "read_only": {"type": "boolean", "default": false},
                    "create": {"type": "boolean", "default": false}
                },
                "additionalProperties": false,
            }),
            json!({
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false,
            }),
        ),
        tool(
            STATUS,
            "Set status slot",
            "Show short plain text in the main window status bar, or clear the slot, under this \
             server's own source id.",
            json!({
                "type": "object",
                "properties": {
                    "text": {"type": "string", "description": "Plain text to show."},
                    "clear": {"type": "boolean", "description": "Clear the slot instead of showing text."},
                    "ttl_secs": {"type": "integer", "minimum": 1, "description": "Only valid together with text."}
                },
                "additionalProperties": false,
            }),
            json!({
                "readOnlyHint": false,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false,
            }),
        ),
    ]
}

fn tool(name: &str, title: &str, description: &str, schema: Value, annotations: Value) -> Value {
    json!({
        "name": name,
        "title": title,
        "description": description,
        "inputSchema": schema,
        "annotations": annotations,
    })
}

fn read_annotations() -> Value {
    json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false,
    })
}

/// A tool failure: a bad argument is a JSON-RPC `-32602`, a bridge refusal is a readable
/// `isError` result the model can act on.
enum ToolError {
    Params(RpcError),
    Bridge(Failure),
}

impl From<RpcError> for ToolError {
    fn from(error: RpcError) -> Self {
        Self::Params(error)
    }
}

impl From<Failure> for ToolError {
    fn from(failure: Failure) -> Self {
        Self::Bridge(failure)
    }
}

pub(super) fn allowed_keys(name: &str) -> &'static [&'static str] {
    match name {
        OVERVIEW => &[],
        READ => &["doc_id", "path", "start_line", "end_line", "numbered"],
        OUTLINE => &["doc_id", "path"],
        TREE => &["window_id"],
        SEARCH => &[
            "term",
            "doc_id",
            "path",
            "active_document",
            "window_id",
            "max_hits",
        ],
        REVISIONS => &["doc_id", "path", "seq"],
        PATCH => &["doc_id", "base_version", "edits", "dry_run"],
        WRITE => &["doc_id", "base_version", "body"],
        DRAFT => &["body", "new_window"],
        OPEN => &[
            "doc_id",
            "paths",
            "line",
            "new_window",
            "read_only",
            "create",
        ],
        STATUS => &["text", "clear", "ttl_secs"],
        PUBLISH => &["doc_id"],
        _ => &[],
    }
}

fn reject_unknown_keys(name: &str, args: &Value) -> Result<(), RpcError> {
    let Some(object) = args.as_object() else {
        return Ok(());
    };
    let allowed = allowed_keys(name);
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(RpcError::invalid_params(format!(
                "Unknown parameter '{key}' for tool '{name}'"
            )));
        }
    }
    Ok(())
}

pub(crate) fn call<C: BridgeClient>(
    params: &Value,
    session: &Session,
    client: &C,
) -> Result<Value, RpcError> {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return Err(RpcError::invalid_params(
            "tools/call requires a string 'name'",
        ));
    };
    let empty = Value::Object(serde_json::Map::new());
    let arguments = match params.get("arguments") {
        Some(value @ Value::Object(_)) => value,
        None | Some(Value::Null) => &empty,
        Some(_) => {
            return Err(RpcError::invalid_params(
                "'arguments' must be a JSON object",
            ))
        }
    };
    // An unknown name is a caller bug; a known name outside the profile is a permission answer.
    if tier(name).is_none() {
        return Err(RpcError::invalid_params(format!("Unknown tool '{name}'")));
    }
    if !permitted(name, &session.options) {
        return Ok(tool_failure(&Failure::new(
            "permission_denied",
            denial_text(name, session),
        )));
    }
    reject_unknown_keys(name, arguments)?;
    match dispatch(name, arguments, session, client) {
        Ok((text, structured)) => Ok(tool_success(&text, structured)),
        Err(ToolError::Params(error)) => Err(error),
        Err(ToolError::Bridge(failure)) => Ok(tool_failure(&failure)),
    }
}

fn denial_text(name: &str, session: &Session) -> String {
    if session.options.read_only {
        format!(
            "当前 MCP 以只读模式启动，`{name}` 不可用。请让用户在 `quany mcp` 时去掉 \
             `--read-only` 后重启服务。"
        )
    } else {
        format!(
            "当前 MCP 没有写盘权限，`{name}` 不可用。请让用户在 `quany mcp` 时加上 \
             `--allow-publish` 后重启服务。只读查询和改稿（patch_document）不受影响。"
        )
    }
}

fn tool_success(text: &str, structured: Value) -> Value {
    json!({
        "content": [{"type": "text", "text": text}],
        "structuredContent": structured,
        "isError": false,
    })
}

fn tool_failure(failure: &Failure) -> Value {
    json!({
        "content": [{"type": "text", "text": failure_text(failure)}],
        "isError": true,
    })
}

/// Turn a bridge failure into something a model can act on without a second round trip.
fn failure_text(failure: &Failure) -> String {
    let message = failure.message.as_str();
    match failure.error.as_str() {
        "version_conflict" => {
            let current = failure
                .current_version
                .map(|version| version.to_string())
                .unwrap_or_else(|| "未知".to_string());
            let base = failure
                .base_version
                .map(|version| version.to_string())
                .unwrap_or_else(|| "未知".to_string());
            format!(
                "版本冲突：文档在你读取后被改动了（base_version {base}，当前 doc_version {current}）。\
                 请重新调用 read_document 拿到最新 doc_version，再重试本次修改。"
            )
        }
        "read_only" => format!(
            "写入被拒绝：该文档以只读方式打开（{message}）。请让用户用可写方式重新打开后再试。"
        ),
        "not_running" => {
            format!("QuanY 未运行（或 CLI 无法连上桥）：{message}。请先启动应用，再重试。")
        }
        "no_workspace_folder" => {
            format!("当前窗口没有绑定工作区文件夹（{message}）。请在应用里绑定一个文件夹后再检索。")
        }
        "unlinked_draft" => format!(
            "这是一份尚未保存到磁盘的草稿（{message}）。请先保存（Ctrl+S 或另存为），再发布。"
        ),
        "document_not_found" => {
            format!("找不到该文档（{message}）。请先调用 get_workspace_overview 确认 doc_id。")
        }
        "window_not_found" => {
            format!("找不到该窗口（{message}）。请先调用 get_workspace_overview 确认 window_id。")
        }
        "revision_not_found" => {
            format!("找不到该修订快照（{message}）。请先不带 seq 列一次修订列表。")
        }
        "body_too_large" => format!(
            "内容超过 4 MiB 单次传输上限（{message}）。请用 start_line / end_line 分段读取，或拆小后再写入。"
        ),
        "not_open" => format!("目标文档没有打开（{message}）。请先 open_or_focus。"),
        "timeout" => format!("等待 QuanY 响应超时（{message}）。请确认应用是否卡住后重试。"),
        other => format!("{other}: {message}"),
    }
}

fn dispatch<C: BridgeClient>(
    name: &str,
    args: &Value,
    session: &Session,
    client: &C,
) -> Result<(String, Value), ToolError> {
    match name {
        OVERVIEW => overview(client),
        READ => read(args, client),
        OUTLINE => outline(args, client),
        TREE => tree(args, client),
        SEARCH => search(args, client),
        REVISIONS => revisions(args, client),
        PATCH => patch(args, session, client),
        WRITE => write_document(args, session, client),
        DRAFT => create_draft(args, client),
        OPEN => open_or_focus(args, session, client),
        STATUS => set_status(args, session, client),
        PUBLISH => publish(args, client),
        other => Err(RpcError::invalid_params(format!("Unknown tool '{other}'")).into()),
    }
}

fn field(value: &Value, key: &str) -> String {
    match value.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => "-".to_string(),
        Some(other) => other.to_string(),
    }
}

/// Resolve a user-supplied path argument relative to this process's working directory so the GUI
/// bridge receives the same absolute path the caller meant.
fn resolve_path(path: &str, key: &str) -> Result<PathBuf, RpcError> {
    if path.trim().is_empty() {
        return Err(RpcError::invalid_params(format!(
            "'{key}' must not be empty"
        )));
    }
    std::path::absolute(path)
        .map_err(|error| RpcError::invalid_params(format!("Cannot resolve '{path}': {error}")))
}

/// A document selector shared by the read-only tools. Absent means the active document.
fn document_target(args: &Value, allow_active: bool) -> Result<Target, RpcError> {
    let doc_id = integer_argument(args, "doc_id")?;
    let path = string_argument(args, "path")?;
    match (doc_id, path) {
        (Some(_), Some(_)) => Err(RpcError::invalid_params(
            "'doc_id' and 'path' are mutually exclusive",
        )),
        (Some(id), None) if id >= 1 => Ok(Target::Doc(id)),
        (Some(_), None) => Err(RpcError::invalid_params(
            "'doc_id' must be a positive integer",
        )),
        (None, Some(path)) => Ok(Target::Path(resolve_path(&path, "path")?)),
        (None, None) if allow_active => Ok(Target::Active),
        (None, None) => Err(RpcError::invalid_params("A document selector is required")),
    }
}

fn overview<C: BridgeClient>(client: &C) -> Result<(String, Value), ToolError> {
    let status = client.call(AgentCommand::Status)?;
    let list = client.call(AgentCommand::List)?;
    let windows = list
        .get("windows")
        .cloned()
        .unwrap_or_else(|| Value::Array(Vec::new()));
    let structured = json!({"status": status, "windows": windows});
    let mut text = String::from("QuanY 工作区概览（status + windows）");
    text.push_str("\n\n");
    text.push_str(&pretty(&structured));
    Ok((text, structured))
}

fn read<C: BridgeClient>(args: &Value, client: &C) -> Result<(String, Value), ToolError> {
    let target = document_target(args, true)?;
    let start = positive_argument(args, "start_line")?;
    let end = positive_argument(args, "end_line")?;
    if matches!((start, end), (Some(first), Some(last)) if first > last) {
        return Err(
            RpcError::invalid_params("'start_line' must not be greater than 'end_line'").into(),
        );
    }
    let numbered = boolean_argument(args, "numbered")?.unwrap_or(true);
    let unbounded = start.is_none() && end.is_none();
    // Request at most the auto-page threshold on an unbounded read so a multi-megabyte manuscript
    // never transfers its whole body (or trips the 4 MiB whole-body cap) just to show one page.
    let (request_start, request_end) = if unbounded {
        (Some(1), Some(AUTO_PAGE_THRESHOLD as usize))
    } else {
        (start, end)
    };
    let mut response = client.call(AgentCommand::Read {
        target,
        start_line: request_start,
        end_line: request_end,
    })?;
    let line_count = response
        .get("line_count")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let auto_truncated = unbounded && line_count > AUTO_PAGE_THRESHOLD;
    if auto_truncated {
        let paged_body = response
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .split('\n')
            .take(AUTO_PAGE)
            .collect::<Vec<_>>()
            .join("\n");
        if let Some(object) = response.as_object_mut() {
            object.insert("body".to_string(), Value::String(paged_body));
            object.insert("start_line".to_string(), json!(1));
            object.insert("end_line".to_string(), json!(AUTO_PAGE));
            object.insert("truncated".to_string(), json!(true));
        }
    }

    let doc_id = field(&response, "doc_id");
    let version = field(&response, "doc_version");
    let total = field(&response, "line_count");
    let name = field(&response, "name");
    let path = field(&response, "path");
    let is_draft = field(&response, "is_draft");
    let pending = field(&response, "pending");
    let encoding = field(&response, "encoding");
    let cursor = field(&response, "cursor_line");
    let selection = field(&response, "selection_end_line");
    let truncated = field(&response, "truncated");
    let first = response
        .get("start_line")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1);
    let last = response
        .get("end_line")
        .and_then(Value::as_u64)
        .unwrap_or(first);
    let showing = format!("{first}-{last}");
    let mut text = format!(
        "doc_id: {doc_id} · doc_version: {version} · line_count: {total} · showing_lines: {showing}\n\
         name: {name} · path: {path} · is_draft: {is_draft} · pending: {pending} · encoding: {encoding}\n\
         cursor_line: {cursor} · selection_end_line: {selection} · truncated: {truncated}"
    );
    text.push_str("\n\n");
    if auto_truncated {
        let count = line_count.to_string();
        let page = AUTO_PAGE.to_string();
        text.push_str("[自动截断] 文档共 ");
        text.push_str(&count);
        text.push_str(" 行，本次只返回第 1-");
        text.push_str(&page);
        text.push_str(
            " 行。请先调用 get_outline 获取大纲，再用 start_line / end_line 分段读取其余内容。\n\n",
        );
    }
    let body = response
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if numbered {
        let start_number = first as usize;
        for (offset, line) in body.split('\n').enumerate() {
            let number = start_number + offset;
            text.push_str(&format!("{number:>4} | {line}\n"));
        }
    } else {
        text.push_str(body);
    }
    Ok((text, response))
}

fn outline<C: BridgeClient>(args: &Value, client: &C) -> Result<(String, Value), ToolError> {
    let target = document_target(args, true)?;
    let response = client.call(AgentCommand::Outline { target })?;
    let doc_id = field(&response, "doc_id");
    let version = field(&response, "doc_version");
    let format_kind = field(&response, "format");
    let items = response
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let count = items.len();
    let mut text = format!("文档 {doc_id} · 版本 {version} · {format_kind} · {count} 个条目");
    if items.is_empty() {
        text.push_str("\n文档没有可识别的标题行。");
    }
    for item in &items {
        let line = field(item, "line");
        let level = field(item, "level");
        let title = field(item, "title");
        text.push_str(&format!("\n第{line}行 L{level} {title}"));
    }
    Ok((text, response))
}

fn tree<C: BridgeClient>(args: &Value, client: &C) -> Result<(String, Value), ToolError> {
    let window = string_argument(args, "window_id")?;
    let response = client.call(AgentCommand::Tree { window_id: window })?;
    let window_id = field(&response, "window_id");
    let root = field(&response, "root");
    let directories = response
        .get("directories")
        .and_then(Value::as_array)
        .map_or(0, |items| items.len());
    let files = response
        .get("files")
        .and_then(Value::as_array)
        .map_or(0, |items| items.len());
    let mut text = format!(
        "window_id: {window_id} · root: {root}\ndirectories: {directories} 项 · files: {files} 项"
    );
    let errors = response
        .get("errors")
        .and_then(Value::as_array)
        .filter(|entries| !entries.is_empty());
    if let Some(errors) = errors {
        text.push_str("\nerrors: ");
        text.push_str(&pretty(&Value::Array(errors.clone())));
    }
    text.push_str("\n\n");
    text.push_str(&pretty(&response));
    Ok((text, response))
}

fn search<C: BridgeClient>(args: &Value, client: &C) -> Result<(String, Value), ToolError> {
    let term = required_string(args, "term")?;
    if term.trim().is_empty() || term.len() > 256 {
        return Err(
            RpcError::invalid_params("'term' must be 1 to 256 bytes of non-blank text").into(),
        );
    }
    let doc_id = integer_argument(args, "doc_id")?;
    let path = string_argument(args, "path")?;
    let active = boolean_argument(args, "active_document")?.unwrap_or(false);
    let window = string_argument(args, "window_id")?;
    let max_hits = positive_argument(args, "max_hits")?;
    let selectors = u8::from(doc_id.is_some()) + u8::from(path.is_some()) + u8::from(active);
    if selectors > 1 {
        return Err(RpcError::invalid_params(
            "Pass at most one of 'doc_id', 'path' or 'active_document'",
        )
        .into());
    }
    let target = if let Some(id) = doc_id {
        if id < 1 {
            return Err(RpcError::invalid_params("'doc_id' must be a positive integer").into());
        }
        Some(Target::Doc(id))
    } else if let Some(path) = path {
        Some(Target::Path(resolve_path(&path, "path")?))
    } else if active {
        Some(Target::Active)
    } else {
        None
    };
    if target.is_some() && window.is_some() {
        return Err(RpcError::invalid_params(
            "'window_id' only scopes a folder search, not a document search",
        )
        .into());
    }
    let response = client.call(AgentCommand::Search {
        term: term.clone(),
        target,
        window_id: window,
        max_hits,
    })?;
    let hits = response
        .get("hits")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let scope = field(&response, "scope");
    let count = hits.len();
    let mut text = format!("搜索 \"{term}\" · scope: {scope} · {count} 处命中");
    if hits.is_empty() {
        text.push_str("\n没有找到匹配内容。");
    }
    let folder = scope == "folder";
    for hit in &hits {
        let line = field(hit, "line");
        let snippet = field(hit, "snippet");
        if folder {
            let relative = field(hit, "relative");
            text.push_str(&format!("\n{relative}:{line}  {snippet}"));
        } else {
            text.push_str(&format!("\n第{line}行: {snippet}"));
        }
    }
    if response
        .get("truncated")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        text.push_str("\n[截断] 命中数超过上限，请缩小 term 或用 max_hits 精确控制。");
    }
    if let Some(skipped_count) = response
        .get("skipped_large")
        .and_then(Value::as_u64)
        .filter(|&count| count > 0)
    {
        text.push_str(&format!("\n跳过了 {skipped_count} 个过大文件。"));
    }
    let errors = response
        .get("errors")
        .and_then(Value::as_array)
        .filter(|entries| !entries.is_empty());
    if let Some(errors) = errors {
        text.push_str("\n读取失败的文件：");
        text.push_str(&pretty(&Value::Array(errors.clone())));
    }
    Ok((text, response))
}

fn revisions<C: BridgeClient>(args: &Value, client: &C) -> Result<(String, Value), ToolError> {
    let target = document_target(args, true)?;
    let seq = integer_argument(args, "seq")?;
    if seq.is_some_and(|value| value < 1) {
        return Err(RpcError::invalid_params("'seq' must be a positive integer").into());
    }
    let response = client.call(AgentCommand::Revisions { target, seq })?;
    let doc_id = field(&response, "doc_id");
    if let Some(seq) = seq {
        let lines = field(&response, "line_count");
        let chars = field(&response, "char_count");
        let mut text = format!("文档 {doc_id} · 修订 {seq} · {lines} 行 · {chars} 字\n\n");
        text.push_str(
            response
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        );
        return Ok((text, response));
    }
    let list = response
        .get("revisions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let count = list.len();
    let mut text = format!("文档 {doc_id} · {count} 个修订快照\nseq | written | created");
    if list.is_empty() {
        text.push_str("\n没有修订快照。");
    }
    for revision in &list {
        let seq = field(revision, "seq");
        let written = field(revision, "written");
        let created = field(revision, "created");
        text.push_str(&format!("\n{seq} | {written} | {created}"));
    }
    Ok((text, response))
}

fn patch<C: BridgeClient>(
    args: &Value,
    session: &Session,
    client: &C,
) -> Result<(String, Value), ToolError> {
    let target = match integer_argument(args, "doc_id")? {
        Some(id) if id >= 1 => Target::Doc(id),
        Some(_) => {
            return Err(RpcError::invalid_params("'doc_id' must be a positive integer").into())
        }
        None => Target::Active,
    };
    let base_version = required_integer(args, "base_version")?;
    if base_version < 0 {
        return Err(RpcError::invalid_params("'base_version' must not be negative").into());
    }
    let edits = patch_edits(args)?;
    let dry_run = boolean_argument(args, "dry_run")?.unwrap_or(false);
    let response = client.call(AgentCommand::Patch {
        target,
        base_version: base_version as u64,
        edits,
        // A review tool must never reach the disk: publishing is a separate, explicit tool.
        publish: false,
        source: Some(session.source.clone()),
        dry_run,
    })?;
    let doc_id = field(&response, "doc_id");
    let mut text = if dry_run {
        let base = field(&response, "base_version");
        let valid = field(&response, "valid");
        let applied = field(&response, "applied_edits");
        format!("预演成功（未写入、未生成快照）：文档 {doc_id} · base_version {base} · valid {valid} · 将应用 {applied} 处修改")
    } else {
        let version = field(&response, "doc_version");
        let applied = field(&response, "applied_edits");
        let snapshot = field(&response, "snapshot_seq");
        let pending = field(&response, "pending");
        let published = field(&response, "published");
        format!(
            "已应用修改：文档 {doc_id} · doc_version {version} · applied_edits {applied} · \
             snapshot_seq {snapshot} · pending {pending} · published {published}\n\
             （改动在应用内待发布，磁盘文件未变）"
        )
    };
    if dry_run {
        text.push_str("\n\n");
        text.push_str(&pretty(&response));
    }
    Ok((text, response))
}

fn patch_edits(args: &Value) -> Result<Vec<PatchEdit>, RpcError> {
    let Some(value) = args.get("edits") else {
        return Err(RpcError::invalid_params("'edits' is required"));
    };
    let Some(list) = value.as_array() else {
        return Err(RpcError::invalid_params("'edits' must be an array"));
    };
    if list.is_empty() || list.len() > MAX_EDITS {
        return Err(RpcError::invalid_params("'edits' accepts 1 to 256 entries"));
    }
    let mut edits = Vec::with_capacity(list.len());
    for (index, item) in list.iter().enumerate() {
        let edit = serde_json::from_value::<PatchEdit>(item.clone()).map_err(|error| {
            RpcError::invalid_params(format!(
                "'edits'[{index}] is neither {{start_line,end_line,insert}} nor {{from,to,insert}}: {error}"
            ))
        })?;
        edits.push(edit);
    }
    Ok(edits)
}

fn write_document<C: BridgeClient>(
    args: &Value,
    session: &Session,
    client: &C,
) -> Result<(String, Value), ToolError> {
    let target = match integer_argument(args, "doc_id")? {
        Some(id) if id >= 1 => Target::Doc(id),
        Some(_) => {
            return Err(RpcError::invalid_params("'doc_id' must be a positive integer").into())
        }
        None => Target::Active,
    };
    let base_version = required_integer(args, "base_version")?;
    if base_version < 0 {
        return Err(RpcError::invalid_params("'base_version' must not be negative").into());
    }
    let body = required_string(args, "body")?;
    if body.len() > BODY_LIMIT {
        return Err(RpcError::invalid_params("'body' exceeds the 4 MiB body limit").into());
    }
    let response = client.call(AgentCommand::Write {
        target,
        base_version: base_version as u64,
        body,
        // Same rule as patch: a review tool never publishes.
        publish: false,
        source: Some(session.source.clone()),
    })?;
    let doc_id = field(&response, "doc_id");
    let version = field(&response, "doc_version");
    let mut text = format!(
        "已整篇写入：文档 {doc_id} · doc_version {version}（改动在应用内待发布，磁盘文件未变）\n\n"
    );
    text.push_str(&pretty(&response));
    Ok((text, response))
}

fn create_draft<C: BridgeClient>(args: &Value, client: &C) -> Result<(String, Value), ToolError> {
    let body = required_string(args, "body")?;
    if body.len() > BODY_LIMIT {
        return Err(RpcError::invalid_params("'body' exceeds the 4 MiB body limit").into());
    }
    let new_window = boolean_argument(args, "new_window")?.unwrap_or(false);
    let response = client.call(AgentCommand::Draft { new_window, body })?;
    let doc_id = field(&response, "doc_id");
    let mut text = format!("已创建草稿：doc_id {doc_id}（尚未保存到磁盘）\n\n");
    text.push_str(&pretty(&response));
    Ok((text, response))
}

fn is_unc_path(raw: &str, resolved: &Path) -> bool {
    if raw.starts_with(r"\\") || raw.starts_with("//") {
        return true;
    }
    matches!(
        resolved.components().next(),
        Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..))
    )
}

fn open_or_focus<C: BridgeClient>(
    args: &Value,
    session: &Session,
    client: &C,
) -> Result<(String, Value), ToolError> {
    let doc_id = integer_argument(args, "doc_id")?;
    let paths = string_array(args, "paths")?;
    let line = positive_argument(args, "line")?;
    let new_window = boolean_argument(args, "new_window")?.unwrap_or(false);
    let read_only = boolean_argument(args, "read_only")?.unwrap_or(false);
    let create = boolean_argument(args, "create")?.unwrap_or(false);
    if doc_id.is_some() && paths.is_some() {
        return Err(RpcError::invalid_params("'doc_id' and 'paths' are mutually exclusive").into());
    }
    if create && !session.options.allow_publish {
        return Err(Failure::new(
            "permission_denied",
            "创建新文件（`create: true`）会向磁盘写入文件，需要以 `--allow-publish` 启动 `quany mcp`。",
        )
        .into());
    }
    if let Some(paths) = paths {
        if paths.is_empty() || paths.len() > MAX_PATHS {
            return Err(RpcError::invalid_params("'paths' accepts 1 to 64 entries").into());
        }
        let mut absolute = Vec::with_capacity(paths.len());
        for path in &paths {
            let resolved = resolve_path(path, "paths")?;
            if is_unc_path(path, &resolved) {
                return Err(Failure::new(
                    "permission_denied",
                    format!("出于安全边界限制，MCP open_or_focus 不允许打开 UNC 网络路径：{path}"),
                )
                .into());
            }
            absolute.push(resolved);
        }
        let count = absolute.len().to_string();
        let response = client.call(AgentCommand::Open {
            paths: absolute,
            line,
            new_window,
            read_only,
            create,
            confined: true,
        })?;
        let mut text = format!("已请求打开 {count} 个文件\n\n");
        text.push_str(&pretty(&response));
        return Ok((text, response));
    }
    let target = match doc_id {
        Some(id) if id >= 1 => Target::Doc(id),
        Some(_) => {
            return Err(RpcError::invalid_params("'doc_id' must be a positive integer").into())
        }
        None => Target::Active,
    };
    let response = client.call(AgentCommand::Focus { target, line })?;
    let window_id = field(&response, "window_id");
    let doc = field(&response, "doc_id");
    let focused_line = field(&response, "line");
    let mut text =
        format!("已聚焦：window_id {window_id} · doc_id {doc} · line {focused_line}\n\n");
    text.push_str(&pretty(&response));
    Ok((text, response))
}

fn set_status<C: BridgeClient>(
    args: &Value,
    session: &Session,
    client: &C,
) -> Result<(String, Value), ToolError> {
    let text = string_argument(args, "text")?;
    let clear = boolean_argument(args, "clear")?.unwrap_or(false);
    let ttl = integer_argument(args, "ttl_secs")?;
    let (text, ttl_secs) = if clear {
        if text.is_some() {
            return Err(
                RpcError::invalid_params("'text' and 'clear' are mutually exclusive").into(),
            );
        }
        if ttl.is_some() {
            return Err(
                RpcError::invalid_params("'ttl_secs' only applies together with 'text'").into(),
            );
        }
        (None, None)
    } else {
        let Some(text) = text else {
            return Err(RpcError::invalid_params(
                "set_status_slot requires 'text' or 'clear: true'",
            )
            .into());
        };
        let ttl_secs = match ttl {
            None => None,
            Some(seconds) if seconds >= 1 => Some(seconds as u64),
            Some(_) => {
                return Err(
                    RpcError::invalid_params("'ttl_secs' must be a positive integer").into(),
                )
            }
        };
        (Some(text), ttl_secs)
    };
    let source = session.source.clone();
    let response = client.call(AgentCommand::SetStatus {
        source: source.clone(),
        text,
        ttl_secs,
    })?;
    let mut rendered = format!("状态栏槽位已更新（source {source}）\n\n");
    rendered.push_str(&pretty(&response));
    Ok((rendered, response))
}

fn publish<C: BridgeClient>(args: &Value, client: &C) -> Result<(String, Value), ToolError> {
    let target = match integer_argument(args, "doc_id")? {
        Some(id) if id >= 1 => Target::Doc(id),
        Some(_) => {
            return Err(RpcError::invalid_params("'doc_id' must be a positive integer").into())
        }
        None => Target::Active,
    };
    let response = client.call(AgentCommand::Publish { target })?;
    let doc_id = field(&response, "doc_id");
    let version = field(&response, "doc_version");
    let path = field(&response, "path");
    let pending = field(&response, "pending");
    let published = response.get("published").and_then(Value::as_bool);
    if published != Some(true) {
        return Err(Failure::new(
            "publish_conflict",
            format!(
                "未能发布到磁盘：文档 {doc_id}（{path}）存在外部磁盘冲突或原文件缺失，内容仍保留在应用待发布状态（doc_version {version}，pending {pending}）。请在 QuanY 中处理冲突后再发布。"
            ),
        )
        .into());
    }
    let text = format!(
        "已发布到磁盘：doc_id {doc_id} · doc_version {version} · path {path} · pending {pending} · published true"
    );
    Ok((text, response))
}
