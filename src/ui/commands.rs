use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::{AppHandle, Manager, State, Wry};
use tokio::sync::{mpsc, watch};
use tracing::{error, info, warn};

use super::hotkeys::{self, GlobalKeys};
use super::indicator;
use crate::autostart::Autostart;
use crate::config::{Paths, Settings};
use crate::dictation::ports::{CancelSource, Command, Phase, RetrySource};
use crate::history::{Entry, History};

pub struct AppState {
    pub commands: mpsc::UnboundedSender<Command>,
    pub phase: watch::Receiver<Phase>,
    pub history: Arc<Mutex<History>>,
    pub paths: Paths,
    pub autostart: Autostart,
    pub settings: Mutex<Settings>,
    pub hotkey_error: Mutex<Option<String>>,
    pub keys: GlobalKeys,
}

type Res<T> = Result<T, String>;

fn saved(setting: &'static str, result: anyhow::Result<()>) -> Res<()> {
    result.inspect(|_| info!(event = "settings.saved", setting)).map_err(|e| {
        error!(event = "settings.save_failed", setting, reason = %crate::diagnostics::reason(&e));
        e.to_string()
    })
}

#[tauri::command]
pub fn get_phase(state: State<AppState>) -> Phase {
    *state.phase.borrow()
}

#[tauri::command]
pub fn history_list(state: State<AppState>) -> Res<Vec<Entry>> {
    state.history.lock().unwrap().list().map_err(|e| {
        error!(event = "history.list_failed", reason = %crate::diagnostics::reason(&e));
        e.to_string()
    })
}

#[tauri::command]
pub fn history_delete(state: State<AppState>, id: i64) -> Res<()> {
    state.history.lock().unwrap().delete(id).map_err(|e| {
        error!(event = "history.delete_failed", reason = %crate::diagnostics::reason(&e));
        e.to_string()
    })
}

#[tauri::command]
pub fn retry(state: State<AppState>) {
    let _ = state.commands.send(Command::Retry(RetrySource::History));
}

#[tauri::command]
pub fn cancel(state: State<AppState>) {
    let _ = state.commands.send(Command::Cancel(CancelSource::Indicator));
}

/// The pill page calls this once its fade-out has finished.
#[tauri::command]
pub fn hide_pill(app: AppHandle<Wry>) {
    indicator::hide(&app);
}

#[tauri::command]
pub fn hide_main(app: AppHandle<Wry>) {
    if let Some(w) = app.get_webview_window("main") && w.hide().is_err() {
        warn!(event = "ui.hide_failed", window = "main");
    }
}

#[derive(Serialize)]
pub struct SettingsView {
    hotkey: String,
    hotkey_error: Option<String>,
    start_at_login: bool,
    vocabulary: String,
}

#[tauri::command]
pub fn settings_get(state: State<AppState>) -> SettingsView {
    SettingsView {
        hotkey: state.settings.lock().unwrap().hotkey.clone(),
        hotkey_error: state.hotkey_error.lock().unwrap().clone(),
        start_at_login: state.autostart.is_on().unwrap_or_else(|_| {
            warn!(event = "autostart.read_failed");
            false
        }),
        vocabulary: crate::vocabulary::read(&state.paths.vocabulary),
    }
}

#[tauri::command]
pub fn hotkey_pause(state: State<AppState>) {
    hotkeys::pause(&state.keys);
}

/// Capture ended without a new hotkey: Esc, blur or failure.
#[tauri::command]
pub fn hotkey_resume(state: State<AppState>) -> Res<()> {
    let result = hotkeys::register(&state.keys, &state.settings.lock().unwrap().hotkey);
    *state.hotkey_error.lock().unwrap() = result.clone().err();
    result
}

#[tauri::command]
pub fn hotkey_set(state: State<AppState>, hotkey: String) -> Res<()> {
    let mut settings = state.settings.lock().unwrap();
    if let Err(e) = hotkeys::register(&state.keys, &hotkey) {
        // a paused hotkey is grabbed again; one still held stays as it is
        let _ = hotkeys::register(&state.keys, &settings.hotkey);
        return Err(e);
    }
    settings.hotkey = hotkey;
    *state.hotkey_error.lock().unwrap() = None;
    saved("hotkey", settings.save(&state.paths.settings))
}

#[tauri::command]
pub fn start_at_login_set(state: State<AppState>, on: bool) -> Res<()> {
    saved("autostart", state.autostart.set(on))
}

#[tauri::command]
pub fn vocabulary_set(state: State<AppState>, content: String) -> Res<()> {
    saved("vocabulary", std::fs::write(&state.paths.vocabulary, content).map_err(Into::into))
}
