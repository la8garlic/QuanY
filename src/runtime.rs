use crate::language::tr;
use quany_protocol::{APP_IDENTIFIER, DEV_APP_IDENTIFIER, DEV_DATA_DIR, REPO_MARKERS};
use serde::{Deserialize, Serialize};
use std::{
    env,
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
};
use tauri::{utils::config::BundleType, AppHandle, Manager, State, WebviewWindow};

#[cfg(test)]
const INSTALLED_ID: &str = APP_IDENTIFIER;
#[cfg(test)]
const DEV_ID: &str = DEV_APP_IDENTIFIER;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeMode {
    Workspace(PathBuf),
    Dev,
    Installed,
}

impl RuntimeMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Workspace(_) => "workspace",
            Self::Dev => "dev",
            Self::Installed => "installed",
        }
    }

    fn resolve(
        workspace: Option<PathBuf>,
        identifier: &str,
        debug: bool,
        environment: Option<&OsStr>,
        bundle: Option<BundleType>,
    ) -> Self {
        if let Some(path) = workspace {
            Self::Workspace(path)
        } else if debug
            || identifier == DEV_APP_IDENTIFIER
            || environment == Some(OsStr::new("dev"))
        {
            Self::Dev
        } else if bundle == Some(BundleType::Nsis) {
            Self::Installed
        } else {
            // A bare release executable that is neither installed nor built as dev data: treat it
            // as a development run so it never writes the installed data directory or registry.
            Self::Dev
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct RuntimeCapabilities {
    pub autostart: bool,
    pub file_association: bool,
    pub in_app_update: bool,
}

#[derive(Clone)]
pub struct RuntimeProfile {
    pub mode: RuntimeMode,
    pub identifier: String,
    pub data_dir: PathBuf,
    pub webview_dir: PathBuf,
    pub default_folder: PathBuf,
    pub capabilities: RuntimeCapabilities,
}

#[derive(Deserialize, Serialize)]
pub struct RuntimeInfo {
    mode: String,
    version: String,
    data_dir: PathBuf,
    default_folder: PathBuf,
    capabilities: RuntimeCapabilities,
}

impl RuntimeProfile {
    pub fn resolve(workspace: Option<PathBuf>, identifier: &str, cwd: &Path) -> io::Result<Self> {
        let mode = RuntimeMode::resolve(
            workspace,
            identifier,
            cfg!(debug_assertions),
            env::var_os("QUANY_ENV").as_deref(),
            tauri::utils::platform::bundle_type(),
        );
        Self::from_mode(mode, cwd, env::current_exe, || {
            let local = env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .ok_or_else(|| io::Error::other("LOCALAPPDATA is not set / 未设置 LOCALAPPDATA"))?;
            let documents = dirs::document_dir()
                .ok_or_else(|| io::Error::other("Could not find Documents / 找不到文档目录"))?;
            Ok((local, documents))
        })
    }

    fn from_mode(
        mode: RuntimeMode,
        cwd: &Path,
        executable: impl FnOnce() -> io::Result<PathBuf>,
        installed_paths: impl FnOnce() -> io::Result<(PathBuf, PathBuf)>,
    ) -> io::Result<Self> {
        let (identifier, data_dir, default_folder) = match &mode {
            RuntimeMode::Workspace(dir) => (
                format!("{APP_IDENTIFIER}.workspace"),
                dir.clone(),
                dir.join("文本"),
            ),
            RuntimeMode::Dev => {
                let exe = executable()?;
                let exe_dir = exe.parent().expect("executable has a parent directory");
                let data_dir = cwd
                    .ancestors()
                    .chain(exe_dir.ancestors())
                    .find(|path| {
                        REPO_MARKERS.iter().all(|marker| {
                            let marker = path.join(marker);
                            if marker.file_name().is_some_and(|name| name == ".git") {
                                marker.exists()
                            } else {
                                marker.is_file()
                            }
                        })
                    })
                    .map_or_else(
                        || exe_dir.join("QuanY-DevData"),
                        |repo| repo.join(DEV_DATA_DIR).join("data"),
                    );
                (
                    DEV_APP_IDENTIFIER.into(),
                    data_dir.clone(),
                    data_dir.join("drafts"),
                )
            }
            RuntimeMode::Installed => {
                let (local, documents) = installed_paths()?;
                (
                    APP_IDENTIFIER.into(),
                    local.join(APP_IDENTIFIER),
                    documents.join("泉涌"),
                )
            }
        };
        let installed = mode == RuntimeMode::Installed;
        // WebView2 appends EBWebView to the supplied user data directory.
        let webview_dir = if installed {
            data_dir.clone()
        } else {
            data_dir.join("webview")
        };
        Ok(Self {
            mode,
            identifier,
            data_dir,
            webview_dir,
            default_folder,
            // Autostart, file association and in-app updates all need a real per-user install;
            // development and workspace runs get none of them.
            capabilities: RuntimeCapabilities {
                autostart: installed,
                file_association: installed,
                in_app_update: installed,
            },
        })
    }

    pub fn prepare_directories(&self) -> io::Result<()> {
        if self.mode == RuntimeMode::Installed {
            return fs::create_dir_all(&self.data_dir);
        }
        for dir in [&self.data_dir, &self.webview_dir, &self.default_folder] {
            fs::create_dir_all(dir)?;
        }
        Ok(())
    }

    pub fn title(&self, name: &str) -> String {
        match self.mode {
            RuntimeMode::Dev => format!("[DEV] {name}"),
            RuntimeMode::Workspace(_) => format!("{name} · {}", tr("独立稿本", "Workspace")),
            RuntimeMode::Installed => name.into(),
        }
    }
}

#[tauri::command]
pub async fn runtime_info(
    app: AppHandle,
    window: WebviewWindow,
    profile: State<'_, RuntimeProfile>,
) -> Result<RuntimeInfo, String> {
    crate::windows::require_app_window(&window)?;
    let profile = profile.inner().clone();
    let default_folder = crate::events::emit::with_library(app, |_, _, session| {
        crate::storage::pref(&session.db, "default_folder")
    })
    .await?;
    Ok(RuntimeInfo {
        mode: profile.mode.as_str().into(),
        version: window.package_info().version.to_string(),
        data_dir: profile.data_dir,
        default_folder,
        capabilities: profile.capabilities,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(mode: RuntimeMode, cwd: &Path, exe_dir: &Path) -> io::Result<RuntimeProfile> {
        RuntimeProfile::from_mode(
            mode,
            cwd,
            || Ok(exe_dir.join("QuanY.exe")),
            || Ok((cwd.join("LocalAppData"), cwd.join("Documents"))),
        )
    }

    fn assert_paths(profile: &RuntimeProfile, data: PathBuf, webview: PathBuf, drafts: PathBuf) {
        assert_eq!(profile.data_dir, data);
        assert_eq!(profile.webview_dir, webview);
        assert_eq!(profile.default_folder, drafts);
    }

    /// Autostart, file association and in-app updates are only offered by a real installation:
    /// every other mode reports all three as unavailable.
    fn assert_capabilities(profile: &RuntimeProfile, installed: bool) {
        assert_eq!(
            profile.capabilities,
            RuntimeCapabilities {
                autostart: installed,
                file_association: installed,
                in_app_update: installed,
            }
        );
    }

    #[test]
    fn workspace_takes_precedence_over_debug_dev_and_nsis() {
        let workspace = PathBuf::from(r"C:\稿本");
        assert_eq!(
            RuntimeMode::resolve(
                Some(workspace.clone()),
                DEV_ID,
                true,
                Some(OsStr::new("dev")),
                Some(BundleType::Nsis),
            ),
            RuntimeMode::Workspace(workspace)
        );
    }

    #[test]
    fn each_dev_marker_takes_precedence_over_nsis() {
        for (identifier, debug, environment) in [
            (INSTALLED_ID, true, None),
            (DEV_ID, false, None),
            (INSTALLED_ID, false, Some(OsStr::new("dev"))),
        ] {
            assert_eq!(
                RuntimeMode::resolve(None, identifier, debug, environment, Some(BundleType::Nsis)),
                RuntimeMode::Dev
            );
        }
    }

    #[test]
    fn release_uses_installed_only_for_nsis() {
        for (bundle, mode) in [
            (Some(BundleType::Nsis), RuntimeMode::Installed),
            (Some(BundleType::Msi), RuntimeMode::Dev),
            (None, RuntimeMode::Dev),
        ] {
            assert_eq!(
                RuntimeMode::resolve(
                    None,
                    INSTALLED_ID,
                    false,
                    Some(OsStr::new("production")),
                    bundle
                ),
                mode
            );
        }
    }

    #[test]
    fn workspace_paths_and_capabilities() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("独立稿本");
        let profile = profile(
            RuntimeMode::Workspace(workspace.clone()),
            root.path(),
            root.path(),
        )?;
        assert_paths(
            &profile,
            workspace.clone(),
            workspace.join("webview"),
            workspace.join("文本"),
        );
        assert_capabilities(&profile, false);
        Ok(())
    }

    #[test]
    fn dev_uses_checkout_root_or_executable_directory() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let checkout = root.path().join("checkout");
        fs::create_dir_all(checkout.join("ui"))?;
        for marker in [".git", "Cargo.toml", "tauri.conf.json", "ui/index.html"] {
            fs::write(checkout.join(marker), "")?;
        }
        let exe = root.path().join("outside");
        for (cwd, exe_dir, data) in [
            (
                checkout.join("ui"),
                exe.clone(),
                checkout.join(r".quany-dev\data"),
            ),
            (
                exe.clone(),
                checkout.join("target"),
                checkout.join(r".quany-dev\data"),
            ),
            (exe.clone(), exe.clone(), exe.join("QuanY-DevData")),
        ] {
            let profile = profile(RuntimeMode::Dev, &cwd, &exe_dir)?;
            assert_eq!(profile.identifier, DEV_ID);
            assert_paths(
                &profile,
                data.clone(),
                data.join("webview"),
                data.join("drafts"),
            );
            assert_capabilities(&profile, false);
        }
        Ok(())
    }

    #[test]
    fn installed_paths_and_capabilities() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let profile = profile(RuntimeMode::Installed, root.path(), root.path())?;
        let data = root.path().join("LocalAppData").join(INSTALLED_ID);
        assert_eq!(profile.identifier, INSTALLED_ID);
        assert_paths(
            &profile,
            data.clone(),
            data,
            root.path().join("Documents").join("泉涌"),
        );
        assert_capabilities(&profile, true);
        Ok(())
    }
}
