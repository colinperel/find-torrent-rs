mod tui_harness;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use crossterm::event::KeyCode;
use serde_json::json;
use std::{fs, time::Duration};
use trova::{titles::KindFilter, tui::LinkSession};
use tui_harness::{
    TuiDriver, fixtures,
    server::{FakeProwlarr, Gate},
};

fn result_at_cursor(tui: &mut TuiDriver) -> String {
    use ratatui::style::{Color, Modifier};
    let buffer = tui.buffer();
    let area = buffer.area;
    (0..area.height)
        .find(|&y| {
            (0..area.width)
                .filter(|&x| {
                    buffer[(x, y)].bg == Color::DarkGray
                        || buffer[(x, y)].modifier.contains(Modifier::REVERSED)
                })
                .count()
                > usize::from(area.width) / 2
        })
        .map(|y| (0..area.width).map(|x| buffer[(x, y)].symbol()).collect())
        .expect("expected painted result cursor")
}

fn osc52(text: &str, passthrough: bool) -> String {
    let bare = format!("\x1b]52;c;{}\x07", STANDARD.encode(text));
    if passthrough {
        format!("{bare}\x1bPtmux;\x1b{bare}\x1b\\")
    } else {
        bare
    }
}

#[tokio::test]
async fn links_work_directly_on_cursor_row_and_are_vetted_per_listing() {
    let server = FakeProwlarr::start().await;
    let mut tui = TuiDriver::builder(&server.url)
        .query("links")
        .size(140, 40)
        .build();
    tui.wait_loaded().await;
    assert!(result_at_cursor(&mut tui).contains("MAGNET"));
    // Direct c/o work without opening the details pane first.
    assert!(tui.footer().contains("c copy") && tui.footer().contains("o open"));
    tui.press_char('c');
    assert_eq!(tui.osc_text(), osc52("magnet:?xt=urn:btih:LNK1", false));
    assert!(tui.paint().contains("passkey"));
    tui.press_char('o');
    assert_eq!(tui.opened_urls, ["https://tracker.example/details/1"]);
    // Also continue to work with details open, vetted per listing.
    tui.press(KeyCode::Enter);
    for (title, copy) in [("PROXIED", None), ("DIRECT", Some(fixtures::DIRECT_URL))] {
        tui.clear_io();
        tui.press_char('j');
        assert!(result_at_cursor(&mut tui).contains(title));
        let footer = tui.footer();
        assert_eq!(footer.contains("c copy"), copy.is_some());
        assert!(!footer.contains("o open"));
        tui.press_char('c');
        tui.press_char('o');
        assert!(tui.opened_urls.is_empty());
        assert_eq!(
            tui.osc_text(),
            copy.map_or_else(String::new, |url| osc52(url, false))
        );
        let screen = tui.paint();
        for secret in [
            "btih:LNK1",
            "SECRETPASS",
            "javascript:",
            "https://tracker.example/",
        ] {
            assert!(!screen.contains(secret));
        }
    }
    assert!(server.posts().is_empty());
}

#[tokio::test]
async fn copy_payloads_and_open_fallback_depend_on_the_terminal_session() {
    let server = FakeProwlarr::start().await;
    let page = "https://tracker.example/details/1";
    for (ssh, tmux) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut tui = TuiDriver::builder(&server.url)
            .query("links")
            .size(140, 40)
            .links(LinkSession { ssh, tmux })
            .open_fails(true)
            .build();
        tui.wait_loaded().await;
        tui.press(KeyCode::Enter);
        tui.press_char('c');
        assert_eq!(
            tui.osc_text(),
            osc52("magnet:?xt=urn:btih:LNK1", ssh || tmux)
        );
        assert!(tui.paint().contains("sent to the terminal clipboard"));
        tui.clear_io();
        assert_eq!(tui.footer().contains("o copy page"), ssh);
        assert_eq!(tui.footer().contains("o open"), !ssh);
        tui.press_char('o');
        assert_eq!(tui.opened_urls, if ssh { vec![] } else { vec![page] });
        assert_eq!(tui.osc_text(), osc52(page, ssh || tmux));
        let screen = tui.paint();
        let notice = screen
            .lines()
            .filter_map(|line| line.split_once('│'))
            .filter_map(|(_, text)| text.rsplit_once('│'))
            .map(|(text, _)| text.trim())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(notice.contains("paste it into a browser"), "{screen}");
        assert!(!screen.contains(page));
    }
}

