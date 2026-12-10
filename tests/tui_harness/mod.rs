//! Reusable `TestBackend` + loopback Prowlarr/TVmaze TUI test harness.
//!
//! Drives the real `find_torrent::tui::app::App` with real `crossterm::event::Event`
//! values, captures OSC 52 clipboard output and browser opener invocations in memory
//! (never touching OS clipboard/browser), and renders into `ratatui::backend::TestBackend`.
#![allow(dead_code)]

pub mod fixtures;
pub mod server;

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers, MouseEvent,
};
use find_torrent::{
    models::{ConfigDefaults, Magnitude, ProtocolFilter, Settings, SortOrder},
    results::LaunchFilters,
    titles::KindFilter,
    tui::{
        app::{App, Launch},
        links::LinkSession,
    },
};
use ratatui::{
    Terminal,
    backend::TestBackend,
    buffer::{Buffer, Cell},
    layout::Rect,
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

pub fn shift_key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::SHIFT))
}

pub fn ctrl(ch: char) -> Event {
    Event::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL))
}

pub fn alt(ch: char) -> Event {
    Event::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT))
}

pub fn key_release(code: KeyCode, mods: KeyModifiers) -> Event {
    Event::Key(KeyEvent::new_with_kind_and_state(
        code,
        mods,
        KeyEventKind::Release,
        KeyEventState::NONE,
    ))
}

pub struct DriverBuilder {
    base_url: String,
    api_key: String,
    query: String,
    browse: bool,
    indexer: Option<String>,
    limit: u64,
    show: Option<u64>,
    flags: ConfigDefaults,
    defaults: ConfigDefaults,
    kind: Option<KindFilter>,
    kind_explicit: bool,
    hide_in_library: Option<bool>,
    no_color: bool,
    movies_dir: Option<PathBuf>,
    movies_dir_explicit: bool,
    tv_dir: Option<PathBuf>,
    tv_dir_explicit: bool,
    media_dir: Option<PathBuf>,
    history: bool,
    history_path: Option<PathBuf>,
    tvmaze_url: Option<String>,
    links: LinkSession,
    size: (u16, u16),
    open_fails: bool,
}

