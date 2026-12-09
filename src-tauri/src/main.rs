//! The Tabellica desktop application (Tauri 2).
//!
//! The commands are thin adapters over `tabellica-core` ([ADR-0004]).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod watcher;

use std::sync::Arc;
use tabellica_core::model::CoreEvent;
use tabellica_core::{Engine, EngineConfig, EventSink};
use tauri::{AppHandle, Emitter, Manager};

/// Sends core events to the WebView as `core-event`.
struct TauriSink {
    app: AppHandle,
    watcher: watcher::Trigger,
}

impl EventSink for TauriSink {
    fn emit(&self, event: CoreEvent) {
        if matches!(event, CoreEvent::WorkspaceChanged) {
            self.watcher.refresh_paths();
        }
        if let Err(e) = self.app.emit("core-event", &event) {
            tracing::warn!("cannot emit an event: {e}");
        }
    }
}

pub struct AppState {
    pub engine: Arc<Engine>,
}

/// Logs the notices about old names and moved directories (ADR-0019).
fn log_notices() {
    for n in tabellica_core::fsutil::take_notices() {
        tracing::warn!("{n}");
    }
}

fn init_logs() -> Option<tracing_appender::non_blocking::WorkerGuard> {
    let dir = tabellica_core::fsutil::local_data_dir().join("logs");
    let filter =
        tracing_subscriber::EnvFilter::try_from_env(tabellica_core::fsutil::env_name("LOG"))
            .unwrap_or_else(|_| "info".into());
    match std::fs::create_dir_all(&dir) {
        Ok(()) => {
            let appender = tracing_appender::rolling::Builder::new()
                .rotation(tracing_appender::rolling::Rotation::DAILY)
                .filename_prefix("tabellica")
                .filename_suffix("log")
                .max_log_files(14)
                .build(&dir)
                .ok()?;
            let (writer, guard) = tracing_appender::non_blocking(appender);
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_ansi(false)
                .with_writer(writer)
                .init();
            Some(guard)
        }
        Err(_) => {
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_writer(std::io::stderr)
                .init();
            None
        }
    }
}

/// Deletes unused scratch files at start, and saves scratch tables after a pause in editing.
fn start_scratch_tasks(engine: Arc<Engine>) {
    std::thread::spawn(move || {
        match engine.cleanup_scratch() {
            Ok(0) => {}
            Ok(n) => tracing::info!("deleted {n} unused scratch files"),
            Err(e) => tracing::warn!("cannot clean up the scratch directory: {e}"),
        }
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            if let Err(e) = engine.autosave_scratch() {
                tracing::warn!("automatic save of scratch tables failed: {e}");
            }
        }
    });
}

/// Saves workbooks after a pause in editing. This is a separate thread, because a long query must not
/// delay the save.
fn start_workbook_tasks(engine: Arc<Engine>) {
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
        if let Err(e) = engine.autosave_workbooks() {
            tracing::warn!("automatic save of workbooks failed: {e}");
        }
    });
}

/// Deletes unused extract files at start, and closes remote sessions that nobody uses.
fn start_remote_tasks(engine: Arc<Engine>) {
    const MAX_IDLE: std::time::Duration = std::time::Duration::from_secs(5 * 60);
    std::thread::spawn(move || {
        match engine.cleanup_extracts() {
            Ok(0) => {}
            Ok(n) => tracing::info!("deleted {n} unused extract files"),
            Err(e) => tracing::warn!("cannot clean up the extract directory: {e}"),
        }
        loop {
            std::thread::sleep(std::time::Duration::from_secs(30));
            engine.close_idle_sessions(MAX_IDLE);
        }
    });
}

fn main() {
    let _log_guard = init_logs();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let trigger = watcher::Trigger::new();
            let sink = Arc::new(TauriSink {
                app: app.handle().clone(),
                watcher: trigger.clone(),
            });
            let engine = Arc::new(Engine::new(EngineConfig::default(), sink)?);
            log_notices();
            watcher::start(engine.clone(), trigger);
            start_scratch_tasks(engine.clone());
            start_workbook_tasks(engine.clone());
            start_remote_tasks(engine.clone());
            app.manage(AppState { engine });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::list_sources,
            commands::add_sources,
            commands::remove_source,
            commands::rename_table,
            commands::relocate_source,
            commands::get_read_options,
            commands::set_read_options,
            commands::open_table,
            commands::table_meta,
            commands::reload_table,
            commands::fetch_rows,
            commands::create_view,
            commands::close_view,
            commands::apply_edit,
            commands::undo,
            commands::redo,
            commands::save_table,
            commands::save_table_as,
            commands::export_table,
            commands::export_result,
            commands::save_result_as_scratch,
            commands::autosave_scratch,
            commands::flush_scratch,
            commands::run_sql,
            commands::fetch_result,
            commands::interrupt,
            commands::completion,
            commands::dirty_tables,
            commands::check_external_changes,
            commands::diff_table,
            commands::list_connections,
            commands::add_connection,
            commands::update_connection,
            commands::remove_connection,
            commands::test_connection,
            commands::remote_schemas,
            commands::run_remote,
            commands::refresh_extract,
            commands::count_remote_rows,
            commands::cancel_remote,
            commands::duplicate_as_scratch,
            commands::keep_extract,
            commands::list_workbooks,
            commands::add_workbook,
            commands::remove_workbook,
            commands::open_workbook,
            commands::close_workbook,
            commands::edit_workbook,
            commands::resolve_workbook,
            commands::flush_workbooks,
            commands::run_workbook,
            commands::stop_workbook,
            commands::workbook_literals,
            commands::add_to_workbook,
            commands::show_in_explorer,
            commands::load_ui_state,
            commands::save_ui_state,
            commands::mcp_info,
        ])
        .build(tauri::generate_context!())
        .expect("error while building the Tabellica application")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                if let Some(state) = app.try_state::<AppState>() {
                    // The UI has already saved the scratch tables and the workbooks. This is a second chance.
                    let _ = state.engine.flush_scratch();
                    let _ = state.engine.flush_workbooks();
                    state.engine.shutdown();
                }
            }
        });
}
