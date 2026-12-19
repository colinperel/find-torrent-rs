//! The results table without a visible scrollbar: a blank right padding
//! cell keeps Age in place, and pointer input follows the Python oracle's
//! table (45a2ec8), recorded with real wire reports on the same fixture at
//! 156x46 (41 rows, details open). With the active filter line, 156x47
//! reproduces the historical 36-body-row viewport. Unlike the oracle, a
//! wheel scroll keeps the cursor visible, and a release counts only after
//! a fresh left press on the table.
use super::*;
use axum::{body::Bytes, extract::RawQuery, routing::post};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::style::{Color, Modifier};

const WIDTH: u16 = 156;
const HEIGHT: u16 = 47;
/// The right padding cell's column.
const PAD: u16 = WIDTH - 1;
/// A column inside the Title cells.
const CONTENT: u16 = 30;

struct Fixture {
    _server: server::Server,
    searches: Arc<AtomicUsize>,
    grabs: Arc<AtomicUsize>,
    app: App,
    screen: Terminal<TestBackend>,
    _root: tempfile::TempDir,
}

/// The oracle's BIG_RELEASES: 320 grabbable torrents, shown 41 at a time.
async fn big(no_color: bool) -> Fixture {
    let searches = Arc::new(AtomicUsize::new(0));
    let grabs = Arc::new(AtomicUsize::new(0));
    let (s, g) = (searches.clone(), grabs.clone());
    let search = move |RawQuery(query): RawQuery| {
        s.fetch_add(1, Ordering::SeqCst);
        let broken = query.is_some_and(|q| q.contains("query=broken"));
        async move {
            if broken {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            Json(
                (0..320)
                    .map(|i| {
                        json!({
                            "title": format!("Browse.Film.{i:03}.1080p.WEB-DL.x265.AAC"),
                            "protocol": "torrent", "seeders": 2000 + i * 13,
                            "size": 2_000_000_000_u64, "indexer": "The Pirate Bay",
                            "indexerId": 1, "infoHash": format!("BIG{i:04}"),
                            "guid": format!("magnet:?xt=urn:btih:BIG{i:04}"),
                        })
                    })
                    .collect::<Vec<_>>(),
            )
            .into_response()
        }
    };
    let grab = move |_: Bytes| {
        g.fetch_add(1, Ordering::SeqCst);
        async { StatusCode::NO_CONTENT }
    };
    let server = server::Server::start(
        Router::new()
            .route(
                "/api/v1/indexer",
                get(|| async { Json(json!([{"id":1,"name":"The Pirate Bay","enable":true}])) }),
            )
            .route("/api/v1/search", get(search).merge(post(grab))),
    )
    .await;
    let root = tempfile::tempdir().unwrap();
    // As the wire probe runs it: empty movie and TV libraries, default filters.
    let mut settings = settings(&server.url, root.path());
    for (dir, name) in [
        (&mut settings.movies_dir, "movies"),
        (&mut settings.tv_dir, "tv"),
    ] {
        let path = root.path().join(name);
        std::fs::create_dir(&path).unwrap();
        *dir = Some(path);
    }
    let filters =
        LaunchFilters::resolve(&Default::default(), &settings.defaults, false, true, None);
    let launch = Launch {
        query: "big".into(),
        browse: false,
        indexer: None,
        limit: 50.into(),
        show: Some(41.into()),
        kind_explicit: false,
        no_color,
        filters,
    };
    let mut app = App::new(
        launch,
        settings,
        LinkSession::default(),
        tokio::runtime::Handle::current(),
    )
    .unwrap();
    let mut screen = Terminal::new(TestBackend::new(WIDTH, HEIGHT)).unwrap();
    app.mount(Rect::new(0, 0, WIDTH, HEIGHT)).unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let painted = paint(&mut app, &mut screen);
            if painted.contains("41 of 320") && !painted.contains("Esc cancels") {
                break;
            }
            app.update().await;
        }
    })
    .await
    .expect("41 settled rows");
    let mut f = Fixture {
        _server: server,
        searches,
        grabs,
        app,
        screen,
        _root: root,
    };
    f.press(KeyCode::Enter);
    assert_eq!(f.details().as_deref(), Some("BIG0319"), "details open");
    f
}

