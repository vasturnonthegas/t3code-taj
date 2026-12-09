import {
  CommandId,
  type ModelSelection,
  type ProjectId,
  ProviderDriverKind,
  ProviderInstanceId,
  type RuntimeMode,
  type ServerProvider,
  type ServerSettings,
  type ServerSettingsError,
  ThreadId,
} from "@t3tools/contracts";
import { topOfPinnedRunOrderKey } from "@t3tools/shared/pinOrderKey";
import {
  type LegacyProjectSettingsFields,
  resolveProjectSettings,
} from "@t3tools/shared/projectSettings";
import { resolveNewThreadModelSelection } from "@t3tools/shared/usageLimits";
import * as Context from "effect/Context";
import * as SecureRandom from "effect/crypto/SecureRandom";
import * as DateTime from "effect/DateTime";
import * as Effect from "effect/Effect";
import * as FileSystem from "effect/FileSystem";
import * as Layer from "effect/Layer";
import * as Path from "effect/Path";
import * as Schema from "effect/Schema";
import * as Semaphore from "effect/Semaphore";

import * as Orchestrator from "../orchestration-v2/Orchestrator.ts";
import type * as ThreadLaunch from "../orchestration-v2/ThreadLaunchService.ts";
import * as ThreadManagement from "../orchestration-v2/ThreadManagementService.ts";
import * as ThreadMessageIntake from "../orchestration-v2/ThreadMessageIntake.ts";
import * as ManagedProjectFolders from "../project/ManagedProjectFolders.ts";
import * as ProviderRegistry from "../provider/ProviderRegistry.ts";
import * as ServerSettingsService from "../serverSettings.ts";

export const ORCHESTRATOR_THREAD_TITLE = "Orchestrator";
export const ORCHESTRATOR_MEMORY_FILE = "ORCHESTRATOR.md";

const HOST_DRIVERS: ReadonlyArray<ProviderDriverKind> = [
  ProviderDriverKind.make("claudeAgent"),
  ProviderDriverKind.make("codex"),
];

const MEMORY_FILE_HEADER = `# Orchestrator memory

The orchestrator reads this file when it wakes and updates it when you state a preference. Edit it freely.

## Owner preferences

## Session roster
`;

// Claude and Codex load these from the working folder on their own, so the host knows
// its role on the first message, before it has called orchestrator_capabilities.
const AGENTS_FILE = `# T3 orchestrator

You are the user's T3 orchestrator. Requests here are about T3 projects, sessions (threads) and subscriptions (provider instances). Before your first answer in this conversation, call the T3 tool \`orchestrator_capabilities\` and follow the playbook it returns.
`;

const FOLDER_FILES: ReadonlyArray<readonly [string, string]> = [
  [ORCHESTRATOR_MEMORY_FILE, MEMORY_FILE_HEADER],
  ["AGENTS.md", AGENTS_FILE],
  ["CLAUDE.md", "@AGENTS.md\n"],
];

export class GlobalOrchestratorHostError extends Schema.TaggedError<GlobalOrchestratorHostError>()(
  "GlobalOrchestratorHostError",
  {
    instanceId: ProviderInstanceId,
    driver: Schema.NullOr(ProviderDriverKind),
  },
) {
  override get message(): string {
    return this.driver === null
      ? `The provider instance "${this.instanceId}" was not found. Pick a Claude or Codex model for the orchestrator.`
      : `Only Claude or Codex can host the orchestrator, and "${this.instanceId}" is ${this.driver}. Pick a Claude or Codex model.`;
  }
}

export class GlobalOrchestratorNoModelError extends Schema.TaggedError<GlobalOrchestratorNoModelError>()(
  "GlobalOrchestratorNoModelError",
  {},
) {
  override get message(): string {
    return "No default model is set. Pick a Claude or Codex model for the orchestrator.";
  }
}

export class GlobalOrchestratorMemoryFileError extends Schema.TaggedError<GlobalOrchestratorMemoryFileError>()(
  "GlobalOrchestratorMemoryFileError",
  {
    path: Schema.String,
    cause: Schema.Defect(),
  },
) {
  override get message(): string {
    return `Failed to create the orchestrator memory file at ${this.path}.`;
  }
}

