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
  ThreadId,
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

it("refuses an orchestrator launch on a subscription the owner did not pick", () => {
  const projectId = ProjectId.make("project:billing");
  const subscription = (
    instanceId: string,
    displayName: string,
    driver: string,
    extra: Partial<ServerProvider> = {},
  ): ServerProvider => ({
    ...provider({ instanceId: ProviderInstanceId.make(instanceId), model: "m" }, driver),
    displayName,
    ...extra,
  });
  const work = subscription("replayWork", "Replay work", "acpRegistry");
  const personal = subscription("replayPersonal", "Replay personal", "acpRegistry");
  const codex = subscription("codex", "Codex", "codex");
  const claude = subscription("claudeAgent", "Claude", "claudeAgent", { enabled: false });
  const providers = [work, personal, codex, claude];
  const settings: ServerSettings = {
    ...DEFAULT_SERVER_SETTINGS,
    providerInstances: Object.fromEntries(
      providers.map((entry) => [entry.instanceId, { driver: entry.driver }]),
    ),
  };
  const personalOff: ServerSettings = {
    ...settings,
    projectSettingsOverrides: {
      [projectId]: { providerInstances: { [personal.instanceId]: { enabled: false } } },
    },
  };
  const refusal = (
    ownerText: string | undefined,
    picked: ServerProvider,
    options: { settings?: ServerSettings; providers?: ReadonlyArray<ServerProvider> } = {},
  ) =>
    GlobalOrchestrator.orchestratorSubscriptionRefusal({
      settings: options.settings ?? settings,
      projectId,
      providers: options.providers ?? providers,
      now: Date.parse("2026-12-09T12:00:00.000Z"),
      selection: { instanceId: picked.instanceId, model: "m" },
      ownerText,
    });
  const asks = (message: string | null, ...mentions: ReadonlyArray<string>) => {
    assert.include(message ?? "", "No thread was created");
    for (const mention of mentions) assert.include(message ?? "", mention);
  };

  // A unique match, an answer to the question, and words that merely contain a qualifier launch.
  assert.isNull(refusal("Start a session in Hello Lab on Replay work", work));
  assert.isNull(refusal("the work one", work));
  assert.isNull(refusal("the second one", personal));
  assert.isNull(refusal("Start a session to work on the bug on Codex", codex));
  assert.isNull(refusal(undefined, work));
  assert.isNull(refusal("Start one on Replay work and one on Replay personal", personal));

  // Two enabled matches: whichever the model picked, the owner is asked.
  asks(refusal("Start a session on my Replay account", personal), "replayWork", "replayPersonal");
  asks(refusal("Start a session on my Replay account", work), "replayWork", "replayPersonal");
  // Only one of them can run in this project, so there is nothing to ask.
  assert.isNull(refusal("Start a session on my Replay account", work, { settings: personalOff }));

  // The named one is unavailable: refused, and another is not taken in its place.
  asks(
    refusal("Start in Billing Lab on Replay personal", personal, { settings: personalOff }),
    "turned off for this project",
    "do not launch on another",
  );
  asks(
    refusal("Start in Billing Lab on Replay personal", work, { settings: personalOff }),
    "asked for Replay personal",
  );
  asks(refusal("Start a session on my Claude", codex), "asked for Claude");
  asks(refusal("on Codex please", claude), "is turned off");
  const limited = subscription("codex", "Codex", "codex", {
    usageLimits: {
      checkedAt: "2026-12-09T11:00:00.000Z",
      windows: [
        {
          id: "weekly",
          kind: "weekly",
          label: "Weekly",
          usedPercent: 100,
          resetsAt: "2026-12-10T00:00:00.000Z",
        },
      ],
    },
  });
  asks(
    refusal("on Codex please", limited, { providers: [work, personal, limited] }),
    "usage limit until 2026-12-10T00:00:00.000Z",
  );
});

it.effect("retires a removed orchestrator: unpinned and no longer watching", () => {
  const retired = ThreadId.make("thread:old-orchestrator");
  const dispatched: Array<OrchestrationV2ServerCommand> = [];
  const watchers: Record<string, ReadonlyArray<{ readonly threadId: ThreadId }>> = {
    "thread:worker": [{ threadId: retired }],
    "thread:other": [{ threadId: ThreadId.make("thread:someone-else") }],
  };
  return GlobalOrchestrator.retireOrchestrator(retired).pipe(
    Effect.provide(
      Layer.mock(ThreadManagement.ThreadManagementService)({
        listProjectThreads: () =>
          Effect.succeed(Object.keys(watchers).map((id) => ({ id: ThreadId.make(id) })) as never),
        getThreadRecords: (threadId) =>
          Effect.succeed({ thread: { id: threadId, watchers: watchers[threadId] } } as never),
        getThreadShell: (threadId) =>
          Effect.succeed({
            id: threadId,
            pinnedAt: "2026-12-09T00:00:00.000Z",
            deletedAt: null,
          } as unknown as OrchestrationV2ThreadShell),
        dispatch: (command) =>
          Effect.sync(() => {
            dispatched.push(command);
            return {} as never;
          }),
      }),
    ),
    Effect.tap(() =>
      Effect.sync(() =>
        assert.deepEqual(
          dispatched.map((command) =>
            command.type === "thread.watch.set"
              ? `watch ${command.threadId} ${command.watching}`
              : command.type === "thread.unpin"
                ? `unpin ${command.threadId}`
                : command.type,
          ),
          ["watch thread:worker false", `unpin ${retired}`],
        ),
      ),
    ),
  );
});
