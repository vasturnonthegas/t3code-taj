//! Event rows (`V2LifecycleRow.tsx`, `TimelineV2EventRow.tsx`): forks, handoffs, stop requests
//! and results, created threads, subagents, and the secret / link / feedback / handoff request
//! cards. Request cards are display-only here: answering them needs flows (secret entry,
//! machine pairing) this client does not have yet.

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Div, FontWeight, Hsla, SharedString, div, px};
use serde_json::Value;
use t3_chat_model::{Projected, RowKind};
use t3_protocol::{
    OrchestrationV2TurnItem as TurnItem, OrchestrationV2TurnItemStatus as ItemStatus,
};
use t3_ui::metrics::{TEXT_MD, TEXT_SM, TEXT_XS};
use t3_ui::{ActivePalette as _, Badge, Icon, IconName, Palette, Spinner, Tone};

use crate::common::{first_line, frame, part_id, text_button};
use crate::registry::Row;

fn status(status: &ItemStatus) -> (&'static str, Tone) {
    match status {
        ItemStatus::Running | ItemStatus::Pending => ("Running", Tone::Info),
        ItemStatus::Waiting => ("Waiting", Tone::Warning),
        ItemStatus::Completed => ("Done", Tone::Success),
        ItemStatus::Failed => ("Failed", Tone::Error),
        ItemStatus::Cancelled | ItemStatus::Interrupted => ("Stopped", Tone::Neutral),
        _ => ("Idle", Tone::Neutral),
    }
}

fn line(icon: IconName, color: Hsla, text: String, p: &Palette) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .text_size(TEXT_SM)
        .text_color(p.text_muted)
        .child(Icon::new(icon).size(px(13.)).text_color(color))
        .child(div().min_w_0().truncate().child(text))
}

fn card(p: &Palette) -> Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap_1p5()
        .px_3()
        .py_2p5()
        .rounded(px(10.))
        .border_1()
        .border_color(p.border)
        .bg(p.surface)
}

fn card_header(icon: IconName, color: Hsla, title: String, p: &Palette) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .child(Icon::new(icon).size(px(14.)).text_color(color))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(TEXT_MD)
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.text)
                .child(title),
        )
}

fn open_thread_button(row: &Row, part: &str, thread_id: String, cx: &App) -> Option<AnyElement> {
    let host = row.host.clone()?;
    let p = *cx.palette();
    Some(
        text_button(
            part_id(row, part),
            "Open thread",
            Some(IconName::ArrowRight),
            &p,
            move |_, _, cx| host.update(cx, |host, cx| host.open_thread(&thread_id, cx)),
        )
        .test_support()
        .into_any_element(),
    )
}

fn json(value: &impl serde::Serialize) -> Value {
    serde_json::to_value(value).unwrap_or_default()
}

