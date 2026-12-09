import { assert, it } from "@effect/vitest";
import {
  CommandId,
  EnvironmentId,
  EventId,
  MessageId,
  type OrchestrationV2DomainEvent,
  type OrchestrationV2Run,
  ProjectId,
  ProviderDriverKind,
  ProviderInstanceId,
  RunId,
  RuntimeRequestId,
  ThreadId,
} from "@t3tools/contracts";
import type * as ProviderAdapter from "@t3tools/provider-core/server/ProviderAdapter";
import * as NodeCrypto from "@effect/platform-node/NodeCrypto";
import * as DateTime from "effect/DateTime";
import * as Effect from "effect/Effect";
import * as Exit from "effect/Exit";
import * as Layer from "effect/Layer";
import * as TestClock from "effect/testing/TestClock";

import { ServerEnvironment } from "../environment/ServerEnvironment.ts";
import * as SqlitePersistence from "../persistence/Sqlite.ts";
import * as ServerSettings from "../serverSettings.ts";
import { CodexProviderCapabilitiesV2 } from "./Adapters/CodexAdapterV2.ts";
import * as EventSink from "./EventSink.ts";
import * as Orchestrator from "./Orchestrator.ts";
import * as ProjectionStore from "./ProjectionStore.ts";
import * as ProjectStore from "./ProjectStore.ts";
import * as ProviderAdapterRegistry from "./ProviderAdapterRegistry.ts";
import * as ProviderReplayHarness from "./testkit/ProviderReplayHarness.ts";
import * as ThreadWatchReactor from "./ThreadWatchReactor.ts";

const instanceId = ProviderInstanceId.make("codex");
const modelSelection = { instanceId, model: "gpt-5.1-codex" };
const adapter = {
  instanceId,
  driver: ProviderDriverKind.make("codex"),
  getCapabilities: () => Effect.succeed(CodexProviderCapabilitiesV2),
  planSelectionTransition: () => Effect.succeed({ type: "apply_on_next_turn" as const }),
  openSession: () => Effect.die("No provider process needed for thread watch tests"),
} as ProviderAdapter.ProviderAdapterV2["Service"];
const orchestratorThreadId = ThreadId.make("thread:watch-orchestrator");
const workerThreadId = ThreadId.make("thread:watch-worker");
const layerDatabase = SqlitePersistence.layerMemory;
const layerDependencies = Layer.mergeAll(
  layerDatabase,
  ProjectionStore.layer.pipe(Layer.provide(NodeCrypto.layerDigest), Layer.provide(layerDatabase)),
  ProjectStore.layer.pipe(Layer.provide(NodeCrypto.layer), Layer.provide(layerDatabase)),
  ServerSettings.layerTest({ orchestrator: { threadId: orchestratorThreadId } }),
  Layer.succeed(ServerEnvironment, {
    getEnvironmentId: Effect.succeed(EnvironmentId.make("environment:watch")),
    getDescriptor: Effect.die("No descriptor needed for thread watch tests"),
  }),
  ProviderReplayHarness.layerWithRegistry(
    { name: "thread-watch" },
    ProviderAdapterRegistry.layerFromAdapters([adapter]),
    { databaseLayer: layerDatabase, runEffectWorker: false },
  ),
);
const layerTest = ThreadWatchReactor.layer.pipe(Layer.provideMerge(layerDependencies));

const createThread = (threadId: ThreadId, title: string) =>
  Effect.gen(function* () {
    yield* (yield* Orchestrator.OrchestratorV2).dispatch({
      type: "thread.create",
      commandId: CommandId.make(`create:${threadId}`),
      threadId,
      projectId: ProjectId.make("project:watch"),
      title,
      modelSelection,
      runtimeMode: "full-access",
      interactionMode: "default",
      branch: null,
      worktreePath: null,
      createdBy: "user",
      creationSource: "web",
    });
  });

