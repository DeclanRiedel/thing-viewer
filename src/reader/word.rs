use super::*;
use crate::docx::{self, Block};

pub(super) struct Word {
    pub document: Option<Arc<docx::Document>>,
    pub list: ListState,
    pub generation: u64,
    pub selected: Option<usize>,
}
impl Default for Word {
    fn default() -> Self {
        Self {
            document: None,
            list: ListState::new(0, ListAlignment::Top, px(200.)),
            generation: 0,
            selected: None,
        }
    }
}
impl Reader {
    pub(super) fn open_word(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.word.generation += 1;
        let generation = self.word.generation;
        self.renders.cancel();
        self.tools.token = self.worker.search(path.clone(), String::new());
        self.entry = None;
        self.overlay = None;
        let format = crate::formats::label(&path);
        self.message = format!("Opening {format} document…");
        let task = cx.background_executor().spawn({
            let path = path.clone();
            async move {
                if crate::formats::extension(&path) == "epub" {
                    crate::epub::read(&path)
                } else {
                    docx::read(&path)
                }
            }
        });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |reader, cx| {
                if reader.word.generation != generation {
                    return;
                }
                match result {
                    Err(error) => {
                        reader.message = format!("Cannot open {format}: {error:#}");
                        if reader.restoring {
                            reader.begin(Entry::Recent, cx);
                            reader.message = format!("Cannot resume {format}: {error:#}");
                        }
                    }
                    Ok(document) => reader.word_loaded(path, document, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn word_loaded(&mut self, path: PathBuf, document: docx::Document, cx: &mut Context<Self>) {
        let previous_scroll = self.current_scroll();
        self.save_position();
        self.clear_flow();
        if let Some(image) = self.image.take() {
            self.retired_images.push(image);
        }
        if let Some(mut old) = self.active.take() {
            old.scroll = previous_scroll;
            self.remember_old(old);
        }
        let stored = self.recent.iter().find(|s| s.path == path).cloned();
        let view = stored
            .as_ref()
            .map(|s| s.view)
            .unwrap_or_else(|| self.settings.view());
        let scroll = stored.as_ref().map(|s| s.scroll).unwrap_or_default();
        self.recent.retain(|s| s.path != path);
        self.pages = document.blocks.len() as u32;
        self.active = Some(Session {
            path,
            view: View {
                page: view.page.min(self.pages.saturating_sub(1)),
                ..view
            },
            scroll,
            pages: self.pages,
            cover: None,
            pinned: stored.as_ref().is_some_and(|s| s.pinned),
        });
        self.tools = tools::Tools::default();
        self.library.marks.clear();
        self.trim_recent();
        self.state.marks(
            self.active.as_ref().unwrap().path.clone(),
            state::MarkEdit::Load,
        );
        self.tools.outline = document.outline.clone().unwrap_or_else(|| {
            document
                .blocks
                .iter()
                .enumerate()
                .filter_map(|(i, b)| match b {
                    Block::Paragraph { text, heading, .. } if *heading > 0 => {
                        Some(crate::text::Heading {
                            title: text.clone(),
                            page: i as u32,
                            depth: usize::from(*heading - 1),
                        })
                    }
                    _ => None,
                })
                .collect()
        });
        if let Some(old) = self.word.document.take() {
            for block in &old.blocks {
                if let Block::Image(image) = block {
                    self.retired_images.push(image.clone());
                }
            }
        }
        self.word.document = Some(Arc::new(document));
        self.word.selected = None;
        self.word.list.reset(self.pages as usize);
        self.word.list.scroll_to(ListOffset {
            item_ix: view.page.min(self.pages - 1) as usize,
            offset_in_item: -scroll.y,
        });
        let record = self.active.as_ref().unwrap().reading(scroll);
        self.state.activate(record.clone(), None);
        self.last_position = Some(record);
        self.message.clear();
        self.restoring = false;
        self.trim_covers();
        cx.notify();
    }
    pub(super) fn word_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let entity = cx.entity();
        list(self.word.list.clone(), move |index, _, cx| {
            entity.update(cx, |reader, cx| reader.word_block(index, cx))
        })
        .size_full()
        .pb(px(BUFFER_HEIGHT))
        .into_any_element()
    }
    fn word_block(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(block) = self
            .word
            .document
            .as_ref()
            .and_then(|d| d.blocks.get(index))
        else {
            return div().into_any_element();
        };
        let scale = self
            .active
            .as_ref()
            .map(|a| match a.view.fit {
                Fit::Zoom(s) => s,
                _ => 1.,
            })
            .unwrap_or(1.);
        let found = !self.tools.query.is_empty()
            && block
                .text()
                .to_lowercase()
                .contains(&self.tools.query.to_lowercase());
        let mut row = div()
            .id(("word-block", index))
            .w_full()
            .px_6()
            .py_2()
            .text_size(px(17. * scale))
            .line_height(rems(1.6))
            .text_color(self.color(TEXT))
            .when(found, |r| r.bg(rgba(0xc49b2830)))
            .when(
                self.library.marks.iter().any(|m| m.page == index as u32),
                |r| r.bg(rgba(0xf6d36538)),
            )
            .when(self.word.selected == Some(index), |r| {
                r.bg(self.color(0x344339))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |reader, _, _, cx| {
                    reader.word.selected = Some(index);
                    cx.notify();
                }),
            );
        match block {
            Block::Paragraph {
                text,
                heading,
                list,
                links,
            } => {
                row = row
                    .when(*heading > 0, |r| {
                        r.font_weight(FontWeight::BOLD)
                            .text_size(px((27. - f32::from(*heading) * 2.).max(18.) * scale))
                    })
                    .child(if *list {
                        format!("• {text}")
                    } else {
                        text.clone()
                    });
                for (i, link) in links.iter().enumerate() {
                    let uri = link.clone();
                    row = row.child(
                        div()
                            .id(("word-link", i))
                            .text_size(px(12.))
                            .text_color(self.color(ACCENT))
                            .cursor_pointer()
                            .child(link.clone())
                            .on_click(cx.listener(move |reader, _, _, cx| {
                                if let Some(target) = uri.strip_prefix("epub:") {
                                    if let Some(page) = reader
                                        .word
                                        .document
                                        .as_ref()
                                        .and_then(|d| d.targets.get(target))
                                        .copied()
                                    {
                                        reader.go_to(page, cx);
                                    }
                                } else if ["https:", "http:", "mailto:"]
                                    .iter()
                                    .any(|prefix| uri.to_ascii_lowercase().starts_with(prefix))
                                {
                                    cx.open_url(&uri)
                                }
                            })),
                    );
                }
            }
            Block::Table(rows) => {
                for cells in rows {
                    let mut line = div().flex().w_full();
                    for text in cells {
                        line = line.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .p_2()
                                .border_1()
                                .border_color(self.color(MUTED))
                                .child(text.clone()),
                        );
                    }
                    row = row.child(line);
                }
            }
            Block::Image(image) => {
                row = row.child(
                    img(image.clone())
                        .w_full()
                        .max_h(px(500.))
                        .object_fit(ObjectFit::Contain),
                );
            }
        }
        row.into_any_element()
    }
}
