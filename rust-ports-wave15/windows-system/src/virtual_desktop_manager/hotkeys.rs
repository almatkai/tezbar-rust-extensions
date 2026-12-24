//! Keyboard shortcuts: what each one does, its standard keys, and how keys are written.
//!
//! Keys use the short notation of AutoHotkey, which existing users know: `^` Ctrl, `!` Alt,
//! `+` Shift, `#` Win, then the name of the key. "Ctrl + Alt + F5" is understood as well.
use super::actions::{Act, Pin};
use serde_json::Value;

pub struct Binding {
    pub id: &'static str,
    pub group: &'static str,
    pub label: &'static str,
    pub keys: &'static str,
    /// `None` ends the background program.
    pub act: Option<Act>,
}

const fn binding(group: &'static str, id: &'static str, label: &'static str, keys: &'static str, act: Act) -> Binding {
    Binding { id, group, label, keys, act: Some(act) }
}

const GO: &str = "Go to Desktop";
const FOLLOW: &str = "Move Window & Follow";
const STAY: &str = "Move Window (Stay)";
const NAVIGATE: &str = "Navigate";
const SIDE: &str = "Move Window Left/Right";
const MANAGE: &str = "Desktop Management";
const WINDOW: &str = "Pin Window";
const APP: &str = "Pin App";
const INFO: &str = "Info";

static BINDINGS: [Binding; 28] = [
    binding(GO, "goto-1", "Go to Desktop 1", "$numpad1", Act::Go(1)),
    binding(GO, "goto-2", "Go to Desktop 2", "$numpad2", Act::Go(2)),
    binding(GO, "goto-3", "Go to Desktop 3", "$numpad3", Act::Go(3)),
    binding(FOLLOW, "move-follow-1", "Move Window to Desktop 1 & Follow", "$numpad4", Act::Follow(1)),
    binding(FOLLOW, "move-follow-2", "Move Window to Desktop 2 & Follow", "$numpad5", Act::Follow(2)),
    binding(FOLLOW, "move-follow-3", "Move Window to Desktop 3 & Follow", "$numpad6", Act::Follow(3)),
    binding(STAY, "move-stay-1", "Move Window to Desktop 1", "$numpad7", Act::Stay(1)),
    binding(STAY, "move-stay-2", "Move Window to Desktop 2", "$numpad8", Act::Stay(2)),
    binding(STAY, "move-stay-3", "Move Window to Desktop 3", "$numpad9", Act::Stay(3)),
    binding(NAVIGATE, "goto-prev", "Previous Desktop", "$^+#left", Act::Previous),
    binding(NAVIGATE, "goto-next", "Next Desktop", "$^+#right", Act::Next),
    binding(SIDE, "move-left", "Move Window to Previous Desktop", "$#!left", Act::FollowPrevious),
    binding(SIDE, "move-right", "Move Window to Next Desktop", "$#!right", Act::FollowNext),
    binding(MANAGE, "create-goto", "Create Desktop & Switch", "$!NumpadAdd", Act::Create),
    binding(MANAGE, "create-stay", "Create Desktop (Stay)", "$#NumpadAdd", Act::CreateStay),
    binding(MANAGE, "remove-current", "Remove Current Desktop", "$!NumpadSub", Act::Remove),
    binding(MANAGE, "ensure-3", "Ensure 3 Desktops Exist", "$^+NumpadAdd", Act::Ensure(3)),
    binding(WINDOW, "toggle-pin-window", "Toggle Pin Window", "$numpad0", Act::Window(Pin::Toggle)),
    binding(WINDOW, "pin-window", "Pin Window", "$^numpad0", Act::Window(Pin::On)),
    binding(WINDOW, "unpin-window", "Unpin Window", "$!numpad0", Act::Window(Pin::Off)),
    binding(WINDOW, "check-pin-window", "Check Window Pinned", "$#numpad0", Act::Window(Pin::Check)),
    binding(APP, "toggle-pin-app", "Toggle Pin App", "$numpadDot", Act::App(Pin::Toggle)),
    binding(APP, "pin-app", "Pin App", "$^numpadDot", Act::App(Pin::On)),
    binding(APP, "unpin-app", "Unpin App", "$!numpadDot", Act::App(Pin::Off)),
    binding(APP, "check-pin-app", "Check App Pinned", "$#numpadDot", Act::App(Pin::Check)),
    binding(INFO, "get-current", "Show Current Desktop", "$f1", Act::Current),
    binding(INFO, "get-count", "Show Desktop Count", "$f2", Act::Count),
    Binding { id: "exit", group: "Utility", label: "Stop Keybindings Daemon", keys: "$f3", act: None },
];

