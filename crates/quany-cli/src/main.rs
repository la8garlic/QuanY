mod connection;
mod mcp;

use quany_protocol::{
    AgentCommand, EventTopic, Failure, PatchEdit, Target, BODY_LIMIT, FRAME_LIMIT,
};
use serde_json::Value;
use std::{
    env,
    ffi::OsString,
    fs::File,
    io::{self, Read, Write},
    path::PathBuf,
    process::ExitCode,
    sync::mpsc,
    time::Duration,
};

const HELP: &str = "\
QuanY agent CLI
Usage: quany [--json] [--workspace DIR] [--timeout MS] [--dev] COMMAND

  status
  list
  read [--active | --doc ID | --path FILE]
  open PATH... [--line N] [--new-window] [--read-only] [--create]
  draft [--new-window] [--text TEXT | --file FILE | --stdin]
  write (--doc ID | --active) --base-version V
        (--text TEXT | --file FILE | --stdin) [--publish] [--source ID]
  patch [--doc ID | --active] --base-version V --stdin
        [--publish] [--source ID]
  watch [--topics activity,document,status]
  status-slot --source ID (--text TEXT [--ttl SEC] | --clear)
  --help
  --version

QUANY_DATA_DIR selects a workspace. QUANY_ENV=dev enables repository discovery.
Use -- before paths that begin with a dash.";

enum Action {
    Command(AgentCommand),
    /// The edit array arrives on stdin, which `run` reads once the arguments are known.
    Patch {
        target: Target,
        base_version: u64,
        publish: bool,
        source: Option<String>,
    },
    Watch(Vec<EventTopic>),
    Help,
    Version,
}

struct Arguments {
    action: Action,
    json: bool,
    workspace: Option<PathBuf>,
    timeout: Duration,
    dev: bool,
}

#[derive(Default)]
struct Options {
    target: Option<Target>,
    input: Option<Input>,
    paths: Vec<PathBuf>,
    line: Option<usize>,
    base: Option<u64>,
    new_window: bool,
    read_only: bool,
    create: bool,
    publish: bool,
    topics: Option<Vec<EventTopic>>,
    source: Option<String>,
    status_text: Option<String>,
    ttl: Option<u64>,
    clear: bool,
}

enum Input {
    Text(String),
    File(PathBuf),
    Stdin,
}

fn usage(message: impl Into<String>) -> Failure {
    Failure::new("usage", message)
}

fn io_failure(error: io::Error) -> Failure {
    Failure::new("io_error", error.to_string())
}

fn utf8(value: OsString) -> Result<String, Failure> {
    value
        .into_string()
        .map_err(|_| usage("Expected UTF-8 text"))
}

fn number<T: std::str::FromStr>(name: &str, value: OsString) -> Result<T, Failure> {
    utf8(value)?
        .parse()
        .map_err(|_| usage(format!("Invalid value for {name}")))
}

