# ADR 0014: File Previews

## Status

Accepted (Exotic document formats pre-decided: open externally in v1)

## Context

T3 Code's web/Electron app implements an extensive client-side file preview stack across workspace files (`apps/web/src/components/files/FilePreviewPanel.tsx:1385-1476`) and chat attachments (`apps/web/src/components/files/AttachmentFilePreview.tsx:140-150`), classified by `packages/shared/src/filePreview.ts:38-288`, `packages/shared/src/mediaPreview.ts:22-66`, and `packages/shared/src/delimitedPreview.ts:3-13`. Supporting Office suites, PDFs, EPUBs, SQLite, archives, fonts, and media natively inside the browser required bundling `pdfjs-dist`, `@betteroffice/{docx,pptx,xlsx,fonts,fonts-cjk}`, `sql.js`, `jszip`, `heic-to`, `tiff`, and custom XML/ODF/RTF Web Workers (`apps/web/package.json:18-90`, `apps/web/src/components/files/extendedDocumentPreview.ts:99-250`).

Re-implementing every rich document renderer natively in Rust/GPUI for v1 would multiply scope, binary size, and security surface with low return on a desktop OS that already ships fast native viewers (Preview.app, Quick Look, Excel/Numbers, Acrobat, media players).

## Decision

**Build native previews for text/code, Markdown, delimited tables and standard images. Follow ADR 0011 for HTML. For rich binary formats, show file metadata and a user-initiated external-open or save action rather than porting document parsers.**

### Complete Inventory of Web Preview Types & v1 GPUI Decision

| Kind (current classifier or viewer)                                                                                                                                                                          | GPUI v1 decision                                                                                                                                                                                                                                                                           |
| ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Text/code (`apps/web/src/components/files/LargeFilePreview.tsx:40-45`)                                                                                                                                       | Native virtualized source, line numbers, reveal-line and wrap. Fall back to plain text for large files.                                                                                                                                                                                    |
| Markdown (`apps/web/src/components/files/filePreviewMode.ts:13-14`); Mermaid (`apps/web/src/components/files/FilePreviewPanel.tsx:1460-1464`)                                                                | Markdown rendered/source toggle (ADR 0012). Mermaid source and copy; defer diagram rendering.                                                                                                                                                                                              |
| CSV/TSV (`packages/shared/src/delimitedPreview.ts:3-13`)                                                                                                                                                     | Native bounded table with source toggle.                                                                                                                                                                                                                                                   |
| Images (`packages/shared/src/mediaPreview.ts:22-36`)                                                                                                                                                         | Native PNG, JPEG, GIF, WebP, BMP, ICO, TIFF and static SVG, with pan/zoom, dimensions and copy. Open HEIC, HEIF and AVIF externally.                                                                                                                                                       |
| HTML and PDF (`packages/shared/src/filePreview.ts:232-238`)                                                                                                                                                  | HTML: native source plus isolated wry rendering where ADR 0011 permits it. On Linux without inline hosting, offer the system browser for reachable preview URLs; show source for private files rather than handing an asset grant to an external browser. PDF: open in the default viewer. |
| EPUB, DOCX/XLSX/PPTX, ODT/ODS/ODP, RTF, IPYNB (`packages/shared/src/filePreview.ts:167-177`)                                                                                                                 | Open externally; notebook raw JSON may also use the source viewer.                                                                                                                                                                                                                         |
| Video (`packages/shared/src/filePreview.ts:275-278`); audio: `.mp3`, `.wav`, `.ogg`, `.oga`, `.flac`, `.aac`, `.m4a`, `.opus`, `.aiff`, `.webm-audio`, `.weba` (`packages/shared/src/mediaPreview.ts:54-66`) | Open in the default player; no embedded codecs.                                                                                                                                                                                                                                            |
| Fonts: TTF, OTF, WOFF, WOFF2 (`packages/shared/src/filePreview.ts:240-249`)                                                                                                                                  | Open externally.                                                                                                                                                                                                                                                                           |
| Archives/disk images and SQLite (`packages/shared/src/filePreview.ts:126-136`); unknown binaries                                                                                                             | No inline parsing. Open allowlisted documents in a viewer; only reveal/save unknown or potentially executable files, including JARs and disk images.                                                                                                                                       |