#[tokio::test]
async fn navigation_and_pick_all_stay_local_and_skip_rows_without_targets() {
    let server = FakeProwlarr::start().await;
    let mut tui = TuiDriver::builder(&server.url)
        .query("movie")
        .size(120, 34)
        .build();
    tui.wait_loaded().await;
    let calls = server.raw_search_calls();
    assert!(result_at_cursor(&mut tui).contains("GOOD"));
    tui.press_char('j');
    assert!(result_at_cursor(&mut tui).contains("SECOND"));
    tui.press_char('k');
    assert!(result_at_cursor(&mut tui).contains("GOOD"));
    tui.press_char('G');
    let bottom = result_at_cursor(&mut tui);
    tui.press_ctrl('u');
    assert!(result_at_cursor(&mut tui).contains("GOOD"));
    tui.press_ctrl('d');
    assert_eq!(result_at_cursor(&mut tui), bottom);
    tui.press_char('g');
    tui.press_char(' ');
    assert!(result_at_cursor(&mut tui).contains("SECOND"));
    assert!(tui.paint().contains("1 picked"));
    tui.press(KeyCode::Esc);
    assert!(tui.paint().contains("1 picked"));
    tui.press_char('a');
    let selected = tui.paint();
    assert!(selected.contains("not grabbable skipped"), "{selected}");
    assert!(selected.contains("2 picked"), "{selected}");
    tui.press_char('A');
    let cleared = tui.paint();
    assert!(!cleared.contains("2 picked"));
    assert!(cleared.contains("picks cleared"));
    assert_eq!(server.raw_search_calls(), calls);
    assert!(server.posts().is_empty());
}

fn query_row(tui: &mut TuiDriver) -> String {
    tui.lines().remove(1)
}

fn submit(tui: &mut TuiDriver, query: &str) {
    tui.press_char('/');
    tui.paste(query);
    tui.press(KeyCode::Enter);
}

#[tokio::test]
async fn printable_bindings_are_text_in_every_editor_and_control_g_is_back() {
    let server = FakeProwlarr::start().await;
    let mut tui = TuiDriver::builder(&server.url)
        .query("movie")
        .size(190, 40)
        .build();
    tui.wait_loaded().await;
    let calls = server.raw_search_calls();
    let printable = "jkgGz aAdD0Lcofpslxemvtb+-r/?q";
    tui.press_char('/');
    tui.type_text(printable);
    assert!(query_row(&mut tui).contains(printable));
    assert!(!tui.app.exiting());
    assert!(tui.footer().contains("Enter search"));
    tui.press_ctrl('g');
    tui.press_char('f');
    tui.type_text(printable);
    // End then Home expose the two ends of the scrolled categories editor.
    assert!(tui.paint().contains("+-r/?q"));
    tui.press(KeyCode::Home);
    assert!(tui.paint().contains("jkgGz aAdD"));
    tui.press_ctrl('g');
    tui.press_ctrl('f');
    tui.type_text(printable);
    assert!(tui.paint().contains("+-r/?q"));
    assert!(tui.paint().contains("title"));
    assert!(!tui.paint().contains("Grab 1 release?"));
    assert!(!tui.app.exiting());
    assert_eq!(server.raw_search_calls(), calls);
    assert!(server.posts().is_empty());
    assert!(tui.osc.is_empty() && tui.opened_urls.is_empty());
}

#[tokio::test]
async fn back_closes_dropdown_bar_and_details_one_step_at_a_time() {
    let server = FakeProwlarr::start().await;
    let mut tui = TuiDriver::builder(&server.url)
        .query("rich")
        .size(140, 40)
        .build();
    tui.wait_loaded().await;
    tui.press(KeyCode::Enter);
    assert!(tui.paint().contains("infohash  RRRR"));
    tui.press_char('f');
    for key in [KeyCode::Tab, KeyCode::Tab, KeyCode::Enter, KeyCode::Down] {
        tui.press(key);
    }
    assert!(tui.footer().contains("close dropdown"));
    tui.press_ctrl('g');
    assert!(tui.footer().contains("close filters"));
    assert!(tui.paint().contains("protocol │torrent"));
    tui.press(KeyCode::Esc);
    assert!(tui.footer().contains("close details"));
    assert!(!tui.paint().contains("protocol │torrent"));
    tui.press(KeyCode::Esc);
    assert!(!tui.paint().contains("infohash  RRRR"));
    let before = server.searches();
    server.set_fail_searches(1);
    submit(&mut tui, "other");
    tui.until("replacement failed", |screen| {
        screen.contains("search failed")
    })
    .await;
    assert!(tui.footer().contains("restore results"));
    tui.press(KeyCode::Esc);
    assert!(query_row(&mut tui).contains("rich"));
    assert_eq!(server.searches(), before + 1);
    let gate = Gate::new();
    server.lock().search_gate = Some(gate);
    submit(&mut tui, "again");
    assert!(tui.footer().contains("cancel search"));
    tui.press_ctrl('g');
    assert!(query_row(&mut tui).contains("rich"));
    assert!(tui.paint().contains("previous results restored"));
}

