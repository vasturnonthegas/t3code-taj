// Runs fixture streams through the web row pipeline and writes the snapshots the Rust chat model
// (apps/desktop-gpui/crates/t3_chat_model) must reproduce. Loaded by ../export-chat-golden.ts.
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";

import { OrchestrationV2ThreadStreamItem, type RunId } from "@t3tools/contracts";
import { derivePendingThreadRequests } from "@t3tools/client-runtime/state/thread-requests";
import { createQuestionHistoryProjector } from "@t3tools/client-runtime/state/thread-requests";
import {
  applyThreadStreamItem,
  initialThreadStreamState,
  type ThreadStreamState,
} from "@t3tools/client-runtime/state/thread-stream";
import {
  T3_MCP_TOOL_NAMES,
  resolveT3McpToolDefinition,
} from "@t3tools/shared/t3McpToolPresentation";
import * as DateTime from "effect/DateTime";
import * as Schema from "effect/Schema";

import {
  deriveMessagesTimelineRows,
  timelineRowHistoryEndOrdinal,
  type MessagesTimelineRow,
} from "../../src/components/chat/MessagesTimeline.logic";
import {
  deriveTimelineEntriesFromVisibleTurnItems,
  type TimelineEntry,
  type WorkLogEntry,
} from "../../src/session-logic";
import type { ChatMessage, ProposedPlan } from "../../src/types";
import { CASES, type CaseContext, type ChatCase } from "./cases";

type Json = null | boolean | number | string | Json[] | { [key: string]: Json };

const decodeItem = Schema.decodeUnknownSync(OrchestrationV2ThreadStreamItem);

const iso = (value: unknown): string | null =>
  value === null || value === undefined
    ? null
    : DateTime.isDateTime(value)
      ? DateTime.formatIso(value)
      : String(value);

const opt = <T>(value: T | undefined | null): T | null => (value === undefined ? null : value);

function messageSnap(message: ChatMessage): Json {
  return {
    id: message.id,
    role: message.role,
    text: message.text,
    streaming: message.streaming,
    runId: opt(message.runId),
    createdAt: message.createdAt,
    updatedAt: message.updatedAt,
    inputIntent: opt(message.inputIntent),
    attachmentIds: (message.attachments ?? []).map((attachment) => attachment.id),
    hasContext: message.context !== undefined,
  };
}

function planSnap(plan: ProposedPlan): Json {
  return {
    id: plan.id,
    runId: opt(plan.runId),
    planMarkdown: plan.planMarkdown,
    status: plan.status,
    createdAt: plan.createdAt,
    updatedAt: plan.updatedAt,
  };
}

function workSnap(entry: WorkLogEntry): Json {
  return {
    id: entry.id,
    createdAt: entry.createdAt,
    runId: opt(entry.runId),
    label: entry.label,
    detail: opt(entry.detail),
    command: opt(entry.command),
    changedFiles: entry.changedFiles === undefined ? null : [...entry.changedFiles],
    tone: entry.tone,
    toolTitle: opt(entry.toolTitle),
    itemType: opt(entry.itemType),
    toolLifecycleStatus: opt(entry.toolLifecycleStatus),
    sourceActivityKind: opt(entry.sourceActivityKind),
    hasQuestionAnswer: entry.questionAnswer !== undefined,
    itemId: opt(entry.projectedItem?.item.id),
    viewedImagePath: opt(entry.viewedImagePath),
  };
}

function entrySnap(entry: TimelineEntry): Json {
  const base = {
    id: entry.id,
    kind: entry.kind,
    createdAt: entry.createdAt,
    attemptId: opt(entry.attempt?.id),
    attemptStatus: opt(entry.attempt?.status),
    historyOrdinal: opt(entry.historyOrdinal),
  };
  switch (entry.kind) {
    case "message":
      return {
        ...base,
        message: messageSnap(entry.message),
        itemId: opt(entry.projectedItem?.item.id),
      };
    case "proposed-plan":
      return { ...base, plan: planSnap(entry.proposedPlan) };
    case "sent-message":
      return { ...base, runId: opt(entry.runId), text: entry.text };
    case "work":
      return { ...base, work: workSnap(entry.entry) };
    case "event":
      return {
        ...base,
        itemId: entry.projectedItem.item.id,
        itemType: entry.projectedItem.item.type,
      };
    default:
      throw new Error(`Unsupported entry kind ${entry.kind}`);
  }
}

