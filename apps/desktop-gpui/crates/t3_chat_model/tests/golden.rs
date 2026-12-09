//! Replays every fixture stream and compares entries, rows, pending requests and apply outcomes
//! with the snapshots `apps/web/scripts/export-chat-golden.ts` wrote from the web pipeline.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use t3_chat_model::{
    ApplyOutcome, ChatMessage, CheckpointSummary, EntryKind, EntryOpts, LatestRun, PendingRequests,
    ProposedPlan, Row, RowContext, RowKind, RowsCache, ThreadProjection, TimelineEntry,
    ToolCallVisibility, WorkEntry, apply_stream_item, derive_entries, derive_rows,
    pending_requests,
};
use t3_protocol::{OrchestrationV2ThreadStreamItem as StreamItem, RunId};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn message_snap(message: &ChatMessage) -> Value {
    json!({
        "id": message.id.as_str(),
        "role": message.role.as_str(),
        "text": message.text,
        "streaming": message.streaming,
        "runId": message.run_id.as_ref().map(RunId::as_str),
        "createdAt": message.created_at,
        "updatedAt": message.updated_at,
        "inputIntent": message.input_intent.as_ref().map(|i| i.as_str()),
        "attachmentIds": message
            .attachments
            .iter()
            .map(|a| serde_json::to_value(a).ok().and_then(|v| v.get("id").cloned()).unwrap_or(Value::Null))
            .collect::<Vec<_>>(),
        "hasContext": message.context.is_some(),
    })
}

fn plan_snap(plan: &ProposedPlan) -> Value {
    json!({
        "id": plan.id.as_str(),
        "runId": plan.run_id.as_ref().map(RunId::as_str),
        "planMarkdown": plan.plan_markdown,
        "status": plan.status.as_str(),
        "createdAt": plan.created_at,
        "updatedAt": plan.updated_at,
    })
}

fn work_snap(entry: &WorkEntry) -> Value {
    json!({
        "id": entry.id,
        "createdAt": entry.created_at,
        "runId": entry.run_id.as_ref().map(RunId::as_str),
        "label": entry.label,
        "detail": entry.detail,
        "command": entry.command,
        "changedFiles": entry.changed_files,
        "tone": entry.tone.as_str(),
        "toolTitle": entry.tool_title,
        "itemType": entry.item_type.map(|t| t.as_str()),
        "toolLifecycleStatus": entry.tool_lifecycle_status.map(|s| s.as_str()),
        "sourceActivityKind": entry.source_activity_kind,
        "hasQuestionAnswer": entry.question_answer.is_some(),
        "itemId": entry.projected.as_ref().map(|p| p.item_id()),
        "viewedImagePath": entry.viewed_image_path,
    })
}

trait ItemId {
    fn item_id(&self) -> String;
}

impl ItemId for t3_chat_model::Projected {
    fn item_id(&self) -> String {
        use t3_chat_model::TurnItemExt;
        self.item.id().to_string()
    }
}

fn entry_snap(entry: &TimelineEntry) -> Value {
    let mut base = json!({
        "id": entry.id,
        "kind": entry.kind_str(),
        "createdAt": entry.created_at,
        "attemptId": entry.attempt.as_ref().map(|a| a.id.as_str()),
        "attemptStatus": entry.attempt.as_ref().map(|a| a.status.as_str()),
        "historyOrdinal": entry.history_ordinal,
    });
    let extra = match &entry.kind {
        EntryKind::Message { message, projected } => json!({
            "message": message_snap(message),
            "itemId": projected.as_ref().map(|p| p.item_id()),
        }),
        EntryKind::ProposedPlan { plan } => json!({ "plan": plan_snap(plan) }),
        EntryKind::SentMessage { run_id, text } => {
            json!({ "runId": run_id.as_ref().map(RunId::as_str), "text": text })
        }
        EntryKind::Work { entry } => json!({ "work": work_snap(entry) }),
        EntryKind::Event { projected } => {
            use t3_chat_model::TurnItemExt;
            json!({
                "itemId": projected.item_id(),
                "itemType": projected.item.item_type().map(|t| t.as_str()),
            })
        }
    };
    merge(&mut base, extra);
    base
}

