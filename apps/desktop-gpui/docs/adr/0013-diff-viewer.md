# ADR 0013: Virtualized Diff Viewer

## Status

Accepted

## Context

The Diff Panel is one of T3 Code's highest-traffic and most performance-sensitive surfaces. In the current web/Electron app:

- **UI features (`apps/web/src/components/DiffPanel.tsx`)**:
  - **Layout**: The panel supports unified and split diffs, a wrap override and ignore-whitespace (`apps/web/src/components/DiffPanel.tsx:288-298`). It passes layout and overflow to the renderer with intraline word diffs disabled (`apps/web/src/components/DiffPanel.tsx:2062-2064`).
  - **File tree sidebar**: `apps/web/src/components/diffs/DiffFileTree.tsx:1-120` renders a collapsible, compact directory tree (`@pierre/trees`) with git status badges (`change`, `new`, `deleted`, `rename-pure`, `rename-changed`), flattened empty directories, test-file hiding, and jump-to-file reveal.
  - **Sticky file headers, hunk expansion & annotations**: `apps/web/src/components/diffs/StyledDiffCodeView.tsx:98-152` wraps `@pierre/diffs`'s `CodeView` with 32 px sticky headers (collapse/expand, `+N/-M` stats, copy path, open in editor), 24 px hunk separators that expand unchanged context lines on demand, and inline review comment annotations (`apps/web/src/components/diffs/AnnotatableCodeView.tsx:40-147`).
- **Server RPC data sources**:
  - **Checkpoint / turn diffs**: `orchestration.getTurnDiff` and `orchestration.getFullThreadDiff` (`packages/contracts/src/orchestrationV2.ts:4535-4536`) return patch text and optional per-repository patches (`packages/contracts/src/checkpointDiff.ts:24-44`). Preserve the truncation marker when a patch was cut short (`packages/contracts/src/checkpointDiff.ts:7-8`).
  - **Working-tree / branch / commit review diffs**: `review.getBranchCommits`, `review.getDiffPreview`, and `review.getDiffFileContents` (`packages/contracts/src/rpc.ts:591-593`, `packages/contracts/src/review.ts:20-100`) support `metadataOnly` file-stat previews, deferred per-file patch loading (`patchesDeferred`), content fingerprints for cache reuse, and full-file content fetches (`apps/web/src/lib/diffFileContents.ts`) for hunk context expansion.

## Decision

**Build a native virtualized GPUI Diff Viewer backed by a pure-Rust unified-patch parser, `similar` (Apache-2.0) for optional intraline word diffs, and the shared `tree-sitter` highlighter from ADR 0012.**

1. **Data ingestion & background parsing**:
   - Consume existing server RPCs (`orchestration.getTurnDiff`, `orchestration.getFullThreadDiff`, `review.getDiffPreview`, `review.getDiffFileContents`, `review.getBranchCommits`) with zero server contract changes.
   - Parse unified diff text on GPUI's `BackgroundExecutor` into structured `Vec<ParsedFileDiff>` (`old_path`, `new_path`, `change_type`, `additions`, `deletions`, `hunks`, `is_binary`, `is_truncated`). Key parsed + highlighted file caches by `(file_path, fingerprint_or_hash)` so refreshes reuse unchanged files.
   - For deferred patches (`patchesDeferred: true`), render placeholder rows from the file stats and request per-file patches as they approach the viewport (web uses a 600 px margin: `apps/web/src/components/DiffPanel.tsx:193-199`).
2. **Syntax highlighting & intraline word diffs**:
   - Run `tree-sitter-highlight` (ADR 0012) per file hunk (or full file when `review.getDiffFileContents` is loaded) asynchronously, producing `Vec<HighlightRange>` per line. Lines exceeding 4,000 chars or files exceeding `DEFAULT_TOKENIZE_MAX_LENGTH` skip highlighting to cap memory.
   - Compute intraline word diffs lazily on modified paired `-`/`+` line blocks (capped at ≤ 400 chars/line and ≤ 64 consecutive modified lines) using `similar::TextDiff::from_words` (Apache-2.0); expose a setting toggle (defaulting to subtle word emphasis, off for huge diffs).
