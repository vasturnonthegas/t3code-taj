//! Every shortcut Tern ships, in one table. Rows owned by another crate are bound by that crate's
//! `init`; this table only binds `t3_app` rows. The tests check the table against the live keymap
//! (each row bound exactly as written, no two actions on one key in one context).

use std::rc::Rc;

use gpui_kit::{App, KeyBinding, KeyBindingContextPredicate, actions};
use serde_json::{Value, json};

actions!(
    tern,
    [
        NewThread,
        OpenSettings,
        About,
        OpenThreadWindow,
        CloseWindow,
        Minimize,
        Zoom,
        ToggleFullScreen,
        PasteAsPlainText,
        ToggleNotifications,
        Hide,
        HideOthers,
        ShowAll,
        Quit,
    ]
);

pub struct Shortcut {
    pub keys: &'static str,
    /// `Action::name()`.
    pub action: &'static str,
    pub context: Option<&'static str>,
    /// Crate whose `init` binds it.
    pub owner: &'static str,
}

const fn row(
    keys: &'static str,
    action: &'static str,
    context: Option<&'static str>,
    owner: &'static str,
) -> Shortcut {
    Shortcut {
        keys,
        action,
        context,
        owner,
    }
}

const APP: &str = "t3_app";
const LAYOUT: Option<&str> = Some("AppLayout");
const COMPOSER: Option<&str> = Some("Composer");
const INPUT: Option<&str> = Some("Input");

pub const KEYMAP: &[Shortcut] = &[
    // App and windows.
    row("cmd-n", "tern::NewThread", None, APP),
    row("cmd-,", "tern::OpenSettings", None, APP),
    row("cmd-alt-o", "tern::OpenThreadWindow", None, APP),
    row("cmd-w", "tern::CloseWindow", None, APP),
    row("cmd-m", "tern::Minimize", None, APP),
    row("ctrl-cmd-f", "tern::ToggleFullScreen", None, APP),
    row("cmd-shift-v", "tern::PasteAsPlainText", None, APP),
    row("cmd-h", "tern::Hide", None, APP),
    row("cmd-alt-h", "tern::HideOthers", None, APP),
    row("cmd-q", "tern::Quit", None, APP),
    row("cmd-shift-o", "orchestrator::Open", None, "t3_orchestrator"),
    // Layout.
    row("cmd-b", "tern_layout::ToggleSidebar", LAYOUT, "t3_ui"),
    row(
        "cmd-alt-b",
        "tern_layout::ToggleRightPanel",
        LAYOUT,
        "t3_ui",
    ),
    // Threads.
    row("cmd-shift-[", "thread::Previous", None, "t3_threads"),
    row("cmd-{", "thread::Previous", None, "t3_threads"),
    row("cmd-shift-]", "thread::Next", None, "t3_threads"),
    row("cmd-}", "thread::Next", None, "t3_threads"),
    row("cmd-1", "thread::Jump1", None, "t3_threads"),
    row("cmd-2", "thread::Jump2", None, "t3_threads"),
    row("cmd-3", "thread::Jump3", None, "t3_threads"),
    row("cmd-4", "thread::Jump4", None, "t3_threads"),
    row("cmd-5", "thread::Jump5", None, "t3_threads"),
    row("cmd-6", "thread::Jump6", None, "t3_threads"),
    row("cmd-7", "thread::Jump7", None, "t3_threads"),
    row("cmd-8", "thread::Jump8", None, "t3_threads"),
    row("cmd-9", "thread::Jump9", None, "t3_threads"),
    // Composer.
    row(
        "cmd-shift-m",
        "composer::OpenModelPicker",
        COMPOSER,
        "t3_composer",
    ),
    row(
        "cmd-shift-e",
        "composer::OpenOptionsPicker",
        COMPOSER,
        "t3_composer",
    ),
    row(
        "cmd-shift-a",
        "composer::OpenRuntimePicker",
        COMPOSER,
        "t3_composer",
    ),
    row("escape", "composer::CloseMenu", COMPOSER, "t3_composer"),
    // Text editing (gpui-kit inputs); the Edit menu shows these.
    row("cmd-z", "input::Undo", INPUT, "gpui-kit"),
    row("cmd-shift-z", "input::Redo", INPUT, "gpui-kit"),
    row("cmd-x", "input::Cut", INPUT, "gpui-kit"),
    row("cmd-c", "input::Copy", INPUT, "gpui-kit"),
    row("cmd-v", "input::Paste", INPUT, "gpui-kit"),
    row("cmd-a", "input::SelectAll", INPUT, "gpui-kit"),
];

/// Binds the `t3_app` rows (the others belong to their owners' `init`).
pub fn bind(cx: &mut App) {
    let mut bindings = Vec::new();
    for shortcut in KEYMAP.iter().filter(|s| s.owner == APP) {
        let predicate = shortcut
            .context
            .and_then(|context| KeyBindingContextPredicate::parse(context).ok())
            .map(Rc::new);
        let binding = cx
            .build_action(shortcut.action, None)
            .map_err(|error| error.to_string())
            .and_then(|action| {
                KeyBinding::load(shortcut.keys, action, predicate, false, None, cx)
                    .map_err(|error| error.to_string())
            });
        match binding {
            Ok(binding) => bindings.push(binding),
            Err(error) => tracing::error!(shortcut.keys, shortcut.action, "keymap: {error}"),
        }
    }
    cx.bind_keys(bindings);
}

