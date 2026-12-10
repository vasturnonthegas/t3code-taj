# ADR 0013: Virtualized Diff Viewer

## Status

Accepted

## Context

The Diff Panel is one of T3 Code's highest-traffic and most performance-sensitive surfaces. In the current web/Electron app:

- **UI features (`apps/web/src/components/DiffPanel.tsx`)**:
  - **Unified ("stacked") and Split side-by-side modes** (`DiffPanel.tsx:1765-1773,2062`), plus per-panel and global **word-wrap toggle** (`DiffPanel.tsx:292-296,1781-1790,2064`) and **ignore-whitespace** flag.
  - **Intraline word diff**: Currently disabled in the main diff panel (`lineDiffType: "none"` at `DiffPanel.tsx:2063`) to keep rendering fast, though token-level word diff is valuable when reviewing narrow edits.
  - **File tree sidebar**: `apps/web/src/components/diffs/DiffFileTree.tsx:1-120` renders a collapsible, compact directory tree (`@pierre/trees`) with git status badges (`change`, `new`, `deleted`, `rename-pure`, `rename-changed`), flattened empty directories, test-file hiding, and jump-to-file reveal.
  - **Sticky file headers, hunk expansion & annotations**: `apps/web/src/components/diffs/StyledDiffCodeView.tsx:98-152` wraps `@pierre/diffs`'s `CodeView` with 32 px sticky headers (collapse/expand, `+N/-M` stats, copy path, open in editor), 24 px hunk separators that expand unchanged context lines on demand, and inline review comment annotations (`apps/web/src/components/diffs/AnnotatableCodeView.tsx:40-147`).
- **Server RPC data sources**:
  - **Checkpoint / turn diffs**: `orchestration.getTurnDiff` and `orchestration.getFullThreadDiff` (`packages/contracts/src/orchestrationV2.ts:4535-4536`, `packages/contracts/src/checkpointDiff.ts:10-68`, `apps/server/src/checkpointing/CheckpointDiffQuery.ts:61-150`) return unified Git patches (`diff: string`), optional multi-repository `repositories[]` patches, and `CHECKPOINT_DIFF_TRUNCATED_MARKER` (`"\n\n[truncated]"`).
  - **Working-tree / branch / commit review diffs**: `review.getBranchCommits`, `review.getDiffPreview`, and `review.getDiffFileContents` (`packages/contracts/src/rpc.ts:591-593`, `packages/contracts/src/review.ts:20-100`) support `metadataOnly` file-stat previews, deferred per-file patch loading (`patchesDeferred`), content fingerprints for cache reuse, and full-file content fetches (`apps/web/src/lib/diffFileContents.ts`) for hunk context expansion.

## Decision

**Build a native virtualized GPUI Diff Viewer backed by a pure-Rust unified-patch parser, `similar` (Apache-2.0) for optional intraline word diffs, and the shared `tree-sitter` highlighter from ADR 0012.**

1. **Data ingestion & background parsing**:
   - Consume existing server RPCs (`orchestration.getTurnDiff`, `orchestration.getFullThreadDiff`, `review.getDiffPreview`, `review.getDiffFileContents`, `review.getBranchCommits`) with zero server contract changes.
   - Parse unified diff text on GPUI's `BackgroundExecutor` into structured `Vec<ParsedFileDiff>` (`old_path`, `new_path`, `change_type`, `additions`, `deletions`, `hunks`, `is_binary`, `is_truncated`). Key parsed + highlighted file caches by `(file_path, fingerprint_or_hash)` so refreshes reuse unchanged files.
   - For deferred patches (`patchesDeferred: true`), render collapsed/placeholder rows from `files: ReviewDiffFileStat[]` and lazily request per-file patches as rows approach the viewport (±600 px overscan, matching `DiffPanel.tsx:193-199`).
2. **Syntax highlighting & intraline word diffs**:
   - Run `tree-sitter-highlight` (ADR 0012) per file hunk (or full file when `review.getDiffFileContents` is loaded) asynchronously, producing `Vec<HighlightRange>` per line. Lines exceeding 4,000 chars or files exceeding `DEFAULT_TOKENIZE_MAX_LENGTH` skip highlighting to cap memory.
   - Compute intraline word diffs lazily on modified paired `-`/`+` line blocks (capped at ≤ 400 chars/line and ≤ 64 consecutive modified lines) using `similar::TextDiff::from_words` (Apache-2.0); expose a setting toggle (defaulting to subtle word emphasis, off for huge diffs).
3. **Flattened virtualization in GPUI**:
   - Project all expanded files into a flat `Vec<DiffDisplayRow>` enum: `FileHeader(file_idx)`, `HunkSeparator(file_idx, hunk_idx)`, `UnifiedLine(file_idx, line_idx)`, `SplitLine(file_idx, left_opt, right_opt)`, `BinaryOrImageNotice(file_idx)`, and `InlineComment(file_idx, comment_id)`.
   - **Fast path (no word wrap, no open inline comments)**: Use GPUI `uniform_list` with fixed row heights (32 px header, 24 px hunk separator — or uniform 20 px code rows with fixed-multiple slots) for O(1) scroll math and 120 fps scrolling across 100k+ line diffs.
   - **Wrapped / annotated path**: Switch to GPUI's variable-height `list` (`ListState`) when word-wrap is enabled or inline comment cards are expanded, caching measured line-wrap heights per `(row_id, viewport_width)`.
   - Render a pinned **sticky file header overlay** above the scroll viewport derived from `first_visible_row.file_idx`, eliminating CSS `position: sticky` layout jitter.
4. **File tree sidebar**:
   - Build a virtualized `uniform_list` collapsible tree over `Vec<TreeNode>` (flattening single-child directories like `DiffFileTree.tsx:100`) showing git status indicators and `+N/-M` counts. Clicking a file jumps `scroll_to_item(file_header_row_idx)` directly in the diff list.
5. **Line selection & inline review comments**:
   - Support click/shift-click line-range selection in the gutter to attach review comments back to the composer (matching `AnnotatableCodeView.tsx`), plus standard text drag-selection within code cells and Cmd/Ctrl+C.

## Consequences

- **Positive**: Eliminates Shadow DOM / `@pierre/diffs` CSS layout feedback loops (`StyledDiffCodeView.tsx:17-22`), cuts memory on massive diffs (no retained DOM/HTML token trees), and delivers instant jump-to-file and 120 Hz scrolling across both unified and split modes.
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
