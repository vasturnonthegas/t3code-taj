# t3-contracts

Rust JSON bodies for all 274 methods registered in `WsRpcGroup` (240 unary, 34 streaming). Use e.g. `server_probe::Payload`, `server_probe::Success`, or `server_probe::Error`. `METHODS` lists the exact server tag, Rust paths to all three aliases, and whether success is a **stream item**. A slot alias is the stable API; nested representation types can be shared between methods.

## Regenerate and verify

From the repo root, with the pinned JS dependencies installed (`vp i`) and the desktop Rust toolchain on PATH:

```sh
vp run --filter @t3tools/gpui-contracts-codegen regenerate && git diff --exit-code -- apps/desktop-gpui/crates/t3-contracts && cargo test --locked --manifest-path apps/desktop-gpui/Cargo.toml -p t3-contracts -- --nocapture
```

The inputs are the runtime RPC group and the contracts' **encoded** schemas, not TypeScript declarations. The JS stage applies the same `Schema.toCodecJson` as the server, projects with `Schema.toEncoded`, and exports a draft-07 document. Every `method.slot` is a property in `schema/wire.json`; `definitions` is shared across roots. Strict excess-property export retains the actual **value type** even when a record key's JS regex cannot be represented as `patternProperties` (e.g. terminal environment strings). JSON Schema is not authoritative for Effect refinements.

Cargo needs neither Node nor a running server. `build.rs` interns equivalent shapes, uses typify for Rust structs and enums, and emits types, aliases and test dispatch into `OUT_DIR`. The cost of compiling typify is paid on a cold build; ordinary client builds reuse Cargo's cached output, and no second generated source tree has to be checked in. JSON Schema references stay references, with indirection on recursive back edges.

## Conformance

`golden/bodies.json` contains three independently encoded samples for every slot (2,466 RPC bodies), plus codec probes. The pinned Effect 4.2 exposes its own `effect/Arbitrary` schema derivation and seeded runner, not the older fast-check adapter. Sampling uses per-slot seeds and bounded sizes; defaults, class instances, `Option`, and date/time values go through the real encoder. The settings-patch corpus selects all three presence states from a seeded batch.

No positive goldens are hand-written. Four field-level sampling overrides generate URLs from string templates where the arbitrary cannot construct the original regex: `server.checkOtlpEndpoint.payload.url`, `assets.createUrl.success.relativeUrl`, `attachments.createUploadUrl.success.relativeUrl`, and `mcpGateway.signIn.start.success.authorizationUrl`. Other fields still come from the derived arbitrary, and all four go through the original codec. JS can generate unpaired UTF-16 surrogates that Rust `String` cannot hold. Such candidates are made Unicode-scalar, decoded, and encoded again before inclusion; this suite does **not** claim lone-surrogate interoperability.

The L2 test deserializes and reserializes every body, compares JSON values (not key order), and rejects missing slots, missing methods, or orphan samples. It also mutates a single discriminant of a positive control for each distinct closed tagged union, including nested families. An open compatibility union with an unconstrained branch intentionally accepts unknown variants; its closed known family is tested separately.

- An omitted optional field is `None`; for nullable fields, explicit JSON `null` is `Some(None)`, and a value is `Some(Some(value))`. Required nullable fields serialize as null, not omission. Empty array/map values are not omitted.
- An empty Effect struct exports `not: {type: null}`. `NonNullJson` accepts `{}` without incorrectly accepting `null` or narrowing the schema to objects.
- `IsoDateTime` is a plain string; `DateTime` codecs can encode an ISO string and `Option` can encode a tagged object. These are **wire** types, not reimplemented domain types. Big integers stay decimal text, and bytes stay base64 text. The bigint and byte probes are supplementary because no current WS slot declares those types directly.
- Serde checks wire shapes and string discriminants, not every Effect validation rule (e.g. JS regexes, lengths, numeric bounds and literal numeric subsets). Middleware failures, transport envelopes, defects outside declared errors, and live socket behavior are outside L2.

## Untyped positions