fn merge(base: &mut Value, extra: Value) {
    if let (Some(base), Value::Object(extra)) = (base.as_object_mut(), extra) {
        base.extend(extra);
    }
}

fn row_snap(row: &Row) -> Value {
    use t3_chat_model::TurnItemExt;
    let mut base = json!({
        "kind": row.kind_str(),
        "id": row.id,
        "createdAt": row.created_at,
        "continuesWorkLog": row.continues_work_log,
        "historyEndOrdinal": row.history_end_ordinal(),
    });
    let extra = match &row.kind {
        RowKind::Work {
            entries,
            expanded_tool_group,
        } => json!({
            "entries": entries.iter().map(work_snap).collect::<Vec<_>>(),
            "expandedToolGroup": expanded_tool_group,
        }),
        RowKind::WorkLive {
            entry,
            entries,
            group_id,
            expanded,
            active,
            thought,
        } => json!({
            "entryId": entry.id,
            "entries": entries.iter().map(work_snap).collect::<Vec<_>>(),
            "groupId": group_id,
            "expanded": expanded,
            "active": active,
            "thoughtId": thought.as_ref().map(|t| t.id.clone()),
        }),
        RowKind::Working { compacting } => json!({ "compacting": compacting }),
        RowKind::Thinking {
            label,
            group_id,
            expanded,
        } => json!({ "label": label, "groupId": group_id, "expanded": expanded }),
        RowKind::WorkToggle {
            run_id,
            group_id,
            hidden_count,
            expanded,
            has_failure,
        } => json!({
            "runId": run_id.as_ref().map(RunId::as_str),
            "groupId": group_id,
            "hiddenCount": hidden_count,
            "expanded": expanded,
            "hasFailure": has_failure,
        }),
        RowKind::ViewedImages { images } => json!({
            "images": images
                .iter()
                .map(|i| json!({ "path": i.path, "pending": i.pending }))
                .collect::<Vec<_>>(),
        }),
        RowKind::TurnFold {
            deferred_work_item_ids,
            run_id,
            label,
            expanded,
        } => json!({
            "deferredWorkItemIds": deferred_work_item_ids,
            "runId": run_id,
            "label": label,
            "expanded": expanded,
        }),
        RowKind::AttemptFold {
            deferred_work_item_ids,
            run_id,
            attempt_id,
            label,
            expanded,
        } => json!({
            "deferredWorkItemIds": deferred_work_item_ids,
            "runId": run_id.as_str(),
            "attemptId": attempt_id,
            "label": label,
            "expanded": expanded,
        }),
        RowKind::ContextCompaction {
            label,
            token_counts,
            active,
            title,
            compacted,
            failed,
            failure,
        } => json!({
            "label": label,
            "tokenCounts": token_counts.as_ref().map(|(b, a)| vec![b.clone(), a.clone()]),
            "active": active,
            "title": title,
            "compacted": compacted,
            "failed": failed,
            "failure": failure,
        }),
        RowKind::Message {
            message,
            projected,
            show_assistant_meta,
            suppress_empty_response,
            show_assistant_copy_button,
            assistant_copy_streaming,
            revert_turn_count,
            grouped_with_next,
            grouped_with_previous,
            continues_steer,
        } => json!({
            "message": message_snap(message),
            "itemId": projected.as_ref().map(|p| p.item_id()),
            "showAssistantMeta": show_assistant_meta,
            "suppressEmptyResponse": suppress_empty_response,
            "showAssistantCopyButton": show_assistant_copy_button,
            "assistantCopyStreaming": assistant_copy_streaming,
            "revertTurnCount": revert_turn_count,
            "groupedWithNext": grouped_with_next,
            "groupedWithPrevious": grouped_with_previous,
            "continuesSteer": continues_steer,
        }),
        RowKind::AssistantMeta {
            message,
            projected,
            show_assistant_copy_button,
            assistant_copy_streaming,
        } => json!({
            "messageId": message.id.as_str(),
            "itemId": projected.as_ref().map(|p| p.item_id()),
            "showAssistantCopyButton": show_assistant_copy_button,
            "assistantCopyStreaming": assistant_copy_streaming,
        }),
        RowKind::Event {
            projected,
            subagents,
            resource_summary,
        } => json!({
            "itemId": projected.item_id(),
            "itemType": projected.item.item_type().map(|t| t.as_str()),
            "subagentItemIds": subagents.iter().map(|s| s.item_id()).collect::<Vec<_>>(),
            "resourceSummary": resource_summary,
        }),
        RowKind::ProposedPlan { plan } => json!({ "plan": plan_snap(plan) }),
        RowKind::SentMessage { text } => json!({ "text": text }),
    };
    merge(&mut base, extra);
    base
}

