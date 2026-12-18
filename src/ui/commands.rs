use std::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, Manager, State, Wry};
use tokio::sync::{mpsc, watch};
use tracing::{error, info, warn};

use super::hotkeys::{self, GlobalKeys};
use super::indicator;
use crate::autostart::Autostart;
use crate::config::{Paths, Settings};
use crate::desktop::Desktop;
use crate::dictation::ports::{CancelSource, Command, Phase};
use crate::history::Entry;
use crate::service::management as api;

pub struct AppState {
    pub commands: mpsc::UnboundedSender<Command>,
    pub phase: watch::Receiver<Phase>,
    pub speech: Desktop,
    pub paths: Paths,
    pub autostart: std::sync::Arc<Autostart>,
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
pub async fn history_list(state: State<'_, AppState>) -> Res<Vec<Entry>> {
    let mut client = state.speech.admin().await.map_err(unavailable)?;
    let mut entries = Vec::new();
    let mut before = 0;
    loop {
        let page = client.list(api::Page { before }).await.map_err(unavailable)?.into_inner();
        let Some(last) = page.entries.last() else {
            return Ok(entries);
        };
        before = last.id;
        entries.extend(page.entries.into_iter().map(|e| Entry {
            id: e.id,
            text: e.text,
            time: e.time,
            duration_ms: e.duration_ms,
            desktop: e.desktop,
        }));
    }
}

fn unavailable(_: impl std::fmt::Display) -> String {
    "Speech service unavailable. Reopen Voice Type or run voicetype doctor.".into()
}

#[tauri::command]
pub async fn history_delete(state: State<'_, AppState>, id: i64) -> Res<()> {
    state.speech.admin().await.map_err(unavailable)?.delete(api::EntryId { id }).await.map_err(unavailable)?;
    Ok(())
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
    if let Some(w) = app.get_webview_window("main")
        && w.hide().is_err()
    {
        warn!(event = "ui.hide_failed", window = "main");
    }
}

#[derive(Serialize)]
pub struct SettingsView {
    hotkey: String,
    hotkey_error: Option<String>,
    start_at_login: bool,
}

#[tauri::command]
pub async fn settings_get(state: State<'_, AppState>) -> Res<SettingsView> {
    let autostart = state.autostart.clone();
    let start_at_login = tokio::task::spawn_blocking(move || autostart.is_on()).await.map_err(|e| e.to_string())?.unwrap_or_else(|_| {
        warn!(event = "autostart.read_failed");
        false
    });
    Ok(SettingsView {
        hotkey: state.settings.lock().unwrap().hotkey.clone(),
        hotkey_error: state.hotkey_error.lock().unwrap().clone(),
        start_at_login,
    })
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
pub async fn hotkey_set(state: State<'_, AppState>, hotkey: String) -> Res<()> {
    let snapshot = {
        let mut settings = state.settings.lock().unwrap();
        if let Err(e) = hotkeys::register(&state.keys, &hotkey) {
            // a paused hotkey is grabbed again; one still held stays as it is
            let _ = hotkeys::register(&state.keys, &settings.hotkey);
            return Err(e);
        }
        settings.hotkey = hotkey;
        *state.hotkey_error.lock().unwrap() = None;
        settings.clone()
    };
    let path = state.paths.settings.clone();
    tokio::task::spawn_blocking(move || saved("hotkey", snapshot.save(&path))).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn start_at_login_set(state: State<'_, AppState>, on: bool) -> Res<()> {
    let autostart = state.autostart.clone();
    tokio::task::spawn_blocking(move || saved("autostart", autostart.set(on))).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn vocabulary_get(state: State<'_, AppState>) -> Res<String> {
    Ok(state.speech.admin().await.map_err(unavailable)?.read_vocabulary(api::Empty {}).await.map_err(unavailable)?.into_inner().content)
}

#[tauri::command]
pub async fn vocabulary_set(state: State<'_, AppState>, content: String) -> Res<()> {
    state.speech.admin().await.map_err(unavailable)?.write_vocabulary(api::Vocabulary { content }).await.map_err(unavailable)?;
    Ok(())
}
