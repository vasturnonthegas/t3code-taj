# ADR 0016: Accessibility (& Voice Deferral)

## Status

Accepted (Voice pre-decided: deferred past v1)

## Context

Moving from Electron to GPUI fundamentally changes T3 Code's accessibility foundation:

- **What Electron provides today**: Electron embeds Chromium's Blink accessibility engine, automatically projecting the DOM into macOS NSAccessibility (VoiceOver), Windows UIAutomation (NVDA/JAWS), and Linux AT-SPI (Orca). On top of that, T3 Code's web UI uses `@base-ui/react` (`apps/web/package.json:17`) for WAI-ARIA dialogs, menus, comboboxes, and focus trapping; explicit `aria-live="polite"` / `role="status"` announcers (`apps/web/src/components/BackgroundThreadAnnouncer.tsx:91`, `apps/web/src/components/settings/ProviderSetupSection.tsx:218`, `apps/web/src/lib/bootError.ts:270`); `aria-owns` bridging for fixed webview layers (`apps/web/src/browser/BrowserSurfaceSlot.tsx:121-122`); `prefers-reduced-motion` checks (`apps/web/src/lib/snapShotAnimation.ts:107`, `apps/web/src/speech/readAloudHighlight.ts:519`); and full keyboard navigation. *(Note: `apps/desktop/src/snapShot/SnapShotAccessibility.ts` is unrelated to assistive screen readers—it checks macOS Accessibility OS permissions for SnapShot window/element capture.)*
- **Current GPUI & AccessKit status (2026)**: GPUI renders directly via Metal/DirectX/Vulkan without native OS controls, so screen readers receive nothing unless GPUI publishes a semantic tree via **AccessKit** (`accesskit`, Apache-2.0/MIT). While GPUI has started adding AccessKit dependencies and element-level ARIA property stubs (`aria_label`, `aria_selected`, `aria_expanded`), end-to-end platform accessibility trees remain incomplete—particularly on Windows UIAutomation (`zed-industries/zed#41138`) and complex custom views like editors/terminals (`zed-industries/zed#6576`). Zed itself is not yet usable day-to-day with VoiceOver, NVDA, JAWS, or Orca.

## Decision

**Commit to full keyboard-first, visual, and motion accessibility in v1 while annotating GPUI components for AccessKit readiness; explicitly acknowledge the screen-reader gap in v1 and direct assistive-technology users to T3 Code's web client until upstream GPUI AccessKit support matures.**

1. **v1 Accessibility Commitment (Must Ship)**:
   - **100% Keyboard Operability**: Every interactive control (sidebar, thread list, composer, diff viewer, terminal drawer, command palette, settings, dialogs, menus) MUST have a `FocusHandle`, deterministic `Tab`/`Shift+Tab` traversal order, `Escape` dismissal, focus trapping in modals, and visible high-contrast focus rings.
   - **Visual & Motion Accessibility**: Honor OS dark/light/high-contrast appearance, respect configurable UI/code/terminal font scaling (matching `apps/web/src/appearanceFonts.ts`), maintain WCAG AA contrast ratios across default light and dark themes, and honor OS `prefers-reduced-motion` (zero continuous repainting animations, matching `AGENTS.md`).
   - **AccessKit Semantic Hygiene**: Attach semantic roles, labels, and state metadata to our GPUI UI primitives (`Button`, `Dialog`, `Menu`, `Tabs`, `List`, `ComposerInput`) wherever GPUI exposes accessibility builder hooks, so that as upstream GPUI enables macOS/Windows/Linux AccessKit adapters, T3 Code gains screen-reader coverage without a UI rewrite.
