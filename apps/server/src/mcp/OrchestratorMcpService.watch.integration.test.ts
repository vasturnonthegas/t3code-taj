import * as NodeCrypto from "@effect/platform-node/NodeCrypto";
import * as NodeServices from "@effect/platform-node/NodeServices";
import { assert, it } from "@effect/vitest";
import {
  CommandId,
  EnvironmentId,
  MessageId,
  type OrchestrationV2StoredEvent,
  ProjectId,
  type Project,
  ProviderDriverKind,
  ProviderInstanceId,
  type ServerProvider,
  ThreadId,
} from "@t3tools/contracts";
import type * as ProviderAdapter from "@t3tools/provider-core/server/ProviderAdapter";
import * as McpProviderSessions from "@t3tools/provider-core/server/McpProviderSessions";
import { checkpointWorkspace } from "@t3tools/provider-testing/replayWorkspace";
import * as Effect from "effect/Effect";
import * as Layer from "effect/Layer";
import * as Option from "effect/Option";
import * as Stream from "effect/Stream";

import * as ServerConfig from "../config.ts";
import { ServerEnvironment } from "../environment/ServerEnvironment.ts";
import { CodexProviderCapabilitiesV2 } from "../orchestration-v2/Adapters/CodexAdapterV2.ts";
import { AcpRegistryOrchestratorReplayHarness } from "../orchestration-v2/Adapters/AcpRegistryAdapterV2.testkit.ts";
import * as CommandReceiptStore from "../orchestration-v2/CommandReceiptStore.ts";
import * as Orchestrator from "../orchestration-v2/Orchestrator.ts";
import * as ProjectionStore from "../orchestration-v2/ProjectionStore.ts";
import * as ProjectStore from "../orchestration-v2/ProjectStore.ts";
import * as ProviderAdapterRegistry from "../orchestration-v2/ProviderAdapterRegistry.ts";
import * as ThreadLaunch from "../orchestration-v2/ThreadLaunchService.ts";
import * as ThreadManagement from "../orchestration-v2/ThreadManagementService.ts";
import * as ThreadWatchReactor from "../orchestration-v2/ThreadWatchReactor.ts";
import {
  ACP_REGISTRY_MODEL_SELECTION,
  SIMPLE_PROMPT,
} from "../orchestration-v2/testkit/fixtures/shared.ts";
import * as ProviderReplayHarness from "../orchestration-v2/testkit/ProviderReplayHarness.ts";
import { readReplayFixtureTranscript } from "../orchestration-v2/testkit/ProviderReplayFixtures.ts";
import { materializeReplayTranscriptRuntimeInstructions } from "../orchestration-v2/testkit/ReplayRuntimeInstructions.ts";
import * as PeerForwarding from "../peer/PeerForwarding.ts";
import * as RemoteDelegation from "../peer/RemoteDelegation.ts";
import * as SqlitePersistence from "../persistence/Sqlite.ts";
import * as ManagedProjectFolders from "../project/ManagedProjectFolders.ts";
import * as ProjectService from "../project/ProjectService.ts";
import * as DocumentText from "../provider/DocumentText.ts";
import * as ProviderRegistry from "../provider/ProviderRegistry.ts";
import * as ScheduledTaskService from "../scheduledTasks/ScheduledTaskService.ts";
import * as SecretRequests from "../secrets/SecretRequests.ts";
import * as ServerSettings from "../serverSettings.ts";
import * as GitVcsDriver from "../vcs/GitVcsDriver.ts";
import * as VcsProcess from "../vcs/VcsProcess.ts";
import * as McpInvocationContext from "./McpInvocationContext.ts";
import * as McpToolAccess from "./McpToolAccess.ts";
import * as OrchestratorMcpService from "./OrchestratorMcpService.ts";
import * as ProjectHandlers from "./toolkits/project/handlers.ts";
import { ProjectToolkit } from "./toolkits/project/tools.ts";

const scratch = ProjectId.make("project:watch-scratch");
const app = ProjectId.make("project:watch-app");
const orchestratorId = ThreadId.make("thread:watch-e2e-orchestrator");
const host = ProviderInstanceId.make("codex");
const hostSelection = { instanceId: host, model: "gpt-5.4" };
const replay = ACP_REGISTRY_MODEL_SELECTION.instanceId;