fn body(input: Option<Input>) -> Result<String, Failure> {
    let read = |source: &mut dyn Read| {
        let mut bytes = Vec::new();
        source
            .take(BODY_LIMIT as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(io_failure)?;
        String::from_utf8(bytes).map_err(|_| usage("Body must be UTF-8"))
    };
    let body = match input {
        Some(Input::Text(text)) => text,
        Some(Input::File(path)) => read(&mut File::open(path).map_err(io_failure)?)?,
        Some(Input::Stdin) => read(&mut io::stdin().lock())?,
        None => String::new(),
    };
    if body.len() > BODY_LIMIT {
        return Err(usage("Body exceeds 4 MiB"));
    }
    Ok(body)
}

/// Read the `--stdin` edit array. Line-based and offset-based edits share one JSON array, so an
/// agent can mix `{"start_line":5,"end_line":5,"insert":"…"}` with `{"from":10,"to":12,…}`.
fn patch_edits(source: &mut dyn Read) -> Result<Vec<PatchEdit>, Failure> {
    let mut bytes = Vec::new();
    source
        .take(FRAME_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(io_failure)?;
    if bytes.len() > FRAME_LIMIT {
        return Err(usage("The edit array exceeds the bridge frame limit"));
    }
    let edits: Vec<PatchEdit> = serde_json::from_slice(&bytes)
        .map_err(|error| usage(format!("Expected a JSON array of patch edits: {error}")))?;
    if edits.is_empty() {
        return Err(usage("patch requires at least one edit"));
    }
    Ok(edits)
}

fn set<T>(slot: &mut Option<T>, value: T, message: &str) -> Result<(), Failure> {
    if slot.replace(value).is_some() {
        return Err(usage(message));
    }
    Ok(())
}

/// Parse a comma-separated topic list. An empty list means "every topic".
fn topics(value: OsString) -> Result<Vec<EventTopic>, Failure> {
    let raw = utf8(value)?;
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    raw.split(',')
        .map(|name| match name.trim() {
            "activity" => Ok(EventTopic::Activity),
            "document" => Ok(EventTopic::Document),
            "status" => Ok(EventTopic::Status),
            other => Err(usage(format!("Unknown event topic {other}"))),
        })
        .collect()
}

/// Mirrors the bridge-side rule so a typo fails fast without a round trip.
fn valid_source(source: &str) -> bool {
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

fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Arguments, Failure> {
    let mut args = args.into_iter();
    let mut command = None;
    let mut action = None;
    let mut workspace = None;
    let mut json = false;
    let mut dev = false;
    let mut timeout = None;
    let mut options = Options::default();
    while let Some(arg) = args.next() {
        let flag = arg.to_str();
        let mut value = || {
            args.next()
                .ok_or_else(|| usage(format!("Missing value for {}", arg.to_string_lossy())))
        };
        match flag {
            Some("--help" | "-h") => action = Some(Action::Help),
            Some("--version" | "-V") => action = Some(Action::Version),
            Some("--json") => json = true,
            Some("--dev") => dev = true,
            Some("--workspace") => set(&mut workspace, value()?.into(), "Specify one workspace")?,
            Some("--timeout") => set(
                &mut timeout,
                number("--timeout", value()?)?,
                "Specify --timeout once",
            )?,
            _ => {
                if command.is_none()
                    && matches!(
                        flag,
                        Some(
                            "status"
                                | "list"
                                | "read"
                                | "open"
                                | "draft"
                                | "write"
                                | "patch"
                                | "watch"
                                | "status-slot"
                        )
                    )
                {
                    command = Some(utf8(arg)?);
                    continue;
                }
                match (command.as_deref(), flag) {
                    (Some("read" | "write" | "patch"), Some("--active")) => set(
                        &mut options.target,
                        Target::Active,
                        "Specify one document selector",
                    )?,
                    (Some("read" | "write" | "patch"), Some("--doc")) => {
                        let id = number("--doc", value()?)?;
                        if id <= 0 {
                            return Err(usage("--doc must be positive"));
                        }
                        set(
                            &mut options.target,
                            Target::Doc(id),
                            "Specify one document selector",
                        )?;
                    }
                    (Some("read"), Some("--path")) => {
                        let path = std::path::absolute(value()?).map_err(io_failure)?;
                        set(
                            &mut options.target,
                            Target::Path(path),
                            "Specify one document selector",
                        )?;
                    }
                    (Some("open"), Some("--line")) => {
                        let line = number("--line", value()?)?;
                        if line == 0 {
                            return Err(usage("--line must be positive"));
                        }
                        set(&mut options.line, line, "Specify --line once")?;
                    }
                    (Some("open" | "draft"), Some("--new-window")) => options.new_window = true,
                    (Some("open"), Some("--read-only")) => options.read_only = true,
                    (Some("open"), Some("--create")) => options.create = true,
                    (Some("draft" | "write"), Some("--text")) => set(
                        &mut options.input,
                        Input::Text(utf8(value()?)?),
                        "Specify one body source",
                    )?,
                    (Some("draft" | "write"), Some("--file")) => set(
                        &mut options.input,
                        Input::File(value()?.into()),
                        "Specify one body source",
                    )?,
                    (Some("draft" | "write"), Some("--stdin")) => {
                        set(&mut options.input, Input::Stdin, "Specify one body source")?
                    }
                    (Some("write" | "patch"), Some("--publish")) => options.publish = true,
                    (Some("write" | "patch"), Some("--base-version")) => set(
                        &mut options.base,
                        number("--base-version", value()?)?,
                        "Specify --base-version once",
                    )?,
                    (Some("patch"), Some("--stdin")) => {
                        set(&mut options.input, Input::Stdin, "Specify one edit source")?
                    }
                    (Some("watch"), Some("--topics")) => set(
                        &mut options.topics,
                        topics(value()?)?,
                        "Specify --topics once",
                    )?,
                    (Some("status-slot" | "write" | "patch"), Some("--source")) => {
                        let source = utf8(value()?)?;
                        if !valid_source(&source) {
                            return Err(usage("--source must match ^[a-z0-9][a-z0-9_-]{0,31}$"));
                        }
                        set(&mut options.source, source, "Specify one source")?
                    }
                    (Some("status-slot"), Some("--text")) => set(
                        &mut options.status_text,
                        utf8(value()?)?,
                        "Specify --text or --clear, not both",
                    )?,
                    (Some("status-slot"), Some("--ttl")) => set(
                        &mut options.ttl,
                        number("--ttl", value()?)?,
                        "Specify --ttl once",
                    )?,
                    (Some("status-slot"), Some("--clear")) => options.clear = true,
                    (Some("open"), Some("--")) => {
                        for path in args {
                            options
                                .paths
                                .push(std::path::absolute(path).map_err(io_failure)?);
                        }
                        break;
                    }
                    (Some("open"), _) if !arg.to_string_lossy().starts_with('-') => options
                        .paths
                        .push(std::path::absolute(arg).map_err(io_failure)?),
                    _ => {
                        return Err(usage(format!(
                            "Unexpected argument {}",
                            arg.to_string_lossy()
                        )))
                    }
                }
            }
        }
    }
    // `--help` and `--version` answer without touching the bridge, so they must never be hidden
    // behind a validation error from an option that happens to sit next to them.
    if let Some(action) = action {
        return Ok(Arguments {
            action,
            json,
            workspace,
            timeout: Duration::from_millis(timeout.unwrap_or(5000).max(1)),
            dev,
        });
    }
    let timeout = timeout.unwrap_or(5000);
    let action = Action::Command(match command.as_deref() {
        Some("status") => AgentCommand::Status,
        Some("list") => AgentCommand::List,
        Some("read") => AgentCommand::Read {
            target: options.target.unwrap_or(Target::Active),
            start_line: None,
            end_line: None,
        },
        Some("open") if (1..=64).contains(&options.paths.len()) => AgentCommand::Open {
            paths: options.paths,
            line: options.line,
            new_window: options.new_window,
            read_only: options.read_only,
            create: options.create,
        },
        Some("open") => return Err(usage("Open requires 1–64 paths")),
        Some("draft") => AgentCommand::Draft {
            new_window: options.new_window,
            body: body(options.input)?,
        },
        Some("write") => AgentCommand::Write {
            target: options
                .target
                .ok_or_else(|| usage("Write requires a document selector"))?,
            base_version: options
                .base
                .ok_or_else(|| usage("Write requires --base-version"))?,
            body: body(Some(
                options
                    .input
                    .ok_or_else(|| usage("Write requires a body source"))?,
            ))?,
            publish: options.publish,
            source: options.source,
        },
        Some("patch") => {
            if !matches!(options.input, Some(Input::Stdin)) {
                return Err(usage("patch requires --stdin"));
            }
            let base_version = options
                .base
                .ok_or_else(|| usage("patch requires --base-version"))?;
            // Both early returns below bypass the shared check at the end of `parse`, so they
            // have to reject a zero timeout themselves rather than silently clamping it.
            if timeout == 0 {
                return Err(usage("--timeout must be at least 1 ms"));
            }
            return Ok(Arguments {
                action: Action::Patch {
                    target: options.target.unwrap_or(Target::Active),
                    base_version,
                    publish: options.publish,
                    source: options.source,
                },
                json,
                workspace,
                timeout: Duration::from_millis(timeout),
                dev,
            });
        }
        Some("watch") => {
            if timeout == 0 {
                return Err(usage("--timeout must be at least 1 ms"));
            }
            return Ok(Arguments {
                action: Action::Watch(options.topics.unwrap_or_default()),
                json,
                workspace,
                timeout: Duration::from_millis(timeout),
                dev,
            });
        }
        Some("status-slot") => {
            let source = options
                .source
                .ok_or_else(|| usage("status-slot requires --source"))?;
            if options.clear == options.status_text.is_some() {
                return Err(usage(
                    "status-slot requires exactly one of --text or --clear",
                ));
            }
            if options.clear && options.ttl.is_some() {
                return Err(usage("--ttl only applies together with --text"));
            }
            AgentCommand::SetStatus {
                source,
                text: options.status_text,
                ttl_secs: options.ttl,
            }
        }
        _ => return Err(usage("Specify a command or run quany --help")),
    });
    if timeout == 0 {
        return Err(usage("--timeout must be at least 1 ms"));
    }
    Ok(Arguments {
        action,
        json,
        workspace,
        timeout: Duration::from_millis(timeout),
        dev,
    })
}

fn run(arguments: Arguments) -> Result<(), Failure> {
    let mut stdout = io::stdout().lock();
    let Arguments {
        action,
        json,
        workspace,
        timeout,
        dev,
    } = arguments;
    match action {
        Action::Help => writeln!(stdout, "{HELP}").map_err(io_failure),
        Action::Version => {
            writeln!(stdout, "quany {}", env!("CARGO_PKG_VERSION")).map_err(io_failure)
        }
        Action::Watch(topics) => {
            let mut subscription = connection::subscribe(workspace, dev, timeout, topics)?;
            // Print each newline-delimited frame as it lands so a pipe consumer sees it live.
            while let Some(event) = subscription.next_event()? {
                serde_json::to_writer(&mut stdout, &event)
                    .map_err(|error| Failure::new("io_error", error.to_string()))?;
                stdout.write_all(b"\n").map_err(io_failure)?;
                stdout.flush().map_err(io_failure)?;
            }
            Ok(())
        }
        Action::Patch {
            target,
            base_version,
            publish,
            source,
        } => {
            let edits = patch_edits(&mut io::stdin().lock())?;
            let command = AgentCommand::Patch {
                target,
                base_version,
                edits,
                publish,
                source,
                dry_run: false,
            };
            execute(&mut stdout, command, json, workspace, dev, timeout)
        }
        Action::Command(command) => execute(&mut stdout, command, json, workspace, dev, timeout),
    }
}

fn execute(
    stdout: &mut impl Write,
    command: AgentCommand,
    json: bool,
    workspace: Option<PathBuf>,
    dev: bool,
    timeout: Duration,
) -> Result<(), Failure> {
    let plain_body = !json && matches!(command, AgentCommand::Read { .. });
    let (send, receive) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .spawn(move || {
            let _ = send.send(connection::request(workspace, dev, timeout, command));
        })
        .map_err(io_failure)?;
    let output = receive
        .recv_timeout(timeout)
        .map_err(|error| match error {
            mpsc::RecvTimeoutError::Timeout => {
                Failure::new("timeout", "Timed out waiting for QuanY")
            }
            mpsc::RecvTimeoutError::Disconnected => {
                Failure::new("io_error", "QuanY request worker stopped")
            }
        })??;
    if plain_body {
        let body = output["body"]
            .as_str()
            .ok_or_else(|| Failure::new("invalid_response", "Missing response body"))?;
        stdout.write_all(body.as_bytes()).map_err(io_failure)
    } else if json {
        print_json(stdout, &output)
    } else {
        writeln!(
            stdout,
            "{}",
            serde_json::to_string_pretty(&output)
                .map_err(|error| Failure::new("invalid_response", error.to_string()))?
        )
        .map_err(io_failure)
    }
}

fn print_json(output: &mut impl Write, value: &Value) -> Result<(), Failure> {
    serde_json::to_writer(&mut *output, value)
        .map_err(|error| Failure::new("io_error", error.to_string()))?;
    output.write_all(b"\n").map_err(io_failure)
}

fn json_requested(args: &[OsString]) -> bool {
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--") => break,
            Some(
                "--workspace" | "--timeout" | "--doc" | "--path" | "--line" | "--base-version"
                | "--text" | "--file" | "--topics" | "--source" | "--ttl",
            ) => {
                args.next();
            }
            Some("--json") => return true,
            _ => (),
        }
    }
    false
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let json = json_requested(&args);
    match parse(args).and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let mut stderr = io::stderr().lock();
            if json {
                if serde_json::to_writer(&mut stderr, &error).is_ok() {
                    let _ = stderr.write_all(b"\n");
                }
            } else {
                let _ = writeln!(stderr, "quany: {}", error.message);
            }
            ExitCode::from(match error.error.as_str() {
                "usage" => 2,
                "not_running" => 3,
                "version_conflict" => 4,
                "timeout" => 5,
                _ => 1,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Result<Arguments, Failure> {
        parse(values.iter().map(OsString::from))
    }

    #[test]
    fn parses_machine_options_and_strict_write_arguments() -> Result<(), Failure> {
        let parsed = args(&[
            "write",
            "--doc",
            "27",
            "--json",
            "--base-version",
            "3",
            "--text",
            "--untitled",
            "--publish",
            "--workspace",
            "isolated",
            "--timeout",
            "900",
        ])?;
        assert!(parsed.json);
        assert_eq!(
            parsed.workspace.as_deref(),
            Some(std::path::Path::new("isolated"))
        );
        assert_eq!(parsed.timeout, Duration::from_millis(900));
        assert!(
            matches!(parsed.action, Action::Command(AgentCommand::Write {
            target: Target::Doc(27), base_version: 3, ref body, publish: true, source: None,
        }) if body == "--untitled")
        );
        assert!(args(&["read", "--active", "--doc", "3"]).is_err());
        assert!(args(&["draft", "--text", "a", "--file", "b"]).is_err());
        assert!(args(&["write", "--active", "--text", "no version"]).is_err());
        assert!(args(&["write", "--active", "--base-version", "0"]).is_err());
        assert!(args(&["open", "manuscript.txt", "--line", "0"]).is_err());
        assert!(matches!(args(&["--help"])?.action, Action::Help));
        assert!(matches!(args(&["--version"])?.action, Action::Version));
        Ok(())
    }

    #[test]
    fn a_zero_timeout_is_refused_on_every_path_and_never_hides_help() -> Result<(), Failure> {
        // Every command has to reject it, including the two that return before the shared check.
        let commands: [Vec<&str>; 9] = [
            vec!["status"],
            vec!["list"],
            vec!["read"],
            vec!["open", "notes.txt"],
            vec!["draft", "--text", "x"],
            vec!["write", "--active", "--base-version", "0", "--text", "x"],
            vec!["patch", "--base-version", "1", "--stdin"],
            vec!["watch"],
            vec!["status-slot", "--source", "a", "--clear"],
        ];
        for command in commands {
            let mut argv = vec!["--timeout", "0"];
            argv.extend(command.iter().copied());
            let Err(failure) = args(&argv) else {
                panic!("a zero timeout must be refused for {command:?}");
            };
            assert_eq!(failure.error, "usage", "{command:?}");
            assert_eq!(
                failure.message, "--timeout must be at least 1 ms",
                "{command:?}"
            );
        }
        // Asking for help is never answered with a validation error about an unrelated option.
        assert!(matches!(
            args(&["--timeout", "0", "--help"])?.action,
            Action::Help
        ));
        assert!(matches!(
            args(&["--help", "--timeout", "0"])?.action,
            Action::Help
        ));
        assert!(matches!(
            args(&["--timeout", "0", "-h"])?.action,
            Action::Help
        ));
        assert!(matches!(
            args(&["--timeout", "0", "--version"])?.action,
            Action::Version
        ));
        Ok(())
    }

    #[test]
    fn a_numeric_option_given_twice_is_refused_instead_of_silently_overwritten() {
        assert!(args(&["--timeout", "10", "--timeout", "20", "status"]).is_err());
        assert!(args(&["open", "a.txt", "--line", "1", "--line", "2"]).is_err());
        assert!(args(&[
            "write",
            "--active",
            "--base-version",
            "1",
            "--base-version",
            "2",
            "--text",
            "x"
        ])
        .is_err());
        assert!(args(&[
            "status-slot",
            "--source",
            "a",
            "--text",
            "x",
            "--ttl",
            "1",
            "--ttl",
            "2"
        ])
        .is_err());
        // A single occurrence of each is still fine.
        assert!(args(&["--timeout", "10", "status"]).is_ok());
        assert!(args(&["open", "a.txt", "--line", "1"]).is_ok());
    }

    #[test]
    fn parses_watch_topics() -> Result<(), Failure> {
        // No --topics means every topic.
        assert!(matches!(args(&["watch"])?.action, Action::Watch(ref topics) if topics.is_empty()));
        assert!(matches!(
            args(&["watch", "--topics", "activity"])?.action,
            Action::Watch(ref topics) if *topics == [EventTopic::Activity]
        ));
        assert!(matches!(
            args(&["watch", "--topics", "activity, document", "--json"])?.action,
            Action::Watch(ref topics)
            if *topics == [EventTopic::Activity, EventTopic::Document]
        ));
        assert!(matches!(
            args(&["watch", "--topics", "activity,document,status"])?.action,
            Action::Watch(ref topics) if topics.len() == 3
        ));
        // An explicit empty list is also "every topic".
        assert!(
            matches!(args(&["watch", "--topics", ""])?.action, Action::Watch(ref topics) if topics.is_empty())
        );
        assert!(args(&["watch", "--topics", "bogus"]).is_err());
        assert!(args(&["watch", "--topics", "activity", "--topics", "document"]).is_err());
        // Global options still apply.
        let parsed = args(&["--json", "--workspace", "ws", "watch"])?;
        assert!(parsed.json);
        assert_eq!(
            parsed.workspace.as_deref(),
            Some(std::path::Path::new("ws"))
        );
        Ok(())
    }

    #[test]
    fn parses_status_slot_arguments() -> Result<(), Failure> {
        assert!(matches!(
            args(&["status-slot", "--source", "typing-speed", "--text", "今日 2,450 字 · 68 字/分", "--ttl", "15"])?.action,
            Action::Command(AgentCommand::SetStatus {
                ref source, text: Some(ref text), ttl_secs: Some(15),
            }) if source == "typing-speed" && text == "今日 2,450 字 · 68 字/分"
        ));
        // --ttl is optional and defaults to the bridge-side value.
        assert!(matches!(
            args(&["status-slot", "--source", "a", "--text", "x"])?.action,
            Action::Command(AgentCommand::SetStatus { ttl_secs: None, .. })
        ));
        assert!(matches!(
            args(&["status-slot", "--source", "a", "--clear"])?.action,
            Action::Command(AgentCommand::SetStatus { text: None, .. })
        ));
        // Exactly one of --text or --clear, and a source, are required.
        assert!(args(&["status-slot", "--source", "a"]).is_err());
        assert!(args(&["status-slot", "--source", "a", "--text", "x", "--clear"]).is_err());
        assert!(args(&["status-slot", "--text", "x"]).is_err());
        assert!(args(&["status-slot", "--source", "a", "--clear", "--ttl", "5"]).is_err());
        // The source rule is enforced before any round trip.
        for bad in ["Bad", "has space", "-lead", "", "dot.dot"] {
            assert!(
                args(&["status-slot", "--source", bad, "--clear"]).is_err(),
                "accepted {bad}"
            );
        }
        Ok(())
    }

    #[test]
    fn parses_patch_arguments() -> Result<(), Failure> {
        let parsed = args(&[
            "patch",
            "--doc",
            "12",
            "--base-version",
            "7",
            "--stdin",
            "--source",
            "claude-code",
            "--publish",
        ])?;
        assert!(matches!(
            parsed.action,
            Action::Patch {
                target: Target::Doc(12), base_version: 7, publish: true, ref source,
            } if source.as_deref() == Some("claude-code")
        ));
        // The active document is the default target and every optional flag may be omitted.
        assert!(matches!(
            args(&["patch", "--base-version", "1", "--stdin"])?.action,
            Action::Patch {
                target: Target::Active,
                base_version: 1,
                publish: false,
                source: None
            }
        ));
        assert!(matches!(
            args(&["patch", "--active", "--base-version", "2", "--stdin"])?.action,
            Action::Patch {
                target: Target::Active,
                base_version: 2,
                ..
            }
        ));
        // Exactly one target selector, and --stdin is mandatory.
        assert!(args(&[
            "patch",
            "--doc",
            "1",
            "--active",
            "--base-version",
            "1",
            "--stdin"
        ])
        .is_err());
        assert!(args(&["patch", "--base-version", "1"]).is_err());
        assert!(args(&["patch", "--stdin"]).is_err());
        // A body source is not accepted for a patch.
        assert!(args(&["patch", "--base-version", "1", "--stdin", "--text", "x"]).is_err());
        // The source slug rule is the same one the status bar uses.
        assert!(args(&[
            "patch",
            "--base-version",
            "1",
            "--stdin",
            "--source",
            "Bad Slug"
        ])
        .is_err());
        assert!(args(&[
            "patch",
            "--base-version",
            "1",
            "--stdin",
            "--source",
            "agent-2"
        ])
        .is_ok());
        Ok(())
    }

    #[test]
    fn write_accepts_an_optional_source() -> Result<(), Failure> {
        assert!(matches!(
            args(&["write", "--doc", "3", "--base-version", "2", "--stdin", "--source", "agent_x"])?.action,
            Action::Command(AgentCommand::Write { ref source, .. }) if source.as_deref() == Some("agent_x")
        ));
        assert!(matches!(
            args(&["write", "--doc", "3", "--base-version", "2", "--stdin"])?.action,
            Action::Command(AgentCommand::Write { source: None, .. })
        ));
        assert!(args(&[
            "write",
            "--doc",
            "3",
            "--base-version",
            "2",
            "--stdin",
            "--source",
            "Nope"
        ])
        .is_err());
        Ok(())
    }

    #[test]
    fn patch_edits_are_read_as_one_json_array() -> Result<(), Failure> {
        let mut input =
            r#"[{"start_line":2,"end_line":2,"insert":"改"},{"from":0,"to":1,"insert":"新"}]"#
                .as_bytes();
        let edits = patch_edits(&mut input)?;
        assert_eq!(edits.len(), 2);
        assert!(matches!(
            edits[0],
            PatchEdit::Lines { start_line: 2, end_line: 2, insert: Some(ref text) } if text == "改"
        ));
        assert!(
            matches!(edits[1], PatchEdit::Range { from: 0, to: 1, ref insert } if insert == "新")
        );
        // Deleting is expressed by leaving `insert` out, not by an empty string.
        let mut deletion = r#"[{"start_line":4,"end_line":6}]"#.as_bytes();
        assert!(matches!(
            patch_edits(&mut deletion)?[0],
            PatchEdit::Lines {
                start_line: 4,
                end_line: 6,
                insert: None
            }
        ));
        // Empty or malformed input fails before any round trip.
        assert!(patch_edits(&mut "[]".as_bytes()).is_err());
        assert!(patch_edits(&mut r#"{"start_line":1}"#.as_bytes()).is_err());
        assert!(patch_edits(&mut "not json".as_bytes()).is_err());
        Ok(())
    }
}