impl Fixture {
    fn paint(&mut self) -> Vec<String> {
        paint(&mut self.app, &mut self.screen)
            .lines()
            .map(str::to_owned)
            .collect()
    }
    fn header(&mut self) -> u16 {
        let lines = self.paint();
        let y = lines
            .iter()
            .position(|l| l.contains("Title") && l.contains("Age"))
            .expect("table header");
        u16::try_from(y).unwrap()
    }
    fn pointer(&mut self, kind: MouseEventKind, column: u16, row: u16) {
        self.pointer_with(kind, column, row, KeyModifiers::NONE);
    }
    fn pointer_with(
        &mut self,
        kind: MouseEventKind,
        column: u16,
        row: u16,
        modifiers: KeyModifiers,
    ) {
        self.app
            .event(Event::Mouse(MouseEvent {
                kind,
                column,
                row,
                modifiers,
            }))
            .unwrap();
    }
    fn click(&mut self, column: u16, row: u16) {
        self.pointer(MouseEventKind::Down(MouseButton::Left), column, row);
        self.pointer(MouseEventKind::Up(MouseButton::Left), column, row);
    }
    fn press(&mut self, code: KeyCode) {
        self.app.event(key(code)).unwrap();
    }
    /// The info hash the open details show, if they are open.
    fn details(&mut self) -> Option<String> {
        self.paint().iter().find_map(|l| {
            let at = l.find("BIG")?;
            Some(l[at..at + 7].to_owned())
        })
    }
    fn query_focused(&mut self) -> bool {
        self.paint().last().is_some_and(|l| l.contains("leave box"))
    }
    fn first_position(&mut self) -> String {
        let y = usize::from(self.header()) + 1;
        self.paint()[y]
            .split_whitespace()
            .next()
            .unwrap()
            .to_owned()
    }
    /// The probe's table state: the first and last rows on screen, the
    /// highlighted cursor row (`-` when unfocused), the details' hash,
    /// and the limit. A row reads `position/BIG<film>`.
    fn state(&mut self) -> String {
        let lines = self.paint();
        let h = usize::from(self.header());
        let b = self.screen.backend().buffer().clone();
        let mut rows = Vec::new();
        let mut cursor = Vec::new();
        for (y, line) in lines.iter().enumerate().skip(h + 1) {
            // A picked row's mark sits between its position and title.
            let mut words = line.split_whitespace().filter(|w| *w != "▪");
            let (Some(Ok(position)), Some(Ok(film))) = (
                words.next().map(str::parse::<u32>),
                words
                    .next()
                    .and_then(|title| title.strip_prefix("Browse.Film."))
                    .map(str::parse::<u32>),
            ) else {
                break;
            };
            let id = format!("{position}/BIG{film:04}");
            let cell = &b[(18, u16::try_from(y).unwrap())];
            if cell.bg == ratatui::style::Color::DarkGray
                || cell.modifier.contains(Modifier::REVERSED)
            {
                cursor.push(id.clone());
            }
            rows.push(id);
        }
        let joined = lines.join("\n");
        let limit = ["41 of 320", "21 of 320"]
            .into_iter()
            .find(|l| joined.contains(l))
            .unwrap_or("?");
        format!(
            "first={} last={} visible_cursor={} detail={} limit={limit}",
            rows[0],
            rows[rows.len() - 1],
            if cursor.is_empty() {
                "-".to_owned()
            } else {
                cursor.join(",")
            },
            self.details().unwrap_or_else(|| "-".into()),
        )
    }
    /// Age's column, and the padding column blank and unstyled from the
    /// header down through every body row on screen.
    fn age_and_blank_padding(&mut self) -> usize {
        let lines = self.paint();
        let h = self.header();
        let b = self.screen.backend().buffer();
        for y in h..h + 37 {
            let cell = &b[(PAD, y)];
            assert_eq!(cell.symbol(), " ", "padding at row {y}");
            assert_eq!((cell.fg, cell.bg), (Color::Reset, Color::Reset), "row {y}");
            assert!(cell.modifier.is_empty(), "row {y}");
        }
        lines[usize::from(h)].find("Age").unwrap()
    }
    /// Neither a pick nor a grab, and the one search.
    fn untouched(&mut self) {
        let lines = self.paint();
        assert!(!lines.iter().any(|l| l.contains("▪")), "a pick");
        assert_eq!(self.searches.load(Ordering::SeqCst), 1);
        assert_eq!(self.grabs.load(Ordering::SeqCst), 0);
    }
}

/// The probe's phases, with the new wheel cursor and details. The oracle
/// counts the release after a stray one (which follows earlier padding
/// presses) as a click; here it needs a fresh press, so that phase keeps
/// the stray release's state.
const ORACLE: &[(&str, &str)] = &[
    (
        "initial",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=1/BIG0319 detail=BIG0319",
    ),
    (
        "virgin-content-release",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=1/BIG0319 detail=BIG0319",
    ),
    (
        "reset-after-virgin",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=1/BIG0319 detail=BIG0319",
    ),
    (
        "content-wheel-down",
        "first=3/BIG0317 last=38/BIG0282 visible_cursor=3/BIG0317 detail=BIG0317",
    ),
    (
        "content-wheel-up",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=3/BIG0317 detail=BIG0317",
    ),
    (
        "padding-wheel-down",
        "first=3/BIG0317 last=38/BIG0282 visible_cursor=3/BIG0317 detail=BIG0317",
    ),
    (
        "padding-wheel-up",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=3/BIG0317 detail=BIG0317",
    ),
    (
        "old-thumb-press",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=1/BIG0319 detail=BIG0319",
    ),
    (
        "old-thumb-motion",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=1/BIG0319 detail=BIG0319",
    ),
    (
        "old-thumb-release",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=1/BIG0319 detail=BIG0319",
    ),
    (
        "old-track-below-press",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=1/BIG0319 detail=BIG0319",
    ),
    (
        "old-track-below-release",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=1/BIG0319 detail=BIG0319",
    ),
    (
        "stray-padding-release",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=1/BIG0319 detail=BIG0319",
    ),
    (
        "unpaired-content-release-after-padding",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=1/BIG0319 detail=BIG0319",
    ),
    (
        "reset-after-stray",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=1/BIG0319 detail=BIG0319",
    ),
    (
        "different-content-press",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=1/BIG0319 detail=BIG0319",
    ),
    (
        "different-content-release",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=5/BIG0315 detail=BIG0315",
    ),
    (
        "same-row-padding-press",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=5/BIG0315 detail=BIG0315",
    ),
    (
        "same-row-padding-release",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=5/BIG0315 detail=BIG0315",
    ),
    (
        "same-row-content-press",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=5/BIG0315 detail=BIG0315",
    ),
    (
        "same-row-content-release",
        "first=1/BIG0319 last=41/BIG0279 visible_cursor=5/BIG0315 detail=-",
    ),
    (
        "same-row-content-reopen",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=5/BIG0315 detail=BIG0315",
    ),
    (
        "padding-to-content-motion",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=5/BIG0315 detail=BIG0315",
    ),
    (
        "padding-to-content-release",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=8/BIG0312 detail=BIG0312",
    ),
    (
        "content-to-padding-motion",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=8/BIG0312 detail=BIG0312",
    ),
    (
        "content-to-padding-release",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=8/BIG0312 detail=BIG0312",
    ),
    (
        "content-to-content-motion",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=8/BIG0312 detail=BIG0312",
    ),
    (
        "content-to-content-release",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=7/BIG0313 detail=BIG0313",
    ),
    (
        "g",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=1/BIG0319 detail=BIG0319",
    ),
    (
        "G",
        "first=6/BIG0314 last=41/BIG0279 visible_cursor=41/BIG0279 detail=BIG0279",
    ),
    (
        "collapse",
        "first=1/BIG0319 last=21/BIG0299 visible_cursor=1/BIG0319 detail=BIG0319",
    ),
];

