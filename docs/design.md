# Thing Viewer design

Status: native GPUI/PDFium shell implemented; remaining architecture is a roadmap.
Working name: Thing Viewer (`tv`). See the README for current implementation
status and the UI contract for current key bindings.

Build a Linux-first Rust reader with Zathura's quiet, keyboard-driven feel and
convenient defaults: resume the last document, preserve your place, and switch
recent files immediately. PDF stays paged. DOCX becomes reflowed text, with
approximate formatting accepted by design. Keep document work off the UI thread
and avoid permanent background processes.

## Product scope

The first release should feel complete for everyday PDF and DOCX reading:

- Open local files from the command line, a picker, or drag and drop.
- Restore document position, zoom or text size, rotation, and viewing mode.
- Search within the current document, select and copy text, follow links, and
  navigate its outline when available.
- Offer fuzzy recents, pinned documents, and a previous-document shortcut.
- Provide continuous scrolling, fit-width and fit-page for PDF, and a readable
  text column for DOCX. Support both keyboard and pointer input.
- Keep settings and history local, with a way to forget an entry or all history.

Editing, annotations, OCR, cloud sync, a library indexer, browser content, and
perfect Word pagination are outside the first release. EPUB, plain text, images,
and other formats can follow through the same content model. Legacy `.doc` is
not DOCX and needs a separate future importer. The
[README format checklist](../README.md#format-support-checklist) maps the proposed
format roadmap to rendering paths and completion criteria; deferred candidates
do not expand the first-release scope.

Zathura already restores position and includes recents in completion. The
distinction here is their prominence and defaults, plus DOCX support; these are
not all new capabilities relative to Zathura. See its documented
[`open-first-page`, `show-recent`, and history options](https://github.com/pwmt/zathura/blob/develop/doc/man/zathurarc.5.rst).

## Reading and switching

One active document per window. No permanent sidebar, toolbar, tab strip, or
thumbnail grid. A slim buffer line matching the canvas overlays the bottom of the full
document viewport, showing file name, page/count, and changed zoom or rotation.
Recent thumbnails appear only in their temporary overlay. Keep document colors
unchanged by default; theme the surrounding UI independently.

The [UI contract](ui/README.md) defines the native reader shell. Typing `:`
temporarily replaces the bottom status line
with a Vim-style command input. `:open` opens a floating file/path picker;
`:recent` toggles a floating recent-document picker. Rich interactions belong in
overlays, not an expanded bottom buffer. A small `:` control opens command input;
the buffer line has no separate recents control.

The document occupies the full available window, with fit-width as the default.
There are no editor-style NORMAL/INSERT labels. Reading shortcuts are always
available when a text field or overlay is not active; future selection/highlight
tools can add a visual context without turning the reader into a modal editor.
Current native bindings take precedence over older proposed bindings below.

The main interactions are:

1. **Launch with a file:** open that file, restoring its saved place. An explicit
   `--page N` overrides saved position for PDF; report an error for reflowed
   content instead of inventing Word page numbers.
2. **Launch without a file:** resume the most recently used document that opened
   successfully. If unavailable, show recents with that entry marked missing.
   First launch shows a small open-file prompt and shortcuts.
3. **Open recents:** `:recent` or `Ctrl+P` toggles a centered, compact overlay with
   a focused search field. Initially show the four most recent other documents;
   search filters the full history and shows up to four results.
   Each card shows a cached first-page cover and a bookmark badge with the saved
   page number, with document name and total page count below. Match name and
   path. Pinning remains planned; current ordering is most recent use. Covers
   are rendered once on open in their original colors and orientation, so
   opening this menu performs no document parsing or re-rendering.
4. **Switch:** Enter commits a selection and restores its place. Escape dismisses
   without changing the reader. Moving through rows does not open documents or
   reorder history. Keep the current document visible until its replacement is
   ready; a failed open leaves it intact.
5. **Return:** previous-document switches between the last two successful opens.
   Remember both positions. A small in-memory cache may keep the previous handle
   warm within the same memory budget, but recents need not stay open.

Proposed default keys, all routed through named actions and later configurable:

- `Ctrl+O`: open a file. `Ctrl+P`: fuzzy recents. `Ctrl+Tab`: previous document.
- `j/k`, arrows, wheel: scroll. `Space/Shift+Space`: viewport down/up.
- `gg/G`: start/end. `42G`: PDF page 42. `+/-`: zoom or DOCX text size.
- `/` or `Ctrl+F`: search. `n/N`: next/previous hit. `Tab`: outline.
- `f`: fit page; `w`: fit width, applicable to PDF. `F11`: fullscreen.
- `:`: bottom command input, initially `open`, `recent`, `help`, `forget`, `quit`.
  Commands that need richer input open a separate overlay.
- `Esc`: close overlay or cancel operation. `q`: quit from reading mode.

Text fields capture typing; reader shortcuts never fire through them. Mouse
selection, clipboard copy, focus order, labels, and visible focus indicators are
part of the UI spike. System file dialogs should use desktop portals where
available; avoid shelling out to a specific file manager.

## UI framework decision

**Implemented choice: GPUI 0.2.2 for the first native shell.** Its action model,
custom elements, and use in Zed fit a keyboard-driven reader. It is still
pre-1.0 and explicitly warns about breaking changes. Pin a published compatible
release set or one exact upstream revision; do not combine examples from
different GPUI forks or release generations. Linux needs the corresponding
Wayland/X11 platform backends. These properties come from
[GPUI's upstream guide](https://github.com/zed-industries/zed/blob/main/crates/gpui/README.md).

**Alternative: [Anomaly's Rune](https://github.com/anomalyco/rune).** Its native
GPU renderer and built-in headless images, element-tree inspection, and scripted
input make automated interaction testing attractive. Upstream labels it
pre-release and instructs users to pin a `dev` revision. This is the UI toolkit,
not the unrelated Rune scripting language. These capabilities warrant a trial;
they do not establish lower startup cost or better document text handling.

Use the same narrow spike in each candidate: one page image, a long reflowed
text view, selection and copy across paragraphs, a fuzzy overlay, keyboard focus,
and a window resize. Test Wayland and X11, fractional scaling, long filenames,
non-Latin text, and an idle window. Record release startup, first content,
switch latency, RSS, GPU behavior, and build/packaging friction. Selection across
virtualized blocks and accessibility semantics are explicit acceptance checks,
not assumed features of either toolkit.

Continue measuring GPUI against the budgets and interaction checks;
prototype Rune if GPUI exposes a material gap or Rune's headless workflow becomes
the preferred tradeoff. These are selection gates, not a promise to maintain two
frontends. Keep the content and state modules free of framework types.

## Document model and architecture

Begin with one Cargo package and clear modules. Separate crates only when build
boundaries or reuse justify them. Intended responsibilities:

- `app`: actions, active session, startup resolution, switching and focus.
- `ui`: document viewport, status, recents, search and outline overlays.
- `document`: IDs, content kinds, anchors, capabilities and provider messages.
- `pdf`: PDF engine ownership, page rasterization, text, links and outline.
- `docx`: package reader, semantic text blocks, styles and resource lookup.
- `state`: SQLite migrations, recents and saved view state.
- `config`: TOML settings and named key bindings.

Do not force every format into a page-rendering interface. Model content as
`FixedPages` for PDF or `FlowBlocks` for DOCX. Both expose metadata, outline,
searchable text, and logical locations, with explicit supported capabilities.
The UI supplies the paged or reflowed viewport. Document positions are typed:

- PDF: zero-based page index and normalized coordinates of the viewport anchor,
  plus zoom mode/value and rotation. UI and CLI page numbers are one-based.
- DOCX: block ID/path and Unicode text offset, plus text scale and relative
  viewport offset. IDs remain stable across relayout of the same document
  revision. Store a short nearby text context for best-effort relocation after
  edits, with progress fraction as a final fallback.

The event path is input → action → app state → bounded provider queue → result →
UI invalidation. Keep PDF handles on one dedicated worker thread and serialize
all engine calls, including text extraction and destruction. DOCX parsing uses a
background worker; text shaping and visible layout follow toolkit constraints.
Neither disk I/O nor document parsing runs inside the UI render callback.

Assign each open/reload a generation. Late renders and search results from old
generations are discarded; pending work is cancelled or replaced on switches.
Within a document, keep one render in flight and one latest requested position.
Present completed pages during rapid navigation, then dispatch the latest target.
Do not let intermediate results rewind requested position, and deduplicate
unchanged boundary requests. Resizes coalesce without losing the requested page.
Prioritize visible content, then neighboring content, then search and outline.
Do not queue the entire document. Apply the same cancellation rule to recents
filtering and slow file opens.

## PDF backend

**Implemented backend: PDFium through `pdfium-render`.** Confirm the remaining
text hit testing, selection geometry, links, outlines and password handling in
the spike. Supply a pinned engine through Nix packaging and bind to its exact
library path; no runtime downloads. Pin matching bindings and engine versions.
`pdfium-render` does not supply the engine itself and documents serialized
access as the safe concurrency model. See its
[linking and threading guide](https://github.com/ajrcarey/pdfium-render).

Use a byte-budgeted LRU for CPU page images and GPU textures, counting each copy.
Keep visible pages and a small scroll-direction buffer. Cache keys include
document revision, page, scale, device scale and rotation. During zoom, scale
the previous raster immediately and replace it when the correct raster arrives.
Cap raster dimensions and switch to tiles for extreme zoom rather than allocate
unbounded surfaces. Text/search results have their own bounded cache.

If PDFium's Nix closure or platform integration proves unsuitable, evaluate
MuPDF as the alternative; its
[AGPL/commercial distribution options](https://mupdf.com/licensing/index.html)
are part of that choice. Defer the application license decision until the
backend is selected. Do not implement two PDF engines for the first release.

## DOCX backend

**Chosen direction: native Rust text-first reading.** No Word installation,
LibreOffice process, HTML conversion, or browser engine in the default path.
Read the ZIP package with [`zip`](https://docs.rs/zip/latest/zip/) and stream
the required XML with [`quick-xml`](https://docs.rs/quick-xml/latest/quick_xml/),
with minimal crate features. Build a small semantic block tree instead of a
Word page layout engine. The ZIP central directory must be read before content
lookup; parsing incrementally does not imply instant first content for all files.

Resolve package relationships and the main document part rather than assuming
every package uses the same hardcoded paths. Recognize namespaces by URI, not
the spelling of XML prefixes. Parse styles and numbering alongside body content;
heading styles supply the outline. Microsoft documents the
[package and WordprocessingML structure](https://learn.microsoft.com/en-us/office/open-xml/word/structure-of-a-wordprocessingml-document).

Deliver paragraphs, headings, bold/italic runs, links, nested lists, basic tables
and inline raster images. Wrap into a readable column; virtualize blocks and
preserve the logical anchor while measured heights replace estimates. Search
and selection use the same text model as display, with explicit mappings between
model offsets and shaped text positions. Do not persist wrapped line numbers.

Treat floating objects as inline approximations. Keep table content readable if
complex merges cannot be represented. Display cached field results without
evaluating fields, and show tracked insertions while omitting deletions for a
final-text view. Surface unsupported content once per document; show image alt
text or a placeholder rather than silently losing content. Headers, footers,
comments, equations and complex drawings can follow after the basic reader.
Page count and Word page references are intentionally unavailable in this mode.

Bound ZIP expansion, XML depth, block counts and decoded image sizes. Resolve
internal resources within the package; do not extract arbitrary paths, execute
embedded content, or fetch external resources automatically. Password-protected
Office containers and legacy binary `.doc` receive a clear unsupported message.

## Persistence and recovery

The native reader now implements the SQLite worker, versioned schema, 100-entry
history, automatic last-document resume, debounced position writes, and flushes
on switch/quit/window close. SQLite activation sequences protect positions from
older instances. First-page covers use a separate disposable BGRA cache; decoded
covers are bounded to the active document plus four recents. Paths are absolute
native bytes. Canonical aliases, revision tracking, relocation, forget actions,
settings, and `--no-history` below remain design work.

Use SQLite through `rusqlite`, owned by a state worker, with versioned migrations
and transactions. Settings belong in `$XDG_CONFIG_HOME/thing-viewer/config.toml`;
history and view state in `$XDG_STATE_HOME/thing-viewer/state.sqlite3`; disposable
cache in `$XDG_CACHE_HOME/thing-viewer/`. Use standard XDG fallbacks. Keep document
contents out of the history database.

Logical records: document ID and location, observed revision, display metadata,
last successful use, pinned status, typed view state, and the last resumable
document ID. Maintain path aliases separately if needed. Canonicalize off-thread
and preserve native path bytes on Linux; lossy display strings are not identity
keys. Same-path updates retain history but invalidate content caches. Moved files
are marked missing; a user-chosen relocation reconnects the existing record.
Do not scan the disk or hash whole files during startup to discover moves.

Write position after a short debounce, capped at roughly one second of unsaved
movement, and flush on document switch and clean quit. Flush failures are visible
but do not discard the open reader. Update recency and the resume pointer only
after successful opens or explicit focus transitions, never by hovering a recent
row or closing an older window. Use transactionally allocated interaction
generations so an inactive process cannot overwrite a newer session's position.

Clamp saved positions after a PDF page-count change. For edited DOCX, relocate
by text context, then approximate progress. Missing files remain in recents until
forgotten; offer relocation and removal. A failed restore opens recents without
destroying history. A locked or damaged state database permits reading without
persistence and reports the problem; preserve the original database for recovery.
Never store passwords. A planned `--no-history` launch neither reads history for
automatic resume nor writes positions or recents.

## Performance targets and validation

These are provisional acceptance targets, not benchmark results. Use a release
build on a recorded Linux reference machine with local SSD, a working GPU, and
the same fonts and display configuration. Record both cold and warm starts;
do not silently substitute a warm file cache for a cold-start measurement.

- First useful PDF page: warm launch under 300 ms, cold under 750 ms, p95, on
  an ordinary text-heavy PDF up to 20 MiB. Large scans are measured separately.
- Recents overlay: under 30 ms, p95, for 1,000 stored entries; no filesystem
  availability checks or document parsing on its critical path.
- Previous-document switch: under 100 ms, p95, with its visible content cached.
  Cold opens and DOCX parse latency are reported separately.
- Scrolling and typing: under 16.7 ms per frame at 60 Hz, p95. Idle views do not
  redraw continuously. Report idle CPU after work settles.
- Initial explicit budgets: 128 MiB for combined page/texture caches and 32 MiB
  for text/layout caches, configurable. These do not guarantee total RSS; record
  process RSS, GPU allocations and engine overhead separately.

Document corpus: small and long PDFs, scans, mixed page sizes, rotation,
passwords, non-Latin text, malformed inputs, and DOCX with style inheritance,
lists, tables, images, tracked changes and a long body. Include rapid switches,
missing files, a source file changed in place, resize during restore, and failed
opens. Test kill-and-restart position recovery, XDG overrides, concurrent state
writers and non-UTF-8 paths. Verify selection and search against the text visible
on screen, especially across virtualized DOCX blocks.

## Delivery sequence

1. **Design and bootstrap:** completed the proposal, Cargo package, pinned Nix
   dev shell and build/check outputs. The native shell now extends this bootstrap.
2. **Prove the stack:** UI spike, PDF engine/Nix packaging, DOCX text layout and
   cross-block selection. Record findings and choose one toolkit and PDF engine.
   Raise the Rust minimum version if the selected dependencies require it.
3. **Complete PDF reading loop:** CLI file open, viewport, navigation, zoom,
   search, selection, outline and errors; then position persistence and automatic
   resume. Validate restart recovery before adding more UI.
4. **Make switching excellent:** fuzzy recents, pin/forget/relocate, previous
   document, cancellation and bounded caches.
5. **Complete DOCX reading:** semantic parser, reflow, outline, search, selection,
   basic images/tables and stable anchors, using the same app actions and history.
6. **Harden and package:** measure against budgets, handle the corpus, integrate
   desktop MIME associations and portals, and package runtime native dependencies.

Linux on x86_64 is the first runtime validation target; the flake also exposes
aarch64-linux outputs. macOS and Windows stay future work. The current Rust
binary launches the full-window reader with real PDF rasterization, commands,
navigation, rotation, color inversion, persisted recents, and automatic resume.
It also implements PDF search/selection, contents/links and back/forward history,
optional virtualized continuous scrolling, local highlights/notes, text-first
DOCX, recents management, private launches, and TOML settings. The README records
the implemented subset and its limits. Password entry, full DOCX text selection,
source-revision relocation of marks, export, and the broader performance/fixture
budgets remain work ahead.
