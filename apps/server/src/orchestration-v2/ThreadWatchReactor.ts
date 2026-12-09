import {
  CommandId,
  isListedThreadLineage,
  MessageId,
  type OrchestrationV2AppThread,
  type OrchestrationV2DomainEvent,
  type OrchestrationV2Run,
  type OrchestrationV2ThreadWatchStatus,
  type RunId,
  type RuntimeRequestId,
  ThreadId,
} from "@t3tools/contracts";
import { reportLabel } from "@t3tools/provider-core/server/notification";
import * as KeyedLock from "@t3tools/shared/KeyedLock";
import { formatThreadLink } from "@t3tools/shared/threadLinks";
import * as Clock from "effect/Clock";
import * as Context from "effect/Context";
import * as DateTime from "effect/DateTime";
import * as Effect from "effect/Effect";
import * as Layer from "effect/Layer";
import * as Option from "effect/Option";
import type * as Scope from "effect/Scope";
import * as SqlClient from "effect/sql/SqlClient";
import * as Stream from "effect/Stream";

import { ServerEnvironment } from "../environment/ServerEnvironment.ts";
import { forkParked } from "../serverActivation.ts";
import { ServerSettingsService } from "../serverSettings.ts";
import * as Orchestrator from "./Orchestrator.ts";
import * as ProjectionStore from "./ProjectionStore.ts";
import * as ProjectStore from "./ProjectStore.ts";

export const WATCH_RATE_LIMIT = 5;
export const WATCH_RATE_WINDOW_MS = 5 * 60 * 1_000;
const TAIL_MAX_CHARS = 1_000;
export const ORCHESTRATOR_POINTER =
  "You are the T3 orchestrator; re-read your playbook via `orchestrator_capabilities` and `ORCHESTRATOR.md` if unsure.";

export class ThreadWatchReactor extends Context.Service<
  ThreadWatchReactor,
  {
    readonly start: () => Effect.Effect<void, never, Scope.Scope>;
    readonly handle: (event: OrchestrationV2DomainEvent) => Effect.Effect<void>;
    /** Wakes watchers for runs that ended or requests that appeared while the server was down. */
    readonly sweep: Effect.Effect<void>;
  }
>()("t3/orchestration-v2/ThreadWatchReactor") {}

type Trigger = {
  readonly status: OrchestrationV2ThreadWatchStatus;
  readonly runId: RunId;
  /** When the run ended or the request appeared; watches set later are not woken by it. */
  readonly at: DateTime.Utc;
  readonly requestId?: RuntimeRequestId;
};

const endedStatus = (status: OrchestrationV2Run["status"]) =>
  status === "completed" || status === "failed" || status === "interrupted" ? status : null;

const SITUATION: Record<OrchestrationV2ThreadWatchStatus, string> = {
  completed: "finished its turn",
  failed: "failed",
  interrupted: "was interrupted",
  question: "is waiting for an answer to a question",
  approval: "is waiting for an approval",
};

const OUTCOME = {
  completed: "completed",
  failed: "failed",
  interrupted: "cancelled",
  question: "updated",
  approval: "updated",
} as const;

const requestStatus = (kind: string): OrchestrationV2ThreadWatchStatus | null =>
  kind === "user_input"
    ? "question"
    : kind === "dynamic_tool_call" || kind === "auth_refresh"
      ? null
      : "approval";

const isTrigger = (event: OrchestrationV2DomainEvent) =>
  (event.type === "run.updated" && endedStatus(event.payload.status) !== null) ||
  (event.type === "runtime-request.updated" &&
    event.payload.status === "pending" &&
    requestStatus(event.payload.kind) !== null);

const latestRun = (runs: ReadonlyArray<OrchestrationV2Run>) =>
  runs.reduce<OrchestrationV2Run | undefined>(
    (latest, run) => (latest === undefined || run.ordinal > latest.ordinal ? run : latest),
    undefined,
  );

const tail = (text: string) => {
  const trimmed = text.trim();
  return trimmed.length <= TAIL_MAX_CHARS ? trimmed : `…${trimmed.slice(-TAIL_MAX_CHARS)}`;
};

