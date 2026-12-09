//! The open thread's request panel (`inbox.thread.*`, above the composer) and the cross-thread
//! "Needs you" list (`inbox.all.*`).

use std::collections::HashMap;

use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, FocusHandle, FontWeight, IntoElement, KeyDownEvent, Render,
    Role, SharedString, Subscription, Window, div, px,
};
use t3_state::{AppState, Route, ThreadId};
use t3_ui::metrics::{CONTROL_RADIUS, TEXT_MD, TEXT_SM, TEXT_XS};
use t3_ui::{ActivePalette as _, EmptyState, IconName, ToolbarButton, ToolbarButtonStyle};

use crate::answers::{self, Draft};
use crate::commands::default_options;
use crate::requests::{Approval, ApprovalOption, CardKind, Question, RequestCard, UserInput};
use crate::store::{
    self, InboxStore, NeedsYouEntry, ThreadPending, card_actionable, kind_label, request_key,
};

const MONO: &str = "Menlo";
const PANEL_MAX_HEIGHT: f32 = 280.;

/// Draft answers of one question request and the question on screen.
#[derive(Default)]
struct QuestionState {
    drafts: HashMap<String, Draft>,
    index: usize,
}

pub struct InboxView {
    state: Entity<AppState>,
    store: Entity<InboxStore>,
    focus: FocusHandle,
    /// The card a "Needs you" jump asked for; it draws first and takes keyboard focus.
    focused: Option<String>,
    questions: HashMap<String, QuestionState>,
    inputs: HashMap<(String, String), (Entity<InputState>, Subscription)>,
    /// Shows this thread's requests instead of the routed thread's.
    pin: Option<ThreadId>,
}

impl InboxView {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = store::store(&state, cx);
        cx.observe_in(&store, window, |this, store, window, cx| {
            let focused = store.read(cx).focused().map(str::to_owned);
            if focused.is_some() && focused != this.focused {
                this.focus.focus(window, cx);
            }
            this.focused = focused;
        })
        .detach();
        cx.observe(&store, |this, store, cx| {
            let live: Vec<String> = store
                .read(cx)
                .threads(cx)
                .iter()
                .flat_map(|thread| {
                    thread
                        .requests
                        .user_inputs
                        .iter()
                        .map(|input| request_key(&thread.thread_id, &input.request_id))
                        .collect::<Vec<_>>()
                })
                .collect();
            this.questions.retain(|key, _| live.contains(key));
            this.inputs.retain(|(key, _), _| live.contains(key));
            cx.notify();
        })
        .detach();
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self {
            state,
            store,
            focus: cx.focus_handle(),
            focused: None,
            questions: HashMap::new(),
            inputs: HashMap::new(),
            pin: None,
        }
    }

    pub fn pinned(mut self, thread: ThreadId) -> Self {
        self.pin = Some(thread);
        self
    }

    pub fn state(&self) -> &Entity<AppState> {
        &self.state
    }

    pub fn store(&self) -> &Entity<InboxStore> {
        &self.store
    }

    /// Moves keyboard focus to the panel, so digits pick a question's options.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    fn route_thread(&self, cx: &App) -> Option<ThreadId> {
        if let Some(pin) = &self.pin {
            return Some(pin.clone());
        }
        match &self.state.read(cx).route {
            Route::Thread(id) => Some(id.clone()),
            _ => None,
        }
    }

    fn question_state(&mut self, key: &str) -> &mut QuestionState {
        self.questions.entry(key.to_owned()).or_default()
    }

    fn toggle_option(
        &mut self,
        key: &str,
        question: &Question,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.question_state(key);
        let draft = state.drafts.entry(question.id.clone()).or_default();
        *draft = answers::toggle(question, draft, value);
        if let Some((input, _)) = self.inputs.get(&(key.to_owned(), question.id.clone()))
            && !input.read(cx).value().is_empty()
        {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        cx.notify();
    }

    fn custom_input(
        &mut self,
        key: &str,
        question: &Question,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let slot = (key.to_owned(), question.id.clone());
        if let Some((input, _)) = self.inputs.get(&slot) {
            return input.clone();
        }
        let initial = question.initial_answer.clone().unwrap_or_default();
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("Type your own answer");
            input.set_value(initial.clone(), window, cx);
            input
        });
        if !initial.is_empty() {
            self.question_state(key)
                .drafts
                .entry(question.id.clone())
                .or_default()
                .custom = initial;
        }
        let question = question.clone();
        let owner = key.to_owned();
        let subscription = cx.subscribe(&input, move |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = input.read(cx).value().to_string();
                let state = this.question_state(&owner);
                let draft = state.drafts.entry(question.id.clone()).or_default();
                *draft = answers::set_custom(&question, draft, &text);
                cx.notify();
            }
        });
        self.inputs.insert(slot, (input.clone(), subscription));
        input
    }

    fn step(&mut self, key: &str, delta: isize, len: usize, cx: &mut Context<Self>) {
        let state = self.question_state(key);
        state.index = state
            .index
            .saturating_add_signed(delta)
            .min(len.saturating_sub(1));
        cx.notify();
    }

    fn submit(&mut self, thread: &ThreadId, input: &UserInput, cx: &mut Context<Self>) {
        let key = request_key(thread, &input.request_id);
        let drafts = self.question_state(&key).drafts.clone();
        self.store.update(cx, |store, cx| {
            store.submit_answers(thread, input, &drafts, cx)
        });
    }

    /// Digits 1–9 pick an option of the first open question while the panel has focus.
    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) || event.keystroke.modifiers.modified() {
            return;
        }
        let Some(digit) = event
            .keystroke
            .key
            .parse::<usize>()
            .ok()
            .filter(|d| (1..=9).contains(d))
        else {
            return;
        };
        let Some(thread) = self.route_thread(cx) else {
            return;
        };
        let Some(pending) = self.store.read(cx).for_thread(&thread, cx) else {
            return;
        };
        let Some(input) = pending.requests.user_inputs.first() else {
            return;
        };
        let key = request_key(&thread, &input.request_id);
        let index = self
            .question_state(&key)
            .index
            .min(input.questions.len().saturating_sub(1));
        let Some(question) = input.questions.get(index) else {
            return;
        };
        if let Some(option) = question.options.get(digit - 1) {
            let value = option.answer().to_owned();
            self.toggle_option(&key, &question.clone(), &value, window, cx);
            cx.stop_propagation();
        }
    }
}

