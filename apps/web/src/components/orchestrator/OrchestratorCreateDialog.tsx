import { useAtomValue } from "@effect/atom-react";
import { scopeThreadRef } from "@t3tools/client-runtime/environment";
import { thrownErrorMessage } from "@t3tools/client-runtime/errors";
import {
  isAtomCommandInterrupted,
  squashAtomCommandFailure,
} from "@t3tools/client-runtime/state/runtime";
import { canHostOrchestrator } from "@t3tools/client-runtime/state/server";
import type { EnvironmentId, ModelSelection, RuntimeMode } from "@t3tools/contracts";
import { pickModelSelection } from "@t3tools/shared/model";
import { useNavigate } from "@tanstack/react-router";
import { T, useGT, useMessages } from "gt-react";
import { useId, useState } from "react";

import { useEnvironmentSettings } from "~/hooks/useSettings";
import { getCustomModelOptionsByInstance } from "~/modelSelection";
import {
  getDefaultProviderInstanceModel,
  providerInstanceEntriesFor,
  resolveSelectableProviderInstanceEntry,
} from "~/providerInstances";
import { EMPTY_SERVER_PROVIDERS, serverEnvironment } from "~/state/server";
import { useAtomCommand } from "~/state/use-atom-command";
import { buildThreadRouteParams } from "~/threadRoutes";
import { ProviderModelPicker } from "../chat/ProviderModelPicker";
import { runtimeModeConfig, runtimeModeOptions } from "../chat/runtimeModeConfig";
import { SETTINGS_PICKER_TRIGGER_CLASSNAME } from "../settings/settingsLayout";
import { Button } from "../ui/button";
import {
  Dialog,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogPanel,
  DialogPopup,
  DialogTitle,
} from "../ui/dialog";
import { Label } from "../ui/label";
import { Select, SelectItem, SelectPopup, SelectTrigger, SelectValue } from "../ui/select";
import { closeOrchestratorDialog } from "./useOrchestrator";