const make = Effect.gen(function* () {
  const engine = yield* Orchestrator.OrchestratorV2;
  const projections = yield* ProjectionStore.ProjectionStoreV2;
  const projects = yield* ProjectStore.ProjectStoreV2;
  const settings = yield* ServerSettingsService;
  const environment = yield* ServerEnvironment;
  const sql = yield* SqlClient.SqlClient;
  // Lost on restart on purpose: the start-up sweep sends at most one wake per pair and event.
  const recentWakes = new Map<string, Array<number>>();

  const admit = Effect.fnUntraced(function* (pair: string) {
    const now = yield* Clock.currentTimeMillis;
    const recent = (recentWakes.get(pair) ?? []).filter((at) => now - at < WATCH_RATE_WINDOW_MS);
    if (recent.length >= WATCH_RATE_LIMIT) {
      recentWakes.set(pair, recent);
      return null;
    }
    recent.push(now);
    recentWakes.set(pair, recent);
    return recent.length;
  });

  const describe = Effect.fnUntraced(function* (
    watched: OrchestrationV2AppThread,
    trigger: Trigger,
  ) {
    const environmentId = yield* environment.getEnvironmentId;
    const project = yield* projects.get(watched.projectId);
    const { messages } = yield* projections.getThreadRecords(watched.id, ["messages"], {
      messageRunIds: [trigger.runId],
      messageRoles: ["assistant"],
      recentMessageLimit: 1,
    });
    const last = messages.at(-1)?.text;
    return [
      `Watched thread "${watched.title}" ${SITUATION[trigger.status]}.`,
      `Project: ${Option.match(project, { onNone: () => "unknown", onSome: (row) => row.title })}. Thread: ${formatThreadLink({ environmentId, threadId: watched.id }, watched.title)} (threadId ${watched.id}). Status: ${trigger.status}.`,
      ...(last === undefined || last.trim().length === 0
        ? []
        : [`Its last assistant message ends with:\n${tail(last)}`]),
      "Read it with t3_thread_read before acting on it.",
    ].join("\n\n");
  });

  const wake = Effect.fnUntraced(function* (watched: OrchestrationV2AppThread, trigger: Trigger) {
    if (
      watched.deletedAt !== null ||
      watched.archivedAt !== null ||
      !isListedThreadLineage(watched.lineage)
    ) {
      return;
    }
    const watchers = (watched.watchers ?? []).filter(
      (watcher) => DateTime.toEpochMillis(watcher.since) <= DateTime.toEpochMillis(trigger.at),
    );
    if (watchers.length === 0) return;
    let text: string | undefined;
    for (const { threadId: watcherThreadId } of watchers) {
      const watcher = yield* projections.findThread(watcherThreadId);
      if (
        watcher === null ||
        watcher.deletedAt !== null ||
        watcher.archivedAt !== null ||
        !isListedThreadLineage(watcher.lineage)
      ) {
        continue;
      }
      const pair = `${watcherThreadId}:${watched.id}`;
      const admitted = yield* admit(pair);
      if (admitted === null) {
        yield* Effect.logWarning("a thread watch wake was dropped by the rate limit", {
          watcherThreadId,
          threadId: watched.id,
          status: trigger.status,
        });
        continue;
      }
      text ??= yield* describe(watched, trigger);
      const orchestratorThreadId = (yield* settings.getSettings).orchestrator.threadId;
      const key = `${pair}:${trigger.requestId ?? trigger.runId}:${trigger.status}`;
      const label = reportLabel(watched.title);
      yield* engine.dispatch({
        type: "message.dispatch",
        commandId: CommandId.make(`server:thread-watch:${key}`),
        threadId: watcherThreadId,
        messageId: MessageId.make(`message:thread-watch:${key}`),
        text: [
          text,
          ...(admitted === WATCH_RATE_LIMIT
            ? [
                `This thread woke you ${WATCH_RATE_LIMIT} times in a few minutes, so its next wakes are skipped for a while. Check it yourself with t3_thread_read.`,
              ]
            : []),
          ...(watcherThreadId === orchestratorThreadId ? [ORCHESTRATOR_POINTER] : []),
        ].join("\n\n"),
        notification: {
          source: {
            kind: "thread_watch",
            threadId: watched.id,
            runId: trigger.runId,
            status: trigger.status,
          },
          outcome: OUTCOME[trigger.status],
          summary: `${label === undefined ? "Watched thread" : `"${label}"`} ${SITUATION[trigger.status]}`,
        },
        attachments: [],
        dispatchMode: { type: "queue_after_active" },
        createdBy: "agent",
        creationSource: "server",
      });
    }
  });

  const runEnded = Effect.fnUntraced(function* (threadId: ThreadId, runId: RunId) {
    const watched = yield* projections.findThread(threadId);
    if (watched === null || (watched.watchers ?? []).length === 0) return;
    const { runs } = yield* projections.getThreadRecords(threadId, ["runs"]);
    const run = runs.find((candidate) => candidate.id === runId);
    // Queued or newer work will end again and wake the watcher then.
    const status = run === undefined ? null : endedStatus(run.status);
    if (
      run === undefined ||
      status === null ||
      runs.some(
        (candidate) =>
          candidate.id !== runId &&
          ["preparing", "queued", "starting", "running", "waiting"].includes(candidate.status),
      )
    ) {
      return;
    }
    yield* wake(watched, {
      status,
      runId,
      at: run.completedAt ?? run.requestedAt,
    });
  });

  const requestPending = Effect.fnUntraced(function* (
    threadId: ThreadId,
    requestId: RuntimeRequestId,
    runId: RunId | undefined,
  ) {
    const watched = yield* projections.findThread(threadId);
    if (watched === null || (watched.watchers ?? []).length === 0) return;
    const request = yield* projections.getRuntimeRequest(threadId, requestId);
    const status = request === undefined ? null : requestStatus(request.kind);
    if (request === undefined || request.status !== "pending" || status === null) return;
    const resolvedRunId =
      runId ?? latestRun((yield* projections.getThreadRecords(threadId, ["runs"])).runs)?.id;
    if (resolvedRunId === undefined) return;
    yield* wake(watched, { status, runId: resolvedRunId, requestId, at: request.createdAt });
  });

  const handle: ThreadWatchReactor["Service"]["handle"] = Effect.fnUntraced(
    function* (event) {
      if (!isTrigger(event)) return;
      if (event.type === "run.updated") {
        yield* runEnded(event.threadId, event.payload.id);
      } else if (event.type === "runtime-request.updated") {
        yield* requestPending(event.threadId, event.payload.id, event.runId);
      }
    },
    (effect, event) =>
      effect.pipe(
        Effect.catchCause((cause) =>
          Effect.logWarning("waking the watchers of a thread failed", {
            threadId: event.threadId,
            cause,
          }),
        ),
      ),
  );

  const sweepThread = Effect.fnUntraced(
    function* (threadId: ThreadId) {
      const { runs, runtimeRequests } = yield* projections.getThreadRecords(threadId, [
        "runs",
        "runtimeRequests",
      ]);
      const latest = latestRun(runs);
      if (latest !== undefined && endedStatus(latest.status) !== null) {
        yield* runEnded(threadId, latest.id);
      }
      for (const request of runtimeRequests) {
        if (request.status === "pending") {
          yield* requestPending(threadId, request.id, latest?.id);
        }
      }
    },
    (effect, threadId) =>
      effect.pipe(
        Effect.catchCause((cause) =>
          Effect.logWarning("catching up a watched thread failed", { threadId, cause }),
        ),
      ),
  );

  const watchedThreadIds = sql<{ readonly thread_id: string }>`
    SELECT thread_id
    FROM orchestration_v2_projection_threads
    WHERE deleted_at IS NULL
      AND archived_at IS NULL
      AND (CASE WHEN json_valid(payload_json) THEN json_type(payload_json, '$.watchers[0]') END) IS NOT NULL
  `.pipe(Effect.map((rows) => rows.map((row) => ThreadId.make(row.thread_id))));

  const reactions = yield* KeyedLock.makeRunner<ThreadId>();

  const sweep: ThreadWatchReactor["Service"]["sweep"] = watchedThreadIds.pipe(
    Effect.flatMap((threadIds) => Effect.forEach(threadIds, sweepThread, { discard: true })),
    Effect.catchCause((cause) => Effect.logWarning("sweeping watched threads failed", { cause })),
  );

  const start: ThreadWatchReactor["Service"]["start"] = Effect.fn("ThreadWatchReactor.start")(
    function* () {
      yield* forkParked(
        Stream.runForEach(engine.streamDomainEvents, (event) =>
          isTrigger(event) ? reactions.run(event.threadId, handle(event)) : Effect.void,
        ).pipe(
          Effect.catchCause((cause) =>
            Effect.logWarning("thread watch event stream failed", { cause }),
          ),
        ),
      );
      // An event the stream and the sweep both see sends one wake: the second dispatch is a replay.
      yield* forkParked(sweep);
    },
  );

  return { start, handle, sweep } satisfies ThreadWatchReactor["Service"];
});

export const layer = Layer.effect(ThreadWatchReactor, make);
