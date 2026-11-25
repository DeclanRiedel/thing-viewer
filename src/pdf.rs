//! One engine thread and a latest-request mailbox; no PDF handles enter the UI.

use crate::{
    controls::View,
    text::{Area, Glyph, Heading, Hit, Link, PageText, Target},
};
use anyhow::{Context, Result};
use pdfium_render::prelude::*;
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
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
    pub animation: Option<Vec<image::Frame>>,
    pub cover: Option<image::RgbaImage>,
    pub text: PageText,
    pub links: Vec<Link>,
    pub outline: Option<Vec<Heading>>,
    pub ratios: Option<Vec<f32>>,
}

pub struct Response {
    pub request: Request,
    pub result: Result<Page>,
}

#[derive(Default)]
struct Mailbox {
    next: Option<Request>,
    search: Option<SearchJob>,
    prefetch: VecDeque<Request>,
    reload: Option<PathBuf>,
    stopped: bool,
}

pub struct Worker {
    mailbox: Arc<(Mutex<Mailbox>, Condvar)>,
    token: Arc<AtomicU64>,
    pub searches: flume::Receiver<SearchResult>,
}

struct SearchJob {
    path: PathBuf,
    query: String,
    token: u64,
    page: u32,
    hits: Vec<Hit>,
}
pub struct SearchResult {
    pub path: PathBuf,
    pub token: u64,
    pub result: Result<Vec<Hit>>,
}