#[tokio::test]
async fn the_oracle_phases_without_a_visible_bar() {
    for no_color in [false, true] {
        oracle_phases(no_color).await;
    }
}

async fn oracle_phases(no_color: bool) {
    use MouseButton::Left;
    use MouseEventKind::{Down, Drag, Moved, ScrollDown, ScrollUp, Up};
    let mut f = big(no_color).await;
    let y = f.header() + 1;
    let age = f.age_and_blank_padding();
    let (x, c) = (PAD, CONTENT);
    let mut got = Vec::new();
    let mut state = |f: &mut Fixture, phase: &'static str| {
        let state = f.state();
        assert_eq!(f.age_and_blank_padding(), age, "{phase}: Age moved");
        got.push((phase, state));
    };
    state(&mut f, "initial");
    f.pointer(Up(Left), c, y + 4);
    state(&mut f, "virgin-content-release");
    f.press(KeyCode::Char('g'));
    state(&mut f, "reset-after-virgin");
    f.pointer(ScrollDown, c, y + 5);
    state(&mut f, "content-wheel-down");
    f.pointer(ScrollUp, c, y + 5);
    state(&mut f, "content-wheel-up");
    f.pointer(ScrollDown, x, y + 5);
    state(&mut f, "padding-wheel-down");
    f.pointer(ScrollUp, x, y + 5);
    state(&mut f, "padding-wheel-up");
    // Return to the oracle's starting row for the non-wheel phases.
    f.press(KeyCode::Home);
    f.pointer(Moved, x, y);
    f.pointer(Down(Left), x, y);
    state(&mut f, "old-thumb-press");
    f.pointer(Drag(Left), x, y + 5);
    state(&mut f, "old-thumb-motion");
    f.pointer(Up(Left), x, y + 5);
    state(&mut f, "old-thumb-release");
    f.pointer(Down(Left), x, y + 34);
    state(&mut f, "old-track-below-press");
    f.pointer(Up(Left), x, y + 34);
    state(&mut f, "old-track-below-release");
    f.pointer(Up(Left), x, y);
    state(&mut f, "stray-padding-release");
    f.pointer(Up(Left), c, y + 4);
    state(&mut f, "unpaired-content-release-after-padding");
    f.press(KeyCode::Char('g'));
    state(&mut f, "reset-after-stray");
    f.pointer(Down(Left), c, y + 4);
    state(&mut f, "different-content-press");
    f.pointer(Up(Left), c, y + 4);
    state(&mut f, "different-content-release");
    f.pointer(Down(Left), x, y + 4);
    state(&mut f, "same-row-padding-press");
    f.pointer(Up(Left), x, y + 4);
    state(&mut f, "same-row-padding-release");
    f.pointer(Down(Left), c, y + 4);
    state(&mut f, "same-row-content-press");
    f.pointer(Up(Left), c, y + 4);
    state(&mut f, "same-row-content-release");
    f.click(c, y + 4);
    state(&mut f, "same-row-content-reopen");
    f.pointer(Down(Left), x, y + 2);
    f.pointer(Drag(Left), c, y + 7);
    state(&mut f, "padding-to-content-motion");
    f.pointer(Up(Left), c, y + 7);
    state(&mut f, "padding-to-content-release");
    f.pointer(Down(Left), c, y + 3);
    f.pointer(Drag(Left), x, y + 8);
    state(&mut f, "content-to-padding-motion");
    f.pointer(Up(Left), x, y + 8);
    state(&mut f, "content-to-padding-release");
    f.pointer(Down(Left), c, y + 2);
    f.pointer(Drag(Left), c, y + 6);
    state(&mut f, "content-to-content-motion");
    f.pointer(Up(Left), c, y + 6);
    state(&mut f, "content-to-content-release");
    f.press(KeyCode::Char('g'));
    state(&mut f, "g");
    f.press(KeyCode::Char('G'));
    state(&mut f, "G");
    f.press(KeyCode::Char('-'));
    state(&mut f, "collapse");
    let want: Vec<_> = ORACLE
        .iter()
        .map(|&(phase, state)| {
            let limit = if phase == "collapse" { "21" } else { "41" };
            (phase, format!("{state} limit={limit} of 320"))
        })
        .collect();
    assert_eq!(got, want, "no_color={no_color}");
    f.untouched();
}

