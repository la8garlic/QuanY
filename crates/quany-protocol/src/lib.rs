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

/// Event stream topics an external subscriber may narrow the feed to.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EventTopic {
    /// Writing activity: inserted and deleted character counts only, never body text.
    Activity,
    /// Active document switches and completed saves.
    Document,
    /// External status slot changes.
    Status,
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
    /// Upgrade the connection to a long-lived newline-delimited JSON event stream.
    Subscribe {
        /// An empty list subscribes to every topic.
        #[serde(default)]
        topics: Vec<EventTopic>,
    },
    /// Write or clear one plain-text slot in the main window status bar.
    SetStatus {
        source: String,
        text: Option<String>,
        ttl_secs: Option<u64>,
    },
}

/// One plain-text status bar slot owned by an external process.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StatusSlot {
    pub source: String,
    pub text: String,
}

/// One newline-delimited frame pushed to a subscribed connection.
///
/// Every variant carries metadata only. Document bodies never enter this stream, so a
/// local monitoring tool cannot read an unpublished manuscript from it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum BridgeEvent {
    /// First frame after a subscription is accepted.
    Subscribed {
        protocol_version: u32,
        topics: Vec<EventTopic>,
    },
    /// Writing activity telemetry, strictly without any body text.
    Activity {
        ts_ms: u64,
        window_id: String,
        doc_id: i64,
        inserted_chars: usize,
        deleted_utf16: usize,
        doc_version: u64,
    },
    /// The active document of a window changed.
    DocumentFocus {
        ts_ms: u64,
        window_id: String,
        doc_id: Option<i64>,
    },
    /// A document finished writing to disk.
    DocumentSaved {
        ts_ms: u64,
        doc_id: i64,
        is_draft: bool,
        pending: bool,
    },
    /// The external status bar slots changed. Plain text only.
    StatusChanged { ts_ms: u64, slots: Vec<StatusSlot> },
    /// The internal broadcast queue overflowed and dropped old events for this subscriber.
    Lagged { dropped: u64 },
}

