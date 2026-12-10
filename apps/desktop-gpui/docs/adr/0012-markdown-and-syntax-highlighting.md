# ADR 0012: Markdown Rendering & Syntax Highlighting

## Status

Accepted

## Context

Markdown is the primary output surface for agent turns, user messages, PR descriptions, and `.md` file previews. Today's web client implements a heavily tuned pipeline:

- **Parsing & caching**: `apps/web/src/markdown/wordsHast.ts:1-120` uses `@pierre/words` (WASM) to emit HTML, parses it to HAST, applies T3 extensions (local file links, thread links, assistant citations, Codex directives, GitHub alerts, `★ Insight ───` callouts, task checkboxes, RTL direction), and caches parsed trees up to 500k chars (`apps/web/src/components/chat/markdownRenderer.ts:18-105`).
- **Streaming block segmentation**: `apps/web/src/components/chat/markdownStreamBlocks.ts:23-112` splits streaming agent text at safe blank-line boundaries so finished blocks never re-parse while the trailing block streams.
- **Syntax highlighting**: `apps/web/src/lib/syntaxHighlighting.ts:11-38` uses `@pierre/diffs`'s WASM `highlights` lexers, with incremental line-stable streaming tokenization in `apps/web/src/lib/incrementalHighlighting.ts:57-108`.
- **Rich copy & extras**: `apps/web/src/markdown-clipboard.ts:20-108` serializes DOM selections back into clean Markdown/plain text; `apps/web/package.json:78` includes KaTeX math and `apps/web/src/components/chat/MarkdownMermaidCodeBlock.tsx:12-40` renders Mermaid diagrams once streaming completes.

## Decision

**Reuse `pulldown-cmark` (MIT) + `tree-sitter` / `tree-sitter-highlight` (MIT), and Build a custom GPUI Markdown block renderer.**

1. **Markdown parser (`pulldown-cmark` over `comrak`)**:
   - Enable tables, footnotes, strikethrough and task lists. Leave `ENABLE_SMART_PUNCTUATION` off to preserve literal quotes and dashes.
   - Use `Parser::new_ext(src, opts).into_offset_iter()` to convert the pull-event stream directly into a compact, immutable `Vec<MarkdownBlock>` (headings, paragraphs with styled runs, blockquotes/GitHub alerts, lists, tables, fenced code blocks, horizontal rules, inline images) with exact source byte ranges for links and copy serialization.
   - Post-process text/link spans to recognize T3's workspace file paths, `thread://` links, and citation chips (`apps/web/src/components/ChatMarkdown.tsx:94-150`).
2. **Syntax highlighting (`tree-sitter` + `tree-sitter-highlight`)**:
   - Start with grammars for Rust, TypeScript/TSX, JavaScript, Python, Go, JSON, YAML, TOML, shell, HTML, CSS, SQL, C/C++, Java, diff and Markdown. Verify each grammar and query license before bundling; measure binary size rather than assuming a coverage or size target has been met.
   - Normalize fence language aliases (`ts`→`typescript`, `sh`/`zsh`→`bash`, `py`→`python`, `yml`→`yaml`, etc.) and fall back gracefully to unhighlighted monospace text for unknown languages.
   - Keep capture names and source ranges independent of paint. Web resolves a palette by theme name (`apps/web/src/lib/diffRendering.ts:44-69`) and paints colors and emphasis already present on each token (`apps/web/src/components/chat/HighlightedTokens.tsx:14-21`). For GPUI, define a capture-to-style lookup shared with the diff viewer: use the selected theme's entry for a capture such as `keyword` or `string`, falling back to the default foreground. Changing themes repaints cached ranges; it does not reparse Markdown or rerun grammar queries.