#[tokio::test]
async fn grab_progress_can_hide_and_reopen_while_a_search_completes_independently() {
    let server = FakeProwlarr::start().await;
    let grab = Gate::new();
    let search = Gate::new();
    server.lock().grab_gate = Some(grab.clone());
    let mut tui = TuiDriver::builder(&server.url)
        .query("grabbable")
        .size(120, 40)
        .build();
    tui.wait_loaded().await;
    for ch in ['a', 'd'] {
        tui.press_char(ch);
    }
    assert!(tui.paint().contains("Grab 2 releases?"));
    tui.press(KeyCode::Enter);
    assert!(server.posts().is_empty());
    tui.confirm_grab();
    tui.until("progress sent", |screen| screen.contains("sending"))
        .await;
    tui.press(KeyCode::Esc);
    server.lock().search_gate = Some(search.clone());
    submit(&mut tui, "other");
    let waiting = tui.paint();
    assert!(
        waiting.contains("searching") && waiting.contains("grabbing"),
        "{waiting}"
    );
    assert!(tui.footer().contains("d progress"));
    tui.press_char('d');
    assert!(tui.paint().contains("batch keeps running"));
    tui.press(KeyCode::Esc);
    grab.release();
    // A running search paints progress in place of the stored result, so
    // observe completion via its footer ("d progress" disappears). After the
    // search lands, the newer grab result must be the visible status without
    // another POST.
    let completed = tui
        .until("grab done during replacement", |screen| {
            !screen.contains("d progress")
        })
        .await;
    assert!(!completed.contains("picks cleared"), "{completed}");
    assert!(
        completed.contains("searching") && tui.footer().contains("cancel search"),
        "{completed}"
    );
    search.release();
    let landed = tui.wait_loaded().await;
    assert!(landed.contains("2 grabbed"), "{landed}");
    tui.press_char('D');
    assert!(tui.paint().contains("Flagged.Film.2012.1080p.GOOD"));
    assert!(tui.paint().contains("Movie.2012.720p.SECOND"));
    tui.press(KeyCode::Enter);
    assert!(!tui.paint().contains("Flagged.Film.2012.1080p.GOOD"));
    let posts = server.posts();
    assert_eq!(posts.len(), 2);
    assert_eq!(posts[0]["guid"], "magnet:?xt=urn:btih:AAAA");
    assert_eq!(posts[1]["guid"], "magnet:?xt=urn:btih:BBBB");
    assert_eq!(server.search_queries(), ["grabbable", "other"]);
}

#[tokio::test]
async fn history_picker_casefolds_preserves_draft_and_executes_the_highlight() {
    let server = FakeProwlarr::start().await;
    let root = tempfile::tempdir().unwrap();
    let history = root.path().join("history.json");
    std::fs::write(
        &history,
        r#"["Straße Classic","STRASSE [today]","unrelated"]"#,
    )
    .unwrap();
    let mut tui = TuiDriver::builder(&server.url)
        .query("movie")
        .history(history)
        .size(140, 40)
        .build();
    tui.wait_loaded().await;
    let calls = server.searches();
    tui.press_char('/');
    tui.paste("  strasse ");
    tui.press_ctrl('r');
    let picker = tui.paint();
    assert!(
        picker.contains("Search history")
            && picker.contains("Straße Classic")
            && picker.contains("STRASSE [today]"),
        "{picker}"
    );
    assert!(!picker.contains("unrelated"));
    tui.press(KeyCode::Down);
    tui.press(KeyCode::Up);
    tui.press(KeyCode::Esc);
    assert!(query_row(&mut tui).contains("  strasse"));
    tui.resize(80, 24);
    let footer = tui.footer();
    for hint in [
        "Enter search",
        "Ctrl+R history",
        "Ctrl+G/Esc leave box",
        "Ctrl+Q quit",
    ] {
        assert!(footer.contains(hint), "missing {hint}: {footer}");
    }
    assert_eq!(server.searches(), calls);
    tui.press(KeyCode::Esc);
    tui.press_ctrl('r');
    assert!(tui.paint().contains("Search history"));
    // From newest (movie) through unrelated to the two matching entries.
    tui.press_ctrl('n');
    tui.press_ctrl('n');
    tui.press_ctrl('n');
    tui.press_ctrl('p');
    tui.press(KeyCode::Tab);
    tui.press(KeyCode::Enter);
    tui.wait_loaded().await;
    assert!(query_row(&mut tui).contains("STRASSE [today]"));
    assert_eq!(server.search_queries(), ["movie", "STRASSE [today]"]);
}

#[tokio::test]
async fn help_scrolls_dismisses_and_quit_remains_a_body_binding() {
    let server = FakeProwlarr::start().await;
    let mut tui = TuiDriver::builder(&server.url)
        .query("movie")
        .size(80, 24)
        .build();
    tui.wait_loaded().await;
    tui.press_char('?');
    let top = tui.paint();
    assert!(top.contains("Keyboard shortcuts"));
    tui.press(KeyCode::End);
    let end = tui.paint();
    assert_ne!(top, end);
    assert!(end.contains("Not grabbable"));
    tui.press(KeyCode::Enter);
    assert!(!tui.paint().contains("Keyboard shortcuts"));
    tui.press_char('?');
    tui.press(KeyCode::Esc);
    assert!(!tui.paint().contains("Keyboard shortcuts"));
    tui.press_char('q');
    assert!(tui.app.exiting());
}