impl Worker {
    pub fn new() -> (Self, flume::Receiver<Response>) {
        let mailbox = Arc::new((Mutex::new(Mailbox::default()), Condvar::new()));
        let (send, receive) = flume::bounded(2);
        let shared = mailbox.clone();
        let token = Arc::new(AtomicU64::new(0));
        let search_token = token.clone();
        let (search_send, searches) = flume::unbounded();
        std::thread::Builder::new()
            .name("tv-pdf".into())
            .spawn(move || {
                // An empty reader does not need PDFium or its native allocations.
                let engine = std::cell::OnceCell::new();
                let mut document: Option<PdfDocument<'_>> = None;
                let mut loaded_path = PathBuf::new();
                let mut images: Option<crate::raster::Document> = None;
                let mut needs_cover = false;
                loop {
                    let (lock, changed) = &*shared;
                    let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                    while state.next.is_none()
                        && state.search.is_none()
                        && state.prefetch.is_empty()
                        && !state.stopped
                    {
                        state = changed.wait(state).unwrap_or_else(|e| e.into_inner());
                    }
                    if state.stopped {
                        break;
                    }
                    let request = state.next.take().or_else(|| state.prefetch.pop_front());
                    let reload = request.as_ref().is_some_and(|r| {
                        r.generation != 0 && state.reload.as_ref() == Some(&r.path)
                    });
                    if reload {
                        state.reload = None;
                    }
                    if request.is_none()
                        && let Some(mut job) = state.search.take()
                    {
                        drop(state);
                        if job.token != search_token.load(Ordering::Relaxed) {
                            continue;
                        }
                        let result = (|| -> Result<bool> {
                            if crate::formats::is_image(&job.path) {
                                return Ok(true);
                            }
                            let doc = document.as_ref().context("No PDF loaded")?;
                            anyhow::ensure!(loaded_path == job.path, "Document changed");
                            let page = doc.pages().get(job.page as i32)?;
                            let text = page.text()?;
                            let geometry = Geometry::new(&page);
                            let search = text.search(&job.query, &PdfSearchOptions::new())?;
                            for segments in search.iter(PdfSearchDirection::SearchForward) {
                                let areas =
                                    segments.iter().map(|s| geometry.area(s.bounds())).collect();
                                job.hits.push(Hit {
                                    page: job.page,
                                    areas,
                                });
                                if job.hits.len() >= 10_000 {
                                    break;
                                }
                            }
                            job.page += 1;
                            Ok(job.page >= doc.pages().len() as u32 || job.hits.len() >= 10_000)
                        })();
                        match result {
                            Ok(false) => {
                                if job.token == search_token.load(Ordering::Relaxed) {
                                    let (lock, _) = &*shared;
                                    let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
                                    if state.search.is_none() {
                                        state.search = Some(job);
                                    }
                                }
                            }
                            done => {
                                let _ = search_send.send(SearchResult {
                                    path: job.path,
                                    token: job.token,
                                    result: done.map(|_| job.hits),
                                });
                            }
                        }
                        continue;
                    }
                    let Some(request) = request else { continue };
                    drop(state);
                    if request.generation == 0 && request.path != loaded_path {
                        continue;
                    }
                    let result = (|| -> Result<Page> {
                        if crate::formats::is_image(&request.path) {
                            if images.is_none() || loaded_path != request.path || reload {
                                let next = crate::raster::read(&request.path)?;
                                images = Some(next);
                                document = None;
                                loaded_path = request.path.clone();
                                needs_cover = true;
                            }
                            let images = images.as_ref().unwrap();
                            let mut page = images.render(&request)?;
                            if needs_cover {
                                page.cover = Some(images.cover());
                                page.outline = Some(Vec::new());
                                page.ratios = Some(images.ratios());
                                needs_cover = false;
                            }
                            return Ok(page);
                        }
                        let engine = engine
                            .get_or_init(bind)
                            .as_ref()
                            .map_err(|e| anyhow::anyhow!("{e:#}"))?;
                        if document.is_none() || loaded_path != request.path || reload {
                            let next = engine
                                .load_pdf_from_file(&request.path, None)
                                .with_context(|| {
                                    format!("Cannot open {}", request.path.display())
                                })?;
                            document = Some(next);
                            images = None;
                            loaded_path = request.path.clone();
                            needs_cover = true;
                        }
                        let doc = document.as_ref().context("No PDF loaded")?;
                        let mut page = raster(doc, &request)?;
                        if needs_cover {
                            // Covers stay upright and retain source colors, independently
                            // of the reader's current page, rotation, and dark mode.
                            page.cover = render_image(doc, View::default(), 180, 180).ok();
                            page.outline = Some(
                                doc.bookmarks()
                                    .iter()
                                    .take(10_000)
                                    .filter_map(|b| {
                                        let page = b
                                            .destination()
                                            .and_then(|d| d.page_index().ok())
                                            .or_else(|| {
                                                b.action()?
                                                    .as_local_destination_action()?
                                                    .destination()
                                                    .ok()?
                                                    .page_index()
                                                    .ok()
                                            })?
                                            as u32;
                                        let mut depth = 0;
                                        let mut parent = b.parent();
                                        while let Some(p) = parent {
                                            depth += 1;
                                            if depth >= 32 {
                                                break;
                                            }
                                            parent = p.parent();
                                        }
                                        Some(Heading {
                                            title: b.title().unwrap_or_default(),
                                            page,
                                            depth,
                                        })
                                    })
                                    .collect(),
                            );
                            page.ratios = Some(
                                doc.pages()
                                    .iter()
                                    .map(|p| p.height().value / p.width().value.max(1.))
                                    .collect(),
                            );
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
        (
            Self {
                mailbox,
                token,
                searches,
            },
            receive,
        )
    }

    pub fn submit(&self, request: Request) {
        let (lock, changed) = &*self.mailbox;
        lock.lock().unwrap_or_else(|e| e.into_inner()).next = Some(request);
        changed.notify_one();
    }
    pub fn request_reload(&self, path: PathBuf) {
        let (lock, _) = &*self.mailbox;
        lock.lock().unwrap_or_else(|e| e.into_inner()).reload = Some(path);
    }

    pub fn search(&self, path: PathBuf, query: String) -> u64 {
        let token = self.token.fetch_add(1, Ordering::Relaxed) + 1;
        let (lock, changed) = &*self.mailbox;
        lock.lock().unwrap_or_else(|e| e.into_inner()).search =
            (!query.is_empty()).then_some(SearchJob {
                path,
                query,
                token,
                page: 0,
                hits: Vec::new(),
            });
        changed.notify_one();
        token
    }

    pub fn prefetch(&self, path: PathBuf, view: View, width: i32) -> bool {
        let (lock, changed) = &*self.mailbox;
        let mut state = lock.lock().unwrap_or_else(|e| e.into_inner());
        if state.prefetch.len() >= 16 {
            return false;
        }
        state.prefetch.push_back(Request {
            generation: 0,
            path,
            view,
            width,
        });
        changed.notify_one();
        true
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
    let page = document
        .pages()
        .get(request.view.page.min(pages - 1) as i32)?;
    let geometry = Geometry::new(&page);
    let text = page
        .text()
        .map(|text| PageText {
            glyphs: text
                .chars()
                .iter()
                .take(200_000)
                .filter_map(|c| {
                    Some(Glyph {
                        text: c.unicode_char()?,
                        area: c
                            .loose_bounds()
                            .map(|r| geometry.area(r))
                            .unwrap_or_default(),
                    })
                })
                .collect(),
        })
        .unwrap_or_default();
    let links = page
        .links()
        .iter()
        .filter_map(|link| {
            let target = link
                .destination()
                .and_then(|d| d.page_index().ok())
                .map(|p| Target::Page(p as u32))
                .or_else(|| {
                    link.action()?
                        .as_local_destination_action()?
                        .destination()
                        .ok()?
                        .page_index()
                        .ok()
                        .map(|p| Target::Page(p as u32))
                })
                .or_else(|| link.action()?.as_uri_action()?.uri().ok().map(Target::Uri))?;
            Some(Link {
                area: geometry.area(link.rect().ok()?),
                target,
            })
        })
        .collect();
    Ok(Page {
        pages,
        width: image.width(),
        height: image.height(),
        pixels: image.into_raw(),
        animation: None,
        cover: None,
        text,
        links,
        outline: None,
        ratios: None,
    })
}

struct Geometry {
    width: f32,
    height: f32,
    device: [f32; 2],
    points: [(f32, f32); 3],
}
impl Geometry {
    fn new(page: &PdfPage<'_>) -> Self {
        let width = page.width().value.max(1.);
        let height = page.height().value.max(1.);
        let device = [
            10000.,
            (10000. * height / width).round().clamp(1., 1000000.),
        ];
        let config = PdfRenderConfig::new()
            .set_target_width(device[0] as i32)
            .set_target_height(device[1] as i32)
            .rotate(PdfPageRenderRotation::None, true);
        let convert = |x, y| {
            page.points_to_pixels(PdfPoints::new(x), PdfPoints::new(y), &config)
                .ok()
                .map(|(x, y)| (x as f32, y as f32))
        };
        let points = match (convert(0., 0.), convert(width, 0.), convert(0., height)) {
            (Some(a), Some(b), Some(c)) => [a, b, c],
            _ => [(0., device[1]), (device[0], device[1]), (0., 0.)],
        };
        Self {
            width,
            height,
            device,
            points,
        }
    }
    fn area(&self, rect: PdfRect) -> Area {
        let convert = |x: f32, y: f32| {
            let [a, b, c] = self.points;
            (
                (a.0 + (b.0 - a.0) * x / self.width + (c.0 - a.0) * y / self.height)
                    / self.device[0],
                (a.1 + (b.1 - a.1) * x / self.width + (c.1 - a.1) * y / self.height)
                    / self.device[1],
            )
        };
        let corners = [
            convert(rect.left().value, rect.top().value),
            convert(rect.right().value, rect.top().value),
            convert(rect.left().value, rect.bottom().value),
            convert(rect.right().value, rect.bottom().value),
        ];
        if !corners
            .iter()
            .all(|(x, y)| x.is_finite() && y.is_finite() && x.abs() < 16. && y.abs() < 16.)
        {
            return Area::default();
        }
        let left = corners.iter().map(|p| p.0).fold(f32::INFINITY, f32::min);
        let top = corners.iter().map(|p| p.1).fold(f32::INFINITY, f32::min);
        let right = corners
            .iter()
            .map(|p| p.0)
            .fold(f32::NEG_INFINITY, f32::max);
        let bottom = corners
            .iter()
            .map(|p| p.1)
            .fold(f32::NEG_INFINITY, f32::max);
        Area([left, top, right - left, bottom - top])
    }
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
        let font = document.fonts_mut().helvetica();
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
            page.objects_mut().create_text_object(
                PdfPoints::new(50.),
                PdfPoints::new(700.),
                "Needle needle",
                font,
                PdfPoints::new(24.),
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
        assert!(
            normal
                .text
                .glyphs
                .iter()
                .map(|g| g.text)
                .collect::<String>()
                .contains("Needle needle")
        );
        {
            let page = document.pages().get(0)?;
            let text = page.text()?;
            assert_eq!(
                text.search("needle", &PdfSearchOptions::new())?
                    .iter(PdfSearchDirection::SearchForward)
                    .count(),
                2
            );
        }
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
