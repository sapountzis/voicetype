//! Global keys, on key press only: the dictation hotkey always, Esc only while a dictation runs.

mod hotkey;
mod x11;

pub use hotkey::Hotkey;
pub use x11::{Action, GlobalKeys, GrabError};

use crate::dictation::ports::Phase;

/// Registration errors are displayed directly in Settings.
pub fn register(keys: &GlobalKeys, hotkey: &str) -> Result<(), String> {
    let parsed: Hotkey = hotkey.parse().map_err(|_| format!("{hotkey} is not a shortcut"))?;
    keys.grab(Action::Dictation, parsed).map_err(|e| {
        tracing::warn!(hotkey, error = %e, "hotkey registration failed");
        format!("{hotkey} is taken by another app")
    })
}

/// Frees the dictation hotkey while Settings captures a new one, so pressing it reaches the page.
pub fn pause(keys: &GlobalKeys) {
    if let Err(e) = keys.release(Action::Dictation) {
        tracing::warn!(error = %e, "releasing the hotkey failed");
    }
}

/// Esc is grabbed only in Recording and Transcribing, so other apps keep it otherwise.
pub fn follow_phase(keys: &GlobalKeys, phase: Phase) {
    let result = if matches!(phase, Phase::Recording | Phase::Transcribing) {
        keys.grab(Action::Cancel, Hotkey::ESCAPE).map_err(|e| e.to_string())
    } else {
        keys.release(Action::Cancel).map_err(|e| e.to_string())
    };
    if let Err(e) = result {
        tracing::warn!(?phase, error = %e, "following the phase with Esc failed");
    }
}
