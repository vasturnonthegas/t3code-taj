import { useAtomValue } from "@effect/atom-react";
import { lazy, Suspense, useEffect } from "react";

import { finishCustomSnooze, useCustomSnoozeRequest } from "./customSnoozeDialogStore";
import { mcpAppDialogRequestAtom } from "./mcp/useInAnotherAppDialogStore";
import { orchestratorDialogAtom } from "./orchestrator/useOrchestrator";

const LazyCustomSnoozeDialog = lazy(() =>
  import("./CustomSnoozeDialog").then((module) => ({ default: module.CustomSnoozeDialog })),
);
const LazyUseInAnotherAppDialog = lazy(() =>
  import("./mcp/UseInAnotherAppDialog").then((module) => ({
    default: module.UseInAnotherAppDialog,
  })),
);

const LazyOrchestratorCreateDialog = lazy(() =>
  import("./orchestrator/OrchestratorCreateDialog").then((module) => ({
    default: module.OrchestratorCreateDialog,
  })),
);

export function CustomSnoozeDialogHost() {
  const request = useCustomSnoozeRequest((state) => state.request);
  // oxlint-disable-next-line t3code/no-unreasoned-state-sync -- resolves any pending snooze request promise with null when the dialog host unmounts
  useEffect(() => () => finishCustomSnooze(null), []);
  if (!request) return null;
  return (
    <Suspense fallback={null}>
      <LazyCustomSnoozeDialog />
    </Suspense>
  );
}

/** Hosted once at the root, so Cmd-K and Settings can open it from anywhere. */
export function UseInAnotherAppDialogHost() {
  const request = useAtomValue(mcpAppDialogRequestAtom);
  if (request === null) return null;
  return (
    <Suspense fallback={null}>
      <LazyUseInAnotherAppDialog requested={request.environmentId} />
    </Suspense>
  );
}

/** Hosted once at the root, so the sidebar, Cmd-K and Settings can open it from anywhere. */
export function OrchestratorCreateDialogHost() {
  const request = useAtomValue(orchestratorDialogAtom);
  if (request === null) return null;
  return (
    <Suspense fallback={null}>
      <LazyOrchestratorCreateDialog environmentId={request.environmentId} />
    </Suspense>
  );
}
