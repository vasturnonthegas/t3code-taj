import { describe, expect, it } from "vite-plus/test";
import * as Schema from "effect/Schema";

import {
  OrchestratorMcpCapabilitiesInput,
  OrchestratorMcpCapabilitiesResult,
  OrchestratorMcpProviderCapability,
  OrchestratorMcpScheduleTaskInput,
  OrchestratorMcpThreadLaunchWatchInput,
  OrchestratorMcpThreadLaunchWatchResult,
  OrchestratorMcpThreadListInput,
  OrchestratorMcpThreadListItem,
  OrchestratorMcpThreadWatchInput,
  OrchestratorMcpThreadWatchResult,
} from "./orchestratorMcp.ts";

const roundTrips = <S extends Schema.Codec<unknown, unknown>>(schema: S, value: unknown) => {
  const decoded = Schema.decodeUnknownSync(schema)(value);
  expect(Schema.encodeSync(schema)(decoded)).toEqual(value);
};

const provider = {
  providerInstanceId: "claudeWork",
  driverKind: "claudeAgent",
  displayName: "Claude (work)",
  models: [{ id: "claude-opus-5-5" }],
  canRunChildTask: true,
  canRunCrossProviderChildTask: true,
  constraints: [],
};

const capabilities = {
  parentThreadId: null,
  inheritedProviderInstanceId: null,
  inheritedModel: null,
  runtimeMode: "full-access",
  interactionMode: "default",
  providers: [provider],
  features: {
    appOwnedSubagents: true,
    asyncPolling: true,
    cancellation: true,
    batchThreadCreation: true,
    threadManagement: true,
    incrementalThreadRead: true,
    scheduledTasks: true,
    maxBatchThreads: 8,
  },
};

const listItem = {
  threadId: "worker",
  projectId: "project",
  title: "Worker",
  createdBy: "agent",
  creationSource: "mcp",
  status: "running",
  latestRunId: "run-1",
  providerInstanceId: "claudeWork",
  model: "claude-opus-5-5",
  runtimeMode: "full-access",
  interactionMode: "default",
  linkedPullRequest: null,
  settled: false,
  settledAt: null,
  snoozed: false,
  snoozedUntil: null,
  parentThreadId: null,
  relationshipToParent: null,
  itemCount: 3,
  createdAt: "2026-12-09T00:00:00.000Z",
  updatedAt: "2026-12-09T00:00:00.000Z",
};

describe("global orchestrator tool contracts", () => {
  it("decodes catalogs and lists from servers that predate the orchestrator", () => {
    roundTrips(OrchestratorMcpCapabilitiesResult, capabilities);
    roundTrips(OrchestratorMcpThreadListItem, listItem);
    roundTrips(OrchestratorMcpCapabilitiesInput, {});
  });

  it("round-trips account, status, enablement and usage for the target project", () => {
    roundTrips(OrchestratorMcpCapabilitiesInput, { projectId: "project" });
    roundTrips(OrchestratorMcpProviderCapability, {
      ...provider,
      account: { label: "Work", email: "dev@example.com", type: "max" },
      status: "warning",
      enabledForProject: false,
      usage: { limited: true, resetsAt: "2026-12-09T05:00:00.000Z" },
    });
    roundTrips(OrchestratorMcpCapabilitiesResult, {
      ...capabilities,
      projectId: "project",
      projectModelSelection: { instanceId: "claudeWork", model: "claude-opus-5-5" },
      orchestratorThreadId: "orchestrator",
      playbook: "You are the orchestrator.",
    });
  });

  it("round-trips watch filters, the watch tool and the watch flag", () => {
    roundTrips(OrchestratorMcpThreadListInput, { allProjects: true, watching: true });
    roundTrips(OrchestratorMcpThreadListInput, { needsOwner: true });
    roundTrips(OrchestratorMcpThreadListItem, { ...listItem, watchedByCaller: true });
    roundTrips(OrchestratorMcpThreadWatchInput, { threadId: "worker", watching: false });
    roundTrips(OrchestratorMcpThreadWatchResult, {
      threadId: "worker",
      watcherThreadId: "orchestrator",
      watching: false,
    });
    roundTrips(OrchestratorMcpThreadLaunchWatchInput, { watch: true });
    roundTrips(OrchestratorMcpThreadLaunchWatchInput, {});
    roundTrips(OrchestratorMcpThreadLaunchWatchResult, { watching: true });
    roundTrips(OrchestratorMcpScheduleTaskInput, {
      prompt: "Check CI",
      schedule: { type: "interval", everyMs: 1_800_000 },
      watch: true,
    });
  });
});
