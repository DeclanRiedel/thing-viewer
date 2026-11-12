# tv UI contract

The native GPUI shell runs with `nix run` and displays real PDFs through PDFium.
The shell and engine remain separate: commands and view state do not contain PDF
handles. The [earlier HTML sketch](index.html) remains a historical design aid;
the native application and this contract define current behavior.

## Reading state

The document fills the window, with a 24-pixel bottom buffer overlay matching
the canvas background. It has no separator border, branding, or mode labels.
Default fit-width uses all available horizontal space. `:continuous-toggle`
uses a virtualized page list with a bounded raster/text cache. The overlay shows filename,
PDF page/count, zoom/rotation only when changed, and a small `:` control. There is
no recents label on the line. Long names truncate and secondary details hide on
narrow windows. Fit-page leaves the whole page above the overlay; bottom scroll
padding keeps the last line reachable at other scales. The empty view offers only
an open-document action.

There are no NORMAL/INSERT modes or mode labels. Reader actions work directly;
text input temporarily captures typing. Future visual selection and highlighting
can have their own context without turning reading into a modal editor.

PDF rendering retains source colors by default. `:darkmode-toggle` currently
inverts the complete raster, including images. Selective recoloring can follow.

`hjkl` pans; `H/L` pans most of a viewport horizontally; `J/K` changes pages.
Space/Shift+Space scrolls a viewport. `r/R` rotates clockwise/counterclockwise;
`Ctrl++`/`Ctrl+-` (or `+/-`) zooms; `Ctrl+=` also zooms in. Zooming starts at
the current visible fit scale. `w/f` fits width/page, Home/End jumps first/last, and F11 toggles
fullscreen. The README maps every native binding to its action.

## Command state

Typing `:` or clicking its control replaces the status line with one focused
command input. Enter executes; Escape cancels and restores the status line.
The prompt, input, and caret share a vertically centered 24-pixel line box.
Tab completes command names and file paths; Shift+Tab cycles backward.
Up/down recall command history.
Text fields own their keystrokes; document shortcuts do not fire while typing.

- `:open` or `:o` opens a file/path overlay. `:open <path>` requests a direct open.
  Paths may contain spaces, with optional enclosing quotes.
  Tab completes PDF files and folders in relative, absolute, and `~/` paths.
  A single matching directory keeps its trailing slash for the next component.
  Multiple matches appear in a separate popup and can be cycled or clicked.
  Directory scans run in the background; stale results are discarded after edits
  or dismissal. Escape closes suggestions before cancelling command input.
- `:recent` and `Ctrl+P` toggle the recents popover.
- `:help` opens a small command reference overlay.
- `:42` requests PDF page 42; reflowed documents have no invented page numbers.
- `:darkmode-toggle` switches PDF color inversion.
- `:rotate` / `:rotate-back` rotate clockwise / counterclockwise.
- `:fit-width` / `:fit-page` change the viewport fit.
- `:quit` / `:q` quits the application.

History-management commands can follow. Errors produce a
brief message rather than a multi-line command buffer. Overlays provide space
for lists, paths, and richer controls; the bottom bar stays one line high.

## Recents popover

Use a compact floating panel with up to four cover cards over the reading canvas.
Each card shows the first page, a bookmark ribbon with the saved page number, and
a small document heading and total page count below. Preserve the cover's original
aspect ratio, orientation, and colors independently of the reading view. Cards
wrap on narrow windows. Search the saved history and cap visible
results at four. The native shell uses
case-insensitive subsequence matching over paths; the historical HTML sketch uses
word matching over sample paths.

The single header shows “Recent” while empty and becomes the search query when
typing. Clearing the query restores the heading. There is no separate search row
or keyboard-hint footer. The panel fits the number of available recent cards.
Focus search on entry. Up/down select a card; left/right also select when search
is empty. Enter or a click resumes it. Hover
never opens or reorders documents. Escape, clicking outside, or toggling `recent` closes
without changing documents. Opening one overlay closes another. Trap keyboard
focus inside the active panel and return focus to its trigger on dismissal.

