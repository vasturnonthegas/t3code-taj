//! Stable element ids (`area.thing`) used by the driver, tests and accessibility.

use gpui_kit::SharedString;
use std::collections::BTreeMap;

/// Build an element id `area.thing`.
pub fn id(area: &str, thing: &str) -> SharedString {
    SharedString::from(format!("{area}.{thing}"))
}

pub const ROOT: &str = "app.root";
pub const TITLEBAR: &str = "app.titlebar";
pub const TITLE: &str = "app.title";
pub const TOGGLE_SIDEBAR: &str = "app.toggle-sidebar";
pub const TOGGLE_RIGHT_PANEL: &str = "app.toggle-right-panel";
pub const SIDEBAR: &str = "app.sidebar";
pub const SIDEBAR_RESIZE: &str = "app.sidebar-resize";
pub const MAIN: &str = "app.main";
pub const RIGHT_PANEL: &str = "app.right-panel";
pub const RIGHT_PANEL_RESIZE: &str = "app.right-panel-resize";
pub const STATUS: &str = "app.status";

/// Every structural id `AppLayout` can render.
pub const STRUCTURAL: &[&str] = &[
    ROOT,
    TITLEBAR,
    TITLE,
    TOGGLE_SIDEBAR,
    TOGGLE_RIGHT_PANEL,
    SIDEBAR,
    SIDEBAR_RESIZE,
    MAIN,
    RIGHT_PANEL,
    RIGHT_PANEL_RESIZE,
    STATUS,
];

/// Debug-only: panic if any `area.thing` id occurs more than once. Feed it the ids a test
/// window observed; ids without a `.` (kit internals) are ignored. A no-op in release builds.
pub fn assert_unique<I, S>(ids: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    if !cfg!(debug_assertions) {
        return;
    }
    let mut counts = BTreeMap::<String, usize>::new();
    for id in ids {
        let id = id.as_ref();
        if id.contains('.') {
            *counts.entry(id.to_owned()).or_default() += 1;
        }
    }
    let duplicates: Vec<_> = counts.into_iter().filter(|(_, n)| *n > 1).collect();
    assert!(
        duplicates.is_empty(),
        "duplicate element ids: {duplicates:?}"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assert_unique_ignores_kit_ids_and_accepts_distinct_ids() {
        assert_unique(["app.main", "app.sidebar", "title-bar", "title-bar"]);
    }

    #[test]
    #[should_panic(expected = "duplicate element ids")]
    fn assert_unique_rejects_duplicates() {
        assert_unique(["app.main", "app.main"]);
    }
}