let watchCommands = 0;
const setWatch = (threadId: ThreadId, watcherThreadId: ThreadId, watching: boolean) =>
  Effect.gen(function* () {
    watchCommands += 1;
    return yield* (yield* Orchestrator.OrchestratorV2).dispatch({
      type: "thread.watch.set",
      commandId: CommandId.make(
        `watch:${threadId}:${watcherThreadId}:${watching}:${watchCommands}`,
      ),
      threadId,
      watcherThreadId,
      watching,
    });
  });

const sendMessage = (threadId: ThreadId, id: string, mode: "start_immediately" | "queue") =>
  Effect.gen(function* () {
    yield* (yield* Orchestrator.OrchestratorV2).dispatch({
      type: "message.dispatch",
      commandId: CommandId.make(`send:${id}`),
      threadId,
      messageId: MessageId.make(`message:${id}`),
      text: "Do the work",
      attachments: [],
      dispatchMode:
        mode === "start_immediately"
          ? { type: "start_immediately" }
          : { type: "queue_after_active" },
      createdBy: "user",
      creationSource: "web",
    });
  });

/** Records the run's end as the runtime would, and returns the event the reactor sees. */
const endRun = (run: OrchestrationV2Run, status: "completed" | "failed" | "interrupted") =>
  Effect.gen(function* () {
    const now = yield* DateTime.now;
    const event = {
      id: EventId.make(`event:end:${run.id}`),
      type: "run.updated",
      threadId: run.threadId,
      runId: run.id,
      occurredAt: now,
      payload: { ...run, status, completedAt: now },
    } satisfies OrchestrationV2DomainEvent;
    yield* (yield* EventSink.EventSinkV2).write({ events: [event] });
    return event;
  });

const watchWakes = (threadId: ThreadId) =>
  Effect.gen(function* () {
    const { messages } = yield* (yield* ProjectionStore.ProjectionStoreV2).getThreadRecords(
      threadId,
      ["messages"],
    );
    return messages.filter((message) => message.notification?.source.kind === "thread_watch");
  });

const workerRuns = Effect.gen(function* () {
  const { runs } = yield* (yield* ProjectionStore.ProjectionStoreV2).getThreadRecords(
    workerThreadId,
    ["runs"],
  );
  return runs.toSorted((a, b) => a.ordinal - b.ordinal);
});

const setUp = Effect.gen(function* () {
  yield* createThread(orchestratorThreadId, "Orchestrator");
  yield* createThread(workerThreadId, "Fix the login bug");
  yield* setWatch(workerThreadId, orchestratorThreadId, true);
});

it.effect.each(["completed", "failed", "interrupted"] as const)(
  "wakes the watcher once when a watched run ends %s",
  (status) =>
    Effect.gen(function* () {
      const reactor = yield* ThreadWatchReactor.ThreadWatchReactor;
      yield* setUp;
      yield* sendMessage(workerThreadId, "first", "start_immediately");
      yield* sendMessage(workerThreadId, "second", "queue");
      const [first, second] = yield* workerRuns;
      assert.strictEqual(second!.status, "queued");

      // A queued run follows, so the watched thread has not settled yet.
      yield* reactor.handle(yield* endRun(first!, status));
      assert.lengthOf(yield* watchWakes(orchestratorThreadId), 0);

      const ended = yield* endRun(second!, status);
      yield* reactor.handle(ended);
      yield* reactor.handle(ended);
      const wakes = yield* watchWakes(orchestratorThreadId);
      assert.lengthOf(wakes, 1);
      assert.deepStrictEqual(wakes[0]!.notification?.source, {
        kind: "thread_watch",
        threadId: workerThreadId,
        runId: second!.id,
        status,
      });
      assert.strictEqual(wakes[0]!.createdBy, "agent");
      assert.include(wakes[0]!.text, '"Fix the login bug"');
      assert.include(wakes[0]!.text, `threadId ${workerThreadId}`);
      assert.include(wakes[0]!.text, ThreadWatchReactor.ORCHESTRATOR_POINTER);
    }).pipe(Effect.provide(layerTest)),
);

