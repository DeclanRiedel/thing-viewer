use crate::{
    completion,
    controls::{self, Command, Fit, View},
    editor::Editor,
    pdf,
    render_queue::{RenderQueue, Schedule},
    state,
};
use gpui::{prelude::*, *};
use std::{path::PathBuf, sync::Arc};
mod flow;
mod library;
mod tools;
mod word;

const BG: u32 = 0x171b1a;
const TEXT: u32 = 0xdce4de;
const MUTED: u32 = 0x8d9c94;
const ACCENT: u32 = 0xb3d3bb;
const BUFFER_HEIGHT: f32 = 24.;
const RECENT_LIMIT: usize = 4;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Entry {
    Command,
    Open,
    Recent,
    Search,
    Note,
}
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Overlay {
    Open,
    Recent,
    Help,
    Outline,
    Notes,
}

#[derive(Clone)]
struct Session {
    path: PathBuf,
    view: View,
    scroll: Point<Pixels>,
    pages: u32,
    cover: Option<Arc<RenderImage>>,
    pinned: bool,
}

impl Session {
    fn reading(&self, scroll: Point<Pixels>) -> state::Reading {
        state::Reading {
            path: self.path.clone(),
            view: self.view,
            scroll: [f32::from(scroll.x), f32::from(scroll.y)],
            pages: self.pages,
            pinned: self.pinned,
        }
    }

    fn restored(record: state::Reading) -> Self {
        Self {
            path: record.path,
            view: record.view,
            scroll: point(px(record.scroll[0]), px(record.scroll[1])),
            pages: record.pages,
            cover: None,
            pinned: record.pinned,
        }
    }
}

struct Completions {
    items: Vec<completion::Candidate>,
    selected: usize,
    message: Option<String>,
}

pub struct Reader {
    pub(crate) focus: FocusHandle,
    pub(crate) editor: Editor,
    pub(crate) entry: Option<Entry>,
    pub(crate) overlay: Option<Overlay>,
    pub(crate) input_bounds: Option<Bounds<Pixels>>,
    pub(crate) input_line: Option<ShapedLine>,
    pub(crate) input_scroll: Pixels,
    worker: pdf::Worker,
    state: state::Worker,
    initial_path: Option<PathBuf>,
    startup_ready: bool,
    restoring: bool,
    last_position: Option<state::Reading>,
    active: Option<Session>,
    recent: Vec<Session>,
    image: Option<Arc<RenderImage>>,
    retired_images: Vec<Arc<RenderImage>>,
    pages: u32,
    image_size: (u32, u32),
    scroll: ScrollHandle,
    renders: RenderQueue,
    selected: usize,
    message: String,
    viewport: Size<Pixels>,
    raster_width: i32,
    history: Vec<String>,
    history_index: usize,
    window_title: Option<PathBuf>,
    completions: Option<Completions>,
    completion_generation: u64,
    tools: tools::Tools,
    flow: flow::Flow,
    word: word::Word,
    settings: crate::settings::Settings,
    no_history: bool,
    library: library::Library,
}

