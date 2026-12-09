//! Shared pieces of row renderers: the row frame, small buttons, status icons, monospace blocks.

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, ClipboardItem, Div, FontWeight, Hsla, Role, SharedString,
    Stateful, Window, div, px, relative,
};
use t3_chat_model::{ToolStatus, WorkEntry};
use t3_ui::metrics::{TEXT_SM, TEXT_XS};
use t3_ui::{ActivePalette as _, Icon, IconName, Palette, Spinner, tooltip};

use crate::registry::Row;

pub const MESSAGE_TEXT: gpui_kit::Pixels = px(14.);
/// Command output lines drawn when open; earlier lines are summarized (R7 §2 performance).
pub const OUTPUT_TAIL_LINES: usize = 40;
/// Characters of a tool's JSON input or output drawn when open.
pub const JSON_PREVIEW_CHARS: usize = 4_000;

/// The row's frame: id, accessibility id, list-item role and label.
pub fn frame(row: &Row, label: impl Into<SharedString>) -> Stateful<Div> {
    let id = row.element_id();
    div()
        .id(id.clone())
        .accessibility_id(id)
        .role(Role::ListItem)
        .aria_label(label.into())
        .w_full()
}

/// A child id under the row: `timeline.row-<id>.<part>`.
pub fn part_id(row: &Row, part: &str) -> SharedString {
    format!("timeline.row-{}.{part}", row.id).into()
}

pub fn mono(cx: &App) -> SharedString {
    cx.theme().mono_font_family.clone()
}

/// A quiet text button with an icon.
pub fn text_button(
    id: SharedString,
    label: impl Into<SharedString>,
    icon: Option<IconName>,
    p: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id.clone())
        .accessibility_id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .px_2()
        .py_0p5()
        .rounded(px(6.))
        .border_1()
        .border_color(p.border)
        .bg(p.surface)
        .text_size(TEXT_SM)
        .text_color(p.text)
        .cursor_pointer()
        .hover(|style| style.bg(p.muted))
        .when_some(icon, |this, icon| this.child(Icon::new(icon).size(px(12.))))
        .child(label)
        .on_click(on_click)
}

/// A primary (filled) button.
pub fn primary_button(
    id: SharedString,
    label: impl Into<SharedString>,
    p: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id.clone())
        .accessibility_id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .px_2p5()
        .py_0p5()
        .rounded(px(6.))
        .bg(p.accent)
        .text_size(TEXT_SM)
        .font_weight(FontWeight::MEDIUM)
        .text_color(p.accent_foreground)
        .cursor_pointer()
        .hover(|style| style.opacity(0.9))
        .child(label)
        .on_click(on_click)
}

/// An icon-only button that copies `text`.
pub fn copy_button(id: SharedString, text: String, label: &'static str, p: &Palette) -> AnyElement {
    div()
        .id(id.clone())
        .accessibility_id(id)
        .role(Role::Button)
        .aria_label(label)
        .p_1()
        .rounded(px(5.))
        .cursor_pointer()
        .text_color(p.text_muted)
        .hover(|style| style.bg(p.muted).text_color(p.text))
        .tooltip(tooltip(label))
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
        .child(Icon::new(IconName::Copy).size(px(13.)))
        .test_support()
        .into_any_element()
}

pub fn chevron(open: bool, p: &Palette) -> Icon {
    Icon::new(if open {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    })
    .size(px(13.))
    .text_color(p.text_muted)
}

/// The leading status mark of a work line: a spinner while running, else a tone icon.
pub fn status_mark(
    id: SharedString,
    status: Option<ToolStatus>,
    icon: IconName,
    p: &Palette,
) -> AnyElement {
    match status {
        Some(ToolStatus::InProgress) => Spinner::new(id).size(px(13.)).into_any_element(),
        Some(ToolStatus::Failed) => Icon::new(IconName::CircleX)
            .size(px(13.))
            .text_color(p.error)
            .into_any_element(),
        Some(ToolStatus::Declined) => Icon::new(IconName::Ban)
            .size(px(13.))
            .text_color(p.warning)
            .into_any_element(),
        _ => Icon::new(icon)
            .size(px(13.))
            .text_color(p.text_muted)
            .into_any_element(),
    }
}

pub fn status_word(status: Option<ToolStatus>) -> Option<&'static str> {
    match status? {
        ToolStatus::InProgress => Some("Running"),
        ToolStatus::Failed => Some("Failed"),
        ToolStatus::Declined => Some("Declined"),
        ToolStatus::Stopped => Some("Stopped"),
        ToolStatus::Idle | ToolStatus::Completed => None,
    }
}

pub fn status_color(status: Option<ToolStatus>, p: &Palette) -> Hsla {
    match status {
        Some(ToolStatus::Failed) => p.error,
        Some(ToolStatus::Declined) => p.warning,
        Some(ToolStatus::InProgress) => p.info,
        _ => p.text_muted,
    }
}

/// A bordered monospace block. `lines` beyond the tail are summarized above it.
pub fn mono_block(text: &str, tail: usize, cx: &App) -> Div {
    let p = *cx.palette();
    let lines: Vec<&str> = text.lines().collect();
    let skipped = lines.len().saturating_sub(tail);
    let shown = lines[skipped..].join("\n");
    div()
        .w_full()
        .min_w_0()
        .px_2p5()
        .py_1p5()
        .rounded(px(6.))
        .bg(p.code_background)
        .border_1()
        .border_color(p.border)
        .font_family(mono(cx))
        .text_size(TEXT_SM)
        .line_height(px(18.))
        .text_color(p.text)
        .when(skipped > 0, |this| {
            this.child(
                div()
                    .text_color(p.text_muted)
                    .child(format!("… {skipped} earlier lines")),
            )
        })
        .child(div().whitespace_normal().child(shown))
}

/// Absolute paths in one-line summaries keep their last three segments.
pub fn short_paths(text: &str) -> String {
    text.split(' ')
        .map(|word| {
            let segments: Vec<_> = word.split('/').collect();
            if word.starts_with('/') && segments.len() > 4 {
                format!("…/{}", segments[segments.len() - 3..].join("/"))
            } else {
                word.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// First non-empty line, trimmed and capped.
pub fn first_line(text: &str, max: usize) -> Option<String> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(line.chars().take(max).collect())
}

/// `HH:MM` in local time for an ISO timestamp.
pub fn clock(iso: &str) -> Option<String> {
    let time = chrono::DateTime::parse_from_rfc3339(iso).ok()?;
    Some(
        time.with_timezone(&chrono::Local)
            .format("%H:%M")
            .to_string(),
    )
}

/// The label the web draws for a work entry (`workEntryDisplayLabel`, simplified).
pub fn entry_label(entry: &WorkEntry) -> String {
    use t3_chat_model::ItemType;
    let label = match entry.item_type {
        Some(ItemType::Reasoning) => entry
            .detail
            .as_deref()
            .map(|d| d.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| entry.label.clone()),
        _ => match entry.command.as_deref().and_then(|c| first_line(c, 400)) {
            Some(command) => command,
            None => entry.label.clone(),
        },
    };
    short_paths(&label)
}

/// A muted label: value pair line used by inspectors.
pub fn meta_line(label: &'static str, value: impl Into<SharedString>, p: &Palette) -> Div {
    div()
        .flex()
        .flex_row()
        .gap_1p5()
        .text_size(TEXT_XS)
        .child(div().text_color(p.text_muted).child(label))
        .child(div().min_w_0().text_color(p.text).child(value.into()))
}

pub fn max_width(fraction: f32) -> gpui_kit::DefiniteLength {
    relative(fraction)
}
