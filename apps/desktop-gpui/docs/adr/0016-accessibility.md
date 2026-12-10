# ADR 0016: Accessibility (& Voice Deferral)

## Status

Accepted (Voice pre-decided: deferred past v1)

## Context

The web client announces background updates in a live region (`apps/web/src/components/BackgroundThreadAnnouncer.tsx:86-92`), connects a fixed browser surface to its logical owner (`apps/web/src/browser/BrowserSurfaceSlot.tsx:121-123`) and suppresses animation for reduced motion (`apps/web/src/lib/snapShotAnimation.ts:107-109`). Replacing those elements with painted rows does not preserve their behavior.

**Upstream evidence, not a T3 compatibility result:** At GPUI revision `fff4fc1a`, [the core crate depends on AccessKit](https://github.com/zed-industries/gpui/blob/fff4fc1a98860f7ad9df3b543baec3b7f0c19743/crates/gpui/Cargo.toml#L63-L65), [the workspace declares macOS, Unix and Windows adapters](https://github.com/zed-industries/gpui/blob/fff4fc1a98860f7ad9df3b543baec3b7f0c19743/Cargo.toml#L55-L58), and [stateful interactive elements can set roles and labels](https://github.com/zed-industries/gpui/blob/fff4fc1a98860f7ad9df3b543baec3b7f0c19743/crates/gpui/src/elements/div.rs#L1352-L1381). This does not establish what the eventual desktop pin exposes or whether T3's transcript, composer, diff, terminal and child webview form a usable tree. End-to-end screen-reader coverage is **unverified** on each OS.

## Decision

**Require keyboard operation, visible focus and reduced motion in v1. Give native controls semantic labels and actions, but do not claim screen-reader parity or WCAG conformance from the presence of AccessKit. Keep the web client available.**

1. **v1 Accessibility Commitment (Must Ship)**:
   - **Keyboard operation**: Make every action reachable without a pointer. Give each focusable control a visible focus ring and predictable traversal; trap focus only in modals, dismiss them with Escape, and restore focus to the opener. Include entry into and return from an embedded preview (ADR 0011).
   - **Visual & Motion Accessibility**: Honor OS dark/light/high-contrast appearance, respect configurable UI/code/terminal font scaling (matching `apps/web/src/appearanceFonts.ts`), maintain WCAG AA contrast ratios across default light and dark themes, and honor OS `prefers-reduced-motion` (zero continuous repainting animations, matching `AGENTS.md`).
   - **Semantics**: Give buttons, dialogs, tabs, list items and the composer meaningful roles, names, states and actions. Keep this information on the control, not in a tooltip or painted string alone. Use the selected GPUI pin's accessibility hooks where available.
2. **Honest v1 Gap & Mitigation**:
   - **Gap**: Do not advertise the native client as a replacement for the web client for screen-reader users in v1. Document tested flows and known failures in release notes and Accessibility settings.
   - **Fallback**: Provide a keyboard-reachable **Open in Browser** action for the same environment, and document the web entry point outside the native UI so users need not navigate an inaccessible control to find it. Respect connection mode: hosted web requires HTTPS; a direct local/LAN browser can use the environment's own route (`docs/user/remote-access.md:41`).
   - **Evidence needed to claim support**: On the actual shipped pin, use VoiceOver, NVDA/JAWS and Orca on their respective platforms to open a thread, hear a completed response, edit and send a prompt, traverse diff/terminal content, open/dismiss a modal and return from the browser child. Check announced role, name, state, order and restored focus. Record results per reader and OS; a dependency, screenshot or passing keyboard-only test is not sufficient.

### Voice Input & Read Aloud (Pre-Decided: Deferred Past v1)

**Defer in-app dictation and Read Aloud past v1.** The existing clients have an Apple Speech transcription service (`apps/desktop/src/speech/AppleSpeech.ts:63-73`), cloud provider contracts (`packages/contracts/src/speech.ts:12-24`) and speech playback (`apps/web/src/speech/readAloud.ts:41-52`). Keep the web path for these features. OS dictation into the native composer is a separate IME smoke test (ADR 0015), not a verified substitute for an in-app microphone or Read Aloud.

## Consequences

- **Positive**: Delivers crisp keyboard-first ergonomics, high-contrast/font scaling, and reduced-motion compliance from day one while keeping our GPUI components structurally ready for AccessKit; avoids blocking v1 on upstream GPUI work outside our control or building a parallel audio/speech stack.
- **Negative**: Users relying on screen readers or the in-app voice features should retain access to the web client; keyboard operation alone does not make transcripts readable.

## Risks

- **Accidental regression of web accessibility**: Focusing engineering effort on GPUI could let web/ARIA support rot, invalidating the screen-reader fallback. _Mitigation_: Keep T3 Code's web client and its Playwright accessibility/browser tests first-class in CI.
- **Building GPUI components without semantic labels**: Skipping labels now makes later AccessKit adoption an expensive retrofit across hundreds of views. _Mitigation_: Enforce non-empty `aria_label` / tooltip / semantic metadata props on icon-only buttons and custom controls during code review from Day 1.
- **Upstream AccessKit stagnation**: If GPUI's Windows/Linux AccessKit support stalls past v1, T3 Code could remain blocked on desktop screen readers. _Mitigation_: Maintain an option to contribute targeted Apache-2.0 AccessKit patches upstream to `gpui` if needed post-v1.

## Alternatives Considered

- **Fork GPUI to implement full AccessKit macOS/Windows/Linux adapters in v1**: Unacceptable schedule risk—wiring AccessKit deeply into GPUI's layout/prepaint/text-hit-testing pipeline across three OSes is a multi-quarter framework project.
- **Keep Electron solely for accessibility parity**: Conflicts with the core Electron→GPUI migration decision; instead, the existing locally-hosted web UI (`t3` web server) already provides full browser accessibility without maintaining two desktop shells.
- **Ship basic voice capture in v1**: Rejected. Audio capture and permissions are outside the agreed v1 scope.

## Sources

- AccessKit project (Apache-2.0 / MIT): https://accesskit.dev/
- `accesskit` crate documentation: https://docs.rs/accesskit/latest/accesskit/
- Zed accessibility tracking discussion (`#6576`): https://github.com/zed-industries/zed/discussions/6576
- Zed Windows screen-reader / UIAutomation issue (`#41138`): https://github.com/zed-industries/zed/issues/41138
- WAI-ARIA Authoring Practices Guide: https://www.w3.org/WAI/ARIA/apg/
