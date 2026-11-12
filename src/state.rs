//! SQLite and disposable cover files belong to one background worker.
use crate::controls::{Fit, View};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    collections::HashMap,
    ffi::OsString,
    fs,
    io::Read,
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::DirBuilderExt,
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const LIMIT: usize = 100;
const DEBOUNCE: Duration = Duration::from_millis(250);
const MAX_DELAY: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub path: PathBuf,
    pub view: View,
    pub scroll: [f32; 2],
    pub pages: u32,
    pub pinned: bool,
}

#[derive(Clone, Debug)]
pub struct Annotation {
    pub id: i64,
    pub page: u32,
    pub quote: String,
    pub note: String,
    pub areas: Vec<[f32; 4]>,
}
impl Annotation {
    fn validate(&self) -> Result<()> {
        anyhow::ensure!(
            self.quote.len() <= 65536 && self.note.len() <= 16384 && self.areas.len() <= 20_000,
            "Annotation is too large"
        );
        anyhow::ensure!(
            self.areas
                .iter()
                .flatten()
                .all(|n| n.is_finite() && n.abs() < 16.),
            "Invalid annotation coordinates"
        );
        Ok(())
    }
}
pub enum Mutation {
    Pin(PathBuf, bool),
    Forget(PathBuf),
    Clear,
    Relocate(PathBuf, PathBuf),
}
pub enum MarkEdit {
    Load,
    Add(Annotation),
    Note(i64, String),
    Delete(i64),
}

pub enum Event {
    Ready(Result<(Vec<Reading>, Option<PathBuf>)>),
    Covers(Vec<(PathBuf, image::RgbaImage)>),
    Failed(String),
    History(Vec<Reading>),
    Marks(PathBuf, Result<Vec<Annotation>>),
}

enum Command {
    Activate(Reading, Option<image::RgbaImage>),
    Position(Reading),
    Covers(Vec<PathBuf>),
    Flush(flume::Sender<Result<(), String>>),
    Stop,
    Manage(Mutation),
    Marks(PathBuf, MarkEdit),
}

pub struct Worker(flume::Sender<Command>);

