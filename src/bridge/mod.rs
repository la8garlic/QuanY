//! The agent bridge: a named pipe that lets `quany` CLI invocations and other local processes
//! read and write documents in the running app.
//!
//! Three concerns, three modules:
//!
//! * this one — the lifecycle: derive an unpredictable pipe name for the data directory, mint a
//!   token, write the manifest, spawn the server thread, remove the manifest on shutdown;
//! * [`transport`] — frames: accept a connection, authenticate its first frame, then either answer
//!   one request or stream events until the client goes away;
//! * [`handlers`] — commands: resolve a target, flush the viewports that hold it, and commit the
//!   write inside one library transaction.
//!
//! Nothing in `handlers` knows about pipes, and nothing in `transport` knows about documents, so a
//! new agent command never touches the framing code and a change in framing never risks a write.
use crate::{error::Result, events::EventBus, runtime::RuntimeProfile};
use quany_protocol::{Manifest, MANIFEST, PIPE_PREFIX, VERSION};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use tauri::{AppHandle, Manager};

mod handlers;
mod transport;

use handlers::dispatch;
use transport::{listener, serve};

pub struct Bridge(PathBuf);

impl Bridge {
    pub fn start(app: &AppHandle, profile: &RuntimeProfile) -> Result<()> {
        let data_dir = dunce::canonicalize(&profile.data_dir)?;
        let pipe = pipe_name(&data_dir)?;
        let token = new_token()?;
        let manifest = Manifest {
            protocol_version: VERSION,
            app_version: app.package_info().version.to_string(),
            pid: std::process::id(),
            mode: profile.mode.as_str().into(),
            data_dir: data_dir.clone(),
            pipe: pipe.clone(),
            token: token.clone(),
        };
        let first = tauri::async_runtime::block_on(async { listener(&pipe, true) })?;
        let path = data_dir.join(MANIFEST);
        let mut info = tempfile::NamedTempFile::new_in(&data_dir)?;
        serde_json::to_writer(info.as_file_mut(), &manifest)?;
        info.as_file().sync_all()?;
        info.persist(&path)?;
        app.manage(Self(path));

        let handle = app.clone();
        let events = app.state::<EventBus>().inner().clone();
        tauri::async_runtime::spawn(async move {
            if let Err(error) = serve(pipe, token, first, events, move |command| {
                let app = handle.clone();
                let manifest = manifest.clone();
                async move { dispatch(&app, &manifest, command).await }
            })
            .await
            {
                eprintln!("QuanY agent bridge: {error}");
            }
        });
        Ok(())
    }

    pub fn shutdown(&self) {
        match fs::remove_file(&self.0) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => eprintln!("Could not remove the agent bridge manifest: {error}"),
        }
    }
}

/// A pipe name nobody can predict ahead of the app: the data directory only decides *which*
/// workspace the pipe belongs to, while a fresh nonce decides *when*.
///
/// A name derived from the data directory alone is a standing target — any local process can
/// create that pipe first and make every later `QuanY` start fail on `first_pipe_instance`.
/// Mixing in 16 random bytes removes the pre-emption, and the CLI still finds the pipe because
/// the real name is published in the manifest. The shape stays `{PIPE_PREFIX}{16 lowercase hex}`
/// so `connection.rs` keeps validating it without any change.
fn pipe_name(path: &Path) -> Result<String> {
    use std::os::windows::ffi::OsStrExt;
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).map_err(|error| io::Error::other(error.to_string()))?;
    let mut hash = Sha256::new();
    hash.update(nonce);
    for unit in path.as_os_str().encode_wide() {
        hash.update(unit.to_le_bytes());
    }
    let prefix = u64::from_be_bytes(hash.finalize()[..8].try_into().expect("eight digest bytes"));
    Ok(format!("{PIPE_PREFIX}{prefix:016x}"))
}

fn new_token() -> Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(bytes
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            use std::fmt::Write;
            write!(hex, "{byte:02x}").expect("a String can be written");
            hex
        }))
}

#[cfg(test)]
mod tests;
