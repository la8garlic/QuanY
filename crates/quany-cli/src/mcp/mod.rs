//! A zero-dependency stdio MCP (JSON-RPC 2.0) server for QuanY.
//!
//! The server owns stdout: every frame it writes is one compact JSON-RPC message followed by a
//! newline and a flush, and nothing else is ever printed there. Diagnostics, if any, belong on
//! stderr. Bridge traffic always goes through [`BridgeClient`], which keeps this module testable
//! without a running editor.

use crate::connection;
use quany_protocol::{AgentCommand, Failure, FRAME_LIMIT};
use serde_json::{json, Value};
use std::{
    io::{self, BufRead, Write},
    path::PathBuf,
    time::Duration,
};

mod resources;
mod tools;

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct McpOptions {
    pub workspace: Option<PathBuf>,
    pub dev: bool,
    pub timeout: Duration,
    pub source: Option<String>,
    pub read_only: bool,
    pub allow_publish: bool,
}

/// One JSON-RPC error, using the codes from the JSON-RPC 2.0 / MCP specification.
pub(crate) struct RpcError {
    pub(crate) code: i64,
    pub(crate) message: String,
}

impl RpcError {
    pub(crate) fn parse(message: impl Into<String>) -> Self {
        Self {
            code: -32700,
            message: message.into(),
        }
    }

    pub(crate) fn invalid_request(message: impl Into<String>) -> Self {
        Self {
            code: -32600,
            message: message.into(),
        }
    }

    pub(crate) fn method_not_found(message: impl Into<String>) -> Self {
        Self {
            code: -32601,
            message: message.into(),
        }
    }

    pub(crate) fn invalid_params(message: impl Into<String>) -> Self {
        Self {
            code: -32602,
            message: message.into(),
        }
    }

    pub(crate) fn internal(message: impl Into<String>) -> Self {
        Self {
            code: -32603,
            message: message.into(),
        }
    }
}

impl From<Failure> for RpcError {
    fn from(failure: Failure) -> Self {
        Self::internal(format!("{}: {}", failure.error, failure.message))
    }
}

/// The only way this server reaches the editor. A test double records the commands instead.
pub(crate) trait BridgeClient {
    fn call(&self, command: AgentCommand) -> Result<Value, Failure>;
}

/// The production bridge: one request / one response against the live QuanY pipe.
struct LiveBridge {
    workspace: Option<PathBuf>,
    dev: bool,
    timeout: Duration,
}

impl BridgeClient for LiveBridge {
    fn call(&self, command: AgentCommand) -> Result<Value, Failure> {
        connection::request_bounded(self.workspace.clone(), self.dev, self.timeout, command)
    }
}

/// Per-connection state: the permission tier plus the identity reported to the editor.
pub(crate) struct Session {
    /// Slug used as `source` on writes and as the status-slot owner.
    pub(crate) source: String,
    pub(crate) options: McpOptions,
    pub(crate) initialized: bool,
}

const INSTRUCTIONS: &str = "这是本机写作软件 QuanY（泉涌）的编辑接口。\
先用 get_workspace_overview 了解窗口与当前文档，再用 get_outline 取大纲、read_document 分段阅读；\
长文档会被自动截断，请用 start_line / end_line 逐段读完。\
改稿优先用 patch_document 做局部替换，不要整篇 write_document。\
每次写入都需要 base_version（即读到的 doc_version）；若返回版本冲突，请重新 read_document 拿到最新版本再重试。\
所有修改先进入应用的待发布状态并保留改前快照；除非服务以 --allow-publish 启动并显式调用 publish_document，否则不会直接写盘。";

/// Coerce an arbitrary client name into the `^[a-z0-9][a-z0-9_-]{0,31}$` slug the bridge accepts.
pub(crate) fn sanitize_source(name: &str) -> String {
    let mut slug = String::new();
    for character in name.chars() {
        let lower = character.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() || lower == '_' || lower == '-' {
            slug.push(lower);
        } else if !slug.is_empty() && !slug.ends_with('-') && !slug.ends_with('_') {
            slug.push('-');
        }
    }
    let slug = slug
        .trim_start_matches(|character: char| !character.is_ascii_alphanumeric())
        .trim_end_matches('-');
    let mut end = slug.len().min(32);
    while end > 0 && !slug.is_char_boundary(end) {
        end -= 1;
    }
    let slug = slug[..end].trim_end_matches('-');
    if slug.is_empty() {
        "mcp-client".to_string()
    } else {
        slug.to_string()
    }
}