/// The table for `t3-drive state` (`/app/shell/keymap`).
pub fn to_json() -> Value {
    KEYMAP
        .iter()
        .map(
            |s| json!({"keys": s.keys, "action": s.action, "context": s.context, "owner": s.owner}),
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{KeyContext, Keystroke, TestAppContext};
    use std::collections::{HashMap, HashSet};

    fn keys_of(binding: &KeyBinding, cx: &App) -> String {
        let os = cx.platform_info().os;
        binding
            .keystrokes()
            .iter()
            .map(|keystroke| keystroke.unparse(os))
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn normalized(keys: &str, cx: &App) -> String {
        let os = cx.platform_info().os;
        keys.split_whitespace()
            .map(|key| Keystroke::parse_with_os(key, os).unwrap().unparse(os))
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn context_of(binding: &KeyBinding) -> Option<String> {
        binding.predicate().map(|predicate| predicate.to_string())
    }

    fn live_keymap(cx: &mut TestAppContext) -> Vec<(String, String, Option<String>)> {
        cx.update(|cx| {
            crate::init_crates(cx);
            let keymap = cx.key_bindings();
            let keymap = keymap.borrow();
            keymap
                .bindings()
                .map(|binding| {
                    (
                        keys_of(binding, cx),
                        binding.action().name().to_owned(),
                        context_of(binding),
                    )
                })
                .collect()
        })
    }

    #[gpui_kit::test]
    fn focused_terminal_owns_its_keys(cx: &mut TestAppContext) {
        cx.update(crate::init_crates);
        let resolve = |keys: &str, contexts: &[&str], cx: &mut TestAppContext| {
            cx.update(|cx| {
                let os = cx.platform_info().os;
                let stack: Vec<KeyContext> = contexts
                    .iter()
                    .map(|c| KeyContext::parse(c).unwrap())
                    .collect();
                let keymap = cx.key_bindings();
                let keymap = keymap.borrow();
                let (bindings, _) = keymap
                    .bindings_for_input(&[Keystroke::parse_with_os(keys, os).unwrap()], &stack);
                bindings
                    .first()
                    .map(|binding| binding.action().name().to_owned())
            })
        };
        let terminal = ["AppLayout", "TerminalDrawer", "Terminal"];
        let composer = ["AppLayout", "Composer"];
        let cases = [
            ("cmd-n", &terminal[..], "terminal::NewTerminal"),
            ("cmd-w", &terminal[..], "terminal::CloseTerminal"),
            ("cmd-n", &composer[..], "tern::NewThread"),
            ("cmd-w", &composer[..], "tern::CloseWindow"),
        ];
        for (keys, contexts, action) in cases {
            assert_eq!(
                resolve(keys, contexts, cx).as_deref(),
                Some(action),
                "{keys} in {contexts:?}"
            );
        }
    }

    #[gpui_kit::test]
    fn every_row_is_bound_as_written(cx: &mut TestAppContext) {
        let live = live_keymap(cx);
        for shortcut in KEYMAP {
            let keys = cx.update(|cx| normalized(shortcut.keys, cx));
            let context = shortcut.context.map(str::to_owned);
            assert!(
                live.iter()
                    .any(|(k, a, c)| *k == keys && a == shortcut.action && *c == context),
                "{} → {} ({:?}) is not bound by {}",
                shortcut.keys,
                shortcut.action,
                shortcut.context,
                shortcut.owner,
            );
        }
        // App bindings never drift from the table.
        let table: HashSet<(String, &str)> = KEYMAP
            .iter()
            .map(|s| (cx.update(|cx| normalized(s.keys, cx)), s.action))
            .collect();
        for (keys, action, _) in &live {
            if action.starts_with("tern::") {
                assert!(
                    table.contains(&(keys.clone(), action.as_str())),
                    "{keys} → {action} is bound but missing from KEYMAP"
                );
            }
        }
    }

    #[gpui_kit::test]
    fn no_key_does_two_things_in_one_context(cx: &mut TestAppContext) {
        let live = live_keymap(cx);
        let mut seen: HashMap<(String, Option<String>), String> = HashMap::new();
        for (keys, action, context) in live {
            if let Some(other) = seen.insert((keys.clone(), context.clone()), action.clone()) {
                assert_eq!(other, action, "{keys} in {context:?} is bound twice");
            }
        }
    }

    #[gpui_kit::test]
    fn app_shortcuts_are_not_shadowed_by_inputs(cx: &mut TestAppContext) {
        let live = live_keymap(cx);
        for shortcut in KEYMAP.iter().filter(|s| s.context.is_none()) {
            let keys = cx.update(|cx| normalized(shortcut.keys, cx));
            let shadows: Vec<_> = live
                .iter()
                // Deliberate overrides, as in web's defaults: the focused terminal owns cmd-n/cmd-w/
                // cmd-shift-[ (`terminalFocus`), the open model menu owns cmd-1..9 (`modelPickerOpen`).
                .filter(|(k, a, c)| {
                    *k == keys
                        && a != shortcut.action
                        && c.as_deref()
                            .is_some_and(|c| c != "Terminal" && !c.starts_with("ComposerModelMenu"))
                })
                .collect();
            assert!(
                shadows.is_empty(),
                "{} → {} is shadowed by {shadows:?}",
                shortcut.keys,
                shortcut.action
            );
        }
    }
}