impl Worker {
    pub fn new(enabled: bool) -> (Self, flume::Receiver<Event>) {
        let (send, requests) = flume::unbounded();
        let (events, receive) = flume::unbounded();
        std::thread::Builder::new()
            .name("tv-state".into())
            .spawn(move || {
                if !enabled {
                    let _ = events.send(Event::Ready(Ok((Vec::new(), None))));
                    let mut annotations: HashMap<PathBuf, Vec<Annotation>> = HashMap::new();
                    let mut id = 0;
                    while let Ok(command) = requests.recv() {
                        match command {
                            Command::Flush(reply) => {
                                let _ = reply.send(Ok(()));
                            }
                            Command::Stop => break,
                            Command::Marks(path, edit) => {
                                let marks = annotations.entry(path.clone()).or_default();
                                match edit {
                                    MarkEdit::Load => {}
                                    MarkEdit::Add(mut mark) => {
                                        if let Err(error) = mark.validate() {
                                            let _ = events.send(Event::Marks(path, Err(error)));
                                            continue;
                                        }
                                        let bytes = |m: &Annotation| {
                                            m.quote.len()
                                                + m.note.len()
                                                + m.areas.len() * std::mem::size_of::<[f32; 4]>()
                                        };
                                        if marks.len() >= 10_000
                                            || marks.iter().map(bytes).sum::<usize>() + bytes(&mark)
                                                > 16 * 1024 * 1024
                                        {
                                            let _ = events.send(Event::Marks(
                                                path,
                                                Err(anyhow::anyhow!("Annotation budget exceeded")),
                                            ));
                                            continue;
                                        }
                                        id += 1;
                                        mark.id = id;
                                        marks.push(mark)
                                    }
                                    MarkEdit::Note(id, note) => {
                                        if note.len() > 16384 {
                                            let _ = events.send(Event::Marks(
                                                path,
                                                Err(anyhow::anyhow!("Note is too long")),
                                            ));
                                            continue;
                                        }
                                        if let Some(mark) = marks.iter_mut().find(|m| m.id == id) {
                                            mark.note = note;
                                        }
                                    }
                                    MarkEdit::Delete(id) => marks.retain(|m| m.id != id),
                                }
                                let _ = events.send(Event::Marks(path, Ok(marks.clone())));
                            }
                            Command::Manage(_) => {
                                let _ = events.send(Event::Failed(
                                    "History is disabled for this launch".into(),
                                ));
                            }
                            _ => {}
                        }
                    }
                    return;
                }
                let mut store = paths().and_then(|(db, cache)| Store::open(&db, cache));
                let loaded = match &store {
                    Ok(store) => store
                        .load()
                        .and_then(|records| Ok((records, store.resume()?))),
                    Err(error) => Err(anyhow::anyhow!("{error:#}")),
                };
                let _ = events.send(Event::Ready(loaded));
                let mut pending: Option<Reading> = None;
                let mut first_dirty = Instant::now();
                let mut deadline = Instant::now() + MAX_DELAY;
                loop {
                    let command = if pending.is_some() {
                        requests.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    } else {
                        requests
                            .recv()
                            .map_err(|_| flume::RecvTimeoutError::Disconnected)
                    };
                    let outcome = match command {
                        Ok(Command::Manage(action)) => flush_pending(&mut store, &mut pending)
                            .and_then(|_| {
                                let store = store.as_mut().map_err(|e| anyhow::anyhow!("{e:#}"))?;
                                store.manage(action)?;
                                let _ = events.send(Event::History(store.load()?));
                                Ok(())
                            }),
                        Ok(Command::Marks(path, edit)) => {
                            let result = store
                                .as_mut()
                                .map_err(|e| anyhow::anyhow!("{e:#}"))
                                .and_then(|store| store.marks(&path, edit));
                            let _ = events.send(Event::Marks(path, result));
                            Ok(())
                        }
                        Ok(Command::Activate(record, cover)) => {
                            flush_pending(&mut store, &mut pending).and_then(|_| {
                                store
                                    .as_mut()
                                    .map_err(|e| anyhow::anyhow!("{e:#}"))?
                                    .activate(&record, cover.as_ref())
                            })
                        }
                        Ok(Command::Position(record)) => {
                            if pending.is_none() {
                                first_dirty = Instant::now();
                            }
                            pending = Some(record);
                            deadline = (Instant::now() + DEBOUNCE).min(first_dirty + MAX_DELAY);
                            Ok(())
                        }
                        Ok(Command::Covers(paths)) => {
                            if let Ok(store) = &store {
                                let covers = paths
                                    .into_iter()
                                    .filter_map(|path| {
                                        store.cover(&path).ok().flatten().map(|cover| (path, cover))
                                    })
                                    .collect();
                                let _ = events.send(Event::Covers(covers));
                            }
                            Ok(())
                        }
                        Ok(Command::Flush(reply)) => {
                            let result = flush_pending(&mut store, &mut pending)
                                .map_err(|error| format!("{error:#}"));
                            let _ = reply.send(result);
                            Ok(())
                        }
                        Err(flume::RecvTimeoutError::Timeout) => {
                            flush_pending(&mut store, &mut pending)
                        }
                        Ok(Command::Stop) | Err(flume::RecvTimeoutError::Disconnected) => {
                            if let Err(error) = flush_pending(&mut store, &mut pending) {
                                eprintln!("tv: cannot save reading position: {error:#}");
                            }
                            break;
                        }
                    };
                    if let Err(error) = outcome
                        && store.is_ok()
                    {
                        let _ =
                            events.send(Event::Failed(format!("Cannot save history: {error:#}")));
                    }
                }
            })
            .expect("could not start history worker");
        (Self(send), receive)
    }

    pub fn activate(&self, record: Reading, cover: Option<image::RgbaImage>) {
        let _ = self.0.send(Command::Activate(record, cover));
    }
    pub fn position(&self, record: Reading) {
        let _ = self.0.send(Command::Position(record));
    }
    pub fn covers(&self, paths: Vec<PathBuf>) {
        let _ = self.0.send(Command::Covers(paths));
    }
    pub fn flush(&self) -> flume::Receiver<Result<(), String>> {
        let (send, receive) = flume::bounded(1);
        let _ = self.0.send(Command::Flush(send));
        receive
    }
    pub fn manage(&self, action: Mutation) {
        let _ = self.0.send(Command::Manage(action));
    }
    pub fn marks(&self, path: PathBuf, edit: MarkEdit) {
        let _ = self.0.send(Command::Marks(path, edit));
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.send(Command::Stop);
    }
}

