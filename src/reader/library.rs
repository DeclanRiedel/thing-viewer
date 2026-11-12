use super::*;
#[derive(Default)]
pub(super) struct Library {
    pub marks: Vec<state::Annotation>,
    pub relocating: Option<PathBuf>,
    pub editing: Option<i64>,
    pub forgotten: Option<PathBuf>,
}
impl Reader {
    pub(super) fn history_changed(&mut self, records: Vec<state::Reading>, cx: &mut Context<Self>) {
        if let Some(active) = &mut self.active {
            if let Some(record) = records.iter().find(|r| r.path == active.path) {
                active.pinned = record.pinned;
                self.library.forgotten = None;
            } else {
                active.pinned = false;
                self.library.forgotten = Some(active.path.clone());
            }
        }
        let mut old = std::mem::take(&mut self.recent);
        self.recent = records
            .into_iter()
            .filter(|r| self.active.as_ref().is_none_or(|a| a.path != r.path))
            .map(|record| {
                if let Some(index) = old.iter().position(|s| s.path == record.path) {
                    let mut session = old.remove(index);
                    session.pinned = record.pinned;
                    session
                } else {
                    Session::restored(record)
                }
            })
            .collect();
        for session in old {
            if let Some(cover) = session.cover {
                self.retired_images.push(cover);
            }
        }
        self.trim_covers();
        if self.entry == Some(Entry::Recent) {
            self.load_covers();
            self.selected = self.selected.min(self.matches().len().saturating_sub(1));
        }
        if let Some(path) = self.library.relocating.take() {
            self.open_path(path, cx);
        }
        cx.notify();
    }
    pub(super) fn remember_old(&mut self, old: Session) {
        if self.library.forgotten.as_ref() == Some(&old.path) {
            if let Some(cover) = old.cover {
                self.retired_images.push(cover);
            }
        } else {
            self.recent.insert(0, old);
        }
        self.library.forgotten = None;
        self.recent.sort_by_key(|s| !s.pinned);
    }
    pub(super) fn trim_recent(&mut self) {
        let limit = if self.active.is_some() { 99 } else { 100 };
        if self.recent.len() > limit {
            for session in self.recent.drain(limit..) {
                if let Some(cover) = session.cover {
                    self.retired_images.push(cover);
                }
            }
        }
    }
    pub(super) fn manage_document(
        &mut self,
        path: Option<String>,
        pin: bool,
        cx: &mut Context<Self>,
    ) {
        let session = if let Some(path) = path {
            let path = std::path::absolute(path).unwrap_or_default();
            self.active
                .iter()
                .chain(self.recent.iter())
                .find(|s| s.path == path)
                .cloned()
        } else if self.entry == Some(Entry::Recent) {
            self.matches().get(self.selected).cloned()
        } else {
            self.active.clone()
        };
        if let Some(session) = session {
            self.state.manage(if pin {
                state::Mutation::Pin(session.path, !session.pinned)
            } else {
                state::Mutation::Forget(session.path)
            });
        } else {
            self.message = "No document selected".into();
        }
        cx.notify();
    }
    pub(super) fn add_note(&mut self, note: String, cx: &mut Context<Self>) {
        let Some(active) = &self.active else { return };
        let (quote, areas) = if let Some(document) = &self.word.document {
            let Some(index) = self.word.selected else {
                self.message = "Select a text block first".into();
                cx.notify();
                return;
            };
            (document.blocks[index].text(), Vec::new())
        } else if let Some((a, b)) = self.tools.selection {
            (
                self.tools.text.selected(a, b),
                self.tools
                    .text
                    .glyphs
                    .iter()
                    .skip(a.min(b))
                    .take(a.abs_diff(b) + 1)
                    .map(|g| g.area.0)
                    .collect(),
            )
        } else {
            self.message = "Select text first".into();
            cx.notify();
            return;
        };
        let page = if self.word.document.is_some() {
            self.word.selected.unwrap_or(active.view.page as usize) as u32
        } else {
            active.view.page
        };
        self.state.marks(
            active.path.clone(),
            state::MarkEdit::Add(state::Annotation {
                id: 0,
                page,
                quote,
                note,
                areas,
            }),
        );
        self.message = if self.no_history {
            "Highlight kept for this session"
        } else {
            "Highlight saved"
        }
        .into();
        cx.notify();
    }
    pub(super) fn open_notes(&mut self, cx: &mut Context<Self>) {
        self.entry = None;
        self.overlay = Some(Overlay::Notes);
        self.selected = 0;
        if let Some(active) = &self.active {
            self.state.marks(active.path.clone(), state::MarkEdit::Load);
        }
        cx.notify();
    }
    pub(super) fn delete_note(&mut self, cx: &mut Context<Self>) {
        if let Some(mark) = self.library.marks.get(self.selected)
            && let Some(active) = &self.active
        {
            self.state
                .marks(active.path.clone(), state::MarkEdit::Delete(mark.id));
        }
        cx.notify();
    }
    pub(super) fn edit_note(&mut self, id: i64, text: String, cx: &mut Context<Self>) {
        self.library.editing = Some(id);
        self.overlay = None;
        self.entry = Some(Entry::Note);
        self.editor.set(text);
        cx.notify();
    }
    pub(super) fn visit_note(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(mark) = self.library.marks.get(index).cloned() {
            self.go_to(mark.page, cx);
            self.tools.reveal = mark.areas.first().copied().map(crate::text::Area);
        }
    }
}
