#![windows_subsystem = "windows"]

mod archive;
mod association;
mod bridge;
mod chunks;
mod commands;
mod crash;
mod db;
mod document_watch;
mod error;
mod events;
mod files;
mod folders;
mod fonts;
mod format;
mod language;
mod launch;
mod legacy;
mod outline_parse;
mod patch;
mod runtime;
mod standby;
mod storage;
mod text;
mod themes;
mod tracking;
mod updater;
mod windows;

use launch::Launch;
use runtime::{RuntimeMode, RuntimeProfile};
use std::{env, error::Error, path::Path};
use tauri::{
    utils::config::{AppDirectoriesOverride, AppDirectoryOverrides},
    Manager,
};

fn main() {
    crash::install_panic_hook();
    let cwd = env::current_dir().unwrap_or_else(|error| startup_error(&error));
    let launch =
        Launch::parse(env::args_os().skip(1), &cwd).unwrap_or_else(|error| startup_error(&error));
    let mut context = tauri::generate_context!();
    let profile = RuntimeProfile::resolve(launch.workspace, &context.config().identifier, &cwd)
        .unwrap_or_else(|error| startup_error(&error));
    crash::set_log_dir(&profile.data_dir);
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
    let visible = !launch.background || !launch.paths.is_empty();

    let mut builder = tauri::Builder::default()
        .append_invoke_initialization_script(
            "\n;window.addEventListener('contextmenu', event => event.preventDefault(), true);",
        )
        .manage(profile)
        .manage(events::EventBus::new())
        .manage(events::StatusSlots::new());
    if single_instance {
        builder =
            builder.plugin(tauri_plugin_single_instance::init(
                |app, args, cwd| match Launch::parse(
                    args.into_iter().skip(1).map(Into::into),
                    Path::new(&cwd),
                ) {
                    Ok(request) if !request.paths.is_empty() => {
                        let app = app.clone();
                        tauri::async_runtime::spawn(async move {
                            if !wait_for_setup(&app).await {
                                eprintln!(
                                    "QuanY single-instance request ignored before setup finished"
                                );
                                return;
                            }
                            if let Err(error) = windows::open_paths(
                                &app,
                                request.paths,
                                windows::OpenOptions::default(),
                            )
                            .await
                            {
                                show_error(&error);
                            }
                        });
                    }
                    Ok(request) if !request.background => {
                        if setup_ready(app) {
                            standby::signal(app, "full");
                        } else {
                            let app = app.clone();
                            tauri::async_runtime::spawn(async move {
                                if wait_for_setup(&app).await {
                                    standby::signal(&app, "full");
                                } else {
                                    eprintln!(
                                    "QuanY single-instance summon ignored before setup finished"
                                );
                                }
                            });
                        }
                    }
                    Ok(_) => (),
                    Err(error) => show_error(&error.to_string()),
                },
            ));
    }
    let built = builder
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(move |app| {
            let profile = app.state::<RuntimeProfile>();
            profile.prepare_directories()?;
            let library = storage::Library::open(&profile.data_dir, &profile.default_folder)
                .unwrap_or_else(|error| startup_error(&error));
            app.manage(library);
            app.manage(folders::WorkspaceWatch::default());
            app.manage(updater::PendingUpdate::default());
            app.manage(windows::WindowManager::default());
            app.manage(windows::OutlineCache::default());
            app.manage(windows::lifecycle::Coordinator::default());
            document_watch::DocumentWatch::start(app.handle())
                .unwrap_or_else(|error| startup_error(&error));
            let restore = || -> error::Result<()> {
                standby::install(app)?;
                windows::restore(app.handle(), visible)?;
                Ok(())
            };
            if let Err(error) = restore() {
                startup_error(&error);
            }
            bridge::Bridge::start(app.handle(), &profile)
                .unwrap_or_else(|error| startup_error(&error));
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                if let Err(error) =
                    windows::open_paths(&handle, launch.paths, windows::OpenOptions::default())
                        .await
                {
                    show_error(&error);
                }
            });
            Ok(())
        })
        .on_window_event(windows::lifecycle::on_window_event)
        .invoke_handler(tauri::generate_handler![
            runtime::runtime_info,
            association::open_default_apps,
            association::get_default_app_status,
            association::apply_default_apps,
            standby::standby_settings,
            standby::set_autostart,
            standby::clear_legacy_autostart,
            association::repair_stale_associations,
            legacy::scan_legacy_installations,
            legacy::cleanup_legacy_installations,
            legacy::reveal_legacy_path,
            updater::check_update,
            updater::download_update,
            updater::install_update,
            updater::open_releases,
            commands::window_bootstrap,
            commands::window_first_frame,
            commands::list_windows,
            commands::list_documents,
            commands::read_document,
            commands::create_scratch,
            commands::activate_tab,
            commands::move_tab,
            commands::set_tab_read_only,
            commands::stage_document,
            commands::bookmark_tab,
            commands::publish_document,
            commands::reload_document_from_disk,
            commands::overwrite_document_to_disk,
            commands::rename_document_file,
            commands::convert_document_utf8,
            commands::follow_document_path,
            commands::adjacent_document,
            commands::delete_document_permanently,
            commands::open_document,
            commands::open_existing_document,
            commands::open_relative_document,
            commands::open_paths,
            commands::new_standalone_window,
            commands::focus_window_document,
            commands::classify_dropped_paths,
            commands::publish_named_draft,
            commands::set_workspace_folder,
            commands::create_file_in_folder,
            commands::create_directory_in_folder,
            commands::rename_workspace_path,
            commands::move_workspace_path,
            commands::delete_workspace_path,
            commands::open_workspace_document,
            commands::scan_folder,
            commands::wait_folder_change,
            commands::search_folder_contents,
            commands::cancel_folder_search,
            commands::replace_in_folder,
            commands::close_tab,
            commands::close_editor_window,
            commands::set_window_pinned,
            commands::summon_main,
            commands::summon_all_editors,
            commands::save_layout_snapshot,
            commands::list_layout_snapshots,
            commands::restore_layout_snapshot,
            commands::delete_layout_snapshot,
            commands::open_settings,
            commands::open_outline_window,
            commands::close_outline_window,
            commands::toggle_outline_window,
            commands::is_outline_window_open,
            commands::publish_outline,
            commands::get_cached_outline,
            commands::jump_window_line,
            commands::probe_tab_drop,
            commands::cancel_tab_drop,
            commands::detach_tab,
            commands::transfer_tab,
            commands::merge_all_windows,
            commands::reopen_last_closed,
            commands::acknowledge_window_flush,
            commands::report_window_crash,
            commands::log_window_error,
            commands::force_close_window,
            commands::request_app_exit,
            commands::request_force_exit,
            commands::record_recent_document,
            commands::list_prefs,
            commands::set_pref,
            commands::list_revisions,
            commands::read_revision,
            commands::create_revision,
            commands::update_revision_meta,
            commands::read_document_disk_body,
            commands::choose_folder,
            commands::choose_document_path,
            commands::open_data_dir,
            commands::open_document_location,
            commands::open_external_url,
            commands::read_document_asset,
            commands::save_document_image,
            commands::list_unused_assets,
            commands::delete_unused_assets,
            commands::export_html_file,
            commands::list_system_fonts,
            commands::list_themes,
            commands::open_themes_dir,
            commands::export_theme_template,
            commands::reload_themes,
            commands::list_external_status,
            commands::clear_external_status_slot,
            commands::list_external_pipes,
            commands::inspect_external_pipes,
            commands::open_pipes_config_dir,
            commands::create_pipes_template,
            commands::run_external_pipe,
            commands::mcp_setup_info,
        ])
        .build(context);
    match built {
        Ok(app) => app.run(|app, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                app.state::<bridge::Bridge>().shutdown();
            }
            if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
                let coordinator = app.state::<windows::lifecycle::Coordinator>();
                if !coordinator.exit_allowed() {
                    // This also covers the `code: None` request Windows sends when the last
                    // window is destroyed mid-drain: preventing it keeps the message loop alive
                    // until every WebView2 controller has been released.
                    api.prevent_exit();
                    // Closing the final editor keeps the tray process available.
                    if code.is_some() && !coordinator.is_exiting() {
                        standby::signal(app, "quit");
                    }
                }
            }
        }),
        Err(error) => startup_error(&error),
    }
}

fn setup_ready(app: &tauri::AppHandle) -> bool {
    app.try_state::<storage::Library>().is_some()
        && app.try_state::<windows::WindowManager>().is_some()
        && app.try_state::<windows::lifecycle::Coordinator>().is_some()
        && app.try_state::<standby::Standby>().is_some()
}

async fn wait_for_setup(app: &tauri::AppHandle) -> bool {
    for _ in 0..400 {
        if setup_ready(app) {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    false
}

pub fn show_error(error: &str) {
    let message = error.to_owned();
    let _ = std::thread::Builder::new()
        .name("quany-error-dialog".into())
        .spawn(move || {
            rfd::MessageDialog::new()
                .set_title("QuanY · 泉涌")
                .set_description(&message)
                .set_level(rfd::MessageLevel::Error)
                .show();
        });
}

fn startup_error(error: &dyn Error) -> ! {
    rfd::MessageDialog::new()
        .set_title("QuanY could not start · 泉涌无法启动")
        .set_description(error.to_string())
        .set_level(rfd::MessageLevel::Error)
        .show();
    std::process::exit(1);
}
