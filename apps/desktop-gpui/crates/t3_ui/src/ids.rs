//! Stable element ids (`area.thing`) used by the driver, tests and accessibility.

use gpui_kit::SharedString;

/// Build an element id `area.thing`.
pub fn id(area: &str, thing: &str) -> SharedString {
    SharedString::from(format!("{area}.{thing}"))
}

pub const ROOT: &str = "app.root";
pub const SIDEBAR: &str = "app.sidebar";
pub const MAIN: &str = "app.main";
pub const RIGHT_PANEL: &str = "app.right-panel";
pub const STATUS: &str = "app.status";