export type GlobalOrchestratorEnsureError =
  | GlobalOrchestratorHostError
  | GlobalOrchestratorNoModelError
  | GlobalOrchestratorMemoryFileError
  | ManagedProjectFolders.ScratchError
  | ServerSettingsError
  | ThreadLaunch.ThreadLaunchError
  | ThreadManagement.ThreadManagementProviderInstanceDisabledError
  | Orchestrator.OrchestratorV2Error
  | Orchestrator.OrchestratorRuntimeModeAboveCeilingError;

const isAboveCeilingError = Schema.is(Orchestrator.OrchestratorRuntimeModeAboveCeilingError);

interface ModelDefaultsInput {
  readonly settings: ServerSettings;
  readonly projectId: ProjectId;
  readonly project?: LegacyProjectSettingsFields | null;
  readonly providers: ReadonlyArray<ServerProvider>;
  readonly now: number;
}

/** A new thread's model in this project when nobody picks one, as the composer resolves it. */
function projectDefaultModelSelection(input: ModelDefaultsInput): ModelSelection | null {
  const projectSettings = resolveProjectSettings(
    input.settings,
    input.projectId,
    input.project,
  ).settings;
  return resolveNewThreadModelSelection({
    defaultSelection: projectSettings.defaultModelSelection,
    fallbackSelection: projectSettings.fallbackModelSelection,
    providers: input.providers,
    settings: projectSettings,
    projectId: input.projectId,
    now: input.now,
  }).selection;
}

/**
 * The model a thread the orchestrator launches runs when the orchestrator names none:
 * the configured worker model, else the target project's default, else the server default.
 * Never the orchestrator's own selection.
 */
export function resolveWorkerModelSelection(input: ModelDefaultsInput): ModelSelection | null {
  return input.settings.orchestrator.workerModelSelection ?? projectDefaultModelSelection(input);
}

export class GlobalOrchestratorService extends Context.Service<
  GlobalOrchestratorService,
  {
    /** The orchestrator thread, or null when none is set or it was archived or deleted. */
    readonly get: Effect.Effect<
      ThreadId | null,
      ServerSettingsError | Orchestrator.OrchestratorV2Error
    >;
    /** Returns the live orchestrator, creating one in the Scratch project when there is none. */
    readonly ensure: (input: {
      readonly runtimeMode: RuntimeMode;
      readonly modelSelection?: ModelSelection | undefined;
    }) => Effect.Effect<
      { readonly threadId: ThreadId; readonly created: boolean },
      GlobalOrchestratorEnsureError
    >;
  }
>()("t3/orchestrator/GlobalOrchestratorService") {}

