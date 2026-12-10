# t3-state

Headless shell and thread-detail state for the native desktop client. It has no UI: the GPUI
shell renders what it holds.

- `shell::ShellState` holds projects and their threads, fed by `orchestration.subscribeShell`.
- `thread::ThreadState` holds one thread's read-only timeline, fed by
  `orchestration.subscribeThread` and paged upward with `GET .../threads/:id/history`.
- `sync::{shell, thread}` are runtime-agnostic futures. They follow
  `t3_client::Supervisor::watch_session`, resubscribe on every new session, and run until the
  supervisor is dropped. `sync::load_earlier` loads one page of older history.
- `Store<T>` is a mutex plus a version counter and a listener. Readers borrow under a short lock,
  then wait on `Store::changed(seen)`. Nothing is copied out per change.

Phase 1 is read-only: there is no composer, no sending and no approvals.

## Design

- **Expanded frames only (D14).** The subscribe inputs never set `compactShell`, `compactIds`,
  `acceptCompactIds`, `acceptCompactItemBodies`, `acceptCompactTurnItems`, `acceptDedupedBodies`,
  `acceptDeferred*` or `acceptPrunedOffWindowMessages`. The history fetch sends none of
  `dedupeBodies`, `compactIds`, `compactItemBodies`, `deferWork` or `deferTurns`. A body that
  reports an id table anyway is rejected as a defect.
- **O(change) updates.** State is mutated in place. Each collection is a `Keyed<T>`, a `Vec` with
  an id index, so lookup, replace and append are O(1). A text delta appends to one string and
  touches one row. UTF-16 lengths (JS offsets) are cached per streaming entity, so the offset
  check is O(chunk). Local timeline rows are kept in (ordinal, id) order, so a new item's row is
  placed by scanning back from the newest row, which is O(1) for streamed items. The test
  `streaming_cost_does_not_grow_with_thread_length` applies 2,000 deltas in about the same time
  to a 5,001-message thread as to an 11-message one.
- **Change signals.** `Store::version` moves once per applied batch.
  `ThreadState::structure_version` moves only when rows are inserted, removed or reordered.
  `VisibleRow::rev` records the revision at which each row last changed, so a list view
  re-measures only rows it has not seen.
- **Turn items** are stored once, in `Projection::turn_items`. A local timeline row
  (`RowBody::Local`) points at the item by id. Inherited and synthetic rows own their copy. A
  turn-item type this client does not know becomes `RowBody::Unknown(tag)`: it is skipped, never
  fatal.
- **Decoding.** Items go through the generated t3-contracts types. Turn-item arrays are split
  out first and decoded by their `type` tag, so one unknown type cannot fail a snapshot. Thread
  events whose type is unknown decode as `OrchestrationV2UnknownThreadStreamEvent`, which rejects
  every known tag. Their sequence advances the cursor and nothing else happens. A known event or
  shell item that fails to decode is a defect, never silently skipped.

## Ported rules

Paths are relative to `packages/client-runtime/src` unless they start with `packages/`.

