//! Work rows: tool-call groups with per-entry inspectors (commands with live output, file
//! changes, searches, tools, todos, reasoning, approvals, questions, notices, errors, wakes),
//! live work, working/thinking indicators, group toggles, viewed images, turn and attempt folds,
//! and context compaction.

use std::path::PathBuf;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Div, Entity, FontWeight, ObjectFit, Role, SharedString, div, img, px,
};
use serde_json::Value;
use t3_chat_model::{ItemType, RowKind, ToolStatus, WorkEntry};
use t3_protocol::{
    OrchestrationV2TurnItem as TurnItem, OrchestrationV2TurnItemStatus as ItemStatus,
};
use t3_ui::metrics::{TEXT_MD, TEXT_SM, TEXT_XS};
use t3_ui::{ActivePalette as _, Badge, Icon, IconName, Spinner, Tone};

use crate::common::{
    JSON_PREVIEW_CHARS, OUTPUT_TAIL_LINES, chevron, entry_label, first_line, frame, meta_line,
    mono, mono_block, part_id, primary_button, short_paths, status_color, status_mark, status_word,
    text_button,
};
use crate::host::{Detail, RowHost, body_omitted};
use crate::registry::{Notification, Row};

fn entry_icon(entry: &WorkEntry) -> IconName {
    match entry.item_type {
        Some(ItemType::Reasoning) => IconName::BookOpen,
        Some(ItemType::CommandExecution) => IconName::SquareTerminal,
        Some(ItemType::FileChange) => IconName::FileText,
        Some(ItemType::FileSearch) => IconName::Search,
        Some(ItemType::WebSearch) => IconName::Globe,
        Some(ItemType::TodoList) => IconName::Check,
        Some(ItemType::ApprovalRequest) => IconName::TriangleAlert,
        Some(ItemType::UserInputRequest) => IconName::Info,
        Some(ItemType::Notification) => IconName::Bell,
        Some(ItemType::SystemNotice) => IconName::Info,
        Some(ItemType::Error) => IconName::CircleAlert,
        Some(ItemType::Subagent) => IconName::Bot,
        Some(ItemType::DynamicTool) => IconName::Cpu,
        _ => IconName::Asterisk,
    }
}

/// Whether the entry opens an inspector.
fn inspectable(entry: &WorkEntry) -> bool {
    let Some(item) = entry.item() else {
        return entry.detail.is_some();
    };
    match item {
        TurnItem::Reasoning(r) => !r.text.trim().is_empty() || r.text_omitted == Some(true),
        TurnItem::CommandExecution(_)
        | TurnItem::FileChange(_)
        | TurnItem::FileSearch(_)
        | TurnItem::WebSearch(_)
        | TurnItem::DynamicTool(_)
        | TurnItem::TodoList(_)
        | TurnItem::UserInputRequest(_)
        | TurnItem::Subagent(_) => true,
        TurnItem::Notification(n) => n.detail.is_some() || n.detail_truncated == Some(true),
        // Drawn as their own line, card or message row, or not shown in work groups.
        TurnItem::UserMessage(_)
        | TurnItem::AssistantMessage(_)
        | TurnItem::ProposedPlan(_)
        | TurnItem::ApprovalRequest(_)
        | TurnItem::Checkpoint(_)
        | TurnItem::RunInterruptRequest(_)
        | TurnItem::RunInterruptResult(_)
        | TurnItem::SystemNotice(_)
        | TurnItem::Error(_)
        | TurnItem::Compaction(_)
        | TurnItem::Handoff(_)
        | TurnItem::Fork(_)
        | TurnItem::ThreadCreated(_)
        | TurnItem::SecretRequest(_)
        | TurnItem::LinkRequest(_)
        | TurnItem::FeedbackRequest(_)
        | TurnItem::HandoffRequest(_)
        | TurnItem::Unrecognized(_) => false,
    }
}

fn entry_dom_id(entry: &WorkEntry) -> SharedString {
    format!("timeline.entry-{}", entry.id).into()
}

pub fn work_group(row: &Row, cx: &mut App) -> AnyElement {
    let RowKind::Work { entries, .. } = &row.model.kind else {
        return div().into_any_element();
    };
    let shown: Vec<&WorkEntry> = entries
        .iter()
        .filter(|e| {
            e.item_type != Some(ItemType::Reasoning)
                || e.detail.as_deref().is_some_and(|d| !d.trim().is_empty())
        })
        .collect();
    let label = match shown.len() {
        1 => "Activity, 1 step".to_owned(),
        n => format!("Activity, {n} steps"),
    };
    frame(row, label)
        .py_0p5()
        .flex()
        .flex_col()
        .children(shown.into_iter().map(|entry| work_entry(row, entry, cx)))
        .test_support()
        .into_any_element()
}

