import { useAtomValue } from "@effect/atom-react";
import type { EnvironmentId, ModelSelection } from "@t3tools/contracts";
import { pickModelSelection } from "@t3tools/shared/model";
import { useNavigate } from "@tanstack/react-router";
import { T, useGT } from "gt-react";

import { requestConfirmDialog } from "~/confirmDialog";
import { useEnvironmentSettings, useUpdateEnvironmentSettings } from "~/hooks/useSettings";
import { getCustomModelOptionsByInstance } from "~/modelSelection";
import {
  providerInstanceEntriesFor,
  resolveDefaultProviderModelSelection,
} from "~/providerInstances";
import { EMPTY_SERVER_PROVIDERS, serverEnvironment } from "~/state/server";
import { ProviderModelPicker } from "../chat/ProviderModelPicker";
import { useOpenOrchestrator, useOrchestratorThread } from "../orchestrator/useOrchestrator";
import { Button } from "../ui/button";
import { useSearchableSetting } from "./settingsSearch";
import {
  SETTINGS_PICKER_TRIGGER_CLASSNAME,
  SettingResetButton,
  SettingsRow,
  SettingsSection,
} from "./settingsLayout";

export function OrchestratorSettings({
  environmentId,
  environmentLabel,
}: {
  environmentId: EnvironmentId;
  /** Named when several environments are in scope, since each has its own orchestrator. */
  environmentLabel: string | null;
}) {
  const gt = useGT();
  const setting = useSearchableSetting();
  const navigate = useNavigate();
  const settings = useEnvironmentSettings(environmentId);
  const updateSettings = useUpdateEnvironmentSettings(environmentId);
  const providers =
    useAtomValue(serverEnvironment.providersValueAtom(environmentId)) ?? EMPTY_SERVER_PROVIDERS;
  const thread = useOrchestratorThread(environmentId);
  const canCreate = useAtomValue(
    serverEnvironment.ensureOrchestrator.permissionAtom(environmentId),
  );
  const openOrchestrator = useOpenOrchestrator();
  const worker = settings.orchestrator.workerModelSelection;
  const entries = providerInstanceEntriesFor(providers, settings, null);
  const shown =
    worker ?? resolveDefaultProviderModelSelection(providers, settings.defaultModelSelection);
  const setWorker = (workerModelSelection: ModelSelection | null) =>
    updateSettings({ orchestrator: { workerModelSelection } });
  const remove = async () => {
    const confirmed = await requestConfirmDialog(
      gt`Remove the orchestrator?
Its thread stays as an ordinary thread. You can create a new orchestrator at any time.`,
      { variant: "destructive" },
    );
    if (confirmed === true) updateSettings({ orchestrator: { threadId: null } });
  };

  return (
    <SettingsSection id="orchestrator" title={gt`Orchestrator`}>
      <SettingsRow
        serverScoped
        {...setting("orchestrator")}
        description={
          environmentLabel === null
            ? gt`One conversation that rolls over by itself and keeps its memory. It starts, steers and summarizes threads in any project.`
            : gt`One conversation on ${{ environment: environmentLabel }} that rolls over by itself and keeps its memory. It starts, steers and summarizes threads in any project.`
        }
        status={thread === null ? gt`None yet.` : null}
        control={
          thread === null ? (
            <Button
              size="sm"
              variant="outline"
              disabled={!canCreate}
              onClick={() => openOrchestrator(environmentId, null)}
            >
              <T>Create orchestrator</T>
            </Button>
          ) : (
            <div className="flex flex-wrap items-center justify-end gap-1.5">
              <Button
                size="sm"
                variant="outline"
                onClick={() => openOrchestrator(environmentId, thread)}
              >
                <T context="verb, opens the orchestrator thread">Open</T>
              </Button>
              <Button size="sm" variant="destructive-outline" onClick={() => void remove()}>
                <T context="verb, stops using a thread as the orchestrator">Remove</T>
              </Button>
            </div>
          )
        }
      />
      <SettingsRow
        serverScoped
        id="orchestrator-worker-model"
        title={gt`Worker model`}
        description={gt`For threads the orchestrator starts without naming a model. Unset, each project's default model applies.`}
        resetAction={
          worker !== null ? (
            <SettingResetButton
              ariaLabel={gt`Clear the orchestrator's worker model`}
              onClick={() => setWorker(null)}
            />
          ) : null
        }
        control={
          shown ? (
            <ProviderModelPicker
              environmentId={environmentId}
              activeInstanceId={shown.instanceId}
              model={shown.model}
              lockedProvider={null}
              instanceEntries={entries}
              modelOptionsByInstance={getCustomModelOptionsByInstance(
                settings,
                providers,
                shown.instanceId,
                shown.model,
              )}
              triggerClassName={SETTINGS_PICKER_TRIGGER_CLASSNAME}
              triggerAriaLabel={gt`Worker model`}
              {...(worker === null ? { triggerLabel: gt`Project default` } : {})}
              onOpenProviderSetup={(instanceId) => {
                void navigate({
                  to: "/settings/providers",
                  search: { environmentId, instanceId },
                });
              }}
              onInstanceModelChange={(instanceId, model) =>
                setWorker(pickModelSelection(worker, instanceId, model))
              }
            />
          ) : (
            <span className="text-sm text-muted-foreground">
              <T>No providers available</T>
            </span>
          )
        }
      />
    </SettingsSection>
  );
}