pub fn serve(options: McpOptions) -> Result<(), Failure> {
    let bridge = LiveBridge {
        workspace: options.workspace.clone(),
        dev: options.dev,
        timeout: options.timeout,
    };
    let stdin = io::stdin().lock();
    let stdout = io::stdout().lock();
    serve_io(stdin, stdout, options, &bridge)
}

/// Read one newline-terminated frame, refusing to grow past [`FRAME_LIMIT`].
///
/// `BufRead::read_until` has no size cap, so a peer that never sends a newline would make the
/// server allocate without bound. Reading through `fill_buf` keeps the buffer bounded while
/// still returning a whole line in the common case.
fn read_frame(reader: &mut impl BufRead, buffer: &mut Vec<u8>) -> Result<usize, Failure> {
    let mut total = 0;
    loop {
        let available = match reader.fill_buf() {
            Ok(available) => available,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(Failure::new("io_error", error.to_string())),
        };
        if available.is_empty() {
            return Ok(total);
        }
        match available.iter().position(|&byte| byte == b'\n') {
            Some(index) => {
                if total + index + 1 > FRAME_LIMIT {
                    reader.consume(index + 1);
                    return Ok(total + index + 1);
                }
                buffer.extend_from_slice(&available[..=index]);
                reader.consume(index + 1);
                return Ok(total + index + 1);
            }
            None => {
                let taken = available.len();
                if total + taken > FRAME_LIMIT {
                    reader.consume(taken);
                    return Ok(total + taken);
                }
                buffer.extend_from_slice(available);
                reader.consume(taken);
                total += taken;
                if total > FRAME_LIMIT {
                    return Ok(total);
                }
            }
        }
    }
}

/// The transport loop, split out so tests can drive it with an in-memory reader and writer.
pub(crate) fn serve_io<R: BufRead, W: Write, C: BridgeClient>(
    mut reader: R,
    mut writer: W,
    options: McpOptions,
    client: &C,
) -> Result<(), Failure> {
    let source = match &options.source {
        Some(explicit) => explicit.clone(),
        None => "mcp-client".to_string(),
    };
    let mut session = Session {
        source,
        options,
        initialized: false,
    };
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        let read = read_frame(&mut reader, &mut buffer)?;
        if read == 0 {
            return Ok(());
        }
        if read > FRAME_LIMIT {
            // A frame this large means the stream is unusable; answer once and stop.
            let frame = error_frame(
                Value::Null,
                RpcError::invalid_request("The request exceeds the MCP frame limit"),
            );
            write_frame(&mut writer, &frame)?;
            return Ok(());
        }
        let Ok(text) = std::str::from_utf8(&buffer) else {
            let frame = error_frame(Value::Null, RpcError::parse("The request is not UTF-8"));
            write_frame(&mut writer, &frame)?;
            continue;
        };
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(text) {
            Ok(message) => {
                if let Some(frame) = handle_message(&message, &mut session, client) {
                    write_frame(&mut writer, &frame)?;
                }
            }
            Err(error) => {
                let frame = error_frame(
                    Value::Null,
                    RpcError::parse(format!("Invalid JSON: {error}")),
                );
                write_frame(&mut writer, &frame)?;
            }
        }
    }
}

fn write_frame(writer: &mut impl Write, frame: &Value) -> Result<(), Failure> {
    serde_json::to_writer(&mut *writer, frame)
        .map_err(|error| Failure::new("io_error", error.to_string()))?;
    writer
        .write_all(b"\n")
        .map_err(|error| Failure::new("io_error", error.to_string()))?;
    writer
        .flush()
        .map_err(|error| Failure::new("io_error", error.to_string()))
}

fn error_frame(id: Value, error: RpcError) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": error.code, "message": error.message},
    })
}

