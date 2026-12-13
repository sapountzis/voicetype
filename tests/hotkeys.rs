//! Each test starts its own Xvfb, so your desktop is never touched. Needs Xvfb and xdotool.

use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Mutex};
use std::time::Duration;

use voicetype::ui::hotkeys::{Action, GlobalKeys, GrabError, Hotkey};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConnectionExt, GrabMode, ModMask};

struct Display {
    name: String,
    xvfb: Child,
}

impl Display {
    fn start() -> Display {
        // On a fresh machine, concurrent Xvfb processes race to create /tmp/.X11-unix.
        static NEXT: Mutex<u32> = Mutex::new(0);
        let mut next = NEXT.lock().unwrap_or_else(|err| err.into_inner());
        let name = format!(":{}", 170 + *next + 10 * (std::process::id() % 50));
        *next += 1;
        // Keep the server running when the readiness probe disconnects its last client.
        let xvfb = Command::new("Xvfb").args([name.as_str(), "-nolisten", "tcp", "-noreset"]).stderr(Stdio::null()).spawn().expect("Xvfb");
        let display = Display { name, xvfb }; // dropping it stops Xvfb, also when it never comes up
        for _ in 0..100 {
            if x11rb::connect(Some(&display.name)).is_ok() {
                return display;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("Xvfb {} did not start", display.name);
    }

    fn keys(&self) -> (GlobalKeys, mpsc::Receiver<Action>) {
        let (tx, rx) = mpsc::channel();
        let keys = GlobalKeys::connect(Some(&self.name), move |a| tx.send(a).unwrap()).unwrap();
        (keys, rx)
    }

    /// Whether another app can grab `key` (an xdotool key name) with `mods`, which fails while someone holds it.
    fn free_for_others(&self, mods: ModMask, key: &str) -> bool {
        let (conn, screen) = x11rb::connect(Some(&self.name)).unwrap();
        let root = conn.setup().roots[screen].root;
        let keycode = keycode(&self.name, key);
        let free = conn.grab_key(false, root, mods, keycode, GrabMode::ASYNC, GrabMode::ASYNC).unwrap().check().is_ok();
        conn.ungrab_key(keycode, root, mods).unwrap();
        conn.flush().unwrap();
        free
    }

    /// An app that holds `key` with `mods` while it lives.
    fn hold(&self, mods: ModMask, key: &str) -> impl Connection {
        let (conn, screen) = x11rb::connect(Some(&self.name)).unwrap();
        let root = conn.setup().roots[screen].root;
        conn.grab_key(false, root, mods, keycode(&self.name, key), GrabMode::ASYNC, GrabMode::ASYNC).unwrap().check().unwrap();
        conn
    }

    fn xdotool(&self, args: &[&str]) {
        assert!(Command::new("xdotool").env("DISPLAY", &self.name).args(args).status().unwrap().success());
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        let _ = self.xvfb.kill();
        let _ = self.xvfb.wait();
    }
}

fn keycode(display: &str, key: &str) -> u8 {
    let (conn, _) = x11rb::connect(Some(display)).unwrap();
    let (min, max) = (conn.setup().min_keycode, conn.setup().max_keycode);
    let map = conn.get_keyboard_mapping(min, max - min + 1).unwrap().reply().unwrap();
    let keysym = match key {
        "space" => 0x20,
        "Escape" => 0xff1b,
        k => k.chars().next().unwrap() as u32,
    };
    let per = map.keysyms_per_keycode as usize;
    min + map.keysyms.chunks(per).position(|s| s.contains(&keysym)).unwrap() as u8
}

fn hotkey(s: &str) -> Hotkey {
    s.parse().unwrap()
}

fn presses(rx: &mpsc::Receiver<Action>) -> Vec<Action> {
    std::thread::sleep(Duration::from_millis(300));
    rx.try_iter().collect()
}

#[test]
fn a_released_key_is_free_for_other_apps_at_once() {
    let d = Display::start();
    let (keys, _rx) = d.keys();
    keys.grab(Action::Cancel, Hotkey::ESCAPE).unwrap();
    assert!(!d.free_for_others(ModMask::from(0u16), "Escape"), "held while grabbed");
    keys.release(Action::Cancel).unwrap();
    assert!(d.free_for_others(ModMask::from(0u16), "Escape"), "free right after the release");
}

#[test]
fn a_key_another_app_holds_is_taken() {
    let d = Display::start();
    let _other = d.hold(ModMask::CONTROL | ModMask::M1, "k");
    let (keys, _rx) = d.keys();
    assert!(matches!(keys.grab(Action::Dictation, hotkey("Ctrl+Alt+K")), Err(GrabError::Taken)));
}

#[test]
fn a_press_calls_back_once_while_held_also_with_num_lock() {
    let d = Display::start();
    let (keys, rx) = d.keys();
    keys.grab(Action::Dictation, hotkey("Ctrl+Space")).unwrap();
    d.xdotool(&["keydown", "ctrl+space"]);
    std::thread::sleep(Duration::from_millis(900)); // past the auto-repeat delay
    d.xdotool(&["keyup", "ctrl+space"]);
    assert_eq!(presses(&rx), [Action::Dictation]);

    d.xdotool(&["key", "Num_Lock"]);
    d.xdotool(&["key", "ctrl+space"]);
    assert_eq!(presses(&rx), [Action::Dictation]);
}

#[test]
fn changing_the_key_releases_the_old_one() {
    let d = Display::start();
    let (keys, rx) = d.keys();
    keys.grab(Action::Dictation, hotkey("Ctrl+Space")).unwrap();
    keys.grab(Action::Dictation, hotkey("Ctrl+Alt+K")).unwrap();
    assert!(d.free_for_others(ModMask::CONTROL, "space"));
    d.xdotool(&["key", "ctrl+alt+k"]);
    assert_eq!(presses(&rx), [Action::Dictation]);
}

#[test]
fn a_failed_change_keeps_the_old_key() {
    let d = Display::start();
    let (keys, rx) = d.keys();
    keys.grab(Action::Dictation, hotkey("Ctrl+Space")).unwrap();
    let _other = d.hold(ModMask::CONTROL | ModMask::M1, "k");
    assert!(matches!(keys.grab(Action::Dictation, hotkey("Ctrl+Alt+K")), Err(GrabError::Taken)));
    d.xdotool(&["key", "ctrl+space"]);
    assert_eq!(presses(&rx), [Action::Dictation]);
}