/// One work entry: its line, and its inspector when open.
fn work_entry(row: &Row, entry: &WorkEntry, cx: &mut App) -> AnyElement {
    let p = *cx.palette();
    let host = row.host.clone();
    let open = host
        .as_ref()
        .is_some_and(|host| host.read(cx).is_open(&entry.id));
    if let Some(item) = entry.item() {
        match item {
            TurnItem::ApprovalRequest(a) if is_pending(&a.status) => {
                return approval_card(row, entry, item, cx);
            }
            TurnItem::Error(e) if e.status == ItemStatus::Failed => {
                return error_line(entry, item, cx);
            }
            TurnItem::Notification(_) => {
                if let Some(wake) = Notification::from_item(item)
                    .filter(|n| n.source.as_ref() == "thread_watch" && n.subject.is_some())
                {
                    return wake_line(&wake, &host, cx);
                }
            }
            TurnItem::SystemNotice(n) => return notice_line(entry, &n.message, cx),
            _ => {}
        }
    }
    let can_open = host.is_some() && inspectable(entry);
    let status = entry.tool_lifecycle_status;
    let label = entry_label(entry);
    let word = status_word(status);
    let id = entry_dom_id(entry);
    let header = div()
        .id(id.clone())
        .accessibility_id(id.clone())
        .role(if can_open { Role::Button } else { Role::Group })
        .aria_label(match word {
            Some(word) => format!("{label}, {word}"),
            None => label.clone(),
        })
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .h(px(26.))
        .px_1()
        .rounded(px(6.))
        .min_w_0()
        .text_size(TEXT_MD)
        .when(can_open, |this| {
            this.cursor_pointer().hover(|style| style.bg(p.muted))
        })
        .child(status_mark(
            format!("{id}.spinner").into(),
            status,
            entry_icon(entry),
            &p,
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(if entry.item_type == Some(ItemType::Reasoning) {
                    p.text_muted
                } else {
                    p.text
                })
                .child(label),
        )
        .when_some(word, |this, word| {
            this.child(
                div()
                    .flex_shrink_0()
                    .text_size(TEXT_XS)
                    .text_color(status_color(status, &p))
                    .child(word),
            )
        })
        .when(can_open, |this| this.child(chevron(open, &p)));
    let header = match (&host, can_open) {
        (Some(host), true) => {
            let host = host.clone();
            let (row_id, entry_id) = (row.id.to_string(), entry.id.clone());
            let item = entry.item().cloned();
            header.on_click(move |_, _, cx| {
                host.update(cx, |host, cx| {
                    host.toggle_entry(&row_id, &entry_id, item.as_ref(), cx)
                })
            })
        }
        _ => header,
    };
    div()
        .w_full()
        .flex()
        .flex_col()
        .child(header.test_support())
        .when(open, |this| {
            this.child(
                div()
                    .ml(px(26.))
                    .mb_1p5()
                    .mt_0p5()
                    .child(inspector(row, entry, cx)),
            )
        })
        .into_any_element()
}

fn is_pending(status: &ItemStatus) -> bool {
    matches!(
        status,
        ItemStatus::Pending | ItemStatus::Waiting | ItemStatus::Running
    )
}

/// The open body of an entry, by item type. Omitted bodies show while they load.
fn inspector(row: &Row, entry: &WorkEntry, cx: &mut App) -> AnyElement {
    let p = *cx.palette();
    let Some(raw) = entry.item() else {
        return div()
            .text_size(TEXT_SM)
            .text_color(p.text_muted)
            .children(entry.detail.clone())
            .into_any_element();
    };
    let host = row.host.as_ref().map(|host| host.read(cx));
    let item = host.map_or(raw, |host| host.resolved(raw)).clone();
    let loading = host.and_then(|host| {
        use t3_chat_model::TurnItemExt as _;
        match host.detail(raw.id().as_str()) {
            Some(Detail::Loading) if body_omitted(raw) => Some("Loading details…".to_owned()),
            Some(Detail::Failed(error)) => Some(error.clone()),
            _ => None,
        }
    });
    let output = match &item {
        TurnItem::CommandExecution(c) => host.and_then(|host| host.output(c.id.as_str())).cloned(),
        _ => None,
    };
    let body: AnyElement = match &item {
        TurnItem::CommandExecution(c) => {
            let text = output
                .as_ref()
                .map(|o| o.text.clone())
                .or_else(|| c.output.clone())
                .unwrap_or_default();
            let running = output.as_ref().is_some_and(|o| o.running) || is_pending(&c.status);
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(mono_block(&format!("$ {}", c.input), 6, cx))
                .when(!text.trim().is_empty(), |this| {
                    this.child(mono_block(text.trim_end(), OUTPUT_TAIL_LINES, cx))
                })
                .when(text.trim().is_empty() && running, |this| {
                    this.child(
                        div()
                            .text_size(TEXT_SM)
                            .text_color(p.text_muted)
                            .child("Waiting for output…"),
                    )
                })
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .when_some(c.exit_code, |this, code| {
                            this.child(
                                Badge::new(
                                    format!("timeline.entry-{}.exit", entry.id),
                                    format!("Exit {code}"),
                                )
                                .tone(if code == 0 {
                                    Tone::Success
                                } else {
                                    Tone::Error
                                }),
                            )
                        })
                        .when(output.as_ref().is_some_and(|o| o.truncated), |this| {
                            this.child(
                                div()
                                    .text_size(TEXT_XS)
                                    .text_color(p.text_muted)
                                    .child("Earlier output was trimmed"),
                            )
                        })
                        .when_some(output.as_ref().and_then(|o| o.error.clone()), |this, e| {
                            this.child(div().text_size(TEXT_XS).text_color(p.error).child(e))
                        }),
                )
                .into_any_element()
        }
        TurnItem::FileChange(f) => file_change(entry, f, cx),
        TurnItem::Reasoning(r) => div()
            .text_size(TEXT_SM)
            .line_height(px(20.))
            .text_color(p.text_muted)
            .child(t3_richtext::markdown(
                format!("timeline.entry-{}.md", entry.id),
                r.text.clone(),
                cx,
            ))
            .into_any_element(),
        TurnItem::FileSearch(s) => {
            let results: Vec<String> = s
                .results
                .iter()
                .flatten()
                .filter_map(|r| serde_json::to_value(r).ok())
                .filter_map(|r| {
                    r.get("path")
                        .or_else(|| r.get("fileName"))
                        .and_then(Value::as_str)
                        .map(short_paths)
                })
                .collect();
            list_block(
                s.pattern.as_deref().map(|pat| format!("Pattern: {pat}")),
                results,
                "No matches",
                cx,
            )
        }
        TurnItem::WebSearch(w) => {
            let results: Vec<String> = w
                .results
                .iter()
                .flatten()
                .filter_map(|r| serde_json::to_value(r).ok())
                .map(|r| {
                    let title = r.get("title").and_then(Value::as_str).unwrap_or_default();
                    let url = r.get("url").and_then(Value::as_str).unwrap_or_default();
                    if title.is_empty() {
                        url.to_owned()
                    } else {
                        format!("{title} — {url}")
                    }
                })
                .collect();
            let queries = w
                .patterns
                .as_ref()
                .map(|q| format!("Searched: {}", q.join(", ")));
            list_block(queries, results, "No results", cx)
        }
        TurnItem::DynamicTool(t) => {
            let input = pretty(&t.input);
            let output = t.output.as_ref().map(pretty);
            div()
                .flex()
                .flex_col()
                .gap_1()
                .when_some(t.tool_name.clone(), |this, name| {
                    this.child(meta_line("Tool", name, &p))
                })
                .when(!input.is_empty() && input != "null", |this| {
                    this.child(mono_block(&input, OUTPUT_TAIL_LINES, cx))
                })
                .when_some(output, |this, output| {
                    this.child(meta_line("Output", "", &p)).child(mono_block(
                        &output,
                        OUTPUT_TAIL_LINES,
                        cx,
                    ))
                })
                .into_any_element()
        }
        TurnItem::TodoList(todo) => div()
            .flex()
            .flex_col()
            .gap_0p5()
            .text_size(TEXT_SM)
            .when_some(todo.explanation.clone(), |this, text| {
                this.child(div().text_color(p.text_muted).child(text))
            })
            .children(todo.steps.iter().map(|step| {
                let status = step.status.as_str();
                let (icon, color) = match status {
                    "completed" => (IconName::CircleCheck, p.success),
                    "in_progress" | "inProgress" => (IconName::LoaderCircle, p.info),
                    _ => (IconName::Square, p.text_muted),
                };
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .child(Icon::new(icon).size(px(12.)).text_color(color))
                    .child(
                        div()
                            .min_w_0()
                            .text_color(if status == "completed" {
                                p.text_muted
                            } else {
                                p.text
                            })
                            .when(status == "completed", |this| this.line_through())
                            .child(step.text.clone()),
                    )
            }))
            .into_any_element(),
        TurnItem::UserInputRequest(u) => question_body(row, entry, u, cx),
        TurnItem::Subagent(s) => div()
            .flex()
            .flex_col()
            .gap_1()
            .text_size(TEXT_SM)
            .child(div().text_color(p.text).child(s.prompt.clone()))
            .when_some(s.result.clone(), |this, result| {
                this.child(mono_block(&result, OUTPUT_TAIL_LINES, cx))
            })
            .into_any_element(),
        TurnItem::Notification(n) => div()
            .text_size(TEXT_SM)
            .text_color(p.text_muted)
            .whitespace_normal()
            .child(n.detail.clone().unwrap_or_else(|| n.summary.clone()))
            .into_any_element(),
        _ => div()
            .text_size(TEXT_SM)
            .text_color(p.text_muted)
            .children(entry.detail.clone())
            .into_any_element(),
    };
    div()
        .flex()
        .flex_col()
        .gap_1()
        .when_some(loading, |this, note| {
            this.child(
                div()
                    .text_size(TEXT_XS)
                    .text_color(p.text_muted)
                    .child(note),
            )
        })
        .child(body)
        .into_any_element()
}