it.effect("wakes the watcher when a watched thread asks a question or an approval", () =>
  Effect.gen(function* () {
    const reactor = yield* ThreadWatchReactor.ThreadWatchReactor;
    const plainWatcher = ThreadId.make("thread:watch-plain");
    yield* setUp;
    yield* createThread(plainWatcher, "Plain watcher");
    yield* setWatch(workerThreadId, plainWatcher, true);
    yield* sendMessage(workerThreadId, "ask", "start_immediately");
    const [run] = yield* workerRuns;
    const now = yield* DateTime.now;
    const request = (id: string, kind: "user_input" | "command" | "dynamic_tool_call") =>
      ({
        id: EventId.make(`event:${id}`),
        type: "runtime-request.updated",
        threadId: workerThreadId,
        runId: run!.id,
        occurredAt: now,
        payload: {
          id: RuntimeRequestId.make(id),
          nodeId: run!.rootNodeId!,
          providerTurnId: null,
          nativeRequestRef: null,
          kind,
          status: "pending",
          responseCapability: { type: "message" },
          createdAt: now,
          resolvedAt: null,
        },
      }) satisfies OrchestrationV2DomainEvent;
    const events = [
      request("request:question", "user_input"),
      request("request:approval", "command"),
      request("request:tool", "dynamic_tool_call"),
    ];
    yield* (yield* EventSink.EventSinkV2).write({ events });
    for (const event of events) yield* reactor.handle(event);

    const wakes = yield* watchWakes(orchestratorThreadId);
    assert.sameMembers(
      wakes.map((wake) =>
        wake.notification?.source.kind === "thread_watch" ? wake.notification.source.status : null,
      ),
      ["question", "approval"],
    );
    const plain = yield* watchWakes(plainWatcher);
    assert.lengthOf(plain, 2);
    assert.notInclude(plain[0]!.text, ThreadWatchReactor.ORCHESTRATOR_POINTER);
  }).pipe(Effect.provide(layerTest)),
);

it.effect("catches up after a restart without repeating a wake", () =>
  Effect.gen(function* () {
    const reactor = yield* ThreadWatchReactor.ThreadWatchReactor;
    const restarted = ThreadWatchReactor.ThreadWatchReactor.pipe(
      Effect.provide(ThreadWatchReactor.layer),
    );
    yield* setUp;
    yield* sendMessage(workerThreadId, "missed", "start_immediately");
    const [run] = yield* workerRuns;
    // The run ends while no reactor is listening.
    const ended = yield* endRun(run!, "completed");
    yield* reactor.sweep;
    assert.lengthOf(yield* watchWakes(orchestratorThreadId), 1);

    yield* (yield* restarted).sweep;
    yield* reactor.handle(ended);
    assert.lengthOf(yield* watchWakes(orchestratorThreadId), 1);
  }).pipe(Effect.provide(layerTest)),
);

it.effect("does not wake a watcher for a run that ended before the watch began", () =>
  Effect.gen(function* () {
    const reactor = yield* ThreadWatchReactor.ThreadWatchReactor;
    yield* createThread(orchestratorThreadId, "Orchestrator");
    yield* createThread(workerThreadId, "Fix the login bug");
    yield* sendMessage(workerThreadId, "before", "start_immediately");
    const [run] = yield* workerRuns;
    yield* endRun(run!, "completed");
    yield* TestClock.adjust("1 second");
    yield* setWatch(workerThreadId, orchestratorThreadId, true);
    yield* reactor.sweep;
    assert.lengthOf(yield* watchWakes(orchestratorThreadId), 0);
  }).pipe(Effect.provide(layerTest)),
);

