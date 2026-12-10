# ADR 0015: Composer Text Input & IME Handling

## Status

Accepted

## Context

T3 Code's chat composer is far richer than a plain `<textarea>`. Today's web/Electron app builds on TipTap/ProseMirror (`apps/web/package.json:47-62`, `apps/web/src/components/ComposerPromptEditorTiptap.tsx:15-100`, `apps/web/src/components/chat/ChatComposer.tsx:93-160`):

- **Multiline & formatting**: Auto-growing multiline input with soft wrap, configurable Enter-to-send vs. Shift+Enter newline, fenced code-block indentation (`ComposerPromptEditorTiptap.tsx:1598-1625`), prompt history up/down (`composerPromptHistory.ts`), and per-line RTL/BiDi direction (`ComposerPromptEditorTiptap.tsx:75,1459`).
- **IME composition**: Full CJK, dead-key, and emoji-picker composition with `isComposing` / `keyCode === 229` guards on Enter, arrow navigation, and shortcuts (`ComposerPromptEditorTiptap.tsx:1474,1523,1590-1593`), plus deleting range selections bounded by inline chips on `compositionstart` (`:838-845`).
- **Structured inline chips / mentions**: Atomic inline nodes for `@` file/folder mentions (`composer-mention` at `:288`), `/` slash commands & skills (`composer-skill` at `:358`), model mentions (`composer-model` at `:397`), assistant citations (`composer-citation` at `:462`), and context references (`composer-context-reference` at `:618`), plus pending terminal contexts (`ComposerPendingTerminalContexts.tsx`). Arrow keys step atomically across chips (`:1547-1559`), and range selections highlight spanned chips (`:824-860`).
- **Attachments, drag-drop & paste**: Image/file attachment strip with contract size/count limits (`PROVIDER_SEND_TURN_MAX_ATTACHMENTS`, `PROVIDER_SEND_TURN_MAX_IMAGE_BYTES`, `PROVIDER_SEND_TURN_MAX_FILE_BYTES` — `ChatComposer.tsx:56-59`), native file drag-and-drop (`ComposerPromptEditorTiptap.tsx:1`), clipboard image paste (`useComposerAttachmentIntake.ts:34-43`), oversized text-paste auto-conversion into `.txt` attachments (`useComposerAttachmentIntake.ts:44-48`), paste-as-text shortcut, and internal chip clipboard round-tripping (`COMPOSER_CONTEXT_CLIPBOARD_MIME` at `ComposerPromptEditorTiptap.tsx:2247`).
- **Undo/redo**: Coalesced undo grouping (`ComposerUndoGroupingExtension` at `:987`) synchronized with attachment/context undo recovery (`composerContextUndo.ts`).

### What GPUI Provides vs. What It Does Not

- **GPUI provides** low-level text shaping (`Window::text_system().shape_line` / `wrap_line`), clipboard read/write (`cx.read_from_clipboard`, `cx.write_to_clipboard`), drag-and-drop file events (`ExternalPaths`), and the OS IME bridge: `gpui::EntityInputHandler` + `ElementInputHandler` registered via `Window::handle_input(bounds, ...)`. `EntityInputHandler` supplies UTF-16-indexed hooks (`text_for_range`, `selected_text_range`, `marked_text_range`, `unmark_text`, `replace_text_in_range`, `replace_and_mark_text_in_range`, `bounds_for_range`, `character_index_for_point`) wired to macOS `NSTextInputClient`, Windows TSF/IME, and Linux XIM/Wayland `text-input-v3`.
- **GPUI does NOT provide** a built-in multiline rich text widget. Zed's `crates/editor` is **GPL-3.0** and MUST NOT be copied or depended upon in this MIT repo.

## Decision

**Build a clean-room MIT `ComposerInput` component directly on GPUI's `EntityInputHandler` and `TextSystem` primitives (optionally referencing MIT/Apache-2.0 `gpui-component` patterns for boilerplate input chrome, never Zed's GPL `editor`).**

1. **Document model (UTF-8 string/rope + atomic chip anchors)**:
   - Store prompt text in a UTF-8 buffer (`String` for v1 prompts up to `PROVIDER_SEND_TURN_MAX_INPUT_CHARS`, upgradable to `ropey::Rope` [MIT] if needed) paired with an ordered `Vec<InlineChip>` anchored at single Unicode Object Replacement Character (`\u{FFFC}`) sentinels in the text stream.
   - Because each chip occupies exactly one `\u{FFFC}` code point (1 UTF-16 unit, 3 UTF-8 bytes), cursor motion, word movement, selection ranges, undo deltas, and IME `replace_text_in_range` naturally treat every mention/skill/citation/context chip as an atomic unit without ProseMirror's DOM/contentEditable quirks.
   - Maintain an O(1) or cached UTF-8 ↔ UTF-16 offset conversion helper (`offset_to_utf16` / `utf16_to_offset`) so `EntityInputHandler` never splits a multi-byte UTF-8 character or surrogate pair.
