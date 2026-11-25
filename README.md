# ThingViewer (tv)

A minimal Rust document reader inspired by [Zathura](https://github.com/pwmt/zathura).
Open quickly, return to your place, and switch recent documents without leaving
the keyboard. PDF uses its original pages; DOCX gets a fast, reflowed reading view.
Also opens PNG, JPEG, WebP, GIF, TIFF, and EPUB. See [supported formats](docs/formats.md)
for reading features and format limits.

**Status: working native reader.** `nix run` launches the GPUI application with
PDF text tools, optional continuous scrolling, contents/links, highlights/notes,
native text-first DOCX, persistent recents/resume, and local settings.
Format checkboxes stay unchecked until their full criteria pass.

PDF text tools: `/` or Ctrl+F searches the document; `n`/`N` cycles highlighted
matches. Drag to select text and press `y` or Ctrl+C to copy. `o` / `:outline`
opens document contents; links navigate locally or open HTTP(S)/mailto targets.
Alt+Left/Right (`:back` / `:forward`) returns through internal navigation.
Search yields to page rendering and stops at 10,000 results. Image-only scans
have no searchable text; OCR is not included. Text selection is within one page.

`:continuous-toggle` switches between single-page reading and a virtualized
continuous PDF list and saves that preference across restarts. Only visible pages and a small overdraw region render;
the CPU raster/text cache defaults to 32 MiB (one oversized raster may exceed it).
The previous single-page mode remains available for the smallest memory footprint.

DOCX now opens directly through `:open`, the file dialog, and path completion.
It uses a virtualized, reflowed text view with headings, lists, basic tables,
hyperlinks, and bounded embedded PNG/JPEG images. `o` opens its headings; `/`
searches text blocks, `n`/`N` moves between matching blocks, and clicking a block
then pressing `y`/Ctrl+C copies it. Reading positions use block anchors and offsets,
not Word page numbers. Zoom scales the text. Layout is approximate: complex
numbering, inline emphasis, equations, nested tables, tracked insertions/deletions,
and floating image placement do not have Word's full layout semantics. Imports
never fetch remote resources or extract ZIP files to disk.
DOCX recents currently use a format placeholder rather than a generated cover.

Settings live at `$XDG_CONFIG_HOME/thing-viewer/config.toml` (default
`~/.config/thing-viewer/config.toml`). `:set theme light`, `:set fit page`,
`:set zoom 1.25`, `:set cache_mb 32`, and `:set continuous true` apply and save
settings. Themes affect the shell independently of PDF color inversion. Cache
limits also cap continuous-mode raster resolution on high-DPI displays.

```toml
theme = "dark"
fit = "width"
zoom = 1.0
cache_mb = 32
continuous = false

[keys]
"ctrl-d" = "next-page"
"ctrl-u" = "previous-page"
"t" = "outline"
```

`tv --no-history [FILE]` skips history reads, automatic resume, position writes,
and cover-cache writes. A small `private` indicator marks that launch.
Highlights and notes created in private mode stay in memory for that session.

Recents management: `:pin [path]` toggles a pin, `:forget [path]` removes a recent,
and `:clear-history` clears reading history. Omit the path to use the current
document; quote paths containing spaces. In recents, Ctrl+S toggles the selected
pin and Delete removes the selected recent when the filter is empty.
`:relocate "old path" "new path"` reconnects a moved PDF/DOCX and its notes.
Pins sort first; automatic resume still follows the last successful open.

Select PDF text (or click a DOCX block), then use `:highlight` or `:note your note`.
`:notes` opens saved marks; Enter/click visits one, `edit` changes its note, and
Delete removes it. Marks are stored in SQLite, not written into the source PDF
or DOCX. Forgetting recents preserves deliberate annotations. Existing marks
use page/block anchors and normalized rectangles; source edits can invalidate
those anchors. Annotation creation is bounded to 16 MiB and 10,000 marks per
document; individual notes are limited to 16 KiB. PDF annotation export is not included.

Read [the design](docs/design.md) for startup behavior, shortcuts, storage,
rendering, GPUI versus Rune, and implementation milestones.

Read the [UI contract](docs/ui/README.md) for native controls and overlay behavior.
The [earlier HTML sketch](docs/ui/index.html) remains a design reference; the Rust
app is the working frontend.

## Run

From a project checkout, install the `tv` command on your PATH:

```sh
nix profile install .
```

Then open a document from any directory:

```sh
tv /path/to/document.pdf
tv "/path/with spaces/document.docx"
tv
```

With no path, `tv` resumes the last document. This launches the graphical reader
from your terminal; a desktop session is required.

The package includes one launcher for terminal and desktop use. It recovers a
missing Wayland display from the user runtime directory and supplies the Nix
Vulkan driver search path. Launcher changes do not rebuild the Rust binary.

On desktops that do not search the Nix profile for application entries, expose
the packaged entry to Fuzzel and other launchers:

```sh
mkdir -p ~/.local/share/applications
ln -sfn ~/.nix-profile/share/applications/thing-viewer.desktop ~/.local/share/applications/thing-viewer.desktop
```

To run directly from the checkout without installing:

```sh
nix run
nix run . -- /path/to/document.pdf
```

The first command resumes the last successfully opened document and its reading
position. A first launch opens an empty reader; use `:open` to choose a file.
A graphical Wayland or X11 session and a compatible Vulkan GPU/driver are
required. Nix supplies the native libraries and PDFium; it uses the desktop's GPU
driver. The first build compiles GPUI and can take several minutes.

## Reader controls

The document fills the window. A 24-pixel buffer line overlays its bottom edge,
matching the reader's background. It shows the filename, page count, a small `:`
control, and zoom/rotation when changed. Fit-page and scrolling keep the bottom
of the page clear of the line. Typing `:` opens command input. Secondary details
hide when space is tight. Highlights and notes live in a temporary overlay and local state.

| Key or command | Action |
| --- | --- |
| `h j k l` / arrows | Pan left, down, up, right |
| `H` / `L` | Pan horizontally by most of a viewport |
| `J` / `K`, Page Down / Up | Next / previous PDF page |
| Space / Shift+Space | Scroll down / up by most of a viewport |
| `r` / `R` | Rotate clockwise / counterclockwise by 90° |
| Ctrl+`+` / Ctrl+`-` (also `+` / `-`) | Zoom in / out; Ctrl+`=` also zooms in |
| `w` / `f` | Fit width / fit page |
| Home / End, `:42` | First / last page, or go to page 42 |
| `:open [path]`, Ctrl+O | Open file/path overlay, or open a path directly |
| `:recent`, Ctrl+P | Toggle searchable recents, up to four cover cards |
| Tab / Shift+Tab in `:open …` or path picker | Complete folders and PDF paths; cycle matches |
| Ctrl+Tab | Switch to the previous document |
| `:darkmode-toggle` | Toggle PDF color inversion, including images |
| `:rotate`, `:rotate-back` | Rotate clockwise / counterclockwise |
| `:fit-width`, `:fit-page` | Set fit mode |
| `:help` | Open shortcut overlay |
| `:quit` / `:q`, F11 | Quit, or toggle fullscreen |

Command input supports Unicode, paste, selection, arrow keys, history, and Tab
completion. Path completion at the end of input supports relative/absolute paths, `~/`, directories,
spaces, and quoted paths. Matching folders appear before PDF files. Filesystem
lookups run off-thread; suggestions appear above the command line or inside the
path picker. Escape first closes suggestions, then returns to reading.

Recents shows the latest four other documents as first-page covers, with a small
name and total page count beneath. Type to replace the “Recent” heading with a
search query; clearing it restores the heading. A bookmark badge on each cover shows the saved
page number. Covers retain their original colors and orientation while you read,
rotate, or invert a document. They are cached on open; showing recents does not
reopen or re-render files. Cards wrap to fit the window. Arrows select; Enter or a
click resumes. Recents filters up to 100 saved documents, excludes the active file,
and restores each document's page, rotation, fit, colors, and scroll offset across
restarts. PDF supports single-page or optional continuous reading; DOCX uses reflow.

Rapid paging keeps one render in flight and coalesces further input to the latest
destination. Completed pages remain visible during key repeat; repeated keys at
the first or last page do not trigger redundant renders. Replaced GPU images
are released after the replacement frame, keeping in-flight textures alive.

## Local history and memory

History lives in `$XDG_STATE_HOME/thing-viewer/state.sqlite3`, defaulting to
`~/.local/state/thing-viewer/state.sqlite3`. Small first-page covers live in
`$XDG_CACHE_HOME/thing-viewer/covers`, defaulting to `~/.cache/thing-viewer/covers`.
`nix run` uses these normal home directories: rebuilding or leaving a Nix shell
does not clear them. Paths use their absolute native bytes, including non-UTF-8
filenames. Symlink aliases remain future work; `:relocate` reconnects moved files.

A background worker owns SQLite and cache I/O. Reading positions save after
250 ms of inactivity, with a one-second maximum delay during continuous movement,
and flush on switching, `:quit`, and window close. Successful opens set recency;
failed opens preserve history. A missing last document opens recents. A damaged,
locked, or newer database reports an error while leaving reading available.
An older tv instance cannot overwrite a file's position after a newer instance
has opened it. Settings are persisted separately; command-line history remains session-only.

Only the active cover and four recent covers stay decoded in memory (at most
about 0.62 MiB of pixel data); the other history entries are metadata. Opening
recents loads cached cover files in the background, without parsing the PDFs.
Deleting the disposable cover cache leaves PDF placeholders until files reopen.
The reader loads PDFium only when a document is needed, renders directly in
GPUI's BGRA format, limits PDFium's image cache, and starts at the actual window
size to avoid a redundant initial raster. Page rasters remain capped at 4096 px
per dimension. GPUI, fonts, PDFium, and the graphics driver add fixed overhead;
the total RSS also includes shared libraries. Compare the same PDF, viewport,
scale, reading position, and cache state; `/proc/<pid>/smaps_rollup` exposes both
RSS and proportional set size (PSS).

## Proposed direction

- Minimal reader: full-window document, background-matched buffer overlay, temporary controls.
- Vim-style `:` command input in the bottom bar; `:open` opens a file/path
  overlay with path completion, and `:recent` toggles four recent cover cards.
- Automatic resume; saved page, position, zoom.
- `Ctrl+P` fuzzy recents; `Ctrl+Tab` previous document.
- PDF: PDFium, bounded raster size, off-thread rendering; a richer cache follows.
- DOCX: native Rust reflow; paragraph anchors preserve place across resize.
- SQLite history; local settings.
- GPUI 0.2.2 implements the native shell. Rune remains a recorded alternative.

## Format support checklist

This is the proposed format roadmap for tv. **PDF rendering works partially;
complete support is not checked off yet.** Unchecked entries still have missing
capabilities or validation. PDF and DOCX define the first release; later groups
expand coverage after that reading loop works.

### First release

- [ ] **PDF** (`.pdf`) → fixed pages through PDFium; text selection, search,
  links, outline, rotation, fit modes, and page/viewport restoration. Include
  scanned pages, mixed page sizes, and password-protected files in validation.
  Implemented: page rasterization, pan/zoom, page navigation, rotation, color
  inversion, persistent reading positions, automatic resume, and document
  switching, text search/selection, links, outline, continuous scrolling, and local
  annotations. Password entry and the broader fixture corpus remain outstanding.
- [ ] **Word DOCX** (`.docx`) → native semantic blocks and reflow; paragraphs,
  headings, lists, basic tables, links, and inline images. Restore a block/text
  anchor. Approximate formatting is intentional; Word pagination is not a goal.
  Implemented: reflow, headings, lists, basic tables, links, embedded PNG/JPEG,
  block search/copy, and persistent block anchors. Inline emphasis, cross-block
  selection, complex fields, floating layout, and the wider corpus remain open.

### Text and ebooks

- [ ] **Plain text** (`.txt`, `.text`, `.log`) → virtualized text view; encoding
  handling, wrapping, search, selection, and text-offset restoration.
- [ ] **Markdown** (`.md`, `.markdown`) → rendered reflow using text blocks;
  headings, lists, code, tables, links, and local images; block/text anchors.
- [ ] **EPUB** (`.epub`, DRM-free) → chapter-based reflow; navigation, common
  formatting, embedded images, and chapter/text anchors.
- [ ] **OpenDocument text** (`.odt`, `.fodt`) → semantic text import into the
  reflow viewport; headings, lists, tables, images, and block/text anchors.
- [ ] **Rich Text Format** (`.rtf`) → semantic text import with basic formatting;
  search, selection, and block/text anchors.
- [ ] **Local HTML** (`.html`, `.htm`) → document-oriented reflow with a defined
  formatting subset; local resources only, no JavaScript or automatic remote
  fetching. Restore a content anchor; full browser compatibility is not a goal.

### Images

Each image format uses the same pan/zoom viewport and saves fit mode, scale, and
normalized position. Validate orientation, transparency, and color handling as
applicable. Image support does not imply OCR, text search, or text selection.

- [ ] **PNG** (`.png`) → raster image decoding and display.
- [ ] **JPEG** (`.jpg`, `.jpeg`) → raster image decoding; honor EXIF orientation.
- [ ] **WebP** (`.webp`) → raster display, including animation controls.
- [ ] **GIF** (`.gif`) → frame-based display with play/pause and bounded decoding.
- [ ] **AVIF** (`.avif`) → raster display; sequence behavior must be defined and
  validated before marking complete.
- [ ] **BMP** (`.bmp`) → raster image decoding and display.
- [ ] **TIFF** (`.tif`, `.tiff`) → raster pages, including multipage navigation;
  save page index plus viewport position.
- [ ] **SVG** (`.svg`) → vector rendering at the current scale; local, static
  content with no scripts or automatic external resource fetching.

### Comics and specialist documents

- [ ] **CBZ** (`.cbz`) → ZIP image sequence; natural page ordering, page navigation,
  and page/viewport restoration using the image viewport.
- [ ] **CBR** (`.cbr`) → RAR image sequence through an additional archive adapter;
  same reading behavior as CBZ.
- [ ] **CB7** (`.cb7`) → 7z image sequence through an additional archive adapter;
  same reading behavior as CBZ.
- [ ] **CBT** (`.cbt`) → tar image sequence; same reading behavior as CBZ.
- [ ] **DjVu** (`.djvu`, `.djv`) → dedicated paged decoder; multipage rendering,
  page/viewport restoration, and text features when a usable text layer exists.
- [ ] **PostScript / EPS** (`.ps`, `.eps`) → separate interpreter/rasterizer
  adapter; fixed-page viewing and page/viewport restoration. PDFium is not the
  proposed interpreter for these formats.
- [ ] **XPS / OpenXPS** (`.xps`, `.oxps`) → dedicated fixed-layout adapter;
  page rendering, navigation, and page/viewport restoration.

### Deferred candidates

These remain discovery work, outside the committed format roadmap. Each needs
its own rendering design before implementation is scheduled.

- [ ] **Legacy Word** (`.doc`) → separate binary-format importer; DOCX support
  does not cover it.
- [ ] **Spreadsheets** (`.xlsx`, `.xls`, `.ods`) → sheet/grid viewport and cell
  anchors; displaying cached values rather than recalculating formulas.
- [ ] **Presentations** (`.pptx`, `.ppt`, `.odp`) → slide renderer and slide
  anchors; no presentation editing.
- [ ] **Other ebooks** (`.mobi`, `.azw3`, DRM-free) → dedicated importers into
  the reflow viewport.

### When a format can be checked off

Opening one sample is not enough. Mark an entry complete only after representative
fixtures verify visible content, format-specific navigation, zoom or reflow,
position restoration, and clear handling of malformed or unsupported input.
Verify selection, search, links, and outline wherever the format and adapter
provide them. Record deliberate limitations alongside the checked entry.

Begin with actual PDF and DOCX rendering and selection. Prove those paths before
expanding formats; add resume and recents around a working reader. Shared viewport,
text, and image components should make later formats cheaper without forcing
reflowed text into a fixed-page model.

## Development

Current validation includes 26 Rust tests for command/input behavior, normalized
geometry, PDF raster/text handling, render cancellation, DOCX semantics, settings,
history migration/recovery, and annotation/library persistence. Native Wayland
smoke checks cover cross-page search, drag/copy, links/outline, continuous reading,
DOCX reflow/search/images, note editing/deletion, key overrides, relocation,
restart recovery, and private launches. Broader document-corpus validation remains
open; the format checklist deliberately distinguishes partial support from that bar.

The flake targets Linux on x86_64 and aarch64. It supplies Rust, Cargo, rustfmt,
Clippy, rust-analyzer, nixfmt, and the native GPUI/PDFium dependencies. GPUI and
PDFium bindings use exact releases; the Nix lock pins the engine. Cargo locks
`libc` at 0.2.186 because GPUI's transitive `xattr` uses an alias removed in newer
releases; preserve that compatibility until upgrading the upstream dependency.

Nix must have `nix-command` and `flakes` enabled. Inside a Git checkout, Nix only
includes tracked files: add newly created source files with `git add <path>`.

```sh
nix develop
cargo run -- --help
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

Build or check the application directly:

```sh
nix build
nix run . -- --help
nix flake check
nix fmt
```

`flake.lock` pins Nixpkgs and its Rust toolchain; `Cargo.lock` pins Rust
dependencies. Update them deliberately. `.envrc` supports optional direnv use;
the normal `nix develop` workflow does not require direnv.

## Planned first release

- Keyboard and mouse navigation, zoom, search, text selection, and outline.
- Resume the last document when launched without a file; restore each file's place.
- Fuzzy recent documents with pinned entries and an instant previous-document action.
- PDF page rendering and native text-first DOCX viewing.
- Local state, configurable keys, and no background service.

Linux comes first. See the design for toolkit selection criteria and performance
targets.
