//! Startup reachability and library jobs. Neither a pending new scan nor an
//! obsolete completion replaces the last known library on screen.
use crate::{
    client::ProwlarrClient,
    library::{LibraryScan, scan_libraries},
    models::{IndexerRef, ParsedRows, Settings},
};
use std::{sync::Arc, time::Duration};
type Post = Arc<dyn Fn(Update) + Send + Sync>;
type ScanFn = Arc<dyn Fn(&Settings) -> (LibraryScan, Vec<String>) + Send + Sync>;

pub(super) enum Update {
    Probe(u64, Result<ParsedRows<IndexerRef>, String>),
    Scan(u64, Arc<LibraryScan>, Vec<String>),
    HistoryWarning,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ScanOutcome {
    /// A newer scan is still running or just started; keep the current snapshot.
    Deferred,
    /// Apply this completed scan snapshot and repaint.
    Apply,
    /// Launching the queued rescan failed; apply this completed snapshot as a
    /// usable fallback, surface the warning, and allow retry.
    ApplyWithError(String),
}

pub(super) struct Jobs {
    handle: tokio::runtime::Handle,
    pub probe_generation: u64,
    pub scan_generation: u64,
    pub indexers: Option<usize>,
    pub probe_error: Option<String>,
    pub rescanning: bool,
    scan_active: bool,
    pending_scan: Option<(Settings, Post)>,
    stopped: bool,
    scanner: ScanFn,
    #[cfg(test)]
    fail_next_spawn: bool,
    probe: Option<tokio::task::JoinHandle<()>>,
}
impl Jobs {
    pub fn new(handle: tokio::runtime::Handle) -> Self {
        Self::with_scanner(handle, Arc::new(scan_libraries))
    }

    fn with_scanner(handle: tokio::runtime::Handle, scanner: ScanFn) -> Self {
        Self {
            handle,
            probe_generation: 0,
            scan_generation: 0,
            indexers: None,
            probe_error: None,
            rescanning: false,
            scan_active: false,
            pending_scan: None,
            stopped: false,
            scanner,
            #[cfg(test)]
            fail_next_spawn: false,
            probe: None,
        }
    }
    pub fn probe(&mut self, client: ProwlarrClient, post: Post) {
        self.probe_generation += 1;
        let generation = self.probe_generation;
        self.probe_error = None;
        self.stop_probe();
        self.probe = Some(self.handle.spawn(async move {
            let result = client.indexers(Some(Duration::from_secs(5))).await;
            post(Update::Probe(generation, result));
        }));
    }

    fn stop_probe(&mut self) {
        if let Some(job) = self.probe.take() {
            job.abort();
        }
    }

    /// Abandon a running probe and drop any queued library rescan without
    /// waiting on an already running filesystem scan.
    pub fn stop(&mut self) {
        self.stopped = true;
        self.pending_scan = None;
        self.stop_probe();
    }

    pub fn scan(&mut self, settings: &Settings, post: Post) -> std::io::Result<()> {
        if self.stopped {
            return Ok(());
        }
        let next_generation = self.scan_generation + 1;
        if self.scan_active {
            self.rescanning = self.scan_generation != 0;
            self.scan_generation = next_generation;
            self.pending_scan = Some((settings.clone(), post));
            return Ok(());
        }
        self.spawn_scan(next_generation, settings.clone(), post)?;
        self.rescanning = self.scan_generation != 0;
        self.scan_generation = next_generation;
        Ok(())
    }

    fn spawn_scan(
        &mut self,
        generation: u64,
        settings: Settings,
        post: Post,
    ) -> std::io::Result<()> {
        #[cfg(test)]
        if self.fail_next_spawn {
            self.fail_next_spawn = false;
            return Err(std::io::Error::other("injected spawn failure"));
        }
        let scanner = Arc::clone(&self.scanner);
        // A filesystem scan can block in a mount. Do not hold up the terminal
        // or join this work on runtime shutdown; the receiver is scoped to one app.
        std::thread::Builder::new()
            .name("library-scan".into())
            .spawn(move || {
                let (scan, warnings) = scanner(&settings);
                post(Update::Scan(generation, Arc::new(scan), warnings));
            })?;
        self.scan_active = true;
        Ok(())
    }

    /// Record completion of `generation`, starting at most one coalesced
    /// pending rescan if another request arrived while it ran.
    pub fn finish_scan(&mut self, generation: u64) -> ScanOutcome {
        self.scan_active = false;
        if !self.stopped
            && let Some((settings, post)) = self.pending_scan.take()
        {
            return match self.spawn_scan(self.scan_generation, settings, post) {
                Ok(()) => ScanOutcome::Deferred,
                Err(_) => {
                    self.rescanning = false;
                    ScanOutcome::ApplyWithError("library rescan failed to start".into())
                }
            };
        }
        if generation == self.scan_generation {
            self.rescanning = false;
            ScanOutcome::Apply
        } else {
            ScanOutcome::Deferred
        }
    }
}
impl Drop for Jobs {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    };

