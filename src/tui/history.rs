//! Session-local recall and optional private persistence of query strings.
use crate::{formatting::terminal_text, python::python_strip, titles::casefold};
use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::{self, Write},
    mem,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

const LIMIT: usize = 200;
const MAX_HISTORY_BYTES: u64 = 1024 * 1024;
pub const LOAD_WARNING: &str = "Query history could not be loaded; starting empty.";
pub const SAVE_WARNING: &str = "Query history could not be saved.";
pub const FLUSH_WARNING: &str = "warning: query history may not have been saved";

#[derive(Default)]
pub struct QueryHistory {
    entries: Vec<String>,
    cursor: Option<usize>,
    draft: String,
}

impl QueryHistory {
    pub fn entries(&self) -> &[String] {
        &self.entries
    }
    pub fn reset_cursor(&mut self) {
        self.cursor = None;
    }
    pub fn remember(&mut self, query: &str) {
        let query = terminal_text(query);
        if query.is_empty() {
            return;
        }
        self.entries.retain(|entry| *entry != query);
        if self.entries.len() == LIMIT {
            self.entries.remove(0);
        }
        self.entries.push(query);
        self.reset_cursor();
    }
    /// Up walks older matches; Down past the newest restores the untrimmed draft.
    pub fn recall(&mut self, older: bool, typed: &str) -> Option<&str> {
        if self.cursor.is_none() {
            if !older {
                return None;
            }
            self.draft = typed.to_owned();
        }
        let prefix = casefold(python_strip(&self.draft));
        let matches = |index: &usize| casefold(&self.entries[*index]).starts_with(&prefix);
        let found = if older {
            (0..self.cursor.unwrap_or(self.entries.len()))
                .rev()
                .find(matches)
        } else {
            (self.cursor? + 1..self.entries.len()).find(matches)
        };
        if let Some(i) = found {
            self.cursor = Some(i);
            Some(&self.entries[i])
        } else if older {
            None
        } else {
            self.cursor = None;
            Some(&self.draft)
        }
    }

    pub fn load(path: &Path) -> Result<Self, &'static str> {
        Self::read(path).map_err(|_| LOAD_WARNING)
    }

    fn read(path: &Path) -> io::Result<Self> {
        let mut history = Self::default();
        let data = match crate::state_file::read(path, MAX_HISTORY_BYTES) {
            Ok(data) => data,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(history),
            Err(e) => return Err(e),
        };
        // Validate the entire file before accepting even its first query.
        // serde_json reports empty or truncated input as UnexpectedEof.
        let entries = serde_json::from_slice::<Vec<String>>(&data)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        for entry in entries {
            history.remember(&entry);
        }
        Ok(history)
    }
}

/// Apply this session's new queries, oldest first, to the snapshot on disk
/// under an exclusive lock. Sessions share one file, so writing a session's
/// whole in-memory list would drop the others' queries and revive entries
/// they have since evicted.
fn merge(path: &Path, queries: &[String]) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        builder.mode(0o700);
        options.mode(0o600);
    }
    builder.create(dir)?;
    let mut lock_name = path
        .file_name()
        .ok_or(io::ErrorKind::InvalidInput)?
        .to_owned();
    lock_name.push(".lock");
    // Advisory, released when the descriptor closes, even if this process dies.
    let lock = options.open(path.with_file_name(lock_name))?;
    lock.lock()?;
    let mut history = match QueryHistory::read(path) {
        Ok(history) => history,
        // A snapshot no session can load is replaced, as at startup.
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::InvalidData
                    | io::ErrorKind::InvalidInput
                    | io::ErrorKind::FileTooLarge
            ) =>
        {
            QueryHistory::default()
        }
        Err(e) => return Err(e),
    };
    for query in queries {
        history.remember(query);
    }
    save(path, history.entries())
}