fn pretty(value: &Value) -> String {
    let text = match value {
        Value::String(text) => text.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    };
    if text.chars().count() > JSON_PREVIEW_CHARS {
        let cut: String = text.chars().take(JSON_PREVIEW_CHARS).collect();
        format!("{cut}\n…")
    } else {
        text
    }
}

fn list_block(header: Option<String>, items: Vec<String>, empty: &str, cx: &App) -> AnyElement {
    let p = *cx.palette();
    let total = items.len();
    div()
        .flex()
        .flex_col()
        .gap_0p5()
        .text_size(TEXT_SM)
        .when_some(header, |this, header| {
            this.child(div().text_color(p.text_muted).child(header))
        })
        .when(items.is_empty(), |this| {
            this.child(div().text_color(p.text_muted).child(empty.to_owned()))
        })
        .children(items.into_iter().take(20).map(|item| {
            div()
                .min_w_0()
                .truncate()
                .font_family(mono(cx))
                .text_size(TEXT_XS)
                .text_color(p.text)
                .child(item)
        }))
        .when(total > 20, |this| {
            this.child(
                div()
                    .text_size(TEXT_XS)
                    .text_color(p.text_muted)
                    .child(format!("and {} more", total - 20)),
            )
        })
        .into_any_element()
}

/// Paths with `+/-` counts. The full diff belongs to the diff panel: "Open diff" calls the
/// handler installed with [`crate::set_open_diff_handler`] and is hidden without one.
fn file_change(
    entry: &WorkEntry,
    change: &t3_protocol::OrchestrationV2TurnItemFileChange,
    cx: &mut App,
) -> AnyElement {
    let p = *cx.palette();
    let mut paths: Vec<(String, String)> = change
        .changes
        .iter()
        .flatten()
        .map(|c| (c.operation.clone(), short_paths(&c.path)))
        .collect();
    if paths.is_empty() {
        paths.push(("edit".into(), short_paths(&change.file_name)));
    }
    let counts = |this: Div| {
        this.when_some(change.additions, |this, n| {
            this.child(div().text_color(p.success).child(format!("+{n}")))
        })
        .when_some(change.deletions, |this, n| {
            this.child(div().text_color(p.error).child(format!("−{n}")))
        })
    };
    let open_diff = crate::open_diff_handler(cx).map(|handler| {
        let target = crate::DiffTarget {
            thread_id: change.thread_id.as_str().to_owned(),
            item_id: change.id.as_str().to_owned(),
            file_name: change.file_name.clone(),
        };
        text_button(
            format!("timeline.entry-{}.open-diff", entry.id).into(),
            "Open diff",
            Some(IconName::ExternalLink),
            &p,
            move |_, window, cx| handler(&target, window, cx),
        )
        .test_support()
    });
    div()
        .flex()
        .flex_col()
        .gap_0p5()
        .text_size(TEXT_SM)
        .children(paths.into_iter().map(|(operation, path)| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .w(px(52.))
                        .flex_shrink_0()
                        .text_size(TEXT_XS)
                        .text_color(p.text_muted)
                        .child(operation),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(mono(cx))
                        .text_size(TEXT_XS)
                        .text_color(p.text)
                        .child(path),
                )
        }))
        .child(
            counts(div().flex().flex_row().gap_2().text_size(TEXT_XS))
                .when_some(open_diff, |this, button| this.child(button)),
        )
        .into_any_element()
}