#[tokio::test]
async fn folded_encode_picks_keep_their_numbers_and_send_only_the_confirmed_targets() {
    let server = FakeProwlarr::start().await;
    let gate = Gate::new();
    server.lock().grab_gate = Some(gate.clone());
    let mut tui = TuiDriver::builder(&server.url)
        .query("links")
        .size(140, 40)
        .build();
    tui.wait_loaded().await;
    let requests = server.raw_search_calls();
    tui.press_char('j');
    let alternate = result_at_cursor(&mut tui);
    assert!(alternate.contains("PROXIED"));
    let position = alternate.split_whitespace().next().unwrap();
    tui.press_char(' ');
    assert!(result_at_cursor(&mut tui).contains("DIRECT"));
    tui.press_char('g');
    tui.press_char('z');
    assert!(tui.paint().contains("1 version picked"));
    tui.press_char(' ');
    tui.press_char('d');
    let confirm = tui.paint();
    assert!(confirm.contains("Grab 2 releases?"));
    let folded_label = "1.1  Links.Film.2012.1080p.PROXIED";
    assert!(confirm.contains(folded_label), "{confirm}");
    assert!(!confirm.contains("Links.Film.2012.1080p.DIRECT"));
    assert!(server.posts().is_empty());
    tui.press_char('y');
    tui.until("grab running", |screen| screen.contains("sending"))
        .await;
    tui.press(KeyCode::Esc);
    tui.press_char('g');
    tui.press_char('z');
    let expanded = tui.paint();
    let alternate = expanded
        .lines()
        .find(|row| row.contains("PROXIED"))
        .unwrap();
    assert_eq!(alternate.split_whitespace().next(), Some(position));
    assert!(alternate.contains('▪'));
    tui.press_char('d');
    assert!(tui.paint().contains(folded_label));
    tui.press(KeyCode::Esc);
    gate.release();
    tui.until("batch completed", |screen| screen.contains("2 grabbed"))
        .await;
    let posts = server.posts();
    assert_eq!(posts.len(), 2);
    assert_eq!(posts[0]["guid"], "magnet:?xt=urn:btih:LNK1");
    assert_eq!(posts[1]["guid"], "https://tracker.example/details/2");
    assert_eq!(server.raw_search_calls(), requests);
}

#[tokio::test]
async fn hiding_and_refiltering_keeps_picks_and_clear_restores_browse_cue() {
    let server = FakeProwlarr::start().await;
    let root = tempfile::tempdir().unwrap();
    fixtures::make_library(root.path());
    let mut tui = TuiDriver::builder(&server.url)
        .browse(true)
        .categories(&[2000])
        .library_root(root.path())
        .size(140, 40)
        .build();
    tui.wait_loaded().await;
    tui.until("browse library cue", |screen| {
        screen.contains("1 owned — l hides them")
    })
    .await;
    let requests = server.raw_search_calls();
    assert!(result_at_cursor(&mut tui).contains("GOOD"));
    tui.press_char(' ');
    assert!(tui.paint().contains("1 picked"));
    assert!(!tui.paint().contains("l hides them"));
    tui.press_char('l');
    assert!(!tui.paint().contains("GOOD"));
    tui.press_char('l');
    assert!(
        tui.paint()
            .lines()
            .any(|row| row.contains('▪') && row.contains("GOOD"))
    );
    tui.press_ctrl('f');
    tui.type_text("SECOND");
    assert!(!tui.paint().contains("GOOD"));
    tui.press(KeyCode::Esc);
    tui.press_char('0');
    assert!(
        tui.paint()
            .lines()
            .any(|row| row.contains('▪') && row.contains("GOOD"))
    );
    tui.press_char('A');
    assert!(tui.paint().contains("1 owned — l hides them"));
    assert!(!tui.paint().contains("1 picked"));
    assert_eq!(server.raw_search_calls(), requests);
    assert!(server.posts().is_empty());
}

