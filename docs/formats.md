# Supported formats

PDF and DOCX retain their existing readers.

## Images

- `.jpeg`: JPEG photographs (long extension).
- `.jpg`: JPEG photographs, with EXIF orientation.
- `.webp`: WebP images, including lossless transparency; animated files show their first frame.
- `.png`: static images, including transparency.

Images support fit/zoom, pan, quarter-turn rotation, color inversion, recent covers,
and persisted reading positions. Image pixels have no searchable or selectable text (no OCR).
Decoding runs on the document worker and does not require PDFium.
Files are limited to 128 MiB, images to 32 megapixels, and dimensions to 32768 pixels.
EXIF orientation is applied before user rotation. Rendered rasters are capped at 4096 pixels.