fn request_title(kind: &t3_protocol::ProviderRequestKind) -> &str {
    use t3_protocol::ProviderRequestKind as Kind;
    match kind {
        Kind::Command => "Run a command",
        Kind::FileRead => "Read files",
        Kind::FileChange => "Edit files",
        Kind::McpElicitation => "Answer a tool's request",
        Kind::Permission => "Grant a permission",
        Kind::Unrecognized(kind) => kind,
    }
}

/// A pending approval: what is asked, and its decisions when the thread can answer.
fn approval_card(row: &Row, entry: &WorkEntry, item: &TurnItem, cx: &mut App) -> AnyElement {
    let TurnItem::ApprovalRequest(a) = item else {
        return div().into_any_element();
    };
    let p = *cx.palette();
    let request_id = a.request_id.as_str().to_owned();
    let host = row.host.clone();
    let (responding, error) = host.as_ref().map_or((false, None), |host| {
        let host = host.read(cx);
        (
            host.is_responding(&request_id),
            host.request_error(&request_id).map(str::to_owned),
        )
    });
    let options: Vec<(String, String)> = match &a.options {
        Some(options) if !options.is_empty() => options
            .iter()
            .map(|o| (o.decision.as_str().to_owned(), o.label.clone()))
            .collect(),
        _ => vec![
            ("accept".into(), "Approve".into()),
            ("acceptForSession".into(), "Approve for session".into()),
            ("decline".into(), "Decline".into()),
        ],
    };
    let title = a
        .title
        .clone()
        .unwrap_or_else(|| request_title(&a.request_kind).to_owned());
    let card_id = format!("timeline.approval-{}", entry.id);
    div()
        .id(SharedString::from(card_id.clone()))
        .accessibility_id(SharedString::from(card_id))
        .role(Role::Group)
        .aria_label(format!("Approval needed. {title}"))
        .my_1()
        .p_3()
        .flex()
        .flex_col()
        .gap_2()
        .rounded(px(10.))
        .border_1()
        .border_color(p.warning)
        .bg(p.warning_surface)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    Icon::new(IconName::TriangleAlert)
                        .size(px(14.))
                        .text_color(p.warning),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_size(TEXT_MD)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text)
                        .child(short_paths(&title)),
                ),
        )
        .when_some(
            a.prompt.clone().filter(|t| !t.trim().is_empty()),
            |this, prompt| this.child(mono_block(&prompt, 12, cx)),
        )
        .when_some(a.reason.clone(), |this, reason| {
            this.child(
                div()
                    .text_size(TEXT_SM)
                    .text_color(p.text_muted)
                    .child(reason),
            )
        })
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_1p5()
                .map(|this| match host {
                    Some(host) if !responding => {
                        this.children(options.into_iter().enumerate().map(
                            |(index, (decision, label))| {
                                let id: SharedString =
                                    format!("timeline.approval-{}.{decision}", entry.id).into();
                                let host = host.clone();
                                let (row_id, request_id) = (row.id.to_string(), request_id.clone());
                                let click = move |_: &_, _: &mut _, cx: &mut App| {
                                    host.update(cx, |host: &mut RowHost, cx| {
                                        host.respond_approval(&row_id, &request_id, &decision, cx)
                                    })
                                };
                                if index == 0 {
                                    primary_button(id, label, &p, click)
                                        .test_support()
                                        .into_any_element()
                                } else {
                                    text_button(id, label, None, &p, click)
                                        .test_support()
                                        .into_any_element()
                                }
                            },
                        ))
                    }
                    Some(_) => this.child(
                        Spinner::new(format!("timeline.approval-{}.sending", entry.id))
                            .label("Sending"),
                    ),
                    None => this.child(
                        div()
                            .text_size(TEXT_SM)
                            .text_color(p.text_muted)
                            .child("Waiting for approval"),
                    ),
                })
                .when_some(error, |this, error| {
                    this.child(div().text_size(TEXT_XS).text_color(p.error).child(error))
                }),
        )
        .test_support()
        .into_any_element()
}

