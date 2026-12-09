//! GPUI keystrokes to Ghostty key events, ported from `apps/web/src/terminal/ghostty/keyCodes.ts`.

use gpui_kit::Keystroke;

/// `GhosttyKey` order (`native/libghostty-vt/include/ghostty/vt/key/event.h`), named by W3C code.
const GHOSTTY_KEY_CODES: &[&str] = &[
    "Unidentified",
    "Backquote",
    "Backslash",
    "BracketLeft",
    "BracketRight",
    "Comma",
    "Digit0",
    "Digit1",
    "Digit2",
    "Digit3",
    "Digit4",
    "Digit5",
    "Digit6",
    "Digit7",
    "Digit8",
    "Digit9",
    "Equal",
    "IntlBackslash",
    "IntlRo",
    "IntlYen",
    "KeyA",
    "KeyB",
    "KeyC",
    "KeyD",
    "KeyE",
    "KeyF",
    "KeyG",
    "KeyH",
    "KeyI",
    "KeyJ",
    "KeyK",
    "KeyL",
    "KeyM",
    "KeyN",
    "KeyO",
    "KeyP",
    "KeyQ",
    "KeyR",
    "KeyS",
    "KeyT",
    "KeyU",
    "KeyV",
    "KeyW",
    "KeyX",
    "KeyY",
    "KeyZ",
    "Minus",
    "Period",
    "Quote",
    "Semicolon",
    "Slash",
    "AltLeft",
    "AltRight",
    "Backspace",
    "CapsLock",
    "ContextMenu",
    "ControlLeft",
    "ControlRight",
    "Enter",
    "MetaLeft",
    "MetaRight",
    "ShiftLeft",
    "ShiftRight",
    "Space",
    "Tab",
    "Convert",
    "KanaMode",
    "NonConvert",
    "Delete",
    "End",
    "Help",
    "Home",
    "Insert",
    "PageDown",
    "PageUp",
    "ArrowDown",
    "ArrowLeft",
    "ArrowRight",
    "ArrowUp",
    "NumLock",
    "Numpad0",
    "Numpad1",
    "Numpad2",
    "Numpad3",
    "Numpad4",
    "Numpad5",
    "Numpad6",
    "Numpad7",
    "Numpad8",
    "Numpad9",
    "NumpadAdd",
    "NumpadBackspace",
    "NumpadClear",
    "NumpadClearEntry",
    "NumpadComma",
    "NumpadDecimal",
    "NumpadDivide",
    "NumpadEnter",
    "NumpadEqual",
    "NumpadMemoryAdd",
    "NumpadMemoryClear",
    "NumpadMemoryRecall",
    "NumpadMemoryStore",
    "NumpadMemorySubtract",
    "NumpadMultiply",
    "NumpadParenLeft",
    "NumpadParenRight",
    "NumpadSubtract",
    "NumpadSeparator",
    "NumpadArrowUp",
    "NumpadArrowDown",
    "NumpadArrowRight",
    "NumpadArrowLeft",
    "NumpadBegin",
    "NumpadHome",
    "NumpadEnd",
    "NumpadInsert",
    "NumpadDelete",
    "NumpadPageUp",
    "NumpadPageDown",
    "Escape",
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "F9",
    "F10",
    "F11",
    "F12",
    "F13",
    "F14",
    "F15",
    "F16",
    "F17",
    "F18",
    "F19",
    "F20",
    "F21",
    "F22",
    "F23",
    "F24",
    "F25",
    "Fn",
    "FnLock",
    "PrintScreen",
    "ScrollLock",
    "Pause",
    "BrowserBack",
    "BrowserFavorites",
    "BrowserForward",
    "BrowserHome",
    "BrowserRefresh",
    "BrowserSearch",
    "BrowserStop",
    "Eject",
    "LaunchApp1",
    "LaunchApp2",
    "LaunchMail",
    "MediaPlayPause",
    "MediaSelect",
    "MediaStop",
    "MediaTrackNext",
    "MediaTrackPrevious",
    "Power",
    "Sleep",
    "AudioVolumeDown",
    "AudioVolumeMute",
    "AudioVolumeUp",
    "WakeUp",
    "Copy",
    "Cut",
    "Paste",
];

