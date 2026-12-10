# ADR 0015: Composer Text Input & IME Handling

## Status

Accepted

## Context

The web composer distinguishes composing text, navigating structured context chips and dispatching commands. Arrow keys step across adjacent chips (`apps/web/src/components/ComposerPromptEditorTiptap.tsx:1547-1559`); Enter during composition must not send a message (`apps/web/src/components/ComposerPromptEditorTiptap.tsx:1590-1593`). Indentation inside a code block is another command, not ordinary Tab traversal (`apps/web/src/components/ComposerPromptEditorTiptap.tsx:1598-1609`). Clipboard content may be text, files or structured context, so paste cannot always mean "insert this string."

### What GPUI Provides vs. What It Does Not

- GPUI's [input-handler contract](https://docs.rs/gpui/0.2.2/gpui/trait.EntityInputHandler.html) exposes selected/marked text ranges, replacement, IME geometry and hit-testing. Register the focused element with [`Window::handle_input`](https://docs.rs/gpui/0.2.2/gpui/struct.Window.html#method.handle_input). These are editing primitives, not a T3 composer.
- At the GPUI 0.2.2 source revision, [the X11 backend attempts to initialize an XIM client](https://github.com/zed-industries/zed/blob/69e2130295c2649963eb639fc70b4f2ee8ea1624/crates/gpui/src/platform/linux/x11/client.rs#L428-L433) and [Wayland handles text-input-v3 commit and preedit events](https://github.com/zed-industries/zed/blob/69e2130295c2649963eb639fc70b4f2ee8ea1624/crates/gpui/src/platform/linux/wayland/client.rs#L1432-L1462). This establishes code paths, not compatibility with a particular input method, compositor or the eventual desktop pin.

## Decision

**Build a clean-room MIT `ComposerInput` component directly on GPUI's `EntityInputHandler` and `TextSystem` primitives (optionally referencing MIT/Apache-2.0 `gpui-component` patterns for boilerplate input chrome, never Zed's GPL `editor`).**

1. **Document model (UTF-8 string/rope + atomic chip anchors)**:
   - Store prompt text in a UTF-8 buffer (`String` for v1 prompts up to `PROVIDER_SEND_TURN_MAX_INPUT_CHARS`, upgradable to `ropey::Rope` [MIT] if needed) paired with an ordered `Vec<InlineChip>` anchored at single Unicode Object Replacement Character (`\u{FFFC}`) sentinels in the text stream.
   - Treat a sentinel and its anchored chip as one edit: movement crosses it in one step, and replacing a range removes the associated chips in the same undo transaction. A literal pasted `\u{FFFC}` without chip metadata is not a context reference.
   - Maintain an O(1) or cached UTF-8 ↔ UTF-16 offset conversion helper (`offset_to_utf16` / `utf16_to_offset`) so `EntityInputHandler` never splits a multi-byte UTF-8 character or surrogate pair.
2. **IME composition**:
   - Store `marked_range: Option<Range<usize>>` on the `ComposerInput` entity.
   - In `replace_and_mark_text_in_range`, replace the target range (or active `marked_range`/selection), update `marked_range`, and paint a platform-native underline beneath the marked span.
   - In `bounds_for_range`, query the cached wrapped `ShapedLine` array for the exact screen `Bounds<Pixels>` of the caret/marked range so macOS/Windows/Linux OS IME candidate popups anchor accurately below the cursor.
   - While the IME handles a key, suppress Enter-to-send, Tab-complete, mention-menu arrows and prompt history. The Enter that commits a candidate must not also send, even if it clears `marked_range` in the same event.