fn question_body(
    row: &Row,
    entry: &WorkEntry,
    request: &t3_protocol::OrchestrationV2TurnItemUserInputRequest,
    cx: &mut App,
) -> AnyElement {
    let p = *cx.palette();
    let answers = request
        .question_answer
        .as_ref()
        .and_then(|a| serde_json::to_value(a).ok());
    let pending = is_pending(&request.status) && answers.is_none();
    let dismiss = row.host.clone().filter(|_| pending).map(|host| {
        let (row_id, request_id) = (row.id.to_string(), request.request_id.as_str().to_owned());
        text_button(
            format!("timeline.entry-{}.dismiss", entry.id).into(),
            "Answer in a message instead",
            None,
            &p,
            move |_, _, cx| {
                host.update(cx, |host, cx| {
                    host.dismiss_question(&row_id, &request_id, cx)
                })
            },
        )
        .test_support()
    });
    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .text_size(TEXT_SM)
        .children(request.questions.iter().map(|q| {
            let answer = answers.as_ref().and_then(|a| {
                let answer = a.get("answers").and_then(|v| v.get(&q.id))?;
                Some(match answer {
                    Value::String(s) => s.clone(),
                    Value::Array(items) => items
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", "),
                    other => other.to_string(),
                })
            });
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text)
                        .child(q.question.clone()),
                )
                .when(answer.is_none(), |this| {
                    this.children(q.options.iter().filter_map(|o| {
                        let o = serde_json::to_value(o).ok()?;
                        let label = o.get("label").and_then(Value::as_str)?.to_owned();
                        Some(div().text_color(p.text_muted).child(format!("• {label}")))
                    }))
                })
                .when_some(answer, |this, answer| {
                    this.child(div().text_color(p.success).child(format!("↳ {answer}")))
                })
        }))
        .when(pending, |this| {
            this.child(
                div()
                    .text_size(TEXT_XS)
                    .text_color(p.warning)
                    .child("Waiting for your answer in the composer"),
            )
        })
        .when_some(dismiss, |this, dismiss| this.child(dismiss))
        .into_any_element()
}

