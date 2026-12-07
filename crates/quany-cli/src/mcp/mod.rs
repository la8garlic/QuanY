#![allow(dead_code)]

use quany_protocol::Failure;
use std::{path::PathBuf, time::Duration};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct McpOptions {
    pub workspace: Option<PathBuf>,
    pub dev: bool,
    pub timeout: Duration,
    pub source: Option<String>,
    pub read_only: bool,
    pub allow_publish: bool,
}

pub fn serve(_options: McpOptions) -> Result<(), Failure> {
    Err(Failure::new(
        "not_implemented",
        "MCP server is not implemented yet",
    ))
}
