use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ClientMessageEvent, ConnectionExt, EventMask, Window};
use x11rb::rust_connection::RustConnection;

use crate::dictation::ports::Target;

pub fn active_window() -> anyhow::Result<Target> {
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen].root;
    let window = active(&conn, root)?;
    let wm_class = conn.get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)?.reply()?.value;
    Ok(Target { window, class: class(&wm_class) })
}

// X11 routes paste keys to the hotkey grab until the stop shortcut is released.
pub(super) fn wait_for_key_release() -> anyhow::Result<()> {
    let (conn, _) = x11rb::connect(None)?;
    let deadline = Instant::now() + Duration::from_secs(2);
    while conn.query_keymap()?.reply()?.keys != [0; 32] {
        anyhow::ensure!(Instant::now() < deadline, "keys still held before paste");
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

pub fn activate(window: u32) -> anyhow::Result<()> {
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen].root;
    if active(&conn, root)? == window {
        return Ok(());
    }
    let net_active = conn.intern_atom(false, b"_NET_ACTIVE_WINDOW")?.reply()?.atom;
    // source 2: a pager, which window managers obey without focus-stealing checks
    let event = ClientMessageEvent::new(32, window, net_active, [2, 0, 0, 0, 0]);
    conn.send_event(false, root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, event)?;
    conn.flush()?;
    let deadline = Instant::now() + Duration::from_millis(300);
    while Instant::now() < deadline {
        if active(&conn, root)? == window {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    anyhow::bail!("window {window:#x} did not become active")
}

fn active(conn: &RustConnection, root: Window) -> anyhow::Result<Window> {
    let net_active = conn.intern_atom(false, b"_NET_ACTIVE_WINDOW")?.reply()?.atom;
    let reply = conn.get_property(false, root, net_active, AtomEnum::WINDOW, 0, 1)?.reply()?;
    reply.value32().and_then(|mut v| v.next()).ok_or_else(|| anyhow::anyhow!("no active window"))
}

/// WM_CLASS is "instance\0Class\0".
fn class(wm_class: &[u8]) -> String {
    let mut parts = wm_class.split(|&b| b == 0).filter(|p| !p.is_empty());
    let instance = parts.next();
    String::from_utf8_lossy(parts.next().or(instance).unwrap_or_default()).into_owned()
}

#[cfg(test)]
mod tests {
    use super::class;

    #[test]
    fn class_is_the_second_string() {
        assert_eq!(class(b"gnome-terminal-server\0Gnome-terminal\0"), "Gnome-terminal");
        assert_eq!(class(b"gedit\0"), "gedit");
        assert_eq!(class(b""), "");
    }
}
