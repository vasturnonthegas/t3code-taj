# ADR 0011: Integrated Browser & Web Previews (`wry`)

## Status

Accepted (Engine pre-decided: `wry`)

## Context

T3 Code exposes two web-content surfaces inside the right panel and file viewer:

1. **Integrated Browser Panel (`PreviewView`)**: Supports two runtimes (`apps/web/src/components/preview/PreviewView.tsx:95-101`):
   - *Local Electron `<webview>`*: Mounted in a fixed overlay layer (`apps/web/src/browser/ElectronBrowserHost.tsx:36-60`, `HostedBrowserWebview.tsx:48-60`, positioned by `BrowserSurfaceSlot.tsx:11-101`). `apps/desktop/src/preview/Manager.ts:101-160` and `apps/desktop/src/ipc/methods/preview.ts:1-50` manage tabs, zoom (`PREVIEW_ZOOM_LEVELS`), device viewport presets (`packages/contracts/src/preview.ts:71-139`), dark/light scheme, audio mute, find-in-page, screenshots/recordings, element picking/annotation, cookie import, and isolated Chromium sessions (`apps/desktop/src/preview/BrowserSession.ts:24-41`). `apps/desktop/src/preview/DesktopBrowserHost.ts:1-68` attaches Chromium's `webContents.debugger` (CDP) so server MCP tools (`apps/server/src/mcp/toolkits/preview/tools.ts:1-50`) can drive pages.
   - *Remote Server-Streamed Browser (`ServerBrowserSurface`)**: For remote/headless environments, the server runs a headless browser and streams JPEG/video frames + input events over RPC (`apps/web/src/browser/ServerBrowserSurface.tsx:1-60`).
2. **Workspace HTML Preview**: Renders `.html`/`.htm` files inside a sandboxed `<iframe sandbox="allow-scripts allow-forms allow-popups allow-downloads">` (`apps/web/src/components/files/BrowserDocumentFrame.tsx:154-299`).

In GPUI there is no Chromium shell, so live web pages and HTML file previews need an embedded OS webview.

## Decision

**Embed OS webviews via `wry` (Apache-2.0/MIT) for interactive local browser tabs and sandboxed HTML previews, while keeping server-streamed previews (`ServerBrowserSurface`) for remote environments and agent MCP browser automation.**

1. **Native child-view hosting from GPUI**:
   - Extract the parent window handle from GPUI via `raw_window_handle::HasWindowHandle` on the main thread and wrap the `wry::WebView` in a GPUI `Entity` + custom `Element` whose `prepaint` synchronizes `webview.set_bounds(Rect)` (in logical/physical coordinates per platform) and `webview.set_visible(bool)`.
   - **macOS**: `WebViewBuilder::build_as_child(&window)` attaches a `WKWebView` subview to GPUI's `AppKitWindowHandle` (`NSView`).
   - **Windows**: `WebViewBuilder::build_as_child(&window)` creates a `WS_CHILD` WebView2 controller bound to GPUI's `Win32WindowHandle` (`HWND`).
   - **Linux**: On X11, `build_as_child` attaches a WebKitGTK child window with explicit `set_bounds` updates on every resize/move (no auto-resize). On **Wayland**, `wry::WebViewBuilder::build_as_child` is unsupported because Wayland disallows arbitrary foreign child sub-surfaces by raw handle; Linux Wayland will open previews either via the server-streamed frame view (rendered natively in GPUI) or a detached GTK `wry` window (`WebViewBuilderExtUnix::build_gtk`), until GPUI/GTK embedding converges.
2. **Layering & overlays**: Native child views composite *above* GPUI's GPU surface (`CAMetalLayer` / DXGI / Vulkan). Any GPUI modal, command palette, dropdown menu, or popover intersecting the preview bounds MUST either temporarily hide the `wry` view (optionally displaying a cached snapshot frame) or render in a separate OS child popup window.
3. **Focus & IME interplay**:
   - Clicking inside the webview transfers OS first-responder / Win32 focus directly to `WKWebView`/WebView2/WebKitGTK, so OS IME (CJK, dead keys, emoji picker) operates natively inside the page.
   - When a GPUI element calls `window.focus(&focus_handle)`, the host explicitly restores focus to the GPUI root `NSView`/`HWND` and blurs the webview so typing resumes in GPUI's `EntityInputHandler`.
   - Global app shortcuts (e.g., toggle command palette, switch thread, close tab) are intercepted via platform key equivalents / `Accelerator` hooks only for non-text-editing chords, leaving standard editing/copy/paste/find keys owned by the focused webview.