3. **Flattened virtualization in GPUI**:
   - Project all expanded files into a flat `Vec<DiffDisplayRow>` enum: `FileHeader(file_idx)`, `HunkSeparator(file_idx, hunk_idx)`, `UnifiedLine(file_idx, line_idx)`, `SplitLine(file_idx, left_opt, right_opt)`, `BinaryOrImageNotice(file_idx)`, and `InlineComment(file_idx, comment_id)`.
   - **Fast path**: Use GPUI `uniform_list` only if every item, including headers and separators, occupies the same height. Use the variable-height list for mixed heights; do not use the first code row to estimate all other row types.
   - **Wrapped / annotated path**: Switch to GPUI's variable-height `list` (`ListState`) when word-wrap is enabled or inline comment cards are expanded, caching measured line-wrap heights per `(row_id, viewport_width)`.
   - Render a pinned **sticky file header overlay** above the scroll viewport derived from `first_visible_row.file_idx`, eliminating CSS `position: sticky` layout jitter.
4. **File tree sidebar**:
   - Build a virtualized collapsible tree over `Vec<TreeNode>` with compact directories (`apps/web/src/components/diffs/DiffFileTree.tsx:98-106`), git status indicators and `+N/-M` counts. Clicking a file jumps to its header in the diff list.
5. **Line selection & inline review comments**:
   - Support click/shift-click line-range selection in the gutter to attach review comments back to the composer (matching `AnnotatableCodeView.tsx`), plus standard text drag-selection within code cells and Cmd/Ctrl+C.

## Consequences

- **Positive**: The GPUI viewer does not need the web workaround for split-column widths shifting as rows mount (`apps/web/src/components/diffs/StyledDiffCodeView.tsx:17-22`). Measure scrolling and jump-to-file latency on a large diff in both layouts; virtualization is not itself a frame-rate guarantee.
- **Negative**: We build and maintain unified-diff parsing, split-row alignment, hunk context expansion, and gutter selection in Rust; inline editing inside the diff view (not currently used in `DiffPanel`) stays out of scope for v1.

## Risks

- **Split-view horizontal scroll synchronization**: Left and right panes in unwrapped split mode must scroll horizontally in lockstep without drift. *Mitigation*: Share a single `horizontal_scroll_offset: Pixels` state across both split columns inside the `DiffView` entity.
- **Variable-height scroll jumping under word-wrap**: Rapidly scrolling through wrapped lines can shift scroll offsets if heights are estimated lazily. *Mitigation*: Pre-estimate wrapped line counts from monospace `line_chars / cols` (exact for monospace ASCII, near-exact for CJK) when populating `ListState`.
- **Large generated files / lockfiles**: Single 50k-line diffs can spike parse time. *Mitigation*: Auto-collapse generated/lockfile entries and files > 2,000 changed lines with an explicit "Expand diff" button, mirroring web collapse behavior (`apps/web/src/lib/diffCollapse.ts`).

## Alternatives Considered

- **Embed `@pierre/diffs` inside a `wry` webview**: Gives immediate feature parity with web, but reintroduces webview memory/IPC overhead, native-overlay z-order clashes with GPUI menus (ADR 0011), and inconsistent fonts/keybindings.
- **Compute diffs locally with `git2` / `gix` in GPUI**: Breaks remote environments (SSH / T3 Connect) where the repository lives on the remote server. Diffs MUST remain server-sourced over RPC.
- **Reuse Zed's `multi_buffer` / diff crates**: Prohibited due to Zed's GPL-3.0 license on editor/workspace crates.

## Sources

- `similar` crate (Apache-2.0, Myers/Patience/LCS word & line diffing): https://docs.rs/similar/latest/similar/
- GPUI `uniform_list` & `ListState` virtualization primitives: https://docs.rs/gpui/latest/gpui/fn.uniform_list.html
- `tree-sitter-highlight` crate (MIT): https://docs.rs/tree-sitter-highlight/latest/tree_sitter_highlight/