#[tokio::test]
async fn local_keys_do_not_retry_and_browse_uses_the_category_draft() {
    let server = FakeProwlarr::start().await;
    let mut tui = TuiDriver::builder(&server.url)
        .query("Severance S02")
        .kind(KindFilter::All)
        .size(140, 40)
        .build();
    tui.wait_loaded().await;
    let requests = server.raw_search_calls();
    let local_keys = [
        ('p', "p any"),
        ('s', "Size▼"),
        ('x', "showing suspect"),
        ('e', "showing foreign"),
        ('m', "m packs"),
        ('v', "v 2160p"),
    ];
    for (key, label) in local_keys {
        let before = tui.paint();
        assert!(
            !before.contains(label),
            "{key} label {label:?} was already present before press:\n{before}"
        );
        tui.press_char(key);
        let screen = tui.paint();
        assert!(screen.contains(label), "{key}: {screen}");
    }
    let before_l = tui.paint();
    assert!(before_l.contains("showing owned"), "{before_l}");
    tui.press_char('l');
    let before_reset = tui.paint();
    assert!(!before_reset.contains("showing owned"), "{before_reset}");
    for (_, label) in local_keys {
        assert!(
            before_reset.contains(label),
            "expected {label:?} before 0:\n{before_reset}"
        );
    }
    tui.press_char('0');
    let after_reset = tui.paint();
    assert!(
        after_reset.contains("showing owned"),
        "0 should restore showing owned:\n{after_reset}"
    );
    for (_, label) in local_keys {
        assert!(
            !after_reset.contains(label),
            "0 should clear {label:?}:\n{after_reset}"
        );
    }
    assert!(!after_reset.contains("all seasons"), "{after_reset}");
    tui.press_char('t');
    let after_t = tui.paint();
    assert!(after_t.contains("all seasons"), "{after_t}");
    assert!(after_t.contains("showing every season"), "{after_t}");
    assert!(
        !after_t.contains("library check is not configured"),
        "{after_t}"
    );
    tui.press_char('L');
    assert!(tui.paint().contains("library check is not configured"));
    assert_eq!(server.raw_search_calls(), requests);
    tui.press_char('r');
    tui.wait_loaded().await;
    assert_eq!(server.search_queries(), ["Severance S02", "Severance S02"]);
    tui.press_char('b');
    assert!(query_row(&mut tui).contains("Severance S02"));
    tui.press(KeyCode::Enter);
    assert!(tui.paint().contains("browse requires categories"));
    tui.type_text("movies");
    tui.press(KeyCode::Enter);
    tui.wait_loaded().await;
    let calls = server.search_params();
    assert_eq!(calls.len(), 3);
    assert!(calls[2].get("query").is_none_or(|query| query == &[""]));
    assert_eq!(calls[2]["categories"], ["2000"]);
    assert!(server.posts().is_empty());
}

#[tokio::test]
async fn show_count_changes_use_cached_rows() {
    let server = FakeProwlarr::start().await;
    let mut tui = TuiDriver::builder(&server.url)
        .query("big")
        .size(120, 30)
        .build();
    let baseline = tui.wait_loaded().await;
    let calls = server.raw_search_calls();
    let count = |screen: &str| -> usize {
        screen
            .lines()
            .find_map(|line| {
                let (n, _) = line.trim().split_once(" of ")?;
                n.parse().ok()
            })
            .unwrap()
    };
    let initial = count(&baseline);
    // Default TUI shows all rows beyond viewport height without capping.
    assert!(
        initial > 30,
        "expected uncapped scrolling rows, got {initial}"
    );
    assert!(baseline.contains(&format!("row 1/{initial}")));
    // `-` establishes an explicit cap and `+` widens it using cached rows.
    tui.press_char('-');
    let narrowed = count(&tui.paint());
    assert!(narrowed < initial);
    tui.press_char('+');
    let widened = count(&tui.paint());
    assert!(widened > narrowed);
    assert_eq!(server.raw_search_calls(), calls);
}

#[tokio::test]
async fn up_next_shows_schedule_cancels_a_ready_queue_and_opens_cached_results() {
    let server = FakeProwlarr::start().await;
    let root = tempfile::tempdir().unwrap();
    let show = root.path().join("TV Shows/Alpha");
    fs::create_dir_all(&show).unwrap();
    fs::create_dir_all(root.path().join("Movies")).unwrap();
    fs::write(show.join("Alpha S01E01.mkv"), []).unwrap();
    {
        let mut state = server.lock();
        state.indexer_payload = Some(json!([{"id":1,"name":"Fixture","enable":true}]));
        state.tvmaze_catalog = vec![
            json!({"id":7,"name":"Alpha","status":"Running","_embedded":{"episodes":[
                {"season":1,"number":1,"airdate":"2020-01-01"},
                {"season":1,"number":2,"airdate":"2020-01-02"},
            {"season":1,"number":3,"airdate":"2099-01-01"}
            ]}}),
        ];
        state.search_payloads.insert("1".into(), json!([
            {"title":"Alpha S01E02 1080p WEB-DL ENG","protocol":"torrent","seeders":30,"guid":"good","indexerId":1},
            {"title":"Alpha S01E04 2160p WEB-DL ENG","protocol":"torrent","seeders":100,"guid":"other","indexerId":1}
        ]));
    }
    let mut tui = TuiDriver::builder(&server.url)
        .library_root(root.path())
        .tvmaze(server.tvmaze_url())
        .size(120, 40)
        .build();
    tui.until("indexed fixture", |screen| {
        screen.contains("library index ready")
    })
    .await;
    tui.press_ctrl('n');
    assert!(tui.paint().contains("Up Next"));
    tui.press_char('r');
    let schedule = tui
        .until("schedule checked", |screen| {
            screen.contains("Schedule check complete")
        })
        .await;
    assert!(schedule.contains("READY Alpha · S01E02"));
    tui.press_char('i');
    let details = tui.paint();
    assert!(
        details.contains("Ctrl+G/Esc or Enter back") && details.contains("2099-01-01"),
        "{details}"
    );
    tui.press(KeyCode::Esc);
    assert!(server.posts().is_empty() && server.raw_search_calls().is_empty());
    let gate = Gate::new();
    server.lock().search_gate = Some(gate.clone());
    let started = server.search_started.notified();
    tui.press_char('a');
    tokio::time::timeout(Duration::from_secs(5), started)
        .await
        .unwrap();
    tui.press_ctrl('g');
    assert!(tui.paint().contains("Search cancelled"));
    gate.release();
    tui.press_char('a');
    tui.until("ready search completed", |screen| {
        screen.contains("Search complete")
    })
    .await;
    let query_count = server.raw_search_calls().len();
    tui.press(KeyCode::Enter);
    assert!(query_row(&mut tui).contains("Alpha S01E02"));
    let cached = tui.paint();
    assert!(cached.contains("1 not exact episode"), "{cached}");
    assert!(!cached.contains("S01E04"));
    assert_eq!(server.raw_search_calls().len(), query_count);
    assert!(server.posts().is_empty());
    assert!(
        server
            .lock()
            .requests
            .iter()
            .filter(|r| r.path.starts_with("/tvmaze/"))
            .all(|r| !r.headers.contains_key("x-api-key"))
    );
}

