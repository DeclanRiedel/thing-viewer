use super::*;
use crate::text::{Link, PageText};
use std::collections::{HashMap, HashSet, VecDeque};

type Key = (u32, u8, bool, i32);
pub(super) struct Cached {
    pub key: Key,
    pub image: Arc<RenderImage>,
    pub text: PageText,
    pub links: Vec<Link>,
    pub bytes: usize,
}
pub(super) struct Flow {
    pub enabled: bool,
    pub list: ListState,
    pub cache: VecDeque<Cached>,
    pub pending: HashSet<Key>,
    pub bounds: HashMap<u32, Bounds<Pixels>>,
    pub budget: usize,
    pub width: i32,
}
impl Default for Flow {
    fn default() -> Self {
        Self {
            enabled: false,
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            cache: VecDeque::new(),
            pending: HashSet::new(),
            bounds: HashMap::new(),
            budget: 32 * 1024 * 1024,
            width: 0,
        }
    }
}
impl Reader {
    pub(super) fn clear_flow(&mut self) {
        for entry in self.flow.cache.drain(..) {
            self.retired_images.push(entry.image);
        }
        self.flow.pending.clear();
        self.flow.bounds.clear();
    }
    pub(super) fn cache_page(
        &mut self,
        key: Key,
        image: Arc<RenderImage>,
        text: PageText,
        links: Vec<Link>,
    ) {
        self.flow.pending.remove(&key);
        if self.flow.cache.iter().any(|entry| entry.key == key) {
            return;
        }
        let bytes = (0..image.frame_count())
            .map(|i| image.as_bytes(i).map_or(0, |b| b.len()))
            .sum::<usize>();
        let bytes = bytes
            + text.glyphs.len() * std::mem::size_of::<crate::text::Glyph>()
            + links.len() * std::mem::size_of::<crate::text::Link>();
        self.flow.cache.push_back(Cached {
            key,
            image,
            text,
            links,
            bytes,
        });
        while self.flow.cache.len() > 1
            && (self.flow.cache.len() > 16
                || self.flow.cache.iter().map(|e| e.bytes).sum::<usize>() > self.flow.budget)
        {
            if let Some(entry) = self.flow.cache.pop_front() {
                self.retired_images.push(entry.image);
            }
        }
    }
    pub(super) fn prefetch_received(&mut self, response: pdf::Response, cx: &mut Context<Self>) {
        if self
            .active
            .as_ref()
            .is_none_or(|a| a.path != response.request.path)
        {
            return;
        }
        let r = response.request;
        let key = (r.view.page, r.view.rotation, r.view.dark, r.width);
        self.flow.pending.remove(&key);
        if let Ok(page) = response.result {
            let pixels = image::RgbaImage::from_raw(page.width, page.height, page.pixels)
                .expect("validated raster");
            self.cache_page(
                key,
                Arc::new(RenderImage::new(
                    page.animation
                        .unwrap_or_else(|| vec![image::Frame::new(pixels)]),
                )),
                page.text,
                page.links,
            );
        }
        cx.notify();
    }
    pub(super) fn toggle_flow(&mut self, cx: &mut Context<Self>) {
        if self.word.document.is_some() {
            self.message = "Text documents use continuous reflow".into();
            cx.notify();
            return;
        }
        self.flow.enabled = !self.flow.enabled;
        if self.flow.enabled {
            self.flow.list.reset(self.pages as usize);
            if let Some(active) = &self.active {
                self.flow.list.scroll_to(ListOffset {
                    item_ix: active.view.page as usize,
                    offset_in_item: -self.scroll.offset().y,
                });
            }
        } else if let Some(active) = &self.active {
            let path = active.path.clone();
            let view = active.view;
            self.renders.invalidate();
            self.submit(path, view, cx);
        }
        cx.notify();
    }
    pub(super) fn flow_position(&self) -> Point<Pixels> {
        point(px(0.), -self.flow.list.logical_scroll_top().offset_in_item)
    }
    pub(super) fn sync_flow(&mut self) {
        if !self.flow.enabled || self.tools.dragging {
            return;
        }
        let page = self
            .flow
            .list
            .logical_scroll_top()
            .item_ix
            .min(self.pages.saturating_sub(1) as usize) as u32;
        if let Some(active) = &mut self.active {
            active.view.page = page;
        }
        if let Some(active) = &self.active {
            let key = (
                page,
                active.view.rotation,
                active.view.dark,
                self.flow.width,
            );
            if let Some(index) = self.flow.cache.iter().position(|entry| entry.key == key) {
                let entry = self.flow.cache.remove(index).unwrap();
                self.tools.text = entry.text.clone();
                self.tools.links = entry.links.clone();
                self.tools.bounds = self.flow.bounds.get(&page).copied();
                self.flow.cache.push_back(entry);
            }
        }
    }
    pub(super) fn flow_page(&mut self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(active) = &self.active else {
            return div().into_any_element();
        };
        let mut view = active.view;
        view.page = index as u32;
        let key = (view.page, view.rotation, view.dark, self.flow.width);
        let image = self
            .flow
            .cache
            .iter()
            .find(|e| e.key == key)
            .map(|e| e.image.clone());
        if image.is_none()
            && !self.flow.pending.contains(&key)
            && self
                .worker
                .prefetch(active.path.clone(), view, self.flow.width)
        {
            self.flow.pending.insert(key);
        }
        let mut ratio = self.tools.ratios.get(index).copied().unwrap_or(1.414);
        if view.rotation % 2 == 1 {
            ratio = 1. / ratio;
        }
        let width = self.display_width();
        let height = width * ratio;
        let entity = cx.entity();
        let bounds_layer = canvas(
            |_, _, _| (),
            move |bounds, _, _, cx| {
                entity.update(cx, |reader, _| {
                    reader.flow.bounds.insert(index as u32, bounds);
                });
            },
        )
        .absolute()
        .inset_0()
        .size_full();
        let mut page = div()
            .relative()
            .w(px(width))
            .h(px(height))
            .flex_shrink_0()
            .bg(self.color(0x262b28))
            .when_some(image, |page, image| {
                page.child(
                    img(image.clone())
                        .id(("flow-image", image.id.0))
                        .size_full(),
                )
            })
            .child(bounds_layer);
        if self
            .active
            .as_ref()
            .is_some_and(|a| a.view.page == index as u32)
        {
            page = page.child(self.page_layer(cx));
        }
        page = page
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |reader, event, window, cx| {
                    if let Some(active) = &mut reader.active {
                        active.view.page = index as u32;
                    }
                    if let Some(entry) = reader.flow.cache.iter().find(|e| e.key.0 == index as u32)
                    {
                        reader.tools.text = entry.text.clone();
                        reader.tools.links = entry.links.clone();
                    }
                    reader.tools.bounds = reader.flow.bounds.get(&(index as u32)).copied();
                    reader.document_down(event, window, cx);
                }),
            )
            .on_mouse_move(cx.listener(Self::document_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::document_up));
        div()
            .w_full()
            .flex()
            .justify_center()
            .pb(px(12.))
            .child(page)
            .into_any_element()
    }
    pub(super) fn flow_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let entity = cx.entity();
        list(self.flow.list.clone(), move |index, _, cx| {
            entity.update(cx, |reader, cx| reader.flow_page(index, cx))
        })
        .size_full()
        .pb(px(BUFFER_HEIGHT))
        .into_any_element()
    }
}
