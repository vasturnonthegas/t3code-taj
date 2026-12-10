# T3 Code Electron → GPUI Desktop Feature Parity Matrix

Exhaustive source-enumerated parity matrix gating Phases 1–4 of the native Rust GPUI desktop app (`apps/desktop-gpui`) against the Electron desktop app (`apps/desktop` + `apps/web`).
Machine-readable twin: `apps/desktop-gpui/docs/parity-matrix.csv` (identical rows and columns).

## Summary Counts

**Total items:** **455**

### By Kind

| Kind | Count | Notes |
| --- | ---: | --- |
| `route` | 48 | Every route file in `apps/web/src/routes/*.tsx` (1 settings layout + 28 settings child routes + 19 app/auth/chat routes) |
| `command` | 87 | Every command-palette action, submenu, thread action, browse row, and dynamic search target (`CommandPalette*.tsx` + `threadActionMenu.logic.ts`) |
| `keybinding` | 95 | Every default keybinding rule in `DEFAULT_KEYBINDINGS` (77 explicit chords + 9 `thread.jump.1..9` + 9 `modelPicker.jump.1..9`) |
| `bridge` | 152 | Every leaf member of `desktopBridge` in `apps/desktop/src/preload.ts` (expanded from all 92 top-level `desktopBridge` keys across 5 nested namespaces) |
| `feature` | 73 | Major chat-view and desktop native capabilities not covered 1:1 by routes, palette commands, default keybindings, or `desktopBridge` leaves |
| **Total** | **455** | |

### By Priority

| Priority | Count | Rule |
| --- | ---: | --- |
| `must` | 221 | Reachable from the chat view or open command palette in under two user actions (0–1 actions) |
| `should` | 213 | Everything else required for v1 parity (2+ actions or background/settings/lifecycle surfaces) |
| `drop` | 21 | Pre-decided ADRs only: 9 exotic file previews (`ADR: open externally`) + 12 voice items (`ADR: deferred past v1`) |
| **Total** | **455** | |

### By Owning Phase

| Owning Phase | Count | Scope |
| --- | ---: | --- |
| `1` | 16 | Read-only thread/project list views, root/chat route shells, and read-only conversation timeline rendering |
| `2` | 127 | Composer, send/queue/steer, streaming, Markdown/code/diff, approvals/questions, model picker, interrupts, checkpoints, keybindings, command palette |
| `3` | 202 | Settings, projects/worktrees, PRs/issues, usage, workflows, scheduled tasks, archived threads, terminal, browser & file previews, i18n (plus pre-decided preview/voice drops) |
| `4` | 110 | `desktopBridge` and native OS integrations (auto-update, deep links, notifications, menus/window state, secrets/passkeys, SSH, WSL, browser cookie import, SnapShots, permissions) |
| **Total** | **455** | |

## Source Enumeration Commands

Run from the repository root to re-verify each kind against source and against `parity-matrix.csv`:

```sh
# 1. Web routes -> 48 (including _chat.settings.tsx + 28 _chat.settings.*.tsx files)
rg -n 'export const Route = create(File|Root)Route' apps/web/src/routes/ | sort | wc -l
find apps/web/src/routes -name '_chat.settings.*.tsx' | wc -l

# 2. Command-palette commands -> inspect all palette item constructors + surfaced threadActionMenu IDs
rg -n 'value:\s*["`]|value:\s*(NEW_THREAD_NO_PROJECT_VALUE|newProjectPublishToggleValue)|valuePrefix:' apps/web/src/components/CommandPalette*.tsx
rg -n '\bid:\s*["`]' apps/web/src/components/threadActionMenu.logic.ts

# 3. Default keybindings -> 95 (77 explicit rules in DEFAULT_KEYBINDINGS + 9 thread.jump + 9 modelPicker.jump)
echo $(( $(sed -n '/^export const DEFAULT_KEYBINDINGS/,/^];/p' packages/shared/src/keybindings.ts | rg -c '^\s*(\{\s*)?key:\s*"') + $(rg -c '^\s*"(thread|modelPicker)\.jump\.[1-9]"' packages/contracts/src/keybindings.ts) ))

# 4. desktopBridge members in apps/desktop/src/preload.ts -> 92 top-level properties expanding to 152 leaf members
rg -c '^  [a-zA-Z0-9_]+:' apps/desktop/src/preload.ts
sed -n '/exposeInMainWorld("desktopBridge"/,$p' apps/desktop/src/preload.ts | rg -c '^  (    |  )?[a-zA-Z0-9_]+:(?: [^{]|$)'

