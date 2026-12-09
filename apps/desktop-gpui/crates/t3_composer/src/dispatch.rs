//! Send rules and wire commands, ported from `packages/client-runtime/src/state/composerDispatch.ts`
//! and `operations/commands.ts` (`startThreadTurn`). Pure: no GPUI, no I/O.

use serde_json::{Map, Value, json};

use crate::catalog::{InteractionMode, ModelSelection, RuntimeMode};

pub const CREATION_SOURCE: &str = "web";

/// What a send does to the thread's active turn. `Auto` means no turn is running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DispatchMode {
    Auto,
    Queue,
    Steer,
    Restart,
}

/// The modes a user can choose while a turn runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveTurnAction {
    Queue,
    Steer,
    Restart,
}

impl From<ActiveTurnAction> for DispatchMode {
    fn from(action: ActiveTurnAction) -> Self {
        match action {
            ActiveTurnAction::Queue => Self::Queue,
            ActiveTurnAction::Steer => Self::Steer,
            ActiveTurnAction::Restart => Self::Restart,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DispatchInput {
    pub running: bool,
    pub alternate_modifier: bool,
    pub active_turn_default: Option<ActiveTurnAction>,
    /// `Some(false)` while the active turn cannot take steering input, such as an explicit `/compact`.
    pub can_steer: Option<bool>,
}

pub fn resolve_dispatch_mode(input: DispatchInput) -> DispatchMode {
    if !input.running {
        return DispatchMode::Auto;
    }
    if input.can_steer == Some(false) {
        return DispatchMode::Queue;
    }
    let default = input.active_turn_default.unwrap_or(ActiveTurnAction::Steer);
    if input.alternate_modifier {
        return if default == ActiveTurnAction::Queue {
            DispatchMode::Steer
        } else {
            DispatchMode::Queue
        };
    }
    default.into()
}

pub fn alternate_action(default: Option<ActiveTurnAction>) -> ActiveTurnAction {
    match resolve_dispatch_mode(DispatchInput {
        running: true,
        alternate_modifier: true,
        active_turn_default: default,
        can_steer: None,
    }) {
        DispatchMode::Queue => ActiveTurnAction::Queue,
        DispatchMode::Restart => ActiveTurnAction::Restart,
        _ => ActiveTurnAction::Steer,
    }
}

pub struct CompactionInput<'a> {
    pub compact_command_is_active: bool,
    pub compaction_running: bool,
    pub steers_during_compaction: bool,
    /// Text and attachment count of the active run's user message, if known.
    pub run_message: Option<(&'a str, usize)>,
    pub run_known: bool,
}

/// Automatic compaction takes steers only where the provider says a steer leaves it running.
pub fn compaction_blocks_steering(input: &CompactionInput) -> bool {
    if input.compact_command_is_active {
        return true;
    }
    if !input.compaction_running {
        return false;
    }
    if !input.steers_during_compaction {
        return true;
    }
    if !input.run_known {
        return false;
    }
    input
        .run_message
        .is_some_and(|(text, attachments)| attachments == 0 && is_compact_command(text))
}

/// `/compact` alone or followed by whitespace, any case.
pub fn is_compact_command(text: &str) -> bool {
    let text = text.trim();
    text.get(..8)
        .is_some_and(|head| head.eq_ignore_ascii_case("/compact"))
        && text[8..].chars().next().is_none_or(char::is_whitespace)
}

/// Which send a key press asks for (`composerSubmissionIntentForKey`, desktop keyboard).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmitIntent {
    /// Enter: the default action.
    Foreground,
    /// `mod+enter` while a turn runs: the other action.
    Alternate,
}

pub fn submit_intent_for_enter(
    composing: bool,
    shift: bool,
    modifier: bool,
    running: bool,
) -> Option<SubmitIntent> {
    if composing || shift {
        return None;
    }
    Some(if modifier && running {
        SubmitIntent::Alternate
    } else {
        SubmitIntent::Foreground
    })
}

/// The message a send carries.
#[derive(Clone, Debug, PartialEq)]
pub struct OutgoingMessage {
    pub message_id: String,
    pub text: String,
    pub attachments: Vec<Value>,
}

/// `orchestration.launchThread` input: creates the thread and starts its first turn.
#[derive(Clone, Debug)]
pub struct LaunchInput {
    pub command_id: String,
    pub thread_id: String,
    pub project_id: String,
    pub model_selection: ModelSelection,
    pub runtime_mode: RuntimeMode,
    pub interaction_mode: InteractionMode,
    /// `None`: the project root on its current branch.
    pub workspace_strategy: Option<Value>,
    pub message: OutgoingMessage,
}

pub fn build_launch(input: &LaunchInput) -> Value {
    json!({
        "commandId": input.command_id,
        "creationSource": CREATION_SOURCE,
        "threadId": input.thread_id,
        "projectId": input.project_id,
        "title": title_seed(&input.message.text),
        "generateTitle": true,
        "modelSelection": input.model_selection.to_json(),
        "runtimeMode": input.runtime_mode.wire(),
        "interactionMode": input.interaction_mode.wire(),
        "workspaceStrategy": input.workspace_strategy.clone().unwrap_or_else(|| json!({"type": "root"})),
        "initialMessage": {
            "messageId": input.message.message_id,
            "text": input.message.text,
            "attachments": input.message.attachments,
        },
    })
}

/// A follow-up `message.dispatch`.
#[derive(Clone, Debug)]
pub struct SendInput {
    pub command_id: String,
    pub thread_id: String,
    pub mode: DispatchMode,
    pub model_selection: Option<ModelSelection>,
    pub message: OutgoingMessage,
}

/// `queue` waits for the active turn; every other mode starts now and states its intent.
pub fn build_send(input: &SendInput) -> Value {
    let mut command = Map::new();
    command.insert("type".into(), "message.dispatch".into());
    command.insert("commandId".into(), input.command_id.clone().into());
    command.insert("createdBy".into(), "user".into());
    command.insert("creationSource".into(), CREATION_SOURCE.into());
    command.insert("threadId".into(), input.thread_id.clone().into());
    command.insert("messageId".into(), input.message.message_id.clone().into());
    command.insert("text".into(), input.message.text.clone().into());
    command.insert(
        "attachments".into(),
        Value::Array(input.message.attachments.clone()),
    );
    if let Some(selection) = &input.model_selection {
        command.insert("modelSelection".into(), selection.to_json());
    }
    let intent = match input.mode {
        DispatchMode::Queue => None,
        DispatchMode::Auto => Some("auto"),
        DispatchMode::Steer => Some("steer"),
        DispatchMode::Restart => Some("restart"),
    };
    if let Some(intent) = intent {
        command.insert("deliveryIntent".into(), intent.into());
    }
    let dispatch_mode = if input.mode == DispatchMode::Queue {
        "queue_after_active"
    } else {
        "start_immediately"
    };
    command.insert("dispatchMode".into(), json!({ "type": dispatch_mode }));
    Value::Object(command)
}

pub fn build_interrupt(thread_id: &str, run_id: &str) -> Value {
    json!({"type": "run.interrupt", "threadId": thread_id, "runId": run_id})
}

pub fn build_queued_run_cancel(thread_id: &str, run_id: &str) -> Value {
    json!({"type": "queued-run.cancel", "threadId": thread_id, "runId": run_id})
}

pub fn build_queued_run_start(thread_id: &str, run_id: &str) -> Value {
    json!({"type": "queued-run.start", "threadId": thread_id, "runId": run_id})
}

pub fn build_promote_to_steer(thread_id: &str, queued_run_id: &str, target_run_id: &str) -> Value {
    json!({
        "type": "queued-message.promote-to-steer",
        "threadId": thread_id,
        "queuedRunId": queued_run_id,
        "targetRunId": target_run_id,
    })
}

pub fn build_queued_run_edit(thread_id: &str, run_id: &str, text: &str) -> Value {
    json!({"type": "queued-run.edit", "threadId": thread_id, "runId": run_id, "text": text})
}

pub fn build_runtime_mode_set(thread_id: &str, mode: RuntimeMode) -> Value {
    json!({"type": "thread.runtime-mode.set", "threadId": thread_id, "runtimeMode": mode.wire()})
}

pub fn build_interaction_mode_set(thread_id: &str, mode: InteractionMode) -> Value {
    json!({
        "type": "thread.interaction-mode.set",
        "threadId": thread_id,
        "interactionMode": mode.wire(),
    })
}

const TITLE_MAX_CHARS: usize = 50;

/// The thread title a first message proposes until the server generates one (`truncate`, 50).
pub fn title_seed(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return "New thread".into();
    }
    let mut chars = trimmed.chars();
    let head: String = chars.by_ref().take(TITLE_MAX_CHARS).collect();
    if chars.next().is_none() {
        head
    } else {
        format!("{}...", head.trim_end())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ActiveTurnAction as A;
    use DispatchMode as M;

    #[test]
    fn dispatch_mode_table() {
        // (running, alternate, default, can_steer) -> mode; mirrors the TS rules row for row.
        type Row = (bool, bool, Option<A>, Option<bool>, M);
        let rows: &[Row] = &[
            (false, false, None, None, M::Auto),
            (false, true, Some(A::Queue), Some(false), M::Auto),
            (true, false, None, None, M::Steer),
            (true, true, None, None, M::Queue),
            (true, false, Some(A::Steer), None, M::Steer),
            (true, true, Some(A::Steer), None, M::Queue),
            (true, false, Some(A::Queue), None, M::Queue),
            (true, true, Some(A::Queue), None, M::Steer),
            (true, false, Some(A::Restart), None, M::Restart),
            (true, true, Some(A::Restart), None, M::Queue),
            (true, false, None, Some(false), M::Queue),
            (true, true, Some(A::Queue), Some(false), M::Queue),
            (true, false, Some(A::Restart), Some(true), M::Restart),
        ];
        for &(running, alternate_modifier, active_turn_default, can_steer, want) in rows {
            let input = DispatchInput {
                running,
                alternate_modifier,
                active_turn_default,
                can_steer,
            };
            assert_eq!(resolve_dispatch_mode(input), want, "{input:?}");
        }
        assert_eq!(alternate_action(None), A::Queue);
        assert_eq!(alternate_action(Some(A::Queue)), A::Steer);
        assert_eq!(alternate_action(Some(A::Restart)), A::Queue);
    }

    #[test]
    fn compaction_blocks_steering_like_the_web() {
        let during = |text: Option<&str>, attachments: usize, steers: bool| {
            compaction_blocks_steering(&CompactionInput {
                compact_command_is_active: false,
                compaction_running: true,
                steers_during_compaction: steers,
                run_message: text.map(|text| (text, attachments)),
                run_known: true,
            })
        };
        for text in [
            "/compact",
            "  /COMPACT  ",
            "/compact keep the debugging notes",
        ] {
            assert!(during(Some(text), 0, true), "{text}");
        }
        for text in [
            Some("Read the code"),
            Some("/compactify"),
            Some("please /compact"),
            None,
        ] {
            assert!(!during(text, 0, true), "{text:?}");
        }
        assert!(!during(Some("/compact"), 1, true));
        assert!(during(Some("Read the code"), 0, false));
        assert!(compaction_blocks_steering(&CompactionInput {
            compact_command_is_active: true,
            compaction_running: false,
            steers_during_compaction: true,
            run_message: None,
            run_known: false,
        }));
        assert!(!compaction_blocks_steering(&CompactionInput {
            compact_command_is_active: false,
            compaction_running: false,
            steers_during_compaction: false,
            run_message: Some(("/compact", 0)),
            run_known: true,
        }));
    }

    #[test]
    fn enter_intents() {
        assert_eq!(submit_intent_for_enter(true, false, false, false), None);
        assert_eq!(submit_intent_for_enter(true, false, true, true), None);
        assert_eq!(submit_intent_for_enter(false, true, false, true), None);
        assert_eq!(
            submit_intent_for_enter(false, false, false, true),
            Some(SubmitIntent::Foreground)
        );
        assert_eq!(
            submit_intent_for_enter(false, false, true, false),
            Some(SubmitIntent::Foreground)
        );
        assert_eq!(
            submit_intent_for_enter(false, false, true, true),
            Some(SubmitIntent::Alternate)
        );
    }

    fn message() -> OutgoingMessage {
        OutgoingMessage {
            message_id: "m1".into(),
            text: "Fix the bug".into(),
            attachments: vec![],
        }
    }

    fn selection() -> ModelSelection {
        ModelSelection {
            instance_id: "devReplay".into(),
            model: "showcase".into(),
            options: vec![("effort".into(), json!("high"))],
        }
    }

    #[test]
    fn first_message_launches_the_thread() {
        let command = build_launch(&LaunchInput {
            command_id: "c1".into(),
            thread_id: "t1".into(),
            project_id: "p1".into(),
            model_selection: selection(),
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Plan,
            workspace_strategy: None,
            message: message(),
        });
        assert_eq!(
            command,
            json!({
                "commandId": "c1",
                "creationSource": "web",
                "threadId": "t1",
                "projectId": "p1",
                "title": "Fix the bug",
                "generateTitle": true,
                "modelSelection": {
                    "instanceId": "devReplay",
                    "model": "showcase",
                    "options": [{"id": "effort", "value": "high"}],
                },
                "runtimeMode": "full-access",
                "interactionMode": "plan",
                "workspaceStrategy": {"type": "root"},
                "initialMessage": {"messageId": "m1", "text": "Fix the bug", "attachments": []},
            })
        );
    }

    #[test]
    fn follow_up_dispatch_modes_and_intents() {
        let send = |mode| {
            build_send(&SendInput {
                command_id: "c1".into(),
                thread_id: "t1".into(),
                mode,
                model_selection: None,
                message: message(),
            })
        };
        let rows = [
            (M::Auto, "start_immediately", Some("auto")),
            (M::Steer, "start_immediately", Some("steer")),
            (M::Restart, "start_immediately", Some("restart")),
            (M::Queue, "queue_after_active", None),
        ];
        for (mode, dispatch, intent) in rows {
            let command = send(mode);
            assert_eq!(command["type"], "message.dispatch");
            assert_eq!(
                command["dispatchMode"],
                json!({"type": dispatch}),
                "{mode:?}"
            );
            assert_eq!(
                command.get("deliveryIntent").and_then(Value::as_str),
                intent
            );
            assert_eq!(command["createdBy"], "user");
            assert_eq!(command["text"], "Fix the bug");
            assert!(command.get("modelSelection").is_none());
        }
        let with_model = build_send(&SendInput {
            command_id: "c1".into(),
            thread_id: "t1".into(),
            mode: M::Auto,
            model_selection: Some(selection()),
            message: message(),
        });
        assert_eq!(with_model["modelSelection"]["model"], "showcase");
    }

    #[test]
    fn title_seed_truncates_like_the_web() {
        assert_eq!(title_seed("  hello  "), "hello");
        assert_eq!(title_seed(""), "New thread");
        let long = "a".repeat(60);
        assert_eq!(title_seed(&long), format!("{}...", "a".repeat(50)));
        assert_eq!(title_seed(&"é".repeat(50)), "é".repeat(50));
    }
}