impl Reader {
    pub fn new(
        path: Option<PathBuf>,
        settings: crate::settings::Settings,
        no_history: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let entity = cx.new(|cx| {
            let (worker, responses) = pdf::Worker::new();
            let searches = worker.searches.clone();
            cx.spawn(async move |weak, cx| {
                while let Ok(event) = searches.recv_async().await {
                    if weak
                        .update(cx, |reader: &mut Self, cx| {
                            reader.search_received(event, cx)
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
            let (state, events) = state::Worker::new(!no_history);
            cx.spawn(async move |weak, cx| {
                while let Ok(event) = events.recv_async().await {
                    if weak
                        .update(cx, |reader: &mut Self, cx| reader.state_event(event, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
            cx.spawn(async move |weak, cx| {
                while let Ok(response) = responses.recv_async().await {
                    if weak
                        .update(cx, |reader: &mut Self, cx| reader.received(response, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
            Self {
                focus: cx.focus_handle(),
                editor: Editor::default(),
                entry: None,
                overlay: None,
                input_bounds: None,
                input_line: None,
                input_scroll: px(0.),
                worker,
                state,
                initial_path: path,
                startup_ready: false,
                restoring: false,
                last_position: None,
                active: None,
                recent: Vec::new(),
                image: None,
                retired_images: Vec::new(),
                pages: 0,
                image_size: (1, 1),
                scroll: ScrollHandle::new(),
                renders: RenderQueue::default(),
                selected: 0,
                message: String::new(),
                viewport: size(
                    window.viewport_size().width,
                    (window.viewport_size().height - px(BUFFER_HEIGHT)).max(px(1.)),
                ),
                raster_width: (f32::from(window.viewport_size().width) * window.scale_factor())
                    .round()
                    .clamp(64., 4096.) as i32,
                history: Vec::new(),
                history_index: 0,
                window_title: None,
                completions: None,
                completion_generation: 0,
                tools: tools::Tools::default(),
                flow: flow::Flow {
                    enabled: settings.continuous,
                    budget: settings.cache_mb as usize * 1024 * 1024,
                    ..flow::Flow::default()
                },
                word: word::Word::default(),
                settings,
                no_history,
                library: library::Library::default(),
            }
        });
        entity.update(cx, |reader, _| {
            window.focus(&reader.focus);
            window.set_window_title("Document reader");
        });
        let keep_alive = entity.clone();
        cx.on_app_quit(move |cx| {
            let flushed = keep_alive.update(cx, |reader, _| {
                reader.save_position();
                reader.state.flush()
            });
            async move {
                if let Ok(Err(error)) = flushed.recv_async().await {
                    eprintln!("tv: cannot save reading position: {error}");
                }
            }
        })
        .detach();
        entity
    }

    fn state_event(&mut self, event: state::Event, cx: &mut Context<Self>) {
        match event {
            state::Event::Ready(result) => {
                let mut resume = None;
                let startup_error = match result {
                    Ok((records, last)) => {
                        self.recent = records.into_iter().map(Session::restored).collect();
                        resume = last;
                        None
                    }
                    Err(error) => Some(format!("History unavailable: {error:#}")),
                };
                let explicit = self.initial_path.take();
                self.restoring = explicit.is_none() && !self.recent.is_empty();
                self.initial_path = explicit.or(resume);
                self.startup_ready = true;
                if let Some(error) = startup_error {
                    self.message = error;
                }
            }
            state::Event::Covers(covers) => {
                let wanted = self.cover_paths();
                for (path, cover) in covers {
                    if wanted.contains(&path)
                        && let Some(session) = self.recent.iter_mut().find(|s| s.path == path)
                        && session.cover.is_none()
                    {
                        session.cover =
                            Some(Arc::new(RenderImage::new(vec![image::Frame::new(cover)])));
                    }
                }
                self.trim_covers();
            }
            state::Event::Failed(message) => {
                self.library.relocating = None;
                self.message = message;
            }
            state::Event::History(records) => self.history_changed(records, cx),
            state::Event::Marks(path, result) => {
                if self.active.as_ref().is_some_and(|a| a.path == path) {
                    match result {
                        Ok(marks) => {
                            self.library.marks = marks;
                            self.selected = self
                                .selected
                                .min(self.library.marks.len().saturating_sub(1));
                        }
                        Err(error) => self.message = format!("Annotations unavailable: {error:#}"),
                    }
                }
            }
        }
        cx.notify();
    }

    fn save_position(&mut self) {
        if let Some(session) = &self.active {
            let record = session.reading(if self.word.document.is_some() {
                point(px(0.), -self.word.list.logical_scroll_top().offset_in_item)
            } else if self.flow.enabled {
                self.flow_position()
            } else {
                self.scroll.offset()
            });
            if self.last_position.as_ref() != Some(&record) {
                self.state.position(record.clone());
                self.last_position = Some(record);
            }
        }
    }
    fn current_scroll(&self) -> Point<Pixels> {
        if self.word.document.is_some() {
            point(px(0.), -self.word.list.logical_scroll_top().offset_in_item)
        } else if self.flow.enabled {
            self.flow_position()
        } else {
            self.scroll.offset()
        }
    }

    pub(crate) fn flush_state(&mut self) -> flume::Receiver<Result<(), String>> {
        self.save_position();
        self.state.flush()
    }

    fn quit(&mut self, cx: &mut Context<Self>) {
        let flushed = self.flush_state();
        cx.spawn(async move |_, cx| {
            if let Ok(Err(error)) = flushed.recv_async().await {
                eprintln!("tv: cannot save reading position: {error}");
            }
            let _ = cx.update(|cx| cx.quit());
        })
        .detach();
    }

    fn cover_paths(&self) -> Vec<PathBuf> {
        if self.overlay == Some(Overlay::Recent) {
            self.matches()
                .into_iter()
                .map(|session| session.path)
                .collect()
        } else {
            self.recent
                .iter()
                .take(RECENT_LIMIT)
                .map(|session| session.path.clone())
                .collect()
        }
    }

    fn load_covers(&self) {
        self.state.covers(
            self.matches()
                .into_iter()
                .filter(|s| s.cover.is_none())
                .map(|s| s.path)
                .collect(),
        );
    }

    fn trim_covers(&mut self) {
        let wanted = self.cover_paths();
        for session in &mut self.recent {
            if !wanted.contains(&session.path)
                && let Some(cover) = session.cover.take()
            {
                self.retired_images.push(cover);
            }
        }
    }

    fn open_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.clear_completions();
        let path = if let Ok(tail) = path.strip_prefix("~") {
            match std::env::var_os("HOME") {
                Some(home) => PathBuf::from(home).join(tail),
                None => {
                    self.message = "HOME is unavailable; enter an absolute path".into();
                    cx.notify();
                    return;
                }
            }
        } else {
            path
        };
        let path = match std::path::absolute(path) {
            Ok(path) => path,
            Err(error) => {
                self.message = format!("Cannot resolve document path: {error}");
                cx.notify();
                return;
            }
        };
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("docx"))
        {
            self.open_word(path, cx);
            return;
        }
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
        {
            self.message = "Supported documents: PDF and DOCX".into();
            cx.notify();
            return;
        }
        if self
            .active
            .as_ref()
            .is_some_and(|session| session.path == path)
            && self
                .renders
                .pending()
                .is_none_or(|pending| pending.path == path)
        {
            self.dismiss(cx);
            return;
        }
        let view = self
            .active
            .iter()
            .chain(self.recent.iter())
            .find(|session| session.path == path)
            .map(|session| session.view)
            .unwrap_or_else(|| self.settings.view());
        self.entry = None;
        self.overlay = None;
        self.word.generation += 1;
        self.worker.request_reload(path.clone());
        self.tools.token = self.worker.search(path.clone(), String::new());
        self.submit(path, view, cx);
    }

    fn submit(&mut self, path: PathBuf, view: View, cx: &mut Context<Self>) {
        match self.renders.request(path, view, self.raster_width) {
            Schedule::Unchanged => return,
            Schedule::Queued => {}
            Schedule::Start(request) => self.worker.submit(request),
        }
        self.message.clear();
        cx.notify();
    }

    fn received(&mut self, response: pdf::Response, cx: &mut Context<Self>) {
        if response.request.generation == 0 {
            self.prefetch_received(response, cx);
            return;
        }
        let Some(completed) = self
            .renders
            .complete(response.request.generation, response.result.is_ok())
        else {
            return;
        };
        if completed.present {
            match response.result {
                Err(error) => {
                    if self.restoring {
                        self.begin(Entry::Recent, cx);
                        self.restoring = false;
                    }
                    self.message = format!("{error:#}");
                }
                Ok(page) => {
                    let previous_scroll = self.current_scroll();
                    if let Some(document) = self.word.document.take() {
                        self.scroll.set_offset(point(
                            px(0.),
                            -self.word.list.logical_scroll_top().offset_in_item,
                        ));
                        for block in &document.blocks {
                            if let crate::docx::Block::Image(image) = block {
                                self.retired_images.push(image.clone());
                            }
                        }
                    }
                    let request = response.request;
                    let switching = self
                        .active
                        .as_ref()
                        .is_none_or(|session| session.path != request.path);
                    let changing_page = self.active.as_ref().is_some_and(|session| {
                        session.view.page != request.view.page
                            || session.view.rotation != request.view.rotation
                    });
                    let disk_cover = if switching { page.cover.clone() } else { None };
                    if switching {
                        self.library.marks.clear();
                        self.state
                            .marks(request.path.clone(), state::MarkEdit::Load);
                        self.clear_flow();
                        self.tools.hits.clear();
                        self.tools.query.clear();
                        self.tools.back.clear();
                        self.tools.forward.clear();
                        self.tools.token = self.worker.search(request.path.clone(), String::new());
                        self.tools.outline.clear();
                        self.tools.ratios.clear();
                    }
                    if switching || changing_page {
                        self.tools.selection = None;
                    }
                    self.tools.text = page.text;
                    self.tools.links = page.links;
                    if let Some(outline) = page.outline {
                        self.tools.outline = outline;
                    }
                    if let Some(ratios) = page.ratios {
                        self.tools.ratios = ratios;
                    }
                    let cover = self
                        .active
                        .iter()
                        .chain(self.recent.iter())
                        .find(|session| session.path == request.path)
                        .and_then(|session| session.cover.clone())
                        .or_else(|| {
                            page.cover.map(|cover| {
                                Arc::new(RenderImage::new(vec![image::Frame::new(cover)]))
                            })
                        });
                    let mut next = Session {
                        path: request.path.clone(),
                        view: request.view,
                        scroll: self.scroll.offset(),
                        pages: page.pages,
                        cover,
                        pinned: self
                            .active
                            .iter()
                            .chain(self.recent.iter())
                            .find(|s| s.path == request.path)
                            .is_some_and(|s| s.pinned),
                    };
                    next.view.page = next.view.page.min(page.pages.saturating_sub(1));
                    if switching {
                        next.scroll = self
                            .recent
                            .iter()
                            .find(|session| session.path == next.path)
                            .map(|session| session.scroll)
                            .unwrap_or_default();
                        self.recent.retain(|session| session.path != next.path);
                        if let Some(mut old) = self.active.take() {
                            old.scroll = previous_scroll;
                            self.state.position(old.reading(old.scroll));
                            self.remember_old(old);
                        }
                        if self.recent.len() > 100 {
                            for session in self.recent.drain(100..) {
                                if let Some(cover) = session.cover {
                                    self.retired_images.push(cover);
                                }
                            }
                        }
                        self.scroll.set_offset(next.scroll);
                    } else if changing_page {
                        self.scroll.set_offset(point(px(0.), px(0.)));
                    }
                    self.pages = page.pages;
                    self.image_size = (page.width, page.height);
                    if let Some(image) = self.image.take()
                        && !self
                            .flow
                            .cache
                            .iter()
                            .any(|e| Arc::ptr_eq(&e.image, &image))
                    {
                        self.retired_images.push(image);
                    }
                    let buffer = image::RgbaImage::from_raw(page.width, page.height, page.pixels)
                        .expect("validated PDF raster dimensions");
                    self.image = Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])));
                    self.active = Some(next);
                    self.trim_recent();
                    if self.flow.enabled {
                        if switching {
                            self.flow.list.reset(self.pages as usize);
                            let active = self.active.as_ref().unwrap();
                            self.flow.list.scroll_to(ListOffset {
                                item_ix: active.view.page as usize,
                                offset_in_item: -active.scroll.y,
                            });
                        }
                        let active = self.active.as_ref().unwrap();
                        self.cache_page(
                            (
                                active.view.page,
                                active.view.rotation,
                                active.view.dark,
                                request.width,
                            ),
                            self.image.as_ref().unwrap().clone(),
                            self.tools.text.clone(),
                            self.tools.links.clone(),
                        );
                    }
                    if switching {
                        let record = self.active.as_ref().unwrap().reading(self.scroll.offset());
                        self.state.activate(record.clone(), disk_cover);
                        self.last_position = Some(record);
                    }
                    self.restoring = false;
                    self.trim_covers();
                }
            }
        }
        if let Some(next) = completed.next {
            self.worker.submit(next);
        }
        cx.notify();
    }

    fn change_view(&mut self, update: impl FnOnce(&mut View, u32), cx: &mut Context<Self>) {
        // Navigation during an open must not cancel it with a request for the old file.
        if let Some(pending) = self.renders.pending()
            && self
                .active
                .as_ref()
                .is_none_or(|active| active.path != pending.path)
        {
            return;
        }
        let Some(active) = &self.active else {
            self.message = "Open a PDF first · :open".into();
            cx.notify();
            return;
        };
        let mut view = self
            .renders
            .pending()
            .map(|request| request.view)
            .unwrap_or(active.view);
        update(&mut view, self.pages);
        if self.word.document.is_some() {
            if view.rotation != active.view.rotation {
                self.message = "Rotation applies to PDF pages".into();
                cx.notify();
                return;
            }
            self.active.as_mut().unwrap().view = view;
            self.word.list.scroll_to(ListOffset {
                item_ix: view.page as usize,
                offset_in_item: px(0.),
            });
            self.word.list.reset(self.pages as usize);
            self.word.list.scroll_to(ListOffset {
                item_ix: view.page as usize,
                offset_in_item: px(0.),
            });
            cx.notify();
            return;
        }
        if self.flow.enabled {
            self.active.as_mut().unwrap().view = view;
            self.flow.list.scroll_to(ListOffset {
                item_ix: view.page as usize,
                offset_in_item: px(0.),
            });
            cx.notify();
            return;
        }
        self.submit(active.path.clone(), view, cx);
    }

    pub(crate) fn input_changed(&mut self, cx: &mut Context<Self>) {
        self.clear_completions();
        if self.entry == Some(Entry::Recent) {
            self.selected = 0;
            self.load_covers();
            self.trim_covers();
        }
        cx.notify();
    }

    fn begin(&mut self, entry: Entry, cx: &mut Context<Self>) {
        self.clear_completions();
        self.entry = Some(entry);
        self.overlay = match entry {
            Entry::Command => None,
            Entry::Open => Some(Overlay::Open),
            Entry::Recent => Some(Overlay::Recent),
            Entry::Search => None,
            Entry::Note => None,
        };
        self.editor.set(String::new());
        self.selected = 0;
        self.history_index = self.history.len();
        self.message.clear();
        if entry == Entry::Recent {
            self.load_covers();
        }
        cx.notify();
    }

    fn toggle_recent(&mut self, cx: &mut Context<Self>) {
        if self.overlay == Some(Overlay::Recent) {
            self.dismiss(cx);
        } else {
            self.begin(Entry::Recent, cx);
        }
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.clear_completions();
        self.entry = None;
        self.overlay = None;
        self.message.clear();
        self.trim_covers();
        cx.notify();
    }

    fn matches(&self) -> Vec<Session> {
        let query = self.editor.text.to_lowercase();
        self.recent
            .iter()
            .filter(|session| {
                let path = session.path.to_string_lossy().to_lowercase();
                let mut chars = path.chars();
                query.chars().all(|needle| chars.any(|ch| ch == needle))
            })
            .take(RECENT_LIMIT)
            .cloned()
            .collect()
    }

    fn choose_file(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open PDF or DOCX".into()),
        });
        cx.spawn(async move |weak, cx| match receiver.await {
            Ok(Ok(Some(paths))) => {
                if let Some(path) = paths.into_iter().next() {
                    let _ = weak.update(cx, |reader, cx| reader.open_path(path, cx));
                }
            }
            Ok(Err(error)) => {
                let _ = weak.update(cx, |reader, cx| {
                    reader.message = format!("File picker unavailable: {error} · use :open <path>");
                    cx.notify();
                });
            }
            _ => {}
        })
        .detach();
    }

    fn execute(&mut self, cx: &mut Context<Self>) {
        self.clear_completions();
        let text = self.editor.text.clone();
        match self.entry {
            Some(Entry::Note) => {
                self.entry = None;
                if let Some(id) = self.library.editing.take()
                    && let Some(active) = &self.active
                {
                    self.state
                        .marks(active.path.clone(), state::MarkEdit::Note(id, text));
                }
                cx.notify();
                return;
            }
            Some(Entry::Search) => {
                self.entry = None;
                self.search(text, cx);
                return;
            }
            Some(Entry::Recent) => {
                if let Some(session) = self.matches().get(self.selected) {
                    self.open_path(session.path.clone(), cx);
                }
                return;
            }
            Some(Entry::Open) => {
                match controls::parse(&format!("open {text}")) {
                    Ok(Command::Open(Some(path))) => self.open_path(path.into(), cx),
                    Err(error) => {
                        self.message = error;
                        cx.notify();
                    }
                    _ => {}
                }
                return;
            }
            Some(Entry::Command) => {}
            None => return,
        }
        self.entry = None;
        if text.trim().is_empty() {
            cx.notify();
            return;
        }
        self.history.push(text.clone());
        self.run_command(&text, cx);
    }

    fn run_command(&mut self, text: &str, cx: &mut Context<Self>) {
        match controls::parse(text) {
            Ok(Command::Open(Some(path))) => self.open_path(path.into(), cx),
            Ok(Command::Open(None)) => self.begin(Entry::Open, cx),
            Ok(Command::Recent) => self.toggle_recent(cx),
            Ok(Command::Help) => {
                self.overlay = Some(Overlay::Help);
                cx.notify();
            }
            Ok(Command::Quit) => self.quit(cx),
            Ok(Command::Dark) => self.change_view(|view, _| view.dark = !view.dark, cx),
            Ok(Command::Rotate(clockwise)) => {
                self.change_view(|view, _| view.rotate(clockwise), cx)
            }
            Ok(Command::Page(page)) => self.change_view(
                |view, pages| view.page = page.min(pages.saturating_sub(1)),
                cx,
            ),
            Ok(Command::Fit(fit)) => self.change_view(|view, _| view.fit = fit, cx),
            Ok(Command::Search(query)) => self.search(query, cx),
            Ok(Command::Outline) => {
                self.entry = None;
                self.overlay = Some(Overlay::Outline);
                self.selected = 0;
                cx.notify();
            }
            Ok(Command::Back) => self.navigate(false, cx),
            Ok(Command::Forward) => self.navigate(true, cx),
            Ok(Command::Continuous) => self.toggle_flow(cx),
            Ok(Command::Next(delta)) => self.change_view(|v, p| v.turn(delta, p), cx),
            Ok(Command::Pin(path)) => self.manage_document(path, true, cx),
            Ok(Command::Forget(path)) => self.manage_document(path, false, cx),
            Ok(Command::ClearHistory) => self.state.manage(state::Mutation::Clear),
            Ok(Command::Relocate(old, new)) => {
                match (std::path::absolute(old), std::path::absolute(new)) {
                    (Ok(old), Ok(new)) => {
                        self.library.relocating = Some(new.clone());
                        self.state.manage(state::Mutation::Relocate(old, new));
                    }
                    _ => self.message = "Cannot resolve replacement path".into(),
                }
            }
            Ok(Command::Highlight) => self.add_note(String::new(), cx),
            Ok(Command::Note(note)) => self.add_note(note, cx),
            Ok(Command::Notes) => self.open_notes(cx),
            Ok(Command::Set(key, value)) => {
                let mut settings = self.settings.clone();
                match settings.set(&key, &value) {
                    Err(error) => self.message = error.to_string(),
                    Ok(()) => {
                        self.flow.budget = settings.cache_mb as usize * 1024 * 1024;
                        self.clear_flow();
                        if key == "continuous"
                            && self.flow.enabled != settings.continuous
                            && self.word.document.is_none()
                        {
                            self.toggle_flow(cx);
                        }
                        if key == "zoom" || key == "fit" {
                            let fit = settings.view().fit;
                            self.change_view(|v, _| v.fit = fit, cx);
                        }
                        self.settings = settings.clone();
                        let task = cx
                            .background_executor()
                            .spawn(async move { settings.save() });
                        cx.spawn(async move |weak, cx| {
                            if let Err(error) = task.await {
                                let _ = weak.update(cx, |r, cx| {
                                    r.message = format!("Cannot save settings: {error:#}");
                                    cx.notify();
                                });
                            }
                        })
                        .detach();
                        self.message = format!("{key} = {value}");
                    }
                }
            }
            Err(error) => {
                self.message = error;
                cx.notify();
            }
        }
        cx.notify();
    }

    fn pan(&mut self, x: f32, y: f32, cx: &mut Context<Self>) {
        if self.word.document.is_some() {
            self.word.list.scroll_by(px(-y));
            cx.notify();
            return;
        }
        if self.flow.enabled {
            let mut offset = self.flow.list.logical_scroll_top();
            offset.offset_in_item -= px(y);
            let view = self.active.as_ref().map(|a| a.view).unwrap_or_default();
            let width = self.display_width();
            let height = |index: usize| {
                let r = self.tools.ratios.get(index).copied().unwrap_or(1.414);
                px(width * if view.rotation % 2 == 1 { 1. / r } else { r } + 12.)
            };
            while offset.item_ix + 1 < self.pages as usize
                && offset.offset_in_item >= height(offset.item_ix)
            {
                offset.offset_in_item -= height(offset.item_ix);
                offset.item_ix += 1;
            }
            while offset.item_ix > 0 && offset.offset_in_item < px(0.) {
                offset.item_ix -= 1;
                offset.offset_in_item += height(offset.item_ix);
            }
            offset.offset_in_item = offset.offset_in_item.max(px(0.));
            self.flow.list.scroll_to(offset);
            cx.notify();
            return;
        }
        let offset = self.scroll.offset();
        self.scroll
            .set_offset(point(offset.x + px(x), offset.y + px(y)));
        cx.notify();
    }

    pub(crate) fn clear_completions(&mut self) {
        self.completion_generation += 1;
        self.completions = None;
    }

    fn complete(&mut self, reverse: bool, cx: &mut Context<Self>) {
        if self.editor.cursor != self.editor.text.len() {
            self.clear_completions();
            return;
        }
        if let Some(completions) = &mut self.completions {
            if !completions.items.is_empty() {
                let count = completions.items.len();
                completions.selected =
                    (completions.selected + if reverse { count - 1 } else { 1 }) % count;
                self.editor
                    .set(completions.items[completions.selected].text.clone());
                cx.notify();
            }
            return;
        }
        self.completion_generation += 1;
        let generation = self.completion_generation;
        let input = self.editor.text.clone();
        let open_field = self.entry == Some(Entry::Open);
        self.completions = Some(Completions {
            items: Vec::new(),
            selected: 0,
            message: Some("Completing…".into()),
        });
        let task = cx
            .background_executor()
            .spawn(async move { completion::complete(&input, open_field) });
        cx.spawn(async move |weak, cx| {
            let result = task.await;
            let _ = weak.update(cx, |reader, cx| {
                if generation != reader.completion_generation {
                    return;
                }
                let state = match result {
                    Ok(items) => {
                        let selected = if reverse {
                            items.len().saturating_sub(1)
                        } else {
                            0
                        };
                        if let Some(item) = items.get(selected) {
                            reader.editor.set(item.text.clone());
                        }
                        let message = items.is_empty().then(|| "No matches".into());
                        Completions {
                            items,
                            selected,
                            message,
                        }
                    }
                    Err(error) => Completions {
                        items: Vec::new(),
                        selected: 0,
                        message: Some(format!("Cannot complete: {error}")),
                    },
                };
                // A unique directory or command can be continued with the next Tab.
                reader.completions = (state.items.len() != 1).then_some(state);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn zoom(&mut self, factor: f32, cx: &mut Context<Self>) {
        let ratio = self.image_size.1 as f32 / self.image_size.0.max(1) as f32;
        let fit_page_scale =
            (f32::from(self.viewport.height) / ratio / f32::from(self.viewport.width).max(1.))
                .min(1.);
        self.change_view(|view, _| view.zoom(factor, fit_page_scale), cx);
    }

    fn display_width(&self) -> f32 {
        let ratio = self.image_size.1 as f32 / self.image_size.0.max(1) as f32;
        match self
            .active
            .as_ref()
            .map(|s| s.view.fit)
            .unwrap_or(Fit::Width)
        {
            Fit::Width => f32::from(self.viewport.width),
            Fit::Page => {
                f32::from(self.viewport.width).min(f32::from(self.viewport.height) / ratio)
            }
            Fit::Zoom(scale) => f32::from(self.viewport.width) * scale,
        }
        .max(1.)
    }

    pub(crate) fn field_colors(&self) -> (u32, u32, u32, u32) {
        if self.settings.theme == "light" {
            (0x202922, 0x59685f, 0xc9decf, 0x346547)
        } else {
            (TEXT, MUTED, 0x425b49, ACCENT)
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke.key;
        let modifiers = &event.keystroke.modifiers;
        if self.entry.is_none()
            && self.overlay.is_none()
            && !modifiers.control
            && !modifiers.alt
            && !modifiers.platform
            && event.keystroke.key_char.as_deref() == Some(":")
        {
            self.begin(Entry::Command, cx);
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if key == "escape" {
            if self.entry.is_none() && self.overlay.is_none() {
                self.tools.selection = None;
                self.word.selected = None;
            }
            if self.completions.is_some() {
                self.clear_completions();
                cx.notify();
            } else {
                self.dismiss(cx);
            }
            cx.stop_propagation();
            window.prevent_default();
            return;
        }
        if modifiers.control && key == "p" {
            self.toggle_recent(cx);
            window.prevent_default();
            return;
        }
        if self.entry.is_some() {
            if self.entry == Some(Entry::Recent) && modifiers.control && key == "s" {
                self.manage_document(None, true, cx);
                window.prevent_default();
                return;
            }
            if self.entry == Some(Entry::Recent) && key == "delete" && self.editor.text.is_empty() {
                self.manage_document(None, false, cx);
                window.prevent_default();
                return;
            }
            match key.as_str() {
                "enter" => self.execute(cx),
                "backspace" => {
                    self.editor.delete(false);
                    self.input_changed(cx);
                }
                "delete" => {
                    self.editor.delete(true);
                    self.input_changed(cx);
                }
                "left" | "right" => {
                    self.clear_completions();
                    if self.entry == Some(Entry::Recent) && self.editor.text.is_empty() {
                        let count = self.matches().len();
                        if count > 0 {
                            self.selected = (self.selected
                                + if key == "right" { 1 } else { count - 1 })
                                % count;
                        }
                    } else {
                        self.editor.move_cursor(key == "right", modifiers.shift);
                    }
                    cx.notify();
                }
                "home" | "end" => {
                    self.clear_completions();
                    self.editor.cursor = if key == "home" {
                        0
                    } else {
                        self.editor.text.len()
                    };
                    if !modifiers.shift {
                        self.editor.anchor = self.editor.cursor;
                    }
                    cx.notify();
                }
                "a" if modifiers.control => {
                    self.clear_completions();
                    self.editor.anchor = 0;
                    self.editor.cursor = self.editor.text.len();
                    cx.notify();
                }
                "v" if modifiers.control => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        self.editor.replace(None, &text);
                        self.input_changed(cx);
                    }
                }
                "c" | "x" if modifiers.control => {
                    let selection = self.editor.selection();
                    if !selection.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            self.editor.text[selection].to_owned(),
                        ));
                        if key == "x" {
                            self.editor.replace(None, "");
                            self.input_changed(cx);
                        }
                    }
                }
                "up" | "down" if self.entry == Some(Entry::Recent) => {
                    let count = self.matches().len();
                    if count > 0 {
                        self.selected =
                            (self.selected + if key == "down" { 1 } else { count - 1 }) % count;
                    }
                    cx.notify();
                }
                "up" | "down" if self.entry == Some(Entry::Command) => {
                    self.history_index = if key == "up" {
                        self.history_index.saturating_sub(1)
                    } else {
                        (self.history_index + 1).min(self.history.len())
                    };
                    self.editor.set(
                        self.history
                            .get(self.history_index)
                            .cloned()
                            .unwrap_or_default(),
                    );
                    self.input_changed(cx);
                }
                "tab" if matches!(self.entry, Some(Entry::Command | Entry::Open)) => {
                    self.complete(modifiers.shift, cx)
                }
                "tab" => {}
                _ => {
                    // Accept direct text immediately: a new command field may not
                    // have painted its platform input handler yet. IME composition
                    // still uses EntityInputHandler; prevent_default avoids duplicates.
                    if !modifiers.control
                        && !modifiers.alt
                        && !modifiers.platform
                        && let Some(text) = &event.keystroke.key_char
                    {
                        self.editor.replace(None, text);
                        self.input_changed(cx);
                    } else {
                        return;
                    }
                }
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if self.overlay.is_some() {
            if self.overlay == Some(Overlay::Notes) {
                match key.as_str() {
                    "down" | "j" => {
                        self.selected =
                            (self.selected + 1).min(self.library.marks.len().saturating_sub(1))
                    }
                    "up" | "k" => self.selected = self.selected.saturating_sub(1),
                    "enter" => self.visit_note(self.selected, cx),
                    "delete" => self.delete_note(cx),
                    _ => return,
                }
                cx.notify();
                window.prevent_default();
                return;
            }
            if self.overlay == Some(Overlay::Outline) {
                let count = self.tools.outline.len();
                match key.as_str() {
                    "j" | "down" => {
                        self.selected = (self.selected + 1).min(count.saturating_sub(1))
                    }
                    "k" | "up" => self.selected = self.selected.saturating_sub(1),
                    "enter" => {
                        if let Some(heading) = self.tools.outline.get(self.selected) {
                            self.go_to(heading.page, cx)
                        }
                    }
                    _ => return,
                }
                cx.notify();
                window.prevent_default();
            }
            return;
        }
        let binding = format!(
            "{}{}{}{}",
            if modifiers.control { "ctrl-" } else { "" },
            if modifiers.alt { "alt-" } else { "" },
            if modifiers.shift { "shift-" } else { "" },
            key.to_ascii_lowercase()
        );
        if let Some(command) = self.settings.keys.get(&binding).cloned() {
            self.run_command(&command, cx);
            window.prevent_default();
            return;
        }
        if (modifiers.control && key == "c") || (!modifiers.control && key == "y") {
            self.copy_selection(cx);
            window.prevent_default();
            return;
        }
        if modifiers.alt && (key == "left" || key == "right") {
            self.navigate(key == "right", cx);
            window.prevent_default();
            return;
        }
        if modifiers.control {
            match key.as_str() {
                "+" | "=" | "add" => self.zoom(1.15, cx),
                "-" | "subtract" => self.zoom(1. / 1.15, cx),
                "o" => self.begin(Entry::Open, cx),
                "tab" => {
                    if let Some(session) = self.recent.first() {
                        self.open_path(session.path.clone(), cx);
                    }
                }
                "f" => self.begin(Entry::Search, cx),
                "b" => self.change_view(|view, pages| view.turn(-1, pages), cx),
                _ => return,
            }
        } else if !modifiers.alt && !modifiers.platform {
            let shifted = modifiers.shift;
            match key.as_str() {
                ":" => self.begin(Entry::Command, cx),
                "/" => self.begin(Entry::Search, cx),
                "n" | "N" => self.next_match(shifted, cx),
                "o" => {
                    self.overlay = Some(Overlay::Outline);
                    self.selected = 0;
                    cx.notify();
                }
                ";" if shifted => self.begin(Entry::Command, cx),
                "h" | "left" | "H" => self.pan(
                    if shifted {
                        f32::from(self.viewport.width) * 0.85
                    } else {
                        60.
                    },
                    0.,
                    cx,
                ),
                "l" | "right" | "L" => self.pan(
                    if shifted {
                        -f32::from(self.viewport.width) * 0.85
                    } else {
                        -60.
                    },
                    0.,
                    cx,
                ),
                "j" | "down" | "J" if !shifted => self.pan(0., -60., cx),
                "k" | "up" | "K" if !shifted => self.pan(0., 60., cx),
                "j" | "J" | "pagedown" => self.change_view(|view, pages| view.turn(1, pages), cx),
                "k" | "K" | "pageup" => self.change_view(|view, pages| view.turn(-1, pages), cx),
                "space" => self.pan(
                    0.,
                    f32::from(self.viewport.height) * if shifted { 0.85 } else { -0.85 },
                    cx,
                ),
                "r" | "R" => self.change_view(|view, _| view.rotate(!shifted), cx),
                "w" => self.change_view(|view, _| view.fit = Fit::Width, cx),
                "f" => self.change_view(|view, _| view.fit = Fit::Page, cx),
                "+" | "=" | "-" => {
                    let factor = if key == "-" { 1. / 1.15 } else { 1.15 };
                    self.zoom(factor, cx);
                }
                "g" if shifted => {
                    self.change_view(|view, pages| view.page = pages.saturating_sub(1), cx)
                }
                "home" => self.change_view(|view, _| view.page = 0, cx),
                "end" => self.change_view(|view, pages| view.page = pages.saturating_sub(1), cx),
                "f11" => window.toggle_fullscreen(),
                _ => return,
            }
        } else {
            return;
        }
        window.prevent_default();
        cx.stop_propagation();
    }

    fn color(&self, value: u32) -> Rgba {
        rgb(if self.settings.theme == "light" {
            match value {
                BG => 0xf3f5f2,
                TEXT => 0x202922,
                MUTED => 0x59685f,
                ACCENT => 0x346547,
                0x222a26 => 0xffffff,
                0x435348 => 0xc7d1c9,
                0x344339 => 0xdce9df,
                0x2a372f => 0xedf3ef,
                0x141a16 => 0xe3e9e5,
                0x262b28 => 0xe1e5e0,
                0xa6c5ad => 0x487950,
                0x344139 => 0xcdd8cf,
                _ => value,
            }
        } else {
            value
        })
    }

    fn status(&self, cx: &mut Context<Self>) -> AnyElement {
        let width = f32::from(self.viewport.width);
        let base = div()
            .absolute()
            .bottom_0()
            .left_0()
            .w_full()
            .h(px(BUFFER_HEIGHT))
            .bg(self.color(BG))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .text_size(px(10.))
            .line_height(px(BUFFER_HEIGHT))
            .font_family("monospace")
            .text_color(self.color(TEXT));
        if matches!(
            self.entry,
            Some(Entry::Command | Entry::Search | Entry::Note)
        ) {
            return base
                .text_size(px(12.))
                .child(if self.entry == Some(Entry::Search) {
                    "/"
                } else if self.entry == Some(Entry::Note) {
                    "note"
                } else {
                    ":"
                })
                .child(self.input_field(
                    if self.entry == Some(Entry::Search) {
                        "search"
                    } else {
                        "command"
                    },
                    cx,
                ))
                .into_any_element();
        }
        let name = self
            .active
            .as_ref()
            .and_then(|s| s.path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let text = if !self.message.is_empty() {
            self.message.clone()
        } else if width >= 180. {
            name
        } else {
            String::new()
        };
        let mut bar = base.child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(text),
        );
        if self.renders.pending().is_some() {
            bar = bar.child(div().text_color(self.color(MUTED)).child("…"));
        }
        if self.no_history {
            bar = bar.child(div().text_color(self.color(MUTED)).child("private"));
        }
        if let Some(session) = &self.active {
            if session.view.rotation != 0 && width >= 260. {
                bar = bar.child(
                    div()
                        .text_color(self.color(MUTED))
                        .child(format!("{}°", u16::from(session.view.rotation) * 90)),
                );
            }
            if let Fit::Zoom(scale) = session.view.fit
                && width >= 220.
            {
                bar = bar.child(
                    div()
                        .text_color(self.color(MUTED))
                        .child(format!("{}%", (scale * 100.).round() as i32)),
                );
            }
            if width >= 120. {
                bar = bar.child(div().text_color(self.color(TEXT)).child(format!(
                    "{}{}/{}",
                    if self.word.document.is_some() {
                        "block "
                    } else {
                        ""
                    },
                    session.view.page + 1,
                    self.pages
                )));
            }
        }
        bar.child(
            div()
                .id("command-button")
                .text_color(self.color(TEXT))
                .cursor_pointer()
                .px_1()
                .child(":")
                .on_click(cx.listener(|reader, _, _, cx| reader.begin(Entry::Command, cx))),
        )
        .into_any_element()
    }

    fn completion_choices(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut list = div()
            .w_full()
            .p_1()
            .bg(self.color(0x222a26))
            .rounded_md()
            .border_1()
            .border_color(self.color(0x435348))
            .shadow_lg()
            .text_color(self.color(TEXT))
            .text_size(px(12.));
        if let Some(completions) = &self.completions {
            if let Some(message) = &completions.message {
                list = list.child(
                    div()
                        .p_2()
                        .text_color(self.color(MUTED))
                        .child(message.clone()),
                );
            }
            let start = completions
                .selected
                .saturating_sub(3)
                .min(completions.items.len().saturating_sub(7));
            for (index, candidate) in completions.items.iter().enumerate().skip(start).take(7) {
                let text = candidate.text.clone();
                list = list.child(
                    div()
                        .id(("completion", index))
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .cursor_pointer()
                        .when(index == completions.selected, |item| {
                            item.bg(self.color(0x344339))
                        })
                        .child(candidate.label.clone())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |reader, _, _, cx| {
                            reader.editor.set(text.clone());
                            reader.clear_completions();
                            cx.notify();
                        })),
                );
            }
        }
        list.into_any_element()
    }

    fn bookmark(page: u32) -> AnyElement {
        div()
            .absolute()
            .top_0()
            .right(px(6.))
            .w(px(20. + page.to_string().len() as f32 * 6.))
            .h(px(34.))
            .child(
                canvas(
                    |_, _, _| (),
                    |bounds, _, window, _| {
                        let mut path = PathBuilder::fill();
                        path.move_to(bounds.origin);
                        path.line_to(bounds.top_right());
                        path.line_to(bounds.bottom_right());
                        path.line_to(point(bounds.center().x, bounds.bottom() - px(6.)));
                        path.line_to(bounds.bottom_left());
                        path.close();
                        if let Ok(path) = path.build() {
                            window.paint_path(path, rgb(ACCENT));
                        }
                    },
                )
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .top(px(5.))
                    .w_full()
                    .text_center()
                    .text_size(px(11.))
                    .font_family("monospace")
                    .text_color(rgb(0x17261c))
                    .child(page.to_string()),
            )
            .into_any_element()
    }

    fn popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let recent = self.overlay == Some(Overlay::Recent);
        let panel_width = if recent {
            let count = self.recent.len().clamp(1, RECENT_LIMIT);
            (count as f32 * 140. + (count - 1) as f32 * 8. + 26.).max(200.)
        } else {
            480.
        };
        let available = (f32::from(self.viewport.width) - 32.)
            .max(120.)
            .min(panel_width);
        let title = match self.overlay {
            Some(Overlay::Recent) => "Recent",
            Some(Overlay::Open) => "Open document",
            Some(Overlay::Outline) => "Contents",
            Some(Overlay::Notes) => "Highlights & notes",
            _ => "Reader commands",
        };
        let mut panel = div()
            .id("overlay-panel")
            .w(px(available))
            .max_w_full()
            .max_h((self.viewport.height - px(32.)).max(px(80.)))
            .overflow_y_scroll()
            .p(px(if recent { 12. } else { 16. }))
            .bg(self.color(0x222a26))
            .border_1()
            .border_color(self.color(0x435348))
            .rounded_lg()
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(if recent { 8. } else { 12. }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .h(px(24.))
                    .line_height(px(24.))
                    .child(if recent {
                        self.input_field("Recent", cx)
                    } else {
                        div().child(title).into_any_element()
                    })
                    .child(
                        div()
                            .id("close-overlay")
                            .cursor_pointer()
                            .text_color(self.color(MUTED))
                            .child("×")
                            .on_click(cx.listener(|reader, _, _, cx| reader.dismiss(cx))),
                    ),
            );
        match self.overlay {
            Some(Overlay::Notes) => {
                if self.library.marks.is_empty() {
                    panel = panel.child("No highlights or notes yet");
                }
                for (i, mark) in self.library.marks.iter().enumerate() {
                    let id = mark.id;
                    let note = mark.note.clone();
                    panel = panel.child(
                        div()
                            .id(("note", i))
                            .p_2()
                            .rounded_sm()
                            .cursor_pointer()
                            .when(i == self.selected, |r| r.bg(self.color(0x344339)))
                            .child(format!(
                                "{} {} · {}",
                                if self.word.document.is_some() {
                                    "Block"
                                } else {
                                    "Page"
                                },
                                mark.page + 1,
                                mark.quote.chars().take(160).collect::<String>()
                            ))
                            .child(div().text_color(self.color(MUTED)).child(mark.note.clone()))
                            .child(
                                div()
                                    .id(("edit-note", i))
                                    .text_size(px(11.))
                                    .text_color(self.color(ACCENT))
                                    .child("edit")
                                    .on_click(cx.listener(move |reader, _, _, cx| {
                                        cx.stop_propagation();
                                        reader.edit_note(id, note.clone(), cx);
                                    })),
                            )
                            .on_click(
                                cx.listener(move |reader, _, _, cx| reader.visit_note(i, cx)),
                            ),
                    );
                }
            }
            Some(Overlay::Outline) => {
                if self.tools.outline.is_empty() {
                    panel = panel.child("No document outline");
                }
                for (i, heading) in self.tools.outline.iter().enumerate() {
                    let page = heading.page;
                    panel = panel.child(
                        div()
                            .id(("heading", i))
                            .px_2()
                            .py_1()
                            .pl(px(8. + heading.depth as f32 * 12.))
                            .rounded_sm()
                            .cursor_pointer()
                            .when(i == self.selected, |row| row.bg(self.color(0x344339)))
                            .child(format!("{}  ·  {}", heading.title, page + 1))
                            .on_click(cx.listener(move |reader, _, _, cx| reader.go_to(page, cx))),
                    );
                }
            }
            Some(Overlay::Recent) => {
                let matches = self.matches();
                if matches.is_empty() {
                    panel = panel.child(div().py_5().text_color(self.color(MUTED)).child(
                        if self.recent.is_empty() {
                            "No recent documents yet."
                        } else {
                            "No matching documents."
                        },
                    ));
                } else {
                    let content_width = (available - 26.).max(60.);
                    let columns =
                        (((content_width + 8.) / 148.).floor() as usize).clamp(1, RECENT_LIMIT);
                    let card_width = ((content_width - (columns - 1) as f32 * 8.) / columns as f32)
                        .floor()
                        .max(60.);
                    let rows = matches.len().div_ceil(columns);
                    let thumb_height = ((f32::from(self.viewport.height) - 160.) / rows as f32
                        - 60.)
                        .clamp(50., 128.);
                    let mut cards = div().flex().flex_wrap().gap_2();
                    for (index, session) in matches.into_iter().enumerate() {
                        let path = session.path.clone();
                        let name = path
                            .file_stem()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned();
                        cards = cards.child(
                            div()
                                .id(("recent-card", index))
                                .w(px(card_width))
                                .p_2()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .rounded_md()
                                .cursor_pointer()
                                .border_1()
                                .border_color(self.color(if index == self.selected {
                                    0xa6c5ad
                                } else {
                                    0x344139
                                }))
                                .hover(|card| card.bg(self.color(0x2a372f)))
                                .child(
                                    div()
                                        .relative()
                                        .w_full()
                                        .h(px(thumb_height))
                                        .overflow_hidden()
                                        .bg(self.color(0x141a16))
                                        .rounded_sm()
                                        .when_some(session.cover.clone(), |preview, cover| {
                                            preview.child(
                                                img(cover)
                                                    .absolute()
                                                    .inset_0()
                                                    .w_full()
                                                    .h(px(thumb_height))
                                                    .object_fit(ObjectFit::Contain),
                                            )
                                        })
                                        .when(session.cover.is_none(), |preview| {
                                            preview
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_color(self.color(MUTED))
                                                .child(
                                                    if session.path.extension().is_some_and(|e| {
                                                        e.eq_ignore_ascii_case("docx")
                                                    }) {
                                                        "DOCX"
                                                    } else {
                                                        "PDF"
                                                    },
                                                )
                                        })
                                        .child(Self::bookmark(session.view.page + 1)),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .text_size(px(12.))
                                        .child(if session.pinned {
                                            format!("★ {name}")
                                        } else {
                                            name
                                        }),
                                )
                                .child(
                                    div()
                                        .text_color(self.color(MUTED))
                                        .text_size(px(10.))
                                        .child(format!(
                                            "{} {}",
                                            session.pages,
                                            if session
                                                .path
                                                .extension()
                                                .is_some_and(|e| e.eq_ignore_ascii_case("docx"))
                                            {
                                                "blocks"
                                            } else {
                                                "pages"
                                            }
                                        )),
                                )
                                .on_click(cx.listener(move |reader, _, _, cx| {
                                    reader.open_path(path.clone(), cx)
                                })),
                        );
                    }
                    panel = panel.child(cards);
                }
            }
            Some(Overlay::Open) => {
                panel = panel
                    .child(self.input_field("~/Documents/report.pdf", cx))
                    .when(self.completions.is_some(), |panel| {
                        panel.child(self.completion_choices(cx))
                    })
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_size(px(11.))
                            .text_color(self.color(MUTED))
                            .child(
                                div()
                                    .id("choose-file")
                                    .cursor_pointer()
                                    .child("choose file…")
                                    .on_click(
                                        cx.listener(|reader, _, _, cx| reader.choose_file(cx)),
                                    ),
                            )
                            .child(
                                div()
                                    .id("open-path")
                                    .cursor_pointer()
                                    .text_color(self.color(ACCENT))
                                    .child("open ↵")
                                    .on_click(cx.listener(|reader, _, _, cx| reader.execute(cx))),
                            ),
                    );
            }
            _ => {
                for (keys, action) in [
                    ("/   ctrl-f", "Search document; n/N next/previous"),
                    ("drag · y / ctrl-c", "Select and copy PDF text"),
                    ("o   :outline", "Document contents"),
                    ("alt-left / right", "Back / forward after links"),
                    ("h j k l", "Pan left / down / up / right"),
                    ("H / L", "Pan a viewport left / right"),
                    ("J / K", "Next / previous page"),
                    ("space / shift-space", "Scroll a viewport down / up"),
                    ("r / R", "Rotate clockwise / counterclockwise"),
                    ("ctrl + / −     + / −", "Zoom in / out"),
                    ("w / f", "Fit width / fit page"),
                    (":open [path] + tab", "Complete a file or folder"),
                    (":recent   ctrl-p", "Recent document thumbnails"),
                    ("ctrl-tab", "Previous document"),
                    (":darkmode-toggle", "Invert PDF page colors"),
                    (":42   home / end", "Go to page / first / last"),
                    (":quit   F11", "Quit / fullscreen"),
                ] {
                    panel = panel.child(
                        div()
                            .flex()
                            .gap_3()
                            .text_size(px(12.))
                            .child(div().w(px(175.)).text_color(self.color(ACCENT)).child(keys))
                            .child(action),
                    );
                }
            }
        }
        div()
            .absolute()
            .inset_0()
            .p_4()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x10171380))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|reader, _, _, cx| reader.dismiss(cx)),
            )
            .child(panel)
            .into_any_element()
    }
}

impl Render for Reader {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.word.document.is_some() {
            if let Some(active) = &mut self.active {
                active.view.page =
                    self.word
                        .list
                        .logical_scroll_top()
                        .item_ix
                        .min(self.pages.saturating_sub(1) as usize) as u32;
            }
        } else {
            self.sync_flow();
        }
        if self.startup_ready
            && let Some(path) = self.initial_path.take()
        {
            let reader = cx.weak_entity();
            // Tiling compositors can configure the actual size after the initial
            // window commit. Wait one frame instead of rasterizing both sizes.
            window.on_next_frame(move |window, cx| {
                let _ = reader.update(cx, |reader, cx| {
                    if reader.active.is_none() && reader.renders.pending().is_none() {
                        reader.raster_width = (f32::from(window.viewport_size().width)
                            * window.scale_factor())
                        .round()
                        .clamp(64., 4096.) as i32;
                        let message = std::mem::take(&mut reader.message);
                        reader.open_path(path, cx);
                        if !message.is_empty() {
                            reader.message = message;
                        }
                    }
                });
            });
        }
        self.save_position();
        if !self.retired_images.is_empty() {
            let retired = std::mem::take(&mut self.retired_images);
            // GPUI's renderer can still be using the preceding frame's texture.
            // Present the replacement first; the next frame callback runs after
            // that presentation has waited for the preceding GPU submission.
            window.on_next_frame(move |window, cx| {
                for image in retired {
                    cx.drop_image(image, Some(window));
                }
            });
        }
        self.viewport = size(
            window.viewport_size().width,
            (window.viewport_size().height - px(BUFFER_HEIGHT)).max(px(1.)),
        );
        let ratio = self.image_size.1 as f32 / self.image_size.0.max(1) as f32;
        let width = self.display_width();
        if self.renders.pending().is_none()
            && let Some(area) = self.tools.reveal.take()
        {
            let area = area
                .rotated(self.active.as_ref().map(|s| s.view.rotation).unwrap_or(0))
                .0;
            if self.flow.enabled {
                if let Some(active) = &self.active {
                    let mut ratio = self
                        .tools
                        .ratios
                        .get(active.view.page as usize)
                        .copied()
                        .unwrap_or(1.414);
                    if active.view.rotation % 2 == 1 {
                        ratio = 1. / ratio;
                    }
                    self.flow.list.scroll_to(ListOffset {
                        item_ix: active.view.page as usize,
                        offset_in_item: px((area[1] * width * ratio - 40.).max(0.)),
                    });
                }
            } else {
                self.scroll.set_offset(point(
                    px(-area[0] * width),
                    px(-(area[1] * width * ratio - 40.).max(0.)),
                ));
            }
        }
        if self.renders.pending().is_none()
            && let Some(scroll) = self.tools.restore_scroll.take()
        {
            let page = self.active.as_ref().map(|a| a.view.page).unwrap_or(0) as usize;
            if self.word.document.is_some() {
                self.word.list.scroll_to(ListOffset {
                    item_ix: page,
                    offset_in_item: -scroll.y,
                });
            } else if self.flow.enabled {
                self.flow.list.scroll_to(ListOffset {
                    item_ix: page,
                    offset_in_item: -scroll.y,
                });
            } else {
                self.scroll.set_offset(scroll);
            }
        }
        let mut raster = (width * window.scale_factor()).round().clamp(64., 4096.) as i32;
        if self.flow.enabled {
            let ratio = self
                .tools
                .ratios
                .iter()
                .copied()
                .map(|r| {
                    if self
                        .active
                        .as_ref()
                        .is_some_and(|a| a.view.rotation % 2 == 1)
                    {
                        1. / r
                    } else {
                        r
                    }
                })
                .fold(1.414_f32, f32::max);
            raster = raster.min(
                (self.flow.budget as f32 / (4. * ratio * 3.))
                    .sqrt()
                    .max(64.) as i32,
            );
        }
        if self.word.document.is_none() && self.flow.enabled && self.flow.width != raster {
            self.clear_flow();
            self.flow.width = raster;
            self.flow.list.reset(self.pages as usize);
            if let Some(active) = &self.active {
                self.flow.list.scroll_to(ListOffset {
                    item_ix: active.view.page as usize,
                    offset_in_item: px(0.),
                });
            }
        }
        if self.word.document.is_none() && !self.flow.enabled && raster != self.raster_width {
            self.raster_width = raster;
            let target = self
                .renders
                .pending()
                .map(|r| (r.path.clone(), r.view))
                .or_else(|| self.active.as_ref().map(|s| (s.path.clone(), s.view)));
            if let Some((path, view)) = target {
                self.submit(path, view, cx);
            }
        }
        if let Some(active) = &self.active
            && self.window_title.as_ref() != Some(&active.path)
        {
            self.window_title = Some(active.path.clone());
            window.set_window_title(
                &active
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy(),
            );
        }
        let mut document = div()
            .id("document")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_scroll()
            .track_scroll(&self.scroll)
            .on_scroll_wheel(cx.listener(|_, _, _, cx| cx.notify()))
            .bg(self.color(BG));
        if self.word.document.is_some() {
            document = div()
                .id("document")
                .flex_1()
                .min_h_0()
                .w_full()
                .bg(self.color(BG))
                .on_scroll_wheel(cx.listener(|_, _, _, cx| cx.notify()))
                .child(self.word_view(cx));
        } else if self.flow.enabled && self.active.is_some() {
            document = div()
                .id("document")
                .flex_1()
                .min_h_0()
                .w_full()
                .bg(self.color(BG))
                .on_scroll_wheel(cx.listener(|_, _, _, cx| cx.notify()))
                .child(self.flow_view(cx));
        } else if let Some(image) = &self.image {
            document = document.child(
                div()
                    .w(px(width.max(f32::from(self.viewport.width))))
                    .pb(px(BUFFER_HEIGHT))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .relative()
                            .w(px(width))
                            .h(px(width * ratio))
                            .flex_shrink_0()
                            .child(img(image.clone()).size_full())
                            .child(self.page_layer(cx))
                            .on_mouse_down(MouseButton::Left, cx.listener(Self::document_down))
                            .on_mouse_move(cx.listener(Self::document_move))
                            .on_mouse_up(MouseButton::Left, cx.listener(Self::document_up)),
                    ),
            );
        } else {
            document = document.child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .items_center()
                    .child(
                        div()
                            .id("empty-open")
                            .cursor_pointer()
                            .text_size(px(12.))
                            .text_color(self.color(MUTED))
                            .child("Open document")
                            .on_click(
                                cx.listener(|reader, _, _, cx| reader.begin(Entry::Open, cx)),
                            ),
                    ),
            );
        }
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(self.color(BG))
            .text_color(self.color(TEXT))
            .text_size(px(13.))
            .font_family("sans-serif")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|reader, _, window, _| window.focus(&reader.focus)),
            )
            .child(document)
            .child(self.status(cx))
            .when(self.overlay.is_some(), |root| root.child(self.popover(cx)))
            .when(
                self.entry == Some(Entry::Command) && self.completions.is_some(),
                |root| {
                    let left = 8.;
                    root.child(
                        div()
                            .absolute()
                            .left(px(left))
                            .bottom(px(28.))
                            .w(px(
                                (f32::from(self.viewport.width) - left - 8.).clamp(40., 520.)
                            ))
                            .child(self.completion_choices(cx)),
                    )
                },
            )
    }
}