/// The wheel scrolls two rows over any part of the table. The cursor
/// follows the top edge only when overtaken; a reverse scroll keeps it.
#[tokio::test]
async fn the_wheel_keeps_the_cursor_visible_and_stops_at_the_ends() {
    use MouseEventKind::{ScrollDown, ScrollLeft, ScrollRight, ScrollUp};
    let mut f = big(false).await;
    let y = f.header();
    let wheel = |f: &mut Fixture, kind, column, row, first: &str, hash: &str| {
        f.pointer(kind, column, row);
        assert_eq!(f.first_position(), first, "{kind:?} at {column},{row}");
        assert_eq!(f.details().as_deref(), Some(hash));
    };
    wheel(&mut f, ScrollUp, CONTENT, y + 5, "1", "BIG0319");
    wheel(&mut f, ScrollDown, CONTENT, y, "3", "BIG0317");
    wheel(&mut f, ScrollDown, PAD, y + 20, "5", "BIG0315");
    wheel(&mut f, ScrollDown, 0, y + 36, "6", "BIG0314");
    wheel(&mut f, ScrollDown, CONTENT, y + 36, "6", "BIG0314");
    for modifiers in [KeyModifiers::SHIFT, KeyModifiers::CONTROL] {
        f.pointer_with(ScrollUp, CONTENT, y + 5, modifiers);
        assert_eq!(f.first_position(), "6", "{modifiers:?}");
    }
    for kind in [ScrollLeft, ScrollRight] {
        wheel(&mut f, kind, CONTENT, y + 5, "6", "BIG0314");
    }
    // The details pane and the query row.
    wheel(&mut f, ScrollUp, CONTENT, y + 38, "6", "BIG0314");
    wheel(&mut f, ScrollUp, CONTENT, 1, "6", "BIG0314");
    wheel(&mut f, ScrollUp, PAD, y + 3, "4", "BIG0314");
    wheel(&mut f, ScrollUp, PAD, y + 3, "2", "BIG0314");
    wheel(&mut f, ScrollUp, PAD, y + 3, "1", "BIG0314");
    wheel(&mut f, ScrollDown, CONTENT, y + 3, "3", "BIG0314");
    f.press(KeyCode::Char('j'));
    assert_eq!(f.first_position(), "3");
    assert_eq!(f.details().as_deref(), Some("BIG0313"));
    f.press(KeyCode::Home);
    // The query keeps focus and its draft when the cursor has to move.
    f.press(KeyCode::Char('/'));
    f.app.event(Event::Paste("unsent draft".into())).unwrap();
    assert!(f.query_focused());
    let query = f.paint()[1].clone();
    wheel(&mut f, ScrollDown, CONTENT, y + 5, "3", "BIG0317");
    assert!(f.query_focused());
    assert_eq!(f.paint()[1], query);
    f.press(KeyCode::Esc);
    f.press(KeyCode::Char('-'));
    f.press(KeyCode::Char('-'));
    let age = f.age_and_blank_padding();
    f.pointer(ScrollDown, CONTENT, y + 5);
    assert_eq!(f.first_position(), "1", "nothing to scroll");
    assert!(f.paint().iter().any(|l| l.contains("1 of 320")));
    f.press(KeyCode::Char('+'));
    assert_eq!(f.age_and_blank_padding(), age);
    f.untouched();
}

#[tokio::test]
async fn the_header_tracks_the_rendered_view_even_when_the_cursor_stays_put() {
    use MouseEventKind::{ScrollDown, ScrollUp};
    for no_color in [false, true] {
        let mut f = big(no_color).await;
        for width in [80, 100, 120, 160] {
            f.app.event(Event::Resize(width, 16)).unwrap();
            f.screen.backend_mut().resize(width, 16);
            f.press(KeyCode::Home);
            let y = f.header() + 1;
            let check = |f: &mut Fixture, first: u16, cursor: u16| {
                let lines = f.paint();
                let last = first + 4;
                let position = format!("row {cursor}/41 · view {first}–{last}");
                assert!(
                    lines[2].contains("s quality") && lines[0].contains(&position),
                    "{width}: {}",
                    lines[0]
                );
                for row in first..=last {
                    let screen_row = y + row - first;
                    let text = &lines[usize::from(screen_row)];
                    assert_eq!(text.split_whitespace().next().unwrap(), row.to_string());
                    let cell = &f.screen.backend().buffer()[(2, screen_row)];
                    let marked = if no_color {
                        cell.modifier.contains(Modifier::REVERSED)
                    } else {
                        cell.bg == Color::DarkGray
                    };
                    assert_eq!(marked, row == cursor, "{width}: {text}");
                }
                assert_eq!(f.details(), Some(format!("BIG{:04}", 320 - cursor)));
            };
            check(&mut f, 1, 1);
            f.pointer(ScrollDown, CONTENT, y);
            check(&mut f, 3, 3);
            f.pointer(ScrollUp, CONTENT, y);
            check(&mut f, 1, 3);
            f.press(KeyCode::End);
            check(&mut f, 37, 41);
            f.pointer(ScrollUp, CONTENT, y);
            check(&mut f, 35, 39);
            f.pointer(ScrollDown, CONTENT, y);
            check(&mut f, 37, 39);
        }
        f.untouched();
    }
}

#[tokio::test]
async fn a_wheel_interrupts_a_press_and_the_next_action_uses_the_visible_row() {
    use MouseButton::Left;
    use MouseEventKind::{Down, ScrollDown, Up};
    let mut f = big(false).await;
    let y = f.header() + 1;
    f.pointer(Down(Left), CONTENT, y);
    f.pointer(ScrollDown, CONTENT, y);
    f.pointer(Up(Left), CONTENT, y);
    assert_eq!(f.details().as_deref(), Some("BIG0317"), "no phantom toggle");
    f.untouched();
    f.press(KeyCode::Char('d'));
    let confirm = f.paint();
    assert!(confirm.iter().any(|l| l.contains("Grab 1 release?")));
    assert!(confirm.iter().any(|l| l.contains("│   3  Browse.Film.317")));
    f.press(KeyCode::Char('n'));
    f.untouched();
}

/// Cancelling a replacement search, or dismissing its failure, puts the
/// applied rows back where the wheel left them, details still open.
#[tokio::test]
async fn reverting_a_replacement_keeps_the_wheeled_viewport() {
    use MouseEventKind::ScrollDown;
    for revert in ["cancel", "failure"] {
        let mut f = big(false).await;
        let y = f.header();
        f.press(KeyCode::Char('/'));
        f.pointer(ScrollDown, CONTENT, y + 5);
        f.pointer(ScrollDown, CONTENT, y + 5);
        f.pointer(MouseEventKind::ScrollUp, CONTENT, y + 5);
        assert_eq!(f.first_position(), "3", "{revert}");
        assert!(f.query_focused());
        assert!(f.paint()[0].contains("row 5/41 · view 3–38"));
        assert_eq!(f.details().as_deref(), Some("BIG0315"));
        f.app
            .event(Event::Paste(if revert == "cancel" {
                "other".into()
            } else {
                "broken".into()
            }))
            .unwrap();
        f.press(KeyCode::Enter);
        if revert == "failure" {
            tokio::time::timeout(Duration::from_secs(30), async {
                while !f.paint().iter().any(|l| l.contains("search failed")) {
                    f.app.update().await;
                }
            })
            .await
            .expect("replacement failed");
        } else {
            assert!(f.paint().iter().any(|l| l.contains("Esc cancels")));
        }
        f.press(KeyCode::Esc);
        assert_eq!(
            f.state(),
            "first=3/BIG0317 last=38/BIG0282 visible_cursor=5/BIG0315 detail=BIG0315 limit=41 of 320",
            "{revert}"
        );
        assert!(f.paint()[0].contains("row 5/41 · view 3–38"));
        assert_eq!(f.grabs.load(Ordering::SeqCst), 0);
    }
}