function rowSnap(row: MessagesTimelineRow): Json {
  const base = {
    kind: row.kind,
    id: row.id,
    createdAt: row.createdAt ?? null,
    continuesWorkLog: row.continuesWorkLog === true,
    historyEndOrdinal: opt(timelineRowHistoryEndOrdinal(row)),
  };
  switch (row.kind) {
    case "work":
      return {
        ...base,
        entries: row.groupedEntries.map(workSnap),
        expandedToolGroup: row.isExpandedToolGroup,
      };
    case "work-live":
      return {
        ...base,
        entryId: row.entry.id,
        entries: row.groupedEntries.map(workSnap),
        groupId: row.groupId,
        expanded: row.expanded,
        active: row.active,
        thoughtId: opt(row.thought?.id),
      };
    case "working":
      return { ...base, compacting: row.compacting === true };
    case "thinking":
      return {
        ...base,
        label: opt(row.label),
        groupId: opt(row.groupId),
        expanded: opt(row.expanded),
      };
    case "work-toggle":
      return {
        ...base,
        runId: opt(row.runId),
        groupId: row.groupId,
        hiddenCount: row.hiddenCount,
        expanded: row.expanded,
        hasFailure: row.hasFailure,
      };
    case "viewed-images":
      return { ...base, images: row.images.map(({ path, pending }) => ({ path, pending })) };
    case "turn-fold":
      return {
        ...base,
        deferredWorkItemIds: [...(row.deferredWorkItemIds ?? [])],
        runId: row.runId,
        label: row.label,
        expanded: row.expanded,
      };
    case "attempt-fold":
      return {
        ...base,
        deferredWorkItemIds: [...(row.deferredWorkItemIds ?? [])],
        runId: row.runId,
        attemptId: row.attemptId,
        label: row.label,
        expanded: row.expanded,
      };
    case "context-compaction":
      return {
        ...base,
        label: row.label,
        tokenCounts:
          row.tokenCounts === null ? null : [row.tokenCounts.before, row.tokenCounts.after],
        active: row.active,
        title: opt(row.title),
        compacted: row.compacted === true,
        failed: row.failed === true,
        failure: opt(row.failure),
      };
    case "message":
      return {
        ...base,
        message: messageSnap(row.message),
        itemId: opt(row.projectedItem?.item.id),
        showAssistantMeta: row.showAssistantMeta,
        suppressEmptyResponse: row.suppressEmptyResponse === true,
        showAssistantCopyButton: row.showAssistantCopyButton,
        assistantCopyStreaming: row.assistantCopyStreaming,
        revertTurnCount: opt(row.revertTurnCount),
        groupedWithNext: opt(row.groupedWithNext),
        groupedWithPrevious: opt(row.groupedWithPrevious),
        continuesSteer: opt(row.continuesSteer),
      };
    case "assistant-meta":
      return {
        ...base,
        messageId: row.message.id,
        itemId: opt(row.projectedItem?.item.id),
        showAssistantCopyButton: row.showAssistantCopyButton,
        assistantCopyStreaming: row.assistantCopyStreaming,
      };
    case "event":
      return {
        ...base,
        itemId: row.projectedItem.item.id,
        itemType: row.projectedItem.item.type,
        subagentItemIds: (row.subagents ?? []).map((subagent) => subagent.item.id),
        resourceSummary: row.resourceSummary === true,
      };
    case "proposed-plan":
      return { ...base, plan: planSnap(row.proposedPlan) };
    case "sent-message":
      return { ...base, text: row.text };
    default:
      throw new Error(`Unsupported row kind ${row.kind}`);
  }
}

function decodeStreamItem(chatCase: ChatCase, index: number) {
  const raw = chatCase.stream[index]!;
  try {
    return decodeItem(raw);
  } catch (error) {
    const what =
      raw.kind === "event" ? `${raw.event.type}/${raw.event.payload?.type ?? ""}` : raw.kind;
    throw new Error(`${chatCase.name}[${index}] ${what}: ${String(error).slice(0, 1500)}`, {
      cause: error,
    });
  }
}

type Outcome = "applied" | "ignored" | "resync";

function applyItem(state: ThreadStreamState, item: OrchestrationV2ThreadStreamItem) {
  const next = applyThreadStreamItem(state, item);
  let outcome: Outcome = "applied";
  if (item.kind === "synchronized" || item.kind === "unknown-event") outcome = "ignored";
  else if (item.kind !== "snapshot" && item.sequence <= state.sequence) outcome = "ignored";
  else if (item.kind === "text-delta" && next === state) outcome = "resync";
  return { next, outcome };
}

const ACTIVE_RUN = new Set(["preparing", "queued", "starting", "running", "waiting"]);

function resolveContext(state: ThreadStreamState, overrides: CaseContext) {
  const projection = state.projection!;
  const latest = [...projection.runs].sort((a, b) => a.ordinal - b.ordinal).at(-1);
  const autoRun =
    latest === undefined
      ? null
      : {
          runId: latest.id,
          status: latest.status,
          startedAt: iso(latest.startedAt),
          completedAt: iso(latest.completedAt),
          turnEnded: false,
        };
  const latestRun = overrides.latestRun === undefined ? autoRun : overrides.latestRun;
  const isWorking = overrides.isWorking ?? (latestRun !== null && ACTIVE_RUN.has(latestRun.status));
  const pending = derivePendingThreadRequests(projection);
  return {
    isWorking,
    runlessWorkActive: overrides.runlessWorkActive ?? false,
    latestRun,
    runningRunId: overrides.runningRunId ?? null,
    activeTurnStartedAt:
      overrides.activeTurnStartedAt === undefined
        ? isWorking
          ? (latestRun?.startedAt ?? null)
          : null
        : overrides.activeTurnStartedAt,
    pendingApprovalRequestIds:
      overrides.pendingApprovalRequestIds ??
      pending.approvals.map((approval) => approval.requestId),
    expandedRunIds: overrides.expandedRunIds ?? [],
    expandedAttemptIds: overrides.expandedAttemptIds ?? [],
    expandedWorkGroupIds: overrides.expandedWorkGroupIds ?? [],
    toolCallVisibility: overrides.toolCallVisibility ?? "showAll",
    supportsConversationRollback: overrides.supportsConversationRollback ?? true,
    threadStartCheckpointAvailable: overrides.threadStartCheckpointAvailable ?? true,
    checkpoints: overrides.checkpoints ?? [],
    historyGapOrdinals: overrides.historyGapOrdinals ?? [],
    revealedMessageId: overrides.revealedMessageId ?? null,
  };
}