2. **Honest v1 Gap & Mitigation**:
   - **Gap**: Because upstream GPUI does not yet publish a complete platform accessibility tree for custom GPUI surfaces, **v1 of the GPUI desktop client will NOT meet WCAG 2.1 AA screen-reader compliance** (VoiceOver, NVDA, JAWS, Orca will not be able to read chat transcripts, diffs, terminals, or the composer reliably).
   - **Mitigation**: Document this limitation transparently in release notes and in-app Accessibility settings, and provide a one-click **"Open in Browser"** fallback to T3 Code's local web UI (`t3` / `app.t3.codes`), which remains fully supported and retains full browser/DOM screen-reader support.
   - **Post-v1 Tracking**: Track upstream `zed-industries/zed` AccessKit milestones and validate VoiceOver + NVDA smoke flows as a Phase-2 release gate once GPUI exposes complete `accesskit::TreeUpdate` adapters.

### Voice Input & Read Aloud (Pre-Decided: Deferred Past v1)

T3 Code's current web/Electron client provides voice dictation via macOS native Apple Speech (`apps/desktop/src/speech/AppleSpeech.ts:63-74`), browser PCM microphone capture (`apps/web/src/speech/voiceInputSession.ts`), and cloud transcription providers (OpenAI, xAI, OpenRouter, ElevenLabs — `packages/contracts/src/speech.ts:12-33`), plus Read Aloud text-to-speech (`apps/web/src/speech/readAloud.ts`, `apps/web/src/components/chat/ReadAloudBar.tsx`). **All in-app voice input and Read Aloud features are pre-decided deferred past v1** for the GPUI desktop client so v1 avoids cross-platform audio capture (`cpal`), native Apple Speech subprocess/FFI wiring, audio playback pipelines, and microphone permission UX; users needing voice dictation in v1 can use native OS dictation (macOS Dictation / Windows Voice Typing), which works directly through GPUI's `EntityInputHandler` (ADR 0015), or use the web client.

## Consequences

- **Positive**: Delivers crisp keyboard-first ergonomics, high-contrast/font scaling, and reduced-motion compliance from day one while keeping our GPUI components structurally ready for AccessKit; avoids blocking v1 on upstream GPUI work outside our control or building a parallel audio/speech stack.
- **Negative**: Screen-reader users cannot migrate off the Electron or web client during v1; voice dictation and Read Aloud users must stay on web or use OS-level dictation until post-v1.

## Risks

- **Accidental regression of web accessibility**: Focusing engineering effort on GPUI could let web/ARIA support rot, invalidating the screen-reader fallback. *Mitigation*: Keep T3 Code's web client and its Playwright accessibility/browser tests first-class in CI.
- **Building GPUI components without semantic labels**: Skipping labels now makes later AccessKit adoption an expensive retrofit across hundreds of views. *Mitigation*: Enforce non-empty `aria_label` / tooltip / semantic metadata props on icon-only buttons and custom controls during code review from Day 1.
- **Upstream AccessKit stagnation**: If GPUI's Windows/Linux AccessKit support stalls past v1, T3 Code could remain blocked on desktop screen readers. *Mitigation*: Maintain an option to contribute targeted Apache-2.0 AccessKit patches upstream to `gpui` if needed post-v1.

## Alternatives Considered

- **Fork GPUI to implement full AccessKit macOS/Windows/Linux adapters in v1**: Unacceptable schedule risk—wiring AccessKit deeply into GPUI's layout/prepaint/text-hit-testing pipeline across three OSes is a multi-quarter framework project.
- **Keep Electron solely for accessibility parity**: Conflicts with the core Electron→GPUI migration decision; instead, the existing locally-hosted web UI (`t3` web server) already provides full browser accessibility without maintaining two desktop shells.
- **Ship basic voice capture in v1**: Rejected—pre-decided deferred past v1 to avoid audio device/permission complexity when OS dictation already integrates with `EntityInputHandler`.

## Sources

- AccessKit project (Apache-2.0 / MIT): https://accesskit.dev/
- `accesskit` crate documentation: https://docs.rs/accesskit/latest/accesskit/
- Zed accessibility tracking discussion (`#6576`): https://github.com/zed-industries/zed/discussions/6576
- Zed Windows screen-reader / UIAutomation issue (`#41138`): https://github.com/zed-industries/zed/issues/41138
- WAI-ARIA Authoring Practices Guide: https://www.w3.org/WAI/ARIA/apg/
