import { useAtomValue } from "@effect/atom-react";
import { scopeThreadRef } from "@t3tools/client-runtime/environment";
import { availableScratchWorkspaceRoot } from "@t3tools/client-runtime/operations/projects";
import type { EnvironmentId, ScopedThreadRef, ThreadId } from "@t3tools/contracts";
import { useNavigate } from "@tanstack/react-router";
import { Atom } from "effect/reactivity";

import { appAtomRegistry } from "~/rpc/atomRegistry";
import { useThreadShell } from "~/state/entities";
import { useEnvironments, usePrimaryEnvironmentId } from "~/state/environments";
import { serverEnvironment } from "~/state/server";
import { buildThreadRouteParams } from "~/threadRoutes";

/** The environment whose "Create orchestrator" dialog is open, hosted once at the root. */
export const orchestratorDialogAtom = Atom.make<{ readonly environmentId: EnvironmentId } | null>(
  null,
).pipe(Atom.keepAlive, Atom.withLabel("orchestrator:create-dialog"));

export function openOrchestratorDialog(environmentId: EnvironmentId): void {
  appAtomRegistry.set(orchestratorDialogAtom, { environmentId });
}

export function closeOrchestratorDialog(): void {
  appAtomRegistry.set(orchestratorDialogAtom, null);
}

const NO_THREAD_ID_ATOM = Atom.make<ThreadId | null>(null).pipe(
  Atom.withLabel("orchestrator:no-thread-id"),
);

/**
 * The orchestrator lives in a server's Scratch project, so it goes where Scratch threads go:
 * the primary environment, else `preferred`, else the only one that offers Scratch.
 */
export function useOrchestratorEnvironmentId(
  preferred: EnvironmentId | null,
): EnvironmentId | null {
  const { environments } = useEnvironments();
  const primary = usePrimaryEnvironmentId();
  const offering = environments.filter(
    (environment) =>
      availableScratchWorkspaceRoot(environment.connection.phase, environment.serverConfig) !==
      null,
  );
  const offers = (environmentId: EnvironmentId | null) =>
    offering.some((environment) => environment.environmentId === environmentId);
  if (offers(primary)) return primary;
  if (offers(preferred)) return preferred;
  return offering.length === 1 ? (offering[0]?.environmentId ?? null) : null;
}

/** The server's orchestrator thread; an archived or deleted one reads as none. */
export function useOrchestratorThread(environmentId: EnvironmentId | null): ScopedThreadRef | null {
  const threadId = useAtomValue(
    environmentId === null
      ? NO_THREAD_ID_ATOM
      : serverEnvironment.orchestratorThreadIdAtom(environmentId),
  );
  const ref =
    environmentId !== null && threadId !== null ? scopeThreadRef(environmentId, threadId) : null;
  const shell = useThreadShell(ref);
  return shell !== null && shell.archivedAt === null && shell.deletedAt === null ? ref : null;
}

/** Opens the orchestrator when there is one, else the dialog that creates it. */
export function useOpenOrchestrator() {
  const navigate = useNavigate();
  return (environmentId: EnvironmentId, thread: ScopedThreadRef | null) => {
    if (thread === null) {
      openOrchestratorDialog(environmentId);
      return;
    }
    void navigate({ to: "/$environmentId/$threadId", params: buildThreadRouteParams(thread) });
  };
}