export function OrchestratorCreateDialog({ environmentId }: { environmentId: EnvironmentId }) {
  const gt = useGT();
  const m = useMessages();
  const id = useId();
  const navigate = useNavigate();
  const settings = useEnvironmentSettings(environmentId);
  const providers =
    useAtomValue(serverEnvironment.providersValueAtom(environmentId)) ?? EMPTY_SERVER_PROVIDERS;
  const canCreate = useAtomValue(
    serverEnvironment.ensureOrchestrator.permissionAtom(environmentId),
  );
  const ensure = useAtomCommand(serverEnvironment.ensureOrchestrator, { reportFailure: false });
  const hosts = providerInstanceEntriesFor(providers, settings, null).filter((entry) =>
    canHostOrchestrator(entry.driverKind),
  );
  const [picked, setPicked] = useState<ModelSelection | null>(null);
  const [runtimeMode, setRuntimeMode] = useState<RuntimeMode>("full-access");
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const preferred = settings.defaultModelSelection;
  const fallbackEntry = resolveSelectableProviderInstanceEntry(hosts, preferred?.instanceId);
  const fallbackModel = fallbackEntry
    ? preferred?.instanceId === fallbackEntry.instanceId
      ? preferred.model
      : getDefaultProviderInstanceModel(providers, fallbackEntry.instanceId)
    : undefined;
  const selection =
    picked ??
    (fallbackEntry && fallbackModel
      ? pickModelSelection(preferred, fallbackEntry.instanceId, fallbackModel)
      : null);
  const ModeIcon = runtimeModeConfig[runtimeMode].icon;

  const create = async () => {
    if (selection === null) return;
    setPending(true);
    setError(null);
    const result = await ensure({
      environmentId,
      input: { runtimeMode, modelSelection: selection },
    });
    setPending(false);
    if (result._tag === "Failure") {
      if (!isAtomCommandInterrupted(result)) {
        setError(thrownErrorMessage(squashAtomCommandFailure(result), m) ?? gt`An error occurred.`);
      }
      return;
    }
    closeOrchestratorDialog();
    void navigate({
      to: "/$environmentId/$threadId",
      params: buildThreadRouteParams(scopeThreadRef(environmentId, result.value.threadId)),
    });
  };

  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) closeOrchestratorDialog();
      }}
    >
      <DialogPopup className="sm:max-w-md" data-testid="orchestrator-create-dialog">
        <form
          className="flex min-h-0 flex-col"
          onSubmit={(event) => {
            event.preventDefault();
            void create();
          }}
        >
          <DialogHeader>
            <DialogTitle>
              <T>Create orchestrator</T>
            </DialogTitle>
            <DialogDescription>
              <T>
                One conversation that rolls over by itself and keeps its memory. Ask it to start,
                steer and summarize threads in any project, on the subscription you name.
              </T>
            </DialogDescription>
          </DialogHeader>
          <DialogPanel>
            <div className="flex flex-col gap-4">
              <div className="flex flex-col items-start gap-2">
                <Label>
                  <T>Runs on</T>
                </Label>
                {selection ? (
                  <ProviderModelPicker
                    environmentId={environmentId}
                    activeInstanceId={selection.instanceId}
                    model={selection.model}
                    lockedProvider={null}
                    instanceEntries={hosts}
                    modelOptionsByInstance={getCustomModelOptionsByInstance(
                      settings,
                      providers,
                      selection.instanceId,
                      selection.model,
                    )}
                    popupAlign="start"
                    triggerClassName={SETTINGS_PICKER_TRIGGER_CLASSNAME}
                    triggerAriaLabel={gt`Orchestrator model`}
                    onInstanceModelChange={(instanceId, model) =>
                      setPicked(pickModelSelection(selection, instanceId, model))
                    }
                  />
                ) : (
                  <p className="text-sm text-muted-foreground">
                    <T>Add a Claude or Codex provider to host the orchestrator.</T>
                  </p>
                )}
                <p className="text-xs text-muted-foreground">
                  <T>
                    Only Claude and Codex can host it. The threads it starts can use any provider.
                  </T>
                </p>
              </div>
              <div className="flex flex-col gap-2">
                <Label htmlFor={`${id}-mode`}>
                  <T>Permissions</T>
                </Label>
                <Select
                  value={runtimeMode}
                  onValueChange={(value) => {
                    if (value) setRuntimeMode(value);
                  }}
                >
                  <SelectTrigger
                    id={`${id}-mode`}
                    size="sm"
                    aria-label={gt`Orchestrator permissions`}
                  >
                    <ModeIcon className="size-3.5 shrink-0 text-muted-foreground" />
                    <SelectValue>{m(runtimeModeConfig[runtimeMode].label)}</SelectValue>
                  </SelectTrigger>
                  <SelectPopup alignItemWithTrigger={false}>
                    {runtimeModeOptions.map((mode) => {
                      const Icon = runtimeModeConfig[mode].icon;
                      return (
                        <SelectItem key={mode} value={mode}>
                          <span className="inline-flex items-center gap-1.5">
                            <Icon className="size-3.5 shrink-0 text-muted-foreground" />
                            {m(runtimeModeConfig[mode].label)}
                          </span>
                        </SelectItem>
                      );
                    })}
                  </SelectPopup>
                </Select>
                <p className="text-xs text-muted-foreground">
                  <T>
                    Full access lets it steer full-access threads and run worktree setup scripts.
                  </T>
                </p>
              </div>
              {error ? (
                <p role="alert" className="text-sm text-destructive">
                  {error}
                </p>
              ) : null}
              {!canCreate ? (
                <p className="text-sm text-muted-foreground">
                  <T>This connection is not allowed to start threads on this machine.</T>
                </p>
              ) : null}
            </div>
          </DialogPanel>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={closeOrchestratorDialog}>
              <T>Cancel</T>
            </Button>
            <Button type="submit" disabled={selection === null || !canCreate || pending}>
              <T>Create orchestrator</T>
            </Button>
          </DialogFooter>
        </form>
      </DialogPopup>
    </Dialog>
  );
}
