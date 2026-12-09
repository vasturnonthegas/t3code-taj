import * as NodeCrypto from "@effect/platform-node/NodeCrypto";
import * as NodeServices from "@effect/platform-node/NodeServices";
import {
  DEFAULT_SERVER_SETTINGS,
  type ModelSelection,
  type OrchestrationV2ServerCommand,
  type OrchestrationV2ThreadShell,
  ProjectId,
  ProviderDriverKind,
  ProviderInstanceId,
  type ServerProvider,
  ServerSettings,
  type ThreadId,
} from "@t3tools/contracts";
import { assert, it } from "@effect/vitest";
import * as DateTime from "effect/DateTime";
import * as Effect from "effect/Effect";
import * as FileSystem from "effect/FileSystem";
import * as Layer from "effect/Layer";
import * as Option from "effect/Option";
import * as Path from "effect/Path";
import * as Schema from "effect/Schema";

import * as ServerSecretStore from "../auth/ServerSecretStore.ts";
import * as ServerConfig from "../config.ts";
import * as ThreadLaunch from "../orchestration-v2/ThreadLaunchService.ts";
import * as ThreadManagement from "../orchestration-v2/ThreadManagementService.ts";
import * as SqlitePersistence from "../persistence/Sqlite.ts";
import * as ManagedPolicy from "../policy/ManagedPolicy.ts";
import * as ManagedProjectFolders from "../project/ManagedProjectFolders.ts";
import * as DocumentText from "../provider/DocumentText.ts";
import * as ProviderRegistryMock from "../provider/testUtils/providerRegistryMock.ts";
import * as ServerSettingsService from "../serverSettings.ts";
import * as GlobalOrchestrator from "./GlobalOrchestratorService.ts";

const scratchProjectId = ProjectId.make("project:scratch");
const claude = { instanceId: ProviderInstanceId.make("claudeAgent"), model: "claude-opus-5-5" };
const cursor = { instanceId: ProviderInstanceId.make("cursor"), model: "composer-2" };
const decodeSettingsJson = Schema.decodeUnknownEffect(Schema.fromJsonString(ServerSettings));

const provider = (selection: ModelSelection, driver: string): ServerProvider => ({
  instanceId: selection.instanceId,
  driver: ProviderDriverKind.make(driver),
  enabled: true,
  installed: true,
  version: "test",
  status: "ready",
  auth: { status: "authenticated" },
  checkedAt: "2026-12-09T00:00:00.000Z",
  models: [{ slug: selection.model, name: selection.model, isCustom: false, capabilities: null }],
  slashCommands: [],
  skills: [],
});

interface FakeThread {
  readonly worktreePath: string;
  archivedAt: DateTime.Utc | null;
  pinned: boolean;
}

/** Stands in for the orchestrator: launches become threads in a map, each in its own folder. */
const makeHarness = Effect.gen(function* () {
  const fileSystem = yield* FileSystem.FileSystem;
  const path = yield* Path.Path;
  const root = yield* fileSystem.makeTempDirectoryScoped({ prefix: "t3-global-orchestrator-" });
  const threads = new Map<ThreadId, FakeThread>();
  const launches: Array<ThreadLaunch.ThreadLaunchInput> = [];

  const launch = (input: ThreadLaunch.ThreadLaunchInput) =>
    Effect.gen(function* () {
      launches.push(input);
      const threadId = input.threadId!;
      const worktreePath = path.join(root, threadId.replace(/[^a-z0-9]/gi, ""));
      yield* fileSystem.makeDirectory(worktreePath).pipe(Effect.orDie);
      threads.set(threadId, { worktreePath, archivedAt: null, pinned: false });
      return {
        threadId,
        resumed: false,
        projection: { thread: { id: threadId, worktreePath } },
      } as unknown as ThreadLaunch.ThreadLaunchResult;
    });

  const dispatch = (command: OrchestrationV2ServerCommand) =>
    Effect.sync(() => {
      const thread = command.type === "thread.pin" ? threads.get(command.threadId) : undefined;
      if (thread) thread.pinned = true;
      return { sequence: 1 } as never;
    });

  const layer = Layer.mergeAll(
    Layer.mock(ThreadLaunch.ThreadLaunchService)({ launch }),
    Layer.mock(ThreadManagement.ThreadManagementService)({
      getThreadShell: (threadId) =>
        Effect.succeed(
          Option.match(Option.fromNullishOr(threads.get(threadId)), {
            onNone: () => null,
            onSome: (thread) =>
              ({
                id: threadId,
                worktreePath: thread.worktreePath,
                archivedAt: thread.archivedAt,
                deletedAt: null,
              }) as unknown as OrchestrationV2ThreadShell,
          }),
        ),
      listActiveShellIndex: () => Effect.succeed([]),
      dispatch,
    }),
    Layer.mock(ManagedProjectFolders.ManagedProjectFolders)({
      namedProjectsRoot: root,
      ensureScratchProject: Effect.succeed({ projectId: scratchProjectId }),
    }),
    Layer.mock(DocumentText.DocumentText)({}),
    ProviderRegistryMock.layer([provider(claude, "claudeAgent"), provider(cursor, "cursor")]),
  );
  return { threads, launches, layer };
});

