#![windows_subsystem = "windows"]

mod archive;
mod association;
mod chunks;
mod commands;
mod files;
mod folders;
mod language;
mod launch;
mod memos;
mod runtime;
mod standby;
mod storage;
mod text;
mod tracking;
mod updater;

use launch::{Launch, OpenQueue};
use runtime::{RuntimeMode, RuntimeProfile};
use std::{env, error::Error, path::Path, sync::Mutex};
use tauri::{
    utils::config::{AppDirectoriesOverride, AppDirectoryOverrides},
    Manager, WebviewWindowBuilder,
};

fn open_library(profile: &RuntimeProfile) -> Result<storage::Library, Box<dyn Error>> {
    profile.prepare_directories()?;
    let mut library = storage::Library::open(&profile.data_dir, &profile.default_folder)?;
    let db = library.db.get_mut().expect("稿本锁损坏");
    match profile.mode {
        RuntimeMode::Installed => files::upgrade_default_folder(
            db,
            profile
                .default_folder
                .parent()
                .expect("default folder is in Documents"),
        )?,
        RuntimeMode::Portable => storage::relocate_portable_paths(db, &profile.data_dir)?,
        RuntimeMode::Dev | RuntimeMode::Workspace(_) => {}
    }
    Ok(library)
}

fn main() {
    let cwd = env::current_dir().unwrap_or_else(|e| startup_error(&e));
    let launch = Launch::parse(env::args_os().skip(1), &cwd).unwrap_or_else(|e| startup_error(&e));
    let mut context = tauri::generate_context!();
    let profile = RuntimeProfile::resolve(launch.workspace, &context.config().identifier, &cwd)
        .unwrap_or_else(|e| startup_error(&e));
    // single-instance 2.5.5 derives the Windows mutex and forwarding window from app.config().identifier.
    context
        .config_mut()
        .identifier
        .clone_from(&profile.identifier);
    context.config_mut().app.app_directories_override =
        Some(if profile.mode == RuntimeMode::Installed {
            AppDirectoriesOverride::Directories(AppDirectoryOverrides {
                local_data: Some(profile.data_dir.clone()),
                ..Default::default()
            })
        } else {
            AppDirectoriesOverride::Root(profile.data_dir.clone())
        });
    let single_instance = !matches!(profile.mode, RuntimeMode::Workspace(_));
    let visible = !launch.background || !launch.files.is_empty();
    let mut builder = tauri::Builder::default()
        // 所有编辑窗口在页面加载时统一关闭 WebView2 的浏览器右键菜单。
        .append_invoke_initialization_script(
            "\n;window.addEventListener('contextmenu', event => event.preventDefault(), true);",
        )
        .manage(OpenQueue(Mutex::new(launch.files).into()))
        .manage(profile);
    if single_instance {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
            // The sender already validated the arguments. Resolve relative paths against its cwd.
            match Launch::parse(args.into_iter().skip(1).map(Into::into), Path::new(&cwd)) {
                Ok(request) if !request.files.is_empty() => {
                    app.state::<OpenQueue>()
                        .0
                        .lock()
                        .expect("open queue poisoned")
                        .extend(request.files);
                    standby::signal(app, "open-files");
                }
                Ok(request) if !request.background => standby::signal(app, "full"),
                Ok(_) => {}
                Err(error) => {
                    rfd::MessageDialog::new()
                        .set_title("QuanY")
                        .set_description(error.to_string())
                        .show();
                }
            }
        }));
    }
    let result = builder
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(move |app| {
            let profile = app.state::<RuntimeProfile>();
            let library =
                open_library(&profile).unwrap_or_else(|error| startup_error(error.as_ref()));
            app.manage(library);
            app.manage(memos::MemoWindows::default());
            app.manage(folders::WorkspaceWatch::default());
            app.manage(updater::PendingUpdate::default());
            if let Err(e) = standby::install(app) {
                startup_error(e.as_ref());
            }
            WebviewWindowBuilder::from_config(app, &app.config().app.windows[0])?
                .title(profile.title("泉涌"))
                .data_directory(profile.webview_dir.clone())
                .visible(visible)
                .build()?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            runtime::runtime_info,
            association::register_txt_handler,
            association::open_default_apps,
            launch::has_shell_files,
            launch::open_shell_files,
            archive::search_notes,
            archive::next_search,
            archive::reference_note,
            archive::revisions,
            archive::revision_text,
            archive::mark_version,
            memos::memo_list,
            memos::open_memo,
            memos::memo_read,
            memos::memo_write,
            memos::memo_delete,
            memos::exit_editor,
            commands::start,
            commands::set_details,
            commands::select_note,
            commands::create_note,
            commands::stage_note,
            commands::publish_note,
            commands::follow_note_path,
            commands::bookmark,
            commands::note_removal_target,
            commands::remove_note,
            commands::save_as,
            commands::open_text,
            folders::choose_workspace,
            folders::read_workspace,
            folders::wait_workspace_change,
            folders::close_workspace,
            folders::open_workspace_file,
            folders::workspace_file_id,
            commands::choose_folder,
            commands::set_folder,
            commands::open_location,
            standby::standby_settings,
            standby::set_language,
            standby::set_autostart,
            standby::bind_summon,
            standby::display_editor,
            updater::check_update,
            updater::download_update,
            updater::install_update,
            updater::open_releases
        ])
        .build(context);
    match result {
        Ok(app) => app.run(|_, _| {}),
        Err(error) => startup_error(&error),
    }
}

fn startup_error(error: &dyn Error) -> ! {
    rfd::MessageDialog::new()
        .set_title("QuanY could not start · 泉涌无法启动")
        .set_description(error.to_string())
        .set_level(rfd::MessageLevel::Error)
        .show();
    std::process::exit(1);
}
