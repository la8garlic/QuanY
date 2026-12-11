//! The MCP resources: four fixed URIs plus three templated ones.
//!
//! Every resource is a thin read over the same bridge commands the tools use, so an MCP client
//! that prefers resources over tools sees exactly the same data.

use super::{BridgeClient, RpcError};
use quany_protocol::{AgentCommand, Target};
use serde_json::{json, Value};

enum Kind {
    Body,
    Outline,
    Revisions,
}

pub(crate) fn list() -> Vec<Value> {
    vec![
        json!({
            "uri": "quany://status",
            "name": "QuanY status",
            "description": "Bridge status of the running editor.",
            "mimeType": "application/json",
        }),
        json!({
            "uri": "quany://windows",
            "name": "QuanY windows",
            "description": "Every open editor window and the document it holds.",
            "mimeType": "application/json",
        }),
        json!({
            "uri": "quany://doc/active",
            "name": "Active document",
            "description": "Body of the document focused in the active window.",
            "mimeType": "text/plain",
        }),
        json!({
            "uri": "quany://workspace/tree",
            "name": "Workspace tree",
            "description": "Directory and file listing of the bound workspace folder.",
            "mimeType": "application/json",
        }),
    ]
}

pub(crate) fn templates() -> Vec<Value> {
    vec![
        json!({
            "uriTemplate": "quany://doc/{doc_id}",
            "name": "Document body",
            "description": "Body of one document, addressed by its numeric id.",
            "mimeType": "text/plain",
        }),
        json!({
            "uriTemplate": "quany://doc/{doc_id}/outline",
            "name": "Document outline",
            "description": "Headings of one document with 1-based line numbers.",
            "mimeType": "application/json",
        }),
        json!({
            "uriTemplate": "quany://doc/{doc_id}/revisions",
            "name": "Document revisions",
            "description": "Revision snapshot list of one document.",
            "mimeType": "application/json",
        }),
    ]
}

pub(crate) fn read<C: BridgeClient>(params: &Value, client: &C) -> Result<Value, RpcError> {
    let uri = params
        .get("uri")
        .and_then(Value::as_str)
        .ok_or_else(|| RpcError::invalid_params("resources/read requires a string 'uri'"))?;
    let (mime_type, text) = match uri {
        "quany://status" => (
            "application/json",
            encode(&client.call(AgentCommand::Status)?),
        ),
        "quany://windows" => (
            "application/json",
            encode(&client.call(AgentCommand::List)?),
        ),
        "quany://doc/active" => ("text/plain", read_body(client, Target::Active)?),
        "quany://workspace/tree" => (
            "application/json",
            encode(&client.call(AgentCommand::Tree { window_id: None })?),
        ),
        other => document_resource(other, client)?,
    };
    Ok(json!({
        "contents": [{"uri": uri, "mimeType": mime_type, "text": text}],
    }))
}

fn document_resource<C: BridgeClient>(
    uri: &str,
    client: &C,
) -> Result<(&'static str, String), RpcError> {
    let rest = uri
        .strip_prefix("quany://doc/")
        .ok_or_else(|| RpcError::invalid_params(format!("Unknown resource URI '{uri}'")))?;
    let (id_text, kind) = if let Some(id) = rest.strip_suffix("/outline") {
        (id, Kind::Outline)
    } else if let Some(id) = rest.strip_suffix("/revisions") {
        (id, Kind::Revisions)
    } else {
        (rest, Kind::Body)
    };
    let doc_id = parse_doc_id(id_text)?;
    match kind {
        Kind::Outline => Ok((
            "application/json",
            encode(&client.call(AgentCommand::Outline {
                target: Target::Doc(doc_id),
            })?),
        )),
        Kind::Revisions => Ok((
            "application/json",
            encode(&client.call(AgentCommand::Revisions {
                target: Target::Doc(doc_id),
                seq: None,
            })?),
        )),
        Kind::Body => Ok(("text/plain", read_body(client, Target::Doc(doc_id))?)),
    }
}

fn read_body<C: BridgeClient>(client: &C, target: Target) -> Result<String, RpcError> {
    let value = client
        .call(AgentCommand::Read {
            target,
            start_line: None,
            end_line: None,
        })
        .map_err(|failure| {
            if failure.error == "body_too_large" {
                RpcError {
                    code: -32001,
                    message: "body_too_large: This document is too large for a single resource read; use read_document with start_line and end_line to read it in sections.".to_string(),
                }
            } else {
                failure.into()
            }
        })?;
    document_body(&value)
}

fn parse_doc_id(text: &str) -> Result<i64, RpcError> {
    let digits = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    match text.parse::<i64>() {
        Ok(id) if digits && id > 0 => Ok(id),
        _ => Err(RpcError::invalid_params(format!(
            "A document URI needs a positive integer id, got '{text}'"
        ))),
    }
}

/// Serialize a bridge result. A parsed `Value` always serializes.
fn encode(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| value.to_string())
}

fn document_body(value: &Value) -> Result<String, RpcError> {
    value
        .get("body")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| RpcError::internal("The bridge response is missing a document body"))
}
