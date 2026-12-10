import {
  EnvironmentAuthorizationError,
  ORCHESTRATION_V2_WS_METHODS,
  OrchestrationV2GetShellSnapshotError,
  ServerNpmReleaseError,
  TerminalCwdNotFoundError,
  ThreadHandoffError,
  ThreadId,
  WS_METHODS,
} from "@t3tools/contracts";
import * as DateTime from "effect/DateTime";
import * as Option from "effect/Option";

const threadId = ThreadId.make("thread-contract-spike");
const cwd = "/work/demo";
const instant = "2026-03-14T12:05:07.123Z";
const denied = (requiredScope: EnvironmentAuthorizationError["requiredScope"]) =>
  new EnvironmentAuthorizationError({ requiredScope, message: `Missing ${requiredScope}` });

export const samples = {
  [WS_METHODS.serverProbe]: {
    payload: [{}],
    success: [{}, { serverTime: instant }],
    error: [denied("orchestration:read")],
  },
  [WS_METHODS.serverGetNpmRelease]: {
    payload: [{ spec: "nightly" }],
    success: [null, { version: "0.1.15", databaseMigration: 31 }],
    error: [new ServerNpmReleaseError({ reason: "Registry unavailable" })],
  },
  [WS_METHODS.threadHandoffOptions]: {
    payload: [{ threadId }],
    success: [
      {
        options: [
          {
            environmentId: "env-build",
            label: "Build host",
            projectId: null,
            reason: null,
            projectSelectionRequired: true,
            projectChoices: [{ id: "project-demo", title: "Demo", workspaceRoot: cwd }],
          },
        ],
      },
    ],
    error: [new ThreadHandoffError({ reason: "not_found", message: "Thread no longer exists" })],
  },
  [WS_METHODS.serverGetProcessDiagnostics]: {
    payload: [{}],
    success: [
      {
        serverPid: 401,
        readAt: DateTime.makeUnsafe(instant),
        processCount: 1,
        totalRssBytes: 8388608,
        totalCpuPercent: 2.75,
        processes: [
          {
            pid: 401,
            startTimeMs: 1773489300000,
            ppid: 1,
            pgid: Option.some(400),
            status: "running",
            cpuPercent: 2.75,
            rssBytes: 8388608,
            elapsed: "00:07",
            command: "node server.js",
            depth: 0,
            childPids: [],
          },
        ],
        error: Option.none(),
      },
    ],
    error: [denied("diagnostics:read")],
  },
  [WS_METHODS.serverCheckOtlpEndpoint]: {
    payload: [{ signal: "traces", url: "http://localhost:4318/v1/traces" }],
    success: [
      { _tag: "Accepted", latencyMs: 7.25 },
      { _tag: "Rejected", status: 403 },
      { _tag: "Unreachable", timedOut: true },
    ],
    error: [denied("diagnostics:read")],
  },
  [WS_METHODS.projectsReadFile]: {
    payload: [{ cwd, relativePath: "README.md", allowMissing: true }],
    success: [{ relativePath: "README.md", contents: "# Demo\n", byteLength: 7, truncated: false }],
    error: [denied("filesystem:read")],
  },
  [WS_METHODS.filesystemGetMetadata]: {
    payload: [{ paths: [`${cwd}/README.md`, `${cwd}/missing`] }],
    success: [{ entries: [{ kind: "file", byteLength: 7, mimeType: "text/markdown" }, null] }],
    error: [denied("filesystem:read")],
  },
  [WS_METHODS.subscribeWorktreeSetup]: {
    payload: [{ threadId }],
    success: [
      null,
      {
        threadId,
        phase: "running",
        startedAt: instant,
        endedAt: null,
        branch: "feature/demo",
        baseRef: "main",
        worktreePath: "/work/demo-feature",
        setupScript: null,
        stages: [
          {
            id: "checkout",
            status: "running",
            startedAt: instant,
            endedAt: null,
            percent: 50,
            detail: null,
            tail: ["Preparing worktree"],
          },
        ],
        error: null,
        sequence: 2,
      },
    ],
    error: [denied("orchestration:read")],
  },
  [WS_METHODS.terminalAttach]: {
    payload: [{ threadId, terminalId: "setup", cwd, cols: 100, rows: 32 }],
    success: [
      { type: "output", threadId, terminalId: "setup", sequence: 1, data: "ready\r\n" },
      { type: "exited", threadId, terminalId: "setup", sequence: 2, exitCode: 0, exitSignal: null },
    ],
    error: [new TerminalCwdNotFoundError({ cwd })],
  },
  [ORCHESTRATION_V2_WS_METHODS.getThreadTitles]: {
    payload: [{ threadIds: [threadId, "thread-archived"] }],
    success: [{ [threadId]: "Investigate checkout failure", "thread-archived": "Upgrade CLI" }],
    error: [new OrchestrationV2GetShellSnapshotError({ message: "State unavailable" })],
  },
};