Exactly eight entire slots are `serde_json::Value`. Their **encoded input** is an unconstrained parsed-JSON declaration: the concrete domain type is only available _after_ the custom decoder runs. Inferring it from goldens would incorrectly exclude opt-in compact forms.

| Slot                                             | Why                                                        |
| ------------------------------------------------ | ---------------------------------------------------------- |
| `orchestration.getArchivedShellSnapshot.success` | Compact shell snapshot/ID table envelope.                  |
| `orchestration.getOlderSettledThreads.success`   | Compact shell rows/ID table envelope.                      |
| `orchestration.getThreadFamily.success`          | Compact shell family/ID table envelope.                    |
| `orchestration.subscribeShell.success`           | Compact shell stream item envelope.                        |
| `orchestration.subscribeThread.success`          | Optional record ID table on thread stream items.           |
| `peerLinks.subscribeThread.success`              | Same record ID table codec as the thread stream.           |
| `peerLinks.threadHistoryPage.success`            | Optional record ID table on thread history pages.          |
| `server.updateSettings.success`                  | Full or sparse settings envelope via `ParsedJsonSettings`. |

The inventory below includes nested `Value`s as well. A position starts at a slot or shared `#definition`; `[]` means array item, `.*` map value, and `|n` union branch. These positions are derived from unconstrained JSON in the encoded document, not fallbacks for failed code generation.

<!-- generated Value inventory -->

<details>
<summary>All positions, grouped by reason</summary>

**Array without a constrained item schema:**

- `#McpAppCallToolResult.content[]`
- `#McpAppReadResourceResult.contents[]`
- `#McpAppUpdateModelContextInput.content|0[]`
- `#OrchestrationMessageContext.records[]`
- `#ServerSettings.hiddenThreadTags|0[]`

**Empty struct: unrestricted array elements or object values:**

- `#AgentSessionScanInput`
- `#ProjectCloneSubscribeInput`
- `#ScheduledTaskListInput`
- `#WorkflowDefinitionGetInput`
- `cloud.getRelayClientStatus.payload`
- `cloud.installRelayClient.payload`
- `issueTrackers.list.payload`
- `mcpGateway.serverIcons.payload`
- `mcpGateway.servers.payload`
- `peerLinks.list.payload`
- `peerLinks.names.payload`
- `projects.ensureScratch.payload`
- `pullRequests.subscribeLinkedThreadRefreshes.payload`
- `server.discoverSourceControl.payload`
- `server.getConfig.payload`
- `server.getDatabaseStorage.payload`
- `server.getHostResources.payload`
- `server.getProcessDiagnostics.payload`
- `server.getSettings.payload`
- `server.getStorageCleanupReport.payload`
- `server.getTraceDiagnostics.payload`
- `server.probe.payload`
- `server.reclaimDatabaseSpace.payload`
- `server.refreshUsageRates.payload`
- `server.retryResourceTelemetry.payload`
- `server.runStorageCleanup.payload`
- `subscribeAuthAccess.payload`
- `subscribeDeviceState.payload`
- `subscribePreviewEvents.payload`
- `subscribeResourceTelemetry.payload`
- `subscribeServerLifecycle.payload`
- `subscribeTerminalMetadata.payload`
- `threadHandoff.adopt.success`
- `threadHandoff.cancel.success`
- `tools.agentMcpServers.payload`

**Open union alternative:**

