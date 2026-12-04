mod connection;

use quany_protocol::{AgentCommand, Failure, Target, BODY_LIMIT};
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
  read [--active | --doc ID | --quick | --path FILE]
  open PATH... [--line N] [--new-window] [--read-only] [--create]
  draft [--quick | --new-window] [--text TEXT | --file FILE | --stdin]
  write (--doc ID | --active | --quick) --base-version V
        (--text TEXT | --file FILE | --stdin) [--publish]
  --help
  --version

QUANY_DATA_DIR selects a workspace. QUANY_ENV=dev enables repository discovery.
Use -- before paths that begin with a dash.";

enum Action {
    Command(AgentCommand),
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
    quick: bool,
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

fn set<T>(slot: &mut Option<T>, value: T, message: &str) -> Result<(), Failure> {
    if slot.replace(value).is_some() {
        return Err(usage(message));
    }
    Ok(())
}

fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Arguments, Failure> {
    let mut args = args.into_iter();
    let mut command = None;
    let mut action = None;
    let mut workspace = None;
    let mut json = false;
    let mut dev = false;
    let mut timeout = 5000;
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
            Some("--timeout") => timeout = number("--timeout", value()?)?,
            _ => {
                if command.is_none()
                    && matches!(
                        flag,
                        Some("status" | "list" | "read" | "open" | "draft" | "write")
                    )
                {
                    command = Some(utf8(arg)?);
                    continue;
                }
                match (command.as_deref(), flag) {
                    (Some("read" | "write"), Some("--active")) => set(
                        &mut options.target,
                        Target::Active,
                        "Specify one document selector",
                    )?,
                    (Some("read" | "write"), Some("--quick")) => set(
                        &mut options.target,
                        Target::Quick,
                        "Specify one document selector",
                    )?,
                    (Some("read" | "write"), Some("--doc")) => {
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
                        options.line = Some(line);
                    }
                    (Some("open" | "draft"), Some("--new-window")) => options.new_window = true,
                    (Some("open"), Some("--read-only")) => options.read_only = true,
                    (Some("open"), Some("--create")) => options.create = true,
                    (Some("draft"), Some("--quick")) => options.quick = true,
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
                    (Some("write"), Some("--publish")) => options.publish = true,
                    (Some("write"), Some("--base-version")) => {
                        options.base = Some(number("--base-version", value()?)?)
                    }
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
    let action = match action {
        Some(action) => action,
        None => Action::Command(match command.as_deref() {
            Some("status") => AgentCommand::Status,
            Some("list") => AgentCommand::List,
            Some("read") => AgentCommand::Read {
                target: options.target.unwrap_or(Target::Active),
            },
            Some("open") if (1..=64).contains(&options.paths.len()) => AgentCommand::Open {
                paths: options.paths,
                line: options.line,
                new_window: options.new_window,
                read_only: options.read_only,
                create: options.create,
            },
            Some("open") => return Err(usage("Open requires 1–64 paths")),
            Some("draft") if options.quick && options.new_window => {
                return Err(usage("Use either --quick or --new-window"))
            }
            Some("draft") => AgentCommand::Draft {
                quick: options.quick,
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
            },
            _ => return Err(usage("Specify a command or run quany --help")),
        }),
    };
    if timeout == 0 {
        return Err(usage("--timeout must be positive"));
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
        Action::Command(command) => {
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
                print_json(&mut stdout, &output)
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
                | "--text" | "--file",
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
            "--quick",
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
            target: Target::Doc(27), base_version: 3, ref body, publish: true,
        }) if body == "--quick")
        );
        assert!(args(&["read", "--active", "--quick"]).is_err());
        assert!(args(&["draft", "--quick", "--new-window"]).is_err());
        assert!(args(&["write", "--active", "--text", "no version"]).is_err());
        assert!(args(&["write", "--active", "--base-version", "0"]).is_err());
        assert!(args(&["open", "manuscript.txt", "--line", "0"]).is_err());
        assert!(matches!(args(&["--help"])?.action, Action::Help));
        assert!(matches!(args(&["--version"])?.action, Action::Version));
        Ok(())
    }
}