# 5. Recount parity-matrix.csv rows by kind, priority, and owning phase
awk -F',' 'NR>1 {print $2}' apps/desktop-gpui/docs/parity-matrix.csv | sort | uniq -c
python3 -c 'import csv,collections; rows=list(csv.DictReader(open("apps/desktop-gpui/docs/parity-matrix.csv"))); print("total:",len(rows),"kind:",dict(collections.Counter(r["kind"] for r in rows)),"priority:",dict(collections.Counter(r["priority"] for r in rows)),"phase:",dict(collections.Counter(r["owning phase"] for r in rows)))'
```

## Parity Matrix

| id | kind | name | source | description | priority | owning phase | notes |
| --- | --- | --- | --- | --- | --- | :---: | --- |
| R-001 | route | /__root | apps/web/src/routes/__root.tsx:70 | Root shell layout mounting sidebar, command palette, dialogs, and desktop coordinators | must | 1 | Always active root layout |
| R-002 | route | /_chat/$environmentId/$threadId | apps/web/src/routes/_chat.$environmentId.$threadId.tsx:4 | Server-backed thread conversation route rendered inside ChatView | must | 1 | Primary thread view (1 click in sidebar); interactive controls land in P2 |
| R-003 | route | /_chat/draft/$draftId | apps/web/src/routes/_chat.draft.$draftId.tsx:4 | Local unsent draft thread composer route before server thread creation | must | 2 | Opened by New Thread button or shortcut |
| R-004 | route | /_chat/ | apps/web/src/routes/_chat.index.tsx:124 | Default chat index showing empty/no-project hero or redirecting to active thread | must | 1 | Default landing view in chat |
| R-005 | route | /_chat/issues | apps/web/src/routes/_chat.issues.tsx:6 | Project issue tracker inbox and detail page across connected repositories | must | 3 | 1 action from sidebar or command palette |
| R-006 | route | /_chat/linked/$viaEnvironmentId/$linkedEnvironmentId/$linkedThreadId | apps/web/src/routes/_chat.linked.$viaEnvironmentId.$linkedEnvironmentId.$linkedThreadId.tsx:12 | Read-only or auto-connecting view of a thread on a peer-linked environment | should | 1 | Peer-linked machine thread viewer |
| R-007 | route | /_chat/new | apps/web/src/routes/_chat.new.tsx:32 | Deep-link route parsing prompt query links into a prefilled new thread | should | 2 | External prompt-link entry point |
| R-008 | route | /_chat/pull-requests | apps/web/src/routes/_chat.pull-requests.tsx:43 | Pull request inbox, filters, review tabs, and merge management page | must | 3 | 1 action from sidebar or command palette |
| R-009 | route | /_chat/settings/about | apps/web/src/routes/_chat.settings.about.tsx:4 | App version, update channel controls, release notes, and runtime architecture panel | should | 3 | Settings sub-route (2 actions from chat) |
| R-010 | route | /_chat/settings/access | apps/web/src/routes/_chat.settings.access.tsx:8 | Server exposure, LAN/Tailscale pairing links, and authorized client access settings | should | 3 | Settings sub-route |
| R-011 | route | /_chat/settings/appearance | apps/web/src/routes/_chat.settings.appearance.tsx:9 | Theme selection, light/dark appearance mode, fonts, and UI density settings | should | 3 | Settings sub-route |
| R-012 | route | /_chat/settings/archived | apps/web/src/routes/_chat.settings.archived.tsx:5 | Archived threads list with search, unarchive restore, and permanent deletion | should | 3 | Settings sub-route for archived threads |
| R-013 | route | /_chat/settings/beta | apps/web/src/routes/_chat.settings.beta.tsx:4 | Legacy beta settings route redirecting old links to /settings/labs | should | 3 | Compatibility redirect route |
| R-014 | route | /_chat/settings/browser | apps/web/src/routes/_chat.settings.browser.tsx:4 | In-app browser profiles, cookie import, cache clearing, and preview preferences | should | 3 | Settings sub-route |
| R-015 | route | /_chat/settings/chat | apps/web/src/routes/_chat.settings.chat.tsx:4 | Composer send shortcut, streaming, markdown, and chat timeline behavior settings | should | 3 | Settings sub-route |
| R-016 | route | /_chat/settings/connections | apps/web/src/routes/_chat.settings.connections.tsx:8 | Connected local, SSH, WSL, and remote environments management panel | should | 3 | Settings sub-route |
| R-017 | route | /_chat/settings/devices | apps/web/src/routes/_chat.settings.devices.tsx:4 | iOS Simulator, Android Emulator, Simlock, and EAS device host settings | should | 3 | Settings sub-route |
| R-018 | route | /_chat/settings/diagnostics | apps/web/src/routes/_chat.settings.diagnostics.tsx:5 | Connection health, resource telemetry, logs, and OpenTelemetry export diagnostics | should | 3 | Settings sub-route |
| R-019 | route | /_chat/settings/diffs | apps/web/src/routes/_chat.settings.diffs.tsx:4 | Unified/split diff layout, word wrap, test-file hiding, and PR routing settings | should | 3 | Settings sub-route |
| R-020 | route | /_chat/settings/general | apps/web/src/routes/_chat.settings.general.tsx:9 | General preferences for language, startup, notifications, and confirm prompts | must | 3 | Default landing tab when opening Settings |
| R-021 | route | /_chat/settings/integrations | apps/web/src/routes/_chat.settings.integrations.tsx:4 | Legacy integrations settings route redirecting old links to /settings/browser | should | 3 | Compatibility redirect route |
| R-022 | route | /_chat/settings/keybindings | apps/web/src/routes/_chat.settings.keybindings.tsx:5 | Interactive keybinding recorder, conflict detector, and when-expression editor | should | 3 | Settings sub-route |
| R-023 | route | /_chat/settings/labs | apps/web/src/routes/_chat.settings.labs.tsx:4 | Experimental feature flags including pop-out windows, linked machines, and MCP gateway | should | 3 | Settings sub-route |
| R-024 | route | /_chat/settings/maintenance | apps/web/src/routes/_chat.settings.maintenance.tsx:4 | Database storage inspection, cache pruning, and workspace maintenance actions | should | 3 | Settings sub-route |
| R-025 | route | /_chat/settings/open-source-licenses | apps/web/src/routes/_chat.settings.open-source-licenses.tsx:5 | Bundled open-source package attributions and license text viewer | should | 3 | Settings sub-route |
| R-026 | route | /_chat/settings/projects | apps/web/src/routes/_chat.settings.projects.tsx:4 | Per-project icon, scripts, tracked repositories, defaults, and grouping settings | must | 3 | 1 action via Project settings in command palette |
| R-027 | route | /_chat/settings/providers | apps/web/src/routes/_chat.settings.providers.tsx:42 | Coding agent provider instances, authentication, custom models, and ACP registry setup | should | 3 | Settings sub-route |
| R-028 | route | /_chat/settings/scheduled-tasks | apps/web/src/routes/_chat.settings.scheduled-tasks.tsx:11 | Recurring cron and one-shot scheduled agent tasks configuration and run history | should | 3 | Settings sub-route |
| R-029 | route | /_chat/settings/secrets | apps/web/src/routes/_chat.settings.secrets.tsx:7 | Environment secret providers and stored secret references management panel | should | 3 | Redirects to general when secret providers disabled |
| R-030 | route | /_chat/settings/snap-shot | apps/web/src/routes/_chat.settings.snap-shot.tsx:9 | Global SnapShot screen-capture shortcut, OS permissions, and Linux compositor helpers | should | 3 | Settings sub-route; native capture runtime is P4 |
| R-031 | route | /_chat/settings/source-control | apps/web/src/routes/_chat.settings.source-control.tsx:5 | GitHub, GitLab, and issue tracker accounts, tokens, and commit/PR writing settings | should | 3 | Settings sub-route |
| R-032 | route | /_chat/settings/storage | apps/web/src/routes/_chat.settings.storage.tsx:4 | Legacy storage settings route redirecting old links to /settings/maintenance | should | 3 | Compatibility redirect route |
| R-033 | route | /_chat/settings/threads | apps/web/src/routes/_chat.settings.threads.tsx:4 | Thread auto-settlement, snooze presets, title generation instructions, and sidebar sort | should | 3 | Settings sub-route |
| R-034 | route | /_chat/settings/tools | apps/web/src/routes/_chat.settings.tools.tsx:4 | MCP servers, external app connectors, and built-in agent tool permissions | should | 3 | Settings sub-route |
| R-035 | route | /_chat/settings | apps/web/src/routes/_chat.settings.tsx:220 | Settings modal layout with scope switcher, section sidebar, and defaults reset | must | 3 | 1 action from sidebar gear, Cmd+,, or command palette |
| R-036 | route | /_chat/settings/voice | apps/web/src/routes/_chat.settings.voice.tsx:5 | Speech-to-text dictation microphone, model, and read-aloud TTS configuration panel | drop | 3 | ADR: deferred past v1 |
| R-037 | route | /_chat/settings/worktrees | apps/web/src/routes/_chat.settings.worktrees.tsx:4 | Git worktree base directory, fast checkout, and branch naming conventions | should | 3 | Settings sub-route |
| R-038 | route | /_chat | apps/web/src/routes/_chat.tsx:33 | Authenticated chat layout keeping active ThreadRouteView mounted behind modal pages | must | 1 | Core chat workspace shell |
| R-039 | route | /_chat/usage | apps/web/src/routes/_chat.usage.tsx:5 | Token, cost, and provider rate-limit analytics page across environments | must | 3 | 1 action from command palette or Mod+U |
| R-040 | route | /_chat/workflows | apps/web/src/routes/_chat.workflows.tsx:29 | Multi-step agent workflow runs, queue inbox, and workflow definitions page | must | 3 | 1 action from sidebar or command palette |
| R-041 | route | /approve-agent | apps/web/src/routes/approve-agent.tsx:7 | Hosted T3 Connect cloud device/agent approval surface | should | 3 | Hosted static app route; redirects to / on local desktop |
| R-042 | route | /connect-agent | apps/web/src/routes/connect-agent.tsx:5 | Agent connection authorization handshake page | should | 3 | Standalone auth handshake surface |
| R-043 | route | /connect | apps/web/src/routes/connect.tsx:6 | T3 Connect CLI browser authorization flow route | should | 3 | Gated by connectCliAuthRoutesEnabled() |
| R-044 | route | /guest | apps/web/src/routes/guest.tsx:5 | Scoped guest shared-thread viewer and guest message participation surface | should | 1 | Standalone guest link route |
| R-045 | route | /pair | apps/web/src/routes/pair.tsx:9 | Environment pairing token entry and hosted pairing chooser route | should | 3 | Unauthenticated pairing gate |
| R-046 | route | /projects/$projectKey | apps/web/src/routes/projects.$projectKey.tsx:3 | Project deep-link route redirecting to /settings/projects for that projectKey | must | 3 | Used by Project settings command in palette |
| R-047 | route | /threads/$environmentId/$threadId | apps/web/src/routes/threads.$environmentId.$threadId.tsx:4 | Copied thread share link route redirecting to /$environmentId/$threadId | should | 1 | Deep-link redirect to thread view |
| R-048 | route | /welcome | apps/web/src/routes/welcome.tsx:15 | First-run onboarding flow for provider sign-in and initial project import | should | 3 | Onboarding wizard route |
| C-001 | command | action:new-thread | apps/web/src/components/CommandPalette.tsx:1527 | Start a new draft thread in the current project | must | 2 | Top-level palette action; shortcut chat.newLocal |
| C-002 | command | action:new-thread-in | apps/web/src/components/CommandPalette.tsx:1553 | Open submenu to start a new thread in a chosen project | must | 2 | Top-level palette submenu |
| C-003 | command | new-thread-in:no-project | apps/web/src/components/CommandPalette.tsx:1094 | Start a scratch thread without a project from project picker submenu | should | 2 | Nested inside New thread in... submenu (2 actions) |
| C-004 | command | new-thread-in:<environmentId>:<projectId> | apps/web/src/components/CommandPaletteProjectItems.tsx:95 | Start a new thread in the selected project from submenu | should | 2 | Dynamic per-project row inside New thread in... submenu; Mod+1..9 jump |
| C-005 | command | action:new-thread-without-project | apps/web/src/components/CommandPalette.tsx:1565 | Start a new scratch thread without a project | must | 2 | Top-level palette action; shortcut chat.newWithoutProject |
| C-006 | command | action:triage | apps/web/src/components/CommandPalette.tsx:1577 | Launch an agent session to investigate and report a T3 Code issue | must | 2 | Top-level palette action when server supports triage |
| C-007 | command | find-current-thread | apps/web/src/components/CommandPalette.tsx:1589 | Open in-thread search bar for the active conversation | must | 2 | Top-level palette action; shortcut chat.find |
| C-008 | command | find-in-browser-page | apps/web/src/components/CommandPalette.tsx:1603 | Open find-on-page bar inside the active in-app browser preview | must | 3 | Top-level palette action when preview open; depends on P3 preview |
| C-009 | command | action:port-forwards | apps/web/src/components/CommandPalettePortForwardItems.tsx:202 | Open submenu managing forwarded remote loopback ports | must | 3 | Top-level palette submenu when remote environments or forwards exist |
| C-010 | command | port-forward:<environmentId>:<remotePort> | apps/web/src/components/CommandPalettePortForwardItems.tsx:95 | Open action submenu for an active forwarded localhost port | should | 3 | Dynamic submenu inside Forwarded ports |
| C-011 | command | port-forward:open | apps/web/src/components/CommandPalettePortForwardItems.tsx:108 | Open forwarded localhost port URL in the default external browser | should | 3 | Nested inside active port-forward submenu |
| C-012 | command | port-forward:copy | apps/web/src/components/CommandPalettePortForwardItems.tsx:118 | Copy forwarded localhost URL to the system clipboard | should | 3 | Nested inside active port-forward submenu |
| C-013 | command | port-forward:stop | apps/web/src/components/CommandPalettePortForwardItems.tsx:128 | Stop forwarding the selected remote environment port | should | 3 | Nested inside active port-forward submenu |
| C-014 | command | port-forward:start:<environmentId>:<port> | apps/web/src/components/CommandPalettePortForwardItems.tsx:147 | Forward a discovered thread server port or typed port number locally | should | 3 | Nested inside Forwarded ports submenu (also handles typed port at line 165) |
| C-015 | command | action:copy-prompt-link | apps/web/src/components/CommandPalette.tsx:1645 | Copy shareable deep link containing the current composer prompt | must | 2 | Top-level palette action |
| C-016 | command | action:copy-prompt-link-with-context | apps/web/src/components/CommandPalette.tsx:1656 | Copy shareable prompt deep link including repository and selected model | must | 2 | Top-level palette action when project has git remote |
| C-017 | command | action:copy-thread-reference | apps/web/src/components/CommandPalette.tsx:1669 | Copy active thread reference link or open pull request URL | must | 2 | Top-level palette action; shortcut thread.copyReference |
| C-018 | command | action:link-pull-request | apps/web/src/components/CommandPalette.tsx:1692 | Open dialog to attach a pull request to the active thread | must | 3 | Top-level palette action; depends on P3 PR linking |
| C-019 | command | action:open-thread-pull-requests | apps/web/src/components/CommandPalette.tsx:1702 | Open right panel listing pull requests and issues linked to thread | must | 3 | Top-level palette action; depends on P3 PR/issues panel |
| C-020 | command | action:share-thread-with-guest | apps/web/src/components/CommandPalette.tsx:1719 | Open guest sharing dialog to mint scoped guest thread link | must | 3 | Top-level palette action when guest sharing permitted |
| C-021 | command | action:restart-agent-session | apps/web/src/components/CommandPalette.tsx:1733 | Stop active thread provider runtime and reload skills, plugins, and MCP | must | 2 | Top-level palette action |
| C-022 | command | thread-action:new-thread-on-branch | apps/web/src/components/threadActionMenu.logic.ts:257 | Create a new thread on the active thread branch and worktree | must | 2 | Surfaced at top level via CommandPaletteThreadActions.tsx:82 |
| C-023 | command | thread-action:pin | apps/web/src/components/threadActionMenu.logic.ts:267 | Pin active thread to top of sidebar | must | 2 | Top-level palette thread action; shortcut thread.pin |
| C-024 | command | thread-action:unpin | apps/web/src/components/threadActionMenu.logic.ts:266 | Unpin active thread from top of sidebar | must | 2 | Top-level palette thread action (reverse state of pin) |
| C-025 | command | thread-action:settle | apps/web/src/components/threadActionMenu.logic.ts:278 | Mark active thread as settled to clear it from active work | must | 2 | Top-level palette thread action; shortcut thread.settle |
| C-026 | command | thread-action:unsettle | apps/web/src/components/threadActionMenu.logic.ts:274 | Un-settle active thread back into active sidebar list | must | 2 | Top-level palette thread action (reverse state of settle) |
| C-027 | command | thread-action:unsnooze | apps/web/src/components/threadActionMenu.logic.ts:284 | Wake a snoozed thread immediately | must | 2 | Top-level palette thread action (reverse state of snooze) |
| C-028 | command | thread-action:snooze | apps/web/src/components/threadActionMenu.logic.ts:286 | Open submenu to snooze active thread until a future time | must | 2 | Top-level palette thread submenu |
| C-029 | command | thread-action:snooze:<preset> | apps/web/src/components/threadActionMenu.logic.ts:292 | Snooze active thread until a configured preset time | should | 2 | Nested inside Snooze submenu; also searchable via nestedItems |
| C-030 | command | thread-action:snooze:custom | apps/web/src/components/threadActionMenu.logic.ts:297 | Open custom date and time picker to snooze active thread | should | 2 | Nested inside Snooze submenu |
| C-031 | command | thread-action:group | apps/web/src/components/threadActionMenu.logic.ts:199 | Open dialog to create a new sidebar group for active thread | must | 2 | Top-level when no groups exist, or inside Add/Move to group submenu |
| C-032 | command | thread-action:groups | apps/web/src/components/threadActionMenu.logic.ts:205 | Open submenu to add or move active thread into a group | must | 2 | Top-level palette thread submenu when groups exist |
| C-033 | command | thread-action:group:<id> | apps/web/src/components/threadActionMenu.logic.ts:211 | Assign active thread to the selected existing thread group | should | 2 | Nested inside Add/Move to group submenu |
| C-034 | command | thread-action:ungroup | apps/web/src/components/threadActionMenu.logic.ts:221 | Remove active thread from its current sidebar group | must | 2 | Top-level palette thread action when grouped (reverse state) |
| C-035 | command | thread-action:regenerate-title | apps/web/src/components/threadActionMenu.logic.ts:318 | Regenerate active thread title from conversation history | must | 2 | Top-level palette thread action; shortcut thread.regenerateTitle |
| C-036 | command | thread-action:mark-unread | apps/web/src/components/threadActionMenu.logic.ts:328 | Mark active thread latest completed run as unread | must | 2 | Top-level palette thread action |
| C-037 | command | thread-action:move-workspace | apps/web/src/components/threadActionMenu.logic.ts:336 | Open dialog to move thread workspace to another project or folder | must | 3 | Top-level palette thread action; depends on P3 projects/worktrees |
| C-038 | command | thread-action:continue-elsewhere | apps/web/src/components/threadActionMenu.logic.ts:346 | Open handoff dialog to continue thread on another linked machine | must | 3 | Top-level palette thread action; depends on P3 peer environments |
| C-039 | command | thread-action:turn-into-project | apps/web/src/components/threadActionMenu.logic.ts:368 | Promote a scratch no-project thread folder into a saved project | must | 3 | Top-level palette thread action; depends on P3 projects |
| C-040 | command | thread-action:auto-settle | apps/web/src/components/threadActionMenu.logic.ts:378 | Open submenu configuring per-thread automatic settlement behavior | must | 3 | Top-level palette thread submenu |
| C-041 | command | thread-action:auto-settle:enabled | apps/web/src/components/threadActionMenu.logic.ts:383 | Configure thread to follow environment auto-settle timer settings | should | 3 | Nested inside Auto-settle behavior submenu |
| C-042 | command | thread-action:auto-settle:disabled | apps/web/src/components/threadActionMenu.logic.ts:388 | Disable automatic settlement for the active thread | should | 3 | Nested inside Auto-settle behavior submenu |
| C-043 | command | thread-action:copy | apps/web/src/components/threadActionMenu.logic.ts:59 | Open submenu of copy actions for active thread metadata | must | 2 | Top-level palette thread submenu |
| C-044 | command | thread-action:copy-path | apps/web/src/components/threadActionMenu.logic.ts:403 | Copy active thread worktree or project directory path | should | 2 | Nested inside Copy submenu |
| C-045 | command | thread-action:copy-branch | apps/web/src/components/threadActionMenu.logic.ts:410 | Copy active thread Git branch name to clipboard | should | 2 | Nested inside Copy submenu |
| C-046 | command | thread-action:copy-thread | apps/web/src/components/threadActionMenu.logic.ts:417 | Copy formatted thread reference link to clipboard | should | 2 | Nested inside Copy submenu |
| C-047 | command | thread-action:copy-thread-id | apps/web/src/components/threadActionMenu.logic.ts:421 | Copy raw thread UUID/ID to clipboard | should | 2 | Nested inside Copy submenu |
| C-048 | command | thread-action:archive | apps/web/src/components/threadActionMenu.logic.ts:426 | Archive active thread out of sidebar into archived threads | must | 3 | Top-level palette thread action; reverse state in P3 archived settings |
| C-049 | command | thread-action:delete | apps/web/src/components/threadActionMenu.logic.ts:433 | Permanently delete active thread and its conversation history | must | 2 | Top-level destructive palette thread action |
| C-050 | command | action:open-file-picker | apps/web/src/components/CommandPalette.tsx:1770 | Switch overlay into quick workspace file picker mode | must | 2 | Top-level palette action; shortcut filePicker.toggle |
| C-051 | command | action:search-project-contents | apps/web/src/components/CommandPalette.tsx:1783 | Switch overlay into full-text project content search mode | must | 2 | Top-level palette action; shortcut projectSearch.toggle |
| C-052 | command | action:new-project | apps/web/src/components/CommandPalette.tsx:1797 | Open flow to create and initialize a new Git repository project | must | 3 | Top-level palette action; depends on P3 projects |
| C-053 | command | new-project:environment:<environmentId> | apps/web/src/components/CommandPalette.tsx:2791 | Select target environment machine when creating a new project | should | 3 | Nested inside New project flow |
| C-054 | command | new-project:publish | apps/web/src/components/CommandPalette.tsx:2838 | Toggle creating a private remote repository during new project creation | should | 3 | Nested inside New project flow |
| C-055 | command | new-project:existing | apps/web/src/components/CommandPalette.tsx:2813 | Switch from New project flow to Add existing project sources | should | 3 | Nested inside New project flow |
| C-056 | command | action:add-project | apps/web/src/components/CommandPalette.tsx:1810 | Open flow to add an existing local folder or clone a repository | must | 3 | Top-level palette action; depends on P3 projects |
| C-057 | command | action:add-project:connect-environment | apps/web/src/components/CommandPalette.tsx:1481 | Jump to connection settings when no connected machine can add projects | should | 3 | Fallback inside Add project flow |
| C-058 | command | action:add-project:environment:<environmentId> | apps/web/src/components/CommandPalette.tsx:1427 | Select target machine before choosing project folder or clone source | should | 3 | Nested inside Add project multi-environment flow |
| C-059 | command | action:add-project:<environmentId>:new | apps/web/src/components/CommandPalette.tsx:1281 | Start a new Git repository from Add project sources menu | should | 3 | Nested inside Add project sources submenu |
| C-060 | command | action:add-project:<environmentId>:local | apps/web/src/components/CommandPalette.tsx:1266 | Browse host filesystem directories to add a local project folder | should | 3 | Nested inside Add project sources submenu |
| C-061 | command | action:add-project:<environmentId>:<source> | apps/web/src/components/CommandPalette.tsx:1349 | Clone remote repository from Git URL, GitHub, or GitLab as project | should | 3 | Nested inside Add project sources submenu (with :not-ready setup state) |
| C-062 | command | browse:up | apps/web/src/components/CommandPalette.logic.ts:797 | Navigate to parent directory in command palette folder browser | should | 3 | In-palette filesystem directory browser row |
| C-063 | command | browse:<fullPath> | apps/web/src/components/CommandPalette.logic.ts:811 | Enter child directory in command palette folder browser | should | 3 | In-palette filesystem directory browser row |
| C-064 | command | action:add-project:wsl-folder | apps/web/src/components/CommandPalette.tsx:1842 | Browse WSL Linux distribution filesystem to add a project | must | 4 | Top-level on Windows with WSL enabled; depends on P4 WSL integration |
| C-065 | command | action:change-theme | apps/web/src/components/CommandPaletteThemeItems.tsx:74 | Open submenu to preview and apply built-in or custom color themes | must | 2 | Top-level palette submenu; shortcut theme.select |
| C-066 | command | theme:standard | apps/web/src/components/CommandPaletteThemeItems.tsx:86 | Reset color theme to standard default palette | should | 2 | Nested inside Change theme submenu |
| C-067 | command | theme:palette:<id> | apps/web/src/components/CommandPaletteThemeItems.tsx:86 | Apply selected built-in, custom, or environment theme palette | should | 2 | Nested inside Change theme submenu; searchable via nestedItems |
| C-068 | command | action:change-appearance | apps/web/src/components/CommandPaletteThemeItems.tsx:129 | Open submenu to switch between System, Light, and Dark appearance | must | 2 | Top-level palette submenu; shortcut appearance.cycle |
| C-069 | command | appearance:system | apps/web/src/components/CommandPaletteThemeItems.tsx:25 | Follow OS system light or dark appearance mode | should | 2 | Nested inside Change appearance submenu |
| C-070 | command | appearance:light | apps/web/src/components/CommandPaletteThemeItems.tsx:26 | Force light appearance mode | should | 2 | Nested inside Change appearance submenu |
| C-071 | command | appearance:dark | apps/web/src/components/CommandPaletteThemeItems.tsx:27 | Force dark appearance mode | should | 2 | Nested inside Change appearance submenu |
| C-072 | command | action:theme-editor | apps/web/src/components/CommandPaletteThemeItems.tsx:161 | Toggle live theme customization editor drawer | must | 3 | Top-level palette action; shortcut themeEditor.toggle |
| C-073 | command | action:pull-requests | apps/web/src/components/CommandPalette.tsx:1862 | Navigate to the Pull Requests inbox page | must | 3 | Top-level palette action |
| C-074 | command | action:issues | apps/web/src/components/CommandPalette.tsx:1894 | Navigate to the Issues inbox page | must | 3 | Top-level palette action |
| C-075 | command | action:use-in-another-app | apps/web/src/components/CommandPalette.tsx:1906 | Open MCP setup dialog to connect T3 Code from external AI apps | must | 3 | Top-level palette action |
| C-076 | command | action:workflows | apps/web/src/components/CommandPalette.tsx:1935 | Navigate to the Workflows inbox and definitions page | must | 3 | Top-level palette action |
| C-077 | command | action:usage | apps/web/src/components/CommandPalette.tsx:1947 | Navigate to the Usage cost, token, and limits page | must | 3 | Top-level palette action; shortcut usage.open |
| C-078 | command | action:workspace-focus:1 | apps/web/src/components/CommandPalette.tsx:1962 | Move keyboard focus to the next workspace area | must | 2 | Top-level palette action (direction=1); shortcut workspace.focusNext |
| C-079 | command | action:workspace-focus:-1 | apps/web/src/components/CommandPalette.tsx:1959 | Move keyboard focus to the previous workspace area | must | 2 | Top-level palette action (direction=-1); shortcut workspace.focusPrevious |
| C-080 | command | action:settings | apps/web/src/components/CommandPalette.tsx:1975 | Open the Settings modal | must | 3 | Top-level palette action |
| C-081 | command | action:project-pin | apps/web/src/components/CommandPalette.tsx:1998 | Pin or unpin the active project group in the sidebar | must | 2 | Top-level palette action with bidirectional pin/unpin state |
| C-082 | command | action:project-settings | apps/web/src/components/CommandPalette.tsx:2014 | Open Settings -> Projects scoped to the active project group | must | 3 | Top-level palette action |
| C-083 | command | thread:<environmentId>:<threadId> | apps/web/src/components/CommandPalette.logic.ts:524 | Open recent thread or thread matched by title, branch, or PR number | must | 2 | Shown in Recent Threads on open (1 action) and root query search |
| C-084 | command | thread:<environmentId>:<threadId> (message-match) | apps/web/src/components/CommandPaletteThreadItems.tsx:257 | Open thread from full-text message match and jump to matched snippet | must | 2 | In messages search results inside open palette |
| C-085 | command | thread:<environmentId>:<threadId> (linked) | apps/web/src/components/CommandPalette.logic.ts:61 | Open thread from a linked remote environment search intent | should | 3 | Used by PR/Issue linked-thread search intents |
| C-086 | command | project:<environmentId>:<projectId> | apps/web/src/components/CommandPaletteProjectItems.tsx:56 | Open latest active thread or start new draft in searched project | must | 2 | Root palette query search result with inline project pin toggle |
| C-087 | command | setting:<id> | apps/web/src/components/CommandPaletteSettingsItems.tsx:31 | Deep-link directly to any matching control in Settings panels | must | 3 | Root palette query search result indexing settingsSearch.ts |
| K-001 | keybinding | sidebar.toggle (mod+b) | packages/shared/src/keybindings.ts:62 | Toggle left project and thread sidebar | must | 2 | Unconditional global chat/palette shortcut |
| K-002 | keybinding | workspace.focusNext (f6) | packages/shared/src/keybindings.ts:63 | Move focus to next workspace area | must | 2 | Unconditional global chat/palette shortcut |
| K-003 | keybinding | workspace.focusPrevious (shift+f6) | packages/shared/src/keybindings.ts:64 | Move focus to previous workspace area | must | 2 | Unconditional global chat/palette shortcut |
| K-004 | keybinding | workspace.focusNext (mod+f6) | packages/shared/src/keybindings.ts:66 | Move focus to next workspace area | must | 2 | Unconditional global chat/palette shortcut |
| K-005 | keybinding | workspace.focusPrevious (mod+shift+f6) | packages/shared/src/keybindings.ts:67 | Move focus to previous workspace area | must | 2 | Unconditional global chat/palette shortcut |
| K-006 | keybinding | navigation.back (mod+[) | packages/shared/src/keybindings.ts:68 | Navigate back in route history | must | 2 | when: !terminalFocus |
| K-007 | keybinding | navigation.forward (mod+]) | packages/shared/src/keybindings.ts:69 | Navigate forward in route history | must | 2 | when: !terminalFocus |
| K-008 | keybinding | terminal.toggle (mod+j) | packages/shared/src/keybindings.ts:70 | Toggle thread terminal drawer visibility | must | 3 | Unconditional global chat/palette shortcut |
| K-009 | keybinding | rightPanel.toggle (mod+alt+b) | packages/shared/src/keybindings.ts:71 | Toggle right workspace panel visibility | must | 3 | Unconditional global chat/palette shortcut |
| K-010 | keybinding | rightPanel.toggleMaximized (mod+alt+e) | packages/shared/src/keybindings.ts:72 | Toggle right workspace panel maximized layout | must | 3 | Unconditional global chat/palette shortcut |
| K-011 | keybinding | threadPanel.toggle (mod+shift+b) | packages/shared/src/keybindings.ts:73 | Toggle thread details inspector card | must | 3 | when: !terminalFocus |
| K-012 | keybinding | rightPanel.new (mod+t) | packages/shared/src/keybindings.ts:74 | Open new tab in right workspace panel | must | 3 | when: rightPanelOpen && !terminalFocus |
| K-013 | keybinding | terminal.split (mod+d) | packages/shared/src/keybindings.ts:75 | Split focused terminal horizontally | should | 3 | when: terminalFocus |
| K-014 | keybinding | terminal.splitVertical (mod+shift+d) | packages/shared/src/keybindings.ts:76 | Split focused terminal vertically | should | 3 | when: terminalFocus |
| K-015 | keybinding | composer.dictation (mod+shift+d) | packages/shared/src/keybindings.ts:77 | Start or finish voice dictation in composer | drop | 3 | ADR: deferred past v1 (when: !terminalFocus) |
| K-016 | keybinding | terminal.new (mod+n) | packages/shared/src/keybindings.ts:78 | Create new terminal tab while terminal focused | should | 3 | when: terminalFocus |
| K-017 | keybinding | terminal.close (mod+w) | packages/shared/src/keybindings.ts:79 | Close active terminal pane or tab | should | 3 | when: terminalFocus |
| K-018 | keybinding | terminal.previous (ctrl+alt+[) | packages/shared/src/keybindings.ts:80 | Focus previous terminal tab or split pane | should | 3 | when: terminalFocus && !isMac |
| K-019 | keybinding | terminal.next (ctrl+alt+]) | packages/shared/src/keybindings.ts:81 | Focus next terminal tab or split pane | should | 3 | when: terminalFocus && !isMac |
| K-020 | keybinding | rightPanel.close (mod+w) | packages/shared/src/keybindings.ts:82 | Close active tab in right workspace panel | must | 3 | when: !terminalFocus |
| K-021 | keybinding | view.reopenClosed (mod+shift+t) | packages/shared/src/keybindings.ts:83 | Reopen most recently closed right-panel tab | must | 3 | Unconditional global chat/palette shortcut |
| K-022 | keybinding | diff.toggle (mod+d) | packages/shared/src/keybindings.ts:84 | Toggle diff review panel for active thread | must | 2 | when: !terminalFocus |
| K-023 | keybinding | preview.toggle (mod+shift+j) | packages/shared/src/keybindings.ts:85 | Toggle in-app browser preview panel | must | 3 | Unconditional global chat/palette shortcut |
| K-024 | keybinding | preview.refresh (mod+r) | packages/shared/src/keybindings.ts:86 | Reload active in-app browser preview tab | should | 3 | when: previewFocus |
| K-025 | keybinding | preview.focusUrl (mod+l) | packages/shared/src/keybindings.ts:87 | Focus URL address bar in browser preview | should | 3 | when: previewFocus |
| K-026 | keybinding | preview.zoomIn (mod+=) | packages/shared/src/keybindings.ts:88 | Zoom in active browser preview page | should | 3 | when: previewFocus |
| K-027 | keybinding | preview.zoomIn (mod++) | packages/shared/src/keybindings.ts:89 | Zoom in active browser preview page | should | 3 | when: previewFocus |
| K-028 | keybinding | preview.zoomOut (mod+-) | packages/shared/src/keybindings.ts:90 | Zoom out active browser preview page | should | 3 | when: previewFocus |
| K-029 | keybinding | preview.resetZoom (mod+0) | packages/shared/src/keybindings.ts:91 | Reset browser preview zoom to 100% | should | 3 | when: previewFocus |
| K-030 | keybinding | preview.find (mod+f) | packages/shared/src/keybindings.ts:92 | Open find-on-page bar in browser preview | should | 3 | when: previewFocus |
| K-031 | keybinding | commandPalette.toggle (mod+k) | packages/shared/src/keybindings.ts:93 | Toggle command palette overlay | must | 2 | when: !terminalFocus |
| K-032 | keybinding | filePicker.toggle (mod+p) | packages/shared/src/keybindings.ts:94 | Toggle workspace quick file picker overlay | must | 2 | when: !terminalFocus |
| K-033 | keybinding | projectSearch.toggle (mod+shift+f) | packages/shared/src/keybindings.ts:95 | Toggle project full-text content search overlay | must | 2 | when: !terminalFocus |
| K-034 | keybinding | usage.open (mod+u) | packages/shared/src/keybindings.ts:96 | Open usage analytics page | must | 3 | when: !terminalFocus |
| K-035 | keybinding | theme.select (mod+alt+a) | packages/shared/src/keybindings.ts:97 | Open command palette directly in Change theme submenu | must | 2 | when: !terminalFocus |
| K-036 | keybinding | appearance.cycle (mod+alt+shift+a) | packages/shared/src/keybindings.ts:98 | Cycle appearance mode across System, Light, and Dark | must | 2 | when: !terminalFocus |
| K-037 | keybinding | themeEditor.toggle (mod+alt+shift+t) | packages/shared/src/keybindings.ts:99 | Toggle live theme editor panel | must | 3 | Unconditional global chat/palette shortcut |
| K-038 | keybinding | composer.stash (mod+s) | packages/shared/src/keybindings.ts:100 | Stash or restore composer draft prompt | must | 2 | when: !terminalFocus |
| K-039 | keybinding | thread.steerQueuedMessage (mod+shift+enter) | packages/shared/src/keybindings.ts:101 | Steer running turn immediately with first queued message | must | 2 | when: !terminalFocus |
| K-040 | keybinding | thread.editQueuedMessage (alt+arrowup) | packages/shared/src/keybindings.ts:102 | Pop last queued message back into composer for editing | must | 2 | when: composerFocus |
| K-041 | keybinding | composer.sendAlternate (mod+enter) | packages/shared/src/keybindings.ts:103 | Perform opposite queue or steer send action while running | must | 2 | when: composerFocus && turnRunning |
| K-042 | keybinding | composer.sendBackground (mod+enter) | packages/shared/src/keybindings.ts:105 | Start draft thread run in background without switching view | must | 2 | when: composerFocus && draftThreadRoute |
| K-043 | keybinding | composer.sendBackground (mod+alt+enter) | packages/shared/src/keybindings.ts:110 | Start draft thread run in background without switching view | must | 2 | when: composerFocus && draftThreadRoute |
| K-044 | keybinding | composer.sendAndNewThread (mod+alt+enter) | packages/shared/src/keybindings.ts:115 | Send prompt and immediately open a new draft thread | must | 2 | when: composerFocus && !draftThreadRoute |
| K-045 | keybinding | composer.sendAndNextThread (mod+enter) | packages/shared/src/keybindings.ts:120 | Send prompt and advance to next thread needing attention | must | 2 | when: composerFocus && !draftThreadRoute && !turnRunning |
| K-046 | keybinding | thread.steerQueuedMessage (ctrl+enter) | packages/shared/src/keybindings.ts:125 | Steer running turn immediately with first queued message | must | 2 | when: !terminalFocus && (!editableFocus \|\| composerFocus) && (isMac \|\| !composerFocus \|\| composerEmpty) |
| K-047 | keybinding | chat.new (mod+n) | packages/shared/src/keybindings.ts:129 | Start new thread in current project or open project picker | must | 2 | when: !terminalFocus |
| K-048 | keybinding | chat.new (mod+shift+o) | packages/shared/src/keybindings.ts:130 | Start new thread in current project or open project picker | must | 2 | when: !terminalFocus |
| K-049 | keybinding | chat.newLocal (mod+shift+n) | packages/shared/src/keybindings.ts:131 | Start new local thread in contextual project | must | 2 | when: !terminalFocus |
| K-050 | keybinding | chat.newWithoutProject (mod+alt+n) | packages/shared/src/keybindings.ts:132 | Start new scratch thread without a project | must | 2 | when: !terminalFocus |
| K-051 | keybinding | chat.find (mod+f) | packages/shared/src/keybindings.ts:133 | Open in-thread find bar for current conversation | must | 2 | when: !terminalFocus && !previewFocus |
| K-052 | keybinding | modelPicker.toggle (mod+shift+m) | packages/shared/src/keybindings.ts:134 | Toggle composer provider and model picker popup | must | 2 | when: !terminalFocus |
| K-053 | keybinding | composer.host (mod+shift+h) | packages/shared/src/keybindings.ts:135 | Open execution environment host selector in composer | must | 3 | when: !terminalFocus |
| K-054 | keybinding | composer.effort (mod+shift+e) | packages/shared/src/keybindings.ts:136 | Open reasoning effort selector in composer | must | 2 | when: !terminalFocus |
| K-055 | keybinding | composer.mode (mod+shift+a) | packages/shared/src/keybindings.ts:137 | Open agent permission and runtime mode selector | must | 2 | when: !terminalFocus |
| K-056 | keybinding | composer.workspace (mod+shift+x) | packages/shared/src/keybindings.ts:138 | Open local vs Git worktree mode selector | must | 3 | when: !terminalFocus |
| K-057 | keybinding | composer.branch (mod+shift+g) | packages/shared/src/keybindings.ts:139 | Open Git branch selector in branch toolbar | must | 3 | when: !terminalFocus |
| K-058 | keybinding | composer.previousWorktree (mod+shift+l) | packages/shared/src/keybindings.ts:140 | Switch draft to most recently used worktree | must | 3 | when: !terminalFocus |
| K-059 | keybinding | pullRequest.copyNumber (mod+shift+k) | packages/shared/src/keybindings.ts:141 | Copy linked or selected pull request number | must | 3 | when: !terminalFocus |
| K-060 | keybinding | modelPicker.previousProvider (mod+shift+arrowup) | packages/shared/src/keybindings.ts:142 | Select previous provider column in open model picker | should | 2 | when: modelPickerOpen; requires open model picker |
| K-061 | keybinding | modelPicker.nextProvider (mod+shift+arrowdown) | packages/shared/src/keybindings.ts:143 | Select next provider column in open model picker | should | 2 | when: modelPickerOpen; requires open model picker |
| K-062 | keybinding | editor.openFavorite (mod+o) | packages/shared/src/keybindings.ts:144 | Open active workspace or file in favorite external editor | must | 3 | Unconditional global chat/palette shortcut |
| K-063 | keybinding | thread.previous (mod+shift+[) | packages/shared/src/keybindings.ts:145 | Navigate to previous visible thread in sidebar order | must | 2 | Unconditional global chat/palette shortcut |
| K-064 | keybinding | thread.next (mod+shift+]) | packages/shared/src/keybindings.ts:146 | Navigate to next visible thread in sidebar order | must | 2 | Unconditional global chat/palette shortcut |
| K-065 | keybinding | terminal.previous (cmd+shift+[) | packages/shared/src/keybindings.ts:147 | Focus previous terminal tab or split pane | should | 3 | when: terminalFocus && isMac |
| K-066 | keybinding | terminal.next (cmd+shift+]) | packages/shared/src/keybindings.ts:148 | Focus next terminal tab or split pane | should | 3 | when: terminalFocus && isMac |
| K-067 | keybinding | thread.copyReference (mod+shift+c) | packages/shared/src/keybindings.ts:149 | Copy thread reference link or open PR URL | must | 2 | when: !terminalFocus |
| K-068 | keybinding | thread.settle (mod+shift+s) | packages/shared/src/keybindings.ts:150 | Toggle settled state on active thread | must | 2 | when: !terminalFocus |
| K-069 | keybinding | thread.pin (mod+shift+p) | packages/shared/src/keybindings.ts:151 | Toggle pinned state on active thread or palette row | must | 2 | when: !terminalFocus |
| K-070 | keybinding | thread.undo (mod+z) | packages/shared/src/keybindings.ts:152 | Undo last thread archive, settle, or snooze action | must | 2 | when: !terminalFocus && !editableFocus |
| K-071 | keybinding | thread.jump.1 (mod+1) | packages/contracts/src/keybindings.ts:11 | Jump to sidebar thread or palette project #1 | must | 2 | when: !modelPickerOpen && isDesktop |
| K-072 | keybinding | thread.jump.2 (mod+2) | packages/contracts/src/keybindings.ts:12 | Jump to sidebar thread or palette project #2 | must | 2 | when: !modelPickerOpen && isDesktop |
| K-073 | keybinding | thread.jump.3 (mod+3) | packages/contracts/src/keybindings.ts:13 | Jump to sidebar thread or palette project #3 | must | 2 | when: !modelPickerOpen && isDesktop |
| K-074 | keybinding | thread.jump.4 (mod+4) | packages/contracts/src/keybindings.ts:14 | Jump to sidebar thread or palette project #4 | must | 2 | when: !modelPickerOpen && isDesktop |
| K-075 | keybinding | thread.jump.5 (mod+5) | packages/contracts/src/keybindings.ts:15 | Jump to sidebar thread or palette project #5 | must | 2 | when: !modelPickerOpen && isDesktop |
| K-076 | keybinding | thread.jump.6 (mod+6) | packages/contracts/src/keybindings.ts:16 | Jump to sidebar thread or palette project #6 | must | 2 | when: !modelPickerOpen && isDesktop |
| K-077 | keybinding | thread.jump.7 (mod+7) | packages/contracts/src/keybindings.ts:17 | Jump to sidebar thread or palette project #7 | must | 2 | when: !modelPickerOpen && isDesktop |
| K-078 | keybinding | thread.jump.8 (mod+8) | packages/contracts/src/keybindings.ts:18 | Jump to sidebar thread or palette project #8 | must | 2 | when: !modelPickerOpen && isDesktop |
| K-079 | keybinding | thread.jump.9 (mod+9) | packages/contracts/src/keybindings.ts:19 | Jump to sidebar thread or palette project #9 | must | 2 | when: !modelPickerOpen && isDesktop |
| K-080 | keybinding | modelPicker.jump.1 (mod+1) | packages/contracts/src/keybindings.ts:24 | Select model option #1 inside open model picker | should | 2 | when: modelPickerOpen && isDesktop; requires open model picker |
| K-081 | keybinding | modelPicker.jump.2 (mod+2) | packages/contracts/src/keybindings.ts:25 | Select model option #2 inside open model picker | should | 2 | when: modelPickerOpen && isDesktop; requires open model picker |
| K-082 | keybinding | modelPicker.jump.3 (mod+3) | packages/contracts/src/keybindings.ts:26 | Select model option #3 inside open model picker | should | 2 | when: modelPickerOpen && isDesktop; requires open model picker |
| K-083 | keybinding | modelPicker.jump.4 (mod+4) | packages/contracts/src/keybindings.ts:27 | Select model option #4 inside open model picker | should | 2 | when: modelPickerOpen && isDesktop; requires open model picker |
| K-084 | keybinding | modelPicker.jump.5 (mod+5) | packages/contracts/src/keybindings.ts:28 | Select model option #5 inside open model picker | should | 2 | when: modelPickerOpen && isDesktop; requires open model picker |
| K-085 | keybinding | modelPicker.jump.6 (mod+6) | packages/contracts/src/keybindings.ts:29 | Select model option #6 inside open model picker | should | 2 | when: modelPickerOpen && isDesktop; requires open model picker |
| K-086 | keybinding | modelPicker.jump.7 (mod+7) | packages/contracts/src/keybindings.ts:30 | Select model option #7 inside open model picker | should | 2 | when: modelPickerOpen && isDesktop; requires open model picker |
| K-087 | keybinding | modelPicker.jump.8 (mod+8) | packages/contracts/src/keybindings.ts:31 | Select model option #8 inside open model picker | should | 2 | when: modelPickerOpen && isDesktop; requires open model picker |
| K-088 | keybinding | modelPicker.jump.9 (mod+9) | packages/contracts/src/keybindings.ts:32 | Select model option #9 inside open model picker | should | 2 | when: modelPickerOpen && isDesktop; requires open model picker |
| K-089 | keybinding | usage.cost (c) | packages/shared/src/keybindings.ts:163 | Switch Usage page metric view to Cost | should | 3 | when: usagePageOpen; active inside Usage page |
| K-090 | keybinding | usage.tokens (t) | packages/shared/src/keybindings.ts:164 | Switch Usage page metric view to Tokens | should | 3 | when: usagePageOpen; active inside Usage page |
| K-091 | keybinding | usage.limits (l) | packages/shared/src/keybindings.ts:165 | Switch Usage page metric view to Limits | should | 3 | when: usagePageOpen; active inside Usage page |
| K-092 | keybinding | usage.period.day (mod+shift+1) | packages/shared/src/keybindings.ts:166 | Set Usage page time window to past 24 hours | should | 3 | when: usagePageOpen; active inside Usage page |
| K-093 | keybinding | usage.period.week (mod+shift+2) | packages/shared/src/keybindings.ts:167 | Set Usage page time window to 7 days | should | 3 | when: usagePageOpen; active inside Usage page |
| K-094 | keybinding | usage.period.month (mod+shift+3) | packages/shared/src/keybindings.ts:168 | Set Usage page time window to 30 days | should | 3 | when: usagePageOpen; active inside Usage page |
| K-095 | keybinding | usage.period.quarter (mod+shift+4) | packages/shared/src/keybindings.ts:169 | Set Usage page time window to 90 days | should | 3 | when: usagePageOpen; active inside Usage page |
| B-001 | bridge | desktopBridge.connectConfig | apps/desktop/src/preload.ts:112 | Build-time T3 Connect Clerk and relay URL configuration | should | 4 | Rust constant/config in GPUI |
| B-002 | bridge | desktopBridge.isCustomFrontend | apps/desktop/src/preload.ts:113 | Check whether a developer custom frontend override is active | should | 4 | Electron web-bundle override; N/A or dev-only in GPUI |
| B-003 | bridge | desktopBridge.restoreBundledFrontend | apps/desktop/src/preload.ts:114 | Clear custom frontend override and reload bundled frontend | should | 4 | Pair to isCustomFrontend |
| B-004 | bridge | desktopBridge.getDatabaseMigrationProgress | apps/desktop/src/preload.ts:115 | Read startup SQLite statev2 migration progress snapshot | must | 4 | Used during local backend startup |
| B-005 | bridge | desktopBridge.getAppBranding | apps/desktop/src/preload.ts:117 | Read desktop build stage branding and display name | must | 4 | Loaded on startup for window/sidebar branding |
| B-006 | bridge | desktopBridge.getRelayTelemetryEnabled | apps/desktop/src/preload.ts:124 | Read login-shell opt-in/out state for relay telemetry | should | 4 | Desktop telemetry gate |
| B-007 | bridge | desktopBridge.getPathForFile | apps/desktop/src/preload.ts:128 | Resolve native filesystem path for a dropped File object | must | 4 | Used on 1-step file drag-drop into chat composer |
| B-008 | bridge | desktopBridge.getClientPlatform | apps/desktop/src/preload.ts:129 | Return host OS platform identifier (darwin, win32, linux) | must | 4 | Native std::env::consts::OS in Rust |
| B-009 | bridge | desktopBridge.restartAudioService | apps/desktop/src/preload.ts:130 | Restart OS/helper audio capture service when microphone stalls | drop | 4 | ADR: deferred past v1 |
| B-010 | bridge | desktopBridge.setNotificationBadge | apps/desktop/src/preload.ts:131 | Update Dock or taskbar unread notification count and badge image | should | 4 | Native OS dock/taskbar badge |
| B-011 | bridge | desktopBridge.onNotificationBadgeClear | apps/desktop/src/preload.ts:133 | Subscribe to main-process unread notification badge clear events | should | 4 | Reverse state for notification badge |
| B-012 | bridge | desktopBridge.onTrackpadScrollBegin | apps/desktop/src/preload.ts:138 | Subscribe to macOS trackpad momentum scroll-begin gesture events | must | 4 | Native GPUI scroll phase event |
| B-013 | bridge | desktopBridge.onTrackpadScrollEnd | apps/desktop/src/preload.ts:143 | Subscribe to macOS trackpad momentum scroll-end gesture events | must | 4 | Native GPUI scroll phase event |
| B-014 | bridge | desktopBridge.revealWindow | apps/desktop/src/preload.ts:148 | Raise and focus main desktop window using OS activation token | should | 4 | Used on notification click |
| B-015 | bridge | desktopBridge.allowThreadPopout | apps/desktop/src/preload.ts:149 | Authorize opening a detached child window for a thread pop-out | should | 4 | Native GPUI multi-window spawn |
| B-016 | bridge | desktopBridge.revealThreadPopout | apps/desktop/src/preload.ts:150 | Focus and raise an existing detached thread pop-out window | should | 4 | Native GPUI multi-window focus |
| B-017 | bridge | desktopBridge.getPrimaryPasteEnabled | apps/desktop/src/preload.ts:151 | Check whether Linux middle-click PRIMARY selection paste is enabled | must | 4 | Linux X11/Wayland primary selection |
| B-018 | bridge | desktopBridge.getSystemLocale | apps/desktop/src/preload.ts:152 | Read host OS BCP-47 locale tag for formatting | must | 3 | Used on startup by i18n formatting |
| B-019 | bridge | desktopBridge.getPreferredSystemLanguages | apps/desktop/src/preload.ts:156 | Read ordered OS preferred language tags for UI localization | must | 3 | Used on startup by i18n language selection |
| B-020 | bridge | desktopBridge.getLocalEnvironmentBootstraps | apps/desktop/src/preload.ts:162 | Read local primary and WSL backend HTTP/WS URLs and tokens | must | 4 | Required on startup to connect local server |
| B-021 | bridge | desktopBridge.getLocalEnvironmentBearerToken | apps/desktop/src/preload.ts:169 | Fetch bearer token authenticating with the local T3 server | must | 4 | Required on startup for local WS RPC |
| B-022 | bridge | desktopBridge.getLocalEnvironmentEnabled | apps/desktop/src/preload.ts:171 | Check whether the bundled local T3 server is enabled | must | 4 | Startup local-environment gate |
| B-023 | bridge | desktopBridge.setLocalEnvironmentEnabled | apps/desktop/src/preload.ts:176 | Enable or disable running the bundled local T3 server | should | 4 | Toggled in Connections settings |
| B-024 | bridge | desktopBridge.getHostEnvironmentId | apps/desktop/src/preload.ts:180 | Read environment ID persisted in this machine T3 home directory | must | 4 | Identifies local machine environment |
| B-025 | bridge | desktopBridge.getClientSettings | apps/desktop/src/preload.ts:181 | Load persisted desktop client settings JSON from disk | must | 4 | Loaded at app bootstrap |
| B-026 | bridge | desktopBridge.setClientSettings | apps/desktop/src/preload.ts:182 | Persist updated desktop client settings JSON to disk | must | 4 | Written on theme/composer/UI preference change |
| B-027 | bridge | desktopBridge.requestSnapShotPermissions | apps/desktop/src/preload.ts:184 | Prompt macOS Screen Recording and Accessibility permissions for SnapShot | should | 4 | SnapShot permission setup |
| B-028 | bridge | desktopBridge.getSnapShotState | apps/desktop/src/preload.ts:186 | Read global SnapShot shortcut status, permissions, and Linux backend state | should | 4 | SnapShot settings & coordinator |
| B-029 | bridge | desktopBridge.setupSnapShot | apps/desktop/src/preload.ts:187 | Install or toggle OS/compositor SnapShot capture helpers and extensions | should | 4 | GNOME/KDE/Hyprland/macOS setup actions |
| B-030 | bridge | desktopBridge.previewSnapShotConfig | apps/desktop/src/preload.ts:188 | Generate diff preview for Linux compositor shortcut config edit | should | 4 | KDL/config preview before write |
| B-031 | bridge | desktopBridge.applySnapShotConfig | apps/desktop/src/preload.ts:190 | Apply previewed Linux compositor SnapShot shortcut config with backup | should | 4 | Writes compositor shortcut config |
| B-032 | bridge | desktopBridge.checkSnapShotShortcut | apps/desktop/src/preload.ts:191 | Check whether a global SnapShot shortcut can be registered | should | 4 | Validates global hotkey availability |
| B-033 | bridge | desktopBridge.setSnapShotShortcutSuppressed | apps/desktop/src/preload.ts:193 | Temporarily suppress global SnapShot hotkey while recording shortcuts | should | 4 | Prevents self-trigger during key capture |
| B-034 | bridge | desktopBridge.listPendingSnapShots | apps/desktop/src/preload.ts:195 | List unconsumed global SnapShot captures queued on disk | should | 4 | Drained by SnapShotCoordinator |
| B-035 | bridge | desktopBridge.readSnapShot | apps/desktop/src/preload.ts:196 | Read PNG data URL and window metadata for a captured SnapShot | should | 4 | Loads capture into composer attachment |
| B-036 | bridge | desktopBridge.setSnapShotAnimationDestination | apps/desktop/src/preload.ts:197 | Report composer thumbnail rect for native SnapShot fly-in animation | should | 4 | Coordinates capture fly-in target |
| B-037 | bridge | desktopBridge.dismissSnapShotAnimation | apps/desktop/src/preload.ts:199 | Dismiss native overlay window showing SnapShot fly-in animation | should | 4 | Ends capture transition overlay |
| B-038 | bridge | desktopBridge.acknowledgeSnapShot | apps/desktop/src/preload.ts:201 | Mark a pending SnapShot capture consumed and delete temporary file | should | 4 | Completes capture intake |
| B-039 | bridge | desktopBridge.getConnectionCatalog | apps/desktop/src/preload.ts:202 | Load encrypted saved remote environments catalog from SafeStorage | must | 4 | Loaded at startup for saved environments |
| B-040 | bridge | desktopBridge.setConnectionCatalog | apps/desktop/src/preload.ts:203 | Encrypt and persist saved remote environments catalog to disk | should | 4 | Saved when adding/editing environments |
| B-041 | bridge | desktopBridge.discoverSshHosts | apps/desktop/src/preload.ts:208 | Parse ~/.ssh/config and known_hosts for candidate SSH hosts | should | 4 | SSH environment wizard discovery |
| B-042 | bridge | desktopBridge.resolveSshHost | apps/desktop/src/preload.ts:209 | Resolve SSH host alias into effective hostname, user, and port | should | 4 | SSH config resolution |
| B-043 | bridge | desktopBridge.ensureSshEnvironment | apps/desktop/src/preload.ts:210 | Bootstrap remote T3 server over SSH and open local port tunnel | should | 4 | Managed SSH environment connection |
| B-044 | bridge | desktopBridge.releaseSshTunnelClaim | apps/desktop/src/preload.ts:217 | Release temporary claim holding an unpersisted SSH tunnel open | should | 4 | SSH tunnel lifecycle cleanup |
| B-045 | bridge | desktopBridge.disconnectSshEnvironment | apps/desktop/src/preload.ts:219 | Tear down active SSH tunnel and disconnect SSH environment | should | 4 | Reverse state for ensureSshEnvironment |
| B-046 | bridge | desktopBridge.fetchSshEnvironmentDescriptor | apps/desktop/src/preload.ts:221 | Fetch /well-known environment descriptor over local SSH forward | should | 4 | Main-process HTTP bypassing CORS |
| B-047 | bridge | desktopBridge.bootstrapSshBearerSession | apps/desktop/src/preload.ts:223 | Exchange SSH pairing credential for a session bearer token | should | 4 | SSH auth bootstrap |
| B-048 | bridge | desktopBridge.fetchSshSessionState | apps/desktop/src/preload.ts:228 | Verify existing bearer session state against tunnelled SSH server | should | 4 | SSH session health check |
| B-049 | bridge | desktopBridge.onSshPasswordPrompt | apps/desktop/src/preload.ts:230 | Subscribe to interactive SSH password or passphrase prompt requests | should | 4 | Drives SshPasswordPromptDialog |
| B-050 | bridge | desktopBridge.onSshPasswordPromptSettled | apps/desktop/src/preload.ts:241 | Subscribe to SSH password prompt completion, expiry, or cancellation | should | 4 | Dismisses SshPasswordPromptDialog |
| B-051 | bridge | desktopBridge.resolveSshPasswordPrompt | apps/desktop/src/preload.ts:252 | Submit user-entered password or cancellation to waiting SSH process | should | 4 | Completes interactive SSH auth |
| B-052 | bridge | desktopBridge.getServerExposureState | apps/desktop/src/preload.ts:254 | Read local-only vs LAN/Tailscale server exposure state | should | 4 | Access settings state |
| B-053 | bridge | desktopBridge.setServerExposureMode | apps/desktop/src/preload.ts:255 | Switch bundled local server between loopback-only and LAN exposure | should | 4 | Rebinds local server exposure |
| B-054 | bridge | desktopBridge.setTailscaleServeEnabled | apps/desktop/src/preload.ts:257 | Enable or disable Tailscale Serve HTTPS proxy for local server | should | 4 | Tailscale remote access toggle |
| B-055 | bridge | desktopBridge.getAdvertisedEndpoints | apps/desktop/src/preload.ts:259 | List LAN, Tailscale, and tunnel URLs advertising this desktop host | should | 4 | Used for QR/pairing links in Access settings |
| B-056 | bridge | desktopBridge.getWslState | apps/desktop/src/preload.ts:260 | Detect Windows WSL availability, distros, and active WSL backend config | should | 4 | Windows WSL integration |
| B-057 | bridge | desktopBridge.setWslBackendEnabled | apps/desktop/src/preload.ts:261 | Enable or disable secondary WSL Linux backend instance on Windows | should | 4 | Windows WSL toggle |
| B-058 | bridge | desktopBridge.setWslDistro | apps/desktop/src/preload.ts:263 | Select target WSL Linux distribution for the WSL backend | should | 4 | Windows WSL distro picker |
| B-059 | bridge | desktopBridge.setWslOnly | apps/desktop/src/preload.ts:264 | Configure Windows app to run exclusively against WSL backend | should | 4 | Windows WSL-only mode |
| B-060 | bridge | desktopBridge.pickFolder | apps/desktop/src/preload.ts:265 | Open native OS folder picker dialog with WSL UNC path awareness | must | 4 | 1 action from Add Project in command palette |
| B-061 | bridge | desktopBridge.toLocalBackendPath | apps/desktop/src/preload.ts:266 | Translate Windows host path into target local/WSL backend path | should | 4 | Windows/WSL path mapping |
| B-062 | bridge | desktopBridge.pickProjectFavicon | apps/desktop/src/preload.ts:268 | Open native file picker to choose custom project icon image | should | 4 | Project settings icon picker |
| B-063 | bridge | desktopBridge.pickThemeFiles | apps/desktop/src/preload.ts:270 | Open native file picker to import custom JSON/CSS theme files | should | 4 | Appearance settings theme import |
| B-064 | bridge | desktopBridge.setTheme | apps/desktop/src/preload.ts:271 | Sync native OS window appearance and titlebar theme (light/dark/system) | must | 4 | Triggered by appearance toggle in palette |
| B-065 | bridge | desktopBridge.showContextMenu | apps/desktop/src/preload.ts:272 | Show native OS popup context menu with icons, checks, and submenus | must | 4 | 1 right-click on any thread, message, or tab |
| B-066 | bridge | desktopBridge.receiveProviderAuthCallback | apps/desktop/src/preload.ts:278 | Wait for provider OAuth loopback/deep-link redirect callback URL | should | 4 | Codex and provider OAuth sign-in |
| B-067 | bridge | desktopBridge.cancelProviderAuthCallback | apps/desktop/src/preload.ts:280 | Cancel pending provider OAuth callback listener | should | 4 | Reverse state for receiveProviderAuthCallback |
| B-068 | bridge | desktopBridge.startFileDrag | apps/desktop/src/preload.ts:282 | Initiate native OS outbound file drag from workspace chip or tree | must | 4 | 1 drag gesture from chat/file explorer |
| B-069 | bridge | desktopBridge.openExternal | apps/desktop/src/preload.ts:283 | Open HTTP(S) or custom-scheme URL in OS default external application | must | 4 | 1 click on external link in chat |
| B-070 | bridge | desktopBridge.readMedia | apps/desktop/src/preload.ts:284 | Fetch remote HTTP(S) media bytes in host bypassing renderer CORS/CSP | must | 4 | Used when viewing/copying external chat media |
| B-071 | bridge | desktopBridge.writeClipboardPng | apps/desktop/src/preload.ts:285 | Write raw PNG bytes directly to system clipboard even when unfocused | must | 4 | Used by copy table/diagram/image as PNG |
| B-072 | bridge | desktopBridge.checkSystemPermission | apps/desktop/src/preload.ts:287 | Check macOS system permission status such as Full Disk Access | should | 4 | Permissions checklist |
| B-073 | bridge | desktopBridge.appleSpeech.supportedLocales | apps/desktop/src/preload.ts:290 | List locales supported by macOS 26 on-device SpeechAnalyzer | drop | 4 | ADR: deferred past v1 |
| B-074 | bridge | desktopBridge.appleSpeech.prepare | apps/desktop/src/preload.ts:292 | Download or warm macOS SpeechAnalyzer assets for target locale | drop | 4 | ADR: deferred past v1 |
| B-075 | bridge | desktopBridge.appleSpeech.transcribe | apps/desktop/src/preload.ts:294 | Transcribe 16kHz PCM audio buffer using macOS SpeechAnalyzer | drop | 4 | ADR: deferred past v1 |
| B-076 | bridge | desktopBridge.openSystemSettings | apps/desktop/src/preload.ts:297 | Open OS System Settings directly to requested privacy pane | should | 4 | Full Disk Access / permission deep link |
| B-077 | bridge | desktopBridge.probeRemoteEditors | apps/desktop/src/preload.ts:299 | Detect locally installed external IDEs and editors for remote open | must | 4 | Populates Open in Editor picker in chat header |
| B-078 | bridge | desktopBridge.pasteAsText | apps/desktop/src/preload.ts:300 | Paste clipboard contents as plain unformatted text into focused target | must | 4 | Cmd/Ctrl+Shift+V native Edit menu action |
| B-079 | bridge | desktopBridge.onMenuAction | apps/desktop/src/preload.ts:301 | Subscribe to native application menu commands such as open-settings | must | 4 | Dispatches Cmd+, and menu actions |
| B-080 | bridge | desktopBridge.onSnapShotEvent | apps/desktop/src/preload.ts:312 | Subscribe to global SnapShot lifecycle events (requested/ready/failed) | should | 4 | Drives SnapShotCoordinator |
| B-081 | bridge | desktopBridge.onQuitShortcut | apps/desktop/src/preload.ts:323 | Subscribe to hold-to-quit or double-press Cmd/Ctrl+Q state events | must | 4 | Drives QuitHoldOverlay |
| B-082 | bridge | desktopBridge.getWindowFullscreenState | apps/desktop/src/preload.ts:344 | Read synchronous native window fullscreen state | must | 4 | Used for macOS titlebar traffic-light inset |
| B-083 | bridge | desktopBridge.getWindowZoomFactor | apps/desktop/src/preload.ts:346 | Read current window UI zoom scale factor | must | 4 | Used for viewport and inset scaling |
| B-084 | bridge | desktopBridge.onWindowFullscreenStateChange | apps/desktop/src/preload.ts:347 | Subscribe to native window fullscreen enter and exit transitions | must | 4 | Updates titlebar layout on fullscreen |
| B-085 | bridge | desktopBridge.getUpdateState | apps/desktop/src/preload.ts:358 | Read current auto-updater status, channel, progress, and release notes | should | 4 | Desktop auto-update state |
| B-086 | bridge | desktopBridge.setUpdateChannel | apps/desktop/src/preload.ts:359 | Switch desktop auto-updater between stable latest and nightly tracks | should | 4 | About settings update track |
| B-087 | bridge | desktopBridge.checkForUpdate | apps/desktop/src/preload.ts:361 | Trigger manual check against desktop release update feed | should | 4 | Menu and About settings update check |
| B-088 | bridge | desktopBridge.downloadUpdate | apps/desktop/src/preload.ts:362 | Start downloading an available desktop application update | should | 4 | Sidebar update pill / About settings |
| B-089 | bridge | desktopBridge.installUpdate | apps/desktop/src/preload.ts:363 | Quit and install downloaded desktop update with version guard | should | 4 | Sidebar update pill restart action |
| B-090 | bridge | desktopBridge.cliCommand.getState | apps/desktop/src/preload.ts:366 | Check whether the `t3` CLI symlink/shim is installed and on PATH | should | 4 | General settings CLI install row |
| B-091 | bridge | desktopBridge.cliCommand.install | apps/desktop/src/preload.ts:367 | Install `t3` CLI launcher into user bin directory | should | 4 | General settings CLI install action |
| B-092 | bridge | desktopBridge.cliCommand.uninstall | apps/desktop/src/preload.ts:368 | Remove desktop-installed `t3` CLI launcher | should | 4 | Reverse state for cliCommand.install |
| B-093 | bridge | desktopBridge.cliCommand.addToPath | apps/desktop/src/preload.ts:369 | Append `t3` CLI bin directory to user shell profile PATH | should | 4 | Shell startup PATH helper |
| B-094 | bridge | desktopBridge.onUpdateState | apps/desktop/src/preload.ts:371 | Subscribe to live desktop auto-updater state and progress changes | must | 4 | Drives sidebar update pill in chat view |
| B-095 | bridge | desktopBridge.webLinks.setReady | apps/desktop/src/preload.ts:383 | Signal renderer readiness to receive queued `t3://` deep links | must | 4 | DesktopWebLinkCoordinator startup handshake |
| B-096 | bridge | desktopBridge.webLinks.onOpen | apps/desktop/src/preload.ts:384 | Subscribe to incoming `t3://` and web deep-link URLs | should | 4 | Deep-link navigation handler |
| B-097 | bridge | desktopBridge.appActivation.setReady | apps/desktop/src/preload.ts:395 | Signal readiness to handle CLI and second-instance activation requests | must | 4 | DesktopAppActivationCoordinator handshake |
| B-098 | bridge | desktopBridge.appActivation.complete | apps/desktop/src/preload.ts:397 | Return navigation result to waiting CLI or second-instance caller | should | 4 | Completes CLI window activation |
| B-099 | bridge | desktopBridge.appActivation.onRequest | apps/desktop/src/preload.ts:399 | Subscribe to CLI `t3` open-project/thread window activation requests | should | 4 | Opens requested project/thread |
| B-100 | bridge | desktopBridge.preview.setForwardedShortcuts | apps/desktop/src/preload.ts:414 | Register app keybindings that embedded browser webviews forward to host | should | 3 | Preview WebView key forwarding |
| B-101 | bridge | desktopBridge.preview.createTab | apps/desktop/src/preload.ts:416 | Create native browser preview session tab with zoom and color scheme | must | 3 | 1 click to open Browser preview panel |
| B-102 | bridge | desktopBridge.preview.closeTab | apps/desktop/src/preload.ts:423 | Destroy native browser preview tab and clean up session state | must | 3 | 1 click to close preview tab |
| B-103 | bridge | desktopBridge.preview.registerWebview | apps/desktop/src/preload.ts:424 | Bind embedded guest webContents ID to a logical preview tab | must | 3 | Preview WebView mount registration |
| B-104 | bridge | desktopBridge.preview.navigate | apps/desktop/src/preload.ts:426 | Navigate embedded browser preview tab to target URL | must | 3 | Preview URL bar navigation |
| B-105 | bridge | desktopBridge.preview.goBack | apps/desktop/src/preload.ts:428 | Navigate embedded browser preview tab back in history | should | 3 | Preview back button |
| B-106 | bridge | desktopBridge.preview.goForward | apps/desktop/src/preload.ts:429 | Navigate embedded browser preview tab forward in history | should | 3 | Preview forward button |
| B-107 | bridge | desktopBridge.preview.refresh | apps/desktop/src/preload.ts:430 | Reload embedded browser preview tab | should | 3 | Preview refresh button / Mod+R |
| B-108 | bridge | desktopBridge.preview.stopLoading | apps/desktop/src/preload.ts:431 | Stop in-flight navigation in embedded browser preview tab | should | 3 | Preview stop button |
| B-109 | bridge | desktopBridge.preview.zoomIn | apps/desktop/src/preload.ts:432 | Increase page zoom factor in embedded browser preview tab | should | 3 | Preview zoom in |
| B-110 | bridge | desktopBridge.preview.zoomOut | apps/desktop/src/preload.ts:433 | Decrease page zoom factor in embedded browser preview tab | should | 3 | Preview zoom out |
| B-111 | bridge | desktopBridge.preview.resetZoom | apps/desktop/src/preload.ts:434 | Reset page zoom factor in embedded browser preview tab | should | 3 | Preview reset zoom |
| B-112 | bridge | desktopBridge.preview.setZoomFactor | apps/desktop/src/preload.ts:435 | Set explicit numeric zoom factor on embedded browser preview tab | should | 3 | Preview zoom control |
| B-113 | bridge | desktopBridge.preview.hardReload | apps/desktop/src/preload.ts:437 | Reload embedded browser preview tab bypassing HTTP cache | should | 3 | Preview more-menu hard reload |
| B-114 | bridge | desktopBridge.preview.setColorScheme | apps/desktop/src/preload.ts:438 | Override prefers-color-scheme (system/light/dark) on preview tab | should | 3 | Preview color-scheme toggle |
| B-115 | bridge | desktopBridge.preview.setAudioMuted | apps/desktop/src/preload.ts:440 | Mute or unmute audio playback in embedded browser preview tab | should | 3 | Preview tab mute toggle |
| B-116 | bridge | desktopBridge.preview.findInPage | apps/desktop/src/preload.ts:442 | Search text forward or backward inside embedded browser preview page | should | 3 | PreviewFindBar search |
| B-117 | bridge | desktopBridge.preview.stopFindInPage | apps/desktop/src/preload.ts:449 | Clear active find-in-page highlights in embedded browser preview | should | 3 | PreviewFindBar close |
| B-118 | bridge | desktopBridge.preview.setShown | apps/desktop/src/preload.ts:451 | Update whether preview tab viewport is currently visible on screen | must | 3 | Preview visibility lifecycle |
| B-119 | bridge | desktopBridge.preview.setCaptureDrawn | apps/desktop/src/preload.ts:453 | Keep hidden preview tab painting at full resolution during agent capture | should | 3 | Agent preview_screenshot support |
| B-120 | bridge | desktopBridge.preview.openDevTools | apps/desktop/src/preload.ts:455 | Open browser Developer Tools inspector for embedded preview tab | should | 3 | Preview more-menu DevTools |
| B-121 | bridge | desktopBridge.preview.listBrowserImportSources | apps/desktop/src/preload.ts:457 | Discover local Chrome, Arc, Brave, Edge, and Safari profiles for import | should | 4 | Phase 4 native browser cookie import |
| B-122 | bridge | desktopBridge.preview.importBrowserCookies | apps/desktop/src/preload.ts:458 | Decrypt and import cookies from local browser profile into preview profile | should | 4 | Phase 4 native browser cookie import |
| B-123 | bridge | desktopBridge.preview.clearCookies | apps/desktop/src/preload.ts:460 | Clear stored cookies for an environment browser preview profile | should | 3 | Browser settings clear cookies |
| B-124 | bridge | desktopBridge.preview.clearCache | apps/desktop/src/preload.ts:462 | Clear HTTP cache for an environment browser preview profile | should | 3 | Browser settings clear cache |
| B-125 | bridge | desktopBridge.preview.getPreviewConfig | apps/desktop/src/preload.ts:464 | Resolve isolated session partition and preload config for preview tab | must | 3 | Required before mounting preview tab |
| B-126 | bridge | desktopBridge.preview.onTunnelAccessRequest | apps/desktop/src/preload.ts:470 | Subscribe to requests for signed remote loopback tunnel WebSocket URLs | should | 3 | Remote environment preview loopback proxy |
| B-127 | bridge | desktopBridge.preview.resolveTunnelAccess | apps/desktop/src/preload.ts:482 | Supply signed tunnel WebSocket URL for remote preview loopback traffic | should | 3 | Completes tunnel access request |
| B-128 | bridge | desktopBridge.preview.forwardPort | apps/desktop/src/preload.ts:484 | Forward remote environment loopback TCP port to local 127.0.0.1 | should | 3 | Used by Forwarded ports palette & preview |
| B-129 | bridge | desktopBridge.preview.stopPortForward | apps/desktop/src/preload.ts:486 | Stop an active local TCP port forward to a remote environment | should | 3 | Reverse state for preview.forwardPort |
| B-130 | bridge | desktopBridge.preview.listPortForwards | apps/desktop/src/preload.ts:488 | List all active remote-to-local TCP port forwards | must | 3 | Read when opening Command Palette |
| B-131 | bridge | desktopBridge.preview.sharesLoopback | apps/desktop/src/preload.ts:489 | Check whether target environment shares 127.0.0.1 with desktop host | must | 3 | Determines whether port forwarding is needed |
| B-132 | bridge | desktopBridge.preview.onPortForwards | apps/desktop/src/preload.ts:491 | Subscribe to changes in active remote-to-local TCP port forwards | must | 3 | Keeps port-forward atoms synchronized |
| B-133 | bridge | desktopBridge.preview.setAnnotationTheme | apps/desktop/src/preload.ts:500 | Sync app theme tokens into guest preview element-picker overlay | should | 3 | Preview annotation styling |
| B-134 | bridge | desktopBridge.preview.setAnnotationSendEnabled | apps/desktop/src/preload.ts:502 | Enable or disable direct Send button inside guest annotation editor | should | 3 | Preview annotation submit state |
| B-135 | bridge | desktopBridge.preview.annotationVoice.onEvent | apps/desktop/src/preload.ts:508 | Subscribe to voice dictation gestures from guest preview annotation UI | drop | 3 | ADR: deferred past v1 |
| B-136 | bridge | desktopBridge.preview.annotationVoice.update | apps/desktop/src/preload.ts:516 | Publish live dictation transcript and level state to guest annotation UI | drop | 3 | ADR: deferred past v1 |
| B-137 | bridge | desktopBridge.preview.pickElement | apps/desktop/src/preload.ts:519 | Activate interactive DOM element, region, and stroke picker in preview | should | 3 | Preview element annotation tool |
| B-138 | bridge | desktopBridge.preview.cancelPickElement | apps/desktop/src/preload.ts:521 | Cancel active DOM element picker session in browser preview | should | 3 | Reverse state for preview.pickElement |
| B-139 | bridge | desktopBridge.preview.captureScreenshot | apps/desktop/src/preload.ts:523 | Capture PNG screenshot artifact of embedded browser preview tab | should | 3 | Preview screenshot to chat/clipboard |
| B-140 | bridge | desktopBridge.preview.revealArtifact | apps/desktop/src/preload.ts:525 | Reveal saved preview screenshot or recording file in Finder/Explorer | should | 4 | Native file manager reveal |
| B-141 | bridge | desktopBridge.preview.copyArtifactToClipboard | apps/desktop/src/preload.ts:527 | Copy saved preview screenshot artifact image to system clipboard | should | 4 | Native clipboard file/image copy |
| B-142 | bridge | desktopBridge.preview.readArtifact | apps/desktop/src/preload.ts:529 | Read bytes of a saved preview capture artifact up to maxBytes | should | 3 | Attaches preview capture to chat composer |
| B-143 | bridge | desktopBridge.preview.pictureInPicture.open | apps/desktop/src/preload.ts:532 | Pop embedded preview tab into floating Picture-in-Picture state | should | 3 | Preview PiP mode |
| B-144 | bridge | desktopBridge.preview.pictureInPicture.close | apps/desktop/src/preload.ts:534 | Return Picture-in-Picture preview tab to docked panel | should | 3 | Reverse state for pictureInPicture.open |
| B-145 | bridge | desktopBridge.preview.recording.onInput | apps/desktop/src/preload.ts:538 | Subscribe to guest pointer and keystroke events during preview recording | should | 3 | Draws cursor/key HUD on preview recordings |
| B-146 | bridge | desktopBridge.preview.recording.startScreencast | apps/desktop/src/preload.ts:547 | Start frame capture screencast stream from embedded preview tab | should | 3 | Preview video recording start |
| B-147 | bridge | desktopBridge.preview.recording.stopScreencast | apps/desktop/src/preload.ts:549 | Stop active screencast capture stream on embedded preview tab | should | 3 | Reverse state for startScreencast |
| B-148 | bridge | desktopBridge.preview.recording.save | apps/desktop/src/preload.ts:551 | Persist encoded preview screencast recording bytes as local artifact | should | 3 | Saves MP4/WebM recording for composer |
| B-149 | bridge | desktopBridge.preview.onStateChange | apps/desktop/src/preload.ts:558 | Subscribe to preview tab URL, loading, history, audio, and controller state | must | 3 | Drives PreviewChromeRow and agent cursor |
| B-150 | bridge | desktopBridge.preview.onPointerEvent | apps/desktop/src/preload.ts:571 | Subscribe to agent browser automation pointer move and click events | should | 3 | Animates AgentBrowserCursor overlay |
| B-151 | bridge | desktopBridge.preview.onOpenLink | apps/desktop/src/preload.ts:580 | Subscribe to new-window/external link requests from preview guest page | should | 3 | Routes guest target=_blank links |
| B-152 | bridge | desktopBridge.preview.onFindResult | apps/desktop/src/preload.ts:589 | Subscribe to active match ordinal and total count for preview find | should | 3 | Updates PreviewFindBar match counter |
| F-001 | feature | Sidebar project and thread list | apps/web/src/components/Sidebar.tsx:975 | Virtualized left sidebar rendering projects, thread groups, pinned threads, and drafts | must | 1 | Always visible in chat workspace |
| F-002 | feature | Logical multi-environment project grouping | apps/web/src/sidebarProjectGrouping.ts:19 | Groups matching repositories across local, WSL, SSH, and remote checkouts | must | 1 | Shared grouping logic in client-runtime |
| F-003 | feature | Thread live status badges and hover cards | apps/web/src/components/ThreadStatusIndicators.tsx:1112 | Running spinner, pending approval dot, unread badge, PR chip, and hover preview | must | 1 | 0-action visibility in sidebar |
| F-004 | feature | Sidebar multi-thread selection and batch triage | apps/web/src/threadSelectionStore.ts:32 | Shift/Cmd range selection in sidebar for batch settle, snooze, group, or archive | must | 1 | 1 shift/cmd-click in sidebar |
| F-005 | feature | Chat header breadcrumbs and inline thread rename | apps/web/src/components/chat/ChatHeader.tsx:80 | Project and parent-thread breadcrumb bar with double-click inline title editing | must | 1 | Read-only header in P1; inline rename mutation wired in P2 |
| F-006 | feature | Virtualized conversation timeline and scroll anchoring | apps/web/src/components/chat/MessagesTimeline.tsx:371 | Virtualized message list with stick-to-bottom follow, position restore, and unread watermark | must | 1 | Core chat timeline renderer |
| F-007 | feature | Conversation timeline minimap rail | apps/web/src/components/chat/TimelineMinimap.tsx:36 | Interactive right-edge minimap jumping directly to user prompts and turn sections | must | 1 | 1 click in chat view |
| F-008 | feature | Collapsible agent tool and work-log groups | apps/web/src/components/chat/TimelineWorkGroupRows.tsx:70 | Expandable timeline cards for file reads, edits, shell commands, searches, and thinking | must | 1 | 1 click to expand tool outputs in chat |
| F-009 | feature | Subagent status bar and split side-chat pane | apps/web/src/components/chat/ProviderSubagentBar.tsx:20 | Displays delegated child threads and opens side-by-side embedded SideThreadPane | must | 1 | 1 click from active thread subagent bar |
| F-010 | feature | Rich-text composer editor and prompt history | apps/web/src/components/ComposerPromptEditorTiptap.tsx:939 | Rich-text composer supporting bold/italic/code shortcuts, fenced code blocks, and Up/Down history | must | 2 | Primary chat input surface |
| F-011 | feature | Type-anywhere-to-focus composer redirect | apps/web/src/components/chat/useChatShortcuts.ts:158 | Redirects printable keystrokes anywhere in chat view directly into composer input | must | 2 | 0-action ergonomic typing in chat view |
| F-012 | feature | Composer @-mention autocomplete menu | apps/web/src/components/chat/ComposerCommandMenu.tsx:118 | Inline @ popup inserting workspace file, thread, model, and terminal context chips | must | 2 | 1 keystroke (@) in composer |
| F-013 | feature | Composer slash-command and provider skill menu | apps/web/src/components/chat/composerSlashCommandSearch.ts:16 | Inline / popup searching built-in commands and provider skills or prompts | must | 2 | 1 keystroke (/) in composer |
| F-014 | feature | Composer media, file, and folder attachments with image annotation | apps/web/src/components/chat/ComposerAttachmentStrip.tsx:152 | Clipboard paste, drag-drop file/folder intake, upload queue, and freehand image annotation | must | 2 | Paste or drag into chat view |
| F-015 | feature | Per-thread composer draft persistence and multi-slot prompt stash | apps/web/src/components/chat/ComposerStashMenu.tsx:97 | Saves unsent drafts per thread and stashes prompts into restorable stash menu | must | 2 | 1 click or Mod+S in composer |
| F-016 | feature | Message send, run queue, and mid-turn steering | apps/web/src/components/chat/QueuedRunsControl.tsx:92 | Queues follow-up prompts during active turns with steer-now, reorder, edit, and remove | must | 2 | Visible above composer during queued runs |
| F-017 | feature | Multi-model parallel fan-out send | apps/web/src/components/chat/useMultipleModelSend.ts:69 | Dispatches one composer prompt across multiple selected models in parallel threads | must | 2 | Reachable directly from composer model picker |
| F-018 | feature | Turn interrupt, Escape cancel, and force-stop session | apps/web/src/components/chat/useForceStopThread.ts:18 | Interrupts running turn via Stop button or Escape and force-terminates unresponsive runtimes | must | 2 | 1 click on Stop button in composer |
| F-019 | feature | Incremental assistant streaming and live turn elapsed status | apps/web/src/components/chat/TimelineAssistantRows.tsx:35 | Streams assistant tokens, reasoning blocks, and live elapsed timer without layout thrash | must | 2 | Core streaming pipeline |
| F-020 | feature | Assistant Markdown, Shiki code blocks, and table PNG export | apps/web/src/components/ChatMarkdown.tsx:2345 | Incremental Markdown renderer with syntax highlighting, copy buttons, and table image copy | must | 2 | Core assistant message renderer |
| F-021 | feature | Inline Mermaid diagram and sandboxed HTML/MCP app frames | apps/web/src/components/chat/MarkdownMermaidCodeBlock.tsx:12 | Renders interactive pan/zoom Mermaid diagrams, html_render frames, and MCP App widgets inline | must | 2 | Also covers HtmlRenderFrame.tsx:38 and McpAppFrame.tsx |
| F-022 | feature | Assistant file citations and text-selection reply toolbar | apps/web/src/components/chat/AssistantCitationChip.tsx:185 | Clickable file:line citation chips, inline comment popovers, and selection quote/ask toolbar | must | 2 | Also covers AssistantSelectionToolbar.tsx:26 |
| F-023 | feature | Pending tool, command, child-thread, and push-hook approvals | apps/web/src/components/chat/ComposerPendingApprovalActions.tsx:43 | Interactive allow/once/always/deny approval banners for tool calls, subagents, and git hooks | must | 2 | Shown directly in composer during pending approvals |
| F-024 | feature | Pending structured user-input question wizard | apps/web/src/components/chat/ComposerPendingUserInputPanel.tsx:41 | Multi-step single/multi-select and custom-text question UI with per-question attachments | must | 2 | Shown directly in composer on ask_question requests |
| F-025 | feature | Inline secret, environment-link, handoff, MCP sign-in, and plan cards | apps/web/src/components/chat/SecretRequestCard.tsx:51 | Timeline action cards for request_secret, peer link/handoff approval, MCP OAuth, and proposed plans | must | 2 | Also covers ProposedPlanCard.tsx:43 and McpSignInCard.tsx |
| F-026 | feature | Provider and model picker with reasoning effort, speed, and runtime mode | apps/web/src/components/chat/ProviderModelPicker.tsx:91 | Multi-provider model selector with effort levels, ultrathink toggle, speed tier, and permission mode | must | 2 | 1 click or Mod+Shift+M from composer footer |
| F-027 | feature | Conversation checkpoints, file-restore revert, and fork-from-run | apps/web/src/components/chat/useTimelineRewind.ts:63 | Rewinds thread to any prior user message (optionally restoring workspace files) or forks thread | must | 2 | 1 click on timeline message rewind/fork controls |
| F-028 | feature | Workspace and checkpoint diff panel with inline line comments | apps/web/src/components/DiffPanel.tsx:277 | Unified/split syntax-highlighted Git and turn-checkpoint diff viewer with file tree and review notes | must | 2 | 1 click on Changes or Mod+D in chat view |
| F-029 | feature | In-thread message and plan find bar | apps/web/src/components/chat/ThreadFindBar.tsx:35 | Incremental text search highlighting matches across virtualized thread messages and plans | must | 2 | 1 action via Mod+F or command palette |
| F-030 | feature | Custom keybinding matcher, when-AST engine, and unbound command targets | apps/web/src/keybindings.ts:218 | Evaluates when-clauses, keyboard layout maps, overrides, script.*.run, and unbound static commands | must | 2 | Covers thread.stop, thread.regenerateTitle, composer.cycleHost, composer.increase/decreaseEffort |
| F-031 | feature | Quick workspace file picker and ripgrep content search overlays | apps/web/src/components/files/ProjectFilePicker.tsx:171 | Fuzzy go-to-file dialog (Mod+P) and live project content search dialog (Mod+Shift+F) | must | 2 | Also covers ProjectContentSearchDialog.tsx:342 |
| F-032 | feature | Branch, machine, and local-vs-worktree workspace toolbar | apps/web/src/components/BranchToolbar.tsx:686 | Selects target environment, local checkout vs new Git worktree, base branch, or PR branch | must | 3 | 1 click below draft composer or in thread details |
| F-033 | feature | Git stacked actions and repository publish control | apps/web/src/components/GitActionsControl.tsx:994 | One-click Git init, branch, commit, push, pull, PR creation, and remote repo publishing | must | 3 | 1 click in chat header / thread details |
| F-034 | feature | Project scripts runner and .t3.json actions editor | apps/web/src/components/ProjectScriptsControl.tsx:88 | Runs configured project scripts in terminal tabs and edits project script definitions | must | 3 | 1 click in chat header / thread details |
| F-035 | feature | Open-in external editor and file manager picker | apps/web/src/components/chat/OpenInPicker.tsx:75 | Opens workspace or file:line in VS Code, Cursor, Zed, JetBrains, Xcode, or Finder/Explorer | must | 3 | 1 click in chat header or Mod+O |
| F-036 | feature | Thread details inspector card | apps/web/src/components/chat/ThreadDetailsPanel.tsx:103 | Collapsible card displaying token/cost usage, context window, tasks, machine load, servers, and PRs | must | 3 | 1 click or Mod+Shift+B in chat view |
| F-037 | feature | Resizable tabbed right workspace panel | apps/web/src/components/RightPanelTabs.tsx:1230 | Multi-tabbed right panel with drag reorder, maximize, reopen-closed tab, and responsive sheet mode | must | 3 | 1 click or Mod+Alt+B in chat view |
| F-038 | feature | Embedded Ghostty PTY terminal drawer and split panes | apps/web/src/components/ThreadTerminalDrawer.tsx:1603 | Multi-tab, horizontal/vertical split terminal emulator with URL/file link opening and send-selection-to-chat | must | 3 | 1 click or Mod+J in chat view |
| F-039 | feature | In-app browser preview panel with element picker and screencast recording | apps/web/src/components/preview/PreviewPanel.tsx:27 | Embedded browser tabs with local-server discovery, DOM/stroke annotations, recording, and agent cursor | must | 3 | 1 click or Mod+Shift+J in chat view |
| F-040 | feature | Floating thread preview mini-player | apps/web/src/components/preview/ThreadPreviewMiniPlayer.tsx:95 | Draggable Picture-in-Picture mini-player showing live agent browser preview across thread switches | should | 3 | Secondary preview surface |
| F-041 | feature | Native mobile Simulator and Emulator Device panel | apps/web/src/components/device/DevicePanel.tsx:49 | Streams interactive iOS Simulator and Android Emulator screens with touch, fold, and hardware controls | should | 3 | Opened by agent device_open or right-panel tab |
| F-042 | feature | Workspace file explorer and editable code viewer with line comments | apps/web/src/components/files/FilePreviewPanel.tsx:1319 | File tree, breadcrumbs, syntax-highlighted code editor, >1MB worker text viewer, and review comments | must | 3 | 1 click on any file chip or right-panel Files tab |
| F-043 | feature | Rendered Markdown, Mermaid, CSV/TSV table, and Jupyter notebook previews | apps/web/src/components/files/FileMarkdownPreview.tsx:16 | In-panel previews for Markdown (interactive task checkboxes), .mmd diagrams, CSV/TSV grids, and .ipynb | should | 3 | Also covers MermaidFilePreview.tsx, DelimitedTablePreview.tsx, NotebookPreview.tsx |
| F-044 | feature | Image, video, audio, and live HTML workspace file previews | apps/web/src/components/files/PreviewImage.tsx:7 | Zoom/pan workspace image viewer, video/audio media players, and sandboxed live-reload HTML preview | must | 3 | Also covers MediaVideoPlayer.tsx, AudioPreview.tsx, BrowserDocumentFrame.tsx:223 |
| F-045 | feature | Font specimen, archive directory, and SQLite database file previews | apps/web/src/components/files/FontFilePreview.tsx:7 | Previews .ttf/.otf/.woff/.woff2 font specimens, .zip/.tar/.gz/.dmg contents, and SQLite tables | should | 3 | Also covers BinaryFilePreview.tsx:7 |
| F-046 | feature | Exotic file preview: PDF document viewer | apps/web/src/components/files/PdfViewer.tsx:260 | In-app multi-page PDF.js document renderer with zoom and outline navigation | drop | 3 | ADR: open externally |
| F-047 | feature | Exotic file preview: EPUB e-book viewer | apps/web/src/components/files/EpubViewer.tsx:171 | In-app paginated EPUB book reader with chapter navigation and media overlays | drop | 3 | ADR: open externally |
| F-048 | feature | Exotic file preview: OpenXML Word (DOCX) | apps/web/src/components/files/office/WordDocument.tsx:26 | In-app client-side .docx Word document page layout and glyph renderer | drop | 3 | ADR: open externally |
| F-049 | feature | Exotic file preview: OpenXML Excel (XLSX) | apps/web/src/components/files/office/Spreadsheet.tsx:52 | In-app client-side .xlsx spreadsheet canvas grid and sheet tab viewer | drop | 3 | ADR: open externally |
| F-050 | feature | Exotic file preview: OpenXML PowerPoint (PPTX) | apps/web/src/components/files/office/Presentation.tsx:18 | In-app client-side .pptx slide deck vector and text renderer | drop | 3 | ADR: open externally |
| F-051 | feature | Exotic file preview: OpenDocument Text (ODT) | apps/web/src/components/files/extendedDocumentPreview.ts:470 | In-app client-side .odt OpenDocument Writer rich-text HTML preview | drop | 3 | ADR: open externally |
| F-052 | feature | Exotic file preview: OpenDocument Spreadsheet (ODS) | apps/web/src/components/files/extendedDocumentPreview.ts:479 | In-app client-side .ods OpenDocument Calc multi-sheet table preview | drop | 3 | ADR: open externally |
| F-053 | feature | Exotic file preview: OpenDocument Presentation (ODP) | apps/web/src/components/files/extendedDocumentPreview.ts:608 | In-app client-side .odp OpenDocument Impress slide deck preview | drop | 3 | ADR: open externally |
| F-054 | feature | Exotic file preview: Rich Text Format (RTF) | apps/web/src/components/files/extendedDocumentPreview.ts:801 | In-app client-side .rtf document control-word parser and HTML preview | drop | 3 | ADR: open externally |
| F-055 | feature | Pull request review workspace, stacked PRs, and AI review guide | apps/web/src/components/pullRequest/PullRequestsPage.tsx:202 | PR filters, saved views, summary/timeline/diff/AI-guide tabs, inline review comments, and merge actions | must | 3 | Also embedded in right panel via PullRequestDetailPanel.tsx |
| F-056 | feature | Issue tracker workspace and thread-to-issue linking | apps/web/src/components/issue/IssuesPage.tsx:211 | GitHub/Linear/Jira issue filtering, saved views, comments, and launching linked agent threads | must | 3 | Also embedded in right panel via IssueDetailPanel.tsx |
| F-057 | feature | Usage charts, composer quota indicator, and rate-limit recovery | apps/web/src/components/usage/UsagePage.tsx:186 | Provider cost/token charts, pooled quota bars in composer, auto-balance, and model price overrides | must | 3 | Also covers ComposerUsageLimits.tsx and UsageLimitRecoveryBanner.tsx |
| F-058 | feature | Workflow runs feed, step thread inspector, and definition editor | apps/web/src/components/workflows/WorkflowsPage.tsx:56 | Monitors multi-agent workflow runs, queue inbox, step logs, and edits workflow definition files | must | 3 | 1 click from sidebar when workflows exist |
| F-059 | feature | Hierarchical settings inheritance and live theme CSS/color editor | apps/web/src/components/settings/SettingsScopeContext.tsx:124 | Device, environment, project, and checkout setting scopes plus live ThemeEditorPanel customization | should | 3 | Also covers ThemeEditorPanel.tsx:335 |
| F-060 | feature | Multi-environment connection runtime, thread handoff, and guest sharing | apps/web/src/components/chat/ThreadHandoffDialog.tsx:33 | Simultaneous local/LAN/SSH/Tailscale/T3-Connect sessions, cross-machine thread handoff, and guest links | must | 3 | Also covers GuestShareControls.tsx:49 |
| F-061 | feature | UI internationalization (11 locales) and bidi text direction | apps/web/src/i18n/I18nProvider.tsx:10 | Translated copy across 11 locales, locale-aware timestamps, and automatic RTL/LTR paragraph direction | should | 3 | Covers en, de, es, fr, ja, ko, pl, pt-BR, ru, sv, zh |
| F-062 | feature | Voice dictation input and composer speech control | apps/web/src/components/chat/ComposerSpeechButton.tsx:122 | Microphone capture, AppleSpeech or cloud/environment STT transcription, and text-field dictation | drop | 3 | ADR: deferred past v1 |
| F-063 | feature | Global floating voice input indicator and consent flow | apps/web/src/components/chat/GlobalVoiceInputIndicator.tsx:16 | Floating recording level pill, transcription progress status, and microphone consent dialog | drop | 3 | ADR: deferred past v1 |
| F-064 | feature | Assistant message Read Aloud text-to-speech player | apps/web/src/components/chat/ReadAloudBar.tsx:21 | TTS audio playback bar with synchronized sentence/word highlighting and spoken math formatting | drop | 3 | ADR: deferred past v1 |
| F-065 | feature | Browser preview element-picker voice annotation | apps/web/src/components/preview/PreviewAnnotationSpeech.tsx:27 | Voice dictation bridge inside embedded browser preview element annotation editor | drop | 3 | ADR: deferred past v1 |
| F-066 | feature | Native OS application menu bar and localized accelerators | apps/desktop/src/window/DesktopApplicationMenu.ts:38 | Platform menu bar (App, File, Edit, View, Window, Help) rebuilt live on locale change | must | 4 | 1 click or accelerator in desktop shell |
| F-067 | feature | Window bounds persistence, detached thread pop-outs, and hold-to-quit | apps/desktop/src/window/DesktopWindow.ts:133 | Persists window geometry/display state, hosts pop-out thread windows, and shows QuitHoldOverlay | must | 4 | Also covers QuitHoldOverlay.tsx:52 |
| F-068 | feature | Desktop lifecycle, macOS dock reopen, and graceful child-tree shutdown | apps/desktop/src/app/DesktopLifecycle.ts:53 | Handles macOS dock activate reopen, bounds flush, and bounded SIGTERM/SIGKILL child cleanup | should | 4 | Electron has dock badge + menu bar (no system tray in apps/desktop) |
| F-069 | feature | Bundled local T3 server runner, login-shell hydration, and crash recovery | apps/desktop/src/backend/DesktopBackendManager.ts:777 | Spawns local and WSL server processes with user login-shell PATH and automatic crash restart | must | 4 | Core desktop host server supervisor |
| F-070 | feature | Native OS notifications and power-save keep-alive during active runs | apps/web/src/components/ThreadNotificationCoordinator.tsx:70 | Fires OS notifications on turn completion or pending approval and prevents sleep while running | should | 4 | Also covers RunningThreadKeepAlive.tsx |
| F-071 | feature | OS keychain SafeStorage encryption and native WebAuthn passkeys | apps/desktop/src/electron/ElectronSafeStorage.ts:14 | Encrypts connection catalog secrets via OS keychain and enables Clerk passkey sign-in | should | 4 | Also covers preload.ts:36 exposeClerkBridge({ passkeys: true }) |
| F-072 | feature | Cross-platform global SnapShot screen, window, and region capture | apps/desktop/src/snapShot/DesktopSnapShot.ts:190 | Global hotkey screen/region capture across macOS, Windows, and Linux Wayland/X11 compositors | should | 4 | Attaches captured PNG + source app metadata to active composer |
| F-073 | feature | Custom t3:// URL protocol handler, CLI activation broker, and legacy storage migration | apps/desktop/src/app/DesktopWebLinks.ts:18 | Registers t3:// deep links, single-instance CLI activation broker, and legacy localStorage import | should | 4 | Also covers DesktopAppActivationBroker.ts and preload.ts:40 |