    #[tokio::test]
    async fn rescans_coalesce_to_one_active_and_one_pending_without_blocking_stop() {
        let calls = Arc::new(AtomicUsize::new(0));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
        let calls_for_scan = Arc::clone(&calls);
        let scanner: ScanFn = Arc::new(move |_| {
            let n = calls_for_scan.fetch_add(1, Ordering::SeqCst) + 1;
            let _ = entered_tx.send(n);
            let _ = release_rx.lock().unwrap().recv();
            (LibraryScan::default(), vec![format!("scan-{n}")])
        });

        let (msg_tx, msg_rx) = mpsc::channel();
        let post: Post = Arc::new(move |u| {
            let _ = msg_tx.send(u);
        });
        let settings = Settings {
            base_url: url::Url::parse("http://127.0.0.1:9696/").unwrap(),
            api_key: String::new(),
            movies_dir: None,
            movies_dir_explicit: false,
            tv_dir: None,
            tv_dir_explicit: false,
            media_dir: None,
            history: false,
            history_path: None,
            tvmaze_url: None,
            tvmaze_cache_path: None,
            defaults: crate::models::ConfigDefaults::default(),
        };
        let mut jobs = Jobs::with_scanner(tokio::runtime::Handle::current(), scanner);

        // Initial scan runs and completes.
        jobs.scan(&settings, Arc::clone(&post)).unwrap();
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(5)).unwrap(), 1);
        release_tx.send(()).unwrap();
        let Update::Scan(gen1, _, _) = msg_rx.recv_timeout(Duration::from_secs(5)).unwrap() else {
            panic!("expected scan 1");
        };
        assert_eq!(jobs.finish_scan(gen1), ScanOutcome::Apply);
        assert!(!jobs.rescanning);

        // Five rapid rescans while the active scan is blocked: only one active + one pending.
        for _ in 0..5 {
            jobs.scan(&settings, Arc::clone(&post)).unwrap();
        }
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(5)).unwrap(), 2);
        assert!(entered_rx.try_recv().is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(jobs.rescanning);

        // Completing the active scan launches the single coalesced pending scan and
        // preserves the prior good snapshot (Deferred).
        release_tx.send(()).unwrap();
        let Update::Scan(gen2, _, _) = msg_rx.recv_timeout(Duration::from_secs(5)).unwrap() else {
            panic!("expected scan 2");
        };
        assert_eq!(jobs.finish_scan(gen2), ScanOutcome::Deferred);
        assert!(jobs.rescanning);
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(5)).unwrap(), 3);
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        // Completing the coalesced scan applies the latest snapshot.
        release_tx.send(()).unwrap();
        let Update::Scan(gen3, _, _) = msg_rx.recv_timeout(Duration::from_secs(5)).unwrap() else {
            panic!("expected scan 3");
        };
        assert_eq!(jobs.finish_scan(gen3), ScanOutcome::Apply);
        assert!(!jobs.rescanning);

        // If launching a queued pending rescan fails, keep the completed scan result,
        // clear rescanning, surface an error, and allow retry.
        jobs.scan(&settings, Arc::clone(&post)).unwrap();
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(5)).unwrap(), 4);
        jobs.scan(&settings, Arc::clone(&post)).unwrap();
        jobs.fail_next_spawn = true;
        release_tx.send(()).unwrap();
        let Update::Scan(gen4, _, _) = msg_rx.recv_timeout(Duration::from_secs(5)).unwrap() else {
            panic!("expected scan 4");
        };
        assert!(matches!(
            jobs.finish_scan(gen4),
            ScanOutcome::ApplyWithError(_)
        ));
        assert!(!jobs.rescanning);

        // Retry works after the failed spawn.
        jobs.scan(&settings, Arc::clone(&post)).unwrap();
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(5)).unwrap(), 5);
        release_tx.send(()).unwrap();
        let Update::Scan(gen5, _, _) = msg_rx.recv_timeout(Duration::from_secs(5)).unwrap() else {
            panic!("expected scan 5");
        };
        assert_eq!(jobs.finish_scan(gen5), ScanOutcome::Apply);
        assert!(!jobs.rescanning);

        // A queued pending scan is dropped on stop(), and stop() does not block on
        // a hung active scan.
        jobs.scan(&settings, Arc::clone(&post)).unwrap();
        assert_eq!(entered_rx.recv_timeout(Duration::from_secs(5)).unwrap(), 6);
        jobs.scan(&settings, Arc::clone(&post)).unwrap();
        jobs.stop();
        release_tx.send(()).unwrap();
        let Update::Scan(gen6, _, _) = msg_rx.recv_timeout(Duration::from_secs(5)).unwrap() else {
            panic!("expected scan 6");
        };
        assert_eq!(jobs.finish_scan(gen6), ScanOutcome::Deferred);
        assert_eq!(calls.load(Ordering::SeqCst), 6);
    }
}
