//! Every Tern building block on one page, for `cargo run -p t3_ui --example gallery` and the T1
//! test. Later lanes: copy from here.

use crate::blocks::{
    Badge, Banner, Card, EmptyState, IconButton, Kbd, ListRow, Panel, SectionHeader, Spinner,
    StatusDot, Tone, ToolbarButton, ToolbarButtonStyle, tooltip_with_keys,
};
use crate::metrics::{TEXT_LG, TEXT_MD, TEXT_SM};
use crate::theme::{
    ActivePalette as _, ThemeMode, follow_system_appearance, set_theme_mode, theme_mode,
};
use gpui_kit::component::IconName;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, FontWeight, IntoElement, Render, Role, SharedString, Subscription, Window,
    div, px,
};

const THREADS: &[(&str, &str)] = &[
    ("Fix flaky checkpoint test", "2m"),
    ("Port the composer to GPUI", "1h"),
    ("Orchestrator: nightly triage", "3h"),
    (
        "Upgrade gpui-kit to the next weekly snapshot and fix the fallout",
        "1d",
    ),
];

pub struct Gallery {
    active_row: usize,
    banner_visible: bool,
    _appearance: Subscription,
}

impl Gallery {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            active_row: 0,
            banner_visible: true,
            _appearance: follow_system_appearance(window, cx),
        }
    }

    fn theme_button(&self, mode: ThemeMode, cx: &mut Context<Self>) -> impl IntoElement {
        let id = SharedString::from(format!("gallery.theme-{}", mode.label().to_lowercase()));
        let icon = match mode {
            ThemeMode::Light => Some(IconName::Sun),
            ThemeMode::Dark => Some(IconName::Moon),
            ThemeMode::System => None,
        };
        ToolbarButton::new(id, mode.label())
            .when_some(icon, ToolbarButton::icon)
            .selected(theme_mode(cx) == mode)
            .on_click(move |_, _, cx| set_theme_mode(mode, cx))
    }

    fn buttons(&self) -> impl IntoElement {
        Card::new("gallery.buttons")
            .title("Buttons")
            .description("IconButton for icon-only actions, ToolbarButton for labelled ones.")
            .child(
                row()
                    .child(
                        IconButton::new("gallery.icon-new", IconName::Plus, "New thread")
                            .keys("cmd-n"),
                    )
                    .child(IconButton::new(
                        "gallery.icon-search",
                        IconName::Search,
                        "Search",
                    ))
                    .child(IconButton::new(
                        "gallery.icon-settings",
                        IconName::Settings,
                        "Settings",
                    ))
                    .child(
                        IconButton::new(
                            "gallery.icon-selected",
                            IconName::PanelRight,
                            "Side panel",
                        )
                        .selected(true),
                    )
                    .child(
                        IconButton::new("gallery.icon-disabled", IconName::Copy, "Copy")
                            .disabled(true),
                    ),
            )
            .child(
                row()
                    .child(
                        ToolbarButton::new("gallery.button-ghost", "Ghost").icon(IconName::Inbox),
                    )
                    .child(
                        ToolbarButton::new("gallery.button-outline", "Outline")
                            .style(ToolbarButtonStyle::Outline),
                    )
                    .child(
                        ToolbarButton::new("gallery.button-primary", "Send")
                            .icon(IconName::ArrowUp)
                            .style(ToolbarButtonStyle::Primary),
                    )
                    .child(
                        ToolbarButton::new("gallery.button-danger", "Stop")
                            .style(ToolbarButtonStyle::Danger),
                    )
                    .child(
                        ToolbarButton::new("gallery.button-loading", "Working")
                            .style(ToolbarButtonStyle::Outline)
                            .loading(true),
                    ),
            )
    }

    fn list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.palette();
        let rows: Vec<AnyElement> = THREADS
            .iter()
            .enumerate()
            .map(|(index, (title, age))| {
                let row = ListRow::new(SharedString::from(format!("gallery.row-{index}")), *title)
                    .active(index == self.active_row)
                    .detail(*age)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.active_row = index;
                        cx.notify();
                    }));
                match index {
                    0 => row.trailing(Badge::new("gallery.row-0-badge", "3").tone(Tone::Info)),
                    1 => row.trailing(StatusDot::new("gallery.row-1-dot", Tone::Info, "Running")),
                    2 => row.trailing(StatusDot::new(
                        "gallery.row-2-dot",
                        Tone::Warning,
                        "Waiting for approval",
                    )),
                    _ => row,
                }
                .into_any_element()
            })
            .collect();
        Card::new("gallery.list")
            .title("List rows")
            .description("SectionHeader + ListRow: hover, active, detail and trailing slots.")
            .child(
                div()
                    .p_2()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(p.sidebar_border)
                    .bg(p.sidebar)
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(SectionHeader::new("gallery.section", "Threads").action(
                        IconButton::new("gallery.section-add", IconName::Plus, "New thread"),
                    ))
                    .children(rows)
                    .child(
                        ListRow::new("gallery.row-settings", "Settings")
                            .icon(IconName::Settings)
                            .trailing(Kbd::new("gallery.row-settings-kbd", "cmd-,")),
                    ),
            )
    }

    fn status(&self) -> impl IntoElement {
        let tones = [
            (Tone::Neutral, "Idle"),
            (Tone::Info, "Running"),
            (Tone::Success, "Done"),
            (Tone::Warning, "Needs input"),
            (Tone::Error, "Failed"),
        ];
        Card::new("gallery.status")
            .title("Badges, status, keys")
            .description("Badge, StatusDot, Spinner, Kbd and the tooltip helper.")
            .child(row().children(tones.iter().map(|(tone, label)| {
                Badge::new(
                    SharedString::from(format!(
                        "gallery.badge-{}",
                        label.to_lowercase().replace(' ', "-")
                    )),
                    *label,
                )
                .tone(*tone)
            })))
            .child(row().gap_4().children(tones.iter().map(|(tone, label)| {
                let slug = label.to_lowercase().replace(' ', "-");
                row()
                    .gap_1p5()
                    .child(StatusDot::new(
                        SharedString::from(format!("gallery.dot-{slug}")),
                        *tone,
                        *label,
                    ))
                    .child(caption(*label))
            })))
            .child(
                row()
                    .gap_4()
                    .child(
                        row()
                            .gap_1p5()
                            .child(Spinner::new("gallery.spinner"))
                            .child(caption("Loading")),
                    )
                    .child(Kbd::new("gallery.kbd-palette", "cmd-k"))
                    .child(Kbd::new("gallery.kbd-send", "cmd-enter"))
                    .child(Kbd::new("gallery.kbd-label", "Esc"))
                    .child(
                        div()
                            .id("gallery.tooltip-target")
                            .accessibility_id("gallery.tooltip-target")
                            .role(Role::Button)
                            .aria_label("Hover for a tooltip")
                            .tooltip(tooltip_with_keys("Open command palette", "cmd-k"))
                            .child(caption("Hover me")),
                    ),
            )
    }

    fn banners(&self, cx: &mut Context<Self>) -> impl IntoElement {
        Card::new("gallery.banners")
            .title("Banners")
            .description("Info, warning and error strips with actions and dismiss.")
            .when(self.banner_visible, |card| {
                card.child(
                    Banner::new("gallery.banner-info", Tone::Info, "Update available")
                        .description("Restart Tern to use version 0.2.")
                        .action(
                            ToolbarButton::new("gallery.banner-info-restart", "Restart")
                                .style(ToolbarButtonStyle::Outline),
                        )
                        .on_dismiss(cx.listener(|this, _, _, cx| {
                            this.banner_visible = false;
                            cx.notify();
                        })),
                )
            })
            .child(
                Banner::new(
                    "gallery.banner-warning",
                    Tone::Warning,
                    "Reconnecting to the server",
                )
                .description("Attempt 3 of 10. Your work is saved."),
            )
            .child(
                Banner::new(
                    "gallery.banner-error",
                    Tone::Error,
                    "Provider failed to start",
                )
                .description("codex exited with status 1. See the server log for details.")
                .action(
                    ToolbarButton::new("gallery.banner-error-retry", "Retry")
                        .style(ToolbarButtonStyle::Outline),
                ),
            )
    }

    fn surfaces(&self) -> impl IntoElement {
        Card::new("gallery.surfaces")
            .title("Panel and EmptyState")
            .description("Panel frames the right panel; EmptyState fills views with no content.")
            .child(
                div()
                    .h(px(220.))
                    .rounded(px(10.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(gpui_kit::transparent_black())
                    .child(
                        Panel::new("gallery.panel", "Thread details")
                            .action(IconButton::new(
                                "gallery.panel-close",
                                IconName::Close,
                                "Close panel",
                            ))
                            .child(
                                EmptyState::new("gallery.empty", IconName::Inbox, "No threads yet")
                                    .description("Start a thread to see it here.")
                                    .action(
                                        ToolbarButton::new("gallery.empty-new", "New thread")
                                            .icon(IconName::Plus)
                                            .style(ToolbarButtonStyle::Primary),
                                    ),
                            ),
                    ),
            )
    }
}

fn row() -> gpui_kit::Div {
    div().flex().flex_row().flex_wrap().items_center().gap_2()
}

fn caption(text: &'static str) -> impl IntoElement {
    div().text_size(TEXT_SM).child(text)
}

impl Render for Gallery {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.palette();
        div()
            .id("gallery.root")
            .size_full()
            .flex()
            .flex_col()
            .bg(p.canvas)
            .text_color(p.text)
            .text_size(TEXT_MD)
            .child(
                div()
                    .h(px(52.))
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px_6()
                    .border_b_1()
                    .border_color(p.border)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_baseline()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(TEXT_LG)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(format!("{} building blocks", crate::PRODUCT_NAME)),
                            )
                            .child(
                                div()
                                    .text_size(TEXT_SM)
                                    .text_color(p.text_muted)
                                    .child(if p.is_dark { "Dark" } else { "Light" }),
                            ),
                    )
                    .child(
                        row()
                            .gap_1()
                            .child(self.theme_button(ThemeMode::Light, cx))
                            .child(self.theme_button(ThemeMode::Dark, cx))
                            .child(self.theme_button(ThemeMode::System, cx)),
                    ),
            )
            .child(
                div()
                    .id("gallery.scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_6()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_start()
                            .gap_4()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_4()
                                    .child(self.buttons())
                                    .child(self.list(cx))
                                    .child(self.status()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_4()
                                    .child(self.banners(cx))
                                    .child(self.surfaces()),
                            ),
                    ),
            )
    }
}