fn error_line(entry: &WorkEntry, item: &TurnItem, cx: &mut App) -> AnyElement {
    let TurnItem::Error(e) = item else {
        return div().into_any_element();
    };
    let p = *cx.palette();
    let usage = e.failure.class.as_str() == "usage_limit";
    let color = if usage { p.warning } else { p.error };
    let headline = if usage {
        match e.failure.reset_at.clone().flatten() {
            Some(reset) => format!(
                "Usage limit reached. Retry after {}.",
                crate::common::clock(&reset).unwrap_or(reset)
            ),
            None => "Usage limit reached.".to_owned(),
        }
    } else {
        entry.label.clone()
    };
    let id = entry_dom_id(entry);
    div()
        .id(id.clone())
        .accessibility_id(id)
        .role(Role::Alert)
        .aria_label(headline.clone())
        .py_1()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    Icon::new(IconName::CircleAlert)
                        .size(px(14.))
                        .text_color(color),
                )
                .child(
                    div()
                        .text_size(TEXT_MD)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(color)
                        .child(headline),
                ),
        )
        .when(!usage, |this| {
            this.child(
                div()
                    .ml(px(22.))
                    .text_size(TEXT_SM)
                    .text_color(p.text)
                    .child(e.failure.message.clone()),
            )
        })
        .when_some(e.failure.verification_url.clone(), |this, url| {
            this.child(
                div().ml(px(22.)).child(
                    text_button(
                        format!("timeline.entry-{}.verify", entry.id).into(),
                        "Verify account",
                        Some(IconName::ExternalLink),
                        &p,
                        move |_, _, cx| cx.open_url(&url),
                    )
                    .test_support(),
                ),
            )
        })
        .test_support()
        .into_any_element()
}

fn notice_line(entry: &WorkEntry, message: &str, cx: &mut App) -> AnyElement {
    let p = *cx.palette();
    let level = entry
        .item()
        .and_then(|item| match item {
            TurnItem::SystemNotice(n) => n.level.as_ref().map(|l| l.as_str().to_owned()),
            _ => None,
        })
        .unwrap_or_default();
    let (icon, color) = match level.as_str() {
        "error" => (IconName::CircleAlert, p.error),
        "warning" => (IconName::TriangleAlert, p.warning),
        _ => (IconName::Info, p.text_muted),
    };
    let id = entry_dom_id(entry);
    div()
        .id(id.clone())
        .accessibility_id(id)
        .role(Role::Status)
        .aria_label(message.to_owned())
        .py_1()
        .flex()
        .flex_row()
        .gap_2()
        .text_size(TEXT_SM)
        .child(Icon::new(icon).size(px(13.)).text_color(color))
        .child(div().min_w_0().text_color(p.text).child(message.to_owned()))
        .test_support()
        .into_any_element()
}

/// A `thread_watch` wake: the watched session, its outcome, and a link to it.
fn wake_line(wake: &Notification, host: &Option<Entity<RowHost>>, cx: &mut App) -> AnyElement {
    let p = *cx.palette();
    let subject = wake.subject.clone().unwrap_or_default();
    let status = wake.subject_status.clone().unwrap_or_default();
    let (label, tone, icon, color) = match status.as_ref() {
        "completed" => ("Completed", Tone::Success, IconName::CircleCheck, p.success),
        "failed" => ("Failed", Tone::Error, IconName::CircleX, p.error),
        "waiting" | "question" | "approval" => {
            ("Needs you", Tone::Warning, IconName::Bell, p.warning)
        }
        "interrupted" | "cancelled" => ("Stopped", Tone::Neutral, IconName::Minus, p.text_muted),
        _ => ("Updated", Tone::Info, IconName::Bell, p.info),
    };
    let open_id: SharedString = format!("wake.open-{}", wake.item_id).into();
    div()
        .py_1()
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
                        .child(wake.summary.clone()),
                )
                .child(Badge::new(format!("wake.status-{}", wake.item_id), label).tone(tone))
                .when_some(host.clone(), |this, host| {
                    this.child(
                        div()
                            .id(open_id.clone())
                            .accessibility_id(open_id)
                            .role(Role::Link)
                            .aria_label("Open session")
                            .flex_shrink_0()
                            .text_size(TEXT_SM)
                            .text_color(p.accent)
                            .cursor_pointer()
                            .hover(|style| style.underline())
                            .on_click(move |_, _, cx| {
                                host.update(cx, |host, cx| host.open_thread(&subject, cx))
                            })
                            .child("Open")
                            .test_support(),
                    )
                }),
        )
        .into_any_element()
}