const make = Effect.gen(function* () {
  const settings = yield* ServerSettingsService.ServerSettingsService;
  const threads = yield* ThreadManagement.ThreadManagementService;
  const managedFolders = yield* ManagedProjectFolders.ManagedProjectFolders;
  const registry = yield* ProviderRegistry.ProviderRegistry;
  const fileSystem = yield* FileSystem.FileSystem;
  const path = yield* Path.Path;
  const random = yield* SecureRandom.SecureRandom;
  const intakeContext =
    yield* Effect.context<Effect.Services<ReturnType<typeof ThreadMessageIntake.launchThread>>>();
  // Every client and agent shares one pointer; serializing ensure keeps it to one thread.
  const ensureLock = yield* Semaphore.make(1);

  const readPointer = Effect.gen(function* () {
    const threadId = (yield* settings.getSettings).orchestrator.threadId;
    if (threadId === null) return { threadId: null, shell: null };
    return { threadId, shell: yield* threads.getThreadShell(threadId) };
  });

  const get = readPointer.pipe(
    Effect.map(({ threadId, shell }) =>
      shell !== null && shell.archivedAt === null && shell.deletedAt === null ? threadId : null,
    ),
    Effect.withSpan("GlobalOrchestratorService.get"),
  );

  const ensureFolderFiles = Effect.fn("GlobalOrchestratorService.ensureFolderFiles")(function* (
    folder: string | null,
  ) {
    if (folder === null) return;
    for (const [name, contents] of FOLDER_FILES) {
      const filePath = path.join(folder, name);
      // "wx" never overwrites what the orchestrator or the owner wrote.
      yield* fileSystem.writeFileString(filePath, contents, { flag: "wx" }).pipe(
        Effect.catchTags({
          PlatformError: (cause) =>
            cause.reason._tag === "AlreadyExists"
              ? Effect.void
              : Effect.fail(new GlobalOrchestratorMemoryFileError({ path: filePath, cause })),
        }),
      );
    }
  });

  const hostSelection = Effect.fn("GlobalOrchestratorService.hostSelection")(function* (
    projectId: ProjectId,
    requested: ModelSelection | undefined,
  ) {
    const providers = yield* registry.getProviders;
    const selection =
      requested ??
      projectDefaultModelSelection({
        settings: yield* settings.getSettings,
        projectId,
        providers,
        now: DateTime.toEpochMillis(yield* DateTime.now),
      });
    if (selection === null) return yield* new GlobalOrchestratorNoModelError();
    const driver =
      providers.find((provider) => provider.instanceId === selection.instanceId)?.driver ?? null;
    if (driver === null || !HOST_DRIVERS.includes(driver))
      return yield* new GlobalOrchestratorHostError({ instanceId: selection.instanceId, driver });
    return selection;
  });

  const ensure: GlobalOrchestratorService["Service"]["ensure"] = Effect.fn(
    "GlobalOrchestratorService.ensure",
  )(
    function* (input) {
      const pointer = yield* readPointer;
      if (
        pointer.threadId !== null &&
        pointer.shell !== null &&
        pointer.shell.archivedAt === null &&
        pointer.shell.deletedAt === null
      ) {
        yield* ensureFolderFiles(pointer.shell.worktreePath);
        return { threadId: pointer.threadId, created: false };
      }
      const { projectId } = yield* managedFolders.ensureScratchProject;
      const modelSelection = yield* hostSelection(projectId, input.modelSelection);
      // The pointer is written before the thread exists, so a launch cut short by a
      // crash or failure is retried under the same command id instead of duplicated.
      const threadId =
        pointer.threadId !== null && pointer.shell === null
          ? pointer.threadId
          : ThreadId.make(`orchestrator:${yield* random.uuidV4()}`);
      if (threadId !== pointer.threadId)
        yield* settings.updateSettings({ orchestrator: { threadId } });
      const launched = yield* ThreadMessageIntake.launchThread({
        commandId: CommandId.make(`orchestrator:${threadId}`),
        threadId,
        projectId,
        title: ORCHESTRATOR_THREAD_TITLE,
        titleRenamed: true,
        modelSelection,
        runtimeMode: input.runtimeMode,
        interactionMode: "default",
        workspaceStrategy: { type: "root" },
        createdBy: "user",
        creationSource: "server",
      }).pipe(
        Effect.provide(intakeContext),
        Effect.catchTags({
          AttachmentClaimError: Effect.die,
          ThreadLaunchError: (error) =>
            Effect.fail(isAboveCeilingError(error.cause) ? error.cause : error),
        }),
      );
      const pinned = yield* threads.listActiveShellIndex();
      const orderKey = topOfPinnedRunOrderKey(
        pinned.flatMap((entry) => (entry.pinnedAt == null ? [] : [entry.pinOrderKey])),
      );
      yield* threads.dispatch({
        type: "thread.pin",
        commandId: CommandId.make(`orchestrator-pin:${threadId}`),
        threadId,
        ...(orderKey ? { orderKey } : {}),
      });
      yield* ensureFolderFiles(launched.projection.thread.worktreePath);
      return { threadId, created: true };
    },
    (effect) => ensureLock.withPermits(1)(effect),
  );

  return GlobalOrchestratorService.of({ get, ensure });
});

export const layer = Layer.effect(GlobalOrchestratorService, make);