The current document is excluded. A successful selection updates recency;
filtering, hovering, and dismissing never do. The previous-document action toggles
between the last two successfully opened documents. The native reader must leave
the current document visible while an open is pending or fails.

## Renderer boundary

The shell receives document summaries, typed reading positions, recent records,
capabilities, and loading/error events. Document content itself is supplied by
the viewport adapter. It emits open, resume, search, navigation, and viewport
actions; it does not parse files or own engine handles.

One engine thread owns PDFium and all PDF handles. A render scheduler keeps one
request in flight and coalesces navigation into one latest destination. Completed
pages from the same document display during key repeat without resetting that
destination. Responses for superseded documents are discarded. Unchanged
boundary requests are ignored. Failed opens leave
the active document intact. Previous rasters are retired after the replacement
frame is presented, so the GPU can finish using their textures before removal.
Raster dimensions are capped, with one page displayed at a time.

SQLite retains up to 100 document positions, view settings, and scroll offsets
across restarts. Launching without a path resumes the last successful open;
a missing file falls back to recents. A background state worker debounces writes
and flushes on switching or quitting. Database failure leaves reading available.
The PDF worker renders a bounded first-page cover when a document loads.
Covers are stored separately in the XDG cache. Only the active cover and four
recent covers remain decoded; other covers load from cache in the background.
A failed or missing cover shows a PDF placeholder without preventing reading.
Opening this overlay performs no PDF parsing or rendering.
PDF search and single-page text selection are implemented, along with local
highlights/notes and text-first DOCX import. Password entry and native PDF
annotation export remain planned. The path
overlay can invoke the desktop's native file dialog through GPUI.

## UI review checks

- Reading remains uncluttered when no overlay is open.
- `:recent` and `Ctrl+P` reach the same four-card panel.
- Covers always show page one; bookmark badges show the correct saved page.
- Cards adapt to narrow and short windows.
- Buffer overlay matches the canvas, contains no branding or recents label, and
  does not hide the bottom of a fitted or fully scrolled page.
- Rapid forward/reverse paging keeps updating and settles on the final request.
- Tab/Shift+Tab completes paths, including folders, quotes, spaces and `~/`.
- Search, keyboard selection, mouse selection, and empty results work.
- Escape preserves the active document and returns focus.
- Switching documents restores their session scroll offsets and reading places.
- Restart restores recents, cached covers, the last document, and its reading view.
- Clean quit and window close flush positions; missing files preserve history.
- `:open` and paths with spaces do not expand the bottom bar.
- Narrow windows retain usable controls without horizontal page overflow.

The historical HTML sketch uses sample content and has a smaller command set.
Browser-reserved shortcuts do not define the native application's behavior.

## Reading tools

`/` or Ctrl+F starts search; `n`/`N` visits matches. Drag selects PDF text within
one page; `y`/Ctrl+C copies. DOCX selects and copies complete text blocks. `o`
or `:outline` opens contents, and Alt+Left/Right traverses internal navigation.
The document stays usable while PDF search yields between pages.

`:highlight` saves the selection; `:note TEXT` adds a comment. `:notes` lists
marks; Enter/click visits one, the edit control opens a single-line note field,
and Delete removes a mark. Records live in SQLite and never modify source files.

Recents supports Ctrl+S to pin and Delete to forget with an empty filter.
`:pin`, `:forget`, `:clear-history`, and `:relocate OLD NEW` expose the same local
management actions. Pins affect ordering, while resume follows successful use.
Forgetting history preserves explicit notes. `--no-history` keeps notes in memory.

`:set` changes theme, default fit/zoom, continuous mode, or cache size; TOML
settings also map reader keys to commands. Text fields retain their editing keys.
