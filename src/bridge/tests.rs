//! End-to-end tests for the bridge: real named pipes, a real token exchange, and a real
//! SQLite library, all driven through the same `dispatch` the app uses.
//!
//! They live beside the modules rather than inside them because the module under test is the
//! *combination* of transport and handlers — a frame that is read wrongly only shows up as a
//! wrong reply.
use super::handlers::*;
use super::transport::*;
use super::*;
use crate::{
    archive, chunks,
    events::StatusSlots,
    patch,
    storage::{self, Library, Session},
    windows::session::{self, WindowSession},
};
use quany_protocol::{
    AgentCommand, BridgeEvent, EventTopic, Failure, PatchEdit, Request, Response, Target,
};
use serde_json::{json, Value};
use std::{
    io::{BufRead, Write},
    sync::Arc,
    time::Duration,
};
use tokio::runtime::Builder;

fn request(manifest: &Manifest, token: &str, command: AgentCommand) -> Result<Response> {
    let mut pipe = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&manifest.pipe)?;
    serde_json::to_writer(
        &mut pipe,
        &Request {
            token: token.to_owned(),
            command,
        },
    )?;
    pipe.write_all(b"\n")?;
    let mut line = Vec::new();
    std::io::BufReader::new(pipe).read_until(b'\n', &mut line)?;
    Ok(serde_json::from_slice(&line)?)
}

fn ok(response: Response) -> Value {
    match response {
        Response::Ok { result } => result,
        Response::Err { error } => panic!("unexpected response: {error:?}"),
    }
}

#[test]
fn agent_version_and_pending_body_survive_restart() -> Result<()> {
    let root = tempfile::tempdir()?;
    let library = Library::open(root.path(), root.path(), false)?;
    let id = library.access(|Session { db, .. }| {
        let id = storage::insert_scratch(db)?;
        assert_eq!(
            write_body(db, id, 0, "agent")?
                .expect("write version")
                .doc_version,
            1
        );
        Ok(id)
    })?;
    drop(library);
    let library = Library::open(root.path(), root.path(), false)?;
    library.access(|Session { db, .. }| {
        let stale = write_body(db, id, 0, "stale")?.expect_err("stale version");
        assert_eq!(stale.current_version, Some(1));
        assert!(storage::agent_write_held(db, id)?);
        assert_eq!(read_value(&library, db, id, None, None)?["body"], "agent");
        Ok(())
    })
}

#[test]
fn local_pipe_authentication_and_document_exchange() -> Result<()> {
    let root = tempfile::tempdir()?;
    let directory = dunce::canonicalize(root.path())?;
    let library = Arc::new(Library::open(&directory, &directory, false)?);
    let manifest = Manifest {
        protocol_version: VERSION,
        app_version: "test".into(),
        pid: std::process::id(),
        mode: "workspace".into(),
        data_dir: directory.clone(),
        pipe: pipe_name(&directory)?,
        token: new_token()?,
    };
    let runtime = Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        let server = listener(&manifest.pipe, true)?;
        let info = manifest.clone();
        let handle = tokio::spawn(serve(
            info.pipe.clone(),
            info.token.clone(),
            server,
            EventBus::new(),
            move |command| {
                let library = library.clone();
                let info = info.clone();
                async move {
                    let mut conflict = None;
                    let result = library.access(|Session { db, .. }| {
                        let layouts = session::list(db)?
                            .into_iter()
                            .map(|layout| (layout, true))
                            .collect::<Vec<_>>();
                        match command {
                            AgentCommand::Status => Ok(status_payload(
                                &info,
                                &layouts,
                                &inventory(db, &layouts, |_| false)?,
                            )),
                            AgentCommand::List => {
                                Ok(json!({"windows": inventory(db, &layouts, |_| false)?}))
                            }
                            AgentCommand::Draft { body, .. } => {
                                let tx = db.transaction()?;
                                let id = storage::insert_scratch_with_body(&tx, &body)?;
                                let mut layout = WindowSession::new("editor-1".into());
                                layout.insert_tab(session::WindowTab::new(id, false), 0);
                                session::save(&tx, &mut layout)?;
                                tx.commit()?;
                                Ok(json!({"doc_id": id}))
                            }
                            AgentCommand::Read {
                                target,
                                start_line,
                                end_line,
                            } => read_value(
                                &library,
                                db,
                                target_doc(db, target, &layouts)?,
                                start_line,
                                end_line,
                            ),
                            AgentCommand::Write {
                                target,
                                base_version,
                                body,
                                ..
                            } => {
                                let id = target_doc(db, target, &layouts)?;
                                match write_body(db, id, base_version, &body)? {
                                    Ok(outcome) => Ok(json!({
                                        "doc_version": outcome.doc_version,
                                        "snapshot": archive::read(db, id, 1)?,
                                        "snapshot_seq": outcome.snapshot_seq,
                                    })),
                                    Err(error) => {
                                        conflict = Some(error);
                                        Ok(Value::Null)
                                    }
                                }
                            }
                            AgentCommand::Open { .. } => {
                                Err("Opening a native window requires the GUI".into())
                            }
                            AgentCommand::Patch { .. } => Err("Patch needs the full host".into()),
                            AgentCommand::Subscribe { .. } => {
                                Err("Subscribe is handled during the upgrade".into())
                            }
                            AgentCommand::SetStatus { .. } => {
                                Err("Status slots need a live AppHandle".into())
                            }
                            AgentCommand::Outline { .. }
                            | AgentCommand::Tree { .. }
                            | AgentCommand::Search { .. }
                            | AgentCommand::Revisions { .. }
                            | AgentCommand::Focus { .. }
                            | AgentCommand::Publish { .. } => {
                                Err("Extended bridge commands are not wired in this test".into())
                            }
                        }
                    });
                    if let Some(error) = conflict {
                        return Err(error);
                    }
                    result.map_err(app_error)
                }
            },
        ));
        let workflow = tokio::task::spawn_blocking(move || -> Result<()> {
            let token = &manifest.token;
            let invalid = request(&manifest, "invalid", AgentCommand::Status)?;
            assert!(matches!(invalid, Response::Err { error } if error.error == "unauthorized"));
            assert_eq!(
                ok(request(&manifest, token, AgentCommand::Status)?)["running"],
                true
            );
            let id = ok(request(
                &manifest,
                token,
                AgentCommand::Draft {
                    new_window: false,
                    body: "原稿".into(),
                },
            )?)["doc_id"]
                .as_i64()
                .expect("draft ID");
            let list = ok(request(&manifest, token, AgentCommand::List)?);
            assert_eq!(list["windows"][0]["tabs"][0]["doc_id"], id);
            assert_eq!(
                ok(request(
                    &manifest,
                    token,
                    AgentCommand::Read {
                        target: Target::Active,
                        start_line: None,
                        end_line: None,
                    }
                )?)["body"],
                "原稿"
            );
            let write = |base_version| {
                request(
                    &manifest,
                    token,
                    AgentCommand::Write {
                        target: Target::Doc(id),
                        base_version,
                        body: "updated".into(),
                        publish: false,
                        source: None,
                    },
                )
            };
            let result = ok(write(0)?);
            assert_eq!(result["doc_version"], 1);
            assert_eq!(result["snapshot"], "原稿");
            // The returned snapshot seq really addresses the pre-write body.
            assert_eq!(result["snapshot_seq"], 1);
            assert!(
                matches!(write(0)?, Response::Err { error } if error.error == "version_conflict"
                && error.current_version == Some(1) && error.base_version == Some(0))
            );
            assert_eq!(
                ok(request(
                    &manifest,
                    token,
                    AgentCommand::Read {
                        target: Target::Doc(id),
                        start_line: None,
                        end_line: None,
                    }
                )?)["body"],
                "updated"
            );
            Ok(())
        })
        .await?;
        handle.abort();
        workflow
    })
}

