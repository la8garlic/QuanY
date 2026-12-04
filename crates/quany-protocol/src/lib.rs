use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

pub const VERSION: u32 = 1;
pub const MANIFEST: &str = "agent-bridge.json";
pub const PIPE_PREFIX: &str = r"\\.\pipe\quany-bridge-";
pub const BODY_LIMIT: usize = 4 * 1024 * 1024;
pub const FRAME_LIMIT: usize = 24 * 1024 * 1024 + 65536;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Manifest {
    pub protocol_version: u32,
    pub app_version: String,
    pub pid: u32,
    pub mode: String,
    pub data_dir: PathBuf,
    pub pipe: String,
    pub token: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Request {
    pub token: String,
    #[serde(flatten)]
    pub command: AgentCommand,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum AgentCommand {
    Status,
    List,
    Read {
        target: Target,
    },
    Open {
        paths: Vec<PathBuf>,
        line: Option<usize>,
        new_window: bool,
        read_only: bool,
        create: bool,
    },
    Draft {
        quick: bool,
        new_window: bool,
        body: String,
    },
    Write {
        target: Target,
        base_version: u64,
        body: String,
        publish: bool,
    },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Target {
    Active,
    Doc(i64),
    Quick,
    Path(PathBuf),
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Response {
    Ok { result: Value },
    Err { error: Failure },
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Failure {
    pub error: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_version: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_version: Option<u64>,
}

impl Failure {
    pub fn new(error: &str, message: impl Into<String>) -> Self {
        Self {
            error: error.into(),
            message: message.into(),
            current_version: None,
            base_version: None,
        }
    }

    pub fn version_conflict(current_version: u64, base_version: u64) -> Self {
        Self {
            current_version: Some(current_version),
            base_version: Some(base_version),
            ..Self::new(
                "version_conflict",
                "The document changed after the supplied base version",
            )
        }
    }
}