impl BridgeEvent {
    /// The topic this event belongs to, or `None` for control frames that are always
    /// delivered (`subscribed` and `lagged`).
    pub fn topic(&self) -> Option<EventTopic> {
        match self {
            Self::Subscribed { .. } | Self::Lagged { .. } => None,
            Self::Activity { .. } => Some(EventTopic::Activity),
            Self::DocumentFocus { .. } | Self::DocumentSaved { .. } => Some(EventTopic::Document),
            Self::StatusChanged { .. } => Some(EventTopic::Status),
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn request(command: AgentCommand) -> String {
        serde_json::to_string(&Request {
            token: "t".into(),
            command,
        })
        .expect("a request serializes")
    }

    #[test]
    fn existing_commands_keep_their_wire_shape() {
        assert_eq!(
            request(AgentCommand::Status),
            r#"{"token":"t","method":"status"}"#
        );
        assert_eq!(
            request(AgentCommand::Read {
                target: Target::Active
            }),
            r#"{"token":"t","method":"read","params":{"target":{"kind":"active"}}}"#
        );
        assert_eq!(
            request(AgentCommand::Draft {
                quick: false,
                new_window: true,
                body: "稿".into(),
            }),
            r#"{"token":"t","method":"draft","params":{"quick":false,"new_window":true,"body":"稿"}}"#
        );
    }

    #[test]
    fn subscribe_accepts_an_omitted_topic_list() {
        let empty = request(AgentCommand::Subscribe { topics: Vec::new() });
        assert_eq!(
            empty,
            r#"{"token":"t","method":"subscribe","params":{"topics":[]}}"#
        );
        // The adjacent `params` envelope is required, but its body may be empty.
        let parsed: Request =
            serde_json::from_str(r#"{"token":"t","method":"subscribe","params":{}}"#)
                .expect("subscribe");
        assert!(
            matches!(parsed.command, AgentCommand::Subscribe { ref topics } if topics.is_empty())
        );
        let filtered: Request = serde_json::from_str(
            r#"{"token":"t","method":"subscribe","params":{"topics":["activity","document"]}}"#,
        )
        .expect("subscribe");
        assert!(matches!(
            filtered.command,
            AgentCommand::Subscribe { ref topics }
            if *topics == [EventTopic::Activity, EventTopic::Document]
        ));
    }

    #[test]
    fn set_status_omits_optional_fields() {
        let parsed: Request =
            serde_json::from_str(r#"{"token":"t","method":"set_status","params":{"source":"a"}}"#)
                .expect("set_status");
        assert!(matches!(
            parsed.command,
            AgentCommand::SetStatus { ref source, text: None, ttl_secs: None } if source == "a"
        ));
        assert_eq!(
            request(AgentCommand::SetStatus {
                source: "a".into(),
                text: Some("今日 1 字".into()),
                ttl_secs: Some(15),
            }),
            r#"{"token":"t","method":"set_status","params":{"source":"a","text":"今日 1 字","ttl_secs":15}}"#
        );
    }

    #[test]
    fn event_frames_are_tagged_and_topic_filtered() {
        let activity = BridgeEvent::Activity {
            ts_ms: 7,
            window_id: "editor-1".into(),
            doc_id: 3,
            inserted_chars: 2,
            deleted_utf16: 1,
            doc_version: 9,
        };
        assert_eq!(
            serde_json::to_string(&activity).expect("an event serializes"),
            r#"{"event":"activity","ts_ms":7,"window_id":"editor-1","doc_id":3,"inserted_chars":2,"deleted_utf16":1,"doc_version":9}"#
        );
        assert_eq!(activity.topic(), Some(EventTopic::Activity));
        assert_eq!(
            BridgeEvent::DocumentFocus {
                ts_ms: 1,
                window_id: "quick".into(),
                doc_id: None,
            }
            .topic(),
            Some(EventTopic::Document)
        );
        assert_eq!(
            BridgeEvent::DocumentSaved {
                ts_ms: 1,
                doc_id: 2,
                is_draft: true,
                pending: false,
            }
            .topic(),
            Some(EventTopic::Document)
        );
        assert_eq!(
            BridgeEvent::Subscribed {
                protocol_version: VERSION,
                topics: Vec::new(),
            }
            .topic(),
            None
        );
        assert_eq!(BridgeEvent::Lagged { dropped: 4 }.topic(), None);
        let round: BridgeEvent = serde_json::from_str(r#"{"event":"lagged","dropped":4}"#)
            .expect("a lagged frame parses");
        assert!(matches!(round, BridgeEvent::Lagged { dropped: 4 }));
    }

    #[test]
    fn status_changes_carry_the_slots_and_belong_to_the_status_topic() {
        let changed = BridgeEvent::StatusChanged {
            ts_ms: 12,
            slots: vec![StatusSlot {
                source: "typing-speed".into(),
                text: "今日 2,450 字 · 68 字/分".into(),
            }],
        };
        assert_eq!(
            serde_json::to_string(&changed).expect("a status frame serializes"),
            r#"{"event":"status_changed","ts_ms":12,"slots":[{"source":"typing-speed","text":"今日 2,450 字 · 68 字/分"}]}"#
        );
        assert_eq!(changed.topic(), Some(EventTopic::Status));
        // `status` was documented as a topic long before any event used it, so it must now
        // actually select something.
        assert!(changed
            .topic()
            .is_some_and(|topic| topic == EventTopic::Status));
        let round: BridgeEvent = serde_json::from_str(
            r#"{"event":"status_changed","ts_ms":12,"slots":[{"source":"a","text":"b"}]}"#,
        )
        .expect("a status frame parses");
        assert_eq!(
            round,
            BridgeEvent::StatusChanged {
                ts_ms: 12,
                slots: vec![StatusSlot {
                    source: "a".into(),
                    text: "b".into(),
                }],
            }
        );
        // An empty slot list is a valid "everything expired" frame, not a control frame.
        assert_eq!(
            BridgeEvent::StatusChanged {
                ts_ms: 0,
                slots: Vec::new(),
            }
            .topic(),
            Some(EventTopic::Status)
        );
    }
}