/// Open a raw subscriber connection and send the handshake frame.
fn subscribe(manifest: &Manifest, token: &str, topics: Vec<EventTopic>) -> Result<fs::File> {
    let mut pipe = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&manifest.pipe)?;
    serde_json::to_writer(
        &mut pipe,
        &Request {
            token: token.to_owned(),
            command: AgentCommand::Subscribe { topics },
        },
    )?;
    pipe.write_all(b"\n")?;
    pipe.flush()?;
    Ok(pipe)
}

fn next_frame(pipe: &mut fs::File) -> Result<BridgeEvent> {
    let mut line = Vec::new();
    std::io::BufReader::new(pipe).read_until(b'\n', &mut line)?;
    Ok(serde_json::from_slice(&line)?)
}

/// Spin up a bridge whose short-connection path only serves status slots.
fn status_bridge(directory: &Path) -> Result<(Manifest, Arc<StatusSlots>)> {
    let manifest = Manifest {
        protocol_version: VERSION,
        app_version: "test".into(),
        pid: std::process::id(),
        mode: "workspace".into(),
        data_dir: directory.to_path_buf(),
        pipe: pipe_name(directory)?,
        token: new_token()?,
    };
    Ok((manifest, Arc::new(StatusSlots::new())))
}

#[test]
fn subscription_requires_the_bridge_token() -> Result<()> {
    let root = tempfile::tempdir()?;
    let directory = dunce::canonicalize(root.path())?;
    let (manifest, _) = status_bridge(&directory)?;
    let runtime = Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        let server = listener(&manifest.pipe, true)?;
        let info = manifest.clone();
        let handle = tokio::spawn(serve(
            info.pipe.clone(),
            info.token.clone(),
            server,
            EventBus::new(),
            move |_| async { Err(Failure::new("unused", "unused")) },
        ));
        let workflow = tokio::task::spawn_blocking(move || -> Result<()> {
            let mut pipe = subscribe(&manifest, "wrong-token", Vec::new())?;
            let mut line = Vec::new();
            std::io::BufReader::new(&mut pipe).read_until(b'\n', &mut line)?;
            let response: Response = serde_json::from_slice(&line)?;
            // An unauthenticated subscribe must never be upgraded to a stream.
            assert!(matches!(response, Response::Err { error } if error.error == "unauthorized"));
            Ok(())
        })
        .await?;
        handle.abort();
        workflow
    })
}

#[test]
fn subscribers_receive_the_handshake_then_live_activity_events() -> Result<()> {
    let root = tempfile::tempdir()?;
    let directory = dunce::canonicalize(root.path())?;
    let (manifest, _) = status_bridge(&directory)?;
    let events = EventBus::new();
    let runtime = Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        let server = listener(&manifest.pipe, true)?;
        let info = manifest.clone();
        let bus = events.clone();
        let handle = tokio::spawn(serve(
            info.pipe.clone(),
            info.token.clone(),
            server,
            bus,
            move |_| async { Err(Failure::new("unused", "unused")) },
        ));
        let workflow = tokio::task::spawn_blocking(move || -> Result<()> {
            let mut pipe = subscribe(&manifest, &manifest.token, Vec::new())?;
            assert_eq!(
                next_frame(&mut pipe)?,
                BridgeEvent::Subscribed {
                    protocol_version: VERSION,
                    topics: Vec::new(),
                }
            );
            // The editor publishes while the client is blocked reading the pipe.
            let activity = BridgeEvent::Activity {
                ts_ms: 1,
                window_id: "editor-1".into(),
                doc_id: 7,
                inserted_chars: 12,
                deleted_utf16: 3,
                doc_version: 4,
            };
            events.emit(activity.clone());
            assert_eq!(next_frame(&mut pipe)?, activity);
            events.emit(BridgeEvent::DocumentSaved {
                ts_ms: 2,
                doc_id: 7,
                is_draft: false,
                pending: false,
            });
            assert!(matches!(
                next_frame(&mut pipe)?,
                BridgeEvent::DocumentSaved { doc_id: 7, .. }
            ));
            Ok(())
        })
        .await?;
        handle.abort();
        workflow
    })
}

#[test]
fn topic_filters_drop_events_outside_the_subscription() -> Result<()> {
    let root = tempfile::tempdir()?;
    let directory = dunce::canonicalize(root.path())?;
    let (manifest, _) = status_bridge(&directory)?;
    let events = EventBus::new();
    let runtime = Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        let server = listener(&manifest.pipe, true)?;
        let info = manifest.clone();
        let bus = events.clone();
        let handle = tokio::spawn(serve(
            info.pipe.clone(),
            info.token.clone(),
            server,
            bus,
            move |_| async { Err(Failure::new("unused", "unused")) },
        ));
        let workflow = tokio::task::spawn_blocking(move || -> Result<()> {
            let mut pipe = subscribe(&manifest, &manifest.token, vec![EventTopic::Document])?;
            assert_eq!(
                next_frame(&mut pipe)?,
                BridgeEvent::Subscribed {
                    protocol_version: VERSION,
                    topics: vec![EventTopic::Document],
                }
            );
            // Emitted first, but filtered out, so it must never reach the client.
            events.emit(BridgeEvent::Activity {
                ts_ms: 1,
                window_id: "editor-1".into(),
                doc_id: 7,
                inserted_chars: 1,
                deleted_utf16: 0,
                doc_version: 1,
            });
            events.emit(BridgeEvent::DocumentFocus {
                ts_ms: 2,
                window_id: "editor-1".into(),
                doc_id: Some(7),
            });
            assert!(matches!(
                next_frame(&mut pipe)?,
                BridgeEvent::DocumentFocus {
                    doc_id: Some(7),
                    ..
                }
            ));
            Ok(())
        })
        .await?;
        handle.abort();
        workflow
    })
}