/// Reports the oracle's table does not act on, or that this port leaves
/// out, neither scroll, move the cursor, toggle details, pick, nor grab:
/// motion, other buttons, stray and repeated releases, presses and
/// releases off the table, and anything a dialog or a notice covers.
#[tokio::test]
async fn pointer_input_the_table_does_not_take_does_nothing() {
    use MouseButton::{Left, Middle, Right};
    use MouseEventKind::{Down, Drag, Moved, Up};
    let mut f = big(false).await;
    let y = f.header();
    let table = |f: &mut Fixture| f.paint()[..usize::from(y) + 38].to_vec();
    let before = table(&mut f);
    let unchanged = |f: &mut Fixture, what: &str| {
        assert_eq!(table(f), before, "{what}");
    };
    for row in [y, y + 3, y + 6] {
        f.pointer(Moved, CONTENT, row);
        f.pointer(Moved, PAD, row);
    }
    unchanged(&mut f, "hover");
    f.pointer(Up(Left), PAD, y + 1);
    f.pointer(Up(Left), CONTENT, y + 6);
    f.pointer(Drag(Left), PAD, y + 20);
    f.pointer(Drag(Left), CONTENT, y + 6);
    f.pointer(Up(Left), CONTENT, y + 6);
    unchanged(&mut f, "a release or motion without a press");
    // A click's second release: the click closed the details, the second
    // release does not open them again.
    f.click(CONTENT, y + 1);
    let closed = table(&mut f);
    assert_ne!(closed, before);
    f.pointer(Up(Left), CONTENT, y + 1);
    assert_eq!(table(&mut f), closed, "a repeated release");
    f.press(KeyCode::Enter);
    unchanged(&mut f, "details again");
    for button in [Right, Middle] {
        for (column, row) in [(PAD, y + 1), (CONTENT, y + 6), (CONTENT, y + 1)] {
            f.pointer(Down(button), column, row);
            f.pointer(Drag(button), column, row + 2);
            f.pointer(Up(button), column, row + 2);
            f.pointer(Down(button), column, row);
            f.pointer(Up(button), column, row);
        }
        // Nor does another button's release end a left press.
        f.pointer(Down(button), CONTENT, y + 6);
        f.pointer(Up(Left), CONTENT, y + 6);
    }
    unchanged(&mut f, "another button");
    // The details pane, the query row, the footer, and the header row.
    for (column, row) in [(CONTENT, y + 38), (CONTENT, 1), (CONTENT, HEIGHT - 1)] {
        f.click(column, row);
        f.pointer(Down(Left), column, row);
        f.pointer(Up(Left), CONTENT, y + 6);
    }
    f.click(CONTENT, y);
    unchanged(&mut f, "off the rows");

    f.press(KeyCode::Char('?'));
    let help = f.paint();
    assert!(help.iter().any(|l| l.contains("Keyboard shortcuts")));
    for (column, row) in [(PAD, y + 1), (CONTENT, y + 6), (CONTENT, y + 1)] {
        f.click(column, row);
        f.pointer(MouseEventKind::ScrollDown, column, row);
    }
    assert_eq!(f.paint(), help, "a dialog covers the table");
    f.press(KeyCode::Esc);
    unchanged(&mut f, "after the dialog");

    // A press in progress ends at a dialog; the confirmation takes no
    // pointer input as an answer.
    f.pointer(Down(Left), CONTENT, y + 6);
    f.press(KeyCode::Char('d'));
    let confirm = f.paint();
    assert!(confirm.iter().any(|l| l.contains("Grab 1 release?")));
    f.pointer(Up(Left), CONTENT, y + 6);
    for (column, row) in [(WIDTH / 2, HEIGHT / 2), (WIDTH / 2, HEIGHT / 2 + 2)] {
        f.click(column, row);
    }
    assert_eq!(f.paint(), confirm);
    f.press(KeyCode::Char('n'));
    f.pointer(Up(Left), CONTENT, y + 6);
    unchanged(&mut f, "after cancelling");

    // A notice covers the rows under it; with the details closed it sits
    // over the table.
    f.press(KeyCode::Esc);
    f.press(KeyCode::Char('+'));
    let lines = f.paint();
    let (row, column) = lines
        .iter()
        .enumerate()
        .find_map(|(row, l)| {
            let at = l.find("showing 61 rows")?;
            Some((row, l[..at].chars().count()))
        })
        .expect("a notice");
    let (row, column) = (u16::try_from(row).unwrap(), u16::try_from(column).unwrap());
    assert!(
        lines[usize::from(row)].starts_with(&format!("  {} ", row - y)),
        "over a row"
    );
    f.click(column, row);
    f.click(column, row);
    f.pointer(MouseEventKind::ScrollDown, column, row);
    assert_eq!(f.first_position(), "1");
    assert_eq!(f.details(), None);
    f.press(KeyCode::Enter);
    assert_eq!(f.details().as_deref(), Some("BIG0319"));
    f.untouched();
}

