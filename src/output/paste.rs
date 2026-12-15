use std::time::{Duration, Instant};

use async_trait::async_trait;
use enigo::{Direction, Enigo, Key, Keyboard, Settings};
use tauri::image::Image;
use tauri::{AppHandle, Runtime};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tracing::{Span, error, info, warn};

use super::x11;
use crate::dictation::ports::{Target, TextOutput};

/// Window classes that paste with Ctrl+Shift+V.
const TERMINALS: &[&str] = &[
    "gnome-terminal", "gnome-terminal-server", "xterm", "uxterm", "urxvt", "konsole", "kitty", "alacritty",
    "tilix", "terminator", "xfce4-terminal", "mate-terminal", "lxterminal", "qterminal", "terminology",
    "sakura", "guake", "tilda", "foot", "st-256color", "wezterm", "org.wezfurlong.wezterm", "ghostty",
    "com.mitchellh.ghostty",
];

/// Time for the target to read the clipboard before it is restored.
const PASTE_WAIT: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Shortcut {
    CtrlV,
    CtrlShiftV,
}

fn shortcut(class: &str) -> Shortcut {
    if TERMINALS.iter().any(|t| t.eq_ignore_ascii_case(class)) { Shortcut::CtrlShiftV } else { Shortcut::CtrlV }
}

pub struct Paste<R: Runtime> {
    pub app: AppHandle<R>,
}

#[async_trait]
impl<R: Runtime> TextOutput for Paste<R> {
    async fn capture_target(&self) -> Target {
        match tokio::task::spawn_blocking(x11::active_window).await {
            Ok(Ok(t)) => t,
            Ok(Err(_)) => {
                warn!(event = "paste.target_unavailable");
                Target::default()
            }
            Err(_) => {
                warn!(event = "paste.lookup_worker_failed");
                Target::default()
            }
        }
    }

    async fn deliver(&self, text: &str, target: &Target) -> anyhow::Result<()> {
        let (app, text, target) = (self.app.clone(), text.to_string(), target.clone());
        let span = Span::current();
        tokio::task::spawn_blocking(move || span.in_scope(|| deliver(&app, &text, &target)))
            .await.inspect_err(|_| error!(event = "paste.failed", stage = "worker"))?
    }

    async fn copy(&self, text: &str) -> anyhow::Result<()> {
        Ok(self.app.clipboard().write_text(text).inspect_err(|_| error!(event = "copy.failed"))?)
    }
}

enum Saved {
    Text(String),
    Image(Vec<u8>, u32, u32),
    Nothing,
}

fn deliver<R: Runtime>(app: &AppHandle<R>, text: &str, target: &Target) -> anyhow::Result<()> {
    let started = Instant::now();
    let shortcut = shortcut(&target.class);
    let failed = |stage: &'static str| {
        error!(event = "paste.failed", ?shortcut, stage, elapsed_ms = started.elapsed().as_millis() as u64);
    };
    x11::wait_for_key_release().inspect_err(|_| failed("key_release"))?;
    let clipboard = app.clipboard();
    let saved = match (clipboard.read_text(), clipboard.read_image()) {
        (Ok(t), _) => Saved::Text(t),
        (_, Ok(i)) => Saved::Image(i.rgba().to_vec(), i.width(), i.height()),
        _ => Saved::Nothing,
    };
    clipboard.write_text(text).inspect_err(|_| failed("clipboard_write"))?;
    let pasted = x11::activate(target.window).inspect_err(|_| failed("activate_window")).and_then(|()| {
        // Give the terminal time to enable Paste after the clipboard owner changes.
        if shortcut == Shortcut::CtrlShiftV {
            std::thread::sleep(Duration::from_millis(50));
        }
        press(shortcut).inspect_err(|_| failed("key_injection"))
    });
    std::thread::sleep(PASTE_WAIT);
    let restored = match saved {
        Saved::Text(t) => clipboard.write_text(t),
        Saved::Image(rgba, w, h) => clipboard.write_image(&Image::new_owned(rgba, w, h)),
        Saved::Nothing => clipboard.clear(),
    };
    if restored.is_err() {
        warn!(event = "clipboard.restore_failed");
    }
    if pasted.is_ok() {
        info!(event = "paste.completed", ?shortcut, elapsed_ms = started.elapsed().as_millis() as u64);
    }
    pasted
}

fn press(shortcut: Shortcut) -> anyhow::Result<()> {
    let mut keys = Enigo::new(&Settings::default())?;
    keys.key(Key::Control, Direction::Press)?;
    if shortcut == Shortcut::CtrlShiftV {
        keys.key(Key::Shift, Direction::Press)?;
    }
    keys.key(Key::Unicode('v'), Direction::Click)?;
    if shortcut == Shortcut::CtrlShiftV {
        keys.key(Key::Shift, Direction::Release)?;
    }
    keys.key(Key::Control, Direction::Release)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminals_paste_with_ctrl_shift_v() {
        assert_eq!(shortcut("Gnome-terminal"), Shortcut::CtrlShiftV);
        assert_eq!(shortcut("kitty"), Shortcut::CtrlShiftV);
        assert_eq!(shortcut("Alacritty"), Shortcut::CtrlShiftV);
    }

    #[test]
    fn everything_else_pastes_with_ctrl_v() {
        assert_eq!(shortcut("Brave-browser"), Shortcut::CtrlV);
        assert_eq!(shortcut("Code"), Shortcut::CtrlV);
        assert_eq!(shortcut(""), Shortcut::CtrlV);
    }
}
