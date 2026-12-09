//! Tern theme: the web app's default light/dark color roles (`packages/shared/src/themePalettes.ts`)
//! mapped onto gpui-kit's `Theme`, plus a [`Palette`] for the roles the kit has no slot for.
//!
//! Views read kit colors with `cx.theme()` and Tern-only roles with `cx.palette()`.

use gpui_kit::component::{Theme, ThemeConfig, ThemeMode as KitThemeMode};
use gpui_kit::{App, Global, Hsla, Rgba, Subscription, Window, WindowAppearance, rgb};
use serde_json::json;
use std::rc::Rc;

/// The user's appearance choice. `System` follows macOS and reacts to changes at runtime.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeMode {
    Light,
    Dark,
    #[default]
    System,
}

impl ThemeMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Light => "Light",
            Self::Dark => "Dark",
            Self::System => "System",
        }
    }
}

/// Resolved Tern color roles for the active appearance. Names follow the web theme roles.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub is_dark: bool,
    pub canvas: Hsla,
    pub surface: Hsla,
    pub surface_raised: Hsla,
    pub text: Hsla,
    pub text_muted: Hsla,
    pub border: Hsla,
    pub input: Hsla,
    pub focus: Hsla,
    pub accent: Hsla,
    pub accent_foreground: Hsla,
    /// Neutral hover/pressed fill for quiet controls and rows.
    pub accent_surface: Hsla,
    pub accent_surface_foreground: Hsla,
    pub muted: Hsla,
    pub muted_foreground: Hsla,
    pub error: Hsla,
    pub error_foreground: Hsla,
    pub error_surface: Hsla,
    pub warning: Hsla,
    pub warning_foreground: Hsla,
    pub warning_surface: Hsla,
    pub info: Hsla,
    pub info_foreground: Hsla,
    pub info_surface: Hsla,
    pub success: Hsla,
    pub success_foreground: Hsla,
    pub success_surface: Hsla,
    pub code_background: Hsla,
    pub sidebar: Hsla,
    pub sidebar_foreground: Hsla,
    pub sidebar_muted_foreground: Hsla,
    pub sidebar_row_hover: Hsla,
    pub sidebar_row_active: Hsla,
    pub sidebar_border: Hsla,
    pub terminal_background: Hsla,
    pub terminal_foreground: Hsla,
}

fn hex(value: u32) -> Hsla {
    rgb(value).into()
}

fn css(color: Hsla) -> String {
    let Rgba { r, g, b, a } = color.to_rgb();
    let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}{:02x}",
        byte(r),
        byte(g),
        byte(b),
        byte(a)
    )
}

impl Palette {
    pub fn light() -> Self {
        Self {
            is_dark: false,
            canvas: hex(0xfcfcfc),
            surface: hex(0xffffff),
            surface_raised: hex(0xffffff),
            text: hex(0x27272a),
            text_muted: hex(0x71717b),
            border: hex(0xe4e4e7),
            input: hex(0xd4d4d8),
            focus: hex(0x1b4ed8),
            accent: hex(0x1b4ed8),
            accent_foreground: hex(0xffffff),
            accent_surface: hex(0xf4f4f5),
            accent_surface_foreground: hex(0x18181b),
            muted: hex(0xf4f4f5),
            muted_foreground: hex(0x71717b),
            error: hex(0xfb2c36),
            error_foreground: hex(0xc10007),
            error_surface: hex(0xfcebec),
            warning: hex(0xfe9a00),
            warning_foreground: hex(0xbb4d00),
            warning_surface: hex(0xfcf4e8),
            info: hex(0x1b4ed8),
            info_foreground: hex(0x1b4ed8),
            info_surface: hex(0xe0e6f7),
            success: hex(0x16a34a),
            success_foreground: hex(0x15803d),
            success_surface: hex(0xe8f5ec),
            code_background: hex(0xffffff),
            sidebar: hex(0xfafafa),
            sidebar_foreground: hex(0x27272a),
            sidebar_muted_foreground: hex(0x71717b),
            sidebar_row_hover: hex(0xf1f1f2),
            sidebar_row_active: hex(0xffffff),
            sidebar_border: hex(0xe4e4e7),
            terminal_background: hex(0xfcfcfc),
            terminal_foreground: hex(0x27272a),
        }
    }

