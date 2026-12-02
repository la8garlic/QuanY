use crate::language::tr;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    env,
    ffi::OsStr,
    fs, io,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};
use tauri::{utils::config::BundleType, Manager, State, WebviewWindow};

const INSTALLED_ID: &str = "cn.quany.writer";
const DEV_ID: &str = "cn.quany.writer.dev";
const LEGACY_ID: &str = "cn.jianji.writer";

#[derive(Debug, PartialEq, Eq)]
pub enum RuntimeMode {
    Workspace(PathBuf),
    Dev,
    Installed,
    Portable,
}

impl RuntimeMode {
    fn resolve(
        workspace: Option<PathBuf>,
        identifier: &str,
        debug: bool,
        environment: Option<&OsStr>,
        bundle: Option<BundleType>,
    ) -> Self {
        if let Some(path) = workspace {
            Self::Workspace(path)
        } else if debug || identifier == DEV_ID || environment == Some(OsStr::new("dev")) {
            Self::Dev
        } else if bundle == Some(BundleType::Nsis) {
            Self::Installed
        } else {
            Self::Portable
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct RuntimeCapabilities {
    pub autostart: bool,
    pub file_association: bool,
    pub in_app_update: bool,
}

pub struct RuntimeProfile {
    pub mode: RuntimeMode,
    pub identifier: String,
    pub data_dir: PathBuf,
    pub webview_dir: PathBuf,
    pub default_folder: PathBuf,
    pub capabilities: RuntimeCapabilities,
}

#[derive(Serialize)]
pub struct RuntimeInfo {
    mode: &'static str,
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
                format!("{INSTALLED_ID}.workspace"),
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
                        path.join(".git").exists()
                            && path.join("Cargo.toml").is_file()
                            && path.join("tauri.conf.json").is_file()
                            && path.join("ui/index.html").is_file()
                    })
                    .map_or_else(
                        || exe_dir.join("QuanY-DevData"),
                        |repo| repo.join(".quany-dev").join("data"),
                    );
                (DEV_ID.into(), data_dir.clone(), data_dir.join("drafts"))
            }
            RuntimeMode::Installed => {
                let (local, documents) = installed_paths()?;
                (
                    INSTALLED_ID.into(),
                    local.join(INSTALLED_ID),
                    documents.join("泉涌"),
                )
            }
            RuntimeMode::Portable => {
                let exe = executable()?;
                let exe_dir =
                    dunce::canonicalize(exe.parent().expect("executable has a parent directory"))?;
                let path_bytes: Vec<u8> = exe_dir
                    .as_os_str()
                    .encode_wide()
                    .flat_map(u16::to_le_bytes)
                    .collect();
                let digest = Sha256::digest(path_bytes);
                let hash = u64::from_be_bytes(digest[..8].try_into().expect("eight digest bytes"));
                let data_dir = exe_dir.join("QuanY-Data");
                (
                    format!("{INSTALLED_ID}.portable.{hash:016x}"),
                    data_dir.clone(),
                    data_dir.join("drafts"),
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
            capabilities: RuntimeCapabilities {
                autostart: installed,
                file_association: installed,
                in_app_update: installed,
            },
        })
    }

    pub fn prepare_directories(&self) -> io::Result<()> {
        if self.mode == RuntimeMode::Installed {
            migrate_legacy_profile(&self.data_dir)?;
            return fs::create_dir_all(&self.data_dir);
        }
        for dir in [&self.data_dir, &self.webview_dir, &self.default_folder] {
            if self.mode == RuntimeMode::Portable {
                fs::create_dir_all(dir)
                    .and_then(|()| tempfile::tempfile_in(dir).map(drop))
                    .map_err(|error| io::Error::new(error.kind(), format!(
                        "QuanY Portable cannot write to {}. Move QuanY to a writable folder or use --workspace.\n便携版无法写入该目录。请将泉涌移到可写目录，或使用 --workspace。\n{error}",
                        dir.display()
                    )))?;
            } else {
                fs::create_dir_all(dir)?;
            }
        }
        Ok(())
    }

    pub fn title(&self, name: &str) -> String {
        match self.mode {
            RuntimeMode::Dev => format!("[DEV] {name}"),
            RuntimeMode::Workspace(_) => format!("{name} · {}", tr("独立稿本", "Workspace")),
            RuntimeMode::Installed | RuntimeMode::Portable => name.into(),
        }
    }
}

fn migrate_legacy_profile(target: &Path) -> io::Result<()> {
    let legacy = target.with_file_name(LEGACY_ID);
    if !legacy.try_exists()? || target.join("notes.sqlite3").try_exists()? {
        return Ok(());
    }
    if target.try_exists()? {
        // Windows cannot rename over a directory. Only remove an empty placeholder.
        fs::remove_dir(target).map_err(|error| io::Error::new(error.kind(), format!(
            "Could not clear the empty migration destination {}. Keep both profiles and check this directory.\n无法清理迁移目标目录。请保留两个稿本并检查该目录。\n{error}",
            target.display()
        )))?;
    }
    fs::rename(&legacy, target).map_err(|error| io::Error::new(error.kind(), format!(
        "Could not move the old QuanY profile {}. Save and quit the old version from its tray menu, then retry.\n无法迁移旧版泉涌稿本。请在旧版托盘菜单中保存并退出，再重试。\n{error}",
        legacy.display()
    )))
}

#[tauri::command]
pub fn runtime_info(
    window: WebviewWindow,
    profile: State<'_, RuntimeProfile>,
) -> Result<RuntimeInfo, String> {
    if window.label() != "main" {
        return Err(tr(
            "仅可从主窗口查看运行形态。",
            "Runtime information is only available in the main window.",
        )
        .into());
    }
    Ok(RuntimeInfo {
        mode: match profile.mode {
            RuntimeMode::Workspace(_) => "workspace",
            RuntimeMode::Dev => "dev",
            RuntimeMode::Installed => "installed",
            RuntimeMode::Portable => "portable",
        },
        version: window.package_info().version.to_string(),
        data_dir: profile.data_dir.clone(),
        default_folder: profile.default_folder.clone(),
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

    fn assert_capabilities(profile: &RuntimeProfile, enabled: bool) {
        assert_eq!(
            profile.capabilities,
            RuntimeCapabilities {
                autostart: enabled,
                file_association: enabled,
                in_app_update: enabled,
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
            (Some(BundleType::Msi), RuntimeMode::Portable),
            (None, RuntimeMode::Portable),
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

    #[test]
    fn portable_paths_and_identifier_follow_canonical_executable_directory() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let first_dir = root.path().join("first");
        let second_dir = root.path().join("second");
        fs::create_dir(&first_dir)?;
        fs::create_dir(&second_dir)?;
        let first = profile(RuntimeMode::Portable, root.path(), &first_dir)?;
        let alias = profile(
            RuntimeMode::Portable,
            &second_dir,
            &second_dir.join(r"..\first"),
        )?;
        let second = profile(RuntimeMode::Portable, root.path(), &second_dir)?;
        assert!(first.identifier.starts_with("cn.quany.writer.portable."));
        assert_eq!(first.identifier, alias.identifier);
        assert_ne!(first.identifier, second.identifier);
        let data = dunce::canonicalize(&first_dir)?.join("QuanY-Data");
        assert_paths(
            &first,
            data.clone(),
            data.join("webview"),
            data.join("drafts"),
        );
        assert_capabilities(&first, false);
        Ok(())
    }
}