4. **Security & strict isolation (no bridge)**:
   - Untrusted preview content MUST have **zero privileged bridge** into the Rust host: do **not** register `with_ipc_handler`, `with_custom_protocol` for host filesystem access, or initialization scripts that expose T3 RPC/tokens.
   - Mirror `apps/desktop/src/preview/BrowserSession.ts:24-41` and `WebviewPreferences.ts:1-3`: isolate cookies/storage per browser profile via `WebContext::new(Some(profile_dir))` (and `with_incognito(true)` for ephemeral tabs and HTML file previews), disable DevTools in production unless explicitly opened by the user, and block non-`http(s)` navigation schemes via `with_navigation_handler` (matching `NEVER_EXTERNAL_PROTOCOLS` at `BrowserSession.ts:43-55`).
5. **Agent MCP automation boundary**: Because `wry` wraps `WKWebView`/WebKitGTK/WebView2 without a uniform Chromium CDP `webContents.debugger` API, v1 routes MCP `preview_*` automation tools to the server's headless browser + native GPUI frame-stream canvas (replacing `ServerBrowserSurface.tsx`) rather than attaching CDP to `wry`. Element annotation / recording overlays on local `wry` tabs are deferred past v1.

## Consequences

- **Positive**: Eliminates ~200+ MB of bundled Chromium runtime and Electron multi-process overhead while preserving an interactive embedded browser for `localhost` dev servers and HTML previews on macOS, Windows, and X11.
- **Negative**: Native child views cannot be arbitrarily clipped or z-ordered beneath GPUI popovers without hiding/snapshot tricks; WebKit/WebView2 rendering parity differs slightly across OSes; CDP-driven element picking & screen recording inside local `wry` tabs are deferred in favor of the server browser runtime.

## Risks

- **Overlay occlusion bugs**: Popovers, toasts, or the command palette disappearing behind `WKWebView`/WebView2. *Mitigation*: Centralize a `WebViewOcclusionCoordinator` subscribed to GPUI overlay stack depth that toggles `set_visible(false)` when any modal/menu overlaps the webview rect.
- **Wayland Linux gap**: Users on Wayland cannot embed `wry` inline via `build_as_child`. *Mitigation*: Detect Wayland at runtime and automatically fall back to the server-streamed preview panel or a detached preview window with a clear UI indicator.
- **Focus trapping on macOS/Windows**: Returning focus from `WKWebView`/`WebView2` to GPUI after Escape or Cmd+K can drop the first keystroke. *Mitigation*: Explicitly call `makeFirstResponder:` (macOS) / `SetFocus` (Windows) on GPUI's host view on focus-leave events.

## Alternatives Considered

- **CEF (Chromium Embedded Framework)**: Full CDP parity and offscreen texture rendering (solves z-order & Wayland), but reintroduces Chromium's ~250 MB binary footprint, complex C++ build/updates, and defeats a core goal of leaving Electron.
- **Server-streamed browser only (drop local embedding)**: Works identically on all OSes including Wayland and solves z-order, but adds JPEG/encoding latency, breaks native scroll physics/HiDPI text crispness, and requires launching a headless browser for every local `localhost` preview.
- **External system browser only**: Zero maintenance, but breaks T3 Code's side-by-side coding + live preview workflow.

## Sources

- `wry` crate documentation (`WebViewBuilder::build_as_child`, `WebViewBuilderExtUnix::build_gtk`): https://docs.rs/wry/latest/wry/struct.WebViewBuilder.html
- `wry` repository (Apache-2.0 / MIT): https://github.com/tauri-apps/wry
- `raw-window-handle` crate: https://docs.rs/raw-window-handle/latest/raw_window_handle/
- `gpui-component` WebView integration reference (Apache-2.0): https://github.com/longbridge/gpui-component