/// US layout shifted symbols and the key that types them unshifted.
const US_SHIFTED: &[(char, char)] = &[
    ('~', '`'),
    ('!', '1'),
    ('@', '2'),
    ('#', '3'),
    ('$', '4'),
    ('%', '5'),
    ('^', '6'),
    ('&', '7'),
    ('*', '8'),
    ('(', '9'),
    (')', '0'),
    ('_', '-'),
    ('+', '='),
    ('{', '['),
    ('}', ']'),
    ('|', '\\'),
    (':', ';'),
    ('"', '\''),
    ('<', ','),
    ('>', '.'),
    ('?', '/'),
];

pub const MOD_SHIFT: u32 = 1;
pub const MOD_CTRL: u32 = 1 << 1;
pub const MOD_ALT: u32 = 1 << 2;
pub const MOD_SUPER: u32 = 1 << 3;

/// One key press in Ghostty's terms.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyInput {
    pub key: u32,
    pub mods: u32,
    pub consumed_mods: u32,
    pub unshifted: u32,
    pub text: String,
}

pub fn ghostty_key_for_code(code: &str) -> u32 {
    GHOSTTY_KEY_CODES
        .iter()
        .position(|candidate| *candidate == code)
        .unwrap_or(0) as u32
}

fn code_for_char(ch: char) -> Option<String> {
    Some(match ch {
        'a'..='z' => format!("Key{}", ch.to_ascii_uppercase()),
        '0'..='9' => format!("Digit{ch}"),
        '`' => "Backquote".into(),
        '\\' => "Backslash".into(),
        '[' => "BracketLeft".into(),
        ']' => "BracketRight".into(),
        ',' => "Comma".into(),
        '=' => "Equal".into(),
        '-' => "Minus".into(),
        '.' => "Period".into(),
        '\'' => "Quote".into(),
        ';' => "Semicolon".into(),
        '/' => "Slash".into(),
        _ => return None,
    })
}

fn code_for_named_key(key: &str) -> Option<String> {
    Some(match key {
        "enter" => "Enter".into(),
        "tab" => "Tab".into(),
        "space" => "Space".into(),
        "backspace" => "Backspace".into(),
        "escape" => "Escape".into(),
        "up" => "ArrowUp".into(),
        "down" => "ArrowDown".into(),
        "left" => "ArrowLeft".into(),
        "right" => "ArrowRight".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        "pageup" => "PageUp".into(),
        "pagedown" => "PageDown".into(),
        "delete" => "Delete".into(),
        "insert" => "Insert".into(),
        _ => {
            let number = key.strip_prefix('f')?.parse::<u8>().ok()?;
            if !(1..=25).contains(&number) {
                return None;
            }
            format!("F{number}")
        }
    })
}

fn single_char(text: &str) -> Option<char> {
    let mut chars = text.chars();
    let first = chars.next()?;
    chars.next().is_none().then_some(first)
}

