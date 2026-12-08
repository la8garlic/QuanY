//! The named-pipe transport: one listener, one authenticated handshake per connection, and the
//! two ways a connection can live — answer one request, or stream events until the client hangs up.
//!
//! Every wait here is bounded. A subscriber that stops reading is disconnected instead of being
//! allowed to push backpressure into the editor's broadcast channel, and a connection that never
//! produces a valid first frame simply times out.
use crate::events::EventBus;
use quany_protocol::{
    AgentCommand, BridgeEvent, EventTopic, Failure, Request, Response, FRAME_LIMIT, VERSION,
};
use serde_json::Value;
use std::{future::Future, io, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::windows::named_pipe::{NamedPipeServer, ServerOptions},
    sync::{broadcast::error::RecvError, OwnedSemaphorePermit, Semaphore},
};

pub(super) const RPC_PERMITS: usize = 8;
/// Concurrent long-lived event subscribers. Kept separate so a burst of watchers can never
/// starve the request/response path used by agents.
pub(super) const SUBSCRIBER_PERMITS: usize = 16;
/// Budget for writing one event frame. A subscriber that cannot keep up within this window is
/// disconnected rather than being allowed to apply backpressure to the editor.
pub(super) const EVENT_WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// Idle period after which a quiet subscriber is probed for a closed pipe.
pub(super) const SUBSCRIBER_IDLE_PROBE: Duration = Duration::from_secs(30);

/// Just enough of a frame to answer "is this caller allowed in?".
///
/// `Request` flattens `AgentCommand`, so decoding one walks the whole command schema and reports
/// which field was wrong. Doing that before the token check hands an unauthenticated caller a free
/// schema oracle and makes it pay for a full deserialisation of a frame it may not use at all.
/// This borrowed peek costs a couple of bytes of work and says nothing about the command.
#[derive(serde::Deserialize)]
struct TokenPeek<'a> {
    token: &'a str,
}

pub(super) fn listener(pipe: &str, first: bool) -> io::Result<NamedPipeServer> {
    ServerOptions::new()
        .reject_remote_clients(true)
        .first_pipe_instance(first)
        .create(pipe)
}

pub(super) async fn serve<F, Fut>(
    pipe: String,
    token: String,
    server: NamedPipeServer,
    events: EventBus,
    dispatch: F,
) -> io::Result<()>
where
    F: Fn(AgentCommand) -> Fut + Clone + Send + 'static,
    Fut: Future<Output = std::result::Result<Value, Failure>> + Send + 'static,
{
    let connections = Arc::new(Semaphore::new(RPC_PERMITS));
    let subscribers = Arc::new(Semaphore::new(SUBSCRIBER_PERMITS));
    let mut next_server = Some(server);
    loop {
        // Acquire a slot before creating/accepting on the next pipe instance so when all permits
        // are busy clients observe ERROR_PIPE_BUSY and retry instead of being accepted & dropped.
        let Ok(permit) = connections.clone().acquire_owned().await else {
            return Ok(());
        };
        let server = match next_server.take() {
            Some(existing) => existing,
            None => match listener(&pipe, false) {
                Ok(created) => created,
                Err(error) => {
                    eprintln!("QuanY agent bridge listener error: {error}");
                    drop(permit);
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            },
        };
        if let Err(error) = server.connect().await {
            eprintln!("QuanY agent bridge connect error: {error}");
            drop(server);
            drop(permit);
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        }
        let connected = server;
        let dispatch = dispatch.clone();
        let token = token.clone();
        let events = events.clone();
        let subscribers = subscribers.clone();
        tauri::async_runtime::spawn(async move {
            let _ = exchange(connected, &token, &events, subscribers, permit, dispatch).await;
        });
    }
}

/// Authenticate the first frame, then either upgrade to a long-lived event stream or answer
/// one request. The short-connection permit is released before a subscription is held, so a
/// watcher never occupies an RPC slot.
pub(super) async fn exchange<F, Fut>(
    mut stream: NamedPipeServer,
    token: &str,
    events: &EventBus,
    subscribers: Arc<Semaphore>,
    permit: OwnedSemaphorePermit,
    dispatch: F,
) -> io::Result<()>
where
    F: FnOnce(AgentCommand) -> Fut,
    Fut: Future<Output = std::result::Result<Value, Failure>>,
{
    let mut bytes = Vec::new();
    {
        let mut reader = BufReader::new(&mut stream).take(FRAME_LIMIT as u64 + 1);
        tokio::time::timeout(Duration::from_secs(5), reader.read_until(b'\n', &mut bytes))
            .await??;
    }
    if bytes.is_empty() {
        return Ok(());
    }
    let command = if bytes.len() > FRAME_LIMIT || bytes.last() != Some(&b'\n') {
        Err(Failure::new(
            "invalid_frame",
            "Expected a bounded newline-terminated JSON request",
        ))
    } else {
        match serde_json::from_slice::<TokenPeek>(&bytes) {
            // Authenticate on the borrowed peek alone; the command is never decoded for a caller
            // that cannot prove it holds the bridge token.
            Ok(peek) if !token_matches(token, peek.token) => {
                Err(Failure::new("unauthorized", "Invalid bridge token"))
            }
            Ok(_) => match serde_json::from_slice::<Request>(&bytes) {
                Ok(request) => Ok(request.command),
                Err(error) => Err(Failure::new("invalid_request", error.to_string())),
            },
            // No readable `token` means the frame cannot be authorised, so it is refused before
            // the full schema is touched rather than described field by field.
            Err(_) => Err(Failure::new("unauthorized", "Invalid bridge token")),
        }
    };
    let command = match command {
        Ok(command) => command,
        Err(error) => return respond(stream, Err(error)).await,
    };
    if let AgentCommand::Subscribe { topics } = command {
        // Hand the short-connection slot back before taking a subscriber slot.
        drop(permit);
        let Ok(_subscriber) = subscribers.try_acquire_owned() else {
            return respond(
                stream,
                Err(Failure::new(
                    "too_many_subscribers",
                    "The bridge already serves the maximum number of event subscribers",
                )),
            )
            .await;
        };
        return stream_events(stream, events, topics, SUBSCRIBER_IDLE_PROBE).await;
    }
    let result = dispatch(command).await;
    respond(stream, result).await
}

pub(super) async fn respond(
    mut stream: NamedPipeServer,
    result: std::result::Result<Value, Failure>,
) -> io::Result<()> {
    let skip_drain = matches!(&result, Err(failure) if failure.error == "unauthorized");
    let response = match result {
        Ok(result) => Response::Ok { result },
        Err(error) => Response::Err { error },
    };
    let mut bytes = serde_json::to_vec(&response)?;
    if bytes.len() >= FRAME_LIMIT {
        bytes = serde_json::to_vec(&Response::Err {
            error: Failure::new(
                "response_too_large",
                "Bridge response exceeds the frame limit",
            ),
        })?;
    }
    bytes.push(b'\n');
    tokio::time::timeout(Duration::from_secs(5), stream.write_all(&bytes)).await??;
    if skip_drain {
        let _ = stream.flush().await;
        return Ok(());
    }
    // Keep the server handle alive until the client has consumed the response.
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut [0])).await;
    Ok(())
}