#[tokio::test]
async fn completed_grab_survives_failed_replacement_restore_and_cancel() {
    let server = FakeProwlarr::start().await;
    let mut tui = TuiDriver::builder(&server.url)
        .query("grabbable")
        .size(80, 24)
        .build();
    tui.wait_loaded().await;
    let grab = Gate::new();
    let search = Gate::new();
    server.lock().grab_gate = Some(grab.clone());
    server.lock().search_gate = Some(search.clone());
    server.set_fail_searches(1);
    let started = server.grab_started.notified();
    tui.press_char('a');
    tui.confirm_grab();
    tokio::time::timeout(Duration::from_secs(5), started)
        .await
        .unwrap();
    assert!(tui.paint().contains("Grabbing…"));
    tui.press(KeyCode::Esc);
    submit(&mut tui, "replacement");
    assert!(tui.footer().contains("cancel"));
    grab.release();
    let completed = tui
        .until("foreground completed the grab", |screen| {
            !screen.contains("d progress")
        })
        .await;
    assert!(!completed.contains("picks cleared"), "{completed}");
    search.release();
    let failure = tui
        .until("replacement failed", |screen| {
            screen.contains("search failed")
        })
        .await;
    assert!(failure.contains("✓ 2 grabbed"), "{failure}");
    tui.press(KeyCode::Esc);
    let dismissed = tui.paint();
    assert!(dismissed.contains("✓ 2 grabbed"), "{dismissed}");
    assert!(!dismissed.contains("picked"), "{dismissed}");
    assert!(query_row(&mut tui).contains("grabbable"));
    server.lock().search_gate = Some(Gate::new());
    submit(&mut tui, "cancelled replacement");
    tui.press_ctrl('g');
    let restored = tui.paint();
    assert!(restored.contains("✓ 2 grabbed"), "{restored}");
    assert!(
        restored.contains("search cancelled — previous results restored"),
        "{restored}"
    );
    assert_eq!(server.posts().len(), 2);
}

#[tokio::test]
async fn failed_grab_status_and_report_are_safe_at_narrow_widths() {
    let server = FakeProwlarr::start().await;
    {
        let mut state = server.lock();
        state
            .fail_grab_guids
            .insert("magnet:?xt=urn:btih:AAAA".to_owned());
        state.grab_fail_message = "private-upstream-body".to_owned();
    }
    let mut tui = TuiDriver::builder(&server.url)
        .query("grabbable")
        .size(80, 24)
        .build();
    tui.wait_loaded().await;
    tui.press_char('a');
    tui.confirm_grab();
    let complete = tui
        .until("failed batch completed", |screen| {
            screen.contains("Grab complete with failures")
        })
        .await;
    assert!(complete.contains("HTTP 500"), "{complete}");
    assert!(!complete.contains("private-upstream-body"));
    assert_eq!(server.posts().len(), 2);
    tui.until("foreground completed the grab", |screen| {
        screen.contains("picks cleared")
    })
    .await;
    tui.press(KeyCode::Enter);
    let screen = tui.paint();
    assert!(
        screen
            .lines()
            .any(|line| line.contains("1 grabbed") && line.contains("1 failed")),
        "{screen}"
    );
    assert!(!screen.contains("2 picked"));
    tui.press_char('D');
    let report = tui.paint();
    assert!(
        report.contains("Session grab log") && report.contains("HTTP 500"),
        "{report}"
    );
    assert!(!report.contains("private-upstream-body"));
    tui.press_char('D');
    assert!(!tui.paint().contains("Session grab log"));
    assert_eq!(server.posts().len(), 2);
}