#[test]
fn status_slots_round_trip_through_the_rpc_path() -> Result<()> {
    let root = tempfile::tempdir()?;
    let directory = dunce::canonicalize(root.path())?;
    let (manifest, slots) = status_bridge(&directory)?;
    let runtime = Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        let server = listener(&manifest.pipe, true)?;
        let info = manifest.clone();
        let handle = tokio::spawn(serve(
            info.pipe.clone(),
            info.token.clone(),
            server,
            EventBus::new(),
            move |command| {
                let slots = slots.clone();
                async move {
                    match command {
                        AgentCommand::SetStatus {
                            source,
                            text,
                            ttl_secs,
                        } => {
                            let items = slots.apply(&source, text.as_deref(), ttl_secs)?;
                            Ok(json!({ "slots": items }))
                        }
                        _ => Err(Failure::new("unused", "unused")),
                    }
                }
            },
        ));
        let workflow = tokio::task::spawn_blocking(move || -> Result<()> {
            let token = &manifest.token;
            let set = |source: &str, text: Option<&str>, ttl_secs: Option<u64>| -> Result<Value> {
                Ok(ok(request(
                    &manifest,
                    token,
                    AgentCommand::SetStatus {
                        source: source.to_owned(),
                        text: text.map(str::to_owned),
                        ttl_secs,
                    },
                )?))
            };
            let written = set("typing-speed", Some("今日 2,450 字 · 68 字/分"), Some(15))?;
            assert_eq!(written["slots"][0]["source"], "typing-speed");
            assert_eq!(written["slots"][0]["text"], "今日 2,450 字 · 68 字/分");
            // A second source appears alongside the first.
            let both = set("pomodoro", Some("🍅 24:59"), None)?;
            assert_eq!(both["slots"].as_array().expect("slots").len(), 2);
            // An invalid source is refused with a clear error.
            assert!(matches!(
                request(&manifest, token, AgentCommand::SetStatus {
                    source: "Bad Source".into(), text: Some("x".into()), ttl_secs: None,
                })?,
                Response::Err { error } if error.error == "invalid_request"
            ));
            // Clearing removes only the named slot.
            let cleared = set("typing-speed", None, None)?;
            assert_eq!(cleared["slots"].as_array().expect("slots").len(), 1);
            assert_eq!(cleared["slots"][0]["source"], "pomodoro");
            // An empty string clears just like an absent one.
            assert!(set("pomodoro", Some(""), None)?["slots"]
                .as_array()
                .expect("slots")
                .is_empty());
            Ok(())
        })
        .await?;
        handle.abort();
        workflow
    })
}

/// A quiet subscriber must be probed with `try_read`, never with a blocking read: the old
/// probe parked the stream for the whole timeout, so an event published right after an
/// idle period could not reach the client until the read gave up.
#[test]
fn an_idle_subscriber_is_probed_without_blocking_and_still_gets_status_changes() -> Result<()> {
    let root = tempfile::tempdir()?;
    let directory = dunce::canonicalize(root.path())?;
    let pipe = pipe_name(&directory)?;
    let events = EventBus::new();
    let runtime = Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        let server = listener(&pipe, true)?;
        let bus = events.clone();
        let handle = tokio::spawn(async move {
            server.connect().await?;
            // Short enough that many probe rounds elapse during the test.
            stream_events(
                server,
                &bus,
                vec![EventTopic::Status],
                Duration::from_millis(20),
            )
            .await
        });
        let workflow = tokio::task::spawn_blocking(move || -> Result<()> {
            let client = fs::OpenOptions::new().read(true).write(true).open(&pipe)?;
            let mut reader = std::io::BufReader::new(client);
            let mut next = || -> Result<BridgeEvent> {
                let mut line = Vec::new();
                reader.read_until(b'\n', &mut line)?;
                Ok(serde_json::from_slice(&line)?)
            };
            assert_eq!(
                next()?,
                BridgeEvent::Subscribed {
                    protocol_version: VERSION,
                    topics: vec![EventTopic::Status],
                }
            );
            // Many probe rounds pass with no input. A blocking probe would still be
            // sitting in its read here, and the event below would never arrive in time.
            std::thread::sleep(Duration::from_millis(250));
            let changed = BridgeEvent::StatusChanged {
                ts_ms: 5,
                slots: vec![quany_protocol::StatusSlot {
                    source: "typing-speed".into(),
                    text: "今日 2,450 字 · 68 字/分".into(),
                }],
            };
            events.emit(changed.clone());
            assert_eq!(next()?, changed);
            // `status` really selects something now, and it still excludes other topics.
            events.emit(BridgeEvent::Activity {
                ts_ms: 6,
                window_id: "editor-1".into(),
                doc_id: 7,
                inserted_chars: 1,
                deleted_utf16: 0,
                doc_version: 1,
            });
            let cleared = BridgeEvent::StatusChanged {
                ts_ms: 7,
                slots: Vec::new(),
            };
            events.emit(cleared.clone());
            assert_eq!(next()?, cleared);
            Ok(())
        })
        .await?;
        handle.abort();
        workflow
    })
}

/// A scratch document holding exactly `body`, already at version 1.
fn seeded(root: &Path, body: &str) -> Result<(Library, i64)> {
    let library = Library::open(root, root, false)?;
    let id = library.access(|Session { db, .. }| {
        let id = storage::insert_scratch(db)?;
        write_body(db, id, 0, body)?.expect("seed write");
        Ok(id)
    })?;
    Ok((library, id))
}

/// Apply one patch and return its outcome plus the exact body it produced.
///
/// `patch_body` expects payloads that are already folded, exactly like the request path hands
/// them over, so the tests normalise here too.
fn apply(
    library: &Library,
    id: i64,
    base: u64,
    edits: &[PatchEdit],
) -> Result<(PatchedOutcome, String)> {
    library.access(|Session { db, .. }| {
        let normalized = patch::normalize_edits(edits)
            .map_err(|failure| crate::error::Error::message(failure.message))?;
        let outcome = patch_body(db, id, base, &normalized)?.expect("patch applies");
        let body = chunks::read_body(db, id)?;
        Ok((outcome, body))
    })
}

