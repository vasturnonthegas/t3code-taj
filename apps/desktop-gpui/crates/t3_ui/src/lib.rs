//! Tern UI kit: theme, app layout and the element-id convention shared by every view crate.
//!
//! Element ids: every interactive element gets `.id(ids::id("area", "thing"))` AND the same
//! string as `.accessibility_id(..)` (the driver's `--id` matches the AX identifier, not the GPUI
//! element id), plus a role and an accessible label. Tests and `t3-drive` find elements by it.
//! Ids are `area.thing` in kebab-case, e.g. `sidebar.new-thread`, `composer.send`.

pub mod ids;
pub mod layout;

use gpui_kit::App;

/// User-visible product name. Never use the T3 Code name or marks in this client (TRADEMARK.md).
pub const PRODUCT_NAME: &str = "Tern";

/// Initialize gpui-kit and Tern's theme. Call once before opening windows.
pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
}