/// Push newline-delimited events until the client goes away. Every write is bounded, so a
/// stalled consumer is dropped instead of ever slowing the broadcast publisher down.
///
/// `idle_probe` is how long a silent subscriber waits before checking the pipe is still
/// there; tests shorten it so the probe path is exercised without a real timeout.
pub(super) async fn stream_events(
    mut stream: NamedPipeServer,
    events: &EventBus,
    topics: Vec<EventTopic>,
    idle_probe: Duration,
) -> io::Result<()> {
    let mut receiver = events.subscribe();
    write_event(
        &mut stream,
        &BridgeEvent::Subscribed {
            protocol_version: VERSION,
            topics: topics.clone(),
        },
    )
    .await?;
    let mut next_probe = tokio::time::Instant::now() + idle_probe;
    loop {
        let remaining = next_probe.saturating_duration_since(tokio::time::Instant::now());
        // `timeout` rather than `select!` keeps this within the enabled tokio features.
        let received = match tokio::time::timeout(remaining, receiver.recv()).await {
            Ok(received) => received,
            Err(_) => {
                // The client never sends frames, so a probe is only there to notice a closed
                // pipe. It must never block: a pending read would freeze this subscriber for
                // the whole probe window and delay every event that arrives meanwhile.
                let mut probe = [0u8; 1];
                match stream.try_read(&mut probe) {
                    // The client hung up.
                    Ok(0) => return Ok(()),
                    // Alive with nothing to say: advance the deadline and carry on immediately.
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        next_probe = tokio::time::Instant::now() + idle_probe;
                        continue;
                    }
                    // The pipe itself is gone.
                    Err(_) => return Ok(()),
                    // A subscriber is not supposed to write; ignore whatever it sent.
                    Ok(_) => {
                        next_probe = tokio::time::Instant::now() + idle_probe;
                        continue;
                    }
                }
            }
        };
        match received {
            Ok(event) => {
                let wanted =
                    topics.is_empty() || event.topic().is_some_and(|topic| topics.contains(&topic));
                if wanted {
                    write_event(&mut stream, &event).await?;
                    next_probe = tokio::time::Instant::now() + idle_probe;
                }
            }
            // The subscriber fell behind and lost events. Report it and carry on; the
            // publisher is never blocked by a slow reader.
            Err(RecvError::Lagged(dropped)) => {
                write_event(&mut stream, &BridgeEvent::Lagged { dropped }).await?;
                next_probe = tokio::time::Instant::now() + idle_probe;
            }
            Err(RecvError::Closed) => return Ok(()),
        }
    }
}

pub(super) async fn write_event(
    stream: &mut NamedPipeServer,
    event: &BridgeEvent,
) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(event)?;
    bytes.push(b'\n');
    tokio::time::timeout(EVENT_WRITE_TIMEOUT, stream.write_all(&bytes)).await??;
    Ok(())
}

pub(super) fn token_matches(expected: &str, supplied: &str) -> bool {
    expected.len() == supplied.len()
        && expected
            .bytes()
            .zip(supplied.bytes())
            .fold(0, |bits, (a, b)| bits | (a ^ b))
            == 0
}
