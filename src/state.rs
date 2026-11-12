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
}

pub enum Event {
    Ready(Result<Vec<Reading>>),
    Covers(Vec<(PathBuf, image::RgbaImage)>),
    Failed(String),
}

enum Command {
    Activate(Reading, Option<image::RgbaImage>),
    Position(Reading),
    Covers(Vec<PathBuf>),
    Flush(flume::Sender<Result<(), String>>),
    Stop,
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
                    let _ = events.send(Event::Ready(Ok(Vec::new())));
                    while let Ok(command) = requests.recv() {
                        match command {
                            Command::Flush(reply) => {
                                let _ = reply.send(Ok(()));
                            }
                            Command::Stop => break,
                            _ => {}
                        }
                    }
                    return;
                }
                let mut store = paths().and_then(|(db, cache)| Store::open(&db, cache));
                let loaded = match &store {
                    Ok(store) => store.load(),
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
            version <= 1,
            "History schema {version} is newer than this reader"
        );
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA cache_size=-128;
            CREATE TABLE IF NOT EXISTS clock (id INTEGER PRIMARY KEY CHECK(id=1), value INTEGER NOT NULL);
            INSERT OR IGNORE INTO clock VALUES(1,0);
            CREATE TABLE IF NOT EXISTS documents (
                id INTEGER PRIMARY KEY AUTOINCREMENT, path BLOB NOT NULL UNIQUE, sequence INTEGER NOT NULL,
                page INTEGER NOT NULL, pages INTEGER NOT NULL, rotation INTEGER NOT NULL,
                dark INTEGER NOT NULL, fit INTEGER NOT NULL, zoom REAL NOT NULL,
                x REAL NOT NULL, y REAL NOT NULL);
            PRAGMA user_version=1;")?;
        Ok(Self {
            db,
            cache,
            owned: HashMap::new(),
        })
    }

    fn load(&self) -> Result<Vec<Reading>> {
        let mut query = self.db.prepare(
            "SELECT path,page,pages,rotation,dark,fit,zoom,x,y
            FROM documents ORDER BY sequence DESC LIMIT 100",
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
            let mut query = transaction
                .prepare("SELECT id FROM documents ORDER BY sequence DESC LIMIT -1 OFFSET 100")?;
            query
                .query_map([], |row| row.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        transaction.execute("DELETE FROM documents WHERE id NOT IN (SELECT id FROM documents ORDER BY sequence DESC LIMIT 100)", [])?;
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