const snapshot = (
  instanceId: ProviderInstanceId,
  driver: string,
  model: string,
  displayName: string,
): ServerProvider => ({
  instanceId,
  driver: ProviderDriverKind.make(driver),
  displayName,
  enabled: true,
  installed: true,
  version: "test",
  status: "ready",
  auth: { status: "authenticated" },
  checkedAt: "2026-12-09T00:00:00.000Z",
  models: [{ slug: model, name: model, isCustom: false, capabilities: null }],
  slashCommands: [],
  skills: [],
});
const providers = [
  snapshot(host, "codex", hostSelection.model, "Codex"),
  snapshot(replay, "acpRegistry", ACP_REGISTRY_MODEL_SELECTION.model, "Replay"),
];

// The orchestrator's own turn stays open while it calls tools, as a live provider turn does.
const hostAdapter = {
  instanceId: host,
  driver: ProviderDriverKind.make("codex"),
  getCapabilities: () => Effect.succeed(CodexProviderCapabilitiesV2),
  planSelectionTransition: () => Effect.succeed({ type: "apply_on_next_turn" as const }),
  openSession: () => Effect.never,
} as ProviderAdapter.ProviderAdapterV2["Service"];

const project = (id: ProjectId) =>
  ({
    id,
    title: id === app ? "App" : "Scratch",
    workspaceRoot: `/work/${id}`,
    defaultModelSelection: null,
    scripts: [],
    createdAt: "2026-12-09T00:00:00.000Z",
    updatedAt: "2026-12-09T00:00:00.000Z",
    deletedAt: null,
  }) as unknown as Project;

const firstMatch = <E>(
  stream: Stream.Stream<OrchestrationV2StoredEvent, E>,
  matches: (stored: OrchestrationV2StoredEvent) => boolean,
  missing: string,
) =>
  stream.pipe(
    Stream.filter(matches),
    Stream.runHead,
    Effect.flatMap(
      Option.match({
        onNone: () => Effect.die(missing),
        onSome: (stored) => Effect.succeed(stored),
      }),
    ),
  );

