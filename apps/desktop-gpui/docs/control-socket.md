# GPUI debug control socket

Status: **spec, not implemented**. The GPUI app implements it (plan decision 6); the client side already
exists in [`bench/drivers/gpui.mjs`](../bench/drivers/gpui.mjs), tested against a fake server in
[`bench/test/gpui-driver.test.mjs`](../bench/test/gpui-driver.test.mjs).

One protocol serves three callers: the Phase 1 benchmark driver, L3 component/integration tests and L4 end-to-end
tests. A native GPUI window has no CDP, so this socket is the only way to read the view tree, inject input and
get per-frame timings out of the app.

## Principles

- **Never shipped.** Compile the listener only with the non-default `control-socket` Cargo feature, and start
  it only when `T3_GPUI_CONTROL_SOCKET` is set. Packaging builds enable the `distribution` feature, and the app
  crate carries `#[cfg(all(feature = "distribution", feature = "control-socket"))] compile_error!("control-socket
  must not ship");`, so any direct or transitive activation fails the compile. The packaging script also runs
  `cargo tree -e normal,build -f '{p} {f}' -p <app> --features distribution --target <triple>` with the exact
  packaging flags and fails if any line lists `control-socket`. `-f '{p} {f}'` prints the root crate's resolved
  features (the default format omits them) and `-e normal,build` keeps dev-dependencies from false-positiving.
  Because workspace builds unify features, the app crate also declares
  `distribution = ["t3-server-host/distribution"]` (t3-server-host refuses `distribution` together with its
  harness-only `test-support`), and `scripts/check-distribution-features.sh` must pass before packaging.
  Package only the output of that checked build. The benchmark's `--release --features control-socket` binary
  measures the release render path plus an idle listener; it is never distributed.
- **Real input path.** `act`, `scroll` and `type` inject events at the platform event boundary, the same place an
  OS event enters (`NSEvent` → GPUI window → handlers). They never call view methods directly. Otherwise the
  benchmark would skip input handling and the tests would skip focus and hit-testing.
- **Same clock for measurements.** All durations are `f64` milliseconds from a monotonic clock
  (`std::time::Instant`).
- **Same-user control only.** A connection can fully drive the app. Enforce both filesystem restrictions and
  kernel peer credentials; do not set the variable outside tests and benchmarks.

## Transport

- Unix domain stream socket. Path comes from the environment variable `T3_GPUI_CONTROL_SOCKET`, which the caller
  sets. The benchmark puts it inside its run directory (`<runDir>/ctl.sock`), tests inside their temp dir.
- macOS limits socket paths to 103 bytes. The app fails to start the listener with a clear stderr line
  (`control socket path too long (N > 103): <path>`) rather than truncating; callers keep temp roots short.
- Before listening, `lstat` the parent and refuse unless it is a real directory (not a symlink), owned by the
  effective uid and not group- or other-writable. Use its canonical path and hold a directory descriptor for
  file operations. The driver starts in a fresh run directory and refuses an occupied socket name.
- Bind with **umask `0o177`** so the socket is never more permissive than `0600`; `chmod` after bind is too late.
  The mask is process-wide: set it before starting any threads, `bind()`, then immediately restore the previous
  mask, so later directories and the spawned server are not created `0600`. Restore it on the `bind()` error path
  too (an RAII guard). Never unlink a pre-existing entry unless `lstat`
  identifies a socket owned by the effective uid and it is stale (no listener). Never follow symlinks or replace
  files. On exit unlink only the socket this process bound, checking its device and inode.
- On every accept, verify the peer's effective uid against the app's effective uid with `getpeereid` on macOS/BSD
  or `SO_PEERCRED` on Linux. Drop the connection **before hello or any command** on mismatch, lookup failure,
  or lack of platform support. A uid or pid in JSON is not authentication.
- **Framing: newline-delimited JSON (NDJSON).** One JSON value per line, UTF-8, terminated by `\n`. JSON itself
  never contains a raw newline, so no length prefix is needed. Maximum line length is 16 MiB in either direction;
  a longer line is a `bad_request` and the connection stays usable once the line ends.