/// `None` means "this message must not be answered" (a notification).
fn handle_message<C: BridgeClient>(
    message: &Value,
    session: &mut Session,
    client: &C,
) -> Option<Value> {
    let Some(object) = message.as_object() else {
        return Some(error_frame(
            Value::Null,
            RpcError::invalid_request("A JSON-RPC message must be an object"),
        ));
    };
    let id = object.get("id").cloned();
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Some(error_frame(
            id.unwrap_or(Value::Null),
            RpcError::invalid_request("'jsonrpc' must be '2.0'"),
        ));
    }
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        // An envelope without a method is a broken request, not a notification: report it even
        // when it carries no id.
        let envelope_id = id.clone().unwrap_or(Value::Null);
        return Some(error_frame(
            envelope_id,
            RpcError::invalid_request("A JSON-RPC request needs a string 'method'"),
        ));
    };
    // A notification has no `id`: it is processed silently even when we do not know the method.
    let id = id?;
    let params = object.get("params").cloned().unwrap_or(Value::Null);
    let outcome = match method {
        "initialize" => Ok(initialize(&params, session)),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools::definitions(&session.options)})),
        "tools/call" if !session.initialized => Err(RpcError {
            code: -32002,
            message: "Server not initialized".to_string(),
        }),
        "tools/call" => tools::call(&params, session, client),
        "resources/list" => Ok(json!({"resources": resources::list()})),
        "resources/templates/list" => Ok(json!({"resourceTemplates": resources::templates()})),
        "resources/read" => resources::read(&params, client),
        _ => Err(RpcError::method_not_found(format!(
            "Method '{method}' is not supported"
        ))),
    };
    Some(match outcome {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(error) => error_frame(id, error),
    })
}

fn initialize(params: &Value, session: &mut Session) -> Value {
    let requested = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let version = if requested == "2025-03-26" || requested == "2024-11-05" {
        requested
    } else {
        "2025-03-26"
    };
    if !session.initialized {
        session.initialized = true;
        // An explicit `--source` is the operator's decision and always wins.
        if session.options.source.is_none() {
            let name = params
                .get("clientInfo")
                .and_then(|info| info.get("name"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            session.source = sanitize_source(name);
        }
    }
    json!({
        "protocolVersion": version,
        "capabilities": {
            "tools": {"listChanged": false},
            "resources": {"subscribe": false, "listChanged": false},
        },
        "serverInfo": {"name": "quany", "version": env!("CARGO_PKG_VERSION")},
        "instructions": INSTRUCTIONS,
    })
}

/// Read a string argument. `Ok(None)` means it was absent or explicitly null.
pub(crate) fn string_argument(args: &Value, key: &str) -> Result<Option<String>, RpcError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(RpcError::invalid_params(format!(
            "'{key}' must be a string"
        ))),
    }
}

pub(crate) fn required_string(args: &Value, key: &str) -> Result<String, RpcError> {
    string_argument(args, key)?
        .ok_or_else(|| RpcError::invalid_params(format!("'{key}' is required")))
}

pub(crate) fn boolean_argument(args: &Value, key: &str) -> Result<Option<bool>, RpcError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(*flag)),
        Some(_) => Err(RpcError::invalid_params(format!(
            "'{key}' must be a boolean"
        ))),
    }
}

pub(crate) fn integer_argument(args: &Value, key: &str) -> Result<Option<i64>, RpcError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_i64()
            .map(Some)
            .ok_or_else(|| RpcError::invalid_params(format!("'{key}' must be an integer"))),
    }
}

pub(crate) fn required_integer(args: &Value, key: &str) -> Result<i64, RpcError> {
    integer_argument(args, key)?
        .ok_or_else(|| RpcError::invalid_params(format!("'{key}' is required")))
}

/// A 1-based line number, a document id or any other strictly positive count.
pub(crate) fn positive_argument(args: &Value, key: &str) -> Result<Option<usize>, RpcError> {
    match integer_argument(args, key)? {
        None => Ok(None),
        Some(value) if value >= 1 => usize::try_from(value)
            .map(Some)
            .map_err(|_| RpcError::invalid_params(format!("'{key}' is too large"))),
        Some(_) => Err(RpcError::invalid_params(format!(
            "'{key}' must be a positive integer"
        ))),
    }
}

pub(crate) fn string_array(args: &Value, key: &str) -> Result<Option<Vec<String>>, RpcError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => {
            let mut values = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                let Some(text) = item.as_str() else {
                    return Err(RpcError::invalid_params(format!(
                        "'{key}'[{index}] must be a string"
                    )));
                };
                values.push(text.to_string());
            }
            Ok(Some(values))
        }
        Some(_) => Err(RpcError::invalid_params(format!(
            "'{key}' must be an array of strings"
        ))),
    }
}

/// Pretty JSON for the `text` block. `Value` serialization cannot fail for a parsed value.
pub(crate) fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())
}
