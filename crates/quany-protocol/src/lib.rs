use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub const VERSION: u32 = 1;
pub const MANIFEST: &str = "agent-bridge.json";
pub const PIPE_PREFIX: &str = r"\\.\pipe\quany-bridge-";
pub const BODY_LIMIT: usize = 4 * 1024 * 1024;
pub const FRAME_LIMIT: usize = 24 * 1024 * 1024 + 65536;
pub const APP_IDENTIFIER: &str = "cn.quany.writer";
pub const DEV_APP_IDENTIFIER: &str = "cn.quany.writer.dev";
pub const DEV_DATA_DIR: &str = ".quany-dev";
pub const REPO_MARKERS: &[&str] = &[".git", "Cargo.toml", "tauri.conf.json", "ui/index.html"];

/// Validate the shared source slug used by status slots and agent-authored edits.
pub fn valid_source(source: &str) -> bool {
    let mut bytes = source.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_lowercase() || first.is_ascii_digit())
        && source.len() <= 32
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' || byte == b'-'
        })
}

/// Identify network UNC and device namespace paths while allowing local verbatim drive paths.
pub fn is_unc_path(path: &Path) -> bool {
    let text = path.to_string_lossy();
    let normalized = text.replace('/', "\\");
    let lower = normalized.to_ascii_lowercase();
    if let Some(remainder) = lower.strip_prefix(r"\\?\") {
        if remainder.starts_with("unc\\") {
            return true;
        }
        let bytes = remainder.as_bytes();
        return !(bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\');
    }
    if lower.starts_with(r"\\.\") {
        return true;
    }
    normalized.starts_with(r"\\")
}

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

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum AgentCommand {
    Status,
    List,
    Read {
        target: Target,
        /// Optional 1-based inclusive start line for sliced reads.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_line: Option<usize>,
        /// Optional 1-based inclusive end line for sliced reads.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_line: Option<usize>,
    },
    Open {
        paths: Vec<PathBuf>,
        line: Option<usize>,
        new_window: bool,
        read_only: bool,
        create: bool,
        /// When true (set by MCP), the bridge restricts `paths` to currently bound workspace
        /// folders and rejects UNC paths and symlink/junction reparse points.
        #[serde(default, skip_serializing_if = "is_false")]
        confined: bool,
    },
    Draft {
        new_window: bool,
        body: String,
    },
    Write {
        target: Target,
        base_version: u64,
        body: String,
        publish: bool,
        /// Optional identity of the editing tool, reported to the editor so the change can be
        /// labelled as an agent edit instead of an anonymous full-body rewrite.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
    },
    /// Apply one batch of incremental edits on top of `base_version`.
    ///
    /// Unlike `write`, only the touched ranges travel over the wire, so an agent can change line 5
    /// and line 2900 of a long manuscript without resending the whole body.
    Patch {
        target: Target,
        base_version: u64,
        edits: Vec<PatchEdit>,
        publish: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        /// When true, validate the base version, writability and edit coordinates without writing
        /// to the library, creating a snapshot or notifying viewports.
        #[serde(default, skip_serializing_if = "is_false")]
        dry_run: bool,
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
    /// Parse and return document headings/chapters with 1-based line numbers.
    Outline {
        target: Target,
    },
    /// Scan the bound workspace folder of the active or named editor window.
    Tree {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window_id: Option<String>,
    },
    /// Search text inside one document (`target: Some(_)`) or across the bound workspace folder
    /// (`target: None`).
    Search {
        term: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<Target>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_hits: Option<usize>,
    },
    /// List revision snapshots (`seq: None`) or read one snapshot body (`seq: Some(n)`).
    Revisions {
        target: Target,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seq: Option<i64>,
    },
    /// Focus the window/tab holding `target` (including unsaved drafts) and optionally jump to a
    /// 1-based line number.
    Focus {
        target: Target,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<usize>,
    },
    /// Publish an already-staged pending document to its linked disk file without resending body.
    Publish {
        target: Target,
    },
}

/// One incremental edit applied by [`AgentCommand::Patch`].
///
/// Both shapes are accepted on the wire and are told apart by their required keys, so an agent can
/// either think in lines (what a human reads in a file) or in the UTF-16 offsets CodeMirror already
/// uses internally.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum PatchEdit {
    /// 1-based line range edit.
    /// - `end_line == start_line - 1` + `insert: Some(text)` inserts before `start_line`
    ///   (`start_line == line_count + 1` appends at EOF).
    /// - `end_line >= start_line` + `insert: Some(text)` replaces `start_line..=end_line`.
    /// - `end_line >= start_line` + `insert: None` deletes `start_line..=end_line` (including the
    ///   separator `\n`).
    Lines {
        start_line: usize,
        end_line: usize,
        #[serde(default)]
        insert: Option<String>,
    },
    /// UTF-16 code-unit range `[from, to)` matching CodeMirror / `chunks::Edit`.
    Range {
        from: usize,
        to: usize,
        insert: String,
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

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Target {
    Active,
    Doc(i64),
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
                target: Target::Active,
                start_line: None,
                end_line: None,
            }),
            r#"{"token":"t","method":"read","params":{"target":{"kind":"active"}}}"#
        );
        assert_eq!(
            request(AgentCommand::Draft {
                new_window: true,
                body: "稿".into(),
            }),
            r#"{"token":"t","method":"draft","params":{"new_window":true,"body":"稿"}}"#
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
                window_id: "editor-2".into(),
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

    /// A `write` frame written before `source` existed must keep parsing, and the new field must
    /// stay absent from the serialized shape so old readers see exactly the JSON they expect.
    #[test]
    fn write_without_a_source_stays_compatible() {
        let legacy: Request = serde_json::from_str(
            r#"{"token":"t","method":"write","params":{"target":{"kind":"active"},"base_version":3,"body":"正文","publish":false}}"#,
        )
        .expect("a legacy write parses");
        assert!(matches!(
            legacy.command,
            AgentCommand::Write { base_version: 3, source: None, ref body, .. } if body == "正文"
        ));
        assert_eq!(
            request(AgentCommand::Write {
                target: Target::Active,
                base_version: 3,
                body: "正文".into(),
                publish: false,
                source: None,
            }),
            r#"{"token":"t","method":"write","params":{"target":{"kind":"active"},"base_version":3,"body":"正文","publish":false}}"#
        );
        assert_eq!(
            request(AgentCommand::Write {
                target: Target::Doc(7),
                base_version: 1,
                body: "稿".into(),
                publish: true,
                source: Some("claude-code".into()),
            }),
            r#"{"token":"t","method":"write","params":{"target":{"kind":"doc","value":7},"base_version":1,"body":"稿","publish":true,"source":"claude-code"}}"#
        );
    }

    #[test]
    fn patch_accepts_line_and_offset_edits() {
        let parsed: Request = serde_json::from_str(
            r#"{"token":"t","method":"patch","params":{"target":{"kind":"doc","value":9},"base_version":4,"edits":[
                {"start_line":5,"end_line":5,"insert":"新第五行"},
                {"start_line":8,"end_line":7,"insert":"插入"},
                {"start_line":2,"end_line":3},
                {"from":10,"to":12,"insert":"x"}
            ],"publish":true,"source":"assistant"}}"#,
        )
        .expect("a patch parses");
        let AgentCommand::Patch {
            target,
            base_version,
            edits,
            publish,
            source,
            dry_run,
        } = parsed.command
        else {
            panic!("expected a patch command");
        };
        assert_eq!(base_version, 4);
        assert!(publish);
        assert_eq!(source.as_deref(), Some("assistant"));
        assert!(!dry_run);
        assert!(matches!(target, Target::Doc(9)));
        assert_eq!(
            edits,
            vec![
                PatchEdit::Lines {
                    start_line: 5,
                    end_line: 5,
                    insert: Some("新第五行".into()),
                },
                PatchEdit::Lines {
                    start_line: 8,
                    end_line: 7,
                    insert: Some("插入".into()),
                },
                PatchEdit::Lines {
                    start_line: 2,
                    end_line: 3,
                    insert: None,
                },
                PatchEdit::Range {
                    from: 10,
                    to: 12,
                    insert: "x".into(),
                },
            ]
        );
    }

    #[test]
    fn patch_omits_an_absent_source_and_round_trips() {
        let command = AgentCommand::Patch {
            target: Target::Active,
            base_version: 0,
            edits: vec![PatchEdit::Range {
                from: 0,
                to: 0,
                insert: "开头".into(),
            }],
            publish: false,
            source: None,
            dry_run: false,
        };
        let wire = request(command);
        assert_eq!(
            wire,
            r#"{"token":"t","method":"patch","params":{"target":{"kind":"active"},"base_version":0,"edits":[{"from":0,"to":0,"insert":"开头"}],"publish":false}}"#
        );
        let round: Request = serde_json::from_str(&wire).expect("a patch round-trips");
        assert!(matches!(
            round.command,
            AgentCommand::Patch { base_version: 0, source: None, dry_run: false, ref edits, .. }
            if edits.len() == 1
        ));
        // An `edits` list is mandatory: a patch that touches nothing is a caller bug, not a no-op.
        assert!(serde_json::from_str::<Request>(
            r#"{"token":"t","method":"patch","params":{"target":{"kind":"active"},"base_version":0,"publish":false}}"#
        )
        .is_err());
    }

    #[test]
    fn read_line_range_and_patch_dry_run_round_trip() {
        let sliced = request(AgentCommand::Read {
            target: Target::Doc(5),
            start_line: Some(10),
            end_line: Some(40),
        });
        assert_eq!(
            sliced,
            r#"{"token":"t","method":"read","params":{"target":{"kind":"doc","value":5},"start_line":10,"end_line":40}}"#
        );
        let parsed_sliced: Request = serde_json::from_str(&sliced).expect("sliced read parses");
        assert!(matches!(
            parsed_sliced.command,
            AgentCommand::Read {
                target: Target::Doc(5),
                start_line: Some(10),
                end_line: Some(40),
            }
        ));

        let legacy_read: Request = serde_json::from_str(
            r#"{"token":"t","method":"read","params":{"target":{"kind":"active"}}}"#,
        )
        .expect("legacy read parses");
        assert!(matches!(
            legacy_read.command,
            AgentCommand::Read {
                target: Target::Active,
                start_line: None,
                end_line: None,
            }
        ));

        let dry = request(AgentCommand::Patch {
            target: Target::Doc(3),
            base_version: 8,
            edits: vec![PatchEdit::Lines {
                start_line: 1,
                end_line: 1,
                insert: Some("首行".into()),
            }],
            publish: false,
            source: Some("claude-code".into()),
            dry_run: true,
        });
        assert_eq!(
            dry,
            r#"{"token":"t","method":"patch","params":{"target":{"kind":"doc","value":3},"base_version":8,"edits":[{"start_line":1,"end_line":1,"insert":"首行"}],"publish":false,"source":"claude-code","dry_run":true}}"#
        );
        let parsed_dry: Request = serde_json::from_str(&dry).expect("dry-run patch parses");
        assert!(matches!(
            parsed_dry.command,
            AgentCommand::Patch {
                target: Target::Doc(3),
                base_version: 8,
                publish: false,
                dry_run: true,
                ..
            }
        ));
    }

    #[test]
    fn extended_workspace_and_navigation_commands_round_trip() {
        let outline = request(AgentCommand::Outline {
            target: Target::Active,
        });
        assert_eq!(
            outline,
            r#"{"token":"t","method":"outline","params":{"target":{"kind":"active"}}}"#
        );
        let parsed_outline: Request = serde_json::from_str(&outline).expect("outline parses");
        assert!(matches!(
            parsed_outline.command,
            AgentCommand::Outline {
                target: Target::Active
            }
        ));

        let tree_default = request(AgentCommand::Tree { window_id: None });
        assert_eq!(tree_default, r#"{"token":"t","method":"tree","params":{}}"#);
        let parsed_tree_empty: Request =
            serde_json::from_str(&tree_default).expect("empty tree parses");
        assert!(matches!(
            parsed_tree_empty.command,
            AgentCommand::Tree { window_id: None }
        ));
        let tree_window = request(AgentCommand::Tree {
            window_id: Some("editor-2".into()),
        });
        assert_eq!(
            tree_window,
            r#"{"token":"t","method":"tree","params":{"window_id":"editor-2"}}"#
        );

        let search_folder = request(AgentCommand::Search {
            term: "夜渡".into(),
            target: None,
            window_id: Some("editor-1".into()),
            max_hits: Some(50),
        });
        assert_eq!(
            search_folder,
            r#"{"token":"t","method":"search","params":{"term":"夜渡","window_id":"editor-1","max_hits":50}}"#
        );
        let parsed_search_folder: Request =
            serde_json::from_str(&search_folder).expect("folder search parses");
        assert!(matches!(
            parsed_search_folder.command,
            AgentCommand::Search {
                ref term,
                target: None,
                ref window_id,
                max_hits: Some(50),
            } if term == "夜渡" && window_id.as_deref() == Some("editor-1")
        ));

        let search_doc = request(AgentCommand::Search {
            term: "章节".into(),
            target: Some(Target::Doc(9)),
            window_id: None,
            max_hits: None,
        });
        assert_eq!(
            search_doc,
            r#"{"token":"t","method":"search","params":{"term":"章节","target":{"kind":"doc","value":9}}}"#
        );

        let revisions_list = request(AgentCommand::Revisions {
            target: Target::Doc(4),
            seq: None,
        });
        assert_eq!(
            revisions_list,
            r#"{"token":"t","method":"revisions","params":{"target":{"kind":"doc","value":4}}}"#
        );
        let revisions_one = request(AgentCommand::Revisions {
            target: Target::Doc(4),
            seq: Some(12),
        });
        assert_eq!(
            revisions_one,
            r#"{"token":"t","method":"revisions","params":{"target":{"kind":"doc","value":4},"seq":12}}"#
        );
        let parsed_rev: Request =
            serde_json::from_str(&revisions_one).expect("revisions read parses");
        assert!(matches!(
            parsed_rev.command,
            AgentCommand::Revisions {
                target: Target::Doc(4),
                seq: Some(12),
            }
        ));

        let focus_no_line = request(AgentCommand::Focus {
            target: Target::Doc(7),
            line: None,
        });
        assert_eq!(
            focus_no_line,
            r#"{"token":"t","method":"focus","params":{"target":{"kind":"doc","value":7}}}"#
        );
        let focus_line = request(AgentCommand::Focus {
            target: Target::Doc(7),
            line: Some(128),
        });
        assert_eq!(
            focus_line,
            r#"{"token":"t","method":"focus","params":{"target":{"kind":"doc","value":7},"line":128}}"#
        );
        let parsed_focus: Request = serde_json::from_str(&focus_line).expect("focus parses");
        assert!(matches!(
            parsed_focus.command,
            AgentCommand::Focus {
                target: Target::Doc(7),
                line: Some(128),
            }
        ));

        let publish = request(AgentCommand::Publish {
            target: Target::Doc(11),
        });
        assert_eq!(
            publish,
            r#"{"token":"t","method":"publish","params":{"target":{"kind":"doc","value":11}}}"#
        );
        let parsed_publish: Request = serde_json::from_str(&publish).expect("publish parses");
        assert!(matches!(
            parsed_publish.command,
            AgentCommand::Publish {
                target: Target::Doc(11),
            }
        ));
    }

    #[test]
    fn patch_edit_rejects_unknown_fields_and_open_confined_defaults_false() {
        // Common agent hallucination: `text` instead of `insert` must fail rather than defaulting
        // `insert` to `None` and deleting the line.
        assert!(
            serde_json::from_str::<PatchEdit>(r#"{"start_line":5,"end_line":5,"text":"foo"}"#)
                .is_err()
        );
        assert!(
            serde_json::from_str::<PatchEdit>(r#"{"from":0,"to":0,"insert":"x","extra":1}"#)
                .is_err()
        );
        assert!(serde_json::from_str::<PatchEdit>(
            r#"{"start_line":5,"end_line":5,"insert":"foo","extra":true}"#
        )
        .is_err());

        let legacy_open: Request = serde_json::from_str(
            r#"{"token":"t","method":"open","params":{"paths":["a.txt"],"line":null,"new_window":false,"read_only":false,"create":false}}"#,
        )
        .expect("legacy open parses");
        assert!(matches!(
            legacy_open.command,
            AgentCommand::Open {
                confined: false,
                ..
            }
        ));
        let confined_wire = request(AgentCommand::Open {
            paths: vec![PathBuf::from("a.txt")],
            line: None,
            new_window: false,
            read_only: false,
            create: false,
            confined: true,
        });
        assert!(confined_wire.contains(r#""confined":true"#));
        let round: Request = serde_json::from_str(&confined_wire).expect("confined open parses");
        assert!(matches!(
            round.command,
            AgentCommand::Open { confined: true, .. }
        ));
    }
}