/// A left press on the table (padding and header included) focuses it;
/// the release on a row's cells moves the cursor there or toggles the
/// details on the cursor's row. From the query the press keeps the draft.
#[tokio::test]
async fn a_release_on_a_row_selects_it_and_the_press_focuses_the_table() {
    use MouseButton::Left;
    use MouseEventKind::{Down, ScrollDown, Up};
    let mut f = big(false).await;
    let y = f.header();
    let row = |n: u16| y + 1 + n;
    // The first and last cells of a row, with modifiers.
    f.click(0, row(4));
    assert_eq!(f.details().as_deref(), Some("BIG0315"));
    f.click(PAD - 1, row(4));
    assert_eq!(f.details(), None);
    f.pointer_with(Down(Left), CONTENT, row(2), KeyModifiers::CONTROL);
    f.pointer_with(Up(Left), CONTENT, row(2), KeyModifiers::CONTROL);
    assert_eq!(f.details(), None, "the cursor moved with details closed");
    f.press(KeyCode::Enter);
    assert_eq!(f.details().as_deref(), Some("BIG0317"));
    // From a row to the header: no row.
    f.pointer(Down(Left), CONTENT, row(5));
    f.pointer(Up(Left), CONTENT, y);
    assert_eq!(f.details().as_deref(), Some("BIG0317"));
    // From the header to a row: the release's row.
    f.pointer(Down(Left), CONTENT, y);
    f.pointer(Up(Left), CONTENT, row(9));
    assert_eq!(f.details().as_deref(), Some("BIG0310"));
    // After a scroll a release addresses the row on screen.
    f.pointer(ScrollDown, CONTENT, row(0));
    assert_eq!(f.first_position(), "3");
    f.click(CONTENT, row(0));
    assert_eq!(f.details().as_deref(), Some("BIG0317"));
    assert_eq!(f.first_position(), "3");

    // From the query a press focuses the table and keeps the draft: the
    // next key moves the cursor instead of typing.
    f.press(KeyCode::Char('/'));
    f.press(KeyCode::Char('x'));
    assert!(f.query_focused());
    assert_eq!(f.paint()[1].trim(), "Search indexers:  x");
    f.pointer(Down(Left), PAD, y);
    assert!(
        !f.query_focused(),
        "a press on the padding focuses the table"
    );
    f.press(KeyCode::Char('j'));
    assert_eq!(f.details().as_deref(), Some("BIG0316"));
    f.pointer(Up(Left), PAD, y);
    assert_eq!(
        f.paint()[1].trim(),
        "/ Search indexers: x │ Ctrl+F Filter these results",
        "the draft stays when the table regains focus"
    );
    // A press off the table leaves the focus where it is.
    f.press(KeyCode::Char('/'));
    f.pointer(Down(Left), CONTENT, y + 38);
    assert!(f.query_focused());
    f.press(KeyCode::Esc);

    // Below the last row of a short table nothing is selected.
    f.press(KeyCode::Char('g'));
    for _ in 0..40 {
        f.press(KeyCode::Char('-'));
    }
    assert!(f.paint().iter().any(|l| l.contains("1 of 320")));
    f.click(CONTENT, row(3));
    assert_eq!(f.details().as_deref(), Some("BIG0319"));
    f.untouched();
}

/// Dialogs and local moves keep the scrolled viewport. Rebuilt rows and
/// changes in table height still keep the same release in sight.
#[tokio::test]
async fn a_scrolled_viewport_keeps_the_cursor_through_relayout() {
    let mut f = big(false).await;
    let y = f.header();
    let wheel = |f: &mut Fixture, notches: usize, first: &str| {
        for _ in 0..notches {
            f.paint();
            f.pointer(MouseEventKind::ScrollDown, CONTENT, y + 6);
        }
        assert_eq!(f.first_position(), first);
    };
    wheel(&mut f, 3, "6");
    f.press(KeyCode::Char('?'));
    f.press(KeyCode::Esc);
    assert_eq!(f.first_position(), "6", "a dialog keeps the viewport");
    f.press(KeyCode::Char('j'));
    assert_eq!(f.first_position(), "6", "the next row is already visible");
    assert_eq!(f.details().as_deref(), Some("BIG0313"));
    f.press(KeyCode::Char('g'));
    wheel(&mut f, 2, "5");
    f.press(KeyCode::Char('s'));
    assert_eq!(f.first_position(), "1", "a re-sort rebuilds the rows");
    f.press(KeyCode::Char('g'));
    wheel(&mut f, 2, "5");
    for (height, last) in [(HEIGHT - 6, "30"), (HEIGHT, "36")] {
        f.app.event(Event::Resize(WIDTH, height)).unwrap();
        f.screen.backend_mut().resize(WIDTH, height);
        let state = f.state();
        assert!(
            state.starts_with(&format!("first=1/BIG0319 last={last}/"))
                && state.contains("visible_cursor=5/BIG0315 detail=BIG0315"),
            "{height}: {state}"
        );
        assert!(f.paint()[0].contains(&format!("row 5/41 · view 1–{last}")));
    }
    wheel(&mut f, 1, "3");
    f.press(KeyCode::Enter);
    let state = f.state();
    assert!(
        state.starts_with("first=1/BIG0319 last=41/BIG0279 visible_cursor=5/BIG0315 detail=-"),
        "{state}"
    );
    f.press(KeyCode::Enter);
    assert_eq!(f.first_position(), "1");
    f.untouched();
}

