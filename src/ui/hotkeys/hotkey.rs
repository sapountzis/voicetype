//! A global key as Settings stores it, such as "Ctrl+Alt+K". Needs no X display.

use std::str::FromStr;

use x11rb::protocol::xproto::ModMask;
use xkeysym::Keysym;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    /// Ctrl, Shift, Alt and Super bits of the X11 modifier mask
    pub mods: u16,
    pub keysym: Keysym,
}

#[derive(Debug, PartialEq, Eq)]
pub struct NotAShortcut;

impl Hotkey {
    pub const ESCAPE: Hotkey = Hotkey { mods: 0, keysym: Keysym::Escape };

    /// Caps Lock and Num Lock don't count.
    pub fn matches(&self, state: u16) -> bool {
        let modifiers = ModMask::CONTROL | ModMask::SHIFT | ModMask::M1 | ModMask::M4;
        state & u16::from(modifiers) == self.mods
    }
}

impl FromStr for Hotkey {
    type Err = NotAShortcut;

    /// Modifiers (Ctrl, Alt, Shift, Super) joined by "+" with one key, named as Settings names them.
    fn from_str(s: &str) -> Result<Self, NotAShortcut> {
        let (mod_names, key) = s.rsplit_once('+').unwrap_or(("", s));
        let mut mods = 0u16;
        for name in mod_names.split('+').filter(|n| !n.is_empty()) {
            let bit = u16::from(modifier(name).ok_or(NotAShortcut)?);
            if mods & bit != 0 {
                return Err(NotAShortcut);
            }
            mods |= bit;
        }
        Ok(Hotkey { mods, keysym: keysym(key).ok_or(NotAShortcut)? })
    }
}

fn modifier(name: &str) -> Option<ModMask> {
    Some(match name {
        "Ctrl" | "Control" => ModMask::CONTROL,
        "Shift" => ModMask::SHIFT,
        "Alt" => ModMask::M1,
        "Super" | "Meta" => ModMask::M4,
        _ => return None,
    })
}

/// A key by the name Settings gives it: the browser's key code without "Key" or "Digit", as in main.js.
fn keysym(name: &str) -> Option<Keysym> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return c.is_ascii_alphanumeric().then(|| Keysym::from_char(c.to_ascii_lowercase()));
    }
    if let Some(n) = name.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        return (1..=24).contains(&n).then(|| Keysym::new(Keysym::F1.raw() + n - 1));
    }
    Some(match name {
        "Space" => Keysym::space,
        "Enter" => Keysym::Return,
        "Tab" => Keysym::Tab,
        "Backspace" => Keysym::BackSpace,
        "Escape" => Keysym::Escape,
        "Delete" => Keysym::Delete,
        "Insert" => Keysym::Insert,
        "Home" => Keysym::Home,
        "End" => Keysym::End,
        "PageUp" => Keysym::Page_Up,
        "PageDown" => Keysym::Page_Down,
        "ArrowUp" => Keysym::Up,
        "ArrowDown" => Keysym::Down,
        "ArrowLeft" => Keysym::Left,
        "ArrowRight" => Keysym::Right,
        "Minus" => Keysym::minus,
        "Equal" => Keysym::equal,
        "BracketLeft" => Keysym::bracketleft,
        "BracketRight" => Keysym::bracketright,
        "Backslash" => Keysym::backslash,
        "Semicolon" => Keysym::semicolon,
        "Quote" => Keysym::apostrophe,
        "Backquote" => Keysym::grave,
        "Comma" => Keysym::comma,
        "Period" => Keysym::period,
        "Slash" => Keysym::slash,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(m: ModMask) -> u16 {
        m.into()
    }

    #[test]
    fn parses_what_settings_saves() {
        let ctrl = bits(ModMask::CONTROL);
        assert_eq!("Ctrl+Space".parse(), Ok(Hotkey { mods: ctrl, keysym: Keysym::space }));
        assert_eq!("Ctrl+Alt+D".parse(), Ok(Hotkey { mods: ctrl | bits(ModMask::M1), keysym: Keysym::d }));
        assert_eq!("Super+Shift+F9".parse(), Ok(Hotkey { mods: bits(ModMask::M4 | ModMask::SHIFT), keysym: Keysym::F9 }));
        assert_eq!("Ctrl+ArrowUp".parse(), Ok(Hotkey { mods: ctrl, keysym: Keysym::Up }));
        assert_eq!("Alt+Minus".parse(), Ok(Hotkey { mods: bits(ModMask::M1), keysym: Keysym::minus }));
        assert_eq!("Ctrl+7".parse(), Ok(Hotkey { mods: ctrl, keysym: Keysym::_7 }));
        assert_eq!("Ctrl+F24".parse(), Ok(Hotkey { mods: ctrl, keysym: Keysym::F24 }));
    }

    #[test]
    fn rejects_what_is_not_a_shortcut() {
        for s in ["", "Ctrl+", "Ctrl+Nope", "Ctrl+Ctrl", "Ctrl+Ctrl+K", "Hyper+K", "Ctrl+F25", "Ctrl+F0"] {
            assert_eq!(s.parse::<Hotkey>(), Err(NotAShortcut), "{s:?}");
        }
    }

    #[test]
    fn caps_lock_and_num_lock_do_not_count_but_other_modifiers_do() {
        let hotkey: Hotkey = "Ctrl+Space".parse().unwrap();
        let ctrl = bits(ModMask::CONTROL);
        assert!(hotkey.matches(ctrl));
        assert!(hotkey.matches(ctrl | bits(ModMask::LOCK) | bits(ModMask::M2)));
        assert!(!hotkey.matches(ctrl | bits(ModMask::SHIFT)));
        assert!(!hotkey.matches(0));
        assert!(Hotkey::ESCAPE.matches(bits(ModMask::M2)));
    }

    #[test]
    fn escape_is_not_the_dictation_hotkey() {
        assert_ne!("Ctrl+Space".parse(), Ok(Hotkey::ESCAPE));
    }
}