#[test]
fn patch_replaces_distant_lines_and_snapshots_the_body_it_replaced() -> Result<()> {
    let root = tempfile::tempdir()?;
    let lines: Vec<String> = (1..=2900).map(|n| format!("第{n}行")).collect();
    let original = lines.join("\n");
    let (library, id) = seeded(root.path(), &original)?;
    // Five edits against one base version: two far-apart replacements, a head insert, an EOF
    // append and a deleted middle line. Line numbers all describe the pre-patch document.
    let (first, body) = apply(
        &library,
        id,
        1,
        &[
            PatchEdit::Lines {
                start_line: 5,
                end_line: 5,
                insert: Some("AI 改写的第五行".into()),
            },
            PatchEdit::Lines {
                start_line: 2900,
                end_line: 2900,
                insert: Some("AI 改写的末行".into()),
            },
            PatchEdit::Lines {
                start_line: 1,
                end_line: 0,
                insert: Some("文首插入".into()),
            },
            PatchEdit::Lines {
                start_line: 2901,
                end_line: 2900,
                insert: Some("文末追加".into()),
            },
            PatchEdit::Lines {
                start_line: 100,
                end_line: 100,
                insert: None,
            },
        ],
    )?;
    assert_eq!(first.doc_version, 2);
    assert_eq!(first.edits.len(), 5);
    let mut expected = vec!["文首插入".to_owned()];
    for n in 1..=2900 {
        if n == 100 {
            continue;
        }
        expected.push(match n {
            5 => "AI 改写的第五行".to_owned(),
            2900 => "AI 改写的末行".to_owned(),
            _ => format!("第{n}行"),
        });
    }
    expected.push("文末追加".to_owned());
    let after_first = expected.join("\n");
    assert_eq!(body, after_first);
    // The snapshot must hold the text exactly as it was before the patch.
    let seq = first.snapshot_seq.expect("a pre-edit snapshot");
    library.access(|Session { db, .. }| {
        assert_eq!(archive::read(db, id, seq)?, original);
        Ok(())
    })?;

    // A second batch works on the new version and can delete both a middle and the last line.
    let (second, body) = apply(
        &library,
        id,
        2,
        &[
            PatchEdit::Lines {
                start_line: 3,
                end_line: 3,
                insert: None,
            },
            PatchEdit::Lines {
                start_line: 2901,
                end_line: 2901,
                insert: None,
            },
        ],
    )?;
    assert_eq!(second.doc_version, 3);
    expected.remove(2);
    expected.pop();
    assert_eq!(body, expected.join("\n"));
    assert!(!body.ends_with('\n'));
    let seq = second.snapshot_seq.expect("a pre-edit snapshot");
    library.access(|Session { db, .. }| {
        assert_eq!(archive::read(db, id, seq)?, after_first);
        Ok(())
    })?;
    Ok(())
}

#[test]
fn patch_line_numbers_and_utf16_offsets_land_on_the_same_text() -> Result<()> {
    let root = tempfile::tempdir()?;
    let original = "一\n二\n三\n四\n五\n六\n七\n八\n九\n十";
    let (library, id) = seeded(root.path(), original)?;
    // Line 2 replacement, line 9 deletion and a raw offset edit on line 1 in one batch.
    let (outcome, body) = apply(
        &library,
        id,
        1,
        &[
            PatchEdit::Lines {
                start_line: 2,
                end_line: 2,
                insert: Some("二改".into()),
            },
            PatchEdit::Lines {
                start_line: 9,
                end_line: 9,
                insert: None,
            },
            PatchEdit::Range {
                from: 0,
                to: 1,
                insert: "壹".into(),
            },
        ],
    )?;
    assert_eq!(outcome.doc_version, 2);
    assert_eq!(body, "壹\n二改\n三\n四\n五\n六\n七\n八\n十");

    // Line inserts keep the line they were placed before.
    let (_, body) = apply(
        &library,
        id,
        2,
        &[PatchEdit::Lines {
            start_line: 1,
            end_line: 0,
            insert: Some("序".into()),
        }],
    )?;
    assert_eq!(body, "序\n壹\n二改\n三\n四\n五\n六\n七\n八\n十");

    // CRLF and CR payloads are folded into `\n`, exactly like a full-body write.
    let (_, body) = apply(
        &library,
        id,
        3,
        &[PatchEdit::Range {
            from: 0,
            to: 0,
            insert: "甲\r\n乙\r丙".into(),
        }],
    )?;
    assert_eq!(body, "甲\n乙\n丙序\n壹\n二改\n三\n四\n五\n六\n七\n八\n十");

    // An empty document takes the insert as its body, without a phantom blank line.
    library.access(|Session { db, .. }| {
        storage::replace_content(db, id, "")?;
        Ok(())
    })?;
    let (_, body) = apply(
        &library,
        id,
        4,
        &[PatchEdit::Lines {
            start_line: 1,
            end_line: 0,
            insert: Some("白纸".into()),
        }],
    )?;
    assert_eq!(body, "白纸");
    Ok(())
}

#[test]
fn invalid_patches_are_refused_before_the_body_is_touched() -> Result<()> {
    let root = tempfile::tempdir()?;
    // Line 1 holds a surrogate pair, so UTF-16 offset 1 falls inside it.
    let original = "😀甲\n乙\n丙";
    let (library, id) = seeded(root.path(), original)?;
    let cases = [
        ("empty edits", 1u64, Vec::new(), "invalid_request"),
        (
            "overlapping lines",
            1,
            vec![
                PatchEdit::Lines {
                    start_line: 2,
                    end_line: 2,
                    insert: Some("x".into()),
                },
                PatchEdit::Lines {
                    start_line: 2,
                    end_line: 3,
                    insert: Some("y".into()),
                },
            ],
            "invalid_request",
        ),
        (
            "two inserts at one offset",
            1,
            vec![
                PatchEdit::Lines {
                    start_line: 2,
                    end_line: 1,
                    insert: Some("a".into()),
                },
                PatchEdit::Lines {
                    start_line: 2,
                    end_line: 1,
                    insert: Some("b".into()),
                },
            ],
            "invalid_request",
        ),
        (
            "line zero",
            1,
            vec![PatchEdit::Lines {
                start_line: 0,
                end_line: 0,
                insert: Some("x".into()),
            }],
            "invalid_request",
        ),
        (
            "line past the end",
            1,
            vec![PatchEdit::Lines {
                start_line: 4,
                end_line: 4,
                insert: Some("x".into()),
            }],
            "invalid_request",
        ),
        (
            "backwards line range",
            1,
            vec![PatchEdit::Lines {
                start_line: 3,
                end_line: 1,
                insert: Some("x".into()),
            }],
            "invalid_request",
        ),
        (
            "surrogate split",
            1,
            vec![PatchEdit::Range {
                from: 1,
                to: 1,
                insert: "x".into(),
            }],
            "invalid_request",
        ),
        (
            "range past the end",
            1,
            vec![PatchEdit::Range {
                from: 0,
                to: 999,
                insert: "x".into(),
            }],
            "invalid_request",
        ),
        (
            "NUL in an insert",
            1,
            vec![PatchEdit::Range {
                from: 0,
                to: 0,
                insert: "甲\0乙".into(),
            }],
            "invalid_request",
        ),
        (
            "stale base version",
            0,
            vec![PatchEdit::Lines {
                start_line: 1,
                end_line: 1,
                insert: Some("x".into()),
            }],
            "version_conflict",
        ),
    ];
    for (name, base, edits, code) in cases {
        let failure = library.access(|Session { db, .. }| {
            // Folding happens at the entry point, so a payload that cannot be folded — a NUL in
            // an insert — is refused here rather than inside `patch_body`.
            Ok(match patch::normalize_edits(&edits) {
                Err(failure) => failure,
                Ok(normalized) => patch_body(db, id, base, &normalized)?.expect_err(name),
            })
        })?;
        assert_eq!(failure.error, code, "{name}");
    }
    // Nothing was applied and no extra snapshot was taken for a refused patch.
    library.access(|Session { db, .. }| {
        assert_eq!(chunks::read_body(db, id)?, original);
        assert_eq!(storage::document_version(db, id)?, 1);
        assert_eq!(archive::list(db, id)?.len(), 1);
        Ok(())
    })
}

