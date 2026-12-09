//! Which replies a folded turn keeps visible. Port of `packages/shared/src/turnFoldReplies.ts`.

use std::collections::HashSet;

use regex::Regex;
use t3_protocol::{
    OrchestrationV2TurnItem as TurnItem, OrchestrationV2TurnItemAssistantMessagePhase as Phase,
};

use crate::item::ItemType;
use crate::item::TurnItemExt;
use crate::text::{js_trim, utf16_len};

/// `TurnFoldReplyEntry`: one settled turn step, reduced to what decides retained replies.
#[derive(Debug, Clone, PartialEq)]
pub enum FoldReply<'a> {
    Assistant {
        id: &'a str,
        text: &'a str,
        phase: Option<&'a Phase>,
        is_async: bool,
    },
    Steer,
    QuestionAnswer,
    InteractivePause,
    Reasoning,
    Work {
        tool_name: Option<&'a str>,
    },
}

fn rich_structure(text: &str) -> bool {
    re!(r"(?m)(?:^#{1,6}\s+\S|^```|^\|.+\|\s*$)").is_match(text)
}

fn list_items(text: &str) -> usize {
    re!(r"(?m)^\s*(?:[-*+]|[0-9]+\.)\s+\S")
        .find_iter(text)
        .count()
}

/// `looksLikeInterimNarration` (`orchestrationV2Timeline.ts`).
pub fn looks_like_interim_narration(text: &str) -> bool {
    let trimmed = js_trim(text);
    let start = re!(
        r"(?i)^(?:now )?(?:let me|i(?:['’]ll| will| am|['’]m) (?:now |going to )?(?:check|read|look|inspect|run|search|edit|update|fix|test|verify|start|open|create|write|build|investigate|fetch|pull|push|commit|wait|watch|review|compare|trace|find|grep|scan|query|continue|proceed|try|clean|kill|stop)|i(?:['’]m| am) (?:now |still |currently )?(?:checking|reading|looking|inspecting|running|searching|editing|updating|fixing|testing|verifying|starting|opening|creating|writing|building|investigating|fetching|pulling|pushing|committing|waiting|watching|reviewing|comparing|tracing|finding|grepping|scanning|querying|continuing|proceeding|trying|cleaning|killing|stopping))\b"
    );
    let answer_opener = re!(
        r"(?i)^(?:now )?let me\s+(?:just |briefly )?(?:take a (?:moment|second) to )?(?:know|be (?:clear|honest|direct|upfront|explicit)|summarize|explain|clarify|recap|answer|restate|reiterate)\b"
    );
    start.is_match(trimmed) && !answer_opener.is_match(trimmed)
}

fn is_short_interim_narration(text: &str) -> bool {
    utf16_len(text) < 320
        && !text.contains("\n\n")
        && !rich_structure(text)
        && list_items(text) == 0
        && looks_like_interim_narration(text)
}

fn is_thin_reply(text: &str) -> bool {
    utf16_len(text) <= 260 && !rich_structure(text) && list_items(text) < 2
}

/// `turnItemFoldReplyEntry`: how a non-reply item counts between two replies.
pub fn item_fold_reply(item: Option<&TurnItem>) -> FoldReply<'_> {
    let kind = item.and_then(TurnItemExt::item_type);
    match kind {
        Some(ItemType::Reasoning) => FoldReply::Reasoning,
        Some(
            ItemType::UserInputRequest
            | ItemType::ApprovalRequest
            | ItemType::SecretRequest
            | ItemType::LinkRequest
            | ItemType::FeedbackRequest
            | ItemType::HandoffRequest,
        ) => FoldReply::InteractivePause,
        _ => FoldReply::Work {
            tool_name: match item {
                Some(TurnItem::DynamicTool(d)) => d.tool_name.as_deref(),
                _ => None,
            },
        },
    }
}

fn is_async_reply(entry: &FoldReply<'_>) -> bool {
    matches!(entry, FoldReply::Assistant { is_async: true, .. })
}

fn tool_matches(entry: &FoldReply<'_>, pattern: &Regex) -> bool {
    matches!(entry, FoldReply::Work { tool_name: Some(name) } if pattern.is_match(name))
}

struct Reply<'a> {
    id: &'a str,
    text: &'a str,
    phase: Option<&'a Phase>,
}

fn reply_before<'a>(
    entries: &[FoldReply<'a>],
    index: usize,
    mut skip: impl FnMut(&FoldReply<'a>) -> bool,
) -> Option<Reply<'a>> {
    for entry in entries[..index].iter().rev() {
        if matches!(entry, FoldReply::Reasoning) || skip(entry) {
            continue;
        }
        return match entry {
            FoldReply::Assistant {
                id, text, phase, ..
            } => Some(Reply {
                id,
                text,
                phase: *phase,
            }),
            _ => None,
        };
    }
    None
}

