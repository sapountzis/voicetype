//! Look and motion live in web/indicator.*.

use tauri::{AppHandle, Manager, PhysicalPosition, Runtime, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

pub const LABEL: &str = "indicator";
const WIDTH: f64 = 400.0;
const HEIGHT: f64 = 64.0;
/// From the screen's bottom edge to the window's bottom edge: the capsule sits 72 px up, centred in the window.
const BOTTOM: f64 = 72.0 - (HEIGHT - 34.0) / 2.0;

pub fn create<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<WebviewWindow<R>> {
    WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("indicator.html".into()))
        .title("voicetype indicator")
        .inner_size(WIDTH, HEIGHT)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .focusable(false)
        .visible(false)
        .build()
}

pub fn show<R: Runtime>(app: &AppHandle<R>) {
    let Some(window) = app.get_webview_window(LABEL) else { return };
    if window.is_visible().unwrap_or(false) {
        return;
    }
    let monitor = app
        .cursor_position()
        .ok()
        .and_then(|p| app.monitor_from_point(p.x, p.y).ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten());
    if let Some(m) = monitor {
        let scale = m.scale_factor();
        let (pos, size) = (m.position(), m.size());
        let x = pos.x as f64 + (size.width as f64 - WIDTH * scale) / 2.0;
        let y = pos.y as f64 + size.height as f64 - (HEIGHT + BOTTOM) * scale;
        let _ = window.set_position(PhysicalPosition::new(x.round() as i32, y.round() as i32));
    }
    match window.show() {
        Ok(()) => tracing::debug!(event = "ui.show", window = LABEL),
        Err(_) => tracing::warn!(event = "ui.show_failed", window = LABEL),
    }
}

pub fn hide<R: Runtime>(app: &AppHandle<R>) {
    if let Some(w) = app.get_webview_window(LABEL) {
        match w.hide() {
            Ok(()) => tracing::debug!(event = "ui.hide", window = LABEL),
            Err(_) => tracing::warn!(event = "ui.hide_failed", window = LABEL),
        }
    }
}
