//! Timeline renderer for notification rows: a `thread_watch` wake reads as one compact line
//! about the session; other notification kinds keep the plain work-row look.

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, FontWeight, Role, Window, div, px};
use t3_chat_rows::{Row, RowBody, WorkStatus};
use t3_state::{Route, ThreadId};
use t3_ui::metrics::{TEXT_MD, TEXT_SM};
use t3_ui::{ActivePalette as _, Badge, Icon, IconName, Tone};

use crate::model::{summary_title, wake_line};

pub(crate) fn render(row: &Row, window: &mut Window, cx: &mut App) -> AnyElement {
    let RowBody::Notification {
        source,
        summary,
        subject: Some(subject),
        subject_status,
    } = &row.body
    else {
        return plain(row, window, cx);
    };
    if source.as_ref() != "thread_watch" {
        return plain(row, window, cx);
    }
    let state = crate::current_state(cx);
    let listed = state.as_ref().and_then(|state| {
        state
            .read(cx)
            .threads
            .iter()
            .find(|thread| thread.id.0 == subject.as_ref())
            .map(|thread| thread.title.clone())
    });
    let title = listed
        .or_else(|| summary_title(summary).map(str::to_owned))
        .unwrap_or_else(|| "A session".into());
    let (headline, label, tone) = wake_line(&title, subject_status.as_deref().unwrap_or(""));
    let p = *cx.palette();
    let (icon, color) = match tone {
        Tone::Success => (IconName::CircleCheck, p.success),
        Tone::Error => (IconName::CircleX, p.error),
        Tone::Warning => (IconName::Bell, p.warning),
        Tone::Info | Tone::Neutral => (IconName::Minus, p.text_muted),
    };
    let open_id = format!("wake.open-{}", row.id);
    let subject = ThreadId(subject.to_string());
    let frame = row.element_id();
    div()
        .id(frame.clone())
        .accessibility_id(frame)
        .role(Role::ListItem)
        .aria_label(format!("{headline}. {label}"))
        .w_full()
        .py_1p5()
        .flex()
        .child(
            div()
                .max_w_full()
                .min_w_0()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_1p5()
                .rounded(px(10.))
                .border_1()
                .border_color(p.border)
                .bg(p.surface)
                .text_size(TEXT_MD)
                .child(Icon::new(icon).size(px(14.)).text_color(color))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text)
                        .child(headline.clone()),
                )
                .child(Badge::new(format!("wake.status-{}", row.id), label).tone(tone))
                .when_some(state, |this, state| {
                    this.child(
                        div()
                            .id(open_id.clone())
                            .accessibility_id(open_id)
                            .role(Role::Link)
                            .aria_label(format!("Open session {title}"))
                            .flex_shrink_0()
                            .text_size(TEXT_SM)
                            .text_color(p.accent)
                            .cursor_pointer()
                            .hover(|style| style.underline())
                            .on_click(move |_, _, cx| {
                                let route = Route::Thread(subject.clone());
                                state.update(cx, |state, cx| state.navigate(route, cx));
                            })
                            .child("Open")
                            .test_support(),
                    )
                }),
        )
        .test_support()
        .into_any_element()
}

fn plain(row: &Row, window: &mut Window, cx: &mut App) -> AnyElement {
    let summary = match &row.body {
        RowBody::Notification { summary, .. } => Some(summary.clone()),
        _ => None,
    };
    let work = Row {
        body: RowBody::Work {
            title: "Notification".into(),
            status: WorkStatus::Completed,
            detail: summary,
        },
        ..row.clone()
    };
    t3_chat_rows::render(&work, window, cx)
}
