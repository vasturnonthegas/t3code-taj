//! The macOS menu bar. Items carry the same actions as [`crate::keymap`], so the menu shows
//! each shortcut from the live keymap.

use gpui_kit::component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
use gpui_kit::{App, Menu, MenuItem, OsAction, OwnedMenu, OwnedMenuItem, SystemMenuType};
use serde_json::{Value, json};
use t3_ui::PRODUCT_NAME;
use t3_ui::layout::{ToggleRightPanel, ToggleSidebar};

use crate::keymap::*;

pub fn menus(notifications: bool) -> Vec<Menu> {
    vec![
        Menu::new(PRODUCT_NAME).items([
            MenuItem::action(format!("About {PRODUCT_NAME}"), About),
            MenuItem::separator(),
            MenuItem::action("Settings\u{2026}", OpenSettings),
            MenuItem::action("Notifications", ToggleNotifications).checked(notifications),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action(format!("Hide {PRODUCT_NAME}"), Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action(format!("Quit {PRODUCT_NAME}"), Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("New Thread", NewThread),
            MenuItem::action("Open Orchestrator", t3_orchestrator::Open),
            MenuItem::action("Open Thread in New Window", OpenThreadWindow),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", Undo, OsAction::Undo),
            MenuItem::os_action("Redo", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::action("Paste as Plain Text", PasteAsPlainText),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
        ]),
        Menu::new("View").items([
            MenuItem::action("Toggle Sidebar", ToggleSidebar),
            MenuItem::action("Toggle Side Panel", ToggleRightPanel),
            MenuItem::separator(),
            MenuItem::action("Toggle Full Screen", ToggleFullScreen),
        ]),
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
        ]),
        Menu::new("Help").items([MenuItem::action(format!("About {PRODUCT_NAME}"), About)]),
    ]
}

/// The installed menu bar for `t3-drive state` (`/app/shell/menus`).
pub fn installed(cx: &App) -> Value {
    fn item(item: &OwnedMenuItem) -> Value {
        match item {
            OwnedMenuItem::Separator => json!("-"),
            OwnedMenuItem::Submenu(menu) => json!({"submenu": menu_json(menu)}),
            OwnedMenuItem::SystemMenu(menu) => json!(menu.name.to_string()),
            OwnedMenuItem::Action { name, checked, .. } if *checked => {
                json!(format!("{name} \u{2713}"))
            }
            OwnedMenuItem::Action { name, .. } => json!(name.to_string()),
        }
    }
    fn menu_json(menu: &OwnedMenu) -> Value {
        json!({"name": menu.name.to_string(), "items": menu.items.iter().map(item).collect::<Vec<_>>()})
    }
    cx.get_menus()
        .map(|menus| menus.iter().map(menu_json).collect())
        .unwrap_or(Value::Null)
}
