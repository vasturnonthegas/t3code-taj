//! Message rows: user bubbles with attachment and context chips, assistant Markdown, the
//! assistant meta line (copy, time), proposed plan cards and sent messages.

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Div, FontWeight, SharedString, Window, div, px};
use serde_json::Value;
use t3_chat_model::{ChatMessage, Role, RowKind};
use t3_protocol::OrchestrationV2PlanArtifactProposedPlanStatus as PlanStatus;
use t3_ui::metrics::{TEXT_SM, TEXT_XS};
use t3_ui::{ActivePalette as _, Badge, Icon, IconName, Palette, Tone};

use crate::common::{
    MESSAGE_TEXT, chevron, clock, copy_button, frame, max_width, part_id, text_button,
};
use crate::registry::Row;

/// Plans longer than this many lines start collapsed to a preview.
const PLAN_PREVIEW_LINES: usize = 14;

pub fn message(row: &Row, _window: &mut Window, cx: &mut App) -> AnyElement {
    let RowKind::Message {
        message,
        suppress_empty_response,
        show_assistant_meta,
        show_assistant_copy_button,
        assistant_copy_streaming,
        ..
    } = &row.model.kind
    else {
        return div().into_any_element();
    };
    match message.role {
        Role::User => user_message(row, message, cx),
        Role::Assistant => {
            let meta = show_assistant_meta
                .then_some(*show_assistant_copy_button && !*assistant_copy_streaming);
            assistant_message(row, message, *suppress_empty_response, meta, cx)
        }
        Role::System => system_message(row, message, cx),
    }
}

fn chip(icon: IconName, label: String, p: &Palette) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .max_w(px(260.))
        .px_1p5()
        .py_0p5()
        .rounded(px(5.))
        .border_1()
        .border_color(p.border)
        .bg(p.surface)
        .text_size(TEXT_XS)
        .text_color(p.text_muted)
        .child(Icon::new(icon).size(px(11.)))
        .child(div().min_w_0().truncate().child(label))
}

fn json_label(value: &Value) -> Option<String> {
    [
        "label", "title", "name", "path", "fileName", "url", "kind", "type",
    ]
    .iter()
    .find_map(|key| value.get(*key).and_then(Value::as_str))
    .map(str::to_owned)
}

fn user_message(row: &Row, message: &ChatMessage, cx: &mut App) -> AnyElement {
    let p = *cx.palette();
    let attachments: Vec<(bool, String)> = message
        .attachments
        .iter()
        .filter_map(|a| serde_json::to_value(a).ok())
        .map(|a| {
            let image = a.get("type").and_then(Value::as_str) == Some("image");
            (image, json_label(&a).unwrap_or_else(|| "attachment".into()))
        })
        .collect();
    let context: Vec<String> = message
        .context
        .as_ref()
        .and_then(|c| serde_json::to_value(c).ok())
        .and_then(|c| c.get("records").and_then(Value::as_array).cloned())
        .into_iter()
        .flatten()
        .filter_map(|record| json_label(&record))
        .collect();
    let group = SharedString::from(format!("user-msg-{}", row.id));
    let text = message.text.clone();
    frame(row, "Your message")
        .group(group.clone())
        .py_1p5()
        .flex()
        .flex_col()
        .items_end()
        .gap_1()
        .when(!context.is_empty() || !attachments.is_empty(), |this| {
            this.child(
                div()
                    .max_w(max_width(0.82))
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .justify_end()
                    .gap_1()
                    .children(
                        context
                            .into_iter()
                            .map(|label| chip(IconName::Asterisk, label, &p)),
                    )
                    .children(attachments.into_iter().map(|(image, label)| {
                        chip(
                            if image {
                                IconName::Frame
                            } else {
                                IconName::FileText
                            },
                            label,
                            &p,
                        )
                    })),
            )
        })
        .when(!message.text.trim().is_empty(), |this| {
            this.child(
                div()
                    .max_w(max_width(0.82))
                    .px_3p5()
                    .py_2()
                    .rounded(px(14.))
                    .bg(p.surface_raised)
                    .border_1()
                    .border_color(p.border)
                    .text_size(MESSAGE_TEXT)
                    .line_height(px(21.))
                    .text_color(p.text)
                    .child(t3_richtext::markdown(
                        part_id(row, "text"),
                        text.clone(),
                        cx,
                    )),
            )
        })
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .invisible()
                .group_hover(group, |style| style.visible())
                .text_size(TEXT_XS)
                .text_color(p.text_muted)
                .children(clock(&message.created_at))
                .child(copy_button(part_id(row, "copy"), text, "Copy message", &p)),
        )
        .test_support()
        .into_any_element()
}

/// `meta` is `Some(copyable)` when this message ends its turn and no work row follows it.
fn assistant_message(
    row: &Row,
    message: &ChatMessage,
    suppress_empty: bool,
    meta: Option<bool>,
    cx: &mut App,
) -> AnyElement {
    let p = *cx.palette();
    let empty = message.text.trim().is_empty();
    let label = if message.streaming {
        "Assistant message, streaming"
    } else {
        "Assistant message"
    };
    frame(row, label)
        .py_1p5()
        .text_size(MESSAGE_TEXT)
        .line_height(px(22.))
        .text_color(p.text)
        .when(!empty, |this| {
            this.child(t3_richtext::markdown(
                part_id(row, "text"),
                message.text.clone(),
                cx,
            ))
        })
        .when(empty && message.streaming, |this| {
            this.child(div().text_color(p.text_muted).child("Writing…"))
        })
        .when(empty && !message.streaming && !suppress_empty, |this| {
            this.child(
                div()
                    .text_size(TEXT_SM)
                    .text_color(p.text_muted)
                    .child("No response text."),
            )
        })
        .when_some(meta, |this, copyable| {
            this.child(meta_line(row, message, copyable, &p).pt_1())
        })
        .test_support()
        .into_any_element()
}