    pub fn dark() -> Self {
        Self {
            is_dark: true,
            canvas: hex(0x0a0a0a),
            surface: hex(0x111111),
            surface_raised: hex(0x111111),
            text: hex(0xf5f5f5),
            text_muted: hex(0x818181),
            border: hex(0x1f1f1f),
            input: hex(0x262626),
            focus: hex(0x346bf1),
            accent: hex(0x346bf1),
            accent_foreground: hex(0xffffff),
            accent_surface: hex(0x161616),
            accent_surface_foreground: hex(0xf5f5f5),
            muted: hex(0x141414),
            muted_foreground: hex(0x818181),
            error: hex(0xfb414a),
            error_foreground: hex(0xff6467),
            error_surface: hex(0x301214),
            warning: hex(0xfe9a00),
            warning_foreground: hex(0xffb900),
            warning_surface: hex(0x312108),
            info: hex(0x346bf1),
            info_foreground: hex(0x51a2ff),
            info_surface: hex(0x121b34),
            success: hex(0x22c55e),
            success_foreground: hex(0x4ade80),
            success_surface: hex(0x0f2416),
            code_background: hex(0x111111),
            sidebar: hex(0x000000),
            sidebar_foreground: hex(0xf1f3f7),
            sidebar_muted_foreground: hex(0xa3a3a3),
            sidebar_row_hover: hex(0x131313),
            sidebar_row_active: hex(0x1a1b1b),
            sidebar_border: hex(0x161616),
            terminal_background: hex(0x0a0a0a),
            terminal_foreground: hex(0xf5f5f5),
        }
    }

    /// The gpui-kit theme file for this palette, so kit components draw in Tern colors.
    fn kit_config(&self) -> ThemeConfig {
        let p = self;
        let (name, mode) = if p.is_dark {
            ("Tern Dark", "dark")
        } else {
            ("Tern Light", "light")
        };
        let selection = css(p.accent.opacity(if p.is_dark { 0.35 } else { 0.22 }));
        let primary_hover = css(if p.is_dark {
            hex(0x3061d9)
        } else {
            hex(0x3160db)
        });
        let scrollbar_thumb = css(if p.is_dark {
            hex(0x2e2e2e)
        } else {
            hex(0xd9d9d9)
        });
        let scrollbar_thumb_hover = css(if p.is_dark {
            hex(0x3f3f3f)
        } else {
            hex(0xbfbfbf)
        });
        let colors: Vec<(&str, String)> = vec![
            ("background", css(p.canvas)),
            ("foreground", css(p.text)),
            ("border", css(p.border)),
            ("input.border", css(p.input)),
            ("ring", css(p.focus)),
            ("caret", css(p.text)),
            ("selection.background", selection),
            ("muted.background", css(p.muted)),
            ("muted.foreground", css(p.muted_foreground)),
            ("accent.background", css(p.accent_surface)),
            ("accent.foreground", css(p.accent_surface_foreground)),
            ("primary.background", css(p.accent)),
            ("primary.foreground", css(p.accent_foreground)),
            ("primary.hover.background", primary_hover.clone()),
            ("primary.active.background", primary_hover),
            ("secondary.background", css(p.surface)),
            ("secondary.foreground", css(p.text)),
            ("secondary.hover.background", css(p.accent_surface)),
            ("secondary.active.background", css(p.accent_surface)),
            ("danger.background", css(p.error)),
            ("danger.foreground", "#ffffff".into()),
            ("warning.background", css(p.warning)),
            ("warning.foreground", "#ffffff".into()),
            ("info.background", css(p.info)),
            ("info.foreground", "#ffffff".into()),
            ("success.background", css(p.success)),
            ("success.foreground", "#ffffff".into()),
            ("popover.background", css(p.surface)),
            ("popover.foreground", css(p.text)),
            ("link", css(p.info_foreground)),
            ("link.hover", css(p.info_foreground)),
            ("link.active", css(p.info_foreground)),
            ("list.background", css(p.canvas)),
            ("list.hover.background", css(p.accent_surface)),
            ("list.active.background", css(p.accent_surface)),
            ("list.active.border", css(p.focus)),
            ("list.even.background", css(p.canvas)),
            ("list.head.background", css(p.canvas)),
            ("sidebar.background", css(p.sidebar)),
            ("sidebar.foreground", css(p.sidebar_foreground)),
            ("sidebar.border", css(p.sidebar_border)),
            ("sidebar.accent.background", css(p.sidebar_row_active)),
            ("sidebar.accent.foreground", css(p.sidebar_foreground)),
            ("sidebar.primary.background", css(p.accent)),
            ("sidebar.primary.foreground", css(p.accent_foreground)),
            ("title_bar.background", css(p.canvas)),
            ("title_bar.border", css(p.border)),
            ("status_bar.background", css(p.canvas)),
            ("status_bar.border", css(p.border)),
            ("scrollbar.background", "#00000000".into()),
            ("scrollbar.thumb.background", scrollbar_thumb),
            ("scrollbar.thumb.hover.background", scrollbar_thumb_hover),
            ("skeleton.background", css(p.muted)),
            ("switch.background", css(p.input)),
            ("tab_bar.background", css(p.canvas)),
            ("tab.active.background", css(p.surface)),
            ("tab.active.foreground", css(p.text)),
            ("tab.foreground", css(p.text_muted)),
            ("window.border", css(p.border)),
            (
                "overlay",
                if p.is_dark { "#00000099" } else { "#0000004d" }.into(),
            ),
        ];
        let colors: serde_json::Map<_, _> = colors
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value.into()))
            .collect();
        let config = json!({
            "name": name,
            "mode": mode,
            "font.size": 14.0,
            "radius": 8,
            "radius.lg": 12,
            "shadow": !p.is_dark,
            "colors": colors,
        });
        serde_json::from_value(config).unwrap_or_default()
    }
}

