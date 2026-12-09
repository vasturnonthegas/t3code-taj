//! Composer (lane C-composer): write a prompt, pick provider instance + model + options + modes,
//! start a thread or continue one, queue or steer while a turn runs, and stop a run.
//!
//! - [`ComposerView`] is the GPUI view. `ComposerView::new` follows `AppState::route` (a thread
//!   route continues that thread, anything else drafts a new thread); `with_target` pins it to a
//!   thread or to a new-thread draft in a project. It emits [`ComposerEvent`].
//! - The editor is gpui-kit's `Textarea` (IME, UTF-16 ranges, undo); its Markdown string is the
//!   model. Enter sends, Shift+Enter breaks the line, `mod+enter` sends the alternate action while
//!   a turn runs, and Enter during an IME composition never sends.
//! - Pure parts, each with tests: [`dispatch`] (send rules and wire commands, ported from
//!   `client-runtime`), [`catalog`] (pickers from the server config), [`runs`] (the thread's
//!   runs and queue from `subscribeThread`) and [`draft`] (drafts, history, large pastes).

pub mod catalog;
pub mod dispatch;
pub mod draft;
pub mod runs;
mod view;

pub use view::{
    CloseMenu, ComposerEvent, ComposerTarget, ComposerView, JumpToModel, OpenModelPicker,
    OpenOptionsPicker, OpenRuntimePicker, ToggleInteractionMode,
};

use gpui_kit::{App, KeyBinding};

pub(crate) const KEY_CONTEXT: &str = "Composer";

pub fn init(cx: &mut App) {
    let mac = cx.platform_info().is_mac();
    let [model, options, runtime] = if mac {
        ["cmd-shift-m", "cmd-shift-e", "cmd-shift-a"]
    } else {
        ["ctrl-shift-m", "ctrl-shift-e", "ctrl-shift-a"]
    };
    cx.bind_keys([
        KeyBinding::new(model, OpenModelPicker, Some(KEY_CONTEXT)),
        KeyBinding::new(options, OpenOptionsPicker, Some(KEY_CONTEXT)),
        KeyBinding::new(runtime, OpenRuntimePicker, Some(KEY_CONTEXT)),
        KeyBinding::new("escape", CloseMenu, Some(KEY_CONTEXT)),
    ]);
    let jump_keys = if mac {
        [
            "cmd-1", "cmd-2", "cmd-3", "cmd-4", "cmd-5", "cmd-6", "cmd-7", "cmd-8", "cmd-9",
        ]
    } else {
        [
            "ctrl-1", "ctrl-2", "ctrl-3", "ctrl-4", "ctrl-5", "ctrl-6", "ctrl-7", "ctrl-8",
            "ctrl-9",
        ]
    };
    // Context-free bindings (the sidebar's `mod+1..9`) rank as the deepest context, so these must
    // match at the focused search field to tie, and win by binding after `t3_threads::init`.
    let context = format!("{} > Input", view::MODEL_MENU_KEY_CONTEXT);
    cx.bind_keys(
        jump_keys
            .into_iter()
            .enumerate()
            .map(|(index, key)| KeyBinding::new(key, JumpToModel { index }, Some(&context))),
    );
}
