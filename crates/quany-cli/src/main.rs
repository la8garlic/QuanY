mod connection;
mod mcp;
mod user_path;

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
    time::Duration,
};

const HELP: &str = "\
QuanY agent CLI
Usage: quany [--json] [--workspace DIR] [--timeout MS] [--dev] COMMAND

  status
  list
  read [--active | --doc ID | --path FILE] [--lines RANGE] [--number]
  open PATH... [--line N] [--new-window] [--read-only] [--create]
  draft [--new-window] [--text TEXT | --file FILE | --stdin]
  write (--doc ID | --active) --base-version V
        (--text TEXT | --file FILE | --stdin) [--publish] [--source ID]
  patch [--doc ID | --active] --base-version V (--stdin | --file FILE)
        [--dry-run | --publish] [--source ID]
  watch [--topics activity,document,status]
  status-slot --source ID (--text TEXT [--ttl SEC] | --clear)
  outline [--active | --doc ID | --path FILE]
  tree [--window ID]
  search TERM [--active | --doc ID | --path FILE | --folder] [--window ID]
         [--max-hits N]
  revisions [--active | --doc ID | --path FILE] [--seq N]
  focus [--active | --doc ID | --path FILE] [--line N]
  publish (--active | --doc ID)
  mcp [--source ID] [--read-only] [--allow-publish]
  --help
  --version

  --lines 10:50 | 10: | :50 | 10   1-based inclusive read range; a bare N is one line
  --number, -n    Prefix every read line with the document line it came from
  --dry-run       Validate a patch without writing, snapshotting or publishing
  --folder        Search the bound workspace folder instead of one document
  --              Everything after this is literal (search TERM, open PATHs)

QUANY_DATA_DIR selects a workspace. QUANY_ENV=dev enables repository discovery.
Use -- before paths that begin with a dash.";

/// How a successful response is rendered on stdout.
#[derive(Clone, Copy)]
enum Output {
    /// One compact JSON frame, for machine consumers.
    Json,
    /// The document body exactly as stored (read without --number, revisions --seq).
    Raw,
    /// The body with a `12 | ` gutter so an agent can cite or patch a line it just read.
    Numbered,
    /// The human default: pretty-printed JSON.
    Pretty,
}

enum Action {
    Command(AgentCommand),
    /// A read carries the gutter flag here because `--number` is presentation, not a wire field.
    Read {
        target: Target,
        start_line: Option<usize>,
        end_line: Option<usize>,
        numbered: bool,
    },
    /// The edit array arrives from stdin or a file once the arguments are known.
    Patch {
        target: Target,
        base_version: u64,
        input: Input,
        publish: bool,
        source: Option<String>,
        dry_run: bool,
    },
    Watch(Vec<EventTopic>),
    /// Hands stdout to the JSON-RPC server, which frames it itself.
    Mcp {
        source: Option<String>,
        read_only: bool,
        allow_publish: bool,
    },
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
    lines: Option<(Option<usize>, Option<usize>)>,
    numbered: bool,
    base: Option<u64>,
    new_window: bool,
    read_only: bool,
    create: bool,
    publish: bool,
    dry_run: bool,
    folder: bool,
    allow_publish: bool,
    window: Option<String>,
    max_hits: Option<usize>,
    seq: Option<i64>,
    term: Option<String>,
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

/// Parse `--lines`: `10`, `10:50`, `10:` or `:50`. Every bound is 1-based and inclusive, and a
/// bare `N` means exactly line `N`.
fn parse_line_range(raw: &str) -> Result<(Option<usize>, Option<usize>), Failure> {
    const SHAPE: &str = "Expected --lines as START:END, START:, :END or N";
    let bound = |value: &str| -> Result<Option<usize>, Failure> {
        if value.is_empty() {
            return Ok(None);
        }
        if !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(usage(SHAPE));
        }
        let line: usize = value.parse().map_err(|_| usage(SHAPE))?;
        if line == 0 {
            return Err(usage(SHAPE));
        }
        Ok(Some(line))
    };
    if raw.is_empty() {
        return Err(usage(SHAPE));
    }
    let Some((start, end)) = raw.split_once(':') else {
        let line = bound(raw)?.ok_or_else(|| usage(SHAPE))?;
        return Ok((Some(line), Some(line)));
    };
    if end.contains(':') {
        return Err(usage(SHAPE));
    }
    let (start, end) = (bound(start)?, bound(end)?);
    if start.is_none() && end.is_none() {
        return Err(usage(SHAPE));
    }
    if let (Some(start), Some(end)) = (start, end) {
        if start > end {
            return Err(usage(SHAPE));
        }
    }
    Ok((start, end))
}