fn save(path: &Path, entries: &[String]) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut file = tempfile::Builder::new()
        .prefix(".history-")
        .tempfile_in(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    serde_json::to_writer(&mut file, entries)?;
    file.write_all(b"\n")?;
    // Never replace a good snapshot with one the next session cannot read.
    if file.as_file().metadata()?.len() > MAX_HISTORY_BYTES {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

/// One in-flight disk write and a bounded batch of queries not yet merged.
/// The channel is a one-slot doorbell; the UI never waits for a write.
pub struct HistoryWriter {
    pending: Arc<Mutex<QueryHistory>>,
    wake: mpsc::SyncSender<()>,
    finished: mpsc::Receiver<()>,
}

impl HistoryWriter {
    pub fn start(path: PathBuf, warn: impl Fn() + Send + 'static) -> io::Result<Self> {
        Self::worker(move |queries| {
            let saved = merge(&path, queries).is_ok();
            if !saved {
                warn();
            }
            saved
        })
    }
    /// `write` reports whether the batch was saved; a failed batch stays
    /// queued, behind nothing newer, for the next write to retry.
    fn worker(write: impl Fn(&[String]) -> bool + Send + 'static) -> io::Result<Self> {
        let pending = Arc::new(Mutex::new(QueryHistory::default()));
        let queued = Arc::clone(&pending);
        let (wake, work) = mpsc::sync_channel(1);
        let (done, finished) = mpsc::channel();
        thread::Builder::new()
            .name("query-history".into())
            .spawn(move || {
                let lock = || queued.lock().unwrap_or_else(|p| p.into_inner());
                while work.recv().is_ok() {
                    let mut batch = mem::take(&mut *lock());
                    if batch.entries().is_empty() || write(batch.entries()) {
                        continue;
                    }
                    let mut pending = lock();
                    for query in mem::take(&mut *pending).entries() {
                        batch.remember(query);
                    }
                    *pending = batch;
                }
                let _ = done.send(());
            })?;
        Ok(Self {
            pending,
            wake,
            finished,
        })
    }
    /// Queue a remembered query; a batch keeps only the newest copy of each
    /// and no more than the file could hold.
    pub fn enqueue(&self, query: &str) {
        self.pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remember(query);
        let _ = self.wake.try_send(());
    }
    /// Called on TUI exit: drain, but a stalled filesystem or another
    /// session's lock cannot hold the terminal. False unless every queued
    /// query was saved.
    pub fn close(self) -> bool {
        let Self {
            pending,
            wake,
            finished,
        } = self;
        drop(wake);
        finished.recv_timeout(Duration::from_secs(2)).is_ok()
            && pending
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .entries()
                .is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prefix_walk_keeps_exact_draft_and_skips_nonmatches() {
        let mut h = QueryHistory::default();
        for q in ["Straße one", "side Straße", "strasse two", "other"] {
            h.remember(q);
        }
        assert_eq!(h.recall(true, "  STRASSE  "), Some("strasse two"));
        assert_eq!(h.recall(true, "strasse two"), Some("Straße one"));
        assert_eq!(h.recall(true, ""), None);
        assert_eq!(h.recall(false, ""), Some("strasse two"));
        assert_eq!(h.recall(false, ""), Some("  STRASSE  "));
        assert_eq!(h.recall(false, ""), None);
    }
    #[test]
    fn history_round_trip_is_private_and_file_type_checked_as_a_whole() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("state/find-torrent/history");
        let mut h = QueryHistory::load(&p).unwrap();
        for i in 0..205 {
            h.remember(&i.to_string());
        }
        h.remember("204");
        h.remember("safe\x1b\nquery");
        assert_eq!(h.entries().len(), 200);
        assert_eq!(h.entries()[0], "6");
        merge(&p, h.entries()).unwrap();
        assert_eq!(QueryHistory::load(&p).unwrap().entries(), h.entries());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(p.metadata().unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(
                p.parent().unwrap().metadata().unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        fs::write(&p, br#"["old", null]"#).unwrap();
        assert_eq!(QueryHistory::load(&p).err(), Some(LOAD_WARNING));
    }
    #[test]
    fn history_rejects_oversize_snapshots_without_replacing_the_last_good_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history");
        save(&path, &["one".into()]).unwrap();
        let large = ["x".repeat(MAX_HISTORY_BYTES as usize)];
        assert!(save(&path, &large).is_err());
        assert_eq!(QueryHistory::load(&path).unwrap().entries(), ["one"]);
        fs::write(&path, serde_json::to_vec(&large).unwrap()).unwrap();
        assert_eq!(QueryHistory::load(&path).err(), Some(LOAD_WARNING));
    }

    #[cfg(unix)]
    #[test]
    fn history_rejects_a_fifo_without_waiting_for_a_writer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history");
        nix::unistd::mkfifo(&path, nix::sys::stat::Mode::S_IRWXU).unwrap();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || tx.send(QueryHistory::load(&path).err()).unwrap());
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(3)).unwrap(),
            Some(LOAD_WARNING)
        );
    }

    #[test]
    fn blocked_write_batches_newer_queries_and_retries_a_failed_batch() {
        let (record, seen) = mpsc::channel();
        let (resume, paused) = mpsc::channel();
        let worker = HistoryWriter::worker(move |queries| {
            record.send(queries.to_vec()).unwrap();
            if queries == ["first"] {
                paused.recv_timeout(Duration::from_secs(5)).unwrap();
                return false;
            }
            true
        })
        .unwrap();
        worker.enqueue("first");
        assert_eq!(
            seen.recv_timeout(Duration::from_secs(5)).unwrap(),
            ["first"]
        );
        worker.enqueue("second");
        worker.enqueue("final");
        worker.enqueue("second");
        resume.send(()).unwrap();
        assert!(worker.close());
        assert_eq!(
            seen.into_iter().collect::<Vec<_>>(),
            [vec!["first", "final", "second"]]
        );
        let failing = HistoryWriter::worker(|_| false).unwrap();
        failing.enqueue("lost");
        assert!(!failing.close());
    }

    fn session(path: &Path) -> (QueryHistory, HistoryWriter) {
        let history = QueryHistory::load(path).unwrap();
        let writer = HistoryWriter::start(path.to_owned(), || panic!("save failed")).unwrap();
        (history, writer)
    }

    #[test]
    fn simultaneous_sessions_keep_each_others_queries_in_recency_order() {
        let state = tempfile::tempdir().unwrap();
        let path = state.path().join("find-torrent/history");
        merge(&path, &["older".into()]).unwrap();
        // Both sessions start from the same snapshot before either writes.
        let (_, a) = session(&path);
        let (_, b) = session(&path);
        a.enqueue("First");
        assert!(a.close());
        b.enqueue("Second");
        assert!(b.close());
        assert_eq!(
            QueryHistory::load(&path).unwrap().entries(),
            ["older", "First", "Second"]
        );
    }

    #[test]
    fn empty_or_truncated_snapshots_are_replaced() {
        let state = tempfile::tempdir().unwrap();
        let path = state.path().join("history");
        for invalid in [b"".as_slice(), b"[\"a\",", b"[", b"[\"unterminated"] {
            fs::write(&path, invalid).unwrap();
            assert_eq!(QueryHistory::load(&path).err(), Some(LOAD_WARNING));
            merge(&path, &["recovered".into()]).unwrap();
            assert_eq!(QueryHistory::load(&path).unwrap().entries(), ["recovered"]);
        }
    }

    #[test]
    fn a_stale_session_cannot_revive_entries_another_session_evicted() {
        let state = tempfile::tempdir().unwrap();
        let path = state.path().join("find-torrent/history");
        merge(&path, &["evicted".into(), "kept".into()]).unwrap();
        let (stale, a) = session(&path);
        assert_eq!(stale.entries(), ["evicted", "kept"]);
        let newer: Vec<String> = (0..LIMIT - 2).map(|i| format!("b{i}")).collect();
        let (_, b) = session(&path);
        for query in &newer {
            b.enqueue(query);
        }
        b.close();
        a.enqueue("First");
        a.close();
        let entries = QueryHistory::load(&path).unwrap().entries().to_vec();
        assert_eq!(entries.len(), LIMIT);
        assert_eq!(entries[0], "kept");
        assert_eq!(entries[1..LIMIT - 1], newer[..]);
        assert_eq!(entries.last().unwrap(), "First");
        assert!(!entries.contains(&"evicted".into()));
    }

    #[test]
    fn concurrent_writers_lose_no_queries() {
        let state = tempfile::tempdir().unwrap();
        let path = state.path().join("find-torrent/history");
        let writers: Vec<_> = (0..8)
            .map(|w| {
                let path = path.clone();
                thread::spawn(move || {
                    let (_, writer) = session(&path);
                    for i in 0..10 {
                        writer.enqueue(&format!("w{w} q{i}"));
                        thread::yield_now();
                    }
                    writer.close();
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }
        let entries = QueryHistory::load(&path).unwrap().entries().to_vec();
        assert_eq!(entries.len(), 80);
        for w in 0..8 {
            let own: Vec<_> = entries
                .iter()
                .filter(|e| e.starts_with(&format!("w{w} ")))
                .collect();
            let expected: Vec<_> = (0..10).map(|i| format!("w{w} q{i}")).collect();
            assert_eq!(
                own,
                expected.iter().collect::<Vec<_>>(),
                "w{w} out of order"
            );
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let lock = path.with_file_name("history.lock");
            assert_eq!(lock.metadata().unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn a_held_lock_delays_the_merge_but_not_exit() {
        let state = tempfile::tempdir().unwrap();
        let path = state.path().join("history");
        merge(&path, &["older".into()]).unwrap();
        let lock = fs::File::options()
            .write(true)
            .open(path.with_file_name("history.lock"))
            .unwrap();
        lock.lock().unwrap();
        let (_, writer) = session(&path);
        writer.enqueue("First");
        let started = std::time::Instant::now();
        assert!(!writer.close());
        assert!(started.elapsed() < Duration::from_secs(4));
        assert_eq!(QueryHistory::load(&path).unwrap().entries(), ["older"]);
        drop(lock);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while QueryHistory::load(&path).unwrap().entries() != ["older", "First"] {
            assert!(std::time::Instant::now() < deadline, "merge never finished");
            thread::sleep(Duration::from_millis(10));
        }
    }
}