- `#AgentToolsListError.cause|0`
- `#AuthClientSession.permissions[]|1`
- `#AuthPairingLink.permissions[]|1`
- `#DeviceHostUnavailableError.cause|0`
- `#DisabledSkills[]|1`
- `#FilesystemBrowseError.cause|0`
- `#GitCommandError.cause|0`
- `#GitManagerError.cause|0`
- `#IssueOperationError.cause|0`
- `#IssueTrackerConnectionError.cause|0`
- `#IssueUnavailableError.cause|0`
- `#KeybindingsConfigError.cause|0`
- `#McpAppCallToolResult._meta|0`
- `#McpAppCallToolResult.structuredContent|0`
- `#McpAppRequestError.cause|0`
- `#McpAppToolInfo.tool|0`
- `#ModelCapabilityProfiles.*[]|2`
- `#ModelSelection.instanceId|0`
- `#ModelSelection.provider|0`
- `#OrchestrationDispatchCommandError.cause|0`
- `#OrchestrationGetFullThreadDiffError.cause|0`
- `#OrchestrationGetTurnDiffError.cause|0`
- `#OrchestrationGetWorkflowScriptError.cause|0`
- `#OrchestrationSearchThreadsError.cause|0`
- `#OrchestrationV2CommandOutputError.cause|0`
- `#OrchestrationV2DispatchCommandError.cause|0`
- `#OrchestrationV2ForceStopThreadError.cause|0`
- `#OrchestrationV2GetNativeChildWorkError.cause|0`
- `#OrchestrationV2GetShellSnapshotError.cause|0`
- `#OrchestrationV2GetThreadProjectionError.cause|0`
- `#OrchestrationV2ProviderThread.nativeMetadata|0.modelSelection|0.instanceId|0`
- `#OrchestrationV2ProviderThread.nativeMetadata|0.modelSelection|0.provider|0`
- `#OrchestrationV2StopWorkflowError.cause|0`
- `#OrchestrationV2ThreadLaunchError.cause|0`
- `#PersistChatAttachmentsError.cause|0`
- `#PreviewStopLocalServerError.cause|0`
- `#ProjectListEntriesError.cause|0`
- `#ProjectMutationError.cause|0`
- `#ProjectReadFileError.cause|0`
- `#ProjectSearchContentsError.cause|0`
- `#ProjectSearchEntriesError.cause|0`
- `#ProjectWriteFileError.cause|0`
- `#ProviderAuthState.methods[]|1`
- `#ProviderRuntimeModeLimitsResult.limits[]|1`
- `#ProviderSetupError.cause|0`
- `#ProviderUploadFeedbackError.cause|0`
- `#PullRequestCapabilities.actions[]|1`
- `#PullRequestCapabilities.mergeMethods[]|1`
- `#PullRequestCapabilities.referenceSigils|0[]|1`
- `#PullRequestCapabilities.updateMethods|0[]|1`
- `#PullRequestOperationError.cause|0`
- `#PullRequestProviderSummary.actions|0[]|1`
- `#PullRequestReviewCapabilities.verdicts[]|1`
- `#PullRequestUnavailableError.cause|0`
- `#PullRequestViewerPermissions.actions[]|1`
- `#PullRequestViewerPermissions.updateMethods|0[]|1`
- `#PullRequestViewerPermissions.verdicts[]|1`
- `#ScheduledTaskError.cause|0`
- `#ScheduledTaskListResult.tasks[]|0.modelSelection.instanceId|0`
- `#ScheduledTaskListResult.tasks[]|0.modelSelection.provider|0`
- `#ScheduledTaskListResult.tasks[]|1`
- `#ServerConfigCheckStampsUpdatedPayload.providers[]|1`
- `#ServerConfigCheckStampsUpdatedPayload.usageLimitSources[]|0.accounts[]|1`
- `#ServerConfigCheckStampsUpdatedPayload.usageLimitSources[]|1`
- `#ServerConfigDiscoveryUpdatedPayload.availableEditors[]|1`
- `#ServerConfigDiscoveryUpdatedPayload.directEndpoints[]|1`
- `#ServerConfigDiscoveryUpdatedPayload.remoteOpenTargets[]|1`
- `#ServerConfigProviderStatusDeltasPayload.providers[]|0.supportedRuntimeModes|0[]|1`
- `#ServerConfigProviderStatusDeltasPayload.providers[]|0.usageLimits|0.resetCredits|0.options|0[]|1`
- `#ServerConfigProviderStatusDeltasPayload.providers[]|0.usageLimits|0.windows[]|1`
- `#ServerConfigProviderStatusDeltasPayload.providers[]|1`
- `#ServerPrepareTriageError.cause|0`
- `#ServerProviderUpdateError.cause|0`
- `#ServerProviders[]|0.supportedRuntimeModes|0[]|1`
- `#ServerProviders[]|0.usageLimits|0.resetCredits|0.options|0[]|1`
- `#ServerProviders[]|0.usageLimits|0.windows[]|1`
- `#ServerProviders[]|1`
- `#ServerSelfUpdateError.cause|0`
- `#ServerSettings.defaultModelSelection|0.instanceId|0`
- `#ServerSettings.defaultModelSelection|0.provider|0`
- `#ServerSettings.disabledSkills|0[]|1`
- `#ServerSettings.environmentIcon|0`
- `#ServerSettings.fallbackModelSelection|0.instanceId|0`
- `#ServerSettings.fallbackModelSelection|0.provider|0`
- `#ServerSettings.projectSettingsOverrides|0.*.defaultModelSelection|0.instanceId|0`
- `#ServerSettings.projectSettingsOverrides|0.*.defaultModelSelection|0.provider|0`
- `#ServerSettings.projectSettingsOverrides|0.*.reviewGuideModelSelection|0.instanceId|0`
- `#ServerSettings.projectSettingsOverrides|0.*.reviewGuideModelSelection|0.provider|0`
- `#ServerSettings.projectSettingsOverrides|0.*.sourceControlWriterModelSelection|0.instanceId|0`
- `#ServerSettings.projectSettingsOverrides|0.*.sourceControlWriterModelSelection|0.provider|0`
- `#ServerSettings.projectSettingsOverrides|0.*.textGenerationModelSelection.instanceId|0`
- `#ServerSettings.projectSettingsOverrides|0.*.textGenerationModelSelection.provider|0`
- `#ServerSettings.reviewGuideModelSelection|0.instanceId|0`
- `#ServerSettings.reviewGuideModelSelection|0.provider|0`
- `#ServerSettings.sourceControlWriterModelSelection|0.instanceId|0`
- `#ServerSettings.sourceControlWriterModelSelection|0.provider|0`
- `#ServerSettings.speechPostProcessingModelSelection|0.instanceId|0`
- `#ServerSettings.speechPostProcessingModelSelection|0.provider|0`
- `#ServerSettings.textGenerationModelSelection|0.instanceId|0`
- `#ServerSettings.textGenerationModelSelection|0.provider|0`
- `#ServerSettings.worktreeSubmodules|0`
- `#ServerSettingsError.cause|0`
- `#SourceControlProviderError.cause|0`
- `#SourceControlRepositoryError.cause|0`
- `#SourceControlSignInError.cause|0`
- `#TaskFolderError.cause|0`
- `#TerminalHistoryError.cause|0`
- `#TextGenerationError.cause|0`
- `#UsageLimitSourceSnapshots[]|0.accounts[]|0.usageLimits.resetCredits|0.options|0[]|1`
- `#UsageLimitSourceSnapshots[]|0.accounts[]|0.usageLimits.windows[]|1`
- `#UsageLimitSourceSnapshots[]|0.accounts[]|1`
- `#UsageLimitSourceSnapshots[]|0.quotaAccounts|0[]|1`
- `#UsageLimitSourceSnapshots[]|1`
- `#UsageReadError.cause|0`
- `#UsageSummary.accessRequests|0[]|1`
- `#UsageSummary.buckets[]|1`
- `#UsageSummary.sources[]|1`
- `#VcsRepositoryDetectionError.cause|0`
- `#WorkflowRun.result|0`
- `#WorkflowStep.result|0`
- `orchestration.getThreadProjection.success.turnItems[]|26.output|0`
- `orchestration.getThreadProjection.success.visibleTurnItems[].item|26.output|0`
- `orchestration.getTurnItem.success.item|26.output|0`
- `orchestration.launchThread.success.projection.turnItems[]|26.output|0`
- `orchestration.launchThread.success.projection.visibleTurnItems[].item|26.output|0`
- `peerLinks.threadItem.success.item|26.output|0`
- `server.getConfig.success.availableEditors[]|1`
- `server.getConfig.success.directEndpoints[]|1`
- `server.getConfig.success.issues[]|2`
- `server.getConfig.success.keybindings[]|1`
- `server.getConfig.success.remoteOpenTargets[]|1`
- `server.removeKeybinding.success.issues[]|2`
- `server.removeKeybinding.success.keybindings[]|1`
- `server.upsertKeybinding.success.issues[]|2`
- `server.upsertKeybinding.success.keybindings[]|1`
- `subscribeServerConfig.success|0.config.availableEditors[]|1`
- `subscribeServerConfig.success|0.config.directEndpoints[]|1`
- `subscribeServerConfig.success|0.config.issues[]|2`
- `subscribeServerConfig.success|0.config.keybindings[]|1`
- `subscribeServerConfig.success|0.config.remoteOpenTargets[]|1`
- `subscribeServerConfig.success|1.config.availableEditors[]|1`
- `subscribeServerConfig.success|1.config.directEndpoints[]|1`
- `subscribeServerConfig.success|1.config.issues[]|2`
- `subscribeServerConfig.success|1.config.keybindings[]|1`
- `subscribeServerConfig.success|1.config.remoteOpenTargets[]|1`
- `subscribeServerConfig.success|2.payload.issues[]|2`
- `subscribeServerConfig.success|2.payload.keybindings[]|1`

