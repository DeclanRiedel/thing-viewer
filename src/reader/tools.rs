use super::*;
use crate::text::{Area, Heading, Hit, Link, PageText, Target};

#[derive(Default)]
pub(super) struct Tools {
    pub text: PageText,
    pub links: Vec<Link>,
    pub outline: Vec<Heading>,
    pub ratios: Vec<f32>,
    pub bounds: Option<Bounds<Pixels>>,
    pub selection: Option<(usize, usize)>,
    pub dragging: bool,
    pub query: String,
    pub hits: Vec<Hit>,
    pub current: usize,
    pub token: u64,
    pub searching: bool,
    pub reveal: Option<Area>,
    pub restore_scroll: Option<Point<Pixels>>,
    pub back: Vec<(View, Point<Pixels>)>,
    pub forward: Vec<(View, Point<Pixels>)>,
}

impl Reader {
    pub(super) fn search(&mut self, query: String, cx: &mut Context<Self>) {
        if let Some(document) = self.word.document.clone() {
            let Some(active) = &self.active else { return };
            let path = active.path.clone();
            self.tools.token += 1;
            let token = self.tools.token;
            self.tools.query = query.clone();
            self.tools.hits.clear();
            self.tools.searching = true;
            let task = cx.background_executor().spawn(async move {
                let query = query.to_lowercase();
                document
                    .blocks
                    .iter()
                    .enumerate()
                    .filter(|(_, b)| !query.is_empty() && b.text().to_lowercase().contains(&query))
                    .take(10_000)
                    .map(|(page, _)| Hit {
                        page: page as u32,
                        areas: Vec::new(),
                    })
                    .collect()
            });
            cx.spawn(async move |weak, cx| {
                let hits = task.await;
                let _ = weak.update(cx, |reader, cx| {
                    reader.search_received(
                        pdf::SearchResult {
                            path,
                            token,
                            result: Ok(hits),
                        },
                        cx,
                    )
                });
            })
            .detach();
            self.message = "Searching…".into();
            cx.notify();
            return;
        }
        let Some(active) = &self.active else { return };
        self.tools.token = self.worker.search(active.path.clone(), query.clone());
        self.tools.query = query;
        self.tools.hits.clear();
        self.tools.current = 0;
        self.tools.searching = !self.tools.query.is_empty();
        self.message = if self.tools.searching {
            "Searching…".into()
        } else {
            String::new()
        };
        cx.notify();
    }
    pub(super) fn search_received(&mut self, event: pdf::SearchResult, cx: &mut Context<Self>) {
        if event.token != self.tools.token
            || self.active.as_ref().is_none_or(|a| a.path != event.path)
        {
            return;
        }
        self.tools.searching = false;
        match event.result {
            Ok(hits) => {
                self.tools.hits = hits;
                if self.tools.hits.is_empty() {
                    self.message = "No matches".into()
                } else {
                    let page = self.active.as_ref().map(|a| a.view.page).unwrap_or(0);
                    let index = self
                        .tools
                        .hits
                        .iter()
                        .position(|h| h.page >= page)
                        .unwrap_or(0);
                    self.tools.current =
                        (index + self.tools.hits.len() - 1) % self.tools.hits.len();
                    self.next_match(false, cx);
                }
            }
            Err(error) => self.message = format!("Search failed: {error:#}"),
        }
        cx.notify();
    }
    pub(super) fn next_match(&mut self, reverse: bool, cx: &mut Context<Self>) {
        let count = self.tools.hits.len();
        if count == 0 {
            return;
        }
        self.tools.current = (self.tools.current + if reverse { count - 1 } else { 1 }) % count;
        let hit = self.tools.hits[self.tools.current].clone();
        self.tools.reveal = hit.areas.first().copied();
        self.change_view(|v, _| v.page = hit.page, cx);
        self.message = format!(
            "{} / {} · {}",
            self.tools.current + 1,
            count,
            self.tools.query
        );
        cx.notify();
    }
    pub(super) fn copy_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(document) = &self.word.document
            && let Some(block) = self.word.selected.and_then(|i| document.blocks.get(i))
        {
            cx.write_to_clipboard(ClipboardItem::new_string(block.text()));
            self.message = "Copied text block".into();
            cx.notify();
            return;
        }
        if let Some((a, b)) = self.tools.selection {
            let text = self.tools.text.selected(a, b);
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                self.message = "Copied selection".into();
                cx.notify();
            }
        }
    }
    fn normalized_point(&self, position: Point<Pixels>) -> Option<(f32, f32, u8)> {
        let b = self.tools.bounds?;
        Some((
            f32::from(position.x - b.left()) / f32::from(b.size.width).max(1.),
            f32::from(position.y - b.top()) / f32::from(b.size.height).max(1.),
            self.active.as_ref()?.view.rotation,
        ))
    }
    pub(super) fn document_down(
        &mut self,
        event: &MouseDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.entry.is_some() || self.overlay.is_some() {
            return;
        }
        if let Some((x, y, rotation)) = self.normalized_point(event.position) {
            self.tools.selection = self.tools.text.nearest(x, y, rotation).map(|i| (i, i));
            self.tools.dragging = true;
            cx.notify();
        }
    }
    pub(super) fn document_move(
        &mut self,
        event: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.tools.dragging || event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        if let Some((x, y, rotation)) = self.normalized_point(event.position)
            && let Some(index) = self.tools.text.nearest(x, y, rotation)
            && let Some((anchor, _)) = self.tools.selection
        {
            self.tools.selection = Some((anchor, index));
            cx.notify();
        }
    }
    pub(super) fn document_up(
        &mut self,
        event: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.tools.dragging {
            return;
        }
        self.tools.dragging = false;
        if self.tools.selection.is_none_or(|(a, b)| a == b)
            && let Some((x, y, r)) = self.normalized_point(event.position)
            && let Some(link) = self
                .tools
                .links
                .iter()
                .find(|link| link.area.rotated(r).contains(x, y))
        {
            match link.target.clone() {
                Target::Page(page) => self.go_to(page, cx),
                Target::Uri(uri) => {
                    if uri.split(':').next().is_some_and(|scheme| {
                        ["http", "https", "mailto"].contains(&scheme.to_ascii_lowercase().as_str())
                    }) {
                        cx.open_url(&uri)
                    } else {
                        self.message = "Unsupported link scheme".into();
                    }
                }
            }
        }
        cx.notify();
    }
    pub(super) fn go_to(&mut self, page: u32, cx: &mut Context<Self>) {
        if let Some(active) = &self.active {
            self.tools.back.push((active.view, self.current_scroll()));
            if self.tools.back.len() > 100 {
                self.tools.back.remove(0);
            }
            self.tools.forward.clear();
        }
        self.dismiss(cx);
        self.change_view(|v, p| v.page = page.min(p.saturating_sub(1)), cx);
    }
    pub(super) fn navigate(&mut self, forward: bool, cx: &mut Context<Self>) {
        let target = if forward {
            self.tools.forward.pop()
        } else {
            self.tools.back.pop()
        };
        if let Some((view, scroll)) = target
            && let Some(active) = &self.active
        {
            let current = (active.view, self.current_scroll());
            if forward {
                self.tools.back.push(current)
            } else {
                self.tools.forward.push(current)
            }
            self.change_view(|v, _| *v = view, cx);
            self.tools.restore_scroll = Some(scroll);
        }
    }
    pub(super) fn page_layer(&self, cx: &mut Context<Self>) -> AnyElement {
        let entity = cx.entity();
        canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                let reader = entity.read(cx);
                let rotation = reader.active.as_ref().map(|s| s.view.rotation).unwrap_or(0);
                let paint = |area: Area, color: u32, window: &mut Window| {
                    let [x, y, w, h] = area.rotated(rotation).0;
                    if w > 0. && h > 0. {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(
                                    bounds.left() + bounds.size.width * x,
                                    bounds.top() + bounds.size.height * y,
                                ),
                                size(bounds.size.width * w, bounds.size.height * h),
                            ),
                            rgba(color),
                        ));
                    }
                };
                let page = reader.active.as_ref().map(|s| s.view.page).unwrap_or(0);
                for mark in reader.library.marks.iter().filter(|m| m.page == page) {
                    for area in &mark.areas {
                        paint(Area(*area), 0xffcf4055, window);
                    }
                }
                for (i, hit) in reader
                    .tools
                    .hits
                    .iter()
                    .enumerate()
                    .filter(|(_, h)| h.page == page)
                {
                    for area in &hit.areas {
                        paint(
                            *area,
                            if i == reader.tools.current {
                                0xffb74d90
                            } else {
                                0xffeb3b55
                            },
                            window,
                        );
                    }
                }
                if let Some((a, b)) = reader.tools.selection {
                    for glyph in reader
                        .tools
                        .text
                        .glyphs
                        .iter()
                        .skip(a.min(b))
                        .take(a.abs_diff(b) + 1)
                    {
                        paint(glyph.area, 0x60a5fa70, window);
                    }
                }
                entity.update(cx, |reader, _| reader.tools.bounds = Some(bounds));
            },
        )
        .absolute()
        .inset_0()
        .size_full()
        .into_any_element()
    }
}
