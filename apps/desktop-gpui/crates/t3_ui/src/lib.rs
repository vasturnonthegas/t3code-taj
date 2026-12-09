//! Tern UI kit: theme, building blocks, app layout and the element-id convention shared by every
//! view crate.
//!
//! Element ids: every interactive element gets `.id(ids::id("area", "thing"))` AND the same
//! string as `.accessibility_id(..)` (the driver's `--id` matches the AX identifier, not the GPUI
//! element id), plus a role and an accessible label. Tests and `t3-drive` find elements by it.
//! Ids are `area.thing` in kebab-case, e.g. `sidebar.new-thread`, `composer.send`. The blocks in
//! [`blocks`] take the id and do this for you.

pub mod blocks;
pub mod gallery;
pub mod ids;
pub mod layout;
pub mod theme;

pub use blocks::{
    Badge, Banner, Card, EmptyState, IconButton, Kbd, ListRow, Panel, SectionHeader, Spinner,
    StatusDot, Tone, ToolbarButton, ToolbarButtonStyle, tooltip, tooltip_with_keys,
};
pub use gpui_kit::component::{Icon, IconName};
pub use layout::AppLayout;
pub use theme::{ActivePalette, Palette, ThemeMode, set_theme_mode, theme_mode};

use gpui_kit::App;

/// User-visible product name. Never use the T3 Code name or marks in this client (TRADEMARK.md).
pub const PRODUCT_NAME: &str = "Tern";

/// Shared sizes. Text sizes are explicit pixels so density does not depend on the rem size.
pub mod metrics {
    use gpui_kit::{Pixels, px};

    pub const TEXT_XS: Pixels = px(11.);
    pub const TEXT_SM: Pixels = px(12.);
    pub const TEXT_MD: Pixels = px(13.);
    pub const TEXT_LG: Pixels = px(15.);
    pub const ROW_HEIGHT: Pixels = px(30.);
    pub const CONTROL_RADIUS: Pixels = px(7.);
    pub const TITLE_BAR_HEIGHT: Pixels = px(40.);
    pub const STATUS_BAR_HEIGHT: Pixels = px(26.);
}

/// Initialize gpui-kit, Tern's theme (following the system appearance) and layout key bindings.
/// Call once before opening windows.
pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
    theme::init(cx);
    layout::init(cx);
}