#[tokio::test]
async fn protocol_toggle_notifies_when_automatic_sort_changes() {
    let server = FakeProwlarr::start().await;
    let mut tui = TuiDriver::builder(&server.url)
        .query("movie")
        .size(140, 30)
        .build();
    tui.wait_loaded().await;
    // Torrent -> Any flips automatic sort from quality to newest and explains why.
    tui.press_char('p');
    let after_any = tui.paint();
    assert!(
        after_any.contains("sort → newest (protocol any) · s to change"),
        "{after_any}"
    );
    // Cycling back through Usenet -> Torrent flips sort back to quality.
    tui.press_char('p');
    tui.press_char('p');
    let after_torrent = tui.paint();
    assert!(
        after_torrent.contains("sort → quality (protocol torrent) · s to change"),
        "{after_torrent}"
    );
}

#[tokio::test]
async fn reverting_a_replacement_search_restores_scroll_cursor_picks_and_details() {
    let server = FakeProwlarr::start().await;
    server
        .lock()
        .search_payloads
        .insert("2".into(), serde_json::json!([null]));
    let warning = "skipped 1 invalid release row";
    let mut tui = TuiDriver::builder(&server.url)
        .query("big")
        .size(120, 30)
        .build();
    tui.wait_loaded().await;
    for _ in 0..3 {
        tui.press_ctrl('d');
    }
    tui.press_char(' ');
    tui.press(KeyCode::Enter);
    let rows = |tui: &mut TuiDriver| -> Vec<String> {
        tui.lines()
            .into_iter()
            .filter(|line| line.contains("The Pirate Bay"))
            .collect()
    };
    let rank = |row: &str| row.split_whitespace().next().unwrap().to_owned();
    assert!(tui.paint().contains(warning));
    server.lock().search_payloads.clear();
    let applied = rows(&mut tui);
    let cursor = result_at_cursor(&mut tui);
    assert!(!applied.is_empty());
    assert!(!applied.iter().any(|row| rank(row) == "1"), "{applied:?}");
    let assert_restored = |tui: &mut TuiDriver, how: &str| {
        let screen = tui.paint();
        assert!(screen.contains(warning), "{how}:\n{screen}");
        assert_eq!(rows(tui), applied, "{how}:\n{screen}");
        assert_eq!(result_at_cursor(tui), cursor, "{how}");
        assert!(screen.contains("1 picked"), "{how}:\n{screen}");
        assert!(tui.footer().contains("close details"), "{how}:\n{screen}");
    };

    let gate = Gate::new();
    server.lock().search_gate = Some(gate.clone());
    let started = server.search_started.notified();
    submit(&mut tui, "replacement");
    tokio::time::timeout(Duration::from_secs(5), started)
        .await
        .unwrap();
    assert!(tui.footer().contains("cancel search"));
    tui.press(KeyCode::Esc);
    assert_restored(&mut tui, "cancel");
    server.lock().search_gate = None;
    gate.release();

    // A failure, its failed retry, then dismissing it.
    server.lock().failing_indexers = ["1", "2"].map(String::from).into();
    submit(&mut tui, "replacement");
    tui.until("replacement failed", |s| s.contains("search failed"))
        .await;
    tui.press_char('r');
    assert!(tui.footer().contains("cancel search"));
    tui.until("retry failed", |s| s.contains("search failed"))
        .await;
    tui.press(KeyCode::Esc);
    assert_restored(&mut tui, "dismissed failure after retry");
    tui.tick_after(Duration::from_secs(10));
    tui.resize(72, 24);
    assert!(tui.paint().contains(warning));

    // A replacement that lands starts afresh.
    server.lock().failing_indexers.clear();
    submit(&mut tui, "grabbable");
    let landed = tui.wait_loaded().await;
    assert!(!landed.contains(warning), "{landed}");
    assert!(!landed.contains("picked"), "{landed}");
    assert!(result_at_cursor(&mut tui).contains("GOOD"), "{landed}");
    assert!(!tui.footer().contains("close details"));
    assert!(server.posts().is_empty());
}

#[tokio::test]
async fn cancelling_a_streaming_replacement_restores_folds_without_its_picks() {
    let server = FakeProwlarr::start().await;
    let mut tui = TuiDriver::builder(&server.url)
        .query("links")
        .size(140, 40)
        .build();
    tui.wait_loaded().await;
    tui.press_char('j');
    tui.press_char(' ');
    tui.press_char('g');
    tui.press_char('z');
    let folded = tui.paint();
    assert!(folded.contains("1 version picked"), "{folded}");
    assert!(!folded.contains("DIRECT"), "{folded}");
    let cursor = result_at_cursor(&mut tui);

    let gate = Gate::new();
    server.lock().indexer_gates.insert("2".into(), gate.clone());
    submit(&mut tui, "grabbable");
    tui.until("first indexer streamed", |s| s.contains("GOOD"))
        .await;
    tui.press_char(' ');
    let streamed = tui.paint();
    assert!(
        streamed
            .lines()
            .any(|row| row.contains('▪') && row.contains("GOOD")),
        "{streamed}"
    );
    tui.press(KeyCode::Esc);
    let restored = tui.paint();
    assert!(!restored.contains("GOOD"), "{restored}");
    assert!(!restored.contains("DIRECT"), "{restored}");
    assert!(restored.contains("1 version picked"), "{restored}");
    assert_eq!(result_at_cursor(&mut tui), cursor);
    gate.release();

    tui.press_char('d');
    let confirm = tui.paint();
    assert!(confirm.contains("Grab 1 release?"), "{confirm}");
    assert!(
        confirm.contains("PROXIED") && !confirm.contains("GOOD"),
        "{confirm}"
    );
    tui.press(KeyCode::Esc);
    assert!(server.posts().is_empty());
}