impl Render for InboxView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div()
            .id("inbox.thread")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key));
        let Some(thread) = self.route_thread(cx) else {
            return root.into_any_element();
        };
        let store = self.store.read(cx);
        let own = store.for_thread(&thread, cx);
        let children = store.child_approvals(&thread, cx);
        let focused = store.focused().map(str::to_owned);
        if own.is_none() && children.is_empty() {
            return root.into_any_element();
        }
        let mut cards: Vec<(Option<String>, AnyElement)> = Vec::new();
        if let Some(own) = &own {
            for (index, approval) in own.requests.approvals.iter().enumerate() {
                let key = request_key(&own.thread_id, &approval.request_id);
                let element = self.render_approval(
                    &format!("inbox.thread.approval.{index}"),
                    own,
                    approval,
                    None,
                    cx,
                );
                cards.push((Some(key), element));
            }
        }
        for (index, (child, approval)) in children.iter().enumerate() {
            let key = request_key(&child.thread_id, &approval.request_id);
            let element = self.render_approval(
                &format!("inbox.thread.child.{index}"),
                child,
                approval,
                Some(child.title.as_str()),
                cx,
            );
            cards.push((Some(key), element));
        }
        if let Some(own) = &own {
            for (index, input) in own.requests.user_inputs.iter().enumerate() {
                let key = request_key(&own.thread_id, &input.request_id);
                let element = self.render_question(
                    &format!("inbox.thread.question.{index}"),
                    &own.thread_id,
                    input,
                    window,
                    cx,
                );
                cards.push((Some(key), element));
            }
            for (index, card) in own.requests.cards.iter().enumerate() {
                let key = request_key(&own.thread_id, &card.item_id);
                let element = self.render_card(
                    &format!("inbox.thread.card.{index}"),
                    &own.thread_id,
                    card,
                    cx,
                );
                cards.push((Some(key), element));
            }
        }
        if let Some(focused) = &focused
            && let Some(at) = cards
                .iter()
                .position(|(key, _)| key.as_ref() == Some(focused))
        {
            let (key, card) = cards.remove(at);
            let ring = cx.palette().focus;
            let card = div()
                .rounded(px(12.))
                .border_2()
                .border_color(ring)
                .child(card)
                .into_any_element();
            cards.insert(0, (key, card));
        }
        let count = cards.len();
        root.accessibility_id("inbox.thread")
            .role(Role::Region)
            .aria_label(format!("{count} waiting on you"))
            .w_full()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("inbox.thread.scroll")
                    .w_full()
                    .max_w(px(780.))
                    .max_h(px(PANEL_MAX_HEIGHT))
                    .overflow_y_scroll()
                    .px_6()
                    .pb_2()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(cards.into_iter().map(|(_, card)| card)),
            )
            .test_support()
            .into_any_element()
    }
}