/// Unwrap a `read` reply: its business failures are [`Failure`]s, this test file speaks [`Result`].
fn read_value(
    library: &Library,
    db: &rusqlite::Connection,
    id: i64,
    start_line: Option<usize>,
    end_line: Option<usize>,
) -> Result<Value> {
    read_body(library, db, id, start_line, end_line)
        .map_err(|failure| crate::error::Error::message(failure.message))
}

#[test]
fn read_body_pages_lines_and_reports_utf16_cursor_lines() -> Result<()> {
    let root = tempfile::tempdir()?;
    let body = "甲😀乙\n第二行\n第三行\n尾行";
    let (library, id) = seeded(root.path(), body)?;
    library.access(|Session { db, .. }| {
        // Offsets 5 and 13 in UTF-16 sit on the first character of line 2 and line 4.
        db.execute(
            "UPDATE documents SET cursor_start=5,cursor_end=13 WHERE id=?1",
            [id],
        )?;
        let full = read_value(&library, db, id, None, None)?;
        assert_eq!(full["body"], body);
        assert_eq!(full["line_count"], 4);
        assert_eq!(full["char_count"], 14);
        assert_eq!(
            (full["start_line"].as_u64(), full["end_line"].as_u64()),
            (Some(1), Some(4))
        );
        assert_eq!(full["truncated"], false);
        assert_eq!(full["cursor_line"], 2);
        assert_eq!(full["selection_end_line"], 4);
        // The full reply also carries the identity and state fields the protocol froze.
        for field in [
            "doc_id",
            "doc_version",
            "name",
            "path",
            "is_draft",
            "pending",
            "encoding",
            "place",
        ] {
            assert!(full.get(field).is_some(), "missing {field}");
        }

        let middle = read_value(&library, db, id, Some(2), Some(3))?;
        assert_eq!(middle["body"], "第二行\n第三行");
        assert_eq!(
            (middle["start_line"].as_u64(), middle["end_line"].as_u64()),
            (Some(2), Some(3))
        );
        assert_eq!(middle["truncated"], true);
        // A slice still reports the real size of the document it was cut from.
        assert_eq!(middle["line_count"], 4);

        let tail = read_value(&library, db, id, Some(3), None)?;
        assert_eq!(tail["body"], "第三行\n尾行");
        assert_eq!(tail["end_line"], 4);
        assert_eq!(tail["truncated"], true);

        assert_eq!(
            read_body(&library, db, id, Some(0), None)
                .expect_err("line zero")
                .error,
            "invalid_request"
        );
        assert_eq!(
            read_body(&library, db, id, None, Some(0))
                .expect_err("line zero")
                .error,
            "invalid_request"
        );
        assert_eq!(
            read_body(&library, db, id, Some(3), Some(2))
                .expect_err("backwards")
                .error,
            "invalid_request"
        );
        assert_eq!(
            read_body(&library, db, id, Some(5), None)
                .expect_err("past the end")
                .error,
            "invalid_request"
        );
        // An end past the last line is clamped instead of refused.
        let clamped = read_value(&library, db, id, None, Some(99))?;
        assert_eq!(clamped["body"], body);
        assert_eq!(clamped["end_line"], 4);
        Ok(())
    })
}

#[test]
fn utf16_offset_to_line_counts_surrogate_pairs_and_clamps() {
    let text = "甲😀乙\n第二行\n😀尾";
    assert_eq!(utf16_offset_to_line(text, 0), 1);
    assert_eq!(utf16_offset_to_line(text, 1), 1);
    // Offset 2 is the low half of the surrogate pair, still on line 1.
    assert_eq!(utf16_offset_to_line(text, 2), 1);
    assert_eq!(utf16_offset_to_line(text, 5), 2);
    assert_eq!(utf16_offset_to_line(text, 9), 3);
    assert_eq!(utf16_offset_to_line(text, 9_999), 3);
    assert_eq!(utf16_offset_to_line("", 0), 1);
}

#[test]
fn a_dry_run_patch_plans_without_touching_the_library() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (library, id) = seeded(root.path(), "一\n二\n三")?;
    library.access(|Session { db, .. }| {
        let edits = patch::normalize_edits(&[PatchEdit::Lines {
            start_line: 2,
            end_line: 2,
            insert: Some("二改".into()),
        }])
        .map_err(|failure| crate::error::Error::message(failure.message))?;
        let planned = plan_patch_dry_run(db, id, 1, &edits)?.expect("a valid plan");
        assert_eq!(planned.len(), 1);
        assert_eq!((planned[0].from, planned[0].to), (2, 3));
        assert_eq!(planned[0].insert, "二改");

        // Nothing was written: same version, same body, no extra snapshot.
        assert_eq!(storage::document_version(db, id)?, 1);
        assert_eq!(chunks::read_body(db, id)?, "一\n二\n三");
        assert_eq!(archive::list(db, id)?.len(), 1);

        let stale = plan_patch_dry_run(db, id, 0, &edits)?.expect_err("a stale base");
        assert_eq!(stale.error, "version_conflict");
        assert_eq!(stale.current_version, Some(1));
        assert_eq!(stale.base_version, Some(0));

        // An edit outside the body is refused by the planner, still without writing.
        let bad = patch::normalize_edits(&[PatchEdit::Lines {
            start_line: 9,
            end_line: 9,
            insert: Some("越界".into()),
        }])
        .map_err(|failure| crate::error::Error::message(failure.message))?;
        assert_eq!(
            plan_patch_dry_run(db, id, 1, &bad)?
                .expect_err("out of range")
                .error,
            "invalid_request"
        );
        assert_eq!(storage::document_version(db, id)?, 1);
        Ok(())
    })
}

#[test]
fn search_document_body_is_case_insensitive_and_counts_matches() -> Result<()> {
    let body = "前言\n静夜思 night NIGHT\n无关\nnight";
    let (hits, truncated) = search_document_body(body, "night", 10)?;
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0]["line"], 2);
    assert_eq!(hits[0]["matches"], 2);
    assert_eq!(hits[1]["line"], 4);
    assert_eq!(hits[1]["matches"], 1);
    assert_eq!(hits[0]["snippet"], "静夜思 night NIGHT");
    assert!(!truncated);

    let (limited, truncated) = search_document_body(body, "night", 1)?;
    assert_eq!(limited.len(), 1);
    assert!(truncated);

    // A long line is cut around the first hit, with an ellipsis on every side that was removed.
    let long = format!("{}needle{}", "甲".repeat(300), "乙".repeat(300));
    let (hits, _) = search_document_body(&long, "needle", 10)?;
    let snippet = hits[0]["snippet"].as_str().expect("a snippet");
    assert!(snippet.starts_with('…'), "{snippet}");
    assert!(snippet.ends_with('…'), "{snippet}");
    assert!(snippet.contains("needle"));
    assert!(
        snippet.chars().count() <= 122,
        "{}",
        snippet.chars().count()
    );

    // No hit means no reply line at all.
    assert_eq!(search_document_body(body, "没有", 10)?.0.len(), 0);
    Ok(())
}