/// Maps a GPUI keystroke to a Ghostty key event; `None` for Cmd chords, which stay app shortcuts.
pub fn key_input(keystroke: &Keystroke) -> Option<KeyInput> {
    let modifiers = &keystroke.modifiers;
    if modifiers.platform {
        return None;
    }
    let mut shift = modifiers.shift;
    let key = keystroke.key.as_str();
    // macOS reports shift-1 as key "!" with shift cleared; restore the physical key and Shift.
    let base_char = match single_char(key) {
        Some(ch) => match US_SHIFTED.iter().find(|(shifted, _)| *shifted == ch) {
            Some((_, base)) => {
                shift = true;
                Some(*base)
            }
            None => Some(ch.to_ascii_lowercase()),
        },
        None => None,
    };
    let code = match base_char {
        Some(ch) => code_for_char(ch),
        None => code_for_named_key(key),
    };
    let text = if key == "space" {
        " ".to_string()
    } else if base_char.is_some() {
        keystroke
            .key_char
            .clone()
            .filter(|text| single_char(text).is_some_and(|ch| !ch.is_control()))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let mods = (if shift { MOD_SHIFT } else { 0 })
        | (if modifiers.control { MOD_CTRL } else { 0 })
        | (if modifiers.alt { MOD_ALT } else { 0 });
    // Shift and (macOS) Option that composed the typed character are consumed by it.
    let consumed_mods = if modifiers.control || single_char(&text).is_none() {
        0
    } else {
        (if shift { MOD_SHIFT } else { 0 }) | (if modifiers.alt { MOD_ALT } else { 0 })
    };
    let unshifted = match (single_char(&text), base_char) {
        (Some(_), Some(base)) if !modifiers.alt => base as u32,
        (Some(ch), _) => ch as u32,
        (None, Some(base)) => base as u32,
        (None, None) if key == "space" => ' ' as u32,
        (None, None) => 0,
    };
    let key = code.map_or(0, |code| ghostty_key_for_code(&code));
    if key == 0 && text.is_empty() {
        return None;
    }
    Some(KeyInput {
        key,
        mods,
        consumed_mods,
        unshifted,
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_order_matches_the_pinned_native_enum() {
        let header =
            include_str!("../../../../../native/libghostty-vt/include/ghostty/vt/key/event.h");
        let start = header.find("GHOSTTY_KEY_UNIDENTIFIED").unwrap();
        let end = header.find("GHOSTTY_KEY_MAX_VALUE").unwrap();
        let native: Vec<&str> = header[start..end]
            .split("GHOSTTY_KEY_")
            .skip(1)
            .map(|rest| {
                rest.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .next()
                    .unwrap()
            })
            .collect();
        for (code, name) in [
            ("KeyA", "A"),
            ("Enter", "ENTER"),
            ("ArrowUp", "ARROW_UP"),
            ("F24", "F24"),
            ("F25", "F25"),
            ("FnLock", "FN_LOCK"),
            ("PrintScreen", "PRINT_SCREEN"),
            ("Paste", "PASTE"),
        ] {
            let index = native.iter().position(|n| *n == name).unwrap();
            assert_eq!(ghostty_key_for_code(code) as usize, index, "{code}");
        }
    }

    fn stroke(text: &'static str) -> Keystroke {
        Keystroke::parse(text).unwrap()
    }

    #[test]
    fn keystrokes_map_to_ghostty_events() {
        let shifted_one = Keystroke {
            key: "!".into(),
            key_char: Some("!".into()),
            ..Keystroke::default()
        };
        let cases = [
            (
                Keystroke {
                    key_char: Some("a".into()),
                    ..stroke("a")
                },
                KeyInput {
                    key: ghostty_key_for_code("KeyA"),
                    mods: 0,
                    consumed_mods: 0,
                    unshifted: 'a' as u32,
                    text: "a".into(),
                },
            ),
            (
                Keystroke {
                    key_char: Some("A".into()),
                    ..stroke("shift-a")
                },
                KeyInput {
                    key: ghostty_key_for_code("KeyA"),
                    mods: MOD_SHIFT,
                    consumed_mods: MOD_SHIFT,
                    unshifted: 'a' as u32,
                    text: "A".into(),
                },
            ),
            (
                shifted_one,
                KeyInput {
                    key: ghostty_key_for_code("Digit1"),
                    mods: MOD_SHIFT,
                    consumed_mods: MOD_SHIFT,
                    unshifted: '1' as u32,
                    text: "!".into(),
                },
            ),
            (
                stroke("ctrl-c"),
                KeyInput {
                    key: ghostty_key_for_code("KeyC"),
                    mods: MOD_CTRL,
                    consumed_mods: 0,
                    unshifted: 'c' as u32,
                    text: String::new(),
                },
            ),
            (
                stroke("up"),
                KeyInput {
                    key: ghostty_key_for_code("ArrowUp"),
                    ..KeyInput::default()
                },
            ),
            (
                stroke("shift-tab"),
                KeyInput {
                    key: ghostty_key_for_code("Tab"),
                    mods: MOD_SHIFT,
                    ..KeyInput::default()
                },
            ),
            (
                stroke("f5"),
                KeyInput {
                    key: ghostty_key_for_code("F5"),
                    ..KeyInput::default()
                },
            ),
        ];
        for (keystroke, expected) in cases {
            assert_eq!(key_input(&keystroke), Some(expected), "{keystroke:?}");
        }
        assert_eq!(key_input(&stroke("cmd-c")), None);
    }
}
