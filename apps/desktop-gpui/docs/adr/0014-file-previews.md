# ADR 0014: File Previews

## Status

Accepted (Exotic document formats pre-decided: open externally in v1)

## Context

T3 Code's web/Electron app implements an extensive client-side file preview stack across workspace files (`apps/web/src/components/files/FilePreviewPanel.tsx:1385-1476`) and chat attachments (`apps/web/src/components/files/AttachmentFilePreview.tsx:140-150`), classified by `packages/shared/src/filePreview.ts:38-288`, `packages/shared/src/mediaPreview.ts:22-66`, and `packages/shared/src/delimitedPreview.ts:3-13`. Supporting Office suites, PDFs, EPUBs, SQLite, archives, fonts, and media natively inside the browser required bundling `pdfjs-dist`, `@betteroffice/{docx,pptx,xlsx,fonts,fonts-cjk}`, `sql.js`, `jszip`, `heic-to`, `tiff`, and custom XML/ODF/RTF Web Workers (`apps/web/package.json:18-90`, `apps/web/src/components/files/extendedDocumentPreview.ts:99-250`).

Re-implementing every rich document renderer natively in Rust/GPUI for v1 would multiply scope, binary size, and security surface with low return on a desktop OS that already ships fast native viewers (Preview.app, Quick Look, Excel/Numbers, Acrobat, media players).

## Decision

**Build native GPUI previews for text/code, Markdown, delimited tables, and standard images; embed HTML via `wry` (ADR 0011); drop-with-reason all exotic/rich binary formats (PDF, EPUB, ODP, Office, media, archives, SQLite, fonts) to an "Open Externally" card in v1.**

### Complete Inventory of Web Preview Types & v1 GPUI Decision

| Preview Type | Extensions / Kind | Current Web Implementation (`path:line`) | v1 GPUI Decision |
| --- | --- | --- | --- |
| **Plain text & source code** | `.ts`, `.rs`, `.py`, `.json`, `.log`, etc. (`text`) | `packages/shared/src/filePreview.ts:58,103-122`; `FilePreviewPanel.tsx:917-924`; `LargeFilePreview.tsx:19-45` | **Build native** — virtualized GPUI source viewer + `tree-sitter` highlighting (ADR 0012), line numbers, reveal-line, wrap toggle; plain unhighlighted mode above `FULL_TEXT_MAX_BYTES`. |
| **Markdown** | `.md`, `.mdx`, `.markdown`, `.mdown`, `.mkd` | `packages/shared/src/filePreview.ts:44,95`; `filePreviewMode.ts:13-14`; `FilePreviewPanel.tsx:1460` | **Build native** — reuse ADR 0012 Markdown renderer with Rendered / Source toggle. |
| **Delimited tables** | `.csv`, `.tsv` | `packages/shared/src/delimitedPreview.ts:3-13`; `FilePreviewPanel.tsx:1468`; `DelimitedTablePreview.tsx` | **Build native** — virtualized GPUI grid (capped at 500×50 preview rows/cols or streamed pages) + raw Source toggle. |
| **Standard raster & vector images** | `.png`, `.jpg`/`.jpeg`, `.gif`, `.webp`, `.bmp`, `.ico`, `.svg`, `.tif`/`.tiff` | `packages/shared/src/filePreview.ts:39`; `mediaPreview.ts:22-52`; `FilePreviewPanel.tsx:198-254,1389`; `PreviewImage.tsx:7-19` | **Build native** — GPUI `img`/`svg` + `image` crate (MIT/Apache-2.0) with pan/zoom, dimensions metadata, and Copy Image. |
| **Exotic image codecs** | `.heic`, `.heif`, `.avif` | `packages/shared/src/mediaPreview.ts:23,27-28`; `apps/web/package.json:74` (`heic-to`) | **Open externally** in v1 (avoids bundling libheif/dav1d native codecs; macOS ImageIO decode may be added post-v1). |
| **HTML files** | `.htm`, `.html` | `packages/shared/src/filePreview.ts:43,232`; `BrowserDocumentFrame.tsx:154-299`; `FilePreviewPanel.tsx:1398` | **Embed (`wry`)** — ephemeral, bridge-less `wry` view (ADR 0011) + native Source toggle. |
| **PDF** *(PRE-DECIDED)* | `.pdf` | `packages/shared/src/filePreview.ts:42,232`; `BrowserDocumentFrame.tsx:79-152`; `FilePreviewPanel.tsx:1391`; `PdfViewer.tsx` | **Open externally** — file metadata card + "Open in Default App" / "Reveal in Finder/Explorer". |
| **EPUB** *(PRE-DECIDED)* | `.epub` | `packages/shared/src/filePreview.ts:56,175`; `OfficeViewer.tsx:38,64-68`; `EpubViewer.tsx` | **Open externally**. |
| **OpenXML Office** *(PRE-DECIDED)* | `.docx`, `.xlsx`, `.pptx` | `packages/shared/src/filePreview.ts:49-51,168-170`; `OfficeViewer.tsx:44,51-56`; `OpenXmlOfficeViewer.tsx` | **Open externally**. |
| **OpenDocument & RTF** *(PRE-DECIDED)* | `.odt`, `.ods`, `.odp`, `.rtf` | `packages/shared/src/filePreview.ts:52-55,171-174`; `OfficeViewer.tsx:57-86`; `extendedDocumentPreview.ts:99-250` | **Open externally**. |
| **Jupyter Notebooks** | `.ipynb` | `packages/shared/src/filePreview.ts:57,176`; `OfficeViewer.tsx:40,78-81`; `NotebookPreview.tsx` | **Open externally** (with optional "View raw JSON" toggle via native source viewer). |
| **Mermaid diagrams** | `.mmd`, `.mermaid` | `packages/shared/src/filePreview.ts:45,79,96`; `FilePreviewPanel.tsx:184-186,1461`; `MermaidViewer.tsx:7-36` | **Native source text** in v1 (plus "Open Externally"); rendered diagram deferred past v1. |
| **Video** | `.mp4`, `.webm`, `.mov`, etc. | `packages/shared/src/filePreview.ts:40,276-278`; `FilePreviewPanel.tsx:438-493,1385` | **Open externally** (avoids bundling FFmpeg/GStreamer codecs and GPU video decoders). |
| **Audio** | `.mp3`, `.wav`, `.ogg`, `.flac`, `.aac`, `.m4a`, `.opus`, `.aiff`, `.weba` | `packages/shared/src/filePreview.ts:41`; `mediaPreview.ts:54-66`; `FilePreviewPanel.tsx:495-545,1387` | **Open externally**. |
| **Fonts** | `.ttf`, `.otf`, `.woff`, `.woff2` | `packages/shared/src/filePreview.ts:46,240-249`; `FilePreviewPanel.tsx:1397`; `FontFilePreview.tsx:7-13` | **Open externally**. |
| **Archives** | `.zip`, `.jar`, `.tar`, `.gz`, `.tgz`, `.dmg` | `packages/shared/src/filePreview.ts:47,126-163`; `FilePreviewPanel.tsx:1395`; `BinaryViewer.tsx:42` | **Open externally**. |
| **SQLite databases** | `.sqlite`, `.sqlite3`, `.db` | `packages/shared/src/filePreview.ts:48,133-144`; `FilePreviewPanel.tsx:1395`; `BinaryViewer.tsx:43` | **Open externally**. |
| **Unsupported / binary** | Everything else (`unsupported`) | `packages/shared/src/filePreview.ts:59,123`; `filePreviewMode.ts:23-24` | **Open externally** (metadata card + Reveal / Open). |