**Password-protected files:** Web's `FilePasswordPrompt` takes and clears the password and supports retry (`apps/web/src/components/files/FilePasswordPrompt.tsx:16-33`); PDF.js uses it to resume loading (`apps/web/src/components/files/PdfViewer.tsx:741-746`). GPUI v1 hands the original encrypted bytes to the chosen external viewer. That app prompts for the password; T3 neither requests, stores nor sends one to the server. If no suitable viewer exists, offer Save As, not an inline unlock prompt.

### Local vs. Remote External-Open Behavior

Open a known local file by path only when the environment and client share the filesystem. For a remote workspace file or server-held attachment, keep authorization with the owning environment:

1. `workspaceAssetResource` constructs a descriptor, not a URL: draft files carry a cwd; other files carry a thread ID and path (`apps/web/src/components/files/filePreviewMode.ts:56-73`). The PDF viewer passes the descriptor to the asset hook (`apps/web/src/components/files/FilePreviewPanel.tsx:303-317`).
2. Request `assets.createUrl` on that environment's RPC connection (`packages/client-runtime/src/state/assets.ts:253-264`). The server signs the encoded claims, returning `relativeUrl` and `expiresAt`, not file bytes (`apps/server/src/assets/AssetAccess.ts:1002-1023`).
3. Resolve `relativeUrl` against the prepared connection's HTTP base (`apps/web/src/assets/assetUrls.ts:61-72`, `packages/client-runtime/src/state/assets.ts:60-65`). GET that URL. The asset route resolves token and path, rejects invalid grants and serves bytes or a file response (`apps/server/src/http.ts:697-720`, `apps/server/src/http.ts:735-740`, `apps/server/src/http.ts:760-764`); signature and expiry checks are in `apps/server/src/assets/AssetAccess.ts:1034-1045`. Web's PDF save action checks the response and reads its blob (`apps/web/src/components/files/FilePreviewPanel.tsx:409-416`).
4. In GPUI, stream the successful response to a size-limited private temporary file. Use a sanitized filename and unique path; hand only the completed file to the OS viewer on user request. Do not log the bearer URL, pass it to the viewer, launch partial downloads or reinterpret a remote absolute path as local. Report access failures and allow retry with a fresh grant.

## Consequences

- **Positive**: Keeps document-parser and codec dependencies out of v1 while preserving inline source, Markdown, tables and common images.
- **Negative**: Users inspecting agent-generated PDFs, spreadsheets, slide decks, EPUBs, or recordings leave the T3 Code window to an external OS app (a regression relative to the current Electron app's in-pane viewers).

## Risks

- **Malicious remote downloads executed by OS opener**: Opening an executable/script/shortcut (`.app`, `.exe`, `.bat`, `.sh`, `.command`, `.lnk`, `.dmg`) downloaded from a remote environment via `open::that` could execute arbitrary code. _Mitigation_: Enforce an explicit allowlist of non-executable document/media extensions for direct `open::that`; for unknown or executable extensions, only offer **Reveal in Finder/Explorer** or **Save As** with a clear warning.
- **Unbounded temp cache growth on remote opens**: Repeatedly opening large PDFs/videos from remote servers can fill `/tmp`. _Mitigation_: Cap the preview download cache (e.g., 256 MB LRU) and purge on app shutdown.
- **SVG security**: Untrusted `.svg` files can contain `<script>` or external entity references. _Mitigation_: Render SVGs solely via GPUI's static vector rasterizer (`resvg`/`usvg`, which never executes scripts or fetches external URLs), never via `wry`.

## Alternatives Considered

- **Route PDF/Office/EPUB/Video into `wry` webviews**: WebKit/WebView2 can render PDFs and MP4/MP3 natively, and could host `pdfjs-dist`/`@betteroffice/*` bundles. Rejected for v1 because it undermines the pre-decided "open externally" scope cut, reintroduces JS bundle maintenance for exotic formats, and behaves inconsistently across macOS/Windows/Linux WebKitGTK codecs.
- **Native Rust PDFium / Poppler / `calamine` / `zip` viewers**: High maintenance and C/C++ build complexity (PDFium binary distribution, font fallback) for low v1 ROI; candidates for modular post-v1 plugins if user telemetry demands them.

## Sources

- `open` crate (MIT, cross-platform OS file launcher): https://docs.rs/open/latest/open/
- `image` crate (MIT / Apache-2.0): https://docs.rs/image/latest/image/
- `resvg` / `usvg` static SVG renderer (MPL-2.0 / Apache-2.0): https://github.com/linebender/resvg