fn system_message(row: &Row, message: &ChatMessage, cx: &mut App) -> AnyElement {
    let p = *cx.palette();
    frame(row, "System message")
        .py_1()
        .flex()
        .flex_row()
        .gap_2()
        .text_size(TEXT_SM)
        .text_color(p.text_muted)
        .child(Icon::new(IconName::Info).size(px(13.)))
        .child(div().min_w_0().child(message.text.clone()))
        .test_support()
        .into_any_element()
}

pub fn assistant_meta(row: &Row, cx: &mut App) -> AnyElement {
    let RowKind::AssistantMeta {
        message,
        show_assistant_copy_button,
        assistant_copy_streaming,
        ..
    } = &row.model.kind
    else {
        return div().into_any_element();
    };
    let p = *cx.palette();
    let copyable = *show_assistant_copy_button && !*assistant_copy_streaming;
    frame(row, "Response details")
        .pb_2()
        .child(meta_line(row, message, copyable, &p))
        .test_support()
        .into_any_element()
}

fn meta_line(row: &Row, message: &ChatMessage, copyable: bool, p: &Palette) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1p5()
        .text_size(TEXT_XS)
        .text_color(p.text_muted)
        .when(copyable, |this| {
            this.child(copy_button(
                part_id(row, "copy"),
                message.text.clone(),
                "Copy response",
                p,
            ))
        })
        .children(clock(&message.updated_at))
}

pub fn proposed_plan(row: &Row, cx: &mut App) -> AnyElement {
    let RowKind::ProposedPlan { plan } = &row.model.kind else {
        return div().into_any_element();
    };
    let p = *cx.palette();
    let key = format!("plan:{}", plan.id.as_str());
    let long = plan.plan_markdown.lines().count() > PLAN_PREVIEW_LINES;
    let open = !long
        || row
            .host
            .as_ref()
            .is_some_and(|host| host.read(cx).is_open(&key));
    let body = if open {
        plan.plan_markdown.clone()
    } else {
        plan.plan_markdown
            .lines()
            .take(PLAN_PREVIEW_LINES)
            .collect::<Vec<_>>()
            .join("\n")
    };
    let (status, tone) = match plan.status {
        PlanStatus::Completed => ("Completed", Tone::Success),
        PlanStatus::Superseded => ("Superseded", Tone::Neutral),
        PlanStatus::Active => ("Active", Tone::Info),
        _ => ("Draft", Tone::Neutral),
    };
    let toggle = row.host.clone().filter(|_| long).map(|host| {
        let (row_id, key) = (row.id.to_string(), key.clone());
        text_button(
            part_id(row, "plan-toggle"),
            if open { "Show less" } else { "Show full plan" },
            None,
            &p,
            move |_, _, cx| host.update(cx, |host, cx| host.toggle_entry(&row_id, &key, None, cx)),
        )
    });
    frame(row, format!("Proposed plan, {status}"))
        .py_2()
        .child(
            div()
                .w_full()
                .rounded(px(10.))
                .border_1()
                .border_color(p.border)
                .bg(p.surface)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .border_b_1()
                        .border_color(p.border)
                        .child(Icon::new(IconName::Map).size(px(14.)).text_color(p.info))
                        .child(
                            div()
                                .flex_1()
                                .text_size(TEXT_SM)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.text)
                                .child("Plan"),
                        )
                        .child(Badge::new(part_id(row, "plan-status"), status).tone(tone))
                        .child(copy_button(
                            part_id(row, "plan-copy"),
                            plan.plan_markdown.clone(),
                            "Copy plan",
                            &p,
                        )),
                )
                .child(
                    div()
                        .px_3p5()
                        .py_2p5()
                        .text_size(MESSAGE_TEXT)
                        .line_height(px(21.))
                        .text_color(p.text)
                        .child(t3_richtext::markdown(part_id(row, "plan"), body, cx)),
                )
                .when_some(toggle, |this, toggle| {
                    this.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .px_3()
                            .pb_2()
                            .child(chevron(open, &p))
                            .child(toggle.test_support()),
                    )
                }),
        )
        .test_support()
        .into_any_element()
}

pub fn sent_message(row: &Row, cx: &mut App) -> AnyElement {
    let RowKind::SentMessage { text } = &row.model.kind else {
        return div().into_any_element();
    };
    let p = *cx.palette();
    frame(row, "Message sent to another thread")
        .py_1p5()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1p5()
                .text_size(TEXT_SM)
                .text_color(p.text_muted)
                .child(Icon::new(IconName::ArrowRight).size(px(13.)))
                .child("Sent a message"),
        )
        .child(
            div()
                .ml_5()
                .pl_3()
                .border_l_2()
                .border_color(p.border)
                .text_size(TEXT_SM)
                .text_color(p.text)
                .child(t3_richtext::markdown(
                    part_id(row, "text"),
                    text.clone(),
                    cx,
                )),
        )
        .test_support()
        .into_any_element()
}