- One connection is the normal case. The app accepts more (tests may keep one open while a tool inspects), and
  executes the commands of a connection strictly in order. Commands that measure (`scroll`, `type`) are exclusive
  across connections; a second one returns `busy`.
- On connect the app first sends one **hello** line (no request needed), then answers requests.

```json
{
  "event": "hello",
  "protocol": 1,
  "app": "t3-gpui",
  "version": "0.1.0",
  "build": "release+control-socket",
  "pid": 48211,
  "gpui": "531fd5df",
  "os": "macOS 26.0"
}
```

`protocol` is an integer; a client that does not know the value stops. Fields may be added within a protocol
version; clients ignore unknown fields.

## Requests and responses

Request, one line:

```json
{ "id": 7, "cmd": "tree", "params": { "root": "timeline", "depth": 1 } }
```

- `id`: integer or string, chosen by the client, echoed back. Unique among the connection's in-flight requests.
- `cmd`: command name from the table below.
- `params`: object; omit when the command takes none.

Success response, one line:

```json
{ "id": 7, "ok": true, "result": {} }
```

Error response, one line:

```json
{
  "id": 7,
  "ok": false,
  "error": {
    "code": "not_found",
    "message": "no node with id \"thread-row:abc\"",
    "details": { "id": "thread-row:abc" }
  }
}
```

`error.code` is one of:

| code               | Meaning                                                                                         |
| ------------------ | ----------------------------------------------------------------------------------------------- |
| `bad_request`      | Line was not valid JSON, or `params` failed validation. `id` is `null` if it could not be read. |
| `unknown_command`  | `cmd` is not in this table. `details.known` lists the commands.                                 |
| `not_found`        | An `id`/selector matched no node.                                                               |
| `not_actionable`   | Node exists but cannot take the action (disabled, scrolled out of view, wrong role).            |
| `timeout`          | A `wait`/`ready`/`type` deadline passed. `details` carries the last observed state.             |
| `busy`             | A measuring command is already running on another connection.                                   |
| `path_not_allowed` | `screenshot.path` is outside the socket's directory.                                            |
| `unsupported`      | The build or platform cannot do this (for example `gpuTimeMs` without Metal timestamps).        |
| `internal`         | App bug. `message` is for humans; the app also logs it to stderr.                               |

`message` is human text and not a contract; branch on `code`.

## Node ids

Ids are **stable**: derived from domain ids, never from list indices, pointers or render order. The same logical
element has the same id across frames, relaunches and clients.

| Element                     | Id                                         |
| --------------------------- | ------------------------------------------ |
| Window                      | `window`                                   |
| Sidebar, thread list        | `sidebar`, `thread-list`                   |
| One thread in the sidebar   | `thread-row:<threadId>`                    |
| Timeline scroller           | `timeline`                                 |
| One message / timeline item | `message:<messageId>`, `item:<turnItemId>` |
| Composer text input         | `composer`                                 |
| Send button                 | `composer-send`                            |
| Dialog / menu               | `dialog:<name>`, `menu:<name>`             |

Anything else gets `<role>:<stable-key>` with a key the feature owns. Two nodes never share an id. Ids are opaque
strings to clients; `:` is only a convention.

## Commands

### `ping`

Params: none. Result: `{"timeMs": <number>}` (monotonic ms since process start). Used for liveness and RTT.

### `ready`

Blocks until the app is **interactive**: the thread list has rendered at least one thread row (not just a project header), and the composer can take
focus (a `focus` on it would succeed). This is the cold-start signal; the driver times spawn → response itself.

Params: `{"timeoutMs": 120000}` (default 120000).

```json
{
  "id": 1,
  "ok": true,
  "result": {
    "interactiveMs": 412.7,
    "viewport": { "width": 1100, "height": 780, "scaleFactor": 2 },
    "displayHz": 120.0,
    "versions": { "gpui": "531fd5df", "server": "0.0.0" }
  }
}
```

- `interactiveMs`: monotonic ms from process start to the moment the condition became true (the app records the
  instant, so it is exact even if `ready` is sent late). Reported next to the driver's wall-clock measurement.