const layerSettings = ServerSettingsService.layer.pipe(
  Layer.provide(ServerSecretStore.layer),
  Layer.provide(ManagedPolicy.layerTest()),
  Layer.provideMerge(Layer.fresh(SqlitePersistence.layerMemory)),
  Layer.provideMerge(
    Layer.fresh(ServerConfig.layerTest(process.cwd(), { prefix: "t3-global-orchestrator-" })),
  ),
);

const withService = <A, E>(
  body: (
    service: GlobalOrchestrator.GlobalOrchestratorService["Service"],
    harness: Effect.Success<typeof makeHarness>,
  ) => Effect.Effect<
    A,
    E,
    | ServerSettingsService.ServerSettingsService
    | ServerConfig.ServerConfig
    | FileSystem.FileSystem
    | Path.Path
  >,
) =>
  Effect.gen(function* () {
    const harness = yield* makeHarness;
    const service = yield* GlobalOrchestrator.GlobalOrchestratorService.pipe(
      Effect.provide(GlobalOrchestrator.layer.pipe(Layer.provide(harness.layer))),
    );
    return yield* body(service, harness);
  }).pipe(Effect.scoped, Effect.provide(layerSettings));

it.layer(Layer.mergeAll(NodeServices.layer, NodeCrypto.layer))(
  "GlobalOrchestratorService",
  (it) => {
    it.effect("creates one pinned orchestrator with a memory file and saves its pointer", () =>
      withService((service, { threads, launches }) =>
        Effect.gen(function* () {
          assert.isNull(yield* service.get);

          const first = yield* service.ensure({
            runtimeMode: "full-access",
            modelSelection: claude,
          });
          const second = yield* service.ensure({ runtimeMode: "full-access" });

          assert.isTrue(first.created);
          assert.deepEqual(second, { threadId: first.threadId, created: false });
          assert.strictEqual(yield* service.get, first.threadId);
          assert.lengthOf(launches, 1);
          assert.include(launches[0], {
            projectId: scratchProjectId,
            title: GlobalOrchestrator.ORCHESTRATOR_THREAD_TITLE,
            runtimeMode: "full-access",
          });
          const thread = threads.get(first.threadId)!;
          assert.isTrue(thread.pinned);

          const fileSystem = yield* FileSystem.FileSystem;
          const path = yield* Path.Path;
          const memory = yield* fileSystem.readFileString(
            path.join(thread.worktreePath, GlobalOrchestrator.ORCHESTRATOR_MEMORY_FILE),
          );
          assert.include(memory, "## Owner preferences");
          assert.include(memory, "## Session roster");
          // The host learns its role from its folder before its first tool call.
          assert.include(
            yield* fileSystem.readFileString(path.join(thread.worktreePath, "AGENTS.md")),
            "orchestrator_capabilities",
          );
          assert.equal(
            yield* fileSystem.readFileString(path.join(thread.worktreePath, "CLAUDE.md")),
            "@AGENTS.md\n",
          );

          const config = yield* ServerConfig.ServerConfig;
          const saved = yield* decodeSettingsJson(
            yield* fileSystem.readFileString(config.settingsPath),
          );
          assert.deepEqual(saved.orchestrator, {
            threadId: first.threadId,
            workerModelSelection: null,
          });
        }),
      ),
    );

    it.effect("replaces an archived or cleared orchestrator with a new thread", () =>
      withService((service, { threads, launches }) =>
        Effect.gen(function* () {
          const settings = yield* ServerSettingsService.ServerSettingsService;
          const first = yield* service.ensure({
            runtimeMode: "full-access",
            modelSelection: claude,
          });
          threads.get(first.threadId)!.archivedAt = yield* DateTime.now;
          assert.isNull(yield* service.get);

          const second = yield* service.ensure({
            runtimeMode: "full-access",
            modelSelection: claude,
          });
          assert.isTrue(second.created);
          assert.notStrictEqual(second.threadId, first.threadId);
          assert.strictEqual((yield* settings.getSettings).orchestrator.threadId, second.threadId);

          yield* settings.updateSettings({ orchestrator: { threadId: null } });
          assert.isNull(yield* service.get);
          const third = yield* service.ensure({
            runtimeMode: "full-access",
            modelSelection: claude,
          });
          assert.isTrue(third.created);
          assert.notStrictEqual(third.threadId, second.threadId);
          assert.lengthOf(launches, 3);
        }),
      ),
    );

    it.effect("retries an unfinished launch under the pointer it already saved", () =>
      withService((service, { launches }) =>
        Effect.gen(function* () {
          const settings = yield* ServerSettingsService.ServerSettingsService;
          // A launch cut short leaves the pointer naming a thread that was never created.
          const pending = "orchestrator:pending" as ThreadId;
          yield* settings.updateSettings({ orchestrator: { threadId: pending } });

          const result = yield* service.ensure({
            runtimeMode: "full-access",
            modelSelection: claude,
          });

          assert.deepEqual(result, { threadId: pending, created: true });
          assert.strictEqual(launches[0]?.commandId, `orchestrator:${pending}`);
        }),
      ),
    );

    it.effect("refuses a host that is not Claude or Codex and creates nothing", () =>
      withService((service, { launches }) =>
        Effect.gen(function* () {
          const settings = yield* ServerSettingsService.ServerSettingsService;
          const error = yield* Effect.flip(
            service.ensure({ runtimeMode: "full-access", modelSelection: cursor }),
          );

          assert.strictEqual(error._tag, "GlobalOrchestratorHostError");
          assert.include(error.message, "Only Claude or Codex can host the orchestrator");
          assert.lengthOf(launches, 0);
          assert.isNull((yield* settings.getSettings).orchestrator.threadId);
        }),
      ),
    );
  },
);

it("resolves a worker's model from the worker setting, then the project, then the server", () => {
  const projectId = ProjectId.make("project:target");
  const serverDefault = { instanceId: ProviderInstanceId.make("codex"), model: "gpt-5.4" };
  const projectDefault = { instanceId: ProviderInstanceId.make("codex"), model: "gpt-5.4-mini" };
  const worker = { instanceId: ProviderInstanceId.make("claudeAgent"), model: "claude-sonnet-5-5" };
  const base = {
    ...DEFAULT_SERVER_SETTINGS,
    projectSettingsFolded: true,
    defaultModelSelection: serverDefault,
  };
  const withProject = {
    ...base,
    projectSettingsOverrides: { [projectId]: { defaultModelSelection: projectDefault } },
  };
  const resolve = (settings: ServerSettings) =>
    GlobalOrchestrator.resolveWorkerModelSelection({ settings, projectId, providers: [], now: 0 });

  assert.deepEqual(resolve(base), serverDefault);
  assert.deepEqual(resolve(withProject), projectDefault);
  assert.deepEqual(
    resolve({ ...withProject, orchestrator: { threadId: null, workerModelSelection: worker } }),
    worker,
  );
});