/// Approve/decline order: approving choices first, cancel last.
fn decision_rank(decision: &str) -> u8 {
    match decision {
        "accept" => 0,
        "acceptForSession" => 1,
        "acceptAlways" => 2,
        "decline" => 3,
        "cancel" => 4,
        _ => 5,
    }
}

pub fn full_access_note(override_kind: &str) -> &'static str {
    if override_kind == "ask_rule" {
        "Full access skips approvals, but an ask rule in the agent's own settings matches this action, so it still asks. Remove or narrow that rule to stop these prompts."
    } else {
        "Full access skips approvals, but the agent still stops for a few safety checks of its own that no setting can skip, such as a delete whose path it can't verify. Check the request and approve it if it's what you expect."
    }
}

fn card_frame(id: &str, label: SharedString, cx: &App) -> gpui_kit::Stateful<gpui_kit::Div> {
    let p = *cx.palette();
    div()
        .id(SharedString::from(id.to_owned()))
        .accessibility_id(SharedString::from(id.to_owned()))
        .role(Role::Group)
        .aria_label(label)
        .w_full()
        .p_3()
        .flex()
        .flex_col()
        .gap_2()
        .rounded(px(10.))
        .border_1()
        .border_color(p.warning)
        .bg(p.surface_raised)
        .text_size(TEXT_MD)
        .text_color(p.text)
}

fn heading(title: impl Into<SharedString>, cx: &App) -> impl IntoElement {
    let p = *cx.palette();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .child(
            t3_ui::Icon::new(IconName::TriangleAlert)
                .size(px(14.))
                .text_color(p.warning),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.into()),
        )
}

fn muted(text: impl Into<SharedString>, cx: &App) -> impl IntoElement {
    div()
        .text_size(TEXT_SM)
        .text_color(cx.palette().text_muted)
        .child(text.into())
}

fn code_block(text: impl Into<SharedString>, cx: &App) -> impl IntoElement {
    let p = *cx.palette();
    div()
        .w_full()
        .max_h(px(120.))
        .overflow_hidden()
        .px_2()
        .py_1()
        .rounded(CONTROL_RADIUS)
        .bg(p.code_background)
        .font_family(MONO)
        .text_size(TEXT_SM)
        .child(text.into())
}

fn error_line(text: &str, cx: &App) -> impl IntoElement {
    div()
        .text_size(TEXT_SM)
        .text_color(cx.palette().error)
        .child(text.to_owned())
}