/// An open dropdown covers only its own cells, as in the oracle: the
/// wheel over the uncovered table scrolls it with the dropdown still open,
/// and a press there closes the dropdown and focuses the table, its
/// release doing nothing; the next click selects. The dropdown itself
/// takes no pointer input, even over the table.
#[tokio::test]
async fn an_open_dropdown_covers_only_its_own_cells() {
    use MouseButton::Left;
    use MouseEventKind::{Down, ScrollDown, ScrollUp, Up};
    let mut f = big(false).await;
    f.press(KeyCode::Char('f'));
    for _ in 0..3 {
        f.press(KeyCode::Tab);
    }
    f.press(KeyCode::Down);
    let open = |f: &mut Fixture| {
        f.paint()
            .last()
            .is_some_and(|l| l.contains("Ctrl+G/Esc close dropdown"))
    };
    assert!(open(&mut f), "the sort dropdown");
    let menu = f.state();
    assert!(
        menu.starts_with("first=1/BIG0319 last=30/BIG0290 visible_cursor=- detail=BIG0319"),
        "{menu}"
    );
    // An option drawn over a table row.
    let y = f.header();
    let lines = f.paint();
    let (row, column) = lines
        .iter()
        .enumerate()
        .find_map(|(row, l)| {
            let at = l.find("indexer")?;
            (row > usize::from(y)).then(|| (row, l[..at].chars().count()))
        })
        .expect("an option");
    let (row, column) = (u16::try_from(row).unwrap(), u16::try_from(column).unwrap());
    assert!(row > y, "over the rows");
    let drawn = f.paint();
    for kind in [ScrollDown, ScrollUp, Down(Left), Up(Left)] {
        f.pointer(kind, column, row);
    }
    f.click(column, y + 1);
    assert_eq!(f.paint(), drawn, "the dropdown takes no pointer input");

    f.pointer(ScrollDown, 20, 24);
    assert!(open(&mut f), "the wheel leaves the dropdown open");
    let wheeled = f.state();
    assert!(
        wheeled.starts_with("first=3/BIG0317 last=32/BIG0288 visible_cursor=- detail=BIG0317"),
        "{wheeled}"
    );
    assert!(f.paint()[0].contains("row 3/41 · view 3–32"));
    f.pointer(Down(Left), 20, 24);
    assert!(!open(&mut f), "a press on the table closes the dropdown");
    assert!(
        f.paint()
            .last()
            .is_some_and(|l| l.contains("Ctrl+G/Esc close filters")),
        "and focuses the table"
    );
    f.pointer(Up(Left), 20, 24);
    assert_eq!(
        f.state(),
        "first=3/BIG0317 last=32/BIG0288 visible_cursor=3/BIG0317 detail=BIG0317 limit=41 of 320",
        "focus shows the wheel's cursor; the release does nothing"
    );
    f.click(20, y + 17); // 17th visible row, position 19 after the wheel.
    let clicked = f.state();
    assert!(
        clicked.starts_with("first=3/BIG0317 last=32/BIG0288 visible_cursor=19/BIG0301"),
        "{clicked}"
    );
    f.untouched();
}

/// Keyboard movement, paging and picks start at the wheel's visible edge
/// and stop at the first and last row.
#[tokio::test]
async fn keyboard_actions_follow_the_wheeled_cursor_at_both_ends() {
    use MouseEventKind::{ScrollDown, ScrollUp};
    let mut f = big(false).await;
    let y = f.header();
    let wheel = |f: &mut Fixture, kind: MouseEventKind, notches: usize, first: &str| {
        for _ in 0..notches {
            f.paint();
            f.pointer(kind, CONTENT, y + 3);
        }
        assert_eq!(f.first_position(), first);
    };
    let ctrl = |c| Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
    wheel(&mut f, ScrollDown, 1, "3");
    f.press(KeyCode::Char('k'));
    assert!(
        f.state()
            .starts_with("first=2/BIG0318 last=37/BIG0283 visible_cursor=2/BIG0318 detail=BIG0318")
    );
    for code in [
        KeyCode::Up,
        KeyCode::Char('k'),
        KeyCode::Up,
        KeyCode::Char('g'),
        KeyCode::Home,
    ] {
        f.press(code);
        let state = f.state();
        assert!(
            state.starts_with(
                "first=1/BIG0319 last=36/BIG0284 visible_cursor=1/BIG0319 detail=BIG0319"
            ),
            "{code:?}: {state}"
        );
    }
    for page in [key(KeyCode::PageUp), ctrl('u')] {
        wheel(&mut f, ScrollDown, 1, "3");
        f.app.event(page.clone()).unwrap();
        let state = f.state();
        assert!(
            state.starts_with("first=1/BIG0319 last=36/BIG0284 visible_cursor=1/BIG0319"),
            "{page:?}: {state}"
        );
    }
    wheel(&mut f, ScrollDown, 1, "3");
    f.press(KeyCode::Char('A'));
    assert!(
        f.state()
            .starts_with("first=1/BIG0319 last=36/BIG0284 visible_cursor=3/BIG0317 detail=BIG0317")
    );

    f.press(KeyCode::Char('G'));
    assert_eq!(f.first_position(), "6");
    wheel(&mut f, ScrollUp, 1, "4");
    assert!(
        f.state().starts_with(
            "first=4/BIG0316 last=39/BIG0281 visible_cursor=39/BIG0281 detail=BIG0281"
        )
    );
    f.press(KeyCode::Char('j'));
    assert!(
        f.state().starts_with(
            "first=5/BIG0315 last=40/BIG0280 visible_cursor=40/BIG0280 detail=BIG0280"
        )
    );
    for code in [
        KeyCode::Down,
        KeyCode::Char('j'),
        KeyCode::Down,
        KeyCode::Char('G'),
        KeyCode::End,
    ] {
        f.press(code);
        let state = f.state();
        assert!(
            state.starts_with(
                "first=6/BIG0314 last=41/BIG0279 visible_cursor=41/BIG0279 detail=BIG0279"
            ),
            "{code:?}: {state}"
        );
    }
    for page in [key(KeyCode::PageDown), ctrl('d')] {
        wheel(&mut f, ScrollUp, 1, "4");
        f.app.event(page.clone()).unwrap();
        let state = f.state();
        assert!(
            state.starts_with("first=6/BIG0314 last=41/BIG0279 visible_cursor=41/BIG0279"),
            "{page:?}: {state}"
        );
    }

    // A pick on the last row repaints it in place. Picking shows the
    // selection line, and the shorter table keeps the cursor visible.
    f.press(KeyCode::Char('+'));
    f.press(KeyCode::Char('G'));
    assert_eq!(f.first_position(), "26");
    wheel(&mut f, ScrollUp, 5, "16");
    assert_eq!(f.details().as_deref(), Some("BIG0269"));
    f.press(KeyCode::End);
    f.press(KeyCode::Char(' '));
    assert!(f.paint().iter().any(|l| l.contains("1 picked")));
    assert_eq!(f.first_position(), "28");
    wheel(&mut f, ScrollUp, 5, "18");
    assert_eq!(f.details().as_deref(), Some("BIG0269"));
    f.press(KeyCode::End);
    f.press(KeyCode::Char(' '));
    assert_eq!(f.first_position(), "26", "unpicked in place");
    assert_eq!(f.details().as_deref(), Some("BIG0259"));

    // A half page, and a pick that steps the cursor, first show the row
    // the cursor leaves, then its new row.
    f.press(KeyCode::Char('g'));
    wheel(&mut f, ScrollDown, 10, "21");
    f.app.event(ctrl('d')).unwrap();
    let state = f.state();
    assert!(
        state.starts_with(
            "first=21/BIG0299 last=56/BIG0264 visible_cursor=39/BIG0281 detail=BIG0281"
        ),
        "{state}"
    );
    f.press(KeyCode::Char('g'));
    f.press(KeyCode::Char(' '));
    wheel(&mut f, ScrollDown, 5, "11");
    f.press(KeyCode::Char(' '));
    let state = f.state();
    assert!(
        state.starts_with(
            "first=11/BIG0309 last=44/BIG0276 visible_cursor=12/BIG0308 detail=BIG0308"
        ),
        "{state}"
    );
    f.press(KeyCode::Char('A'));
    f.untouched();
}

