# Supported formats

PDF and DOCX retain their existing readers.

## Images

- `.jpeg`: JPEG photographs (long extension).
- `.jpg`: JPEG photographs, with EXIF orientation.
- `.webp`: WebP images, including lossless transparency; animated files play automatically.
- `.gif`: automatic animation playback with frame timing and compositing.
- `.tiff`: TIFF scans (long extension), including multipage documents.
- `.tif`: single and multipage TIFF scans; J/K navigate pages, continuous mode shows page list.
- `.png`: static images, including transparency.

Images support fit/zoom, pan, quarter-turn rotation, color inversion, recent covers,
and persisted reading positions. Image pixels have no searchable or selectable text (no OCR).
Decoding runs on the document worker and does not require PDFium.
Files are limited to 128 MiB, images to 32 megapixels, and dimensions to 32768 pixels.
EXIF orientation is applied before user rotation. Rendered rasters are capped at 4096 pixels.

Animations are limited to 256 frames / 128 MiB decoded and 64 MiB rendered.

TIFF is limited to 1024 pages / 128 MiB decoded across all pages.

## EPUB

`.epub` opens EPUB 2/3 books in the virtualized text reader, in package spine order.
EPUB 3 navigation and EPUB 2 NCX provide contents; chapter headings are a fallback.
Paragraphs, headings, lists, basic table text, local raster images, and hyperlinks
are imported. Internal chapter/fragment links navigate within the book. Search,
block copy, text zoom, notes, recents, and resume share the DOCX reading controls.

This is a text-first layout: publisher CSS, fonts, scripts, audio/video, SVG artwork,
and fixed-page layout are not rendered. Unsupported images use their alt text.
Encrypted/DRM-protected chapters are unsupported. Resources are read only from the
archive; no ZIP extraction, external file access, or remote image downloads occur.

Limits: 128 MiB file, 256 MiB expanded archive, 2048 spine entries, 64 MiB chapter
markup, 100,000 blocks, 128 nesting levels, and 32 MiB decoded embedded thumbnails.
Reading positions use block anchors rather than printed book page numbers.