impl InboxView {
    fn disabled_reason(&self, cx: &App) -> Option<&'static str> {
        self.store.read(cx).blocked_reason(cx)
    }

    fn render_approval(
        &self,
        id: &str,
        thread: &ThreadPending,
        approval: &Approval,
        child: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let store = self.store.read(cx);
        let key = request_key(&thread.thread_id, &approval.request_id);
        let busy = store.in_flight(&key);
        let error = store.error(&key).map(str::to_owned);
        let blocked = self.disabled_reason(cx);
        let title = match (child, approval.push_hooks.is_some()) {
            (Some(child), _) => format!(
                "Subagent \u{201c}{child}\u{201d}: {}",
                kind_label(&approval.kind)
            ),
            (None, true) => "Push hooks approval".to_owned(),
            (None, false) => kind_label(&approval.kind).to_owned(),
        };
        let mut options = approval.options.clone().unwrap_or_else(default_options);
        options.sort_by_key(|option| decision_rank(&option.decision));
        let disabled = busy || blocked.is_some() || !approval.live;
        let buttons = options.iter().map(|option| {
            let ApprovalOption {
                decision, label, ..
            } = option.clone();
            let style = match decision.as_str() {
                "accept" => ToolbarButtonStyle::Primary,
                "cancel" => ToolbarButtonStyle::Ghost,
                _ => ToolbarButtonStyle::Outline,
            };
            let store = self.store.clone();
            let thread_id = thread.thread_id.clone();
            let approval = approval.clone();
            ToolbarButton::new(format!("{id}.{decision}"), label)
                .style(style)
                .disabled(disabled)
                .on_click(move |_, _, cx| {
                    store.update(cx, |store, cx| {
                        store.respond_approval(&thread_id, &approval, &decision, cx)
                    })
                })
        });
        let warnings: Vec<String> = options
            .iter()
            .filter_map(|o| o.warning.as_ref().map(|w| format!("{}: {w}", o.label)))
            .collect();
        let detail = if let Some(hooks) = &approval.push_hooks {
            let mut lines = vec![format!(
                "Branch: {}",
                hooks["branch"].as_str().unwrap_or("")
            )];
            for file in hooks["files"].as_array().into_iter().flatten() {
                lines.push(format!("Hook file: {}", file.as_str().unwrap_or("")));
            }
            for command in hooks["commands"].as_array().into_iter().flatten() {
                lines.push(format!(
                    "{}: {}",
                    command["name"].as_str().unwrap_or(""),
                    command["command"].as_str().unwrap_or("")
                ));
            }
            Some(lines.join("\n"))
        } else {
            approval.detail.clone()
        };
        card_frame(id, title.clone().into(), cx)
            .child(heading(title, cx))
            .when(approval.push_hooks.is_some(), |this| {
                this.child("Run this repository's push hooks?")
            })
            .when_some(detail, |this, detail| this.child(code_block(detail, cx)))
            .when_some(approval.reason.clone(), |this, reason| this.child(muted(reason, cx)))
            .when_some(approval.app_name.clone(), |this, app| this.child(muted(app, cx)))
            .when_some(approval.full_access_override.clone(), |this, kind| {
                this.child(muted(full_access_note(&kind), cx))
            })
            .when(!approval.live, |this| {
                this.child(
                    div()
                        .text_size(TEXT_SM)
                        .text_color(cx.palette().warning)
                        .child("The agent's process is gone. Interrupt or restart the thread to respond."),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_2()
                    .children(buttons),
            )
            .children(warnings.into_iter().map(|w| muted(w, cx)))
            .when_some(blocked, |this, reason| this.child(muted(reason, cx)))
            .when_some(error, |this, error| this.child(error_line(&error, cx)))
            .test_support()
            .into_any_element()
    }

    fn render_question(
        &mut self,
        id: &str,
        thread: &ThreadId,
        input: &UserInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = request_key(thread, &input.request_id);
        let total = input.questions.len();
        let index = self.question_state(&key).index.min(total.saturating_sub(1));
        let Some(question) = input.questions.get(index).cloned() else {
            return div().into_any_element();
        };
        let custom = question
            .allow_custom_answer
            .then(|| self.custom_input(&key, &question, window, cx));
        let state = &self.questions[&key];
        let draft = state.drafts.get(&question.id);
        let can_advance = answers::build(std::slice::from_ref(&question), &state.drafts).is_some();
        let complete = answers::build(&input.questions, &state.drafts).is_some();
        let store = self.store.read(cx);
        let busy = store.in_flight(&key);
        let error = store.error(&key).map(str::to_owned);
        let blocked = self.disabled_reason(cx);
        let disabled = busy || blocked.is_some() || !input.can_respond;
        let last = index + 1 >= total;
        let p = *cx.palette();
        let title = if total > 1 {
            format!("Question {} of {total} · {}", index + 1, question.header)
        } else {
            question.header.clone()
        };
        let options = question.options.iter().enumerate().map(|(n, option)| {
            let chosen = answers::is_selected(&question, draft, option.answer());
            let value = option.answer().to_owned();
            let owner = key.clone();
            let q = question.clone();
            let option_id = SharedString::from(format!("{id}.option.{n}"));
            div()
                .id(option_id.clone())
                .accessibility_id(option_id)
                .role(if question.multi_select {
                    Role::CheckBox
                } else {
                    Role::RadioButton
                })
                .aria_label(SharedString::from(option.label.clone()))
                .aria_selected(chosen)
                .px_2()
                .py_1()
                .flex()
                .flex_row()
                .items_start()
                .gap_2()
                .rounded(CONTROL_RADIUS)
                .border_1()
                .border_color(if chosen { p.accent } else { p.border })
                .when(chosen, |this| this.bg(p.accent_surface))
                .when(!disabled, |this| {
                    this.cursor_pointer()
                        .hover(|style| style.bg(p.muted))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.toggle_option(&owner, &q, &value, window, cx)
                        }))
                })
                .child(
                    div()
                        .flex_shrink_0()
                        .w(px(18.))
                        .text_size(TEXT_XS)
                        .text_color(p.text_muted)
                        .child(format!("{}", n + 1)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .child(option.label.clone()),
                        )
                        .when(
                            !option.description.is_empty() && option.description != option.label,
                            |this| this.child(muted(option.description.clone(), cx)),
                        ),
                )
                .test_support()
        });
        let thread_id = thread.clone();
        let request = input.clone();
        let mut actions = div().flex().flex_row().items_center().gap_2();
        if index > 0 {
            let owner = key.clone();
            actions = actions.child(
                ToolbarButton::new(format!("{id}.back"), "Back")
                    .style(ToolbarButtonStyle::Ghost)
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| this.step(&owner, -1, total, cx))),
            );
        }
        if input.dismissible {
            let store = self.store.clone();
            let thread_id = thread_id.clone();
            let request = request.clone();
            actions = actions.child(
                ToolbarButton::new(format!("{id}.dismiss"), "Dismiss")
                    .style(ToolbarButtonStyle::Ghost)
                    .disabled(disabled)
                    .on_click(move |_, _, cx| {
                        store.update(cx, |store, cx| store.dismiss(&thread_id, &request, cx))
                    }),
            );
        }
        actions = actions.child(div().flex_1());
        actions = if last {
            actions.child(
                ToolbarButton::new(
                    format!("{id}.submit"),
                    if total > 1 {
                        "Submit answers"
                    } else {
                        "Submit"
                    },
                )
                .style(ToolbarButtonStyle::Primary)
                .loading(busy)
                .disabled(disabled || !complete)
                .on_click(cx.listener(move |this, _, _, cx| this.submit(&thread_id, &request, cx))),
            )
        } else {
            let owner = key.clone();
            actions.child(
                ToolbarButton::new(format!("{id}.next"), "Next")
                    .style(ToolbarButtonStyle::Primary)
                    .disabled(disabled || !can_advance)
                    .on_click(cx.listener(move |this, _, _, cx| this.step(&owner, 1, total, cx))),
            )
        };
        card_frame(id, question.question.clone().into(), cx)
            .child(heading(title, cx))
            .child(div().child(question.question.clone()))
            .when(question.multi_select, |this| {
                this.child(muted("Choose any that apply.", cx))
            })
            .children(options)
            .when_some(custom, |this, custom| {
                let input_id = SharedString::from(format!("{id}.custom"));
                this.child(
                    Input::new(&custom)
                        .id(input_id.clone())
                        .accessibility_id(input_id)
                        .aria_label("Your own answer")
                        .disabled(disabled)
                        .small(),
                )
            })
            .child(actions)
            .when(!input.can_respond, |this| {
                this.child(muted(
                    "The agent's process is gone. Interrupt or restart the thread to respond.",
                    cx,
                ))
            })
            .when_some(blocked, |this, reason| this.child(muted(reason, cx)))
            .when_some(error, |this, error| this.child(error_line(&error, cx)))
            .test_support()
            .into_any_element()
    }

    fn render_card(
        &self,
        id: &str,
        thread: &ThreadId,
        card: &RequestCard,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let store = self.store.read(cx);
        let key = request_key(thread, &card.item_id);
        let busy = store.in_flight(&key);
        let error = store.error(&key).map(str::to_owned);
        let blocked = self.disabled_reason(cx);
        let label = match card.kind {
            CardKind::Secret => "Decline",
            CardKind::Link => "Decline",
            CardKind::Feedback => "Don't send",
            CardKind::Handoff => "Not now",
        };
        let store_entity = self.store.clone();
        let thread_id = thread.clone();
        let request = card.clone();
        card_frame(id, card.title.clone().into(), cx)
            .child(heading(card.title.clone(), cx))
            .when_some(card.detail.clone(), |this, detail| {
                this.child(muted(detail, cx))
            })
            .map(|this| {
                if card_actionable(card.kind) {
                    this.child(
                        div().flex().flex_row().child(
                            ToolbarButton::new(format!("{id}.decline"), label)
                                .style(ToolbarButtonStyle::Outline)
                                .disabled(busy || blocked.is_some())
                                .on_click(move |_, _, cx| {
                                    store_entity.update(cx, |store, cx| {
                                        store.decline_card(&thread_id, &request, cx)
                                    })
                                }),
                        ),
                    )
                    .child(muted("To accept, use the web or mobile app.", cx))
                } else {
                    this.child(muted(
                        "Secrets are entered in the web or mobile app; Tern cannot take them yet.",
                        cx,
                    ))
                }
            })
            .when_some(blocked, |this, reason| this.child(muted(reason, cx)))
            .when_some(error, |this, error| this.child(error_line(&error, cx)))
            .test_support()
            .into_any_element()
    }
}

