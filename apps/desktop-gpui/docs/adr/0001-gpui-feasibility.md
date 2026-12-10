# ADR-0001: GPUI Feasibility for Native Rust Desktop Client (`apps/desktop-gpui`)

- **Status:** Proposed (Phase 0 Research)
- **Date:** 2026-12-10
- **Context:** T3 Code Electron (`apps/desktop/package.json:26`, Electron `44.10.1`) to native Rust GPUI desktop client (`apps/desktop-gpui`) connecting to the existing Node WebSocket RPC server (`apps/server/src/ws.ts`). Web UI (`apps/web`) is unchanged.
- **License baseline:** T3 Code is licensed under MIT (`LICENSE:1-21`; trademarks reserved in `TRADEMARK.md`).

---

## 1. Consuming `gpui`: Crates.io vs. Pinned Git Revision

### Upstream Structural Change (2026-12-09)

GPUI no longer lives inside `zed-industries/zed`:

1. On **2026-12-09**, Zed extracted GPUI into a dedicated Apache-2.0 repository (`https://github.com/zed-industries/gpui`) and deleted `crates/gpui` from `zed-industries/zed` in commit [`2b464f8cac95`](https://github.com/zed-industries/zed/commit/2b464f8cac95) (*"gpui: Use GPUI from the zed-industries/gpui repository (#68052)"*).
2. `zed-industries/zed` itself now consumes GPUI via a pinned git rev of `zed-industries/gpui` in its root [`Cargo.toml:357-362`](https://github.com/zed-industries/zed/blob/main/Cargo.toml#L357-L362) (`rev = "72729192efec27c9f1072f5fba3c272dc38ee2fa"`).
3. On **2026-12-09T17:39:16Z**, Zed published `gpui = "0.3.0"` ([crates.io/crates/gpui](https://crates.io/crates/gpui)) and `gpui_platform = "0.3.0"` ([crates.io/crates/gpui_platform](https://crates.io/crates/gpui_platform)) from tag [`v0.3.0`](https://github.com/zed-industries/gpui/releases/tag/v0.3.0) (commit `531fd5df2f7fb9c6f8406f885c5254dfa5755ba9`)—the first crates.io cut since `0.2.2` on 2025-10-22 (a 14-month gap; `0.2.2` fails to compile on Linux with `libc 0.2.191`, see [zed-industries/gpui#219](https://github.com/zed-industries/gpui/issues/219)).
4. Standalone apps now depend on **two** crates (`gpui` for core types/elements + `gpui_platform` for `gpui_platform::application()` and OS backends), replacing the old monolithic `gpui` crate ([`docs/src/installation.md`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/docs/src/installation.md), [`RELEASE_NOTES.md`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/RELEASE_NOTES.md)).

### Comparison & Recommendation

| Option | Reproducibility | Freshness / Patchability | Risk / Trade-off |
| --- | --- | --- | --- |
| Pinned git rev of `zed-industries/zed` | High | **Obsolete** — `crates/gpui` deleted in `2b464f8cac95` | Freezes on pre-split crate names; clones 239-crate GPL monorepo |
| `crates.io` (`gpui = "=0.3.0"`, `gpui_platform = "=0.3.0"`) | High (with `Cargo.lock`) | Release cadence historically irregular (`0.2.2` -> `0.3.0` took ~14 months) | Cannot cherry-pick upstream platform fixes between crates.io releases |
| **Pinned git rev of `zed-industries/gpui`** (tag `v0.3.0`) | **High** | **Best** — tracks official `0.3.0` release today; can advance to specific commits cleanly | Must unify with `gpui-component` via `[patch.crates-io]` so Cargo does not build duplicate `gpui` crates |

**Recommended crate source and exact pin** (honoring the pre-decided pinned-git-rev tie-break rule against GPUI's new canonical repository):

```toml
[dependencies]
gpui = { git = "https://github.com/zed-industries/gpui", rev = "531fd5df2f7fb9c6f8406f885c5254dfa5755ba9" }
gpui_platform = { git = "https://github.com/zed-industries/gpui", rev = "531fd5df2f7fb9c6f8406f885c5254dfa5755ba9", default-features = false, features = ["font-kit", "wayland", "x11"] }
```

- **Exact SHA:** `531fd5df2f7fb9c6f8406f885c5254dfa5755ba9` ([commit](https://github.com/zed-industries/gpui/commit/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9), tag `v0.3.0`, 2026-12-09T17:31:29Z).
- **Cargo unification requirement:** GPUI warns that mixing a crates.io `gpui` and a git `gpui` produces two incompatible `gpui::App` types ([`docs/src/reference/versioning.md`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/docs/src/reference/versioning.md)). Because `gpui-component` / `gpui-kit` depends on crates.io `gpui = "=0.3.0"`, our root `apps/desktop-gpui/Cargo.toml` must include `[patch.crates-io]` redirecting `gpui`, `gpui_platform`, `gpui-macros`, `gpui_platform_apple`, and `gpui_sum_tree` to the same `rev = "531fd5df2f7fb9c6f8406f885c5254dfa5755ba9"` (verified via `cargo tree -d`).
- **Required Linux runtime patches:** Cargo ignores `[patch]` in transitive dependencies, so `zed-industries/gpui`'s [`README.md`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/README.md#optional-dependency-patches) recommends adding `[patch.crates-io]` for Zed's forks of `calloop` (`rev = "3759371fee14c40066d64777e2a36b6ffcc22590"`, prevents Linux idle-callback input starvation) and `khronos-egl` (`rev = "42214b36347b108fd9630ca6254b96dde59e04fe"`, prevents EGL driver panics).

---

## 2. Component Library Options

| Library | Source & Stars | License | Last Release / Activity | Text Input | Virtual List | Tabs | Popovers | Menus | Markdown | Tooltips | Verdict |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| **`gpui-component` / `gpui-kit`** (Longbridge) | [longbridge/gpui-kit](https://github.com/longbridge/gpui-kit) (22.2k stars; formerly `gpui-component`), [crates.io](https://crates.io/crates/gpui-component) | **Apache-2.0** ([`LICENSE-APACHE`](https://github.com/longbridge/gpui-kit/blob/38686fcff7d9c1224bfe327c2cf4c4c9d9bd337f/LICENSE-APACHE)) | `v0.13.0` (2026-12-07; weekly cadence); active daily (`38686fcff7`, 2026-12-10) | Yes (single-line, auto-grow textarea, 200k-line code editor: [`input/`](https://github.com/longbridge/gpui-kit/tree/38686fcff7d9c1224bfe327c2cf4c4c9d9bd337f/crates/component/src/input)) | Yes ([`virtual_list.rs`](https://github.com/longbridge/gpui-kit/blob/38686fcff7d9c1224bfe327c2cf4c4c9d9bd337f/crates/component/src/virtual_list.rs), `list/`, `message_scroller.rs`, `table/`) | Yes ([`tab/`](https://github.com/longbridge/gpui-kit/tree/38686fcff7d9c1224bfe327c2cf4c4c9d9bd337f/crates/component/src/tab), `dock/`) | Yes ([`popover.rs`](https://github.com/longbridge/gpui-kit/blob/38686fcff7d9c1224bfe327c2cf4c4c9d9bd337f/crates/component/src/popover.rs), `hover_card.rs`) | Yes ([`menu/`](https://github.com/longbridge/gpui-kit/tree/38686fcff7d9c1224bfe327c2cf4c4c9d9bd337f/crates/component/src/menu), `native_menu.rs`) | Yes (Markdown + HTML + syntax highlighting + diff: [`text/`](https://github.com/longbridge/gpui-kit/tree/38686fcff7d9c1224bfe327c2cf4c4c9d9bd337f/crates/component/src/text), `highlighter/`, `diff/`) | Yes ([`tooltip.rs`](https://github.com/longbridge/gpui-kit/blob/38686fcff7d9c1224bfe327c2cf4c4c9d9bd337f/crates/component/src/tooltip.rs)) | **Recommended** |
| **Zed `ui` crate** | [zed-industries/zed/crates/ui](https://github.com/zed-industries/zed/tree/main/crates/ui) | **GPL-3.0-or-later** ([`Cargo.toml`](https://github.com/zed-industries/zed/blob/main/crates/ui/Cargo.toml)) | Unpublished (`publish = false`) | Separate `ui_input` (GPL) | Raw `gpui` | Yes | Yes | Yes | Separate `markdown` (GPL) | Yes | **Disqualified (GPL copyleft)** |
| **`adabraka-ui`** | [Augani/adabraka-ui](https://github.com/Augani/adabraka-ui) (503 stars), [crates.io](https://crates.io/crates/adabraka-ui) | MIT | `0.3.9` (2026-02-19; dormant >9 months) | Partial | Partial | Yes | Yes | Yes | Partial | Yes | Reject (dormant, stale GPUI) |
| **`Ely GPUI Components`** | [ELY-Open-Source/Ely-GPUI-Components](https://github.com/ELY-Open-Source/Ely-GPUI-Components) (286 stars) | MIT | Active (2026-12-10) | Basic | Basic | Yes | Yes | Partial | No | Yes | Reject (smaller catalog, early) |
| **`Bezel`** | [crabtalk/bezel](https://github.com/crabtalk/bezel) (215 stars) | MIT | Active (2026-12-10) | Basic | No | Basic | Partial | Partial | No | Partial | Reject (thin SwiftUI-style primitives) |
| **`Base GPUI`** | [LukeTandjung/base-gpui](https://github.com/LukeTandjung/base-gpui) (99 stars) | MIT | Quiet (2026-09-29) | Basic | No | Yes | Yes | Yes | No | Yes | Reject (early maturity) |
| **Custom on raw `gpui`** | N/A | MIT | N/A | Build from scratch | `gpui::uniform_list` / `list` | Build | Build | Build | Build | Build | Fallback only (high engineering cost) |

### Recommendation: `gpui-component` / `gpui-kit` (Longbridge)

- **Why:** It is the only battle-tested, Apache-2.0 GPUI component library (used in production by Longbridge Pro, 22.2k GitHub stars, >1.15M crates.io downloads) that covers **every** core widget T3 Code needs out of the box—including chat-specific primitives (`message_scroller`, `message`, `diff`, `command` palette, `sidebar`, `setting`, `live_region`, `dock`, `sheet`, `dialog`, and a 200k-line Tree-sitter editor/textarea in [`crates/component/src/lib.rs`](https://github.com/longbridge/gpui-kit/blob/38686fcff7d9c1224bfe327c2cf4c4c9d9bd337f/crates/component/src/lib.rs)).
- **Version caveat (important):** Published `gpui-component 0.13.0` (2026-12-07) still depended on Longbridge's temporary `gpui-pre = "=0.3.16"` fork. On **2026-12-10**, Longbridge merged [PR #4576 (`8ee238fcef5a`)](https://github.com/longbridge/gpui-kit/commit/8ee238fcef5a) migrating `gpui-kit`'s default runtime onto official standalone `gpui = "=0.3.0"` + `gpui_platform = "=0.3.0"` ([`Cargo.toml`](https://github.com/longbridge/gpui-kit/blob/38686fcff7d9c1224bfe327c2cf4c4c9d9bd337f/Cargo.toml)). Therefore, consume `gpui-kit` either from pinned commit `38686fcff7d9c1224bfe327c2cf4c4c9d9bd337f` (with `[patch.crates-io]` unifying `gpui` to `531fd5df2f7fb9c6f8406f885c5254dfa5755ba9`) or from its next weekly release (`v0.14.0`) once cut.
- **Architecture discipline:** Wrap `gpui-component` behind a thin T3 Code design-system module (and lean on its headless `gpui-base` layer where T3 Code's minimal aesthetic diverges) so upstream API churn stays isolated.

---

## 3. Platform Status: macOS, Windows, and Linux

| Platform | Backend Crates (`zed-industries/gpui@v0.3.0`) | Graphics & Text Stack | What Works | Known Gaps (with Primary Sources) |
| --- | --- | --- | --- | --- |
| **macOS** | `gpui_platform_macos`, `gpui_platform_apple` | Metal (shader build targets macOS 12.0+; `runtime_shaders` opt-in), CoreText + `font-kit` | Tier-1 maturity (Zed's primary OS). 120Hz DisplayLink rendering, native menus, pasteboard, Keychain (`keychain.rs`), Quick Look, notifications, `NSTextInputClient` IME, AccessKit `SubclassingAdapter`. | Multi-screen window placement ([gpui#72](https://github.com/zed-industries/gpui/issues/72)); blank/frozen window when moving/resizing across mixed refresh-rate displays ([gpui#212](https://github.com/zed-industries/gpui/issues/212)); scroll hitching ([gpui#248](https://github.com/zed-industries/gpui/issues/248)); missing damage/present regions causing excess display-server repaints ([gpui#54](https://github.com/zed-industries/gpui/issues/54)); no outbound drag-and-drop ([gpui#43](https://github.com/zed-industries/gpui/issues/43)); Full Keyboard Access breaks input ([gpui#50](https://github.com/zed-industries/gpui/issues/50)); AccessKit first-responder bug ([gpui#201](https://github.com/zed-industries/gpui/issues/201)). |
| **Windows** | `gpui_platform_windows`, `gpui_renderer_d3d11` | Win32, Direct3D 11 (`fxc.exe` for release shaders), DirectWrite | Ships in Zed for Windows. Native Win32 windows, DirectManipulation trackpad scrolling, DirectWrite text, clipboard, file dialogs, jump lists (`destination_list.rs`), notifications, IMM32 IME, AccessKit UIA. | `WM_PAINT` starvation freezes frames under sustained keyboard input ([gpui#126](https://github.com/zed-industries/gpui/issues/126)); minimized window keeps redrawing on vsync (~3% CPU, [gpui#191](https://github.com/zed-industries/gpui/issues/191)); DirectX glyph atlas per-glyph `UpdateSubresource` grows Private Bytes ([gpui#110](https://github.com/zed-industries/gpui/issues/110)); high GPU load while typing ([gpui#77](https://github.com/zed-industries/gpui/issues/77)); no auto-scroll during text selection ([gpui#246](https://github.com/zed-industries/gpui/issues/246)); MSVC-only toolchain ([`docs/src/platforms/windows.md`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/docs/src/platforms/windows.md)). |
| **Linux (Wayland)** | `gpui_platform_linux` (`wayland` feature), `gpui_renderer_wgpu` | `wgpu` (Vulkan / OpenGL), `wayland-client` (`xdg-shell`, `layer-shell`), `cosmic-text` + `font-kit` + Fontconfig, `ashpd` (XDG Desktop Portal) | First-class Wayland client with `zwp_text_input_v3` IME, Wayland clipboard/cursor/popups, XDG portal file chooser, AccessKit AT-SPI. | Selected automatically when `WAYLAND_DISPLAY` is set with **no fallback to X11** if unreachable ([`docs/src/platforms/linux.md`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/docs/src/platforms/linux.md)); GNOME 50 sluggishness ([gpui#103](https://github.com/zed-industries/gpui/issues/103)); flickering ([gpui#79](https://github.com/zed-industries/gpui/issues/79)); UI freezes ([gpui#250](https://github.com/zed-industries/gpui/issues/250)); loses focus on drag/resize ([gpui#56](https://github.com/zed-industries/gpui/issues/56)); crashes on non-Vulkan GPUs ([gpui#96](https://github.com/zed-industries/gpui/issues/96)); no graceful GPU device-loss recovery ([gpui#64](https://github.com/zed-industries/gpui/issues/64)); fractional scaling depends on compositor protocol support. |
| **Linux (X11)** | `gpui_platform_linux` (`x11` feature), `gpui_renderer_wgpu` | `wgpu` (Vulkan / OpenGL), `x11rb`, `zed-xim`, `cosmic-text` + `font-kit` | Runs on X11 and XWayland; clipboard, XIM IME, AccessKit AT-SPI. | Mouse cursor flicker/lag ([gpui#75](https://github.com/zed-industries/gpui/issues/75), [gpui#74](https://github.com/zed-industries/gpui/issues/74)); font rendering spike artifacts ([gpui#57](https://github.com/zed-industries/gpui/issues/57)); Japanese preedit duplication via `xim-ctext 0.3.0` ([gpui#189](https://github.com/zed-industries/gpui/issues/189)). Shared Linux gaps: non-Latin keyboard shortcuts broken ([gpui#47](https://github.com/zed-industries/gpui/issues/47), [gpui#65](https://github.com/zed-industries/gpui/issues/65)); AccessKit window frame bounds `(-1,-1,-1,-1)` ([gpui#223](https://github.com/zed-industries/gpui/issues/223)). |

---

## 4. IME, Text Shaping, and Font Fallback

### IME & Text Input

- **Core contract:** GPUI defines `EntityInputHandler` ([`crates/gpui/src/input.rs:26`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/crates/gpui/src/input.rs#L26)) for marked text (preedit), composition cursor/bounds reporting, and text commit. GPUI itself does not ship a text-input widget; `gpui-component::input` implements `EntityInputHandler` for single-line inputs, auto-grow textareas, and code editors.
- **macOS:** Implements Cocoa's `NSTextInputClient` protocol (`set_marked_text` at [`crates/gpui_platform_macos/src/window.rs:3904`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/crates/gpui_platform_macos/src/window.rs#L3904), `insert_text` at `:3882`). Generally solid for CJK, with open edge cases around Japanese IME menu-bar interaction ([gpui#109](https://github.com/zed-industries/gpui/issues/109)) and IME mode-switch shortcuts ([gpui#63](https://github.com/zed-industries/gpui/issues/63), [gpui#105](https://github.com/zed-industries/gpui/issues/105)).
- **Windows:** Uses Win32 **IMM32** (`WM_IME_STARTCOMPOSITION`/`WM_IME_COMPOSITION` at [`crates/gpui_platform_windows/src/events.rs:154-155`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/crates/gpui_platform_windows/src/events.rs#L154-L155), `ImmSetCompositionWindow`/`ImmSetCandidateWindow` at `:674-685`), not the newer Text Services Framework (TSF). Standard CJK IME composition works; TSF-only inputs (modern Windows touch keyboard/dictation integrations) lag behind Chromium.
- **Linux Wayland:** Implements `zwp_text_input_v3` ([`crates/gpui_platform_linux/src/linux/wayland/client.rs:57-61`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/crates/gpui_platform_linux/src/linux/wayland/client.rs#L57-L61), `PreeditString` at `:2330`, `CommitString` at `:2305`). Requires a compositor supporting `text-input-unstable-v3` (e.g., ibus/fcitx5 on GNOME/KDE/Sway); open Shift/IME interaction bugs exist ([gpui#251](https://github.com/zed-industries/gpui/issues/251)).
- **Linux X11:** Implements XIM via `zed-xim` ([`crates/gpui_platform_linux/src/linux/x11/xim_handler.rs:12`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/crates/gpui_platform_linux/src/linux/x11/xim_handler.rs#L12), `PreeditDraw` at `:116`, `Commit` at `:76`). Currently affected by Japanese preedit duplication in `xim-ctext 0.3.0` ([gpui#189](https://github.com/zed-industries/gpui/issues/189)).

### Text Shaping (Complex Scripts, RTL/Bidi, Emoji, CJK)

- **macOS (`CoreText`):** Shapes runs via `CTLine` ([`crates/gpui_platform_apple/src/text_system.rs:62,664`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/crates/gpui_platform_apple/src/text_system.rs#L62)) with `font-kit` rasterization. Strong CJK, Devanagari/complex script shaping, and Apple Color Emoji (`is_emoji` at `:434`).
- **Windows (`DirectWrite`):** Uses `IDWriteFactory5` / `IDWriteFontFace3` ([`crates/gpui_platform_windows/src/direct_write.rs:57-74`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/crates/gpui_platform_windows/src/direct_write.rs#L57-L74)). Handles basic RTL glyph orientation (`is_rtl = glyphrun.bidiLevel % 2 == 1` at `:1507`), but color emoji rasterization explicitly notes `// todo: support formats other than COLR` at `:804`, and font ligatures have open edge cases ([gpui#98](https://github.com/zed-industries/gpui/issues/98)).
- **Linux (`cosmic-text` + `harfrust` + `unicode-bidi`):** Implemented in [`crates/gpui_renderer_wgpu/src/cosmic_text_system.rs:2,912`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/crates/gpui_renderer_wgpu/src/cosmic_text_system.rs#L2).
- **Cross-platform text gaps:**
  - **RTL / bidirectional text:** Still a major open defect ([gpui#36](https://github.com/zed-industries/gpui/issues/36), *"Lines with RTL text aren't rendered correctly"*, 41 comments).
  - **Color emoji on Linux & width consistency:** COLRv1 color emoji fonts (e.g., Noto Color Emoji) fail to render on Linux ([gpui#86](https://github.com/zed-industries/gpui/issues/86)), bitmap emoji fonts fail to render ([gpui#55](https://github.com/zed-industries/gpui/issues/55)), and emoji character widths are inconsistent across platforms ([gpui#93](https://github.com/zed-industries/gpui/issues/93)).

### Font Fallback

- GPUI provides explicit `FontFallbacks(pub Arc<Vec<String>>)` ([`crates/gpui/src/text_system/font_fallbacks.rs:9`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/crates/gpui/src/text_system/font_fallbacks.rs#L9)), bridged to CoreText cascade lists (`apply_features_and_fallbacks`, [`gpui_platform_apple/src/text_system.rs:57`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/crates/gpui_platform_apple/src/text_system.rs#L57)), DirectWrite `IDWriteFontFallback` ([`direct_write.rs:76,338`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/crates/gpui_platform_windows/src/direct_write.rs#L76)), and Fontconfig/`cosmic-text` ([`cosmic_text_system.rs:30`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/crates/gpui_renderer_wgpu/src/cosmic_text_system.rs#L30)).
- **Known gaps:** Fallback font resolution fails when `font_weight != 400` ([gpui#122](https://github.com/zed-industries/gpui/issues/122)); omitting `gpui_platform/font-kit` on macOS silently renders blank glyphs ([`docs/src/platforms/macos.md`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/docs/src/platforms/macos.md)).

---

## 5. Accessibility Status (Screen Readers / AccessKit)

### What Exists Today

GPUI 0.3.0 has real, cross-platform **AccessKit** integration (`accesskit` `0.25.2` / `0.24.1` in [`Cargo.toml`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/Cargo.toml), core engine in [`crates/gpui/src/window/a11y.rs`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/crates/gpui/src/window/a11y.rs), guide in [`docs/src/app/accessibility.md`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/docs/src/app/accessibility.md)):

- **macOS:** `accesskit_macos::SubclassingAdapter` wired in [`crates/gpui_platform_macos/src/window.rs:715,2607`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/crates/gpui_platform_macos/src/window.rs#L2607).
- **Windows:** `accesskit_windows::Adapter` (UI Automation) wired in [`crates/gpui_platform_windows/src/window.rs:1109`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/crates/gpui_platform_windows/src/window.rs#L1109).
- **Linux (Wayland & X11):** `accesskit_unix::Adapter` (AT-SPI over D-Bus) wired in both [`wayland/window.rs:2300`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/crates/gpui_platform_linux/src/linux/wayland/window.rs#L2300) and [`x11/window.rs:2018`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/crates/gpui_platform_linux/src/linux/x11/window.rs#L2018).
- **App API:** `.id()`, `.role()`, `.aria_label()`, `.aria_toggled()`, `.aria_numeric_value()`, `.on_a11y_action()`, and `Element::a11y_synthetic_children` + `A11ySubtreeBuilder` for multi-node custom elements (such as text inputs). `gpui-component` builds roles/names/states and [`live_region.rs`](https://github.com/longbridge/gpui-kit/blob/38686fcff7d9c1224bfe327c2cf4c4c9d9bd337f/crates/component/src/live_region.rs) on top of this layer.

### Honest Gaps (Compared to Electron / Chromium)

1. **Accessibility is manual/opt-in, not automatic:** Elements without both a stable `ElementId` (`.id()`) and an explicit `.role()` are omitted from the AccessKit `TreeUpdate` ([`a11y.rs:58-61`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/crates/gpui/src/window/a11y.rs#L58-L61)). Roles do not add keyboard navigation or focus management—every interactive control must wire `.tab_stop(true)` and focus traversal explicitly ([`docs/src/app/accessibility.md`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/docs/src/app/accessibility.md)).
2. **Severe open AccessKit bugs in GPUI `0.3.0`:**
   - **macOS VoiceOver focus broken:** App reports the window as the focused accessibility element because AccessKit subclasses the content view instead of the first responder ([gpui#201](https://github.com/zed-industries/gpui/issues/201)).
   - **Cached views lose a11y tree:** Views drawn from GPUI's cache drop their accessibility nodes, snapping focus back to the window ([gpui#200](https://github.com/zed-industries/gpui/issues/200)).
   - **Virtualized `List` duplicate-ID bug:** `Window::transact` does not roll back a11y nodes during autoscroll retries, triggering `"Duplicate a11y node id"` ([gpui#176](https://github.com/zed-industries/gpui/issues/176)).
   - **Linux AT-SPI broken bounds:** Accessible window frame reports extents `(-1,-1,-1,-1)` and element extents are window-local rather than screen coordinates ([gpui#223](https://github.com/zed-industries/gpui/issues/223)).
   - **macOS Full Keyboard Access:** Renders GPUI apps inoperable ([gpui#50](https://github.com/zed-industries/gpui/issues/50)).
3. **Rich-text / streaming chat transcripts:** Unlike Chromium's DOM accessibility tree, selectable Markdown messages, inline code diffs, and virtualized thread histories require deliberate synthetic-node and live-region work plus manual VoiceOver/Narrator/Orca verification. (Note: `apps/desktop/package.json:16` also depends on `@crowecawcaw/xa11y`, which is for OS-level UI inspection/automation rather than in-app screen-reader output.)

---

## 6. Licensing & Copyleft Contamination Analysis

T3 Code is distributed under the **MIT License** (`LICENSE:1-21`). Apache-2.0 is permissive and compatible with shipping an MIT-licensed desktop client, provided binary distributions preserve Apache-2.0 `LICENSE`/`NOTICE` attributions (Apache-2.0 §4). GPL-3.0 and AGPL-3.0 are **incompatible** with MIT binary distribution and would force relicensing the desktop binary under GPL/AGPL.

### Safe vs. Unsafe Crates

| Repository / Crate | License (Verified from `Cargo.toml`) | Safe for MIT T3 Code? | Notes |
| --- | --- | --- | --- |
| **All 19 workspace crates in `zed-industries/gpui@v0.3.0`** (`gpui`, `gpui_platform`, `gpui_platform_{macos,apple,windows,linux,web,ios}`, `gpui_renderer_{wgpu,d3d11}`, `gpui-macros`, `gpui_scheduler`, `gpui_shared_string`, `gpui_util`, `gpui_http_client`, `gpui_refineable`, `gpui_derive_refineable`, `gpui_sum_tree`, `gpui_bench_metrics`) | **`Apache-2.0`** ([`LICENSE-APACHE`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/LICENSE-APACHE)) | **YES** | Completely separated from Zed's GPL monorepo as of 2026-12-09. Do **not** copy GPUI's example artwork (`dragon.svg` is `CC BY-SA 3.0`, per [`README.md`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/README.md#license)). |
| **`longbridge/gpui-kit`** (`gpui-kit`, `gpui-component`, `gpui-base`, `gpui-component-macros`, `gpui-kit-assets`) | **`Apache-2.0`** ([`LICENSE-APACHE`](https://github.com/longbridge/gpui-kit/blob/38686fcff7d9c1224bfe327c2cf4c4c9d9bd337f/LICENSE-APACHE)) | **YES** | Permissive; compatible with MIT with attribution. |
| `zed-industries/zed/crates/gpui_tokio`, `cloud_api_types`, `cloud_api_client` | `Apache-2.0` ([`crates/gpui_tokio/Cargo.toml`](https://github.com/zed-industries/zed/blob/main/crates/gpui_tokio/Cargo.toml)) | Technically yes, **avoid** | Prefer a ~60-line local Tokio handle bridge rather than adding `zed-industries/zed` to `Cargo.toml`, eliminating accidental GPL dependency drift. |
| `zed-industries/zed`: `crates/zed`, `crates/editor`, `crates/ui`, `crates/ui_input`, `crates/theme`, `crates/markdown`, `crates/workspace`, `crates/client`, `crates/collab`, `crates/collab_ui` | **`GPL-3.0-or-later`** ([`LICENSE-GPL`](https://github.com/zed-industries/zed/blob/main/LICENSE-GPL), per-crate `Cargo.toml`; note older `collab` history used AGPL-3.0) | **NO — CONTAMINATING** | **Hard ban.** Never depend on or copy code from any crate in `zed-industries/zed`. |

### Enforcement Policy

- Never reference `https://github.com/zed-industries/zed` in `apps/desktop-gpui/Cargo.toml`.
- Add `cargo-deny` (`deny.toml`) in CI on `apps/desktop-gpui` with an explicit license allowlist (`MIT`, `Apache-2.0`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Zlib`, `Unicode-3.0`) that hard-fails on any `GPL-*` or `AGPL-*` transitive dependency.

---

## 7. Build Requirements & Empirical Local Verification

### Rust Toolchain (Immediate Blocker on Local `rustc 1.98.0`)

- `zed-industries/gpui` pins **`channel = "1.100.0"`** (Edition 2024) in [`rust-toolchain.toml`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/rust-toolchain.toml) and declares **no MSRV guarantee** ([`README.md`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/README.md#pre-10-status): *"tracks the latest stable release"*).
- **Empirical spike result (left out of repo because compilation failed on host `rustc 1.98.0`):**
  We tested a standalone `apps/desktop-gpui/spikes/hello/` Cargo project pinning `gpui` and `gpui_platform` to `https://github.com/zed-industries/gpui` `rev = "531fd5df2f7fb9c6f8406f885c5254dfa5755ba9"` (`v0.3.0`, with `runtime_shaders`) on this machine's Homebrew **`rustc 1.98.0 (88d9e12ae 2026-08-18)`** (no `rustup` installed). Cargo locked **636 packages** and compiled ~200+ crates in **20.6s** before failing with:

  ```text
  error[E0658]: use of unstable library feature `trim_prefix_suffix`
     --> .../gpui-1c75a3804e14d2ca/531fd5d/crates/gpui_macros/src/derive_inspector_reflection.rs:169:29
      |
  169 |             let line = line.trim_prefix(' ');
      |                             ^^^^^^^^^^^
      = note: see issue #142312 <https://github.com/rust-lang/rust/issues/142312>
  ```

  `trim_prefix` was adopted in commit [`53a58afd1c09`](https://github.com/zed-industries/gpui/commit/53a58afd1c09) (*"rust: Adopt `trim_{prefix,suffix}` (#67367)"*, 2026-11-23), requiring Rust `>= 1.99` (upstream pins `1.100.0`). Per task instructions, the non-compiling spike was **removed** rather than committed. **Prerequisite for P1:** install `rustup` on dev machines/CI and commit `apps/desktop-gpui/rust-toolchain.toml` pinned to `1.100.0`.

### System Dependencies per OS

All verified from `zed-industries/gpui@v0.3.0` platform docs and CI ([`.github/workflows/native.yml`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/.github/workflows/native.yml)):

- **macOS** ([`docs/src/platforms/macos.md`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/docs/src/platforms/macos.md)):
  - Full Xcode selected (`sudo xcode-select --switch /Applications/Xcode.app/Contents/Developer && sudo xcodebuild -license accept`) so `xcrun --sdk macosx metal` and `metallib` are available for precompiled Metal shaders.
  - *Local host note:* This host currently has `/Applications/Xcode.app` installed, but `xcode-select -p` points to `/Library/Developer/CommandLineTools` (no `metal`/`metallib`). Enabling `gpui_platform/runtime_shaders` allows dev builds without `metal`/`metallib`, while release builds should precompile shaders with full Xcode.
  - Required feature: `gpui_platform/font-kit`.
- **Windows** ([`docs/src/platforms/windows.md`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/docs/src/platforms/windows.md)):
  - Visual Studio / Build Tools C++ workload (`Microsoft.VisualStudio.Workload.VCTools`) + Windows 10/11 SDK on MSVC targets (`x86_64-pc-windows-msvc` or `aarch64-pc-windows-msvc`).
  - Release builds require `fxc.exe` from the Windows SDK (override via `GPUI_FXC_PATH` if needed); debug builds do not. No extra `gpui_platform` features needed.
- **Linux** ([`docs/src/platforms/linux.md`](https://github.com/zed-industries/gpui/blob/531fd5df2f7fb9c6f8406f885c5254dfa5755ba9/docs/src/platforms/linux.md)):
  - Debian/Ubuntu: `build-essential pkg-config libfontconfig-dev libwayland-dev libxkbcommon-dev libxcb1-dev libxkbcommon-x11-dev libvulkan1` (Fedora/Arch equivalents in the same doc), plus GPU Vulkan/OpenGL driver and `xdg-desktop-portal` at runtime for native file pickers.
  - Required features: `gpui_platform/wayland` and `gpui_platform/x11` (neither enabled by default).

### Build-Time Order of Magnitude

- **Dependency graph:** **636 locked crates** for bare `gpui` + `gpui_platform` (observed empirically in our spike lockfile); expect **~750–900 crates** once `gpui-component`, `tokio`, `tokio-tungstenite`, and `serde` are added.
- **Cold debug build:** **~1–3 minutes** on Apple Silicon (622% CPU compiled ~half the graph in 20.6s before the `rustc 1.98.0` error); **~3–8 minutes** on standard CI runners without `sccache` (Zed's own CI uses 16-core runners + R2 `sccache` in `native.yml`).
- **Incremental rebuild (app code edits):** **~2–10 seconds** (link-time bound; use `lld`/`mold` on Linux).
- **Cold release build:** **~3–10 minutes** depending on LTO/codegen-units.

---

## 8. Decision, Risks, and Kill Criteria

### Decision (GO for Phase 1 Prototype)

1. **Proceed with GPUI** for `apps/desktop-gpui` as a native desktop replacement for the Electron shell (`apps/desktop/package.json:26`), targeting **macOS first**, with Windows and Linux (Wayland + X11) tracked via CI smoke builds from day one.
2. **Consume `gpui` + `gpui_platform` from `https://github.com/zed-industries/gpui` pinned at `rev = "531fd5df2f7fb9c6f8406f885c5254dfa5755ba9"` (`v0.3.0`)**—never `zed-industries/zed`—and unify crates.io transitive refs via `[patch.crates-io]`.
3. **Adopt `longbridge/gpui-kit` (`gpui-component` / `gpui-base`, Apache-2.0)** post-PR #4576 (`rev = "38686fcff7d9c1224bfe327c2cf4c4c9d9bd337f"` or `v0.14.0` once published) behind thin T3 Code wrappers so we do not reinvent IME text inputs, virtualized message lists, Markdown/diff rendering, menus, tabs, or popovers.
4. **Upgrade dev & CI Rust toolchains to `1.100.0` via `rustup`** (`apps/desktop-gpui/rust-toolchain.toml`) as the immediate P1 prerequisite, and configure full Xcode (`metal`/`metallib`) for macOS release builds (`runtime_shaders` allowed for local dev).
5. **Enforce license hygiene in CI** (`cargo-deny` allowlist banning all `GPL-*`/`AGPL-*` crates; zero dependency on `zed-industries/zed`).

### Risks

- **Pre-1.0 & zero-MSRV churn:** Both `gpui` and `gpui-kit` ship frequent breaking API changes and track latest stable Rust without an MSRV, creating recurring upgrade/toolchain maintenance cost.
- **Accessibility maturity:** AccessKit is wired on all three desktop OSes, but live bugs ([gpui#201](https://github.com/zed-industries/gpui/issues/201), [#200](https://github.com/zed-industries/gpui/issues/200), [#176](https://github.com/zed-industries/gpui/issues/176), [#223](https://github.com/zed-industries/gpui/issues/223), [#50](https://github.com/zed-industries/gpui/issues/50)) put screen-reader quality noticeably behind Electron/Chromium.
- **Platform rough edges on Windows & Linux:** Windows `WM_PAINT` starvation ([#126](https://github.com/zed-industries/gpui/issues/126)) / vsync CPU leak ([#191](https://github.com/zed-industries/gpui/issues/191)), Linux Wayland GNOME sluggishness/flicker ([#103](https://github.com/zed-industries/gpui/issues/103), [#79](https://github.com/zed-industries/gpui/issues/79)), non-Latin Linux keybinds ([#47](https://github.com/zed-industries/gpui/issues/47)), RTL text ([#36](https://github.com/zed-industries/gpui/issues/36)), and Linux emoji rendering ([#86](https://github.com/zed-industries/gpui/issues/86), [#55](https://github.com/zed-industries/gpui/issues/55)).
- **Electron-specific host capabilities to replace:** Existing `apps/desktop/package.json:14-35` relies on Electron for the in-app Browser preview panel (`apps/desktop/src/preview/`), `@clerk/electron` + `electron-webauthn` passkeys, `electron-updater`, `dbus-next`, and native speech (`apps/desktop/src/speech/`). Several of these (especially embedded web preview and WebAuthn/OAuth flows) require OS webviews (e.g., `gpui-webview` / WKWebView / WebView2) or external-browser handoff rather than pure GPUI rendering.

### Kill Criteria (Conditions Requiring Abandoning GPUI Before GA)

1. **Rendering / input stability blocker:** Unresolved frame freezes, blank-window regressions on multi-monitor macOS ([gpui#212](https://github.com/zed-industries/gpui/issues/212)) or Windows typing starvation ([gpui#126](https://github.com/zed-industries/gpui/issues/126)) reproduce in T3 Code's streaming chat/diff workload and cannot be mitigated upstream or via a small patch within 2 weeks.
2. **IME / text-input failure:** CJK composition, clipboard/paste, or multi-line chat composer editing fails reliably on macOS or Windows in `gpui-component::input` with no clean upstream fix.
3. **Accessibility gate failure:** If screen-reader compliance (macOS VoiceOver / Windows Narrator) is promoted to a GA ship gate and GPUI's AccessKit first-responder/cache bugs ([gpui#201](https://github.com/zed-industries/gpui/issues/201), [#200](https://github.com/zed-industries/gpui/issues/200)) remain unresolved upstream.
4. **Upgrade tax > 25% engineering time:** Tracking `gpui` + `gpui-kit` breaking changes and Rust toolchain bumps consumes more than one quarter of desktop engineering capacity across two consecutive milestones.
5. **Embedded-browser gravity:** If T3 Code's Browser preview, Clerk/WebAuthn auth, or plugin surfaces force embedding a full webview for most active sessions, eroding the RAM/startup/latency advantage over Electron `44.10.1` to `< 30%` improvement.
