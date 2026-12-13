use std::path::Path;

use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::{AppHandle, Runtime};

use crate::dictation::ports::Phase;

pub enum Action {
    Open,
    Retry,
    RestartServer,
    Quit,
}

pub struct Tray<R: Runtime> {
    icon: TrayIcon<R>,
    status: MenuItem<R>,
    retry: MenuItem<R>,
}

fn status(phase: Phase) -> &'static str {
    match phase {
        Phase::Starting => "Loading model…",
        Phase::Idle => "Ready",
        Phase::Recording => "Recording",
        Phase::Transcribing => "Transcribing…",
        Phase::ServerDown => "Server down",
    }
}

fn icon(phase: Phase) -> Image<'static> {
    let bytes: &[u8] = match phase {
        Phase::Starting => include_bytes!("../../icons/tray-starting.png"),
        Phase::Idle => include_bytes!("../../icons/tray-idle.png"),
        Phase::Recording => include_bytes!("../../icons/tray-recording.png"),
        Phase::Transcribing => include_bytes!("../../icons/tray-transcribing.png"),
        Phase::ServerDown => include_bytes!("../../icons/tray-serverdown.png"),
    };
    Image::from_bytes(bytes).expect("bundled tray icon")
}

impl<R: Runtime> Tray<R> {
    /// `files` is where the tray writes its icon files (state/tray/).
    pub fn create(app: &AppHandle<R>, files: &Path, on_action: impl Fn(&AppHandle<R>, Action) + Send + Sync + 'static) -> tauri::Result<Self> {
        let status = MenuItem::with_id(app, "status", status(Phase::Starting), false, None::<&str>)?;
        let retry = MenuItem::with_id(app, "retry", "Retry last", false, None::<&str>)?;
        let menu = Menu::with_items(
            app,
            &[
                &status,
                &PredefinedMenuItem::separator(app)?,
                &MenuItem::with_id(app, "open", "Open voicetype", true, None::<&str>)?,
                &retry,
                &MenuItem::with_id(app, "restart", "Restart server", true, None::<&str>)?,
                &PredefinedMenuItem::separator(app)?,
                &MenuItem::with_id(app, "quit", "Quit voicetype", true, None::<&str>)?,
            ],
        )?;
        let icon = TrayIconBuilder::with_id("voicetype")
            .icon(icon(Phase::Starting))
            .menu(&menu)
            .temp_dir_path(files)
            .on_menu_event(move |app, event| {
                let action = match event.id.as_ref() {
                    "open" => Action::Open,
                    "retry" => Action::Retry,
                    "restart" => Action::RestartServer,
                    "quit" => Action::Quit,
                    _ => return,
                };
                on_action(app, action);
            })
            .build(app)?;
        Ok(Tray { icon, status, retry })
    }

    pub fn show(&self, phase: Phase) {
        let _ = self.icon.set_icon(Some(icon(phase)));
        let _ = self.status.set_text(status(phase));
        let _ = self.retry.set_enabled(phase == Phase::Idle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_phase_has_its_icon_and_status_line() {
        for p in [Phase::Starting, Phase::Idle, Phase::Recording, Phase::Transcribing, Phase::ServerDown] {
            assert_eq!(icon(p).width(), 44);
            assert!(!status(p).is_empty());
        }
        assert_eq!(status(Phase::Idle), "Ready");
    }
}
