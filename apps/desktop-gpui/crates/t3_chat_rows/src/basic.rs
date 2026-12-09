//! Basic row renderers: user message, assistant message as plain text, and a generic work row.
//! Lane C-items replaces them with rich renderers (Markdown, tool cards).

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, FontWeight, Role, Window, div, px};
use t3_ui::metrics::{TEXT_MD, TEXT_SM};
use t3_ui::{ActivePalette as _, Icon, IconName};

use crate::registry::{
    self, ASSISTANT_MESSAGE, NOTIFICATION, Row, RowBody, USER_MESSAGE, WORK, WorkStatus,
};

const MESSAGE_TEXT: gpui_kit::Pixels = px(14.);

pub(crate) fn register_basic_rows(cx: &mut App) {
    registry::register(USER_MESSAGE, user_message, cx);
    registry::register(ASSISTANT_MESSAGE, assistant_message, cx);
    registry::register(WORK, work, cx);
    registry::register(NOTIFICATION, notification, cx);
}

/// Draws a notification as a finished work row titled "Notification".
pub fn notification(row: &Row, window: &mut Window, cx: &mut App) -> AnyElement {
    let RowBody::Notification { summary, .. } = &row.body else {
        return fallback(row, cx);
    };
    let row = Row {
        body: RowBody::Work {
            title: "Notification".into(),
            status: WorkStatus::Completed,
            detail: Some(summary.clone()),
        },
        ..row.clone()
    };
    work(&row, window, cx)
}

fn frame(row: &Row, label: String) -> gpui_kit::Stateful<gpui_kit::Div> {
    let id = row.element_id();
    div()
        .id(id.clone())
        .accessibility_id(id)
        .role(Role::ListItem)
        .aria_label(label)
        .w_full()
        .py_1p5()
}

pub fn user_message(row: &Row, _window: &mut Window, cx: &mut App) -> AnyElement {
    let RowBody::UserMessage { text } = &row.body else {
        return fallback(row, cx);
    };
    let p = *cx.palette();
    frame(row, "Your message".into())
        .flex()
        .flex_row()
        .justify_end()
        .child(
            div()
                .max_w(gpui_kit::relative(0.82))
                .px_3p5()
                .py_2()
                .rounded(px(14.))
                .bg(p.surface_raised)
                .border_1()
                .border_color(p.border)
                .text_size(MESSAGE_TEXT)
                .text_color(p.text)
                .child(text.clone()),
        )
        .test_support()
        .into_any_element()
}

pub fn assistant_message(row: &Row, _window: &mut Window, cx: &mut App) -> AnyElement {
    let RowBody::AssistantMessage { text, streaming } = &row.body else {
        return fallback(row, cx);
    };
    let p = *cx.palette();
    let label = if *streaming {
        "Assistant message, streaming"
    } else {
        "Assistant message"
    };
    frame(row, label.into())
        .py_2()
        .text_size(MESSAGE_TEXT)
        .line_height(px(22.))
        .text_color(p.text)
        .child(text.clone())
        .when(*streaming && text.is_empty(), |this| {
            this.child(div().text_color(p.text_muted).child("Thinking…"))
        })
        .test_support()
        .into_any_element()
}

pub fn work(row: &Row, _window: &mut Window, cx: &mut App) -> AnyElement {
    let RowBody::Work {
        title,
        status,
        detail,
    } = &row.body
    else {
        return fallback(row, cx);
    };
    let p = *cx.palette();
    let (icon, color) = match status {
        WorkStatus::Completed => (IconName::CircleCheck, p.text_muted),
        WorkStatus::Failed => (IconName::CircleX, p.error),
        WorkStatus::Stopped => (IconName::Minus, p.text_muted),
        WorkStatus::Running | WorkStatus::Pending => (IconName::LoaderCircle, p.info),
        WorkStatus::Waiting => (IconName::Bell, p.warning),
    };
    frame(row, format!("{title}, {}", status.label()))
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .min_w_0()
        .text_size(TEXT_MD)
        .child(Icon::new(icon).size(px(14.)).text_color(color))
        .child(
            div()
                .flex_shrink_1()
                .min_w_0()
                .max_w(gpui_kit::relative(0.6))
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.text)
                .child(title.clone()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(TEXT_SM)
                .text_color(p.text_muted)
                .children(detail.clone()),
        )
        .when(
            matches!(
                status,
                WorkStatus::Running | WorkStatus::Waiting | WorkStatus::Failed
            ),
            |this| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .text_size(TEXT_SM)
                        .text_color(color)
                        .child(status.label()),
                )
            },
        )
        .test_support()
        .into_any_element()
}

pub(crate) fn fallback(row: &Row, cx: &mut App) -> AnyElement {
    let p = *cx.palette();
    frame(row, row.kind().into())
        .text_size(TEXT_SM)
        .text_color(p.text_muted)
        .child(row.kind())
        .test_support()
        .into_any_element()
}