fn pending_snap(pending: &PendingRequests) -> Value {
    json!({
        "approvals": pending.approvals.iter().map(|a| json!({
            "requestId": a.request_id.as_str(),
            "requestKind": a.request_kind.as_str(),
            "createdAt": a.created_at,
            "detail": a.detail(),
            "responseCapability": if a.live { "live" } else { "not_resumable" },
        })).collect::<Vec<_>>(),
        "userInputs": pending.user_inputs.iter().map(|u| json!({
            "requestId": u.request_id.as_str(),
            "createdAt": u.created_at,
            "questionIds": u.questions.iter().map(|q| q.id.clone()).collect::<Vec<_>>(),
            "dismissible": u.dismissible,
        })).collect::<Vec<_>>(),
    })
}

fn strings(value: &Value, key: &str) -> HashSet<String> {
    value[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

fn opt_string(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn row_context(context: &Value) -> RowContext {
    let latest_run = context["latestRun"].as_object().map(|run| LatestRun {
        run_id: RunId::new(run["runId"].as_str().unwrap_or_default()),
        status: serde_json::from_value(run["status"].clone()).expect("run status"),
        started_at: opt_string(&run["startedAt"]),
        completed_at: opt_string(&run["completedAt"]),
        turn_ended: run["turnEnded"].as_bool().unwrap_or(false),
    });
    RowContext {
        pending_approval_request_ids: strings(context, "pendingApprovalRequestIds"),
        latest_run,
        running_run_id: context["runningRunId"].as_str().map(RunId::new),
        expanded_run_ids: strings(context, "expandedRunIds"),
        expanded_attempt_ids: strings(context, "expandedAttemptIds"),
        expanded_work_group_ids: strings(context, "expandedWorkGroupIds"),
        is_working: context["isWorking"].as_bool().unwrap_or(false),
        runless_work_active: context["runlessWorkActive"].as_bool().unwrap_or(false),
        active_turn_started_at: opt_string(&context["activeTurnStartedAt"]),
        checkpoints: context["checkpoints"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| CheckpointSummary {
                run_id: RunId::new(c["runId"].as_str().unwrap_or_default()),
                checkpoint_turn_count: c["checkpointTurnCount"].as_i64().unwrap_or_default(),
                stale: c["status"] == "stale",
            })
            .collect(),
        supports_conversation_rollback: context["supportsConversationRollback"]
            .as_bool()
            .unwrap_or(false),
        thread_start_checkpoint_available: context["threadStartCheckpointAvailable"]
            .as_bool()
            .unwrap_or(false),
        history_gap_ordinals: context["historyGapOrdinals"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_i64)
            .collect(),
        available_revert_turn_counts: None::<HashMap<Option<String>, i64>>,
        tool_call_visibility: ToolCallVisibility::parse(
            context["toolCallVisibility"].as_str().unwrap_or("showAll"),
        ),
        revealed_message_id: opt_string(&context["revealedMessageId"]),
    }
}

fn outcome_str(outcome: ApplyOutcome) -> &'static str {
    match outcome {
        ApplyOutcome::Applied => "applied",
        ApplyOutcome::NeedsResync => "resync",
        ApplyOutcome::Ignored => "ignored",
    }
}

/// The first differing path, so a failure names the field instead of dumping both documents.
fn first_difference(path: &str, expected: &Value, actual: &Value) -> Option<String> {
    match (expected, actual) {
        (Value::Object(e), Value::Object(a)) => {
            let keys: std::collections::BTreeSet<&String> = e.keys().chain(a.keys()).collect();
            keys.into_iter().find_map(|key| {
                first_difference(
                    &format!("{path}.{key}"),
                    e.get(key).unwrap_or(&Value::Null),
                    a.get(key).unwrap_or(&Value::Null),
                )
            })
        }
        (Value::Array(e), Value::Array(a)) => {
            if let Some(diff) = e
                .iter()
                .zip(a)
                .enumerate()
                .find_map(|(i, (e, a))| first_difference(&format!("{path}[{i}]"), e, a))
            {
                return Some(diff);
            }
            (e.len() != a.len()).then(|| {
                let ids = |v: &Vec<Value>| {
                    v.iter()
                        .map(|x| x["id"].as_str().unwrap_or("?").to_owned())
                        .collect::<Vec<_>>()
                };
                format!(
                    "{path}: length {} != {}\n  expected {:?}\n  actual   {:?}",
                    e.len(),
                    a.len(),
                    ids(e),
                    ids(a)
                )
            })
        }
        _ if expected == actual => None,
        _ => Some(format!("{path}: expected {expected}, got {actual}")),
    }
}

#[test]
fn rows_match_the_web_pipeline() {
    let mut files: Vec<PathBuf> = std::fs::read_dir(fixtures())
        .expect("fixtures dir")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort();
    assert!(
        files.len() >= 8,
        "expected at least 8 fixtures, found {}",
        files.len()
    );
    let mut failures = Vec::new();
    for file in &files {
        let name = file
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let golden: Value =
            serde_json::from_str(&std::fs::read_to_string(file).expect("read fixture"))
                .expect("json");
        let stream = golden["stream"].as_array().expect("stream");
        let mut state = ThreadProjection::default();
        let mut cache = RowsCache::default();
        let mut applied = 0;
        for checkpoint in golden["checkpoints"].as_array().expect("checkpoints") {
            let label = checkpoint["label"].as_str().unwrap_or_default();
            let after = checkpoint["after"].as_u64().unwrap_or_default() as usize;
            let mut outcomes = Vec::new();
            while applied < after {
                let item: StreamItem =
                    serde_json::from_value(stream[applied].clone()).expect("stream item decodes");
                outcomes.push(Value::from(outcome_str(apply_stream_item(
                    &mut state, item,
                ))));
                applied += 1;
            }
            let projection = state.data.as_ref().expect("snapshot loaded");
            let entries = derive_entries(projection, &EntryOpts::default());
            let context = row_context(&checkpoint["context"]);
            let rows = derive_rows(&entries, &context);
            cache.update(&entries, &context);
            if cache.rows().iter().map(|row| &**row).ne(rows.iter()) {
                failures.push(format!(
                    "{name} [{label}] RowsCache rows differ from derive_rows"
                ));
            }
            let actual = json!({
                "outcomes": outcomes,
                "sequence": state.last_sequence,
                "pendingRequests": pending_snap(&pending_requests(projection)),
                "entries": entries.iter().map(|e| entry_snap(e)).collect::<Vec<_>>(),
                "rows": rows.iter().map(row_snap).collect::<Vec<_>>(),
            });
            for key in ["outcomes", "sequence", "pendingRequests", "entries", "rows"] {
                if let Some(diff) = first_difference(key, &checkpoint[key], &actual[key]) {
                    failures.push(format!("{name} [{label}] {diff}"));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