/// `selectRetainedTurnFoldAssistantIds`.
pub fn retained_reply_ids(entries: &[FoldReply<'_>]) -> HashSet<String> {
    let question_tool = re!(r"(?i)(?:^|[._:/-])(?:askuserquestion|ask_question)$");
    let pause_tool = re!(r"(?i)(?:^|[._:/-])(?:askuserquestion|ask_question|request_secret)$");
    let housekeeping_tool = re!(
        r"(?i)(?:^|[._:/-])(?:watch_pull_request|unwatch_pull_request|link_pull_requests?|link_issue|t3_background_wait|taskstop|manage_task|t3_preview_close|preview_close|device_close|t3_thread_organize)$"
    );
    let mut retained = HashSet::new();
    for (index, entry) in entries.iter().enumerate() {
        if let FoldReply::Assistant {
            id, is_async: true, ..
        } = entry
        {
            retained.insert((*id).to_owned());
            continue;
        }
        if matches!(entry, FoldReply::QuestionAnswer) {
            let reply = reply_before(entries, index, |skipped| {
                is_async_reply(skipped) || tool_matches(skipped, question_tool)
            });
            if let Some(reply) = reply.filter(|r| r.phase != Some(&Phase::Commentary)) {
                retained.insert(reply.id.to_owned());
            }
        }
        if matches!(entry, FoldReply::Steer) {
            let mut crossed_pause = false;
            let reply = reply_before(entries, index, |skipped| {
                if is_async_reply(skipped) {
                    return true;
                }
                let pause = matches!(
                    skipped,
                    FoldReply::InteractivePause | FoldReply::QuestionAnswer
                ) || tool_matches(skipped, pause_tool);
                crossed_pause |= pause;
                pause
            });
            let Some(reply) = reply.filter(|r| r.phase != Some(&Phase::Commentary)) else {
                continue;
            };
            let text = js_trim(reply.text);
            if crossed_pause || (utf16_len(text) >= 120 && !is_short_interim_narration(text)) {
                retained.insert(reply.id.to_owned());
            }
        }
    }

    let Some(terminal_index) = entries.iter().rposition(|e| {
        matches!(
            e,
            FoldReply::Assistant {
                is_async: false,
                ..
            }
        )
    }) else {
        return retained;
    };
    let FoldReply::Assistant { text, .. } = &entries[terminal_index] else {
        return retained;
    };
    let terminal_text = js_trim(text);
    if !is_thin_reply(terminal_text) {
        return retained;
    }
    let mut housekeeping = 0;
    let reply = reply_before(entries, terminal_index, |skipped| {
        if let FoldReply::Assistant { text, is_async, .. } = skipped {
            return *is_async || utf16_len(js_trim(text)) < 180;
        }
        if !tool_matches(skipped, housekeeping_tool) {
            return false;
        }
        housekeeping += 1;
        housekeeping <= 4
    });
    let Some(reply) = reply.filter(|r| r.phase.is_none()) else {
        return retained;
    };
    let text = js_trim(reply.text);
    if utf16_len(text) as f64 >= utf16_len(terminal_text) as f64 * 1.5
        && !is_short_interim_narration(text)
    {
        retained.insert(reply.id.to_owned());
    }
    retained
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply<'a>(id: &'a str, text: &'a str) -> FoldReply<'a> {
        FoldReply::Assistant {
            id,
            text,
            phase: None,
            is_async: false,
        }
    }

    #[test]
    fn interim_narration_matches_progress_notes_only() {
        assert!(looks_like_interim_narration("Let me check the tests"));
        assert!(looks_like_interim_narration("I'm running the build now"));
        assert!(!looks_like_interim_narration(
            "Let me be clear: this is done"
        ));
        assert!(!looks_like_interim_narration("The fix is in."));
    }

    #[test]
    fn sign_off_after_housekeeping_keeps_the_answer_before_it() {
        let summary = "Closed #25391, #24213, and #16016 as fixed, plus #16252 since it no longer occurs, each with a reason comment; #25623 was already closed, and #25632 is now updated with main merged in at 0a511f7.";
        let entries = [
            FoldReply::Work { tool_name: None },
            reply("assistant-summary", summary),
            FoldReply::Work {
                tool_name: Some("mcp__t3-code__watch_pull_request"),
            },
            reply("assistant-final", "Watching #25632."),
        ];
        assert_eq!(
            retained_reply_ids(&entries),
            HashSet::from(["assistant-summary".to_owned()])
        );
        let after_real_work = [
            reply("assistant-summary", summary),
            FoldReply::Work { tool_name: None },
            reply("assistant-final", "Watching #25632."),
        ];
        assert!(retained_reply_ids(&after_real_work).is_empty());
    }

    #[test]
    fn steer_keeps_a_substantial_reply_before_it() {
        let answer = "The cache is keyed by thread, so two tabs share it. ".repeat(4);
        let entries = [reply("a", &answer), FoldReply::Steer, reply("b", &answer)];
        assert!(retained_reply_ids(&entries).contains("a"));
        let narration = [
            reply("a", "Let me check the logs."),
            FoldReply::Steer,
            reply("b", &answer),
        ];
        assert!(retained_reply_ids(&narration).is_empty());
    }
}