2. **IME composition**:
   - Store `marked_range: Option<Range<usize>>` on the `ComposerInput` entity.
   - In `replace_and_mark_text_in_range`, replace the target range (or active `marked_range`/selection), update `marked_range`, and paint a platform-native underline beneath the marked span.
   - In `bounds_for_range`, query the cached wrapped `ShapedLine` array for the exact screen `Bounds<Pixels>` of the caret/marked range so macOS/Windows/Linux OS IME candidate popups anchor accurately below the cursor.
   - Gate Enter-to-send, Tab-complete, mention-menu arrows, and prompt history on `marked_range.is_none()` (matching `ComposerPromptEditorTiptap.tsx:1590-1593`).
3. **Mentions, slash commands & chips**:
   - On every non-IME text mutation, scan backward from the caret for `@` or `/` trigger tokens (porting `detectComposerTrigger` from `apps/web/src/composer-logic.ts`), opening a GPUI anchored popup menu (`ComposerCommandMenu`). Selecting an item replaces the trigger range with `\u{FFFC}` + the typed `InlineChip` payload and appends a trailing space.
   - Render `\u{FFFC}` positions inline by measuring chip pill widths and reserving inline boxes or painting chip badges at shaped placeholder advances (matching web's chip styling).
4. **Paste, drag-drop & attachments**:
   - Intercept Cmd/Ctrl+V before text insertion: inspect `cx.read_from_clipboard()` for image data (PNG/TIFF/JPEG → add to `ComposerAttachmentStrip`), file paths (attach or insert `@` mention), custom T3 chip metadata, or plain text (auto-convert pastes exceeding the text-length threshold into a `.txt` attachment per `useComposerAttachmentIntake.ts:44-48`; honor Shift+Cmd/Ctrl+V paste-as-text).
   - Handle GPUI `ExternalPaths` drop events on the composer container to attach dropped images/files or insert folder mentions.
5. **Undo / redo**:
   - Implement a deterministic snapshot/delta `UndoStack` (coalescing consecutive single-character inserts within 500 ms and breaking on whitespace, paste, chip insertion, or IME commit) storing `(text, chips, selection, removed_attachment_refs)` so Cmd/Ctrl+Z atomically restores deleted chips and their attachment bindings (matching `composerContextUndo.ts`).
6. **v1 scope trim**: Ship plain text + atomic inline chips + fenced-code auto-indent in v1; defer WYSIWYG inline bold/italic/heading formatting inside the composer (`RICH_TEXT_EXTENSIONS` in `ComposerPromptEditorTiptap.tsx:1437`) past v1 since prompts serialize to plain Markdown on send.

## Consequences

- **Positive**: Eliminates contentEditable/ProseMirror IME bugs (like Chrome's chip-boundary bug at `ComposerPromptEditorTiptap.tsx:838`), delivers zero-latency native typing and accurate OS IME candidate placement, and stays 100% MIT-licensed.
- **Negative**: Building a rock-solid multiline editor (word wrapping, Home/End/Cmd+Arrow, double/triple-click selection, mouse drag selection, scroll-caret-into-view, BiDi) is a substantial engineering investment (~2k–3k LOC + exhaustive IME tests across macOS/Windows/Linux).

## Risks

- **UTF-8 / UTF-16 index mismatch panics**: OS IMEs pass UTF-16 ranges; slicing a Rust `String` on an unaligned byte boundary panics. *Mitigation*: Funnel all `EntityInputHandler` ranges through a single fuzz-tested `Utf16Mapper` with emoji/CJK/surrogate-pair unit tests.
- **Inline chip width measurement in wrapped lines**: GPUI's `TextSystem::wrap_line` wraps uniform runs and does not natively lay out arbitrary inline widget widths mid-line. *Mitigation*: Either measure chip pills and substitute exact-width space/custom-advance runs during line shaping (painting the chip quad over that span) or render chips via custom styled monospace/pill runs with padding, validating wrap boundaries in tests.
- **Linux Wayland IME quirks**: Upstream GPUI Linux IME (`text-input-v3` / IBus / Fcitx5) has historically lagged macOS/Windows. *Mitigation*: Pin a GPUI revision with verified `text-input-v3` support and include a manual CJK IME verification gate in release QA.

## Alternatives Considered

- **Adopt `gpui-component`'s `InputState` (Apache-2.0) directly**: Good starting reference for single/multiline GPUI text inputs and `EntityInputHandler` wiring, but lacks T3's atomic inline mention/citation/context chips and attachment-coupled undo stack. We may adopt its low-level line-wrapping helpers (Apache-2.0 compatible) while owning `ComposerInput`.
- **Copy/adapt Zed's `crates/editor`**: Rejected unconditionally due to GPL-3.0 license incompatibility.
- **Embed TipTap inside a `wry` webview for the composer**: Rejected—would break focus/keybinding cohesion with GPUI, introduce startup lag on the most frequently used widget, and reintroduce native-overlay clipping bugs with mention popups (ADR 0011).

## Sources

- GPUI `EntityInputHandler` & `ElementInputHandler` docs: https://docs.rs/gpui/latest/gpui/trait.EntityInputHandler.html
- GPUI `Window::handle_input` docs: https://docs.rs/gpui/latest/gpui/struct.Window.html
- `gpui-component` input implementation reference (Apache-2.0): https://github.com/longbridge/gpui-component
- `ropey` UTF-8/UTF-16 rope crate (MIT): https://docs.rs/ropey/latest/ropey/