- `viewport`: logical px of the window content area. The benchmark requires 1100×780 at scale 2 (see
  [README](../bench/README.md#driver-contract)); the app opens at that size by default and `T3_GPUI_WINDOW_SIZE=WxH`
  overrides it for tests.
- `displayHz`: measured presentation rate over the last second, or `null` if not measurable.

### `tree`

Returns the semantic view tree (what an accessibility client would see), not the render tree.

Params (all optional):

```json
{ "root": "timeline", "depth": 2, "visibleOnly": true, "include": ["bounds", "state", "text"] }
```

- `root`: id of the subtree root; default `window`.
- `depth`: levels below root; default unlimited; `0` returns the root only (cheap polling, e.g. scroll position).
- `visibleOnly`: skip nodes with no intersection with the viewport; default `false`. Virtualized lists only ever
  contain realized rows, with the totals in `virtual`.
- `include`: optional fields to emit; default all. `id`, `role`, `label` are always present.

Result:

```json
{
  "revision": 1043,
  "viewport": { "width": 1100, "height": 780, "scaleFactor": 2 },
  "root": {
    "id": "timeline",
    "role": "scrollarea",
    "label": "Messages",
    "bounds": { "x": 260, "y": 48, "width": 840, "height": 640 },
    "state": { "focused": false, "hovered": true, "disabled": false },
    "scroll": {
      "offsetY": 18211.5,
      "contentHeight": 18851.5,
      "viewportHeight": 640,
      "atStart": false,
      "atEnd": true
    },
    "virtual": { "count": 5000, "firstIndex": 4964, "realized": 36 },
    "children": [
      {
        "id": "message:m-4999",
        "role": "listitem",
        "label": "Assistant message",
        "text": "## Summary\n\nI split the …",
        "bounds": { "x": 260, "y": 210, "width": 840, "height": 132 },
        "state": { "focused": false, "hovered": false, "disabled": false },
        "children": []
      }
    ]
  }
}
```

- `role` is one of: `window`, `region`, `list`, `listitem`, `button`, `textbox`, `text`, `heading`, `code`,
  `image`, `scrollarea`, `tab`, `dialog`, `menu`, `menuitem`, `separator`, `status`, `progress`.
- `label`: accessible name (never empty for interactive roles). `text`: current text content, truncated to 4096
  chars with `"textTruncated":true`.
- `bounds`: logical px, origin top-left of the window content area.
- `state`: booleans `focused`, `hovered`, `disabled`, plus when meaningful `selected`, `expanded`, `checked`, `busy`.
- `scroll`: present on scrollable nodes. `atEnd` means within 2 logical px of the end. On a virtualized list
  `contentHeight` is an estimate (see `scroll` below).
- `revision`: integer that increases whenever the tree changes; two equal revisions mean an equal tree.

### `act`

Performs one user action through the real input path and returns once the app has handled the event and the next
frame has been drawn (so a following `tree` sees its effect).

Params:

```json
{"action":"click","target":"thread-row:abc"}
{"action":"focus","target":"composer"}
{"action":"keys","keys":["cmd+k","Enter"]}
{"action":"text","target":"composer","text":"hello"}
```

| `action` | Fields                                                                                                       | Notes                                                                                                    |
| -------- | ------------------------------------------------------------------------------------------------------------ | -------------------------------------------------------------------------------------------------------- |
| `click`  | `target`, optional `button` (`left`/`right`/`middle`), `count` (1–3), `modifiers`                            | Clicks the center of the node's visible bounds.                                                          |
| `hover`  | `target`                                                                                                     | Moves the pointer there.                                                                                 |
| `focus`  | `target`                                                                                                     | Same as clicking a focusable node; `not_actionable` if it cannot take focus.                             |
| `keys`   | `keys`: array of chords like `"cmd+k"`, `"shift+Enter"`, `"Escape"`, `"a"`; optional `target` to focus first | One down+up per chord, in order.                                                                         |
| `text`   | `text`, optional `target` to focus first                                                                     | Inserts text through the text-input (IME) path in one commit; no per-key events. Use `type` for latency. |

Result: `{"treeRevision": 1044}`.

### `scroll`

Scrolls a scroll area with a **wheel gesture** and returns per-frame timings. Blocks until the gesture has been
delivered and the content has stopped moving.

Params:

```json
{ "target": "timeline", "distancePx": -6000, "velocityPxPerSec": 6000, "source": "wheel" }
```

- `distancePx`: signed content distance. **Negative scrolls towards the start** (older messages, up), positive
  towards the end. The benchmark's first gesture is `-6000` from the bottom.
- `velocityPxPerSec`: positive number. The app delivers one wheel event per display refresh with
  `delta = velocity × dt`, `dt` being the time since the previous event (no easing, no momentum), until
  `distancePx` is consumed. `source`: `"wheel"` (default, discrete wheel events) or `"trackpad"` (continuous
  phases `began`/`changed`/`ended` with the same deltas).
- Pointer position: the center of the target's visible bounds.

Result:

```json
{
  "scrolledPx": 5998.5,
  "frames": 721,
  "frameWorkMs": [1.9, 2.1, 1.4],
  "frameIntervalMs": [8.3, 8.4, 8.3],
  "frameWorkMethod": "display-sync-off",
  "gpuTimeMs": [0.9, 1.1, 0.8],
  "offsetBeforePx": 18211.5,
  "offsetAfterPx": 12213.0,
  "contentHeightBeforePx": 18851.5,
  "contentHeightAfterPx": 18851.5
}
```

- One entry per frame **in which the scroll offset changed**, in order; `frameWorkMs`, `frameIntervalMs` and
  `gpuTimeMs` all have `frames` entries.
- **`frameWorkMs`**: CPU time from the start of the frame's draw to the return of the last Metal command-buffer
  commit for that frame. It includes input handling folded into the frame, layout, paint (scene building) and
  encode/commit. It **excludes** waiting for vsync, for the drawable, and any idle time between frames.
  (Electron's counterpart is main-thread rAF start to the first task after paint; see the bench README.)
  GPUI's own draw interval ends after the commit and contains `CAMetalLayer.nextDrawable`, which blocks on the
  display's vsync once the layer's drawables are in flight, so the raw interval is bimodal. For the duration of a
  measuring command (`scroll`, `type`) the app therefore sets `displaySyncEnabled = NO` on the window's layer and
  restores the previous value when the command ends or the connection drops, so `nextDrawable` does not wait for
  vsync; GPUI itself is not patched. Frame pacing still follows the display link, so `frameIntervalMs` is
  unchanged.
- **`frameWorkMethod`**: how `frameWorkMs` was obtained: `"display-sync-off"` (the above) or `"raw"` (the layer
  could not be changed, or the environment variable `T3_GPUI_FRAME_WORK_METHOD=raw` asked for the unmodified
  interval, for before/after comparison). A driver must not mix methods within one gate statistic.
  `frameWorkRawMs` (the unadjusted series) would be present only if a method corrected the series after the
  fact; neither method here does, so it is omitted.
- **`frameIntervalMs`**: time between the starts of consecutive frame draws, whether or not the previous frame
  scrolled. If there is no preceding draw in the recording, the first interval starts at the gesture's first
  input dispatch. It is reported but does not gate.
- **`gpuTimeMs`**: optional. GPU execution time of the frame's command buffer; `null` entries or an omitted field
  when the platform cannot supply it. Reported only.
- `scrolledPx` is the sum of absolute offset changes across counted frames.
- `contentHeight*` is an **estimate**: the list virtualizes, so only realized rows have measured heights and the
  rest use a running average. It can change as rows are measured (a scroll through unmeasured rows moves it) and
  is exact only when every row is realized. `offsetY` is relative to that estimate; use `atStart` and `atEnd`
  for absolute positions.
- If the node is not scrollable: `not_actionable`.

Pagination: when scrolling towards the start loads older items, `contentHeightAfterPx` grows. The benchmark
polls `tree{root:"timeline",depth:0}` between gestures to wait for that; `scroll` itself does not wait.

### `type`

Types characters into a text input one key at a time and returns key→paint latency for each.

Params:

```json
{ "target": "composer", "text": "the quick brown fox", "gapMs": 30, "maxPaintWaitMs": 500 }
```

For each character the app injects key-down (with text) and key-up through the real input path, waits until the
character has been painted or `maxPaintWaitMs` passes, then sleeps `gapMs` before the next key (so samples never
overlap). The target is focused first if it is not.

Result:

```json
{
  "latenciesMs": [3.1, 2.8, 3.4],
  "timedOut": [],
  "frameWorkMethod": "display-sync-off",
  "treeRevision": 1100
}
```

- `latenciesMs[i]`: monotonic time from the key-down event being handed to the window to the end of the commit of
  the first frame that contains the character. It excludes the OS-to-app hop and display latency, as the Electron
  figure does. A character that never painted within `maxPaintWaitMs` is recorded as `maxPaintWaitMs` and its index
  appears in `timedOut`.
- `text` must be non-empty and ≤ 10 000 chars.
- `frameWorkMethod` reports the presentation method in effect while typing, as for `scroll`.

### `screenshot`

Params: `{"path":"/canonical/socket/dir/shot.png","region":"timeline"}`. `region` is an optional node id;
default is the whole window. The app renders the current frame to PNG at device resolution.

For **every filesystem path parameter**, require a direct child of the socket directory. Reject `..` components
before normalization, symlink components, and paths whose canonical parent is not the verified directory.
For output files the leaf must not exist: use `openat` on the held directory descriptor with the validated
basename, `O_WRONLY | O_NOFOLLOW | O_CREAT | O_EXCL` and mode `0600`, then write via that descriptor. Never
reopen the pathname, overwrite an existing file, or rely on a string prefix or a prior existence check.
Return `path_not_allowed` without writing on rejection.

Result: `{"path":"…","width":2200,"height":1560,"scaleFactor":2}`.

### `wait`

Blocks until a predicate over the tree holds. The app evaluates it on every tree revision change (not by
polling on a timer), so waiting is cheap and exact.

Params:

```json
{
  "predicate": {
    "all": [
      { "exists": { "id": "timeline" } },
      { "state": { "target": "timeline", "scroll.atEnd": true } },
      { "not": { "exists": { "role": "progress" } } }
    ]
  },
  "timeoutMs": 10000
}
```

Predicate grammar:

| Form                                           | True when                                                        |
| ---------------------------------------------- | ---------------------------------------------------------------- |
| `{"exists": Selector}`                         | at least one node matches                                        |
| `{"count": {"selector": Selector, "gte": n}}`  | number of matches ≥ `n` (also `lte`, `eq`)                       |
| `{"state": {"target": id, "<key>": value, …}}` | every listed `state`/`scroll.*` key of the node equals the value |
| `{"text": {"target": id, "contains": s}}`      | node text contains `s` (also `equals`)                           |
| `{"idle": {"quietMs": n}}`                     | no frame has been drawn for `n` ms                               |
| `{"all": [P…]}`, `{"any": [P…]}`, `{"not": P}` | boolean combinations                                             |

`Selector` is `{"id": "…"}` or `{"role": "…", "label": "…"}` (`label` optional, exact match; `labelMatches`
takes a regex).

Result: `{"matched":true,"elapsedMs":182.4,"treeRevision":1120}`. On timeout: error `timeout` with
`details.lastTreeRevision`.

## Using it from the benchmark

| Driver contract             | Socket calls                                                                                                                                                   |
| --------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `launch()`                  | spawn the app with `T3_GPUI_CONTROL_SOCKET=<runDir>/ctl.sock`; connect when the file appears                                                                   |
| `waitInteractive()`         | `ready`                                                                                                                                                        |
| `viewport()`, `displayHz()` | from the `ready` result                                                                                                                                        |
| `openBigThread()`           | `tree{root:"thread-list"}` for the first row, `act click` it, then poll `tree{root:"timeline",depth:0}` until `contentHeight > 2 × viewportHeight` and `atEnd` |
| `scroll()`                  | repeated `scroll` gestures, `tree{depth:0}` polling for pagination, per [README](../bench/README.md)                                                           |
| `typeKeys()`                | `type` with the contract alphabet                                                                                                                              |

## Using it from tests

L3/L4 tests start the app with the variable pointing into their temp dir and drive it with `wait`, `act`,
`tree` and `screenshot`. They should select by id or role+label, never by bounds, and `wait` for an outcome
instead of sleeping.

## Versioning

`hello.protocol` is bumped only for breaking changes (removed or re-typed fields, changed semantics). New
commands and new optional fields do not bump it.