#[tokio::test]
async fn link_actions_emit_exact_osc52_in_local_ssh_and_tmux_sessions() {
    use crossterm::event::KeyCode::Enter;

    fn expected_osc(link: &str, wrapped: bool) -> Vec<u8> {
        osc52(link, wrapped).into_bytes()
    }

    let fake = FakeProwlarr::start().await;
    for (ssh, tmux, opener_fails) in [
        (false, false, false),
        (false, false, true),
        (true, false, false),
        (false, true, true),
        (true, true, false),
    ] {
        let mut driver = TuiDriver::builder(&fake.url)
            .query("links")
            .links(LinkSession { ssh, tmux })
            .open_fails(opener_fails)
            .build();
        driver.wait_loaded().await;
        // Direct c/o work on the cursor row without opening details first.
        driver.press_char('c');
        assert_eq!(
            driver.osc,
            expected_osc("magnet:?xt=urn:btih:LNK1", ssh || tmux)
        );
        assert!(driver.opened_urls.is_empty());
        driver.clear_io();
        let page = "https://tracker.example/details/1";
        driver.press_char('o');
        if ssh {
            assert!(driver.opened_urls.is_empty());
        } else {
            assert_eq!(driver.opened_urls, [page]);
        }
        if ssh || opener_fails {
            assert_eq!(driver.osc, expected_osc(page, ssh || tmux));
        } else {
            assert!(driver.osc.is_empty());
        }
        driver.clear_io();
        driver.press(Enter);
        driver.press_char('c');
        assert_eq!(
            driver.osc,
            expected_osc("magnet:?xt=urn:btih:LNK1", ssh || tmux)
        );
        assert!(driver.opened_urls.is_empty());
        driver.clear_io();
        driver.press_char('o');
        if ssh {
            assert!(driver.opened_urls.is_empty());
        } else {
            assert_eq!(driver.opened_urls, [page]);
        }
        if ssh || opener_fails {
            assert_eq!(driver.osc, expected_osc(page, ssh || tmux));
        } else {
            assert!(driver.osc.is_empty());
        }
        let screen = driver.paint();
        assert!(
            !screen.contains(page) && !screen.contains("magnet:?xt"),
            "{screen}"
        );
    }
    assert!(fake.posts().is_empty());
}

#[tokio::test]
async fn no_color_removes_palette_styles_but_not_focus_and_emphasis() {
    use crossterm::event::KeyCode::Enter;
    use ratatui::style::{Color, Modifier};

    let fake = FakeProwlarr::start().await;
    let mut frames = Vec::new();
    for no_color in [false, true] {
        let mut driver = TuiDriver::builder(&fake.url)
            .query("rich")
            .no_color(no_color)
            .size(160, 32)
            .build();
        driver.wait_loaded().await;
        driver.press(Enter);
        let screen = driver.paint();
        assert!(screen.contains("Rich.Film.2024.2160p"), "{screen}");
        let cells = &driver.buffer().content;
        assert_eq!(
            cells
                .iter()
                .any(|cell| cell.fg != Color::Reset || cell.bg != Color::Reset),
            !no_color
        );
        assert!(cells.iter().any(|cell| if no_color {
            cell.modifier.contains(Modifier::REVERSED)
        } else {
            cell.bg == Color::DarkGray
        }));
        assert!(
            cells
                .iter()
                .any(|cell| cell.modifier.contains(Modifier::BOLD))
        );
        frames.push(screen);
    }
    assert_eq!(frames[0], frames[1]);
}

#[tokio::test]
async fn closing_browse_draft_does_not_clear_the_unrelated_validation_message() {
    use crossterm::event::KeyCode::{Enter, Esc};

    let fake = FakeProwlarr::start().await;
    let mut driver = TuiDriver::builder(&fake.url).query("movie").build();
    driver.wait_loaded().await;
    let searches = fake.raw_search_calls();
    driver.press_char('b');
    let prompt = driver.paint();
    driver.press(Enter);
    let error = driver.paint();
    assert_ne!(prompt, error);
    assert!(error.contains("browse requires categories"), "{error}");
    driver.press(Esc);
    let after = driver.paint();
    assert!(after.contains("browse requires categories"), "{after}");
    assert!(!after.contains("│categories"), "{after}");
    assert_eq!(fake.raw_search_calls(), searches);
}