impl DriverBuilder {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            api_key: fixtures::API_KEY.to_string(),
            query: String::new(),
            browse: false,
            indexer: None,
            limit: 50,
            show: None,
            flags: ConfigDefaults::default(),
            defaults: ConfigDefaults::default(),
            kind: None,
            kind_explicit: false,
            // Mirror oracle `make_app`: most tests want in-library releases visible
            // unless testing the hide-in-library default explicitly.
            hide_in_library: Some(false),
            no_color: false,
            movies_dir: None,
            movies_dir_explicit: false,
            tv_dir: None,
            tv_dir_explicit: false,
            media_dir: None,
            history: false,
            history_path: None,
            tvmaze_url: None,
            links: LinkSession::default(),
            size: (120, 32),
            open_fails: false,
        }
    }

    pub fn query(mut self, q: impl Into<String>) -> Self {
        self.query = q.into();
        self
    }

    pub fn browse(mut self, browse: bool) -> Self {
        self.browse = browse;
        self
    }

    pub fn indexer(mut self, indexer: impl Into<String>) -> Self {
        self.indexer = Some(indexer.into());
        self
    }

    pub fn limit(mut self, limit: u64) -> Self {
        self.limit = limit;
        self
    }

    pub fn show(mut self, show: u64) -> Self {
        self.show = Some(show);
        self
    }

    pub fn categories(mut self, cats: &[u64]) -> Self {
        self.flags.categories = Some(cats.iter().copied().map(Magnitude::from).collect());
        self
    }

    pub fn protocol(mut self, protocol: ProtocolFilter) -> Self {
        self.flags.protocol_filter = Some(protocol);
        self
    }

    pub fn sort(mut self, sort: SortOrder) -> Self {
        self.flags.sort_order = Some(sort);
        self
    }

    pub fn min_seeders(mut self, min: u64) -> Self {
        self.flags.min_seeders = Some(min.into());
        self
    }

    pub fn max_size_bytes(mut self, bytes: u64) -> Self {
        self.flags.max_size_bytes = Some(bytes.into());
        self
    }

    pub fn resolutions(mut self, res: &[&str]) -> Self {
        self.flags.resolution = Some(
            res.iter()
                .map(|s| (*s).to_string())
                .collect::<BTreeSet<_>>(),
        );
        self
    }

    pub fn english_only(mut self, enabled: bool) -> Self {
        self.flags.english_only = Some(enabled);
        self
    }

    pub fn include_suspect(mut self, include: bool) -> Self {
        self.flags.hide_suspect = Some(!include);
        self
    }

    pub fn hide_in_library(mut self, hide: bool) -> Self {
        self.hide_in_library = Some(hide);
        self
    }

    /// Keep the real default `hide_in_library` resolution from flags/config.
    pub fn default_hide_in_library(mut self) -> Self {
        self.hide_in_library = None;
        self
    }

    pub fn season_only(mut self, enabled: bool) -> Self {
        self.flags.season_only = Some(enabled);
        self
    }

    pub fn kind(mut self, kind: KindFilter) -> Self {
        self.kind = Some(kind);
        self.kind_explicit = true;
        self
    }

    pub fn defaults(mut self, defaults: ConfigDefaults) -> Self {
        self.defaults = defaults;
        self
    }

    pub fn no_color(mut self, no_color: bool) -> Self {
        self.no_color = no_color;
        self
    }

    pub fn library_root(mut self, root: &Path) -> Self {
        self.movies_dir = Some(root.join("Movies"));
        self.movies_dir_explicit = true;
        self.tv_dir = Some(root.join("TV Shows"));
        self.tv_dir_explicit = true;
        self
    }

    pub fn no_library(mut self) -> Self {
        self.movies_dir = None;
        self.movies_dir_explicit = false;
        self.tv_dir = None;
        self.tv_dir_explicit = false;
        self.media_dir = None;
        self
    }

    pub fn media_dir(mut self, root: &Path) -> Self {
        self.media_dir = Some(root.to_path_buf());
        self
    }

    pub fn history(mut self, path: PathBuf) -> Self {
        self.history = true;
        self.history_path = Some(path);
        self
    }

    pub fn history_disabled(mut self, path: Option<PathBuf>) -> Self {
        self.history = false;
        self.history_path = path;
        self
    }

    pub fn tvmaze(mut self, url: impl Into<String>) -> Self {
        self.tvmaze_url = Some(url.into());
        self
    }

    pub fn links(mut self, links: LinkSession) -> Self {
        self.links = links;
        self
    }

    pub fn size(mut self, width: u16, height: u16) -> Self {
        self.size = (width, height);
        self
    }

    pub fn open_fails(mut self, fails: bool) -> Self {
        self.open_fails = fails;
        self
    }

    pub fn build(self) -> TuiDriver {
        let season_override = self.flags.season_only;
        let settings = Settings {
            base_url: self.base_url.parse().unwrap(),
            api_key: self.api_key,
            movies_dir: self.movies_dir,
            movies_dir_explicit: self.movies_dir_explicit,
            tv_dir: self.tv_dir,
            tv_dir_explicit: self.tv_dir_explicit,
            media_dir: self.media_dir,
            history: self.history,
            history_path: self.history_path,
            tvmaze_url: self.tvmaze_url.map(|u| u.parse().unwrap()),
            defaults: self.defaults,
        };
        let mut filters = LaunchFilters::resolve(
            &self.flags,
            &settings.defaults,
            self.browse,
            true,
            self.kind,
        );
        if let Some(hide) = self.hide_in_library {
            filters.hide_in_library = hide;
        }
        if let Some(season) = season_override {
            filters.season_only = season;
        }
        let launch = Launch {
            query: self.query,
            browse: self.browse,
            indexer: self.indexer,
            limit: self.limit.into(),
            show: self.show.map(Magnitude::from),
            filters,
            kind_explicit: self.kind_explicit,
            no_color: self.no_color,
        };
        let mut app = App::new(
            launch,
            settings,
            self.links,
            tokio::runtime::Handle::current(),
        )
        .unwrap();
        let (w, h) = self.size;
        let screen = Terminal::new(TestBackend::new(w, h)).unwrap();
        app.mount(Rect::new(0, 0, w, h)).unwrap();
        TuiDriver {
            app,
            screen,
            osc: Vec::new(),
            opened_urls: Vec::new(),
            open_fails: self.open_fails,
        }
    }
}