it.effect("limits how often one watched thread wakes its watcher", () =>
  Effect.gen(function* () {
    const reactor = yield* ThreadWatchReactor.ThreadWatchReactor;
    yield* setUp;
    yield* sendMessage(workerThreadId, "loop", "start_immediately");
    const [run] = yield* workerRuns;
    const endNext = (index: number) =>
      endRun(
        { ...run!, id: RunId.make(`run:loop-${index}`), ordinal: run!.ordinal + index },
        "completed",
      ).pipe(Effect.flatMap(reactor.handle));
    yield* reactor.handle(yield* endRun(run!, "completed"));
    for (let index = 1; index <= ThreadWatchReactor.WATCH_RATE_LIMIT; index++) {
      yield* endNext(index);
    }
    const wakes = yield* watchWakes(orchestratorThreadId);
    assert.lengthOf(wakes, ThreadWatchReactor.WATCH_RATE_LIMIT);
    assert.lengthOf(
      wakes.filter((wake) => wake.text.includes("next wakes are skipped")),
      1,
    );

    yield* TestClock.adjust(ThreadWatchReactor.WATCH_RATE_WINDOW_MS);
    yield* endNext(ThreadWatchReactor.WATCH_RATE_LIMIT + 1);
    assert.lengthOf(
      yield* watchWakes(orchestratorThreadId),
      ThreadWatchReactor.WATCH_RATE_LIMIT + 1,
    );
  }).pipe(Effect.provide(layerTest)),
);

it.effect("stops waking a watcher after unwatch", () =>
  Effect.gen(function* () {
    const reactor = yield* ThreadWatchReactor.ThreadWatchReactor;
    const projections = yield* ProjectionStore.ProjectionStoreV2;
    yield* setUp;
    // Watching twice keeps one watcher.
    yield* setWatch(workerThreadId, orchestratorThreadId, true);
    assert.lengthOf((yield* projections.getThread(workerThreadId)).watchers ?? [], 1);

    yield* setWatch(workerThreadId, orchestratorThreadId, false);
    yield* setWatch(workerThreadId, orchestratorThreadId, false);
    assert.lengthOf((yield* projections.getThread(workerThreadId)).watchers ?? [], 0);
    yield* sendMessage(workerThreadId, "unwatched", "start_immediately");
    const [run] = yield* workerRuns;
    yield* reactor.handle(yield* endRun(run!, "completed"));
    yield* reactor.sweep;
    assert.lengthOf(yield* watchWakes(orchestratorThreadId), 0);
  }).pipe(Effect.provide(layerTest)),
);

it.effect("refuses watches that cannot wake anyone useful", () =>
  Effect.gen(function* () {
    const orchestrator = yield* Orchestrator.OrchestratorV2;
    const projections = yield* ProjectionStore.ProjectionStoreV2;
    yield* createThread(orchestratorThreadId, "Orchestrator");
    yield* createThread(workerThreadId, "Fix the login bug");
    yield* sendMessage(orchestratorThreadId, "delegate", "start_immediately");
    const parentRun = (yield* projections.getThreadRecords(orchestratorThreadId, ["runs"]))
      .runs[0]!;
    yield* orchestrator.dispatch({
      type: "delegated_task.request",
      commandId: CommandId.make("delegate-watch-child"),
      parentThreadId: orchestratorThreadId,
      parentRunId: parentRun.id,
      parentNodeId: parentRun.rootNodeId!,
      task: "Research the sources",
      completionWake: "settled_only",
      modelSelection,
      runtimeMode: "full-access",
      interactionMode: "default",
      createdBy: "agent",
      creationSource: "mcp",
    });
    const childThreadId = (yield* projections.getThreadProjection(orchestratorThreadId))
      .subagents[0]!.childThreadId!;
    const archived = ThreadId.make("thread:watch-archived");
    yield* createThread(archived, "Archived");
    yield* orchestrator.dispatch({
      type: "thread.archive",
      commandId: CommandId.make("archive-watch"),
      threadId: archived,
    });

    const refused = [
      [workerThreadId, workerThreadId],
      [childThreadId, orchestratorThreadId],
      [workerThreadId, childThreadId],
      [archived, orchestratorThreadId],
      [workerThreadId, archived],
      [workerThreadId, ThreadId.make("thread:watch-missing")],
    ] as const;
    for (const [threadId, watcherThreadId] of refused) {
      const exit = yield* Effect.exit(setWatch(threadId, watcherThreadId, true));
      assert.isTrue(Exit.isFailure(exit), `${watcherThreadId} watching ${threadId}`);
    }
    // Every way in has a way out, even once the watched thread is archived.
    yield* setWatch(archived, orchestratorThreadId, false);
  }).pipe(Effect.provide(layerTest)),
);