| Rule                                                                                                                                                                                                                                                                                                             | TS source                                                                                            |
| ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------- |
| Durable subscription: resubscribe on every new session; transport failure retries on the same session after `base·2ⁿ` (n never resets); an expected failure retries the same way unless it is an authorization failure; the retry count resets on the first item; a defect goes to the owner; an interrupt parks | `rpc/client.ts:315-523`, `rpc/client.ts:144-146`                                                     |
| Retry delay `min(base·2ⁿ, 30 s)`                                                                                                                                                                                                                                                                                 | `rpc/client.ts:152-155`                                                                              |
| Shell input: `acceptShellDeltas`, `requestCompletionMarker`, and `afterSequence` only when rows came from a server snapshot                                                                                                                                                                                      | `state/shell.ts:1180-1195`                                                                           |
| Shell batch apply: deltas flush before a snapshot or `synchronized`; `snapshot-required` discards the flush and reloads                                                                                                                                                                                          | `state/shell.ts:509-706`                                                                             |
| A `thread.patched` for a missing active thread discards the whole flush and reloads                                                                                                                                                                                                                              | `state/shell.ts:530-535`                                                                             |
| Deltas at or below the cursor are skipped                                                                                                                                                                                                                                                                        | `state/shell.ts:537-540`                                                                             |
| `synchronized` with no snapshot reloads; `throughSequence` advances only while waiting, on a resumed attempt, with no authoritative snapshot this attempt, and past the current cursor                                                                                                                           | `state/shell.ts:599-627`, `state/shell.ts:177`                                                       |
| Snapshot install keeps known `repositoryIdentity`; an enrichment snapshot (`resolvedRepositoryIdentityRoots`) merges identities only                                                                                                                                                                             | `state/shellReducer.ts:71-121`                                                                       |
| Shell row deltas: project updated/removed, thread updated/patched/removed by location                                                                                                                                                                                                                            | `state/shellReducer.ts:161-222`, `state/shellReducer.ts:288-325`                                     |
| Shell sync watchdog: 30 s without `synchronized` reloads with an error                                                                                                                                                                                                                                           | `state/shell.ts:148`, `state/shell.ts:440-480`                                                       |
| Shell defect: error, wait `250 ms·2ⁿ`, reload; clean EOF while waiting reloads with an error; the defect count resets after each applied batch                                                                                                                                                                   | `state/shell.ts:1203-1253`                                                                           |
| Thread input: `afterSequence` when data is held and no snapshot is forced, `requestCompletionMarker`, `acceptBoundedSnapshot`, `acceptTextDeltas` while resyncs < 2                                                                                                                                              | `state/threads.ts:1572-1603`                                                                         |
| Catch-up items are held until the completion marker, so a replay renders once; a live status drops to synchronizing while behind                                                                                                                                                                                 | `state/threads.ts:876-944`                                                                           |
| Sequenced items at or below the cursor are skipped                                                                                                                                                                                                                                                               | `state/threads.ts:575-598`                                                                           |
| Batch apply: unknown events advance the cursor; deletion clears the thread; a text-delta mismatch stops the batch without committing it                                                                                                                                                                          | `state/threads.ts:600-760`                                                                           |
| Text-delta mismatch: force a snapshot; after 2 resyncs stop accepting deltas; later resyncs wait `250 ms·2^(n-3)`                                                                                                                                                                                                | `state/threads.ts:84`, `state/threads.ts:788-820`                                                    |
| Snapshot install with history meta (`historyCursor`, `hasMoreHistory`, `latestLocalTurnOrdinal`), or a history reset                                                                                                                                                                                             | `state/threads.ts:124-138`, `state/threads.ts:856-871`                                               |
| `synchronized` marks live                                                                                                                                                                                                                                                                                        | `state/threads.ts:843-854`                                                                           |
| Disconnect and stream error keep data, marked stale (TS `cached`)                                                                                                                                                                                                                                                | `state/threads.ts:436-471`                                                                           |
| Thread defect: force a snapshot; a resumed attempt retries at once, otherwise error and wait `250 ms·2ⁿ`                                                                                                                                                                                                         | `state/threads.ts:1471-1475`, `state/threads.ts:1608-1622`                                           |
| Expected failure: error, retry after 250 ms                                                                                                                                                                                                                                                                      | `state/threads.ts:1623-1627`                                                                         |
| Bounded snapshot: restore local visible items omitted from `turnItems`                                                                                                                                                                                                                                           | `packages/shared/src/orchestrationV2BoundedSnapshot.ts:30-47`                                        |
| Projection events: thread, visit, run, attempt, node, subagent, provider session/thread/turn, runtime request, message, turn item, plan, checkpoint, handoff, transfer                                                                                                                                           | `state/orchestrationV2Projection.ts:318-525`                                                         |
| `turn-item.updated`: keep `deferredWork`, keep streamed reasoning while `textOmitted`, drop unloaded history in a bounded window, show or hide the row                                                                                                                                                           | `state/orchestrationV2Projection.ts:467-512`                                                         |
| Partial-window drop rule                                                                                                                                                                                                                                                                                         | `state/orchestrationV2Projection.ts:162-209`                                                         |
| Visible-row upsert and ordered insertion                                                                                                                                                                                                                                                                         | `state/orchestrationV2Projection.ts:211-275`                                                         |
| A run leaving the queue restores its queued user items                                                                                                                                                                                                                                                           | `state/orchestrationV2Projection.ts:281-302`                                                         |
| Hidden rows: rolled-back runs, held queued input, superseded interrupt results                                                                                                                                                                                                                                   | `state/orchestrationV2Projection.ts:119-139`, `packages/shared/src/orchestrationV2Timeline.ts:51-81` |
| Text deltas for message, turn item and plan, with their mirrors                                                                                                                                                                                                                                                  | `state/orchestrationV2Projection.ts:527-710`                                                         |
| History fetch (expanded)                                                                                                                                                                                                                                                                                         | `state/threadHistoryHttp.ts:14-54`                                                                   |
| History page merge: interleave older rows, older subagents, older messages, messages restored from turn items, then page meta                                                                                                                                                                                    | `state/threadHistoryMerge.ts:101-129`, `:151-295`, `:297-464`, `:467-609`                            |
| A page that arrives after a newer snapshot is dropped                                                                                                                                                                                                                                                            | `state/threads.ts:1237-1307`                                                                         |

## Deliberate differences

- Rows are replaced even when equal. TS skips equal rows (`sameData`) to save React renders;
  here a reader compares `VisibleRow::rev` and `Store::version` instead.
- ISO timestamps are compared as strings. Effect encodes one fixed-width UTC format, so string
  order is time order. Ordinal ties compare ids by byte, not `localeCompare`.
- A thread or shell subscription that parks (interrupt, auth failure, clean EOF) marks its data
  stale, because no live subscription confirms it any more.

## Not ported (Phase 1 does not render it)

- `pull-request-link-updated` applies as a no-op that still advances the cursor.
- Compact and deduped bodies, deferred turns and work, pruned off-window messages, and history
  gaps, seams, detached and work-view pages.
- HTTP snapshot fallbacks, the persistence cache, the server identity check on resume, and
  archived or older-settled shell paging (`omitOlderSettled` is never sent, so the snapshot
  carries every thread).

## Tests

```sh
. /path/to/toolchain/env.sh
cargo test --manifest-path apps/desktop-gpui/Cargo.toml -p t3-state
# Live, against a disposable server on an isolated temp home (needs `vp i`):
T3_STATE_IT=1 cargo test --manifest-path apps/desktop-gpui/Cargo.toml -p t3-state --test live -- --nocapture
```

The live test starts `apps/server/src/bin.ts` with `--base-dir` under `$TMPDIR` and
`--dev-url`, which registers the free `Replay (dev)` provider. It never touches
`~/.t3/userdata` and kills only the child it spawned. It adds a project and runs Replay turns
through the server's own CLI. The shell and the thread follow live. The test then drops the
socket, sends a turn while the client is away, and checks that the resumed timeline and
messages equal a fresh load, with no duplicates.