3. **Mentions, slash commands & chips**:
   - On every non-IME text mutation, scan backward from the caret for `@` or `/` trigger tokens (porting `detectComposerTrigger` from `apps/web/src/composer-logic.ts`), opening a GPUI anchored popup menu (`ComposerCommandMenu`). Selecting an item replaces the trigger range with `\u{FFFC}` + the typed `InlineChip` payload and appends a trailing space.
   - Render `\u{FFFC}` positions inline by measuring chip pill widths and reserving inline boxes or painting chip badges at shaped placeholder advances (matching web's chip styling).
4. **Paste, drag-drop & attachments**:
   - Classify a paste before inserting text. Preserve internal chip metadata alongside a plain-text fallback (`apps/web/src/components/ComposerPromptEditorTiptap.tsx:2241-2249`). For an image, follow the same intake as a dropped file: prepare within the image limit and materialize bytes before publishing the attachment (`readComposerImageBytes`, `apps/web/src/components/chat/useComposerAttachmentIntake.ts:391-407`).
   - For text, account for the replaced selection, the input limit and the paste-as-text shortcut. The web hook calls `pastedTextDisposition` and checks whether an attachment can be staged (`apps/web/src/components/chat/useComposerAttachmentIntake.ts:549-583`), then creates/stages the text file (`apps/web/src/components/chat/useComposerAttachmentIntake.ts:591-611`). Match the **32 KiB byte** threshold and the Shift+Cmd/Ctrl+V bypass, not a character-count-only rule (`packages/client-runtime/src/textPaste.ts:1-5`, `packages/client-runtime/src/textPaste.ts:13-44`).
   - Handle GPUI `ExternalPaths` drop events on the composer container to attach dropped images/files or insert folder mentions.
5. **Undo / redo**:
   - Implement a deterministic snapshot/delta `UndoStack` (coalescing consecutive single-character inserts within 500 ms and breaking on whitespace, paste, chip insertion, or IME commit) storing `(text, chips, selection, removed_attachment_refs)` so Cmd/Ctrl+Z atomically restores deleted chips and their attachment bindings (matching `composerContextUndo.ts`).
6. **v1 scope trim**: Ship plain text, atomic inline chips and fenced-code indentation. Defer WYSIWYG formatting rather than port both web editor modes (`apps/web/src/components/ComposerPromptEditorTiptap.tsx:1435-1440`).

## Consequences

- **Positive**: T3 owns the editing transactions and need not reproduce the browser workaround for composition across chip boundaries (`apps/web/src/components/ComposerPromptEditorTiptap.tsx:838-844`).
- **Negative**: Building a rock-solid multiline editor (word wrapping, Home/End/Cmd+Arrow, double/triple-click selection, mouse drag selection, scroll-caret-into-view, BiDi) is a substantial engineering investment (~2k–3k LOC + exhaustive IME tests across macOS/Windows/Linux).

## Risks

- **UTF-8 / UTF-16 index mismatch panics**: OS IMEs pass UTF-16 ranges; slicing a Rust `String` on an unaligned byte boundary panics. _Mitigation_: Funnel all `EntityInputHandler` ranges through a single fuzz-tested `Utf16Mapper` with emoji/CJK/surrogate-pair unit tests.
- **Inline chip width measurement in wrapped lines**: GPUI's `TextSystem::wrap_line` wraps uniform runs and does not natively lay out arbitrary inline widget widths mid-line. _Mitigation_: Either measure chip pills and substitute exact-width space/custom-advance runs during line shaping (painting the chip quad over that span) or render chips via custom styled monospace/pill runs with padding, validating wrap boundaries in tests.
- **Platform QA**: On the chosen GPUI revision, test composition, cancellation, candidate positioning after wrapping and a commit adjacent to a chip on macOS, Windows, X11 and Wayland. Verify a CJK candidate commit does not send, and that the next explicit Enter can send. Do not infer an OS-level pass from handler unit tests.

## Alternatives Considered

- **Adopt `gpui-component`'s `InputState` (Apache-2.0) directly**: Good starting reference for single/multiline GPUI text inputs and `EntityInputHandler` wiring, but lacks T3's atomic inline mention/citation/context chips and attachment-coupled undo stack. We may adopt its low-level line-wrapping helpers (Apache-2.0 compatible) while owning `ComposerInput`.
- **Copy/adapt Zed's `crates/editor`**: Rejected unconditionally due to GPL-3.0 license incompatibility.
- **Embed TipTap inside a `wry` webview for the composer**: Rejected—would break focus/keybinding cohesion with GPUI, introduce startup lag on the most frequently used widget, and reintroduce native-overlay clipping bugs with mention popups (ADR 0011).

## Sources

- GPUI `EntityInputHandler` & `ElementInputHandler` docs: https://docs.rs/gpui/latest/gpui/trait.EntityInputHandler.html
- GPUI `Window::handle_input` docs: https://docs.rs/gpui/latest/gpui/struct.Window.html
- `gpui-component` input implementation reference (Apache-2.0): https://github.com/longbridge/gpui-component
- `ropey` UTF-8/UTF-16 rope crate (MIT): https://docs.rs/ropey/latest/ropey/