#[test]
fn workspace_folder_resolution_prefers_an_explicit_or_visible_window() {
    let mut first = WindowSession::new("editor-1".into());
    first.folder = Some(PathBuf::from(r"C:\写作"));
    let mut second = WindowSession::new("editor-2".into());
    second.folder = Some(PathBuf::from(r"C:\笔记"));
    let mut hidden = WindowSession::new("editor-3".into());
    hidden.folder = Some(PathBuf::from(r"C:\隐藏"));
    let layouts = vec![(first, true), (second, false), (hidden, false)];

    let (id, root) = resolve_workspace_folder(&layouts, Some("editor-2")).expect("explicit id");
    assert_eq!(id, "editor-2");
    assert_eq!(root, PathBuf::from(r"C:\笔记"));

    // Omitted: the newest *visible* window with a folder wins.
    let (id, root) = resolve_workspace_folder(&layouts, None).expect("a visible window");
    assert_eq!(id, "editor-1");
    assert_eq!(root, PathBuf::from(r"C:\写作"));

    // Nothing is on screen, so the newest bound window is still usable.
    let mut background = WindowSession::new("editor-5".into());
    background.folder = Some(PathBuf::from(r"C:\后台"));
    let (id, _) = resolve_workspace_folder(&[(background, false)], None).expect("a fallback");
    assert_eq!(id, "editor-5");

    assert_eq!(
        resolve_workspace_folder(&layouts, Some("editor-9"))
            .expect_err("a gone window")
            .error,
        "window_not_found"
    );
    assert_eq!(
        resolve_workspace_folder(
            &[(WindowSession::new("editor-4".into()), true)],
            Some("editor-4")
        )
        .expect_err("a folderless window")
        .error,
        "no_workspace_folder"
    );
    assert_eq!(
        resolve_workspace_folder(&[], None)
            .expect_err("no window at all")
            .error,
        "no_workspace_folder"
    );
}

#[test]
fn revision_snapshots_are_listed_newest_first_and_readable_by_seq() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (library, id) = seeded(root.path(), "第一稿")?;
    library.access(|Session { db, .. }| {
        archive::save_body(db, id, "第二稿")?;
        let revisions = archive::list(db, id)?;
        assert_eq!(revisions.len(), 2);
        let listed = serde_json::to_value(&revisions)?;
        let newest = listed[0]["seq"].as_i64().expect("a seq");
        let oldest = listed[1]["seq"].as_i64().expect("a seq");
        assert!(newest > oldest);
        assert!(listed[0]["written"].as_i64().is_some());
        assert!(listed[0]["created"].as_i64().is_some());
        assert_eq!(archive::read(db, id, newest)?, "第二稿");
        assert_eq!(archive::read(db, id, oldest)?, "");
        assert!(matches!(
            archive::read(db, id, newest + 100),
            Err(rusqlite::Error::QueryReturnedNoRows)
        ));
        Ok(())
    })
}

#[test]
fn dead_filtered_subscriber_is_probed_even_while_ignored_events_arrive() -> Result<()> {
    let root = tempfile::tempdir()?;
    let directory = dunce::canonicalize(root.path())?;
    let pipe = pipe_name(&directory)?;
    let events = EventBus::new();
    let runtime = Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        let server = listener(&pipe, true)?;
        let bus = events.clone();
        let handle = tokio::spawn(async move {
            server.connect().await?;
            stream_events(
                server,
                &bus,
                vec![EventTopic::Document],
                Duration::from_millis(40),
            )
            .await
        });
        let client = tokio::task::spawn_blocking(move || -> Result<()> {
            let pipe = fs::OpenOptions::new().read(true).write(true).open(&pipe)?;
            let mut reader = std::io::BufReader::new(pipe);
            let mut line = Vec::new();
            reader.read_until(b'\n', &mut line)?;
            let sub: BridgeEvent = serde_json::from_slice(&line)?;
            assert!(matches!(sub, BridgeEvent::Subscribed { .. }));
            // Disconnect abruptly without sending anything.
            drop(reader);
            Ok(())
        })
        .await?;
        client?;

        // Continuously emit ignored Activity events faster than idle_probe.
        for seq in 0..20 {
            events.emit(BridgeEvent::Activity {
                ts_ms: seq,
                window_id: "editor-1".into(),
                doc_id: 1,
                inserted_chars: 1,
                deleted_utf16: 0,
                doc_version: seq,
            });
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let outcome = tokio::time::timeout(Duration::from_millis(500), handle)
            .await
            .expect("dead filtered subscriber must be probed and exit")
            .expect("stream task joins");
        assert!(outcome.is_ok());
        Ok(())
    })
}

#[test]
fn unauthorized_responses_release_rpc_permits_without_waiting() -> Result<()> {
    let root = tempfile::tempdir()?;
    let directory = dunce::canonicalize(root.path())?;
    let (manifest, _) = status_bridge(&directory)?;
    let runtime = Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        let server = listener(&manifest.pipe, true)?;
        let info = manifest.clone();
        let handle = tokio::spawn(serve(
            info.pipe.clone(),
            info.token.clone(),
            server,
            EventBus::new(),
            move |command| async move {
                match command {
                    AgentCommand::Status => Ok(json!({"running": true})),
                    _ => Err(Failure::new("unused", "unused")),
                }
            },
        ));
        let workflow = tokio::task::spawn_blocking(move || -> Result<()> {
            let started = std::time::Instant::now();
            // Open more unauthorized connections than RPC_PERMITS and hold them open.
            let mut held = Vec::new();
            for _ in 0..(RPC_PERMITS + 4) {
                let mut pipe = fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&manifest.pipe)?;
                serde_json::to_writer(
                    &mut pipe,
                    &Request {
                        token: "wrong".into(),
                        command: AgentCommand::Status,
                    },
                )?;
                pipe.write_all(b"\n")?;
                pipe.flush()?;
                let mut line = Vec::new();
                std::io::BufReader::new(&mut pipe).read_until(b'\n', &mut line)?;
                let resp: Response = serde_json::from_slice(&line)?;
                assert!(matches!(resp, Response::Err { error } if error.error == "unauthorized"));
                held.push(pipe);
            }
            // A valid request must succeed immediately instead of waiting 5s per held pipe.
            assert_eq!(
                ok(request(&manifest, &manifest.token, AgentCommand::Status)?)["running"],
                true
            );
            assert!(
                started.elapsed() < Duration::from_secs(2),
                "unauthorized drain took {:?}",
                started.elapsed()
            );
            Ok(())
        })
        .await?;
        handle.abort();
        workflow
    })
}