struct TernTheme {
    mode: ThemeMode,
    system_dark: bool,
    palette: Palette,
}

impl Global for TernTheme {}

/// `cx.palette()`: Tern color roles for the active appearance.
pub trait ActivePalette {
    fn palette(&self) -> &Palette;
}

impl ActivePalette for App {
    fn palette(&self) -> &Palette {
        &self.global::<TernTheme>().palette
    }
}

fn is_dark(appearance: WindowAppearance) -> bool {
    matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

pub(crate) fn init(cx: &mut App) {
    let light = Rc::new(Palette::light().kit_config());
    let dark = Rc::new(Palette::dark().kit_config());
    Theme::update(cx, |theme| {
        theme.light_theme = light;
        theme.dark_theme = dark;
    });
    cx.set_global(TernTheme {
        mode: ThemeMode::System,
        system_dark: is_dark(cx.window_appearance()),
        palette: Palette::light(),
    });
    apply(cx);
}

fn apply(cx: &mut App) {
    let tern = cx.global_mut::<TernTheme>();
    let dark = match tern.mode {
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
        ThemeMode::System => tern.system_dark,
    };
    tern.palette = if dark {
        Palette::dark()
    } else {
        Palette::light()
    };
    let kit_mode = if dark {
        KitThemeMode::Dark
    } else {
        KitThemeMode::Light
    };
    Theme::change(kit_mode, None, cx);
}

/// Settings entry point: pick light, dark, or follow the system.
pub fn set_theme_mode(mode: ThemeMode, cx: &mut App) {
    cx.global_mut::<TernTheme>().mode = mode;
    apply(cx);
}

pub fn theme_mode(cx: &App) -> ThemeMode {
    cx.global::<TernTheme>().mode
}

/// Keep the theme in step with the OS appearance while `System` is selected. Hold the
/// subscription for the window's lifetime (`AppLayout` does this for the main window).
pub fn follow_system_appearance(window: &mut Window, cx: &mut App) -> Subscription {
    sync_system_appearance(window.appearance(), cx);
    window.observe_window_appearance(|window, cx| sync_system_appearance(window.appearance(), cx))
}

fn sync_system_appearance(appearance: WindowAppearance, cx: &mut App) {
    let dark = is_dark(appearance);
    let tern = cx.global_mut::<TernTheme>();
    if tern.system_dark != dark {
        tern.system_dark = dark;
        if tern.mode == ThemeMode::System {
            apply(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kit_configs_parse_and_keep_tern_colors() {
        for palette in [Palette::light(), Palette::dark()] {
            let config = palette.kit_config();
            assert_eq!(config.mode.is_dark(), palette.is_dark);
            assert_eq!(
                config.colors.background.as_deref(),
                Some(css(palette.canvas).as_str())
            );
            assert_eq!(
                config.colors.sidebar.as_deref(),
                Some(css(palette.sidebar).as_str())
            );
        }
    }
}