function pendingSnap(state: ThreadStreamState): Json {
  const pending = derivePendingThreadRequests(state.projection!);
  return {
    approvals: pending.approvals.map((approval) => ({
      requestId: approval.requestId,
      requestKind: approval.requestKind,
      createdAt: approval.createdAt,
      detail: opt(approval.detail),
      responseCapability: approval.responseCapability,
    })),
    userInputs: pending.userInputs.map((input) => ({
      requestId: input.requestId,
      createdAt: input.createdAt,
      questionIds: input.questions.map((question) => question.id),
      dismissible: input.dismissible,
    })),
  };
}

function runCase(chatCase: ChatCase) {
  let state = initialThreadStreamState;
  let applied = 0;
  const checkpoints = chatCase.checkpoints.map((checkpoint) => {
    const outcomes: Outcome[] = [];
    for (; applied < checkpoint.after; applied += 1) {
      const result = applyItem(state, decodeStreamItem(chatCase, applied));
      state = result.next;
      outcomes.push(result.outcome);
    }
    const projection = state.projection!;
    const context = resolveContext(state, checkpoint.context ?? {});
    const visibleTurnItems = createQuestionHistoryProjector()(projection);
    const entries = deriveTimelineEntriesFromVisibleTurnItems({
      visibleTurnItems,
      optimisticMessages: [],
      attempts: projection.attempts,
      nodes: projection.nodes,
      plans: projection.plans,
    });
    const rows = deriveMessagesTimelineRows({
      timelineEntries: entries,
      pendingApprovalRequestIds: new Set(context.pendingApprovalRequestIds),
      latestRun: context.latestRun as never,
      runningRunId: context.runningRunId as RunId | null,
      expandedRunIds: new Set(context.expandedRunIds as RunId[]),
      expandedAttemptIds: new Set(context.expandedAttemptIds as never[]),
      expandedWorkGroupIds: new Set(context.expandedWorkGroupIds),
      isWorking: context.isWorking,
      runlessWorkActive: context.runlessWorkActive,
      activeTurnStartedAt: context.activeTurnStartedAt,
      turnDiffSummaries: context.checkpoints as never[],
      supportsConversationRollback: context.supportsConversationRollback,
      threadStartCheckpointAvailable: context.threadStartCheckpointAvailable,
      historyGaps: context.historyGapOrdinals.map((ordinal) => ({ ordinal })) as never[],
      toolCallVisibility: context.toolCallVisibility,
      revealedMessageId: context.revealedMessageId as never,
    });
    return {
      after: checkpoint.after,
      label: checkpoint.label,
      context,
      outcomes,
      sequence: state.sequence,
      pendingRequests: pendingSnap(state),
      entries: entries.map(entrySnap),
      rows: rows.map(rowSnap),
    };
  });
  return {
    description: chatCase.description,
    stream: chatCase.stream,
    checkpoints,
  };
}

/** Stable key order so regenerating unchanged fixtures leaves them byte-identical. */
function canonical(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(canonical);
  if (value !== null && typeof value === "object") {
    return Object.fromEntries(
      Object.keys(value)
        .sort()
        .map((key) => [key, canonical((value as Record<string, unknown>)[key])]),
    );
  }
  return value;
}

const write = (path: string, value: unknown) =>
  NodeFS.writeFileSync(path, `${JSON.stringify(canonical(value), null, 2)}\n`);

export function exportGolden(crateDir: string): string[] {
  const fixtures = NodePath.join(crateDir, "tests", "fixtures");
  NodeFS.mkdirSync(fixtures, { recursive: true });
  const tools = Object.fromEntries(
    [...T3_MCP_TOOL_NAMES].sort().map((name) => {
      const definition = resolveT3McpToolDefinition(name)!;
      return [name, { summaryAction: definition.summaryAction, icon: definition.icon }];
    }),
  );
  write(NodePath.join(crateDir, "src", "t3_mcp_tools.json"), tools);
  return CASES(crateDir).map((chatCase) => {
    write(NodePath.join(fixtures, `${chatCase.name}.json`), runCase(chatCase));
    return chatCase.name;
  });
}
