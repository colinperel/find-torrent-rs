//! Startup reachability and library jobs. Neither a pending new scan nor an
//! obsolete completion replaces the last known library on screen.
use crate::{
    client::ProwlarrClient,
    library::{LibraryScan, scan_libraries},
    models::{IndexerRef, ParsedRows, Settings},
};
use std::{sync::Arc, time::Duration};
type Post = Arc<dyn Fn(Update) + Send + Sync>;

pub(super) enum Update {
    Probe(u64, Result<ParsedRows<IndexerRef>, String>),
    Scan(u64, Arc<LibraryScan>, Vec<String>),
    HistoryWarning,
}

pub(super) struct Jobs {
    handle: tokio::runtime::Handle,
    pub probe_generation: u64,
    pub scan_generation: u64,
    pub indexers: Option<usize>,
    pub probe_error: Option<String>,
    pub rescanning: bool,
    probe: Option<tokio::task::JoinHandle<()>>,
}
impl Jobs {
    pub fn new(handle: tokio::runtime::Handle) -> Self {
        Self {
            handle,
            probe_generation: 0,
            scan_generation: 0,
            indexers: None,
            probe_error: None,
            rescanning: false,
            probe: None,
        }
    }
    pub fn probe(&mut self, client: ProwlarrClient, post: Post) {
        self.probe_generation += 1;
        let generation = self.probe_generation;
        self.probe_error = None;
        self.stop();
        self.probe = Some(self.handle.spawn(async move {
            let result = client.indexers(Some(Duration::from_secs(5))).await;
            post(Update::Probe(generation, result));
        }));
    }

    /// Abandon a running probe; its answer would land on no screen.
    pub fn stop(&mut self) {
        if let Some(job) = self.probe.take() {
            job.abort();
        }
    }

    pub fn scan(&mut self, settings: &Settings, post: Post) -> std::io::Result<()> {
        self.rescanning = self.scan_generation != 0;
        self.scan_generation += 1;
        let generation = self.scan_generation;
        let settings = settings.clone();
        // A filesystem scan can block in a mount. Do not hold up the terminal
        // or join this work on runtime shutdown; the receiver is scoped to one app.
        std::thread::Builder::new()
            .name("library-scan".into())
            .spawn(move || {
                let (scan, warnings) = scan_libraries(&settings);
                post(Update::Scan(generation, Arc::new(scan), warnings));
            })?;
        Ok(())
    }
}
impl Drop for Jobs {
    fn drop(&mut self) {
        self.stop();
    }
}
