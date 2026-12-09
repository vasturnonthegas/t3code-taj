import { describe, expect, it } from "vite-plus/test";
import * as Exit from "effect/Exit";
import * as Schema from "effect/Schema";

import { AssetCreateUrlResult, AttachmentCreateUploadUrlResult } from "./assets.ts";
import { ORCHESTRATION_V2_WS_METHODS } from "./orchestrationV2.ts";
import { OrchestratorEnsureResult, WS_METHODS, WsRpcGroup } from "./rpc.ts";
import { AuthOrchestrationOperateScope } from "./auth.ts";
import { clientRpcRequiredScopes } from "./clientRpcPermissions.ts";

const decodeEnsureResult = Schema.decodeSync(OrchestratorEnsureResult);

describe("WebSocket RPC contracts", () => {
  it("only accepts asset and upload URLs on their own server routes", () => {
    const decodeAsset = Schema.decodeUnknownExit(AssetCreateUrlResult);
    const decodeUpload = Schema.decodeUnknownExit(AttachmentCreateUploadUrlResult);
    const expiresAt = 10_000;

    expect(
      Exit.isSuccess(
        decodeAsset({ relativeUrl: "/api/assets/token.sig/my%20file.png", expiresAt }),
      ),
    ).toBe(true);
    expect(
      Exit.isSuccess(
        decodeUpload({
          relativeUrl: "/api/attachments/upload/token.sig",
          expiresAt,
          attachmentId: "attachment",
        }),
      ),
    ).toBe(true);

    for (const relativeUrl of [
      "data:text/plain,hello",
      "file:///tmp/document",
      "https://other.example/document",
      "//other.example/document",
      "/api/assets/token/../../../other",
    ]) {
      expect(Exit.isFailure(decodeAsset({ relativeUrl, expiresAt }))).toBe(true);
      expect(
        Exit.isFailure(decodeUpload({ relativeUrl, expiresAt, attachmentId: "attachment" })),
      ).toBe(true);
    }
  });

  it("rejects server-internal commands sent to dispatchCommand", () => {
    const dispatchCommand = WsRpcGroup.requests.get(ORCHESTRATION_V2_WS_METHODS.dispatchCommand);
    if (dispatchCommand === undefined) throw new Error("dispatchCommand is not registered");
    const decode = Schema.decodeUnknownExit(dispatchCommand.payloadSchema);

    expect(
      Exit.isFailure(
        decode({
          type: "checkpoint.rollback.fail",
          commandId: "forged-rollback-failure",
          threadId: "thread-1",
          requestId: "rollback-1",
          message: "Forged failure.",
        }),
      ),
    ).toBe(true);
    expect(
      Exit.isSuccess(
        decode({
          type: "checkpoint.rollback",
          commandId: "rollback-1",
          threadId: "thread-1",
          scopeId: "scope-1",
          checkpointId: "checkpoint-1",
        }),
      ),
    ).toBe(true);
  });

  it("accepts a thread watch from clients and rejects one that names no watcher", () => {
    const dispatchCommand = WsRpcGroup.requests.get(ORCHESTRATION_V2_WS_METHODS.dispatchCommand);
    if (dispatchCommand === undefined) throw new Error("dispatchCommand is not registered");
    const decode = Schema.decodeUnknownExit(dispatchCommand.payloadSchema);
    const encode = Schema.encodeUnknownSync(dispatchCommand.payloadSchema);
    const command = {
      type: "thread.watch.set",
      commandId: "watch-1",
      threadId: "worker",
      watcherThreadId: "orchestrator",
      watching: true,
    };

    const decoded = decode(command);
    if (!Exit.isSuccess(decoded)) throw new Error("thread.watch.set did not decode");
    expect(encode(decoded.value)).toEqual(command);
    const { watcherThreadId: _, ...withoutWatcher } = command;
    expect(Exit.isFailure(decode(withoutWatcher))).toBe(true);
  });

  it("guards orchestrator.ensure behind the operate scope and decodes its reply", () => {
    const ensure = WsRpcGroup.requests.get(WS_METHODS.orchestratorEnsure);
    if (ensure === undefined) throw new Error("orchestrator.ensure is not registered");
    expect(clientRpcRequiredScopes(WS_METHODS.orchestratorEnsure, undefined)).toEqual([
      AuthOrchestrationOperateScope,
    ]);
    const decodeInput = Schema.decodeUnknownExit(ensure.payloadSchema);
    expect(Exit.isSuccess(decodeInput({ runtimeMode: "full-access" }))).toBe(true);
    expect(Exit.isFailure(decodeInput({}))).toBe(true);
    expect(ensure.successSchema).toBe(OrchestratorEnsureResult);
    expect(decodeEnsureResult({ threadId: "orchestrator", created: true })).toEqual({
      threadId: "orchestrator",
      created: true,
    });
  });

  it("lets the server pick a new worktree's folder", () => {
    const createWorktree = WsRpcGroup.requests.get(WS_METHODS.vcsCreateWorktree);
    if (createWorktree === undefined) throw new Error("vcs.createWorktree is not registered");
    const decode = Schema.decodeUnknownExit(createWorktree.payloadSchema);
    const request = { cwd: "/repo", refName: "main", newRefName: "feature/x" };

    expect(Exit.isSuccess(decode({ ...request, path: null }))).toBe(true);
    expect(Exit.isFailure(decode({ ...request, path: "/repo/.git/hooks" }))).toBe(true);
  });
});