#[test]
fn handler_logic_covers_patch_outline_search_revisions_publish_and_open_confinement() -> Result<()>
{
    let root = tempfile::tempdir()?;
    let data_dir = dunce::canonicalize(root.path().join("data").join(".."))?;
    let ws = root.path().join("workspace");
    let outside = root.path().join("outside");
    fs::create_dir_all(&ws)?;
    fs::create_dir_all(&outside)?;
    let ws = dunce::canonicalize(&ws)?;
    let outside = dunce::canonicalize(&outside)?;
    let note_path = ws.join("chapter.md");
    let outside_path = outside.join("secret.txt");
    fs::write(&note_path, "# 第一章\n正文 needle\n## 第二节")?;
    fs::write(&outside_path, "outside secret")?;

    let library = Arc::new(Library::open(&data_dir, &ws, false)?);
    let manifest = Manifest {
        protocol_version: VERSION,
        app_version: "test".into(),
        pid: std::process::id(),
        mode: "workspace".into(),
        data_dir: data_dir.clone(),
        pipe: pipe_name(&data_dir)?,
        token: new_token()?,
    };

    // Seed one linked document open in editor-1 (with workspace folder `ws`), plus one closed
    // historical document (`tabs == 0`) and one read-only document.
    let (open_id, closed_id, readonly_id) = library.access(|Session { db, tracked }| {
        let open_file = crate::files::open_disk_file(db, tracked, &note_path)?;
        let closed_id = storage::insert_scratch_with_body(db, "historical")?;
        let readonly_id = storage::insert_scratch_with_body(db, "locked")?;
        let mut layout = WindowSession::new("editor-1".into());
        layout.folder = Some(ws.clone());
        layout.insert_tab(session::WindowTab::new(open_file.id, false), 0);
        layout.insert_tab(session::WindowTab::new(readonly_id, true), 1);
        let tab_open = layout.tabs[0].tab_id;
        session::save(db, &mut layout)?;
        if tab_open > 0 {
            layout.activate(tab_open)?;
            session::save(db, &mut layout)?;
        }
        Ok((open_file.id, closed_id, readonly_id))
    })?;

    let runtime = Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        let server = listener(&manifest.pipe, true)?;
        let info = manifest.clone();
        let lib = library.clone();
        let ws_root = ws.clone();
        let handle = tokio::spawn(serve(
            info.pipe.clone(),
            info.token.clone(),
            server,
            EventBus::new(),
            move |command| {
                let library = lib.clone();
                let ws_root = ws_root.clone();
                async move {
                    match command {
                        AgentCommand::Patch {
                            target,
                            base_version,
                            edits,
                            publish,
                            dry_run,
                            ..
                        } => {
                            let edits = patch::normalize_edits(&edits)?;
                            library
                                .access(|Session { db, tracked }| {
                                    let layouts = session::list(db)?
                                        .into_iter()
                                        .map(|l| (l, true))
                                        .collect::<Vec<_>>();
                                    let id = target_doc(db, target, &layouts)?;
                                    if let Err(failure) = ensure_open_writable(db, id)? {
                                        return Ok(Err(failure));
                                    }
                                    if dry_run {
                                        return Ok(plan_patch_dry_run(db, id, base_version, &edits)?
                                            .map(|planned| {
                                                json!({
                                                    "doc_id": id,
                                                    "dry_run": true,
                                                    "valid": true,
                                                    "applied_edits": planned.len(),
                                                })
                                            }));
                                    }
                                    let outcome = match patch_body(db, id, base_version, &edits)? {
                                        Ok(outcome) => outcome,
                                        Err(failure) => return Ok(Err(failure)),
                                    };
                                    let mut summary = storage::document_summary(db, id)?;
                                    let mut published = false;
                                    if publish && summary.path.is_some() {
                                        summary = crate::files::publish(db, tracked, id, None)?;
                                        published = !summary.pending;
                                    }
                                    Ok(Ok(json!({
                                        "doc_id": id,
                                        "doc_version": outcome.doc_version,
                                        "applied_edits": outcome.edits.len(),
                                        "snapshot_seq": outcome.snapshot_seq,
                                        "pending": summary.pending,
                                        "published": published,
                                    })))
                                })
                                .map_err(app_error)?
                        }
                        AgentCommand::Outline { target } => library
                            .access(|Session { db, .. }| {
                                let layouts = session::list(db)?
                                    .into_iter()
                                    .map(|l| (l, true))
                                    .collect::<Vec<_>>();
                                let id = target_doc(db, target, &layouts)?;
                                outline_reply(&library, db, id)
                            })
                            .map_err(app_error),
                        AgentCommand::Search {
                            term,
                            target,
                            window_id,
                            max_hits,
                        } => match target {
                            Some(target) => library
                                .access(|Session { db, .. }| {
                                    let layouts = session::list(db)?
                                        .into_iter()
                                        .map(|l| (l, true))
                                        .collect::<Vec<_>>();
                                    let id = target_doc(db, target, &layouts)?;
                                    search_doc_reply(
                                        &library,
                                        db,
                                        id,
                                        &term,
                                        max_hits.unwrap_or(100),
                                    )
                                })
                                .map_err(app_error),
                            None => {
                                let layouts = library
                                    .access(|Session { db, .. }| {
                                        Ok(session::list(db)?
                                            .into_iter()
                                            .map(|l| (l, true))
                                            .collect::<Vec<_>>())
                                    })
                                    .map_err(app_error)?;
                                let (wid, root) =
                                    resolve_workspace_folder(&layouts, window_id.as_deref())?;
                                let generation = std::sync::atomic::AtomicU64::new(1);
                                let res = crate::folders::search_folder_contents(
                                    &root,
                                    &term,
                                    1,
                                    &generation,
                                    |_| Ok(()),
                                )
                                .map_err(app_error)?;
                                Ok(json!({
                                    "scope": "folder",
                                    "window_id": wid,
                                    "hits": res.hits,
                                }))
                            }
                        },
                        AgentCommand::Revisions { target, seq } => library
                            .access(|Session { db, .. }| {
                                let layouts = session::list(db)?
                                    .into_iter()
                                    .map(|l| (l, true))
                                    .collect::<Vec<_>>();
                                let id = target_doc(db, target, &layouts)?;
                                revisions_reply(db, id, seq)
                            })
                            .map_err(app_error)?,
                        AgentCommand::Publish { target } => library
                            .access(|Session { db, tracked }| {
                                let layouts = session::list(db)?
                                    .into_iter()
                                    .map(|l| (l, true))
                                    .collect::<Vec<_>>();
                                let id = target_doc(db, target, &layouts)?;
                                if let Err(failure) = ensure_open_writable(db, id)? {
                                    return Ok(Err(failure));
                                }
                                let summary = crate::files::publish(db, tracked, id, None)?;
                                let doc_version = storage::document_version(db, id)?;
                                Ok(Ok(json!({
                                    "doc_id": id,
                                    "doc_version": doc_version,
                                    "path": summary.path,
                                    "pending": summary.pending,
                                    "published": !summary.pending,
                                })))
                            })
                            .map_err(app_error)?,
                        AgentCommand::Open {
                            paths,
                            line,
                            confined,
                            ..
                        } => {
                            validate_open_request(&paths, line)?;
                            if confined {
                                confine_open_paths(&paths, &[ws_root])?;
                            }
                            Ok(json!({"allowed": true}))
                        }
                        _ => Err(Failure::new("unused", "unused")),
                    }
                }
            },
        ));

        let workflow = tokio::task::spawn_blocking(move || -> Result<()> {
            let token = &manifest.token;

            // 1. Outline
            let outline = ok(request(
                &manifest,
                token,
                AgentCommand::Outline {
                    target: Target::Doc(open_id),
                },
            )?);
            assert_eq!(outline["format"], "md");
            assert_eq!(outline["items"].as_array().expect("items").len(), 2);

            // 2. Search (document & folder)
            let doc_search = ok(request(
                &manifest,
                token,
                AgentCommand::Search {
                    term: "needle".into(),
                    target: Some(Target::Doc(open_id)),
                    window_id: None,
                    max_hits: None,
                },
            )?);
            assert_eq!(doc_search["hits"][0]["line"], 2);
            let folder_search = ok(request(
                &manifest,
                token,
                AgentCommand::Search {
                    term: "needle".into(),
                    target: None,
                    window_id: Some("editor-1".into()),
                    max_hits: None,
                },
            )?);
            assert_eq!(folder_search["hits"].as_array().expect("hits").len(), 1);

            // 3. Patch (dry_run, real patch, closed historical doc refused as not_open, read_only refused)
            let dry = ok(request(
                &manifest,
                token,
                AgentCommand::Patch {
                    target: Target::Doc(open_id),
                    base_version: 0,
                    edits: vec![PatchEdit::Lines {
                        start_line: 2,
                        end_line: 2,
                        insert: Some("正文 updated".into()),
                    }],
                    publish: false,
                    source: None,
                    dry_run: true,
                },
            )?);
            assert_eq!(dry["valid"], true);

            let patched = ok(request(
                &manifest,
                token,
                AgentCommand::Patch {
                    target: Target::Doc(open_id),
                    base_version: 0,
                    edits: vec![PatchEdit::Lines {
                        start_line: 2,
                        end_line: 2,
                        insert: Some("正文 updated".into()),
                    }],
                    publish: false,
                    source: None,
                    dry_run: false,
                },
            )?);
            assert_eq!(patched["doc_version"], 1);
            assert_eq!(patched["pending"], true);
            assert_eq!(patched["published"], false);

            let closed_err = request(
                &manifest,
                token,
                AgentCommand::Patch {
                    target: Target::Doc(closed_id),
                    base_version: 0,
                    edits: vec![PatchEdit::Lines {
                        start_line: 1,
                        end_line: 1,
                        insert: Some("x".into()),
                    }],
                    publish: false,
                    source: None,
                    dry_run: false,
                },
            )?;
            assert!(matches!(closed_err, Response::Err { error } if error.error == "not_open"));

            let ro_err = request(
                &manifest,
                token,
                AgentCommand::Patch {
                    target: Target::Doc(readonly_id),
                    base_version: 0,
                    edits: vec![PatchEdit::Lines {
                        start_line: 1,
                        end_line: 1,
                        insert: Some("x".into()),
                    }],
                    publish: false,
                    source: None,
                    dry_run: false,
                },
            )?;
            assert!(matches!(ro_err, Response::Err { error } if error.error == "read_only"));

            // 4. Revisions (list + read seq + missing seq)
            let revs = ok(request(
                &manifest,
                token,
                AgentCommand::Revisions {
                    target: Target::Doc(open_id),
                    seq: None,
                },
            )?);
            let seq = revs["revisions"][0]["seq"].as_i64().expect("seq");
            let rev_body = ok(request(
                &manifest,
                token,
                AgentCommand::Revisions {
                    target: Target::Doc(open_id),
                    seq: Some(seq),
                },
            )?);
            assert!(rev_body["body"].as_str().expect("body").contains("needle"));
            assert!(matches!(
                request(
                    &manifest,
                    token,
                    AgentCommand::Revisions {
                        target: Target::Doc(open_id),
                        seq: Some(9999),
                    }
                )?,
                Response::Err { error } if error.error == "revision_not_found"
            ));

            // 5. Publish (closed doc refused; open doc publishes to disk)
            assert!(matches!(
                request(
                    &manifest,
                    token,
                    AgentCommand::Publish {
                        target: Target::Doc(closed_id),
                    }
                )?,
                Response::Err { error } if error.error == "not_open"
            ));
            let published = ok(request(
                &manifest,
                token,
                AgentCommand::Publish {
                    target: Target::Doc(open_id),
                },
            )?);
            assert_eq!(published["published"], true);
            assert!(fs::read_to_string(&note_path)?.contains("正文 updated"));

            // 6. Open confinement
            let allowed = ok(request(
                &manifest,
                token,
                AgentCommand::Open {
                    paths: vec![note_path.clone()],
                    line: Some(1),
                    new_window: false,
                    read_only: false,
                    create: false,
                    confined: true,
                },
            )?);
            assert_eq!(allowed["allowed"], true);

            // Create inside workspace is permitted at the boundary check.
            let create_inside = ok(request(
                &manifest,
                token,
                AgentCommand::Open {
                    paths: vec![ws.join("new_chapter.txt")],
                    line: None,
                    new_window: false,
                    read_only: false,
                    create: true,
                    confined: true,
                },
            )?);
            assert_eq!(create_inside["allowed"], true);

            for blocked in [
                outside_path.clone(),
                ws.clone(),
                PathBuf::from(r"\\server\share\evil.txt"),
                outside.join("new_outside.txt"),
            ] {
                let err = request(
                    &manifest,
                    token,
                    AgentCommand::Open {
                        paths: vec![blocked.clone()],
                        line: None,
                        new_window: false,
                        read_only: false,
                        create: false,
                        confined: true,
                    },
                )?;
                assert!(
                    matches!(err, Response::Err { ref error } if error.error == "permission_denied"),
                    "expected permission_denied for {}, got {err:?}",
                    blocked.display()
                );
            }

            // Empty workspace roots also block confined Open.
            assert!(confine_open_paths(&[note_path.clone()], &[]).is_err());

            // Junction inside workspace pointing outside is blocked.
            let junction = ws.join("escape_junc");
            if std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J"])
                .arg(&junction)
                .arg(&outside)
                .status()?
                .success()
            {
                assert!(confine_open_paths(&[junction.join("secret.txt")], &[ws.clone()]).is_err());
            }

            Ok(())
        })
        .await?;
        handle.abort();
        workflow
    })
}
