use quany_protocol::{
    is_unc_path, AgentCommand, BridgeEvent, EventTopic, Failure, Manifest, Request, Response,
    APP_IDENTIFIER, DEV_DATA_DIR, FRAME_LIMIT, MANIFEST, PIPE_PREFIX, REPO_MARKERS, VERSION,
};
use serde_json::Value;
use std::{
    env,
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const BACKOFF: Duration = Duration::from_millis(35);
const PIPE_BUSY_BACKOFF: Duration = Duration::from_millis(10);
const PIPE_BUSY_BACKOFF_MAX: Duration = Duration::from_millis(80);
const MAX_BOUNDED_WORKERS: usize = 8;
static BOUNDED_WORKERS: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
const INSTALLED_ID: &str = APP_IDENTIFIER;
const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

fn build_launch_args(workspace: Option<&Path>) -> Vec<std::ffi::OsString> {
    let mut args = vec![std::ffi::OsString::from("--background")];
    if let Some(dir) = workspace {
        args.push(std::ffi::OsString::from("--workspace"));
        args.push(dir.as_os_str().to_os_string());
    }
    args
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Mode {
    Workspace,
    Installed,
    Dev,
}

impl Mode {
    fn name(&self) -> &str {
        match self {
            Self::Workspace => "workspace",
            Self::Installed => "installed",
            Self::Dev => "dev",
        }
    }
}

#[derive(Debug)]
struct Profile {
    mode: Mode,
    data: PathBuf,
    gui: Option<PathBuf>,
}

struct Discovery {
    profiles: Vec<Profile>,
    launch: Option<usize>,
    /// The user named a workspace, through `--workspace` or `QUANY_DATA_DIR`. A broken manifest is
    /// then a real error; during automatic probing it only disqualifies one candidate.
    explicit: bool,
}

fn not_running() -> Failure {
    Failure::new(
        "not_running",
        "QuanY is not running for the selected profile",
    )
}

fn timeout() -> Failure {
    Failure::new("timeout", "Timed out waiting for the QuanY bridge")
}

fn io_error(error: io::Error) -> Failure {
    Failure::new("io_error", error.to_string())
}

fn repo_root(cwd: &Path) -> Option<&Path> {
    cwd.ancestors().find(|path| {
        REPO_MARKERS.iter().all(|marker| {
            let marker = path.join(marker);
            if marker.file_name().is_some_and(|name| name == ".git") {
                marker.exists()
            } else {
                marker.is_file()
            }
        })
    })
}

fn gui_at(dir: &Path, cli: &Path) -> Option<PathBuf> {
    let gui = dir.join("QuanY.exe");
    (gui.is_file() && fs::canonicalize(&gui).ok().as_deref() != Some(cli)).then_some(gui)
}

fn profiles(
    workspace: Option<PathBuf>,
    dev: bool,
    cwd: &Path,
    cli: &Path,
    local: Option<PathBuf>,
) -> Discovery {
    let bin = cli.parent().expect("running executable has a directory");
    let parent = bin.parent();
    let repo = repo_root(cwd);
    let installed_layout = bin
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("bin"));
    let installed_gui = installed_layout
        .then(|| parent.and_then(|dir| gui_at(dir, cli)))
        .flatten();
    let beside_gui = (!installed_layout).then(|| gui_at(bin, cli)).flatten();
    let dev_gui = repo.and_then(|repo| {
        gui_at(&repo.join("target/debug"), cli)
            .or_else(|| gui_at(&repo.join("target/release"), cli))
    });
    if let Some(data) = workspace {
        let gui = installed_gui.or(beside_gui).or(dev_gui);
        return Discovery {
            profiles: vec![Profile {
                mode: Mode::Workspace,
                data,
                gui,
            }],
            launch: Some(0),
            explicit: true,
        };
    }

    let mut profiles = Vec::new();
    let dev_launch = repo
        .filter(|_| dev)
        .map(|repo| {
            let index = profiles.len();
            profiles.push(Profile {
                mode: Mode::Dev,
                data: repo.join(DEV_DATA_DIR).join("data"),
                gui: dev_gui,
            });
            index
        })
        .filter(|&index| profiles[index].gui.is_some());
    let installed_launch = local
        .map(|local| {
            let index = profiles.len();
            profiles.push(Profile {
                mode: Mode::Installed,
                data: local.join(APP_IDENTIFIER),
                gui: installed_gui,
            });
            index
        })
        .filter(|&index| profiles[index].gui.is_some());
    Discovery {
        profiles,
        launch: dev_launch.or(installed_launch),
        explicit: false,
    }
}

fn valid_hex(value: &str, size: usize) -> bool {
    value.len() == size && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// A manifest that cannot be trusted. While probing automatically this only rules out one
/// candidate — a profile left behind after its data directory was deleted must not stop the CLI
/// from finding the profile that *is* running. Naming a workspace explicitly is different:
/// the user asked for that one profile, so the failure is theirs to see.
fn stale_manifest(explicit: bool, failure: Failure) -> Result<Option<(File, Manifest)>, Failure> {
    if explicit {
        Err(failure)
    } else {
        Ok(None)
    }
}

fn connect(
    profile: &Profile,
    started: Instant,
    limit: Duration,
    explicit: bool,
) -> Result<Option<(File, Manifest)>, Failure> {
    let path = profile.data.join(MANIFEST);
    let mut bytes = Vec::new();
    match File::open(path) {
        Ok(file) => file.take(65537).read_to_end(&mut bytes).map_err(io_error)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error(error)),
    };
    if bytes.len() > 65536 {
        return stale_manifest(
            explicit,
            Failure::new("invalid_manifest", "The QuanY bridge manifest is too large"),
        );
    }
    let info: Manifest = match serde_json::from_slice(&bytes) {
        Ok(info) => info,
        Err(error) => {
            return stale_manifest(
                explicit,
                Failure::new("invalid_manifest", error.to_string()),
            )
        }
    };
    let same_dir = match (
        fs::canonicalize(&info.data_dir),
        fs::canonicalize(&profile.data),
    ) {
        (Ok(manifest), Ok(candidate)) => manifest == candidate,
        // A manifest whose workspace no longer exists is simply not the running editor: the
        // directory was removed, or the profile has never been created.
        (Err(error), _) | (_, Err(error)) if error.kind() == io::ErrorKind::NotFound => false,
        (Err(error), _) | (_, Err(error)) => return Err(io_error(error)),
    };
    if (!explicit && info.mode != profile.mode.name()) || !same_dir {
        return Ok(None);
    }
    if !info
        .pipe
        .strip_prefix(PIPE_PREFIX)
        .is_some_and(|suffix| valid_hex(suffix, 16))
        || !valid_hex(&info.token, 64)
    {
        return stale_manifest(
            explicit,
            Failure::new(
                "invalid_manifest",
                "Invalid QuanY bridge pipe name or token",
            ),
        );
    }
    let mut backoff = PIPE_BUSY_BACKOFF;
    loop {
        match OpenOptions::new().read(true).write(true).open(&info.pipe) {
            Ok(pipe) if info.protocol_version == VERSION => return Ok(Some((pipe, info))),
            Ok(_) => {
                return Err(Failure::new(
                    "protocol_mismatch",
                    "QuanY and the CLI use different bridge versions",
                ))
            }
            Err(error) if error.raw_os_error() == Some(231) => {
                pause_for(started, limit, backoff)?;
                backoff = (backoff * 2).min(PIPE_BUSY_BACKOFF_MAX);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error(error)),
        }
    }
}

fn pause(started: Instant, limit: Duration) -> Result<(), Failure> {
    pause_for(started, limit, BACKOFF)
}

fn pause_for(started: Instant, limit: Duration, duration: Duration) -> Result<(), Failure> {
    let remaining = limit.saturating_sub(started.elapsed());
    if remaining.is_zero() {
        return Err(timeout());
    }
    thread::sleep(remaining.min(duration));
    Ok(())
}

fn send(pipe: File, info: Manifest, command: AgentCommand) -> Result<Value, Failure> {
    let request = Request {
        token: info.token,
        command,
    };
    let bytes = serde_json::to_vec(&request)
        .map_err(|error| Failure::new("invalid_request", error.to_string()))?;
    if bytes.len() >= FRAME_LIMIT {
        return Err(Failure::new(
            "invalid_request",
            "Request exceeds the bridge frame limit",
        ));
    }
    let mut pipe = pipe;
    pipe.write_all(&bytes).map_err(io_error)?;
    pipe.write_all(b"\n").map_err(io_error)?;
    let mut response = Vec::new();
    BufReader::new(pipe)
        .take(FRAME_LIMIT as u64 + 1)
        .read_until(b'\n', &mut response)
        .map_err(io_error)?;
    if response.len() > FRAME_LIMIT || response.last() != Some(&b'\n') {
        return Err(Failure::new(
            "invalid_response",
            "Expected a bounded newline-terminated bridge response",
        ));
    }
    match serde_json::from_slice(&response)
        .map_err(|error| Failure::new("invalid_response", error.to_string()))?
    {
        Response::Ok { result } => Ok(result),
        Response::Err { error } => Err(error),
    }
}

/// Resolve every profile the CLI could talk to, together with the deadline clock.
fn discover(workspace: Option<PathBuf>, dev: bool) -> Result<(Instant, Discovery), Failure> {
    let started = Instant::now();
    let workspace = workspace
        .or_else(|| env::var_os("QUANY_DATA_DIR").map(PathBuf::from))
        .map(std::path::absolute)
        .transpose()
        .map_err(io_error)?;
    if workspace.as_deref().is_some_and(is_unc_path) {
        return Err(Failure::new(
            "invalid_request",
            "Workspace path must not use a UNC or device namespace",
        ));
    }
    let cli = fs::canonicalize(env::current_exe().map_err(io_error)?).map_err(io_error)?;
    let cwd = env::current_dir().map_err(io_error)?;
    let discovery = profiles(
        workspace,
        dev || env::var_os("QUANY_ENV").as_deref() == Some(OsStr::new("dev")),
        &cwd,
        &cli,
        env::var_os("LOCALAPPDATA").map(PathBuf::from),
    );
    Ok((started, discovery))
}

/// Connect to the first running profile. `Ok(None)` means nothing is listening.
fn open(
    discovery: &Discovery,
    started: Instant,
    limit: Duration,
) -> Result<Option<(File, Manifest)>, Failure> {
    for profile in &discovery.profiles {
        if let Some(found) = connect(profile, started, limit, discovery.explicit)? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

pub fn request(
    workspace: Option<PathBuf>,
    dev: bool,
    limit: Duration,
    command: AgentCommand,
) -> Result<Value, Failure> {
    let (started, discovery) = discover(workspace, dev)?;
    if let Some((pipe, manifest)) = open(&discovery, started, limit)? {
        return send(pipe, manifest, command);
    }
    if !matches!(
        command,
        AgentCommand::Open { .. } | AgentCommand::Draft { .. }
    ) {
        return Err(not_running());
    }
    let profile = discovery
        .launch
        .map(|index| &discovery.profiles[index])
        .ok_or_else(not_running)?;
    let exe = profile
        .gui
        .as_ref()
        .ok_or_else(|| Failure::new("not_running", "QuanY.exe was not found beside the CLI"))?;
    fs::create_dir_all(&profile.data).map_err(io_error)?;
    let gate = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(profile.data.join("agent-launch.lock"))
        .map_err(io_error)?;
    loop {
        match gate.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) => pause(started, limit)?,
            Err(fs::TryLockError::Error(error)) => return Err(io_error(error)),
        }
    }
    if let Some((pipe, manifest)) = open(&discovery, started, limit)? {
        drop(gate);
        return send(pipe, manifest, command);
    }
    launch_gui(profile, exe)?;
    loop {
        if let Some((pipe, manifest)) = open(&discovery, started, limit)? {
            drop(gate);
            return send(pipe, manifest, command);
        }
        pause(started, limit)?;
    }
}

/// Run [`request`] on a worker thread and enforce `limit` across both connection discovery and
/// the request/response pipe I/O, so a hung bridge can never block CLI or MCP callers forever.
pub fn request_bounded(
    workspace: Option<PathBuf>,
    dev: bool,
    limit: Duration,
    command: AgentCommand,
) -> Result<Value, Failure> {
    let permit = reserve_bounded_worker()?;
    let (send, receive) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("quany-request".into())
        .spawn(move || {
            let _permit = permit;
            let _ = send.send(request(workspace, dev, limit, command));
        })
        .map_err(io_error)?;
    receive.recv_timeout(limit).map_err(|error| match error {
        mpsc::RecvTimeoutError::Timeout => Failure::new("timeout", "Timed out waiting for QuanY"),
        mpsc::RecvTimeoutError::Disconnected => {
            Failure::new("io_error", "QuanY request worker stopped")
        }
    })?
}

struct BoundedWorkerPermit;

impl Drop for BoundedWorkerPermit {
    fn drop(&mut self) {
        BOUNDED_WORKERS.fetch_sub(1, Ordering::AcqRel);
    }
}

fn reserve_bounded_worker() -> Result<BoundedWorkerPermit, Failure> {
    let mut active = BOUNDED_WORKERS.load(Ordering::Acquire);
    loop {
        if active >= MAX_BOUNDED_WORKERS {
            return Err(Failure::new(
                "busy",
                "Too many timed-out QuanY requests are still completing",
            ));
        }
        match BOUNDED_WORKERS.compare_exchange_weak(
            active,
            active + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return Ok(BoundedWorkerPermit),
            Err(current) => active = current,
        }
    }
}

/// A live event stream. Unlike [`request`], subscribing never starts the GUI: a watcher has
/// nothing to show until the editor is already running, so an offline profile is an error.
pub struct Subscription {
    reader: BufReader<File>,
}

pub fn subscribe(
    workspace: Option<PathBuf>,
    dev: bool,
    limit: Duration,
    topics: Vec<EventTopic>,
) -> Result<Subscription, Failure> {
    let (started, discovery) = discover(workspace, dev)?;
    let (pipe, info) = open(&discovery, started, limit)?.ok_or_else(not_running)?;
    let bytes = serde_json::to_vec(&Request {
        token: info.token,
        command: AgentCommand::Subscribe { topics },
    })
    .map_err(|error| Failure::new("invalid_request", error.to_string()))?;
    if bytes.len() >= FRAME_LIMIT {
        return Err(Failure::new(
            "invalid_request",
            "Request exceeds the bridge frame limit",
        ));
    }
    // A named pipe blocks once its buffer fills, and a peer that never drains it would hang this
    // call forever. Handshake writes therefore go through a worker so the deadline can be enforced.
    let (send, receive) = mpsc::sync_channel(1);
    let mut writer = pipe.try_clone().map_err(io_error)?;
    thread::Builder::new()
        .name("quany-subscribe".into())
        .spawn(move || {
            let written = writer
                .write_all(&bytes)
                .and_then(|()| writer.write_all(b"\n"))
                .and_then(|()| writer.flush());
            let _ = send.send(written);
        })
        .map_err(io_error)?;
    receive
        .recv_timeout(limit)
        .map_err(|error| match error {
            mpsc::RecvTimeoutError::Timeout => timeout(),
            mpsc::RecvTimeoutError::Disconnected => {
                Failure::new("io_error", "The subscribe worker stopped")
            }
        })?
        .map_err(io_error)?;
    Ok(Subscription {
        reader: BufReader::new(pipe),
    })
}
impl Subscription {
    /// Block until the next event arrives. `Ok(None)` means the editor closed the stream.
    pub fn next_event(&mut self) -> Result<Option<BridgeEvent>, Failure> {
        let mut line = Vec::new();
        let read = self
            .reader
            .by_ref()
            .take(FRAME_LIMIT as u64 + 1)
            .read_until(b'\n', &mut line)
            .map_err(io_error)?;
        if read == 0 {
            return Ok(None);
        }
        if line.len() > FRAME_LIMIT || line.last() != Some(&b'\n') {
            return Err(Failure::new(
                "invalid_response",
                "Expected a bounded newline-terminated bridge event",
            ));
        }
        match serde_json::from_slice::<BridgeEvent>(&line) {
            Ok(event) => Ok(Some(event)),
            // A refused upgrade arrives as an ordinary error frame, e.g. too_many_subscribers.
            Err(_) => match serde_json::from_slice::<Response>(&line) {
                Ok(Response::Err { error }) => Err(error),
                _ => Err(Failure::new(
                    "invalid_response",
                    "Unexpected bridge frame on the event stream",
                )),
            },
        }
    }
}

fn launch_gui(profile: &Profile, exe: &Path) -> Result<(), Failure> {
    // Launch the GUI executable directly with NUL stdio handles and detached console flags so we
    // never inherit the caller's stdout/stderr pipes and never spawn `powershell.exe`.
    let mut launcher = Command::new(exe);
    launcher
        .args(build_launch_args(
            (profile.mode == Mode::Workspace).then_some(profile.data.as_path()),
        ))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    match profile.mode {
        // The workspace already travels in `--workspace`; a separate variable was never read.
        Mode::Workspace => (),
        Mode::Dev => {
            launcher.env("QUANY_ENV", "dev");
        }
        Mode::Installed => {
            launcher.env_remove("QUANY_ENV");
        }
    }
    launcher.spawn().map_err(|error| {
        Failure::new("not_running", format!("Could not launch QuanY ({error})"))
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_workspace_excludes_every_implicit_profile() {
        let cli = Path::new(r"C:\install\bin\quany.exe");
        let workspace = PathBuf::from(r"C:\隔离");
        let local = PathBuf::from(r"C:\LocalAppData");
        let discovery = profiles(
            Some(workspace.clone()),
            true,
            Path::new(r"C:\"),
            cli,
            Some(local.clone()),
        );
        assert_eq!(discovery.profiles.len(), 1);
        assert_eq!(discovery.profiles[0].mode, Mode::Workspace);
        assert_eq!(discovery.profiles[0].data, workspace);

        let discovery = profiles(None, true, Path::new(r"C:\"), cli, Some(local.clone()));
        let locations: Vec<_> = discovery
            .profiles
            .into_iter()
            .map(|profile| (profile.mode, profile.data))
            .collect();
        assert_eq!(locations, [(Mode::Installed, local.join(INSTALLED_ID))]);
    }

    #[test]
    fn launch_args_carry_workspace_verbatim_without_shell_escaping() {
        assert_eq!(
            build_launch_args(Some(Path::new(r"C:\ws\"))),
            vec!["--background", "--workspace", r"C:\ws\"]
        );
        assert_eq!(
            build_launch_args(Some(Path::new(r"C:\notes\c++"))),
            vec!["--background", "--workspace", r"C:\notes\c++"]
        );
        assert_eq!(build_launch_args(None), vec!["--background"]);
    }

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(tag: &str) -> Self {
            static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path =
                env::temp_dir().join(format!("quany-cli-test-{tag}-{}-{seq}", std::process::id()));
            fs::create_dir_all(&path).expect("create test dir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn dev_mode_precedes_installed_when_inside_repo() {
        let repo = TestDir::new("dev-precedence");
        fs::create_dir(repo.path().join(".git")).expect(".git");
        fs::write(repo.path().join("Cargo.toml"), "").expect("Cargo.toml");
        fs::write(repo.path().join("tauri.conf.json"), "{}").expect("tauri.conf.json");
        fs::create_dir_all(repo.path().join("ui")).expect("ui");
        fs::write(repo.path().join("ui/index.html"), "").expect("ui/index.html");

        let cli = Path::new(r"C:\install\bin\quany.exe");
        let local = PathBuf::from(r"C:\LocalAppData");
        let discovery = profiles(None, true, repo.path(), cli, Some(local));
        assert_eq!(discovery.profiles[0].mode, Mode::Dev);
        assert_eq!(
            discovery.profiles[0].data,
            repo.path().join(".quany-dev/data")
        );
        assert!(discovery.profiles[1..]
            .iter()
            .all(|profile| profile.mode != Mode::Dev));
    }

    #[test]
    fn explicit_workspace_matches_manifest_regardless_of_instance_mode() {
        let dir = TestDir::new("explicit-ws");
        let canon = fs::canonicalize(dir.path()).expect("canonicalize");
        for mode in ["installed", "dev", "workspace"] {
            let manifest = Manifest {
                protocol_version: VERSION,
                app_version: "3.0.0".into(),
                pid: 1,
                mode: mode.into(),
                data_dir: canon.clone(),
                pipe: format!("{PIPE_PREFIX}0123456789abcdef"),
                token: "a".repeat(64),
            };
            fs::write(
                dir.path().join(MANIFEST),
                serde_json::to_vec(&manifest).expect("serialize"),
            )
            .expect("write manifest");
            let profile = Profile {
                mode: Mode::Workspace,
                data: dir.path().to_path_buf(),
                gui: None,
            };
            // Should pass the mode/data_dir check and reach pipe open (which returns NotFound -> Ok(None)).
            let result = connect(&profile, Instant::now(), Duration::from_millis(50), true);
            assert!(
                result.is_ok(),
                "explicit workspace should accept mode={mode}: {result:?}"
            );
        }
    }
}
