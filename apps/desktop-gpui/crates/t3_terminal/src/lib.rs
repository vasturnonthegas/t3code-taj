//! Terminal drawer (lane U-terminal): server PTYs rendered with libghostty-vt.
//!
//! `vt` runs the web's vendored `ghostty-vt.wasm` in wasmi; `session` mirrors one server PTY
//! (`terminal.attach` / write / resize / close) into it; `view` paints the grid; `drawer` hosts
//! the main view with a per-thread tab set below it.

mod drawer;
pub mod keys;
pub mod session;
pub mod view;
pub mod vt;

use gpui_kit::{App, KeyBinding};

pub use drawer::{
    CloseTerminal, DrawerEvent, NewTerminal, NextTerminal, PreviousTerminal, TOGGLE_KEYS,
    TerminalDrawer, Toggle,
};
pub use view::TerminalView;

pub fn init(cx: &mut App) {
    let context = Some(view::KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new(drawer::TOGGLE_KEYS, Toggle, None),
        KeyBinding::new(drawer::NEW_KEYS, NewTerminal, context),
        KeyBinding::new(drawer::CLOSE_KEYS, CloseTerminal, context),
        KeyBinding::new(drawer::PREVIOUS_KEYS, PreviousTerminal, context),
        KeyBinding::new(drawer::NEXT_KEYS, NextTerminal, context),
        // macOS reports cmd-shift-[ as cmd-{ (shift folded into the key).
        KeyBinding::new("cmd-{", PreviousTerminal, context),
        KeyBinding::new("cmd-}", NextTerminal, context),
        KeyBinding::new("cmd-c", view::Copy, context),
        KeyBinding::new("cmd-v", view::Paste, context),
        KeyBinding::new("cmd-a", view::SelectAll, context),
    ]);
    drawer::init_actions(cx);
}