pub fn work_live(row: &Row, cx: &mut App) -> AnyElement {
    let RowKind::WorkLive {
        entry,
        entries,
        group_id,
        expanded,
        active,
        thought,
    } = &row.model.kind
    else {
        return div().into_any_element();
    };
    let p = *cx.palette();
    let label = entry_label(entry);
    let toggle = row.host.clone().filter(|_| entries.len() > 1).map(|host| {
        let group_id = group_id.clone();
        text_button(
            part_id(row, "live-toggle"),
            if *expanded {
                "Hide steps".to_owned()
            } else {
                format!("{} steps", entries.len())
            },
            None,
            &p,
            move |_, _, cx| host.update(cx, |host, cx| host.toggle_group(&group_id, cx)),
        )
        .test_support()
    });
    frame(row, format!("Working: {label}"))
        .py_0p5()
        .flex()
        .flex_col()
        .when(*expanded, |this| {
            this.children(entries.iter().map(|e| work_entry(row, e, cx)))
        })
        .when(!*expanded, |this| {
            this.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .h(px(26.))
                    .px_1()
                    .text_size(TEXT_MD)
                    .child(status_mark(
                        part_id(row, "live-spinner"),
                        if *active {
                            Some(ToolStatus::InProgress)
                        } else {
                            entry.tool_lifecycle_status
                        },
                        entry_icon(entry),
                        &p,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(p.text)
                            .child(label),
                    )
                    .when_some(toggle, |this, toggle| this.child(toggle)),
            )
            .when_some(
                thought
                    .as_ref()
                    .and_then(|t| t.detail.as_deref().and_then(|d| first_line(d, 240))),
                |this, thought| {
                    this.child(
                        div()
                            .ml(px(26.))
                            .truncate()
                            .text_size(TEXT_SM)
                            .text_color(p.text_muted)
                            .child(thought),
                    )
                },
            )
        })
        .test_support()
        .into_any_element()
}

fn indicator(row: &Row, label: String, cx: &mut App) -> AnyElement {
    let p = *cx.palette();
    frame(row, label.clone())
        .py_1()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .px_1()
        .text_size(TEXT_MD)
        .text_color(p.text_muted)
        .child(Spinner::new(part_id(row, "spinner")).size(px(13.)))
        .child(label)
        .test_support()
        .into_any_element()
}

pub fn working(row: &Row, cx: &mut App) -> AnyElement {
    let RowKind::Working { compacting } = &row.model.kind else {
        return div().into_any_element();
    };
    let label = if *compacting {
        "Compacting context…"
    } else {
        "Working…"
    };
    indicator(row, label.into(), cx)
}

pub fn thinking(row: &Row, cx: &mut App) -> AnyElement {
    let RowKind::Thinking { label, .. } = &row.model.kind else {
        return div().into_any_element();
    };
    indicator(row, label.clone().unwrap_or_else(|| "Thinking".into()), cx)
}

pub fn work_toggle(row: &Row, cx: &mut App) -> AnyElement {
    let RowKind::WorkToggle {
        group_id,
        hidden_count,
        expanded,
        has_failure,
        ..
    } = &row.model.kind
    else {
        return div().into_any_element();
    };
    let p = *cx.palette();
    let label = if *expanded {
        "Show fewer".to_owned()
    } else if *hidden_count == 1 {
        "Show 1 more step".to_owned()
    } else {
        format!("Show {hidden_count} more steps")
    };
    let id = part_id(row, "toggle");
    let button = div()
        .id(id.clone())
        .accessibility_id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .px_1()
        .rounded(px(6.))
        .text_size(TEXT_SM)
        .text_color(p.text_muted)
        .cursor_pointer()
        .hover(|style| style.text_color(p.text))
        .child(chevron(*expanded, &p))
        .child(label.clone())
        .when(*has_failure, |this| {
            this.child(div().size(px(6.)).rounded_full().bg(p.error))
        });
    let button = match row.host.clone() {
        Some(host) => {
            let group_id = group_id.clone();
            button.on_click(move |_, _, cx| {
                host.update(cx, |host, cx| host.toggle_group(&group_id, cx))
            })
        }
        None => button,
    };
    frame(row, label)
        .py_0p5()
        .child(button.test_support())
        .test_support()
        .into_any_element()
}

