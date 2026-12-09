import { useAtomValue } from "@effect/atom-react";
import { scopedThreadKey } from "@t3tools/client-runtime/environment";
import type { ScopedThreadRef } from "@t3tools/contracts";
import { T, useGT } from "gt-react";
import { BotIcon, PlusIcon } from "lucide-react";

import { serverEnvironment } from "~/state/server";
import {
  useOpenOrchestrator,
  useOrchestratorEnvironmentId,
  useOrchestratorThread,
} from "../orchestrator/useOrchestrator";
import { SidebarMenuButton } from "../ui/sidebar";

/** A fixed way to the global orchestrator, above the thread list. */
export function SidebarOrchestratorEntry({
  routeThreadRef,
  onOpen,
}: {
  routeThreadRef: ScopedThreadRef | null;
  onOpen: () => void;
}) {
  const gt = useGT();
  const environmentId = useOrchestratorEnvironmentId(routeThreadRef?.environmentId ?? null);
  const thread = useOrchestratorThread(environmentId);
  const canCreate = useAtomValue(
    serverEnvironment.ensureOrchestrator.permissionAtom(environmentId),
  );
  const openOrchestrator = useOpenOrchestrator();
  if (environmentId === null || (thread === null && !canCreate)) return null;
  const active =
    thread !== null &&
    routeThreadRef !== null &&
    scopedThreadKey(routeThreadRef) === scopedThreadKey(thread);
  return (
    <SidebarMenuButton
      type="button"
      data-testid="sidebar-orchestrator-entry"
      isActive={active}
      aria-current={active ? "page" : undefined}
      aria-label={thread === null ? gt`Create orchestrator` : gt`Open orchestrator`}
      onClick={() => {
        onOpen();
        openOrchestrator(environmentId, thread);
      }}
    >
      <BotIcon />
      <span className="min-w-0 flex-1 truncate">
        <T>Orchestrator</T>
      </span>
      {thread === null ? <PlusIcon className="size-3.5 text-muted-foreground" /> : null}
    </SidebarMenuButton>
  );
}