3. **Streaming & incremental rendering**:
   - Port the block-splitting heuristic from `apps/web/src/components/chat/markdownStreamBlocks.ts:28-112` to Rust: split incoming markdown at top-level blank lines outside open fences/lists/tables/reference-defs.
   - Cache parsed blocks by content, not width or theme. Bound retained memory; the web cache budgets 500,000 source characters as a proxy for about 10 MB (`apps/web/src/components/chat/markdownRenderer.ts:18-21`). Cache layout separately by width. Reparse the trailing block while streaming, or the whole document when syntax spans blocks (`apps/web/src/components/chat/markdownStreamBlocks.ts:23-36`).
   - For an open streaming fenced code block, maintain a per-block `tree_sitter::Parser` + previous `Tree` (or append-only line cache) and highlight off the UI thread on GPUI's `BackgroundExecutor`, displaying plain monospace text immediately and swapping highlighted `HighlightStyle` runs as soon as the task resolves (zero frame drops).
   - **Math & Mermaid in v1**: Render `$…$` / `$$…$$` and ` ```mermaid ` blocks as clean styled monospace code blocks with a copy button in v1 (deferring native math typesetting and diagram layout past v1, or optionally opening Mermaid in an isolated `wry` preview on click).
4. **Selection & copy**:
   - Track a unified `(block_index, byte_offset)` selection range across all blocks in a message (and across consecutive messages in the thread list) via a `MarkdownSelectionController` entity, painting selection highlights over each block's `gpui::TextLayout`.
   - Because each `MarkdownBlock` retains its original source byte range from `pulldown-cmark::into_offset_iter()`, Cmd/Ctrl+C copies clean Markdown or plain text directly from the source slice—avoiding the fragile 1,200-line DOM-to-Markdown reverse serializer (`apps/web/src/markdown-clipboard.ts:1-1213`).
   - Every fenced code block gets a header bar with language badge and one-click raw-code Copy button.

## Consequences

- **Positive**: Zero WASM startup cost, sub-millisecond CommonMark/GFM parsing, incremental error-tolerant syntax highlighting even on half-streamed code blocks, instant theme switches, and trivial source-accurate copy.
- **Negative**: Custom GPUI layout code is required for GFM tables (column width measurement + horizontal scroll), nested lists, and cross-block text selection; LaTeX math and inline Mermaid SVGs are deferred past v1.

## Risks

- **Cross-block text selection UX**: GPUI's built-in `StyledText` handles single-element layout, not multi-block drag selection across paragraphs, tables, and code blocks. _Mitigation_: Build a reusable `SelectableDocument` container wrapping child `TextLayout` hit-tests (`index_for_position`) early in Phase 1 and share it across Chat Markdown and File Markdown preview.
- **Grammar binary bloat & compile time**: Compiling dozens of Tree-sitter C grammars slows incremental builds. _Mitigation_: Isolate grammars in a dedicated workspace crate (`t3-syntax`) with Cargo feature flags so UI iteration never recompiles C grammars.
- **Malicious / huge Markdown inputs**: Deeply nested lists/tables or 100k-line code blocks could stall parsing. _Mitigation_: Cap per-block syntax highlighting at `DEFAULT_TOKENIZE_MAX_LENGTH` (matching `apps/web/src/components/files/LargeFilePreview.tsx:45`) and run highlighting asynchronously.

## Alternatives Considered

- **`comrak` (BSD-2-Clause)**: Arena-allocated GFM AST with autolinks and tasklists. Slightly heavier for streaming because it builds a full AST per parse; `pulldown-cmark` is MIT, faster, and its pull-event byte-offset iterator maps directly onto our block cache.
- **`syntect` (MIT, Oniguruma/TextMate)**: Supports Sublime/VS Code `.tmLanguage` grammars, but regex backtracking on minified/long lines causes main-thread stalls (the exact reason T3 moved away from Shiki in `apps/web/src/lib/syntaxHighlighting.ts:12-15`) and lacks incremental parsing.
- **Render Markdown in `wry` webview**: Gives HTML/CSS/KaTeX/Mermaid for free, but creates an OS webview per chat pane, destroys scrolling/virtualization integration with GPUI's native thread list, and reintroduces web memory overhead.

## Sources

- `pulldown-cmark` crate (MIT): https://docs.rs/pulldown-cmark/latest/pulldown_cmark/
- `tree-sitter` & `tree-sitter-highlight` crates (MIT): https://docs.rs/tree-sitter-highlight/latest/tree_sitter_highlight/
- `comrak` crate (BSD-2-Clause): https://docs.rs/comrak/latest/comrak/
- GPUI `StyledText` / `TextLayout` API: https://docs.rs/gpui/latest/gpui/