pub fn event(row: &Row, cx: &mut App) -> AnyElement {
    let RowKind::Event {
        projected,
        subagents,
        ..
    } = &row.model.kind
    else {
        return div().into_any_element();
    };
    let p = *cx.palette();
    let item = &*projected.item;
    let (label, body): (String, AnyElement) = match item {
        TurnItem::Subagent(_) => {
            let all: Vec<&Projected> = std::iter::once(projected).chain(subagents).collect();
            (
                format!("{} subagents", all.len()),
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .children(
                        all.into_iter()
                            .enumerate()
                            .map(|(i, s)| subagent(row, i, s, cx)),
                    )
                    .into_any_element(),
            )
        }
        TurnItem::Fork(f) => {
            let target = Some(f.target_thread_id.as_str().to_owned());
            let text = match &target {
                Some(_) if f.thread_id.as_str() != target.as_deref().unwrap_or_default() => {
                    "Forked into a new thread".to_owned()
                }
                _ => "Forked from another thread".to_owned(),
            };
            let open = target.and_then(|t| open_thread_button(row, "open", t, cx));
            (
                text.clone(),
                line(IconName::Redo2, p.text_muted, text, &p)
                    .when_some(open, |this, open| this.child(open))
                    .into_any_element(),
            )
        }
        TurnItem::Handoff(h) => {
            let to = h
                .to_model
                .clone()
                .unwrap_or_else(|| h.to_provider_instance_id.as_str().to_owned());
            let text = format!("Handed off to {to}");
            (
                text.clone(),
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(line(IconName::Replace, p.info, text, &p))
                    .when_some(
                        h.summary.as_deref().and_then(|s| first_line(s, 300)),
                        |this, summary| {
                            this.child(
                                div()
                                    .ml_5()
                                    .text_size(TEXT_SM)
                                    .text_color(p.text_muted)
                                    .child(summary),
                            )
                        },
                    )
                    .into_any_element(),
            )
        }
        TurnItem::RunInterruptRequest(r) => {
            let text = first_line(&r.message, 200).unwrap_or_else(|| "Stop requested".into());
            let waiting = matches!(r.status, ItemStatus::Pending | ItemStatus::Running);
            (
                text.clone(),
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .when(waiting, |this| {
                        this.child(Spinner::new(part_id(row, "spinner")).size(px(12.)))
                    })
                    .child(line(IconName::Pause, p.warning, text, &p))
                    .when(r.unresponsive_at.is_some(), |this| {
                        this.child(
                            div()
                                .text_size(TEXT_XS)
                                .text_color(p.warning)
                                .child("The agent is not responding"),
                        )
                    })
                    .into_any_element(),
            )
        }
        TurnItem::RunInterruptResult(r) => {
            let text = first_line(&r.message, 200).unwrap_or_else(|| "Stopped".into());
            (
                text.clone(),
                line(IconName::Square, p.text_muted, text, &p).into_any_element(),
            )
        }
        TurnItem::ThreadCreated(t) => {
            let title = t
                .title
                .clone()
                .unwrap_or_else(|| "Started a new thread".to_owned());
            let target = json(t)
                .get("targetThreadId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let open = target.and_then(|id| open_thread_button(row, "open", id, cx));
            (
                title.clone(),
                card(&p)
                    .child(card_header(IconName::Plus, p.info, title, &p))
                    .child(
                        div()
                            .text_size(TEXT_SM)
                            .text_color(p.text_muted)
                            .child(format!(
                                "{} · {}",
                                t.target_provider_instance_id.as_str(),
                                t.target_model
                            )),
                    )
                    .when_some(open, |this, open| this.child(div().flex().child(open)))
                    .into_any_element(),
            )
        }
        TurnItem::SecretRequest(s) => request_card(
            row,
            IconName::Asterisk,
            format!("Secret requested: {}", s.label),
            Some(s.reason.clone()),
            &s.status,
            cx,
        ),
        TurnItem::LinkRequest(l) => request_card(
            row,
            IconName::Network,
            l.label
                .clone()
                .map_or_else(|| "Link a machine".to_owned(), |l| format!("Link {l}")),
            Some(l.reason.clone()),
            &l.status,
            cx,
        ),
        TurnItem::FeedbackRequest(f) => {
            let preview = json(&f.preview);
            let summary = preview
                .get("summary")
                .or_else(|| preview.get("title"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            request_card(
                row,
                IconName::ThumbsUp,
                "Send feedback".to_owned(),
                summary,
                &f.status,
                cx,
            )
        }
        TurnItem::HandoffRequest(h) => request_card(
            row,
            IconName::Replace,
            h.label
                .clone()
                .map_or_else(|| "Move this thread".to_owned(), |l| format!("Move to {l}")),
            h.continuation_prompt
                .as_deref()
                .and_then(|s| first_line(s, 200)),
            &h.status,
            cx,
        ),
        other => {
            use t3_chat_model::TurnItemExt as _;
            let text = other
                .title()
                .map(str::to_owned)
                .unwrap_or_else(|| other.item_type().map_or("Event", |t| t.as_str()).to_owned());
            (
                text.clone(),
                line(IconName::Info, p.text_muted, text, &p).into_any_element(),
            )
        }
    };
    frame(row, label)
        .py_1p5()
        .child(body)
        .test_support()
        .into_any_element()
}

fn request_card(
    row: &Row,
    icon: IconName,
    title: String,
    detail: Option<String>,
    item_status: &ItemStatus,
    cx: &mut App,
) -> (String, AnyElement) {
    let p = *cx.palette();
    let pending = matches!(
        item_status,
        ItemStatus::Pending | ItemStatus::Waiting | ItemStatus::Running
    );
    let (word, tone) = if pending {
        ("Waiting", Tone::Warning)
    } else {
        status(item_status)
    };
    (
        title.clone(),
        card(&p)
            .child(
                card_header(
                    icon,
                    if pending { p.warning } else { p.text_muted },
                    title,
                    &p,
                )
                .child(Badge::new(part_id(row, "status"), word).tone(tone)),
            )
            .when_some(detail, |this, detail| {
                this.child(
                    div()
                        .text_size(TEXT_SM)
                        .text_color(p.text_muted)
                        .child(detail),
                )
            })
            .when(pending, |this| {
                this.child(
                    div()
                        .text_size(TEXT_XS)
                        .text_color(p.text_muted)
                        .child("Answer this request from the web app."),
                )
            })
            .into_any_element(),
    )
}

fn subagent(row: &Row, index: usize, projected: &Projected, cx: &mut App) -> AnyElement {
    let TurnItem::Subagent(s) = &*projected.item else {
        return div().into_any_element();
    };
    let p = *cx.palette();
    let (word, tone) = status(&s.status);
    let title = s
        .title
        .clone()
        .or_else(|| first_line(&s.prompt, 120))
        .unwrap_or_else(|| "Subagent".into());
    let child = json(s)
        .get("childThreadId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let open = child.and_then(|id| open_thread_button(row, &format!("open-{index}"), id, cx));
    let id: SharedString = format!("timeline.subagent-{}", s.id.as_str()).into();
    card(&p)
        .id(id.clone())
        .accessibility_id(id)
        .role(gpui_kit::Role::Group)
        .aria_label(format!("Subagent {title}, {word}"))
        .child(
            card_header(IconName::Bot, p.info, title, &p)
                .child(Badge::new(part_id(row, &format!("status-{index}")), word).tone(tone)),
        )
        .child(
            div()
                .text_size(TEXT_XS)
                .text_color(p.text_muted)
                .child(format!(
                    "{} · {}",
                    s.driver.as_str(),
                    s.provider_instance_id.as_str()
                )),
        )
        .when_some(
            s.progress.as_deref().and_then(|t| first_line(t, 240)),
            |this, progress| {
                this.child(div().text_size(TEXT_SM).text_color(p.text).child(progress))
            },
        )
        .when_some(
            s.result.as_deref().and_then(|t| first_line(t, 240)),
            |this, result| {
                this.child(
                    div()
                        .text_size(TEXT_SM)
                        .text_color(p.text_muted)
                        .child(result),
                )
            },
        )
        .when_some(open, |this, open| this.child(div().flex().child(open)))
        .test_support()
        .into_any_element()
}
