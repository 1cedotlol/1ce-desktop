mod audio_queue;
mod beat_review;
mod beat_upload;
mod beat_wav;
mod connected_apps;
mod desktop_upload;
mod explorer;
mod fl_send;
mod flp_metadata;
mod job_store;
mod key;
mod naming;
mod notices;
mod production_timer;
mod rename;
mod render;
mod scanner;
mod safe_file;
mod samply;
#[cfg(test)]
mod stand_in;
mod studio;
mod task_overlay;
mod update;
mod whatsapp;
mod work;

use serde::Serialize;
use tauri::Manager;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AppStatus {
    version: &'static str,
    scan_only: bool,
    export_engine_ready: bool,
}

#[tauri::command]
fn get_app_status() -> AppStatus {
    AppStatus {
        version: env!("CARGO_PKG_VERSION"),
        scan_only: false,
        export_engine_ready: cfg!(windows),
    }
}

#[tauri::command]
fn preview_beat_name(
    title: String,
    flp_bpm: Option<f64>,
    detected_key: Option<String>,
    template: String,
) -> Result<naming::NamePreview, String> {
    naming::preview_title(&title, flp_bpm, detected_key.as_deref(), &template)
}

#[tauri::command]
fn preview_audio_name(title: String, detected_key: Option<String>, template: String) -> Result<naming::NamePreview, String> {
    naming::preview_audio_title(&title, detected_key.as_deref(), &template)
}

/// The only way to show the main window: closing it leaves the app running, so who opens it again
/// may have missed a new version.
fn show_main_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let closed = !window.is_visible().unwrap_or(true);
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        if closed {
            update::opened(app);
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, _| {
        explorer::submit(app, args.into_iter().skip(1));
        show_main_window(app);
    }));

    builder
        .manage(audio_queue::AudioState::default())
        .manage(beat_review::ReviewState::default())
        .manage(explorer::ExplorerState::default())
        .manage(desktop_upload::UploadState::default())
        .manage(rename::RenameState::default())
        .manage(render::ExportState::default())
        .manage(render::finalize::DeliveryState::default())
        .manage(studio::StudioState::default())
        .manage(connected_apps::ConnectedApps::default())
        .manage(fl_send::FlSends::default())
        .manage(beat_wav::BeatWavs::default())
        .manage(whatsapp::WhatsApp::default())
        .manage(update::Updates::default())
        .setup(|app| {
            explorer::submit(app.handle(), std::env::args().skip(1));
            let timer = production_timer::ProductionTimerState::load(app.handle())
                .map_err(|error| std::io::Error::other(error))?;
            app.manage(timer);
            production_timer::sync_tray(app.handle())
                .map_err(|error| std::io::Error::other(error))?;
            task_overlay::setup(app.handle()).map_err(|error| std::io::Error::other(error))?;
            production_timer::start_checkpoint_worker(app.handle());
            studio::setup(app.handle());
            connected_apps::start(app.handle());
            fl_send::start(app.handle());
            beat_wav::start(app.handle());
            whatsapp::start(app.handle());
            update::start(app.handle());
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                production_timer::checkpoint_now(window.app_handle());
                api.prevent_close();
                let _ = window.hide();
                if production_timer::is_enabled(window.app_handle()) {
                    let anchor = window
                        .outer_position()
                        .ok()
                        .zip(window.outer_size().ok())
                        .map(|(position, size)| {
                            tauri::PhysicalPosition::new(
                                (position.x + size.width as i32) as f64,
                                (position.y + size.height as i32) as f64,
                            )
                        })
                        .unwrap_or(tauri::PhysicalPosition::new(0.0, 0.0));
                    production_timer::show_after_main_hidden(window.app_handle().clone(), anchor);
                }
            }
        })
        .plugin(tauri_plugin_dialog::init())
        // only the engine uses it, see update/package.rs: the pages have no permission for it
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            get_app_status,
            explorer::take_explorer_requests,
            explorer::resolve_explorer_selection,
            desktop_upload::authorize_desktop_upload,
            desktop_upload::desktop_upload_account,
            desktop_upload::disconnect_desktop_upload,
            desktop_upload::upload_private_beat,
            desktop_upload::upload_signed_in_beat,
            desktop_upload::upload_delivered_beat,
            scanner::scan_beat_folders,
            beat_review::inspect_review_beat,
            beat_review::preview_review_key,
            beat_review::prepare_beat_review,
            beat_review::apply_beat_review,
            beat_review::play_review_audio,
            samply::samply_projects,
            samply::samply_catalog,
            samply::play_samply_audio,
            audio_queue::start_audio_analysis,
            audio_queue::audio_analysis_status,
            audio_queue::cancel_audio_analysis,
            audio_queue::rename_audio_files,
            preview_beat_name,
            preview_audio_name,
            rename::prepare_smart_rename,
            rename::execute_smart_rename,
            rename::pending_smart_renames,
            rename::recover_smart_rename,
            render::get_export_config,
            render::save_export_config,
            render::preview_export_plan,
            render::jobs::start_export,
            render::jobs::cancel_export,
            render::jobs::export_jobs,
            render::jobs::export_status,
            key::analyze_audio_key,
            render::finalize::prepare_delivery,
            render::finalize::execute_delivery,
            render::finalize::resume_delivery,
            render::finalize::export_recovery_directory,
            production_timer::production_timer_snapshot,
            production_timer::set_production_timer_enabled,
            production_timer::production_timer_start,
            production_timer::production_timer_pause,
            production_timer::production_timer_resume,
            production_timer::production_timer_finish,
            production_timer::production_timer_classify,
            production_timer::production_timer_add_manual,
            production_timer::production_timer_update,
            production_timer::production_timer_delete,
            production_timer::production_timer_hide,
            production_timer::production_timer_set_queue_mode,
            production_timer::production_timer_open_history,
            production_timer::production_timer_show,
            task_overlay::task_overlay_set_expanded,
            task_overlay::task_overlay_drag,
            studio::studio_status,
            studio::studio_open,
            fl_send::fl_send_start,
            fl_send::fl_send_list,
            fl_send::fl_send_title,
            fl_send::fl_send_confirm,
            fl_send::fl_send_retry,
            fl_send::fl_send_cancel,
            fl_send::fl_send_remove,
            beat_wav::beat_wav_scan,
            beat_wav::beat_wav_start,
            beat_wav::beat_wav_list,
            beat_wav::beat_wav_retry,
            beat_wav::beat_wav_use,
            beat_wav::beat_wav_cancel,
            beat_wav::beat_wav_remove,
            whatsapp::whatsapp_status,
            whatsapp::whatsapp_connect,
            whatsapp::whatsapp_close,
            whatsapp::whatsapp_disconnect,
            whatsapp::whatsapp_contacts,
            whatsapp::whatsapp_contact_save,
            whatsapp::whatsapp_contact_remove,
            whatsapp::whatsapp_send_start,
            whatsapp::whatsapp_send_list,
            whatsapp::whatsapp_send_open,
            whatsapp::whatsapp_send_files,
            whatsapp::whatsapp_send_done,
            whatsapp::whatsapp_send_retry,
            whatsapp::whatsapp_send_cancel,
            whatsapp::whatsapp_send_remove,
            connected_apps::connected_apps_settings,
            connected_apps::save_connected_apps_settings,
            notices::data_notices,
            notices::data_notices_seen,
            update::update_status,
            update::update_check,
            update::update_download,
            update::update_install,
            update::update_cancel,
            update::update_seen
        ])
        .build(tauri::generate_context!())
        .expect("failed to build 1CE Desktop")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                studio::stop(app);
            }
        });
}