/// A full page scrolls the view a page and then moves the cursor, from a
/// wheel-scrolled view as from the cursor's own; a half page only follows
/// the cursor. Rows rebuilt from scratch start again from the top and show
/// the cursor; rows repainted in place keep the view. Use the wire probe's
/// 81 rows with the wheel keeping the cursor in sight.
#[tokio::test]
async fn a_page_scrolls_the_view_and_rebuilt_rows_start_from_the_top() {
    let mut f = big(false).await;
    let y = f.header();
    let expect = |f: &mut Fixture, step: &str, prefix: &str| {
        let state = f.state();
        assert!(state.starts_with(prefix), "{step}: {state}");
    };
    // Each key is drawn before the next, as on a terminal.
    let tap = |f: &mut Fixture, code: KeyCode| {
        f.press(code);
        f.paint();
    };
    let wheel = |f: &mut Fixture, notches: usize| {
        for _ in 0..notches {
            f.paint();
            f.pointer(MouseEventKind::ScrollDown, CONTENT, y + 3);
        }
    };
    tap(&mut f, KeyCode::Char('+'));
    tap(&mut f, KeyCode::Char('+'));
    tap(&mut f, KeyCode::Char('g'));
    for _ in 0..30 {
        tap(&mut f, KeyCode::Char('j'));
    }
    expect(
        &mut f,
        "j",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=31/BIG0289 detail=BIG0289",
    );
    tap(&mut f, KeyCode::PageDown);
    expect(
        &mut f,
        "PageDown",
        "first=37/BIG0283 last=72/BIG0248 visible_cursor=67/BIG0253 detail=BIG0253",
    );
    tap(&mut f, KeyCode::PageUp);
    expect(
        &mut f,
        "PageUp",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=31/BIG0289 detail=BIG0289",
    );
    let ctrl_d = Event::Key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    f.app.event(ctrl_d).unwrap();
    f.paint();
    expect(
        &mut f,
        "Ctrl-D",
        "first=14/BIG0306 last=49/BIG0271 visible_cursor=49/BIG0271",
    );
    tap(&mut f, KeyCode::Char('g'));
    for _ in 0..30 {
        tap(&mut f, KeyCode::Char('j'));
    }

    // From a wheel-scrolled view, both ways; the page down stops at the end.
    wheel(&mut f, 5);
    expect(
        &mut f,
        "wheel",
        "first=11/BIG0309 last=46/BIG0274 visible_cursor=31/BIG0289",
    );
    tap(&mut f, KeyCode::PageDown);
    expect(
        &mut f,
        "wheel PageDown",
        "first=46/BIG0274 last=81/BIG0239 visible_cursor=67/BIG0253",
    );
    tap(&mut f, KeyCode::PageUp);
    expect(
        &mut f,
        "wheel PageUp",
        "first=10/BIG0310 last=45/BIG0275 visible_cursor=31/BIG0289",
    );

    // Rebuilt rows: clearing picks, and a new sort, keyboard only.
    for rebuild in [KeyCode::Char('A'), KeyCode::Char('s')] {
        tap(&mut f, KeyCode::Char('G'));
        for _ in 0..20 {
            tap(&mut f, KeyCode::Char('k'));
        }
        expect(
            &mut f,
            "mid",
            "first=46/BIG0274 last=81/BIG0239 visible_cursor=61/BIG0259",
        );
        tap(&mut f, rebuild);
        expect(
            &mut f,
            &format!("{rebuild:?}"),
            "first=26/BIG0294 last=61/BIG0259 visible_cursor=61/BIG0259 detail=BIG0259",
        );
    }

    // Repainted in place: with a pick shown, picking every row keeps a
    // scrolled view; the first pick's selection line shrinks the table,
    // which shows the cursor again.
    tap(&mut f, KeyCode::Char('g'));
    wheel(&mut f, 5);
    tap(&mut f, KeyCode::Char('a'));
    expect(
        &mut f,
        "a shrinks",
        "first=11/BIG0309 last=44/BIG0276 visible_cursor=11/BIG0309 detail=BIG0309",
    );
    tap(&mut f, KeyCode::Char('A'));
    tap(&mut f, KeyCode::Char('g'));
    tap(&mut f, KeyCode::Char(' '));
    wheel(&mut f, 5);
    tap(&mut f, KeyCode::Char('a'));
    expect(
        &mut f,
        "a in place",
        "first=11/BIG0309 last=44/BIG0276 visible_cursor=11/BIG0309 detail=BIG0309",
    );
    tap(&mut f, KeyCode::Char('A'));
    expect(
        &mut f,
        "A",
        "first=1/BIG0319 last=36/BIG0284 visible_cursor=11/BIG0309 detail=BIG0309",
    );
    f.untouched();
}