**Record without a constrained value schema:**

- `#DeviceActionInput|13.payload|1.*`
- `#McpAppCallToolInput.arguments.*`
- `#McpAppUpdateModelContextInput.structuredContent|0.*`
- `#OrchestrationV2ProviderThread.nativeMetadata|0.modelSelection|0.options|1.*`
- `#OrchestrationV2Run.outputSchema|0.*`
- `#ProviderOptionSelections|1.*`
- `#ProviderUserInputAnswers.*`
- `#ScheduledTaskListResult.tasks[]|0.modelSelection.options|1.*`
- `#ServerSettings.defaultModelSelection|0.options|1.*`
- `#ServerSettings.fallbackModelSelection|0.options|1.*`
- `#ServerSettings.projectSettingsOverrides|0.*.defaultModelSelection|0.options|1.*`
- `#ServerSettings.projectSettingsOverrides|0.*.reviewGuideModelSelection|0.options|1.*`
- `#ServerSettings.projectSettingsOverrides|0.*.sourceControlWriterModelSelection|0.options|1.*`
- `#ServerSettings.projectSettingsOverrides|0.*.textGenerationModelSelection.options|1.*`
- `#ServerSettings.reviewGuideModelSelection|0.options|1.*`
- `#ServerSettings.sourceControlWriterModelSelection|0.options|1.*`
- `#ServerSettings.speechPostProcessingModelSelection|0.options|1.*`
- `#ServerSettings.textGenerationModelSelection|0.options|1.*`
- `#SourceControlHostSettings.*`
- `#SparseServerSettings.*`
- `orchestration.dispatchCommand.payload|1.initialMessage|0.outputSchema|0.*`
- `orchestration.dispatchCommand.payload|35.outputSchema|0.*`