pub struct TuiDriver {
    pub app: App,
    pub screen: Terminal<TestBackend>,
    pub osc: Vec<u8>,
    pub opened_urls: Vec<String>,
    pub open_fails: bool,
}

impl TuiDriver {
    pub fn builder(base_url: impl Into<String>) -> DriverBuilder {
        DriverBuilder::new(base_url)
    }

    pub fn send(&mut self, event: Event) {
        let fail = self.open_fails;
        let opened = &mut self.opened_urls;
        self.app
            .event_with(event, &mut self.osc, |url| {
                opened.push(url.to_string());
                !fail
            })
            .unwrap();
    }

    pub fn press(&mut self, code: KeyCode) {
        self.send(key(code));
    }

    pub fn press_char(&mut self, ch: char) {
        self.send(key(KeyCode::Char(ch)));
    }

    pub fn press_ctrl(&mut self, ch: char) {
        self.send(ctrl(ch));
    }

    pub fn type_text(&mut self, text: &str) {
        for ch in text.chars() {
            self.press_char(ch);
        }
    }

    pub fn paste(&mut self, text: &str) {
        self.send(Event::Paste(text.to_string()));
    }

    pub fn mouse(&mut self, event: MouseEvent) {
        self.send(Event::Mouse(event));
    }

    pub fn resize(&mut self, width: u16, height: u16) {
        self.screen.backend_mut().resize(width, height);
        self.screen.resize(Rect::new(0, 0, width, height)).unwrap();
        self.send(Event::Resize(width, height));
    }

    pub fn paint(&mut self) -> String {
        self.screen.draw(|frame| self.app.draw(frame)).unwrap();
        buffer_text(self.screen.backend().buffer())
    }

    pub fn lines(&mut self) -> Vec<String> {
        self.screen.draw(|frame| self.app.draw(frame)).unwrap();
        buffer_lines(self.screen.backend().buffer())
    }

    pub fn buffer(&mut self) -> &Buffer {
        self.screen.draw(|frame| self.app.draw(frame)).unwrap();
        self.screen.backend().buffer()
    }

    pub fn cell(&mut self, x: u16, y: u16) -> Cell {
        self.buffer()[(x, y)].clone()
    }

    pub fn tick_after(&mut self, delta: Duration) {
        self.app.tick(Instant::now() + delta);
    }

    pub async fn until(&mut self, label: &str, mut ready: impl FnMut(&str) -> bool) -> String {
        let mut last = self.paint();
        if ready(&last) {
            return last;
        }
        let found = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                self.app.update().await;
                last = self.paint();
                if ready(&last) {
                    return;
                }
            }
        })
        .await;
        assert!(
            found.is_ok(),
            "timed out waiting for {label}; screen:\n{last}"
        );
        last
    }

    /// Wait until no worker message or UI timer fires for `quiet`.
    pub async fn settle(&mut self, quiet: Duration) -> String {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if tokio::time::timeout(quiet, self.app.update())
                .await
                .is_err()
            {
                break;
            }
        }
        self.paint()
    }

    /// Wait for an initial or replacement search to finish landing (spinner gone,
    /// status/summary settled) and drain immediate background messages.
    pub async fn wait_loaded(&mut self) -> String {
        self.until("search loaded", |screen| {
            !screen.contains("Esc cancels")
                && !screen.contains("indexers answered")
                && !screen.contains("searching")
                && !screen.contains("resolving")
                && (screen.contains(" of ")
                    || screen.contains("No results")
                    || screen.contains("search failed"))
        })
        .await;
        self.settle(Duration::from_millis(250)).await
    }

    pub fn report_text(&self) -> String {
        let mut out = Vec::new();
        self.app.report(&mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    pub fn osc_text(&self) -> String {
        String::from_utf8_lossy(&self.osc).into_owned()
    }

    pub fn clear_io(&mut self) {
        self.osc.clear();
        self.opened_urls.clear();
    }

    pub fn footer(&mut self) -> String {
        self.lines().pop().unwrap_or_default()
    }
}

pub fn buffer_lines(buf: &Buffer) -> Vec<String> {
    (0..buf.area.height)
        .map(|y| {
            let line: String = (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect();
            line.trim_end().to_string()
        })
        .collect()
}

pub fn buffer_text(buf: &Buffer) -> String {
    buffer_lines(buf).join("\n")
}
