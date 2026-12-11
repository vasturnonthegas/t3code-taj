//! Phase 1 palette (dark). Settings-driven themes arrive with Phase 2.

use gpui::Rgba;

const fn hex(value: u32) -> Rgba {
    Rgba {
        r: ((value >> 16) & 0xff) as f32 / 255.0,
        g: ((value >> 8) & 0xff) as f32 / 255.0,
        b: (value & 0xff) as f32 / 255.0,
        a: 1.0,
    }
}

pub const BACKGROUND: Rgba = hex(0x14161a);
pub const SIDEBAR: Rgba = hex(0x0f1114);
pub const BORDER: Rgba = hex(0x23262d);
pub const TEXT: Rgba = hex(0xe6e8ec);
pub const MUTED: Rgba = hex(0xb4b9c2);
pub const DIM: Rgba = hex(0x8b919c);
pub const ACCENT: Rgba = hex(0x4f8cff);
pub const WARNING: Rgba = hex(0xe0a03c);
pub const DANGER: Rgba = hex(0xe5605a);
pub const USER_BUBBLE: Rgba = hex(0x1e2229);
pub const SELECTED: Rgba = hex(0x232834);
pub const HOVER: Rgba = hex(0x1a1e26);
pub const TRANSPARENT: Rgba = Rgba {
    r: 0.0,
    g: 0.0,
    b: 0.0,
    a: 0.0,
};

pub const UI_FONT: &str = "Helvetica";
pub const MONO_FONT: &str = "Menlo";