fn flush_pending(store: &mut Result<Store>, pending: &mut Option<Reading>) -> Result<()> {
    if let Some(record) = pending.take() {
        store
            .as_mut()
            .map_err(|e| anyhow::anyhow!("{e:#}"))?
            .position(&record)?;
    }
    Ok(())
}

fn xdg_path(value: Option<OsString>, home: Option<&Path>, fallback: &str) -> Result<PathBuf> {
    value
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            home.filter(|path| path.is_absolute())
                .map(|home| home.join(fallback))
        })
        .context("No absolute XDG directory or HOME available")
}

fn paths() -> Result<(PathBuf, PathBuf)> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let state = xdg_path(
        std::env::var_os("XDG_STATE_HOME"),
        home.as_deref(),
        ".local/state",
    )?;
    let cache = xdg_path(
        std::env::var_os("XDG_CACHE_HOME"),
        home.as_deref(),
        ".cache",
    )?;
    Ok((
        state.join("thing-viewer/state.sqlite3"),
        cache.join("thing-viewer/covers"),
    ))
}

struct Store {
    db: Connection,
    cache: PathBuf,
    // A background instance may only update positions for its own last activation.
    // Opening the file in another instance supersedes that ownership.
    owned: HashMap<PathBuf, i64>,
}

impl Store {
    fn open(path: &Path, cache: PathBuf) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)?;
        }
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_millis(250))?;
        let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        anyhow::ensure!(
            version <= 2,
            "History schema {version} is newer than this reader"
        );
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA cache_size=-128;")?;
        let transaction = db.unchecked_transaction()?;
        let version: u32 =
            transaction.pragma_query_value(None, "user_version", |row| row.get(0))?;
        anyhow::ensure!(version <= 2, "History schema is newer than this reader");
        transaction.execute_batch("CREATE TABLE IF NOT EXISTS clock (id INTEGER PRIMARY KEY CHECK(id=1), value INTEGER NOT NULL);
            INSERT OR IGNORE INTO clock VALUES(1,0);
            CREATE TABLE IF NOT EXISTS documents (
                id INTEGER PRIMARY KEY AUTOINCREMENT, path BLOB NOT NULL UNIQUE, sequence INTEGER NOT NULL,
                page INTEGER NOT NULL, pages INTEGER NOT NULL, rotation INTEGER NOT NULL,
                dark INTEGER NOT NULL, fit INTEGER NOT NULL, zoom REAL NOT NULL,
                x REAL NOT NULL, y REAL NOT NULL, pinned INTEGER NOT NULL DEFAULT 0);")?;
        transaction.execute("UPDATE clock SET value=MAX(value,(SELECT COALESCE(MAX(sequence),0) FROM documents)) WHERE id=1",[])?;
        if version == 1 {
            transaction.execute_batch(
                "ALTER TABLE documents ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;",
            )?;
        }
        transaction.execute_batch("CREATE TABLE IF NOT EXISTS annotations (
            id INTEGER PRIMARY KEY AUTOINCREMENT,path BLOB NOT NULL,page INTEGER NOT NULL,
            quote TEXT NOT NULL,note TEXT NOT NULL,areas TEXT NOT NULL);
            CREATE INDEX IF NOT EXISTS annotations_path ON annotations(path); PRAGMA user_version=2;")?;
        transaction.commit()?;
        Ok(Self {
            db,
            cache,
            owned: HashMap::new(),
        })
    }

    fn load(&self) -> Result<Vec<Reading>> {
        let mut query = self.db.prepare(
            "SELECT path,page,pages,rotation,dark,fit,zoom,x,y,pinned
            FROM documents ORDER BY pinned DESC,sequence DESC LIMIT 100",
        )?;
        let rows = query.query_map([], |row| {
            let zoom: f32 = row.get(6)?;
            let fit = match row.get::<_, u8>(5)? {
                1 => Fit::Page,
                2 if zoom.is_finite() => Fit::Zoom(zoom.clamp(0.25, 4.)),
                _ => Fit::Width,
            };
            Ok(Reading {
                path: PathBuf::from(OsString::from_vec(row.get(0)?)),
                view: View {
                    page: row.get(1)?,
                    rotation: row.get::<_, u8>(3)? % 4,
                    dark: row.get(4)?,
                    fit,
                },
                pages: row.get(2)?,
                pinned: row.get(9)?,
                scroll: [row.get(7)?, row.get(8)?].map(|v: f32| if v.is_finite() { v } else { 0. }),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn activate(&mut self, record: &Reading, cover: Option<&image::RgbaImage>) -> Result<()> {
        let (fit, zoom) = fit_values(record.view.fit);
        let transaction = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let sequence: i64 = transaction.query_row(
            "UPDATE clock SET value=value+1 WHERE id=1 RETURNING value",
            [],
            |row| row.get(0),
        )?;
        let id: i64 = transaction.query_row("INSERT INTO documents
            (path,sequence,page,pages,rotation,dark,fit,zoom,x,y) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
            ON CONFLICT(path) DO UPDATE SET sequence=excluded.sequence, page=excluded.page,
                pages=excluded.pages, rotation=excluded.rotation, dark=excluded.dark,
                fit=excluded.fit, zoom=excluded.zoom, x=excluded.x, y=excluded.y RETURNING id",
            params![record.path.as_os_str().as_bytes(),sequence,record.view.page,record.pages,
                record.view.rotation,record.view.dark,fit,zoom,record.scroll[0],record.scroll[1]], |row| row.get(0))?;
        let evicted = {
            let mut query = transaction.prepare(
                "SELECT id FROM documents ORDER BY pinned DESC,sequence DESC LIMIT -1 OFFSET 100",
            )?;
            query
                .query_map([], |row| row.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        transaction.execute("DELETE FROM documents WHERE id NOT IN (SELECT id FROM documents ORDER BY pinned DESC,sequence DESC LIMIT 100)", [])?;
        transaction.commit()?;
        self.owned.insert(record.path.clone(), sequence);
        if self.owned.len() > LIMIT {
            let live = self.load()?;
            self.owned
                .retain(|path, _| live.iter().any(|record| &record.path == path));
        }
        for id in evicted {
            let _ = fs::remove_file(self.cover_path(id));
        }
        if let Some(cover) = cover {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.cache)?;
            let mut bytes = Vec::with_capacity(8 + cover.as_raw().len());
            bytes.extend_from_slice(&cover.width().to_le_bytes());
            bytes.extend_from_slice(&cover.height().to_le_bytes());
            bytes.extend_from_slice(cover.as_raw());
            let temp = self.cache.join(format!("{id}-{}.tmp", std::process::id()));
            fs::write(&temp, bytes)?;
            fs::rename(temp, self.cover_path(id))?;
        }
        Ok(())
    }

    fn position(&self, record: &Reading) -> Result<()> {
        if let Some(sequence) = self.owned.get(&record.path) {
            let (fit, zoom) = fit_values(record.view.fit);
            self.db.execute(
                "UPDATE documents SET page=?1,pages=?2,rotation=?3,dark=?4,fit=?5,zoom=?6,x=?7,y=?8
                WHERE path=?9 AND sequence=?10",
                params![
                    record.view.page,
                    record.pages,
                    record.view.rotation,
                    record.view.dark,
                    fit,
                    zoom,
                    record.scroll[0],
                    record.scroll[1],
                    record.path.as_os_str().as_bytes(),
                    sequence
                ],
            )?;
        }
        Ok(())
    }

    fn resume(&self) -> Result<Option<PathBuf>> {
        let path: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT path FROM documents ORDER BY sequence DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(path.map(|p| PathBuf::from(OsString::from_vec(p))))
    }
    fn manage(&mut self, action: Mutation) -> Result<()> {
        match action {
            Mutation::Pin(path, pinned) => {
                if pinned {
                    let count: i64 = self.db.query_row(
                        "SELECT COUNT(*) FROM documents WHERE pinned=1",
                        [],
                        |r| r.get(0),
                    )?;
                    anyhow::ensure!(count < 99, "At most 99 documents can be pinned");
                }
                anyhow::ensure!(
                    self.db.execute(
                        "UPDATE documents SET pinned=?1 WHERE path=?2",
                        params![pinned, path.as_os_str().as_bytes()]
                    )? > 0,
                    "Document not in history"
                );
            }
            Mutation::Forget(path) => {
                let id: Option<i64> = self
                    .db
                    .query_row(
                        "SELECT id FROM documents WHERE path=?1",
                        [path.as_os_str().as_bytes()],
                        |r| r.get(0),
                    )
                    .optional()?;
                self.db.execute(
                    "DELETE FROM documents WHERE path=?1",
                    [path.as_os_str().as_bytes()],
                )?;
                self.owned.remove(&path);
                if let Some(id) = id {
                    let _ = fs::remove_file(self.cover_path(id));
                }
            }
            Mutation::Clear => {
                self.db.execute("DELETE FROM documents", [])?;
                self.owned.clear();
                if let Ok(files) = fs::read_dir(&self.cache) {
                    for file in files.flatten() {
                        if file.path().extension().is_some_and(|e| e == "bgra") {
                            let _ = fs::remove_file(file.path());
                        }
                    }
                }
            }
            Mutation::Relocate(old, new) => {
                anyhow::ensure!(
                    new.is_absolute() && new.is_file(),
                    "Replacement file does not exist"
                );
                anyhow::ensure!(
                    old.extension().map(|e| e.to_ascii_lowercase())
                        == new.extension().map(|e| e.to_ascii_lowercase()),
                    "Replacement must have the same document type"
                );
                let transaction = self.db.transaction()?;
                anyhow::ensure!(
                    transaction.execute(
                        "UPDATE documents SET path=?1 WHERE path=?2",
                        params![new.as_os_str().as_bytes(), old.as_os_str().as_bytes()]
                    )? > 0,
                    "Old path not in history"
                );
                transaction.execute(
                    "UPDATE annotations SET path=?1 WHERE path=?2",
                    params![new.as_os_str().as_bytes(), old.as_os_str().as_bytes()],
                )?;
                transaction.commit()?;
                if let Some(owner) = self.owned.remove(&old) {
                    self.owned.insert(new, owner);
                }
            }
        }
        Ok(())
    }
    fn marks(&mut self, path: &Path, edit: MarkEdit) -> Result<Vec<Annotation>> {
        let key = path.as_os_str().as_bytes();
        match edit {
            MarkEdit::Load => {}
            MarkEdit::Add(mark) => {
                mark.validate()?;
                let areas = serde_json::to_string(&mark.areas)?;
                let (count,bytes):(i64,i64)=self.db.query_row("SELECT COUNT(*),COALESCE(SUM(LENGTH(CAST(quote AS BLOB))+LENGTH(CAST(note AS BLOB))+LENGTH(CAST(areas AS BLOB))),0) FROM annotations WHERE path=?1",[key],|r|Ok((r.get(0)?,r.get(1)?)))?;
                anyhow::ensure!(
                    count < 10_000
                        && bytes as usize + areas.len() + mark.quote.len() + mark.note.len()
                            <= 16 * 1024 * 1024,
                    "Annotation budget exceeded (16 MiB per document)"
                );
                self.db.execute(
                    "INSERT INTO annotations(path,page,quote,note,areas) VALUES(?1,?2,?3,?4,?5)",
                    params![key, mark.page, mark.quote, mark.note, areas],
                )?;
            }
            MarkEdit::Note(id, note) => {
                anyhow::ensure!(note.len() <= 16384, "Note is too long");
                self.db.execute(
                    "UPDATE annotations SET note=?1 WHERE id=?2 AND path=?3",
                    params![note, id, key],
                )?;
            }
            MarkEdit::Delete(id) => {
                self.db.execute(
                    "DELETE FROM annotations WHERE id=?1 AND path=?2",
                    params![id, key],
                )?;
            }
        }
        let mut query=self.db.prepare("SELECT id,page,quote,note,areas FROM annotations WHERE path=?1 ORDER BY page,id LIMIT 10000")?;
        let rows = query.query_map([key], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, u32>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?;
        rows.map(|row| {
            let (id, page, quote, note, areas) = row?;
            Ok(Annotation {
                id,
                page,
                quote,
                note,
                areas: serde_json::from_str(&areas)?,
            })
        })
        .collect()
    }

    fn cover_path(&self, id: i64) -> PathBuf {
        self.cache.join(format!("{id}.bgra"))
    }

    fn cover(&self, path: &Path) -> Result<Option<image::RgbaImage>> {
        let id: Option<i64> = self
            .db
            .query_row(
                "SELECT id FROM documents WHERE path=?1",
                [path.as_os_str().as_bytes()],
                |row| row.get(0),
            )
            .optional()?;
        let Some(id) = id else { return Ok(None) };
        let mut file = match fs::File::open(self.cover_path(id)) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let mut header = [0; 8];
        file.read_exact(&mut header)?;
        let width = u32::from_le_bytes(header[..4].try_into()?);
        let height = u32::from_le_bytes(header[4..].try_into()?);
        anyhow::ensure!(
            (1..=180).contains(&width) && (1..=180).contains(&height),
            "Invalid cover dimensions"
        );
        let mut pixels = vec![0; width as usize * height as usize * 4];
        file.read_exact(&mut pixels)?;
        anyhow::ensure!(file.read(&mut [0])? == 0, "Invalid cover pixels");
        Ok(image::RgbaImage::from_raw(width, height, pixels))
    }
}

fn fit_values(fit: Fit) -> (u8, f32) {
    match fit {
        Fit::Width => (0, 1.),
        Fit::Page => (1, 1.),
        Fit::Zoom(scale) => (2, scale),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(name: &str, page: u32) -> Reading {
        Reading {
            path: PathBuf::from(name),
            view: View {
                page,
                fit: Fit::Zoom(1.5),
                rotation: 3,
                dark: true,
            },
            scroll: [-13., -250.],
            pages: 80,
            pinned: false,
        }
    }

    #[test]
    fn restart_restores_order_positions_native_paths_and_cached_covers() -> Result<()> {
        let root = std::env::temp_dir().join(format!("tv-state-roundtrip-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let db = root.join("state/state.sqlite3");
        let cache = root.join("cache");
        let mut a = record("/tmp/one.pdf", 5);
        a.path = PathBuf::from(OsString::from_vec(b"/tmp/non-utf8-\xff.pdf".to_vec()));
        let b = record("/tmp/two.pdf", 9);
        let cover = image::RgbaImage::from_pixel(120, 180, image::Rgba([11, 22, 33, 255]));
        {
            let mut store = Store::open(&db, cache.clone())?;
            store.activate(&a, Some(&cover))?;
            store.activate(&b, None)?;
            a.view.page = 7;
            store.position(&a)?;
        }
        let store = Store::open(&db, cache)?;
        assert_eq!(store.load()?, vec![b, a.clone()]);
        assert_eq!(store.cover(&a.path)?.unwrap(), cover);
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn an_older_instance_cannot_overwrite_a_newer_reading_position() -> Result<()> {
        let root = std::env::temp_dir().join(format!("tv-state-ownership-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mut old = Store::open(&root.join("state.sqlite3"), root.join("cache"))?;
        let mut newer = Store::open(&root.join("state.sqlite3"), root.join("cache"))?;
        let mut a = record("/tmp/one.pdf", 5);
        old.activate(&a, None)?;
        a.view.page = 20;
        newer.activate(&a, None)?;
        let mut stale = a.clone();
        stale.view.page = 6;
        old.position(&stale)?;
        assert_eq!(newer.load()?, vec![a]);
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn xdg_fallbacks_ignore_relative_or_empty_values() -> Result<()> {
        assert_eq!(
            xdg_path(
                Some("/custom".into()),
                Some(Path::new("/home/a")),
                ".local/state"
            )?,
            Path::new("/custom")
        );
        for value in ["", "relative"] {
            assert_eq!(
                xdg_path(
                    Some(value.into()),
                    Some(Path::new("/home/a")),
                    ".local/state"
                )?,
                Path::new("/home/a/.local/state")
            );
        }
        Ok(())
    }

    #[test]
    fn pins_preserve_resume_and_annotations_follow_relocation() -> Result<()> {
        let root = std::env::temp_dir().join(format!("tv-library-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root)?;
        let a = root.join("a.pdf");
        let b = root.join("b.pdf");
        let moved = root.join("moved.pdf");
        fs::write(&moved, b"")?;
        let mut store = Store::open(&root.join("state.sqlite3"), root.join("cache"))?;
        let mut first = record("", 3);
        first.path = a.clone();
        let mut second = record("", 8);
        second.path = b.clone();
        store.activate(&first, None)?;
        store.activate(&second, None)?;
        store.manage(Mutation::Pin(a.clone(), true))?;
        assert!(store.load()?[0].pinned);
        assert_eq!(store.resume()?, Some(b));
        let marks = store.marks(
            &a,
            MarkEdit::Add(Annotation {
                id: 0,
                page: 3,
                quote: "quoted text".into(),
                note: "first".into(),
                areas: vec![[0.1, 0.2, 0.3, 0.4]],
            }),
        )?;
        let id = marks[0].id;
        store.marks(&a, MarkEdit::Note(id, "updated".into()))?;
        store.manage(Mutation::Relocate(a.clone(), moved.clone()))?;
        assert!(store.marks(&a, MarkEdit::Load)?.is_empty());
        assert_eq!(store.marks(&moved, MarkEdit::Load)?[0].note, "updated");
        store.manage(Mutation::Forget(moved.clone()))?;
        assert_eq!(
            store.marks(&moved, MarkEdit::Load)?.len(),
            1,
            "forgetting recents must preserve deliberate notes"
        );
        store.marks(&moved, MarkEdit::Delete(id))?;
        assert!(store.marks(&moved, MarkEdit::Load)?.is_empty());
        store.manage(Mutation::Clear)?;
        assert!(store.load()?.is_empty());
        drop(store);
        fs::remove_dir_all(root)?;
        Ok(())
    }
    #[test]
    fn schema_one_migrates_without_losing_positions() -> Result<()> {
        let root = std::env::temp_dir().join(format!("tv-migration-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root)?;
        let path = root.join("state.sqlite3");
        let db = Connection::open(&path)?;
        db.execute_batch("CREATE TABLE documents (id INTEGER PRIMARY KEY,path BLOB UNIQUE,sequence INTEGER,page INTEGER,pages INTEGER,rotation INTEGER,dark INTEGER,fit INTEGER,zoom REAL,x REAL,y REAL); PRAGMA user_version=1;")?;
        db.execute(
            "INSERT INTO documents VALUES(1,?1,1,7,80,0,0,0,1,0,-30)",
            [b"/tmp/kept.pdf".as_slice()],
        )?;
        drop(db);
        let store = Store::open(&path, root.join("cache"))?;
        let records = store.load()?;
        assert_eq!(records[0].view.page, 7);
        assert!(!records[0].pinned);
        drop(store);
        fs::remove_dir_all(root)?;
        Ok(())
    }
    #[test]
    fn private_worker_keeps_annotations_in_memory_without_history() -> Result<()> {
        let (worker, events) = Worker::new(false);
        assert!(
            matches!(events.recv_timeout(Duration::from_secs(2))?,Event::Ready(Ok((records,None))) if records.is_empty())
        );
        let path = PathBuf::from("/tmp/private.pdf");
        worker.marks(
            path.clone(),
            MarkEdit::Add(Annotation {
                id: 0,
                page: 0,
                quote: "temporary".into(),
                note: String::new(),
                areas: Vec::new(),
            }),
        );
        assert!(
            matches!(events.recv_timeout(Duration::from_secs(2))?,Event::Marks(_,Ok(marks)) if marks.len()==1)
        );
        let flush = worker.flush();
        assert!(flush.recv_timeout(Duration::from_secs(2))?.is_ok());
        Ok(())
    }

    #[test]
    fn history_and_cover_files_are_bounded_and_bad_covers_are_rejected() -> Result<()> {
        let root = std::env::temp_dir().join(format!("tv-state-bounds-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let cache = root.join("cache");
        let mut store = Store::open(&root.join("state.sqlite3"), cache.clone())?;
        let cover = image::RgbaImage::new(2, 2);
        for i in 0..105 {
            store.activate(&record(&format!("/tmp/{i}.pdf"), 0), Some(&cover))?;
        }
        assert_eq!(store.load()?.len(), LIMIT);
        assert_eq!(fs::read_dir(&cache)?.count(), LIMIT);
        assert!(store.cover(Path::new("/tmp/0.pdf"))?.is_none());
        let last_id: i64 = store.db.query_row(
            "SELECT id FROM documents ORDER BY sequence DESC LIMIT 1",
            [],
            |row| row.get(0),
        )?;
        fs::write(store.cover_path(last_id), [255; 8])?;
        assert!(store.cover(Path::new("/tmp/104.pdf")).is_err());
        fs::remove_dir_all(root)?;
        Ok(())
    }

    #[test]
    fn future_or_damaged_databases_are_preserved() -> Result<()> {
        let root = std::env::temp_dir().join(format!("tv-state-damaged-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root)?;
        let path = root.join("state.sqlite3");
        fs::write(&path, b"not a database")?;
        assert!(Store::open(&path, root.join("cache")).is_err());
        assert_eq!(fs::read(&path)?, b"not a database");
        fs::remove_file(&path)?;
        Connection::open(&path)?.pragma_update(None, "user_version", 99)?;
        assert!(Store::open(&path, root.join("cache")).is_err());
        assert_eq!(
            Connection::open(&path)?
                .pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))?,
            99
        );
        fs::remove_dir_all(root)?;
        Ok(())
    }
}
