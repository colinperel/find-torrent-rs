//! Session-local recall and optional private persistence of query strings.
use crate::{formatting::terminal_text, python::python_strip, titles::casefold};
use std::{
    fs::{self, DirBuilder},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

const LIMIT: usize = 200;
const MAX_HISTORY_BYTES: u64 = 1024 * 1024;
pub const LOAD_WARNING: &str = "Query history could not be loaded; starting empty.";
pub const SAVE_WARNING: &str = "Query history could not be saved.";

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
        let mut history = Self::default();
        let data = match crate::state_file::read(path, MAX_HISTORY_BYTES) {
            Ok(data) => data,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(history),
            Err(_) => return Err(LOAD_WARNING),
        };
        // Validate the entire file before accepting even its first query.
        for entry in serde_json::from_slice::<Vec<String>>(&data).map_err(|_| LOAD_WARNING)? {
            history.remember(&entry);
        }
        Ok(history)
    }
}

fn save(path: &Path, entries: &[String]) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir)?;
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

/// One in-flight disk write, one replaceable snapshot. The channel is a
/// one-slot doorbell; the UI never waits for a write or queues obsolete copies.
pub struct HistoryWriter {
    latest: Arc<Mutex<Option<Vec<String>>>>,
    wake: mpsc::SyncSender<()>,
    finished: mpsc::Receiver<()>,
}

impl HistoryWriter {
    pub fn start(path: PathBuf, warn: impl Fn() + Send + 'static) -> io::Result<Self> {
        Self::worker(move |entries| {
            if save(&path, entries).is_err() {
                warn();
            }
        })
    }
    fn worker(write: impl Fn(&[String]) + Send + 'static) -> io::Result<Self> {
        let latest = Arc::new(Mutex::new(None::<Vec<String>>));
        let pending = Arc::clone(&latest);
        let (wake, work) = mpsc::sync_channel(1);
        let (done, finished) = mpsc::channel();
        thread::Builder::new()
            .name("query-history".into())
            .spawn(move || {
                while work.recv().is_ok() {
                    let snapshot = pending.lock().unwrap_or_else(|p| p.into_inner()).take();
                    if let Some(entries) = snapshot {
                        write(&entries);
                    }
                }
                let _ = done.send(());
            })?;
        Ok(Self {
            latest,
            wake,
            finished,
        })
    }
    pub fn enqueue(&self, entries: &[String]) {
        *self.latest.lock().unwrap_or_else(|p| p.into_inner()) = Some(entries.to_owned());
        let _ = self.wake.try_send(());
    }
    /// Called on TUI exit: drain, but a stalled filesystem cannot hold the terminal.
    pub fn close(self) {
        drop(self.wake);
        let _ = self.finished.recv_timeout(Duration::from_secs(2));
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
        save(&p, h.entries()).unwrap();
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
    fn blocked_write_only_retains_the_latest_snapshot() {
        let (record, seen) = mpsc::channel();
        let (resume, paused) = mpsc::channel();
        let worker = HistoryWriter::worker(move |entries| {
            record.send(entries.to_vec()).unwrap();
            if entries == ["first"] {
                paused.recv_timeout(Duration::from_secs(5)).unwrap();
            }
        })
        .unwrap();
        worker.enqueue(&["first".into()]);
        assert_eq!(
            seen.recv_timeout(Duration::from_secs(5)).unwrap(),
            ["first"]
        );
        worker.enqueue(&["second".into()]);
        worker.enqueue(&["final".into()]);
        resume.send(()).unwrap();
        worker.close();
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), [vec!["final"]]);
    }
}