pub fn all() -> impl Iterator<Item = &'static Binding> {
    BINDINGS.iter()
}

pub fn find(id: &str) -> Option<&'static Binding> {
    all().find(|binding| binding.id == id)
}

/// The keys in use: the person's own, or the standard ones. Empty means switched off.
pub fn current<'a>(store: &'a Value, binding: &'static Binding) -> &'a str {
    store[binding.id].as_str().unwrap_or(binding.keys)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keys {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    /// The virtual key code of Windows.
    pub code: u32,
}

/// Names of keys that are not a single letter or digit, with their codes.
const NAMED: [(&str, u32, &str); 40] = [
    ("numpaddot", 0x6e, "Numpad ."),
    ("numpadadd", 0x6b, "Numpad +"),
    ("numpadsub", 0x6d, "Numpad -"),
    ("numpadmult", 0x6a, "Numpad *"),
    ("numpaddiv", 0x6f, "Numpad /"),
    ("left", 0x25, "Left"),
    ("up", 0x26, "Up"),
    ("right", 0x27, "Right"),
    ("down", 0x28, "Down"),
    ("home", 0x24, "Home"),
    ("end", 0x23, "End"),
    ("pgup", 0x21, "Page Up"),
    ("pageup", 0x21, "Page Up"),
    ("pgdn", 0x22, "Page Down"),
    ("pagedown", 0x22, "Page Down"),
    ("insert", 0x2d, "Insert"),
    ("ins", 0x2d, "Insert"),
    ("delete", 0x2e, "Delete"),
    ("del", 0x2e, "Delete"),
    ("space", 0x20, "Space"),
    ("tab", 0x09, "Tab"),
    ("enter", 0x0d, "Enter"),
    ("return", 0x0d, "Enter"),
    ("escape", 0x1b, "Esc"),
    ("esc", 0x1b, "Esc"),
    ("backspace", 0x08, "Backspace"),
    ("bs", 0x08, "Backspace"),
    ("pause", 0x13, "Pause"),
    ("printscreen", 0x2c, "Print Screen"),
    (";", 0xba, ";"),
    ("=", 0xbb, "="),
    (",", 0xbc, ","),
    ("-", 0xbd, "-"),
    (".", 0xbe, "."),
    ("/", 0xbf, "/"),
    ("`", 0xc0, "`"),
    ("[", 0xdb, "["),
    ("\\", 0xdc, "\\"),
    ("]", 0xdd, "]"),
    ("'", 0xde, "'"),
];

fn code(name: &str) -> Option<u32> {
    if let [byte @ (b'a'..=b'z' | b'0'..=b'9')] = name.as_bytes() {
        return Some(u32::from(byte.to_ascii_uppercase()));
    }
    let numbered = |prefix: &str, first: u32, range: std::ops::RangeInclusive<u32>| {
        let number = name.strip_prefix(prefix).filter(|digits| digits.bytes().all(|b| b.is_ascii_digit()))?;
        let number = number.parse::<u32>().ok().filter(|number| range.contains(number))?;
        Some(first + number - range.start())
    };
    numbered("f", 0x70, 1..=24)
        .or_else(|| numbered("numpad", 0x60, 0..=9))
        .or_else(|| NAMED.iter().find(|(known, ..)| *known == name).map(|(_, code, _)| *code))
}

/// Reads "$^+left" or "Ctrl + Shift + Left".
pub fn parse(text: &str) -> Result<Keys, String> {
    let lower = text.trim().to_lowercase();
    let mut keys = Keys { ctrl: false, alt: false, shift: false, win: false, code: 0 };
    let words: Vec<&str> = lower.split('+').map(str::trim).collect();
    let mut set = |word: &str| {
        match word {
            "ctrl" | "control" | "^" => keys.ctrl = true,
            "alt" | "!" => keys.alt = true,
            "shift" | "+" => keys.shift = true,
            "win" | "windows" | "#" => keys.win = true,
            // AutoHotkey needs this mark to avoid loops; it changes nothing here.
            "$" => {}
            _ => return false,
        }
        true
    };
    let mut name = lower.as_str();
    if let [modifiers @ .., last] = words.as_slice() {
        if !modifiers.is_empty() && !last.is_empty() && modifiers.iter().all(|word| word.len() > 1 && set(word)) {
            name = last;
        }
    }
    // The key itself is at least one character, so "+" alone is not a modifier.
    while let Some(first) = name.chars().next().filter(|first| name.len() > first.len_utf8() && "$^!+#".contains(*first)) {
        set(&name[..first.len_utf8()]);
        name = name[first.len_utf8()..].trim_start();
    }
    keys.code = code(name).ok_or_else(|| {
        let name = tezbar_port_kit::ui::clean_line(name, 60);
        format!("\"{name}\" is not a key. Write for example ^!f5, or Ctrl + Alt + F5.")
    })?;
    Ok(keys)
}

/// "Ctrl + Shift + Win + Left".
pub fn show(keys: &Keys) -> String {
    let name = match keys.code {
        code @ (0x30..=0x39 | 0x41..=0x5a) => char::from(code as u8).to_string(),
        code @ 0x60..=0x69 => format!("Numpad {}", code - 0x60),
        code @ 0x70..=0x87 => format!("F{}", code - 0x6f),
        code => NAMED.iter().find(|(_, known, _)| *known == code).map_or_else(String::new, |(.., name)| (*name).to_owned()),
    };
    let modifiers = [(keys.ctrl, "Ctrl"), (keys.alt, "Alt"), (keys.shift, "Shift"), (keys.win, "Win")];
    modifiers.iter().filter(|(held, _)| *held).map(|(_, name)| (*name).to_owned()).chain([name]).collect::<Vec<_>>().join(" + ")
}

/// The keys as people read them. Empty when switched off.
pub fn shown(text: &str) -> String {
    if text.trim().is_empty() {
        return String::new();
    }
    parse(text).map_or_else(|_| tezbar_port_kit::ui::clean_line(text, 60), |keys| show(&keys))
}

/// Another action that already has these keys.
pub fn taken(store: &Value, id: &str, keys: &Keys) -> Option<&'static Binding> {
    all().find(|other| other.id != id && parse(current(store, other)).is_ok_and(|theirs| theirs == *keys))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_standard_shortcut_works_and_is_used_once() {
        let empty = json!({});
        for binding in all() {
            let keys = parse(binding.keys).unwrap();
            assert!(taken(&empty, binding.id, &keys).is_none(), "{}", binding.id);
            assert!(!show(&keys).ends_with("+ "), "{}", binding.id);
            assert_eq!(parse(&show(&keys).replace("Numpad .", "NumpadDot").replace("Numpad +", "NumpadAdd")
                .replace("Numpad -", "NumpadSub").replace("Numpad ", "Numpad")), Ok(keys), "{}", binding.id);
        }
        assert_eq!(all().count(), 28);
    }

    #[test]
    fn both_notations_are_understood() {
        let expected = parse("$^+#Left").unwrap();
        assert_eq!(show(&expected), "Ctrl + Shift + Win + Left");
        for same in ["ctrl+shift+win+left", " Ctrl + Shift + Windows + LEFT ", "#^+left"] {
            assert_eq!(parse(same), Ok(expected), "{same}");
        }
        assert_eq!(shown("^!f5"), "Ctrl + Alt + F5");
        assert_eq!(shown("+a"), "Shift + A");
        assert_eq!(shown(""), "");
    }

    #[test]
    fn nonsense_is_refused() {
        for bad in ["", "$", "^", "+", "ctrl", "ctrl+", "f25", "f0", "f+1x", "numpad10", "numpad", "ф", "🙂", "~a", "ab"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn own_keys_replace_the_standard_ones() {
        let store = json!({"goto-1": "^1", "goto-2": ""});
        assert_eq!(current(&store, find("goto-1").unwrap()), "^1");
        assert_eq!(current(&store, find("goto-2").unwrap()), "");
        assert_eq!(current(&store, find("goto-3").unwrap()), "$numpad3");
        assert_eq!(taken(&store, "exit", &parse("Ctrl+1").unwrap()).unwrap().id, "goto-1");
        assert!(taken(&store, "exit", &parse("numpad1").unwrap()).is_none(), "nobody uses it any more");
    }
}
