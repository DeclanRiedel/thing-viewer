//! One engine thread and a latest-request mailbox; no PDF handles enter the UI.

use crate::controls::View;
use anyhow::{Context, Result};
use pdfium_render::prelude::*;
use std::{
    path::PathBuf,
    sync::{Arc, Condvar, Mutex},
};

#[derive(Clone)]
pub struct Request {
    pub generation: u64,
    pub path: PathBuf,
    pub view: View,
    pub width: i32,
}

pub struct Page {
    pub pages: u32,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    pub cover: Option<image::RgbaImage>,
}

pub struct Response {
    pub request: Request,
    pub result: Result<Page>,
}

#[derive(Default)]
struct Mailbox {
    next: Option<Request>,
    stopped: bool,
}

pub struct Worker {
    mailbox: Arc<(Mutex<Mailbox>, Condvar)>,
}

impl Worker {
    pub fn new() -> (Self, flume::Receiver<Response>) {
        let mailbox = Arc::new((Mutex::new(Mailbox::default()), Condvar::new()));
        let (send, receive) = flume::bounded(2);
        let shared = mailbox.clone();
        std::thread::Builder::new()
            .name("tv-pdf".into())
            .spawn(move || {
                // An empty reader does not need PDFium or its native allocations.
                let engine = std::cell::OnceCell::new();
                let mut document = None;
                let mut loaded_path = PathBuf::new();
                let mut needs_cover = false;
                loop {
                    let (lock, changed) = &*shared;
                    let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                    while state.next.is_none() && !state.stopped {
                        state = changed.wait(state).unwrap_or_else(|e| e.into_inner());
                    }
                    if state.stopped {
                        break;
                    }
                    let Some(request) = state.next.take() else {
                        continue;
                    };
                    drop(state);
                    let result = (|| -> Result<Page> {
                        let engine = engine
                            .get_or_init(bind)
                            .as_ref()
                            .map_err(|e| anyhow::anyhow!("{e:#}"))?;
                        if document.is_none() || loaded_path != request.path {
                            let next = engine
                                .load_pdf_from_file(&request.path, None)
                                .with_context(|| {
                                    format!("Cannot open {}", request.path.display())
                                })?;
                            document = Some(next);
                            loaded_path = request.path.clone();
                            needs_cover = true;
                        }
                        let doc = document.as_ref().context("No PDF loaded")?;
                        let mut page = raster(doc, &request)?;
                        if needs_cover {
                            // Covers stay upright and retain source colors, independently
                            // of the reader's current page, rotation, and dark mode.
                            page.cover = render_image(doc, View::default(), 180, 180).ok();
                            needs_cover = false;
                        }
                        Ok(page)
                    })();
                    if send.send(Response { request, result }).is_err() {
                        break;
                    }
                }
            })
            .expect("could not start document worker");
        (Self { mailbox }, receive)
    }

    pub fn submit(&self, request: Request) {
        let (lock, changed) = &*self.mailbox;
        lock.lock().unwrap_or_else(|e| e.into_inner()).next = Some(request);
        changed.notify_one();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let (lock, changed) = &*self.mailbox;
        lock.lock().unwrap_or_else(|e| e.into_inner()).stopped = true;
        changed.notify_one();
    }
}

fn bind() -> Result<Pdfium> {
    let bindings = match std::env::var_os("TV_PDFIUM_LIBRARY") {
        Some(path) => Pdfium::bind_to_library(path),
        None => Pdfium::bind_to_system_library(),
    }
    .context("PDFium is unavailable; launch with nix run or inside nix develop")?;
    Ok(Pdfium::new(bindings))
}

fn raster(document: &PdfDocument<'_>, request: &Request) -> Result<Page> {
    let pages = document.pages().len() as u32;
    anyhow::ensure!(pages > 0, "Document has no pages");
    let image = render_image(document, request.view, request.width.clamp(64, 4096), 4096)?;
    Ok(Page {
        pages,
        width: image.width(),
        height: image.height(),
        pixels: image.into_raw(),
        cover: None,
    })
}

fn render_image(
    document: &PdfDocument<'_>,
    view: View,
    width: i32,
    max_height: i32,
) -> Result<image::RgbaImage> {
    let pages = document.pages().len() as u32;
    anyhow::ensure!(pages > 0, "Document has no pages");
    let page = document.pages().get(view.page.min(pages - 1) as i32)?;
    let rotation = match view.rotation % 4 {
        1 => PdfPageRenderRotation::Degrees90,
        2 => PdfPageRenderRotation::Degrees180,
        3 => PdfPageRenderRotation::Degrees270,
        _ => PdfPageRenderRotation::None,
    };
    let config = PdfRenderConfig::new()
        .set_target_width(width)
        .set_maximum_height(max_height)
        .set_format(PdfBitmapFormat::BGRA)
        .set_reverse_byte_order(false)
        .limit_render_image_cache_size(true)
        .rotate(rotation, true);
    let bitmap = page.render_with_config(&config)?;
    // Render in GPUI's native BGRA order, avoiding an RGBA conversion and
    // a full-page channel swap. Only inversion needs a pixel pass.
    let mut image = image::RgbaImage::from_raw(
        bitmap.width() as u32,
        bitmap.height() as u32,
        bitmap.as_raw_bytes(),
    )
    .context("Invalid PDF raster dimensions")?;
    if view.dark {
        for pixel in image.pixels_mut() {
            for channel in &mut pixel.0[..3] {
                *channel = 255 - *channel;
            }
        }
    }
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_pdf_rotation_darkmode_cover_and_failure() -> Result<()> {
        let engine = bind()?;
        let mut document = engine.create_new_pdf()?;
        {
            let mut page = document
                .pages_mut()
                .create_page_at_end(PdfPagePaperSize::a4())?;
            let rect = PdfRect::new(
                PdfPoints::ZERO,
                PdfPoints::ZERO,
                page.height(),
                page.width(),
            );
            page.objects_mut().create_path_object_rect(
                rect,
                None,
                None,
                Some(PdfColor::new(17, 34, 51, 255)),
            )?;
        }
        document
            .pages_mut()
            .create_page_at_end(PdfPagePaperSize::a4().landscape())?;
        let request = Request {
            generation: 1,
            path: PathBuf::new(),
            view: View::default(),
            width: 256,
        };
        let normal = raster(&document, &request)?;
        let center = ((normal.height / 2 * normal.width + normal.width / 2) * 4) as usize;
        assert_eq!(
            &normal.pixels[center..center + 4],
            &[51, 34, 17, 255],
            "GPUI requires BGRA bytes"
        );
        let mut rotated = request.clone();
        rotated.view.rotate(true);
        let landscape = raster(&document, &rotated)?;
        assert!(normal.height > normal.width);
        assert!(landscape.width > landscape.height);
        let cover = render_image(&document, View::default(), 180, 180)?;
        assert!(cover.width() <= 180 && cover.height() <= 180);
        assert!(cover.height() > cover.width());
        let mut dark = request;
        dark.view.dark = true;
        let dark = raster(&document, &dark)?;
        assert_eq!(normal.pixels.len(), dark.pixels.len());
        assert_eq!(normal.pixels[0] + dark.pixels[0], 255);
        rotated.view.page = 1;
        rotated.view.dark = true;
        raster(&document, &rotated)?;
        assert_eq!(cover, render_image(&document, View::default(), 180, 180)?);
        assert!(
            engine
                .load_pdf_from_file("/does-not-exist/tv.pdf", None)
                .is_err()
        );
        Ok(())
    }
}