**Unconstrained encoded JSON:**

- `#AcpRegistryOperationError.cause`
- `#AgentFeedbackRequestError.cause`
- `#AgentSessionScanError.cause`
- `#AssetProjectFaviconInspectionError.cause`
- `#AssetProjectFaviconResolutionError.cause`
- `#AssetSigningKeyLoadError.cause`
- `#AssetWorkspaceAssetInspectionError.cause`
- `#AssetWorkspaceContextResolutionError.cause`
- `#AssetWorkspacePathValidationError.cause`
- `#AssetWorkspaceResolutionError.cause`
- `#AssetWorkspaceRootNormalizationError.cause`
- `#AttachmentUploadSigningKeyError.cause`
- `#ClientServerSettingsPatch.projectSettingsOverrides.*|0.*`
- `#ClientServerSettingsPatch.projectSettingsOverrides.*|0.disabledSkills`
- `#ClientServerSettingsPatch.projectSettingsOverrides.*|0.mcpServers`
- `#ClientServerSettingsPatch.projectSettingsOverrides.*|0.worktreeSubmodules`
- `#ClientServerSettingsPatch.secretProviders.*|0.config`
- `#DeviceBootError.cause`
- `#DeviceOperationError.cause`
- `#ExecutionEnvironmentCapabilities.serverInstallation`
- `#ExecutionEnvironmentPlatform.machine`
- `#ExternalLauncherBrowserSpawnError.cause`
- `#ExternalLauncherEditorSpawnError.cause`
- `#GitCommandError.reason`
- `#GitPullRequestMaterializationError.cause`
- `#ModelSelection.model`
- `#OrchestrationV2ProviderThread.nativeMetadata|0.modelSelection|0.model`
- `#OrchestrationV2RunOutput.value`
- `#OrchestrationV2SearchThreadError.cause`
- `#PeerLinkError.cause`
- `#PeerLinkRequestError.cause`
- `#PeerLinkThreadReadError.cause`
- `#PreviewClearProfileError.cause`
- `#PreviewInvalidUrlError.cause`
- `#ProviderAuthState.credentialOwner`
- `#ProviderAuthState.interaction`
- `#ProviderInstanceConfig.config`
- `#ScheduledTaskListResult.tasks[]|0.modelSelection.model`
- `#SecretRequestError.cause`
- `#ServerSettings.defaultModelSelection|0.model`
- `#ServerSettings.defaultThreadEnvMode`
- `#ServerSettings.fallbackModelSelection|0.model`
- `#ServerSettings.projectSettingsOverrides|0.*.*`
- `#ServerSettings.projectSettingsOverrides|0.*.defaultModelSelection|0.model`
- `#ServerSettings.projectSettingsOverrides|0.*.disabledSkills`
- `#ServerSettings.projectSettingsOverrides|0.*.mcpServers`
- `#ServerSettings.projectSettingsOverrides|0.*.reviewGuideModelSelection|0.model`
- `#ServerSettings.projectSettingsOverrides|0.*.sourceControlWriterModelSelection|0.model`
- `#ServerSettings.projectSettingsOverrides|0.*.textGenerationModelSelection.model`
- `#ServerSettings.projectSettingsOverrides|0.*.worktreeSubmodules`
- `#ServerSettings.providerInstances|0.*.config`
- `#ServerSettings.reviewGuideModelSelection|0.model`
- `#ServerSettings.secretProviders|0.*.config`
- `#ServerSettings.sourceControlWriterModelSelection|0.model`
- `#ServerSettings.speechPostProcessingModelSelection|0.model`
- `#ServerSettings.textGenerationModelSelection|0.model`
- `#ServerSettings.usageModelFilter`
- `#TerminalCwdStatError.cause`
- `#TerminalProviderEnvironmentError.cause`
- `#TerminalResizeError.cause`
- `#TerminalWriteError.cause`
- `#ThreadHandoffError.cause`
- `#VcsCheckpointStorageError.cause`
- `#VcsProcessOutputReadError.cause`
- `#VcsProcessSpawnError.cause`
- `#VcsProcessStdinWriteError.cause`
- `#WorkflowQuestion.request`
- `#WorkflowRunReference.address`
- `#WorkflowRunSubject.address`
- `orchestration.getArchivedShellSnapshot.success`
- `orchestration.getOlderSettledThreads.success`
- `orchestration.getThreadFamily.success`
- `orchestration.getThreadProjection.success.turnItems[]|26.input`
- `orchestration.getThreadProjection.success.visibleTurnItems[].item|26.input`
- `orchestration.getTurnItem.success.item|26.input`
- `orchestration.launchThread.success.projection.turnItems[]|26.input`
- `orchestration.launchThread.success.projection.visibleTurnItems[].item|26.input`
- `orchestration.subscribeShell.success`
- `orchestration.subscribeThread.success`
- `peerLinks.subscribeThread.success`
- `peerLinks.threadHistoryPage.success`
- `peerLinks.threadItem.success.item|26.input`
- `server.updateSettings.success`

</details>