fn body(input: Option<Input>) -> Result<String, Failure> {
    let read = |source: &mut dyn Read| {
        let mut bytes = Vec::new();
        source
            .take(BODY_LIMIT as u64 + 4)
            .read_to_end(&mut bytes)
            .map_err(io_failure)?;
        let slice = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        if slice.len() > BODY_LIMIT {
            return Err(usage("Body exceeds 4 MiB"));
        }
        std::str::from_utf8(slice)
            .map(str::to_owned)
            .map_err(|_| usage("Body must be UTF-8"))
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

/// Read the `--stdin`/`--file` edit array. Line-based and offset-based edits share one JSON array,
/// so an agent can mix `{"start_line":5,"end_line":5,"insert":"…"}` with `{"from":10,"to":12,…}`.
fn patch_edits(source: &mut dyn Read) -> Result<Vec<PatchEdit>, Failure> {
    let mut bytes = Vec::new();
    source
        .take(FRAME_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(io_failure)?;
    if bytes.len() > FRAME_LIMIT {
        return Err(usage("The edit array exceeds the bridge frame limit"));
    }
    let slice = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    let edits: Vec<PatchEdit> = serde_json::from_slice(slice)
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
                                | "outline"
                                | "tree"
                                | "search"
                                | "revisions"
                                | "focus"
                                | "publish"
                                | "mcp"
                        )
                    )
                {
                    command = Some(utf8(arg)?);
                    continue;
                }
                match (command.as_deref(), flag) {
                    (
                        Some(
                            "read" | "write" | "patch" | "outline" | "search" | "revisions"
                            | "focus" | "publish",
                        ),
                        Some("--active"),
                    ) => set(
                        &mut options.target,
                        Target::Active,
                        "Specify one document selector",
                    )?,
                    (
                        Some(
                            "read" | "write" | "patch" | "outline" | "search" | "revisions"
                            | "focus" | "publish",
                        ),
                        Some("--doc"),
                    ) => {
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
                    (
                        Some("read" | "outline" | "search" | "revisions" | "focus"),
                        Some("--path"),
                    ) => {
                        let path = std::path::absolute(value()?).map_err(io_failure)?;
                        set(
                            &mut options.target,
                            Target::Path(path),
                            "Specify one document selector",
                        )?;
                    }
                    (Some("read"), Some("--lines")) => {
                        let raw = utf8(value()?)?;
                        let range = parse_line_range(&raw)?;
                        set(&mut options.lines, range, "Specify --lines once")?;
                    }
                    (Some("read"), Some("--number" | "-n")) => options.numbered = true,
                    (Some("open" | "focus"), Some("--line")) => {
                        let line = number("--line", value()?)?;
                        if line == 0 {
                            return Err(usage("--line must be positive"));
                        }
                        set(&mut options.line, line, "Specify --line once")?;
                    }
                    (Some("open" | "draft"), Some("--new-window")) => options.new_window = true,
                    (Some("open" | "mcp"), Some("--read-only")) => options.read_only = true,
                    (Some("open"), Some("--create")) => options.create = true,
                    (Some("draft" | "write"), Some("--text")) => set(
                        &mut options.input,
                        Input::Text(utf8(value()?)?),
                        "Specify one body source",
                    )?,
                    (Some("patch"), Some("--file")) => set(
                        &mut options.input,
                        Input::File(value()?.into()),
                        "Specify one edit source",
                    )?,
                    (Some("draft" | "write"), Some("--file")) => set(
                        &mut options.input,
                        Input::File(value()?.into()),
                        "Specify one body source",
                    )?,
                    (Some("draft" | "write"), Some("--stdin")) => {
                        set(&mut options.input, Input::Stdin, "Specify one body source")?
                    }
                    (Some("patch"), Some("--stdin")) => {
                        set(&mut options.input, Input::Stdin, "Specify one edit source")?
                    }
                    (Some("write" | "patch"), Some("--publish")) => options.publish = true,
                    (Some("patch"), Some("--dry-run")) => options.dry_run = true,
                    (Some("write" | "patch"), Some("--base-version")) => set(
                        &mut options.base,
                        number("--base-version", value()?)?,
                        "Specify --base-version once",
                    )?,
                    (Some("watch"), Some("--topics")) => set(
                        &mut options.topics,
                        topics(value()?)?,
                        "Specify --topics once",
                    )?,
                    (Some("tree" | "search"), Some("--window")) => {
                        let window = utf8(value()?)?;
                        if window.is_empty() {
                            return Err(usage("--window must not be empty"));
                        }
                        set(&mut options.window, window, "Specify --window once")?;
                    }
                    (Some("search"), Some("--max-hits")) => {
                        let hits: usize = number("--max-hits", value()?)?;
                        if hits == 0 {
                            return Err(usage("--max-hits must be at least 1"));
                        }
                        set(&mut options.max_hits, hits, "Specify --max-hits once")?;
                    }
                    (Some("search"), Some("--folder")) => options.folder = true,
                    (Some("revisions"), Some("--seq")) => {
                        let seq: i64 = number("--seq", value()?)?;
                        if seq <= 0 {
                            return Err(usage("--seq must be positive"));
                        }
                        set(&mut options.seq, seq, "Specify --seq once")?;
                    }
                    (Some("mcp"), Some("--allow-publish")) => options.allow_publish = true,
                    (Some("status-slot" | "write" | "patch" | "mcp"), Some("--source")) => {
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
                    // `search -- -word` searches for a term that starts with a dash. Exactly one
                    // word may follow so a forgotten quote fails loudly instead of silently
                    // searching only the first half of a phrase.
                    (Some("search"), Some("--")) => {
                        let Some(term) = args.next() else {
                            return Err(usage("search requires a term after --"));
                        };
                        if args.next().is_some() {
                            return Err(usage(
                                "search accepts exactly one term after --; quote phrases",
                            ));
                        }
                        set(&mut options.term, utf8(term)?, "Specify one search term")?;
                        break;
                    }
                    (Some("open"), _) if !arg.to_string_lossy().starts_with('-') => options
                        .paths
                        .push(std::path::absolute(arg).map_err(io_failure)?),
                    (Some("search"), _) if !arg.to_string_lossy().starts_with('-') => {
                        set(&mut options.term, utf8(arg)?, "Specify one search term")?
                    }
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
    let action = match command.as_deref() {
        Some("status") => Action::Command(AgentCommand::Status),
        Some("list") => Action::Command(AgentCommand::List),
        Some("read") => {
            let (start_line, end_line) = options.lines.unwrap_or((None, None));
            Action::Read {
                target: options.target.unwrap_or(Target::Active),
                start_line,
                end_line,
                numbered: options.numbered,
            }
        }
        Some("open") if (1..=64).contains(&options.paths.len()) => {
            Action::Command(AgentCommand::Open {
                paths: options.paths,
                line: options.line,
                new_window: options.new_window,
                read_only: options.read_only,
                create: options.create,
                confined: false,
            })
        }
        Some("open") => return Err(usage("Open requires 1–64 paths")),
        Some("draft") => Action::Command(AgentCommand::Draft {
            new_window: options.new_window,
            body: body(options.input)?,
        }),
        Some("write") => Action::Command(AgentCommand::Write {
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
        }),
        Some("patch") => {
            let input = match options.input {
                Some(Input::Stdin) => Input::Stdin,
                Some(Input::File(path)) => Input::File(path),
                _ => return Err(usage("patch requires --stdin or --file")),
            };
            if options.dry_run && options.publish {
                return Err(usage("--dry-run and --publish are mutually exclusive"));
            }
            let base_version = options
                .base
                .ok_or_else(|| usage("patch requires --base-version"))?;
            // The early returns below bypass the shared check at the end of `parse`, so they have
            // to reject a zero timeout themselves rather than silently clamping it.
            if timeout == 0 {
                return Err(usage("--timeout must be at least 1 ms"));
            }
            return Ok(Arguments {
                action: Action::Patch {
                    target: options.target.unwrap_or(Target::Active),
                    base_version,
                    input,
                    publish: options.publish,
                    source: options.source,
                    dry_run: options.dry_run,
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
            Action::Command(AgentCommand::SetStatus {
                source,
                text: options.status_text,
                ttl_secs: options.ttl,
            })
        }
        Some("outline") => Action::Command(AgentCommand::Outline {
            target: options.target.unwrap_or(Target::Active),
        }),
        Some("tree") => Action::Command(AgentCommand::Tree {
            window_id: options.window,
        }),
        Some("search") => {
            let term = options
                .term
                .ok_or_else(|| usage("search requires a term"))?;
            if term.trim().is_empty() {
                return Err(usage("search term must not be empty"));
            }
            // A scope is either one document or the bound folder, never both, and a window only
            // scopes the folder scan.
            if options.folder && options.target.is_some() {
                return Err(usage(
                    "--folder cannot be combined with a document selector",
                ));
            }
            if options.window.is_some() && options.target.is_some() {
                return Err(usage(
                    "--window cannot be combined with a document selector",
                ));
            }
            Action::Command(AgentCommand::Search {
                term,
                target: options.target,
                window_id: options.window,
                max_hits: options.max_hits,
            })
        }
        Some("revisions") => Action::Command(AgentCommand::Revisions {
            target: options.target.unwrap_or(Target::Active),
            seq: options.seq,
        }),
        Some("focus") => Action::Command(AgentCommand::Focus {
            target: options.target.unwrap_or(Target::Active),
            line: options.line,
        }),
        Some("publish") => {
            // Publishing writes to disk, so it never guesses: a bare `publish` could otherwise
            // publish whichever tab happens to be focused.
            let target = match options.target {
                Some(target @ (Target::Active | Target::Doc(_))) => target,
                _ => return Err(usage("publish requires --active or --doc")),
            };
            Action::Command(AgentCommand::Publish { target })
        }
        Some("mcp") => {
            if options.read_only && options.allow_publish {
                return Err(usage(
                    "--read-only and --allow-publish are mutually exclusive",
                ));
            }
            if timeout == 0 {
                return Err(usage("--timeout must be at least 1 ms"));
            }
            return Ok(Arguments {
                action: Action::Mcp {
                    source: options.source,
                    read_only: options.read_only,
                    allow_publish: options.allow_publish,
                },
                json,
                workspace,
                timeout: Duration::from_millis(timeout),
                dev,
            });
        }
        _ => return Err(usage("Specify a command or run quany --help")),
    };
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
    let Arguments {
        action,
        json,
        workspace,
        timeout,
        dev,
    } = arguments;
    // The MCP server owns stdout for its JSON-RPC frames, so it must be reached before this
    // process takes the writer lock the other commands print through.
    let action = match action {
        Action::Mcp {
            source,
            read_only,
            allow_publish,
        } => {
            return mcp::serve(mcp::McpOptions {
                workspace,
                dev,
                timeout,
                source,
                read_only,
                allow_publish,
            })
        }
        other => other,
    };
    let mut stdout = io::stdout().lock();
    match action {
        Action::Help => writeln!(stdout, "{HELP}").map_err(io_failure),
        Action::Version => {
            writeln!(stdout, "quany {}", env!("CARGO_PKG_VERSION")).map_err(io_failure)
        }
        Action::Mcp { .. } => Ok(()),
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
        Action::Read {
            target,
            start_line,
            end_line,
            numbered,
        } => {
            let mode = if json {
                Output::Json
            } else if numbered {
                Output::Numbered
            } else {
                Output::Raw
            };
            let command = AgentCommand::Read {
                target,
                start_line,
                end_line,
            };
            execute(&mut stdout, command, mode, workspace, dev, timeout)
        }
        Action::Patch {
            target,
            base_version,
            input,
            publish,
            source,
            dry_run,
        } => {
            let edits = match input {
                Input::Stdin => patch_edits(&mut io::stdin().lock())?,
                Input::File(path) => patch_edits(&mut File::open(path).map_err(io_failure)?)?,
                Input::Text(_) => return Err(usage("patch requires --stdin or --file")),
            };
            let command = AgentCommand::Patch {
                target,
                base_version,
                edits,
                publish,
                source,
                dry_run,
            };
            let mode = if json { Output::Json } else { Output::Pretty };
            execute(&mut stdout, command, mode, workspace, dev, timeout)
        }
        Action::Command(command) => {
            // A single revision body is text an agent pastes onward, not a JSON envelope.
            let raw = matches!(command, AgentCommand::Revisions { seq: Some(_), .. });
            let mode = if json {
                Output::Json
            } else if raw {
                Output::Raw
            } else {
                Output::Pretty
            };
            execute(&mut stdout, command, mode, workspace, dev, timeout)
        }
    }
}

fn execute(
    stdout: &mut impl Write,
    command: AgentCommand,
    mode: Output,
    workspace: Option<PathBuf>,
    dev: bool,
    timeout: Duration,
) -> Result<(), Failure> {
    let output = connection::request_bounded(workspace, dev, timeout, command)?;
    match mode {
        Output::Raw => write_body(stdout, &output),
        Output::Numbered => write_numbered(stdout, &output),
        Output::Json => print_json(stdout, &output),
        Output::Pretty => writeln!(
            stdout,
            "{}",
            serde_json::to_string_pretty(&output)
                .map_err(|error| Failure::new("invalid_response", error.to_string()))?
        )
        .map_err(io_failure),
    }
}

fn response_body(output: &Value) -> Result<&str, Failure> {
    output["body"]
        .as_str()
        .ok_or_else(|| Failure::new("invalid_response", "Missing response body"))
}

fn write_body(stdout: &mut impl Write, output: &Value) -> Result<(), Failure> {
    let body = response_body(output)?;
    stdout.write_all(body.as_bytes()).map_err(io_failure)
}

/// Prefix each line with the document line it came from. `start_line` defaults to 1 because a
/// whole-document read reports no window, and empty lines keep their number so a gutter stays
/// aligned with the file an agent will patch.
fn write_numbered(stdout: &mut impl Write, output: &Value) -> Result<(), Failure> {
    let body = response_body(output)?;
    let start = output["start_line"].as_u64().unwrap_or(1).max(1) as usize;
    for (offset, line) in body.split('\n').enumerate() {
        writeln!(stdout, "{:>4} | {}", start + offset, line).map_err(io_failure)?;
    }
    Ok(())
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
                "--workspace" | "--timeout" | "--doc" | "--path" | "--line" | "--lines"
                | "--base-version" | "--text" | "--file" | "--topics" | "--source" | "--ttl"
                | "--window" | "--max-hits" | "--seq",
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
    if args.first().and_then(|arg| arg.to_str()) == Some("_user-path") {
        return match user_path::run(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                let _ = writeln!(io::stderr().lock(), "quany: {message}");
                ExitCode::from(1)
            }
        };
    }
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

    fn argv(values: &[&str]) -> Vec<OsString> {
        values.iter().map(|value| OsString::from(*value)).collect()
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
        // Every command has to reject it, including the ones that return before the shared check.
        let commands: [Vec<&str>; 16] = [
            vec!["status"],
            vec!["list"],
            vec!["read"],
            vec!["open", "notes.txt"],
            vec!["draft", "--text", "x"],
            vec!["write", "--active", "--base-version", "0", "--text", "x"],
            vec!["patch", "--base-version", "1", "--stdin"],
            vec!["watch"],
            vec!["status-slot", "--source", "a", "--clear"],
            vec!["outline"],
            vec!["tree"],
            vec!["search", "term"],
            vec!["revisions"],
            vec!["focus"],
            vec!["publish", "--active"],
            vec!["mcp"],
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
                input: Input::Stdin, dry_run: false,
            } if source.as_deref() == Some("claude-code")
        ));
        // The active document is the default target and every optional flag may be omitted.
        assert!(matches!(
            args(&["patch", "--base-version", "1", "--stdin"])?.action,
            Action::Patch {
                target: Target::Active,
                base_version: 1,
                publish: false,
                source: None,
                input: Input::Stdin,
                dry_run: false,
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
        // Exactly one target selector, and one edit source.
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
    fn patch_accepts_stdin_or_file_and_a_dry_run() -> Result<(), Failure> {
        assert!(matches!(
            args(&[
                "patch",
                "--base-version",
                "3",
                "--file",
                "edits.json",
                "--dry-run"
            ])?
            .action,
            Action::Patch {
                input: Input::File(_),
                dry_run: true,
                publish: false,
                ..
            }
        ));
        assert!(matches!(
            args(&["patch", "--base-version", "3", "--stdin"])?.action,
            Action::Patch {
                input: Input::Stdin,
                dry_run: false,
                ..
            }
        ));
        // Two edit sources, in either order, are a usage error rather than a silent preference.
        assert!(args(&[
            "patch",
            "--base-version",
            "3",
            "--stdin",
            "--file",
            "e.json"
        ])
        .is_err());
        assert!(args(&[
            "patch",
            "--base-version",
            "3",
            "--file",
            "e.json",
            "--stdin"
        ])
        .is_err());
        assert!(args(&["patch", "--base-version", "3"]).is_err());
        assert!(args(&[
            "patch",
            "--base-version",
            "3",
            "--stdin",
            "--dry-run",
            "--publish"
        ])
        .is_err());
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

    #[test]
    fn parse_line_range_covers_every_documented_shape() -> Result<(), Failure> {
        assert_eq!(parse_line_range("10:50")?, (Some(10), Some(50)));
        assert_eq!(parse_line_range("10:")?, (Some(10), None));
        assert_eq!(parse_line_range(":50")?, (None, Some(50)));
        assert_eq!(parse_line_range("10")?, (Some(10), Some(10)));
        assert_eq!(parse_line_range("1:1")?, (Some(1), Some(1)));
        // Every malformed shape is a usage error, never a silently different range.
        for bad in [
            "", ":", "1:2:3", "abc", "-1", "0", "0:5", "5:0", "9:3", " ", "10:abc", "1 :2", "1:2 ",
            "0:", ":0",
        ] {
            assert!(parse_line_range(bad).is_err(), "accepted {bad:?}");
        }
        Ok(())
    }

    #[test]
    fn read_supports_a_line_range_and_numbering() -> Result<(), Failure> {
        assert!(matches!(
            args(&["read", "--doc", "4", "--lines", "10:20", "--number"])?.action,
            Action::Read {
                target: Target::Doc(4),
                start_line: Some(10),
                end_line: Some(20),
                numbered: true,
            }
        ));
        assert!(matches!(
            args(&["read", "--lines", "10:"])?.action,
            Action::Read {
                start_line: Some(10),
                end_line: None,
                numbered: false,
                ..
            }
        ));
        assert!(matches!(
            args(&["read", "--lines", ":50"])?.action,
            Action::Read {
                start_line: None,
                end_line: Some(50),
                ..
            }
        ));
        // A bare N reads exactly that line.
        assert!(matches!(
            args(&["read", "--lines", "7"])?.action,
            Action::Read {
                start_line: Some(7),
                end_line: Some(7),
                ..
            }
        ));
        assert!(matches!(
            args(&["read", "-n"])?.action,
            Action::Read {
                target: Target::Active,
                numbered: true,
                ..
            }
        ));
        // The plain read is unchanged: whole active document, body only.
        assert!(matches!(
            args(&["read"])?.action,
            Action::Read {
                target: Target::Active,
                start_line: None,
                end_line: None,
                numbered: false,
            }
        ));
        assert!(matches!(
            args(&["read", "--path", "a.txt", "--lines", ":2"])?.action,
            Action::Read {
                target: Target::Path(_),
                ..
            }
        ));
        assert!(args(&["read", "--lines", "1", "--lines", "2"]).is_err());
        assert!(args(&["read", "--lines", "0"]).is_err());
        assert!(args(&["read", "--lines"]).is_err());
        // Numbering and ranges are read-only features.
        assert!(args(&[
            "write",
            "--active",
            "--base-version",
            "1",
            "--stdin",
            "--number"
        ])
        .is_err());
        Ok(())
    }

    #[test]
    fn extended_commands_parse_their_selectors() -> Result<(), Failure> {
        assert!(matches!(
            args(&["outline"])?.action,
            Action::Command(AgentCommand::Outline {
                target: Target::Active
            })
        ));
        assert!(matches!(
            args(&["outline", "--doc", "8"])?.action,
            Action::Command(AgentCommand::Outline {
                target: Target::Doc(8)
            })
        ));
        assert!(matches!(
            args(&["tree"])?.action,
            Action::Command(AgentCommand::Tree { window_id: None })
        ));
        assert!(matches!(
            args(&["tree", "--window", "editor-2"])?.action,
            Action::Command(AgentCommand::Tree { window_id: Some(ref id) }) if id == "editor-2"
        ));
        // A window id is required to be something, and only one of it.
        assert!(args(&["tree", "--window", ""]).is_err());
        assert!(args(&["tree", "--window", "a", "--window", "b"]).is_err());

        assert!(matches!(
            args(&["revisions", "--doc", "4", "--seq", "12"])?.action,
            Action::Command(AgentCommand::Revisions {
                target: Target::Doc(4),
                seq: Some(12),
            })
        ));
        assert!(matches!(
            args(&["revisions"])?.action,
            Action::Command(AgentCommand::Revisions {
                target: Target::Active,
                seq: None,
            })
        ));
        assert!(args(&["revisions", "--seq", "0"]).is_err());
        assert!(args(&["revisions", "--seq", "-1"]).is_err());
        assert!(args(&["revisions", "--seq", "1", "--seq", "2"]).is_err());

        assert!(matches!(
            args(&["focus", "--doc", "7", "--line", "128"])?.action,
            Action::Command(AgentCommand::Focus {
                target: Target::Doc(7),
                line: Some(128),
            })
        ));
        assert!(matches!(
            args(&["focus"])?.action,
            Action::Command(AgentCommand::Focus {
                target: Target::Active,
                line: None,
            })
        ));
        assert!(args(&["focus", "--line", "0"]).is_err());
        assert!(args(&["focus", "--line", "1", "--line", "2"]).is_err());

        assert!(matches!(
            args(&["publish", "--doc", "11"])?.action,
            Action::Command(AgentCommand::Publish {
                target: Target::Doc(11)
            })
        ));
        assert!(matches!(
            args(&["publish", "--active"])?.action,
            Action::Command(AgentCommand::Publish {
                target: Target::Active
            })
        ));
        // Publishing must name its document: a path is not a document selector, and neither is
        // silence.
        assert!(args(&["publish"]).is_err());
        assert!(args(&["publish", "--path", "a.txt"]).is_err());
        assert!(args(&["publish", "--doc", "0"]).is_err());
        Ok(())
    }

    #[test]
    fn search_requires_exactly_one_term_and_one_scope() -> Result<(), Failure> {
        let parsed = args(&["search", "夜渡", "--max-hits", "50"])?;
        assert!(matches!(
            parsed.action,
            Action::Command(AgentCommand::Search {
                ref term,
                target: None,
                window_id: None,
                max_hits: Some(50),
            }) if term == "夜渡"
        ));
        assert!(matches!(
            args(&["search", "章节", "--doc", "9"])?.action,
            Action::Command(AgentCommand::Search {
                target: Some(Target::Doc(9)),
                ..
            })
        ));
        // `--folder` is the explicit spelling of the default scope.
        assert!(matches!(
            args(&["search", "x", "--folder"])?.action,
            Action::Command(AgentCommand::Search {
                target: None,
                max_hits: None,
                ..
            })
        ));
        // `--` lets a term start with a dash.
        assert!(matches!(
            args(&["search", "--", "-dash"])?.action,
            Action::Command(AgentCommand::Search { ref term, .. }) if term == "-dash"
        ));
        // A window only scopes a folder scan.
        assert!(matches!(
            args(&["search", "x", "--window", "editor-1", "--folder"])?.action,
            Action::Command(AgentCommand::Search { ref window_id, target: None, .. })
                if window_id.as_deref() == Some("editor-1")
        ));
        assert!(args(&["search"]).is_err());
        assert!(args(&["search", ""]).is_err());
        assert!(args(&["search", "   "]).is_err());
        assert!(args(&["search", "--", ""]).is_err());
        assert!(args(&["search", "a", "b"]).is_err());
        assert!(args(&["search", "--"]).is_err());
        assert!(args(&["search", "--", "a", "b"]).is_err());
        assert!(args(&["search", "x", "--folder", "--doc", "3"]).is_err());
        assert!(args(&["search", "x", "--window", "w", "--active"]).is_err());
        assert!(args(&["search", "x", "--max-hits", "0"]).is_err());
        assert!(args(&["search", "x", "--max-hits", "1", "--max-hits", "2"]).is_err());
        Ok(())
    }

    #[test]
    fn mcp_carries_the_server_options_and_refuses_conflicts() -> Result<(), Failure> {
        assert!(matches!(
            args(&["mcp"])?.action,
            Action::Mcp {
                source: None,
                read_only: false,
                allow_publish: false,
            }
        ));
        let parsed = args(&[
            "mcp",
            "--source",
            "claude-code",
            "--read-only",
            "--workspace",
            "ws",
            "--timeout",
            "9000",
        ])?;
        assert_eq!(parsed.timeout, Duration::from_millis(9000));
        assert_eq!(
            parsed.workspace.as_deref(),
            Some(std::path::Path::new("ws"))
        );
        assert!(matches!(
            parsed.action,
            Action::Mcp { ref source, read_only: true, allow_publish: false }
                if source.as_deref() == Some("claude-code")
        ));
        assert!(matches!(
            args(&["mcp", "--allow-publish"])?.action,
            Action::Mcp {
                read_only: false,
                allow_publish: true,
                ..
            }
        ));
        // A server that both forbids and allows publishing is a contradiction, not a preference.
        assert!(args(&["mcp", "--read-only", "--allow-publish"]).is_err());
        assert!(args(&["mcp", "--source", "Bad"]).is_err());
        Ok(())
    }

    #[test]
    fn json_requested_skips_the_value_behind_every_option() {
        assert!(json_requested(&argv(&[
            "read", "--lines", "10:20", "--json"
        ])));
        assert!(!json_requested(&argv(&["read", "--lines", "10:20"])));
        assert!(json_requested(&argv(&[
            "search",
            "x",
            "--max-hits",
            "5",
            "--json"
        ])));
        assert!(json_requested(&argv(&[
            "revisions",
            "--seq",
            "3",
            "--json"
        ])));
        assert!(json_requested(&argv(&[
            "tree", "--window", "editor-1", "--json"
        ])));
        // The value slot swallows whatever follows, even another flag.
        assert!(!json_requested(&argv(&["tree", "--window", "--json"])));
        assert!(!json_requested(&argv(&["watch", "--topics", "--json"])));
        // `--` ends option parsing, so a later `--json` is a literal argument.
        assert!(!json_requested(&argv(&["search", "--", "--json"])));
        assert!(!json_requested(&argv(&["search", "--", "-json"])));
        assert!(json_requested(&argv(&["--json", "status"])));
        assert!(json_requested(&argv(&["read", "-n", "--json"])));
    }

    #[test]
    fn utf8_bom_is_stripped_when_reading_patch_and_body_files() -> Result<(), Failure> {
        let mut bom_patch =
            b"\xEF\xBB\xBF[{\"start_line\":1,\"end_line\":1,\"insert\":\"x\"}]".as_slice();
        let edits = patch_edits(&mut bom_patch)?;
        assert_eq!(
            edits,
            vec![PatchEdit::Lines {
                start_line: 1,
                end_line: 1,
                insert: Some("x".into()),
            }]
        );

        let file_path = env::temp_dir().join(format!("quany-cli-bom-{}.txt", std::process::id()));
        std::fs::write(&file_path, b"\xEF\xBB\xBF\xE6\xAD\xA3\xE6\x96\x87").map_err(io_failure)?;
        let loaded = body(Some(Input::File(file_path.clone())));
        let _ = std::fs::remove_file(&file_path);
        assert_eq!(loaded?, "正文");
        // Inline `--text` preserves its exact string.
        assert_eq!(
            body(Some(Input::Text("\u{feff}正文".into())))?,
            "\u{feff}正文"
        );
        Ok(())
    }
}