pub fn viewed_images(row: &Row, cx: &mut App) -> AnyElement {
    let RowKind::ViewedImages { images } = &row.model.kind else {
        return div().into_any_element();
    };
    let p = *cx.palette();
    frame(row, format!("{} viewed images", images.len()))
        .py_1()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap_2()
        .children(images.iter().map(|image| {
            let name = image
                .path
                .rsplit('/')
                .next()
                .unwrap_or(&image.path)
                .to_owned();
            div()
                .w(px(104.))
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .h(px(72.))
                        .w_full()
                        .rounded(px(6.))
                        .overflow_hidden()
                        .border_1()
                        .border_color(p.border)
                        .bg(p.muted)
                        .when(!image.pending, |this| {
                            this.child(
                                img(PathBuf::from(&image.path))
                                    .size_full()
                                    .object_fit(ObjectFit::Cover),
                            )
                        }),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(TEXT_XS)
                        .text_color(p.text_muted)
                        .child(name),
                )
        }))
        .test_support()
        .into_any_element()
}

pub fn fold(row: &Row, cx: &mut App) -> AnyElement {
    let p = *cx.palette();
    let (label, expanded, attempt) = match &row.model.kind {
        RowKind::TurnFold {
            label, expanded, ..
        } => (label.clone(), *expanded, false),
        RowKind::AttemptFold {
            label, expanded, ..
        } => (label.clone(), *expanded, true),
        _ => return div().into_any_element(),
    };
    let id = part_id(row, "fold");
    let button = div()
        .id(id.clone())
        .accessibility_id(id)
        .role(Role::Button)
        .aria_label(format!(
            "{label}, {}",
            if expanded { "expanded" } else { "collapsed" }
        ))
        .flex()
        .flex_row()
        .items_center()
        .gap_1p5()
        .px_1()
        .py_0p5()
        .rounded(px(6.))
        .text_size(TEXT_SM)
        .text_color(p.text_muted)
        .cursor_pointer()
        .hover(move |style| {
            let style = style.text_color(p.text);
            if attempt { style.bg(p.muted) } else { style }
        })
        .when(attempt, |this| {
            this.w_full()
                .px_2p5()
                .py_1p5()
                .border_1()
                .border_color(p.border)
                .bg(p.surface)
        })
        .child(chevron(expanded, &p))
        .child(label);
    let button = match (row.host.clone(), &row.model.kind) {
        (Some(host), RowKind::TurnFold { run_id, .. }) => {
            let run_id = run_id.clone();
            button.on_click(move |_, _, cx| {
                host.update(cx, |host, cx| host.toggle_turn_fold(&run_id, cx))
            })
        }
        (Some(host), RowKind::AttemptFold { attempt_id, .. }) => {
            let attempt_id = attempt_id.clone();
            button.on_click(move |_, _, cx| {
                host.update(cx, |host, cx| host.toggle_attempt_fold(&attempt_id, cx))
            })
        }
        _ => button,
    };
    frame(row, "Folded work")
        .py_1()
        .when(!attempt, |this| this.border_b_1().border_color(p.border))
        .child(button.test_support())
        .test_support()
        .into_any_element()
}

pub fn compaction(row: &Row, cx: &mut App) -> AnyElement {
    let RowKind::ContextCompaction {
        label,
        token_counts,
        active,
        failed,
        failure,
        ..
    } = &row.model.kind
    else {
        return div().into_any_element();
    };
    let p = *cx.palette();
    let color = if *failed { p.error } else { p.text_muted };
    let mut text = label.clone();
    if let Some((before, after)) = token_counts {
        text.push_str(&format!(" · {before} → {after}"));
    }
    let rule = || div().flex_1().h(px(1.)).bg(p.border);
    frame(row, text.clone())
        .py_2()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(rule())
                .when(*active, |this| {
                    this.child(Spinner::new(part_id(row, "spinner")).size(px(12.)))
                })
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(TEXT_XS)
                        .text_color(color)
                        .child(text),
                )
                .child(rule()),
        )
        .when_some(failure.clone(), |this, failure| {
            this.child(
                div()
                    .text_size(TEXT_XS)
                    .text_color(p.error)
                    .flex()
                    .justify_center()
                    .child(failure),
            )
        })
        .test_support()
        .into_any_element()
}