### Local vs. Remote External-Open Behavior

- **Local environment**: Invoke `open::that(abs_path)` (MIT, uses `open` on macOS, `ShellExecuteW` on Windows, `xdg-open` on Linux) or the user's configured preferred editor/file manager (`apps/web/src/components/chat/OpenInPicker.tsx`).
- **Remote environment (SSH / Tailscale / T3 Connect)**: Because the file lives on the remote server rather than local disk, clicking **Open Externally** fetches the signed asset URL (`apps/web/src/components/files/filePreviewMode.ts:56-73`) into a session-scoped temp cache directory (with safe sanitized filename, read-only permissions, cleaned up on exit) and then calls `open::that(temp_path)`.

## Consequences

- **Positive**: Cuts ~15–20 person-weeks of document-parser engineering and dozens of megabytes of font/PDF/Office/codec dependencies from v1 while preserving native inline preview for the >90% coding workflow (source code, Markdown, CSV/TSV, PNG/JPEG/SVG/WebP, HTML).
- **Negative**: Users inspecting agent-generated PDFs, spreadsheets, slide decks, EPUBs, or recordings leave the T3 Code window to an external OS app (a regression relative to the current Electron app's in-pane viewers).

## Risks

- **Malicious remote downloads executed by OS opener**: Opening an executable/script/shortcut (`.app`, `.exe`, `.bat`, `.sh`, `.command`, `.lnk`, `.dmg`) downloaded from a remote environment via `open::that` could execute arbitrary code. *Mitigation*: Enforce an explicit allowlist of non-executable document/media extensions for direct `open::that`; for unknown or executable extensions, only offer **Reveal in Finder/Explorer** or **Save As** with a clear warning.
- **Unbounded temp cache growth on remote opens**: Repeatedly opening large PDFs/videos from remote servers can fill `/tmp`. *Mitigation*: Cap the preview download cache (e.g., 256 MB LRU) and purge on app shutdown.
- **SVG security**: Untrusted `.svg` files can contain `<script>` or external entity references. *Mitigation*: Render SVGs solely via GPUI's static vector rasterizer (`resvg`/`usvg`, which never executes scripts or fetches external URLs), never via `wry`.

## Alternatives Considered

- **Route PDF/Office/EPUB/Video into `wry` webviews**: WebKit/WebView2 can render PDFs and MP4/MP3 natively, and could host `pdfjs-dist`/`@betteroffice/*` bundles. Rejected for v1 because it undermines the pre-decided "open externally" scope cut, reintroduces JS bundle maintenance for exotic formats, and behaves inconsistently across macOS/Windows/Linux WebKitGTK codecs.
- **Native Rust PDFium / Poppler / `calamine` / `zip` viewers**: High maintenance and C/C++ build complexity (PDFium binary distribution, font fallback) for low v1 ROI; candidates for modular post-v1 plugins if user telemetry demands them.

## Sources

- `open` crate (MIT, cross-platform OS file launcher): https://docs.rs/open/latest/open/
- `image` crate (MIT / Apache-2.0): https://docs.rs/image/latest/image/
- `resvg` / `usvg` static SVG renderer (MPL-2.0 / Apache-2.0): https://github.com/linebender/resvg
