use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{ConnectionExt as _, GrabMode, Keycode, ModMask, Window};
use x11rb::protocol::{ErrorKind, Event};
use x11rb::rust_connection::RustConnection;

use super::hotkey::Hotkey;

/// A grab per Caps Lock (LOCK) and Num Lock (M2) state, since X11 matches modifiers exactly.
fn locks() -> [ModMask; 4] {
    [ModMask::from(0u16), ModMask::M2, ModMask::LOCK, ModMask::M2 | ModMask::LOCK]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Dictation,
    Cancel,
}

#[derive(Debug)]
pub enum GrabError {
    Taken,
    Failed(anyhow::Error),
}

pub struct GlobalKeys {
    conn: Arc<RustConnection>,
    root: Window,
    grabs: Arc<Mutex<HashMap<Action, Grab>>>,
}

#[derive(Clone, Copy)]
struct Grab {
    hotkey: Hotkey,
    keycode: Keycode,
    /// Down since its last release, so a held key calls back once
    pressed: bool,
}

impl std::fmt::Display for GrabError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            GrabError::Taken => f.write_str("held by another app"),
            GrabError::Failed(e) => e.fmt(f),
        }
    }
}

impl<E: Into<anyhow::Error>> From<E> for GrabError {
    fn from(e: E) -> Self {
        GrabError::Failed(e.into())
    }
}

impl GlobalKeys {
    /// `display` None means `$DISPLAY`. `on_press` runs once per press, on a thread of its own.
    pub fn connect(display: Option<&str>, on_press: impl Fn(Action) + Send + 'static) -> anyhow::Result<Self> {
        let (conn, screen) = x11rb::connect(display)?;
        let root = conn.setup().roots[screen].root;
        // with detectable auto-repeat, a held key repeats presses without releases in between
        conn.xkb_use_extension(1, 0)?.reply()?;
        let repeat = xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT;
        let none = Default::default();
        conn.xkb_per_client_flags(xkb::ID::USE_CORE_KBD.into(), repeat, repeat, none, none, none)?.reply()?;
        let keys = GlobalKeys { conn: Arc::new(conn), root, grabs: Arc::default() };
        let (conn, grabs) = (keys.conn.clone(), keys.grabs.clone());
        std::thread::Builder::new().name("hotkeys".into()).spawn(move || listen(&conn, &grabs, on_press))?;
        Ok(keys)
    }

    /// A key the action held before is released only once the new one is grabbed.
    pub fn grab(&self, action: Action, hotkey: Hotkey) -> Result<(), GrabError> {
        let keycode = self.keycode(hotkey)?;
        let locks = locks();
        for (i, lock) in locks.iter().enumerate() {
            let mods = ModMask::from(hotkey.mods) | *lock;
            // check() sends the request and waits for the server's answer
            if let Err(e) = self.conn.grab_key(false, self.root, mods, keycode, GrabMode::ASYNC, GrabMode::ASYNC)?.check() {
                self.ungrab(keycode, hotkey, &locks[..i])?;
                return Err(match e {
                    ReplyError::X11Error(x) if x.error_kind == ErrorKind::Access => GrabError::Taken,
                    e => e.into(),
                });
            }
        }
        let old = self.grabs.lock().unwrap().insert(action, Grab { hotkey, keycode, pressed: false });
        if let Some(old) = old.filter(|o| (o.keycode, o.hotkey.mods) != (keycode, hotkey.mods)) {
            self.ungrab(old.keycode, old.hotkey, &locks)?;
        }
        Ok(())
    }

    pub fn release(&self, action: Action) -> anyhow::Result<()> {
        let grab = self.grabs.lock().unwrap().remove(&action);
        if let Some(g) = grab {
            self.ungrab(g.keycode, g.hotkey, &locks())?;
        }
        Ok(())
    }

    /// Ungrabs and flushes, so the key is free the moment this returns.
    fn ungrab(&self, keycode: Keycode, hotkey: Hotkey, locks: &[ModMask]) -> anyhow::Result<()> {
        for lock in locks {
            self.conn.ungrab_key(keycode, self.root, ModMask::from(hotkey.mods) | *lock)?;
        }
        self.conn.flush()?;
        Ok(())
    }

    fn keycode(&self, hotkey: Hotkey) -> anyhow::Result<Keycode> {
        let (min, max) = (self.conn.setup().min_keycode, self.conn.setup().max_keycode);
        let map = self.conn.get_keyboard_mapping(min, max - min + 1)?.reply()?;
        let per_key = usize::from(map.keysyms_per_keycode).max(1);
        let index = map.keysyms.chunks(per_key).position(|syms| syms.contains(&hotkey.keysym.raw()));
        let index = index.ok_or_else(|| anyhow::anyhow!("no key types {:?}", hotkey.keysym))?;
        Ok(min + u8::try_from(index)?)
    }
}

fn listen(conn: &RustConnection, grabs: &Mutex<HashMap<Action, Grab>>, on_press: impl Fn(Action)) {
    loop {
        let event = match conn.wait_for_event() {
            Ok(event) => event,
            Err(_) => return tracing::error!(event = "hotkey.listener_stopped"),
        };
        let pressed: Vec<Action> = {
            let mut grabs = grabs.lock().unwrap();
            match event {
                Event::KeyPress(e) => grabs
                    .iter_mut()
                    .filter(|(_, g)| g.keycode == e.detail && g.hotkey.matches(e.state.into()) && !g.pressed)
                    .map(|(action, g)| {
                        g.pressed = true;
                        *action
                    })
                    .collect(),
                Event::KeyRelease(e) => {
                    grabs.values_mut().filter(|g| g.keycode == e.detail).for_each(|g| g.pressed = false);
                    vec![]
                }
                _ => vec![],
            }
        };
        pressed.into_iter().for_each(&on_press);
    }
}