it.live(
  "the orchestrator launches a watched Replay worker from its catalog and is woken when it finishes",
  () =>
    Effect.gen(function* () {
      const cwd = yield* checkpointWorkspace("orchestrator-watch-e2e");
      const orchestratorCwd = yield* checkpointWorkspace("orchestrator-watch-e2e-host");
      const recorded = yield* readReplayFixtureTranscript(
        new URL(
          "../orchestration-v2/testkit/fixtures/simple/registry_transcript.ndjson",
          import.meta.url,
        ),
      );
      const transcript = yield* AcpRegistryOrchestratorReplayHarness.decodeTranscript(
        materializeReplayTranscriptRuntimeInstructions(
          {
            ...recorded,
            // A launched worker's first message says which thread sent it.
            entries: recorded.entries.map((entry) =>
              "label" in entry && entry.label === "session.prompt"
                ? {
                    type: "expect_outbound" as const,
                    label: "session.prompt",
                    frame: {
                      kind: "request",
                      method: "session/prompt",
                      params: { sessionId: "grok-replay-session-1", prompt: "<any>" },
                    },
                  }
                : entry,
            ),
          },
          {
            driver: ProviderDriverKind.make("acpRegistry"),
            model: ACP_REGISTRY_MODEL_SELECTION.model,
          },
        ),
      );
      const database = SqlitePersistence.layerMemory;
      const registry = Layer.effect(
        ProviderAdapterRegistry.ProviderAdapterRegistryV2,
        Effect.gen(function* () {
          const replayed = yield* ProviderAdapterRegistry.ProviderAdapterRegistryV2;
          return ProviderAdapterRegistry.ProviderAdapterRegistryV2.of({
            list: () => replayed.list().pipe(Effect.map((ids) => [...ids, host])),
            get: (instanceId) =>
              instanceId === host ? Effect.succeed(hostAdapter) : replayed.get(instanceId),
          });
        }),
      ).pipe(
        Layer.provide(
          AcpRegistryOrchestratorReplayHarness.makeProviderAdapterRegistryLayer(transcript),
        ),
      );
      const orchestration = ProviderReplayHarness.layerWithRegistry(
        { name: "orchestrator-watch-e2e", runtimePolicyOverride: { cwd } },
        registry,
        { databaseLayer: database },
      );
      const settings = ServerSettings.layerTest({
        orchestrator: { threadId: orchestratorId, workerModelSelection: null },
        providerInstances: {
          [replay]: { driver: ProviderDriverKind.make("acpRegistry"), enabled: true },
        },
      });
      const threads = ThreadManagement.layer.pipe(
        Layer.provide(orchestration),
        Layer.provide(settings),
        Layer.provide(CommandReceiptStore.layer.pipe(Layer.provide(database))),
      );
      // Launch's worktree and setup-script work is ThreadLaunchService's own; a root launch is
      // a thread plus its first message.
      const launches = Layer.effect(
        ThreadLaunch.ThreadLaunchService,
        Effect.gen(function* () {
          const orchestrator = yield* Orchestrator.OrchestratorV2;
          return ThreadLaunch.ThreadLaunchService.of({
            checkWorktreeBase: () => Effect.void,
            launch: (input: ThreadLaunch.ThreadLaunchInput) =>
              Effect.gen(function* () {
                const threadId = input.threadId ?? ThreadId.make(input.commandId);
                yield* orchestrator.dispatch({
                  type: "thread.create",
                  commandId: input.commandId,
                  threadId,
                  projectId: input.projectId,
                  title: input.title,
                  modelSelection: input.modelSelection,
                  runtimeMode: input.runtimeMode,
                  interactionMode: input.interactionMode,
                  branch: null,
                  worktreePath: cwd,
                  createdBy: input.createdBy,
                  creationSource: input.creationSource,
                });
                if (input.initialMessage !== undefined)
                  yield* orchestrator.dispatch({
                    type: "message.dispatch",
                    commandId: CommandId.make(`${input.commandId}:message`),
                    threadId,
                    messageId:
                      input.initialMessage.messageId ??
                      MessageId.make(`${input.commandId}:message`),
                    text: input.initialMessage.text,
                    attachments: [],
                    ...(input.initialMessage.senderThreadId === undefined
                      ? {}
                      : { senderThreadId: input.initialMessage.senderThreadId }),
                    dispatchMode: { type: "start_immediately" },
                    createdBy: input.createdBy,
                    creationSource: input.creationSource,
                  });
                return {
                  threadId,
                  projection: yield* orchestrator.getThreadProjection(threadId),
                  resumed: false,
                };
              }).pipe(Effect.orDie),
          } as unknown as ThreadLaunch.ThreadLaunchService["Service"]);
        }),
      ).pipe(Layer.provide(orchestration));
      const services = Layer.mergeAll(
        orchestration,
        threads,
        launches,
        settings,
        ProjectionStore.layer.pipe(Layer.provide(NodeCrypto.layerDigest), Layer.provide(database)),
        ProjectStore.layer.pipe(Layer.provide(NodeCrypto.layer), Layer.provide(database)),
        Layer.succeed(ServerEnvironment, {
          getEnvironmentId: Effect.succeed(EnvironmentId.make("environment:watch-e2e")),
          getDescriptor: Effect.die("unused"),
        }),
        Layer.mock(ProviderRegistry.ProviderRegistry)({
          getProviders: Effect.succeed(providers),
          refreshInstance: () => Effect.succeed(providers),
          refreshWorkspaceSnapshot: () => Effect.succeed(providers),
        }),
        Layer.mock(ProjectService.ProjectService)({
          getById: (id) => Effect.succeedSome(project(id)),
          workspaceScanDirectory: Effect.succeed,
          snapshot: Effect.succeed({
            projects: [project(app), project(scratch)],
            updatedAt: "2026-12-09T00:00:00.000Z",
          }),
        }),
        Layer.mock(ManagedProjectFolders.ManagedProjectFolders)({
          namedProjectsRoot: "/work",
          isScratchProject: (id) => Effect.succeed(id === scratch),
        }),
        Layer.mock(PeerForwarding.PeerForwarding)({}),
        Layer.mock(SecretRequests.SecretRequests)({}),
        Layer.mock(RemoteDelegation.RemoteDelegation)({}),
        Layer.mock(ScheduledTaskService.ScheduledTaskService)({}),
        Layer.succeed(McpInvocationContext.McpInvocationContext, {
          environmentId: EnvironmentId.make("environment:watch-e2e"),
          requestNamespace: "provider-session:orchestrator",
          thread: {
            threadId: orchestratorId,
            providerSessionId: "provider-session:orchestrator",
            providerInstanceId: host,
          },
          client: undefined,
          capabilities: new Set(["orchestration" as const]),
          issuedAt: 1,
        }),
        DocumentText.layer,
      ).pipe(
        Layer.provideMerge(registry.pipe(Layer.provide(McpProviderSessions.layer))),
        Layer.provideMerge(database),
        Layer.provideMerge(GitVcsDriver.layer),
        Layer.provideMerge(VcsProcess.layer),
        Layer.provideMerge(ServerConfig.layerTest(cwd, { prefix: "t3-watch-e2e-" })),
        Layer.provideMerge(Layer.mergeAll(NodeServices.layer, NodeCrypto.layer)),
      );
      const layer = Layer.mergeAll(
        OrchestratorMcpService.layer,
        ThreadWatchReactor.layer,
        McpToolAccess.HandlersLayer.layer(ProjectHandlers.layer),
      ).pipe(Layer.provideMerge(services));

      yield* Effect.gen(function* () {
        const orchestrator = yield* Orchestrator.OrchestratorV2;
        yield* (yield* ThreadWatchReactor.ThreadWatchReactor).start();
        yield* orchestrator.dispatch({
          type: "thread.create",
          commandId: CommandId.make("command:watch-e2e:orchestrator"),
          threadId: orchestratorId,
          projectId: scratch,
          title: "Orchestrator",
          modelSelection: hostSelection,
          runtimeMode: "full-access",
          interactionMode: "default",
          branch: null,
          worktreePath: orchestratorCwd,
          createdBy: "user",
          creationSource: "server",
        });
        const started = yield* orchestrator.dispatch({
          type: "message.dispatch",
          commandId: CommandId.make("command:watch-e2e:ask"),
          threadId: orchestratorId,
          messageId: MessageId.make("message:watch-e2e:ask"),
          text: "Start a session in the app project on my Replay subscription.",
          attachments: [],
          dispatchMode: { type: "start_immediately" },
          createdBy: "user",
          creationSource: "web",
        });

        // The orchestrator resolves "my Replay subscription" from its catalog for the target project.
        const mcp = yield* OrchestratorMcpService.OrchestratorMcpService;
        const scope = yield* McpInvocationContext.McpInvocationContext;
        const catalog = yield* mcp.capabilities(scope, { projectId: app });
        assert.isString(catalog.playbook);
        const subscription = catalog.providers.find(
          (entry) => entry.displayName === "Replay" && entry.enabledForProject === true,
        );
        assert.isDefined(subscription);
        const modelSelection = {
          instanceId: subscription!.providerInstanceId,
          model: subscription!.models[0]!.id,
        };

        const toolkit = yield* ProjectToolkit;
        const launched = (yield* toolkit
          .handle("t3_thread_launch", {
            projectId: app,
            title: "Replay worker",
            message: SIMPLE_PROMPT,
            modelSelection,
            watch: true,
          })
          .pipe(Stream.unwrap, Stream.runCollect)).at(-1)?.result as {
          readonly threadId: ThreadId;
          readonly watching?: boolean;
          readonly modelSelection: typeof modelSelection;
        };
        assert.equal(launched.watching, true);
        assert.deepStrictEqual(launched.modelSelection, modelSelection);

        const wake = yield* firstMatch(
          orchestrator.streamStoredEventsFrom({
            threadId: orchestratorId,
            afterSequence: started.sequence,
          }),
          ({ event }) =>
            event.type === "message.updated" &&
            event.payload.notification?.source.kind === "thread_watch",
          "The orchestrator was not woken.",
        );
        assert.deepInclude(
          wake.event.type === "message.updated" ? wake.event.payload.notification?.source : {},
          { kind: "thread_watch", threadId: launched.threadId, status: "completed" },
        );
        const worker = yield* orchestrator.getThreadProjection(launched.threadId);
        assert.deepStrictEqual(
          worker.runs.map((run) => [run.status, run.modelSelection.instanceId]),
          [["completed", replay]],
        );
      }).pipe(Effect.provide(layer));
    }).pipe(Effect.scoped),
);
