# ADR 0011: Where a preview tab runs

## Status

Accepted for v1: inline wry on macOS and Windows; system browser on Linux unless the Phase 3 spike passes. Automation of a visible local tab is a separate Phase 3 gate.

## Context

The runtime is part of a tab's identity. Electron can attach a debugger to the guest the user sees (`apps/desktop/src/preview/DesktopBrowserHost.ts:180-189`); the web client can instead display a server tab by environment, thread and tab ID (`apps/web/src/components/preview/PreviewView.tsx:1080-1096`). Two browsers pointed at the same URL do not share a DOM, form state or login.

Tab lifecycle belongs to the desktop manager (`apps/desktop/src/preview/Manager.ts:1875-1890`). The allowed zoom steps come from `packages/contracts/src/preview.ts:127-132`; the manager applies the factor to a live guest and updates the tab even if the guest isn't attached (`apps/desktop/src/preview/Manager.ts:2617-2629`). Keep this split: GPUI owns tab state and applies the selected step with [wry's `zoom`](https://docs.rs/wry/0.58.2/wry/struct.WebView.html#method.zoom).

## Decision

**Keep the existing server runtime for server tabs. For local interactive previews, embed the OS engine only where the host can drive it.** Do not ship a second Chromium distribution or a detached GTK window.

| Local host | v1 behavior |
| --- | --- |
| macOS | Use wry `build_as_child` to attach a WKWebView subview to the GPUI window. |
| Windows | Use `build_as_child` to attach a WebView2 child to the GPUI HWND. |
| Linux | Offer **Open in system browser** for user-selected, reachable HTTP(S) preview URLs. No inline child by default, including on X11. The external tab belongs to the browser, not T3's profile or automation. |

**Why Linux is gated.** [wry 0.58.2 `build_as_child`](https://docs.rs/wry/0.58.2/wry/struct.WebViewBuilder.html#method.build_as_child) accepts only X11 handles on Linux. Even there, webkit2gtk needs `gtk::init` and `gtk::main_iteration_do` alongside the host loop. GPUI's [X11](https://docs.rs/gpui/0.2.2/src/gpui/platform/linux/x11/client.rs.html) and [Wayland](https://docs.rs/gpui/0.2.2/src/gpui/platform/linux/wayland/client.rs.html) clients run calloop, not a GTK main loop. wry's Wayland suggestion (`build_gtk` in a `gtk::Fixed`) requires a GTK container; a GPUI Wayland handle is not one.

**Phase 3 Linux pass/fail.** In a real GPUI window, demonstrate X11 loading an interactive page while a bounded, nonblocking GTK pump on the UI thread lets both a page timer and GPUI input progress. Resize, change scale, switch tabs, cover the child with a modal, transfer focus both ways, then repeatedly close/reopen it. Check for stale pixels, lost input, crashes and idle busy-polling. On native Wayland demonstrate a supported hosting path with the same tests, or explicitly scope the result to X11 and verify the labeled system-browser fallback on Wayland. Demonstrate profile isolation before enabling any inline backend. Missing X11 evidence or an untested Wayland story leaves **all Linux** on the fallback; X11 success never implies Wayland embedding.

### Bounds, focus and commands

Create and destroy the child on the GPUI foreground thread using the [window handle](https://docs.rs/gpui/0.2.2/gpui/struct.Window.html#impl-HasWindowHandle-for-Window). The preview element records its pane rectangle during layout/prepaint. On that same thread, coalesce changes to position, size, scale and visibility; call [`set_bounds`](https://docs.rs/wry/0.58.2/wry/struct.WebView.html#method.set_bounds) in parent-relative logical units, not desktop screen coordinates. Hide inactive children and hide the active one before showing overlapping GPUI menus or modals; do not rely on painting over it.

Entry by click or keyboard transfers native focus to the child; leaving, hiding or closing it calls [`focus_parent`](https://docs.rs/wry/0.58.2/wry/struct.WebView.html#method.focus_parent) and restores the intended GPUI focus handle. On macOS arbitrate in AppKit's [key-equivalent dispatch](https://developer.apple.com/documentation/appkit/nsresponder/performkeyequivalent%28with:%29), not a GPUI-only key listener. Handle only reserved window commands there (e.g. command palette, switch/close tab), dispatch once and mark handled. Otherwise decline the chord so the focused WKWebView retains editing, selection, Cmd+C/V and IME input; do not replay events into both responders. Verify the chords inside a page field, in GPUI and in a covering modal.

### Navigation and storage

- For [`with_navigation_handler`](https://docs.rs/wry/0.58.2/wry/struct.WebViewBuilder.html#method.with_navigation_handler), parse the destination. Allow only HTTP/HTTPS with a host, or exactly `about:blank`. Reject malformed URLs and every other scheme. Apply the rule to initial loads, redirects and new-window requests; deny unmanaged popups. Rejection never launches an OS handler. Electron's `NEVER_EXTERNAL_PROTOCOLS` is a denylist for **openExternal prompts**, not for in-tab navigation (`apps/desktop/src/preview/BrowserSession.ts:43-64`, `apps/desktop/src/preview/BrowserSession.ts:413-424`).
- Give untrusted pages no T3 IPC, credentials, filesystem protocol or privileged preload. For HTML files preserve the web viewer's opaque-origin sandbox (`apps/web/src/components/files/BrowserDocumentFrame.tsx:154-160`): use an isolated ephemeral viewer with a sandboxed document, not a credentialed T3 origin. If containment or ephemeral storage cannot be established, show source. Never hand a credential-bearing asset URL to the system browser.
- **Windows:** give each T3 preview profile its own user-data directory via [`WebContext::new(Some(dir))`](https://docs.rs/wry/0.58.2/wry/struct.WebContext.html#method.new); share that context only within the profile. For private views require a runtime supporting [`with_incognito(true)`](https://docs.rs/wry/0.58.2/wry/struct.WebViewBuilder.html#method.with_incognito) (WebView2 101.0.1210.39+); it ignores the context and does nothing on older runtimes. Fail closed rather than promise a private session there.
- **macOS:** `WebContext`'s directory is not a WKWebView profile. On macOS 14+ persist a stable, distinct 16-byte identifier per T3 profile using [`WebViewBuilderExtDarwin::with_data_store_identifier`](https://docs.rs/wry/0.58.2/x86_64-apple-darwin/wry/trait.WebViewBuilderExtDarwin.html#tymethod.with_data_store_identifier). For private tabs, or on older macOS without named stores, use a nonpersistent store (`with_incognito(true)`), never the shared default store. **Regression:** older macOS profiles lose logins across launches. Test sentinel cookies/storage across profiles and restart.
- **Linux:** external previews use the user's browser profile, not an isolated T3 store. Do not expose T3 profile/import controls for them or assume Windows directory semantics for a future GTK backend.

### Shared-tab automation: must resolve in Phase 3

`preview_open` promises to show the chosen tab; `preview_snapshot` and `preview_act` address its state (`apps/server/src/mcp/toolkits/preview/tools.ts:77-81`, `apps/server/src/mcp/toolkits/preview/tools.ts:148-150`, `apps/server/src/mcp/toolkits/preview/tools.ts:169-172`). A headless browser opened behind a wry child would put the **agent and user on different pages**. Do not silently reroute requests, replay cookies into a second runtime or claim an external browser is controllable.

Phase 3 must demonstrate that a user edit is visible in the agent snapshot, an agent click is visible in the same tab, and switching/closing tabs cannot target another guest. Either supply an adapter for the actual visible child or offer an explicit switch to a **visible** server-streamed tab that both parties then use, explaining that local page state does not transfer. Until resolved, report local/external automation as unsupported; tools on an explicitly selected server tab continue to target that tab.

### Electron features that regress or are deferred with wry

| Feature and current implementation | Local v1 decision |
| --- | --- |
| Passkeys (`apps/desktop/src/preview/PasskeyBackend.ts:3-17`, `apps/desktop/src/preview/PasskeyBackendMac.ts:34-51`, `apps/desktop/src/preview/PasskeyBridge.ts:200-212`) | Defer T3's ceremony bridge. Offer the system browser for sign-in; do not promise equivalent WebAuthn behavior in every embedded engine. |
| Browser cookie import (`apps/desktop/src/preview/BrowserImport/BrowserImport.ts:158-177`) | Defer import. Users sign in inside the selected profile; never borrow an existing browser store. |
| Find in page (`apps/desktop/src/preview/Manager.ts:2332-2342`) | Defer the T3 find bar and match counts; do not steal native editing chords to show a nonfunctional bar. |
| Per-tab audio mute (`apps/desktop/src/preview/Manager.ts:980-989`) | Defer the tab mute control; page media controls remain available. |
| Favicon capture (`apps/desktop/src/preview/FaviconCapture.ts:69-84`) | Defer capture; use a generic tab icon. |
| Loopback tunnel (`apps/desktop/src/preview/LoopbackTunnel.ts:655-675`) | Defer the Electron per-session proxy in wry. For a remote environment's loopback target offer its visible server runtime, or show unavailable. Never open the remote port as localhost on the user's machine. |
| Agent cursor and annotations (`apps/web/src/components/preview/AgentBrowserCursor.tsx:12-29`, `apps/desktop/src/preview/Manager.ts:2501-2512`) | Defer local pointer overlay, element picking, annotated screenshots and recording. Do not draw a cursor for a server tab over a local page. |

## Consequences

macOS and Windows keep side-by-side local browsing without shipping Chromium. Linux v1 can open ordinary preview URLs without coupling two event loops, but loses inline local browsing until the spike passes. The existing server runtime is a user-visible choice, not a transparent substitute for a local tab.
