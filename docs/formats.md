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