/// Every pending request across threads; a click opens the thread with that card first.
pub struct NeedsYouView {
    store: Entity<InboxStore>,
}

impl NeedsYouView {
    pub fn new(state: Entity<AppState>, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = store::store(&state, cx);
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        Self { store }
    }

    pub fn count(&self, cx: &App) -> usize {
        self.store.read(cx).count(cx)
    }
}

impl Render for NeedsYouView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.palette();
        let entries = self.store.read(cx).needs_you(cx);
        let root = div()
            .id("inbox.all")
            .accessibility_id("inbox.all")
            .role(Role::List)
            .aria_label(format!("{} waiting on you", entries.len()))
            .size_full()
            .overflow_y_scroll()
            .px_2()
            .flex()
            .flex_col()
            .gap_1();
        if entries.is_empty() {
            return root
                .child(
                    EmptyState::new(
                        "inbox.all.empty",
                        IconName::CircleCheck,
                        "Nothing needs you",
                    )
                    .description("Approvals and questions from your agents show up here."),
                )
                .test_support()
                .into_any_element();
        }
        root.children(entries.into_iter().enumerate().map(|(index, entry)| {
            let id = SharedString::from(format!("inbox.all.item.{index}"));
            let store = self.store.clone();
            let where_ = match &entry.parent_title {
                Some(parent) => format!("{parent} › {}", entry.thread_title),
                None => entry.thread_title.clone(),
            };
            let NeedsYouEntry { kind, summary, .. } = entry.clone();
            div()
                .id(id.clone())
                .accessibility_id(id)
                .role(Role::ListItem)
                .aria_label(SharedString::from(format!("{kind} in {where_}: {summary}")))
                .w_full()
                .px_2()
                .py_1p5()
                .flex()
                .flex_col()
                .gap_0p5()
                .rounded(CONTROL_RADIUS)
                .cursor_pointer()
                .hover(|style| style.bg(p.sidebar_row_hover))
                .on_click(move |_, _, cx| store.update(cx, |store, cx| store.jump(&entry, cx)))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .text_size(TEXT_XS)
                        .text_color(p.warning)
                        .font_weight(FontWeight::MEDIUM)
                        .child(kind)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(p.sidebar_muted_foreground)
                                .font_weight(FontWeight::NORMAL)
                                .child(where_),
                        ),
                )
                .child(
                    div()
                        .text_size(TEXT_SM)
                        .text_color(p.sidebar_foreground)
                        .line_clamp(2)
                        .child(summary),
                )
                .test_support()
        }))
        .test_support()
        .into_any_element()
    }
}
