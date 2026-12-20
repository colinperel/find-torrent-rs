use super::fake::{Fake, Harness, ch, ctrl, key, release, rows};
use super::*;
use crate::tui::presentation::plain;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn keymap(width: usize) -> Vec<String> {
    help_keymap(width)
        .iter()
        .map(|line| plain(line).trim_end().to_owned())
        .collect()
}

// Rich lays the groups out: side by side when both fit, else stacked.
#[test]
fn help_keymap_matches_the_oracle_layout() {
    assert_eq!(keymap(92), ORACLE_HELP_92);
    assert_eq!(keymap(60), ORACLE_HELP_60);
    let side = |w| {
        keymap(w)
            .iter()
            .any(|l| l.contains("Search & browse") && l.contains("Filter & sort"))
    };
    assert!(!side(89) && side(90), "both columns need 44 + 3 + 43 cells");
}

#[tokio::test]
async fn help_headings_do_not_style_the_opposite_column() {
    use ratatui::style::Modifier;

    let fake = Fake::start().await;
    let mut h = Harness::new(&fake, false, 120, 40);
    h.workflows.open_help();
    let buffer = h.buffer();
    let screen = h.screen();
    let (y, row) = screen
        .iter()
        .enumerate()
        .find(|(_, line)| line.contains("Navigate results"))
        .unwrap();
    let cell = |needle: &str| {
        let x = row.split_once(needle).unwrap().0.chars().count();
        &buffer[(x as u16, y as u16)]
    };
    assert!(cell("Navigate results").modifier.contains(Modifier::BOLD));
    assert!(!cell("All seasons").modifier.contains(Modifier::BOLD));
    assert!(
        !buffer
            .content
            .iter()
            .any(|c| c.modifier.contains(Modifier::UNDERLINED))
    );
}

// Oracle: test_help_groups_shortcuts_and_keeps_them_keyboard_reachable and
// test_enter_closes_the_help_dialog.
#[tokio::test]
async fn help_groups_shortcuts_scrolls_and_closes() {
    let fake = Fake::start().await;
    for (width, height) in [(80u16, 24u16), (100, 40), (120, 24), (120, 50), (236, 52)] {
        let mut h = Harness::new(&fake, false, width, height);
        h.workflows.open_help();
        let lines = h.screen();
        let rows = lines
            .iter()
            .filter(|l| l.contains('│') || l.contains('╭') || l.contains('╰'))
            .count();
        assert!(
            rows <= usize::from(height) * 9 / 10,
            "{width}x{height}: {rows}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("Keyboard shortcuts") && l.contains("close"))
        );
        let scrolls = lines.iter().any(|l| l.contains('█'));
        assert_eq!(
            lines.iter().any(|l| l.contains("↑↓ scroll")),
            scrolls,
            "{width}×{height}"
        );
        assert!(lines.iter().any(|l| l.contains("Ctrl+G/Esc close")));
        let search = lines
            .iter()
            .find(|l| l.contains("Search & browse"))
            .expect("search group");
        if width >= 120 {
            assert!(search.contains("Filter & sort"));
        }
        if width == 80 {
            assert!(!search.contains("Filter & sort"));
            assert!(!lines.iter().any(|l| l.contains("Not grabbable")));
        }
        h.press(&[key(KeyCode::End)]);
        let lines = h.screen();
        assert!(
            lines
                .iter()
                .any(|l| l.contains("Keyboard shortcuts") && l.contains("close"))
        );
        assert!(
            lines.iter().any(|l| l.contains("Not grabbable")),
            "{width}x{height}"
        );
        h.press(&[key(KeyCode::Enter)]);
        assert!(!h.workflows.is_open());
    }
}

fn history(h: &Harness) -> &HistorySearch {
    match h.workflows.modals().top() {
        Some(Modal::HistorySearch(history)) => history,
        _ => panic!("history picker is not on top"),
    }
}

// Oracle: test_ctrl_r_from_results_shows_all_history_and_escape_preserves_focus.
#[tokio::test]
async fn history_lists_newest_first_and_runs_the_chosen_query() {
    let fake = Fake::start().await;
    let mut h = Harness::new(&fake, false, 80, 24);
    let effects = h.workflows.open_history(&[], "");
    assert!(
        matches!(&effects[..], [Effect::Notify { message, .. }] if message == "query history is empty")
    );
    assert!(!h.workflows.is_open());
    let entries = ["other [bold]".to_owned(), "movie".to_owned()];
    h.workflows.open_history(&entries, "");
    assert_eq!(history(&h).options(), ["movie", "other [bold]"]);
    assert!(h.text().contains("other [bold]"));
    assert!(h.text().contains("Enter runs"));
    assert!(h.text().contains("Ctrl+G/Esc closes"));
    h.press(&[key(KeyCode::Down), key(KeyCode::Esc)]);
    assert!(!h.workflows.is_open() && h.effects.is_empty());
    h.workflows.open_history(&entries, "");
    h.press(&[key(KeyCode::Tab), key(KeyCode::Down), key(KeyCode::Enter)]);
    assert!(matches!(&h.effects[..], [Effect::RunHistoryQuery(q)] if q == "other [bold]"));
}

// Oracle: test_ctrl_r_from_query_filters_and_runs_the_highlighted_search.
#[tokio::test]
async fn history_filters_by_casefolded_substring_from_the_query_text() {
    let fake = Fake::start().await;
    let mut h = Harness::new(&fake, false, 80, 24);
    let entries = ["Die Straße", "movie", "strasse film"].map(str::to_owned);
    h.workflows.open_history(&entries, " STRASSE ");
    assert_eq!(history(&h).filter(), " STRASSE ");
    assert_eq!(history(&h).options(), ["strasse film", "Die Straße"]);
    assert_eq!(history(&h).highlighted(), Some(0));
    for (press, expected) in [
        (key(KeyCode::Down), 1),
        (key(KeyCode::Up), 0),
        (ctrl('n'), 1),
        (ctrl('p'), 0),
    ] {
        h.press(&[press]);
        assert_eq!(history(&h).highlighted(), Some(expected));
    }
    // Typing edits the filter; nothing matches, and Enter then runs nothing.
    h.press(&[ch('x')]);
    assert!(history(&h).options().is_empty() && history(&h).highlighted().is_none());
    assert!(h.text().contains("no matching queries"));
    assert!(!h.text().contains("Enter runs"));
    h.press(&[key(KeyCode::Enter)]);
    assert!(h.workflows.is_open() && h.effects.is_empty());
    h.press(&[key(KeyCode::Esc)]);
    assert!(h.effects.is_empty());
}

#[tokio::test]
async fn a_paste_is_filter_text_never_shortcut_keys() {
    let fake = Fake::start().await;
    let mut h = Harness::new(&fake, false, 80, 24);
    h.workflows
        .open_history(&["movie".to_owned(), "yes".to_owned()], "");
    h.workflows.paste("y\nq");
    assert_eq!(history(&h).filter(), "y");
    assert_eq!(history(&h).options(), ["yes"]);
    h.press(&[key(KeyCode::Esc)]);
    // In the grab confirmation a pasted "y" must not confirm.
    h.workflows
        .confirm_grab(&rows(vec![release("Film A", "a", 1)]), &|_| None);
    assert!(h.text().contains("y grab"));
    h.workflows.paste("y");
    assert!(matches!(
        h.workflows.modals().top(),
        Some(Modal::ConfirmGrab(_))
    ));
    assert!(h.workflows.grabs().reports().is_empty() && fake.posts().is_empty());
}

#[tokio::test]
async fn the_history_filter_places_the_cursor_and_others_do_not() {
    let fake = Fake::start().await;
    let mut h = Harness::new(&fake, false, 80, 24);
    let cursor = |h: &mut Harness| {
        let backend = ratatui::backend::TestBackend::new(80, 24);
        let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
        terminal.hide_cursor().expect("hide");
        let cx = h.cx;
        terminal
            .draw(|frame| h.workflows.render(frame, &cx))
            .expect("draw");
        // TestBackend keeps cursor visibility private; its Debug shows it.
        let visible = format!("{:?}", terminal.backend()).contains("cursor: true");
        use ratatui::backend::Backend;
        terminal
            .backend_mut()
            .get_cursor_position()
            .ok()
            .filter(|_| visible)
    };
    h.workflows.open_history(&["movie".to_owned()], "mo");
    let at = cursor(&mut h).expect("a cursor in the filter");
    let row = h.screen()[usize::from(at.y)].clone();
    assert!(row.contains("mo"), "{row}");
    h.press(&[key(KeyCode::Tab)]);
    assert!(
        cursor(&mut h).is_none(),
        "no cursor once the list has focus"
    );
}
fn with(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, mods)
}

fn alt(code: KeyCode) -> KeyEvent {
    with(code, KeyModifiers::ALT)
}

fn top_name(h: &Harness) -> &'static str {
    match h.workflows.modals().top() {
        None => "main",
        Some(Modal::ConfirmGrab(_)) => "confirm",
        Some(Modal::GrabProgress(_)) => "progress",
        Some(Modal::GrabLog(_)) => "log",
        Some(Modal::QuitGuard(_)) => "guard",
        Some(Modal::Help(_)) => "help",
        Some(Modal::HistorySearch(_)) => "history",
        Some(Modal::UpNext(_)) => "up-next",
        Some(Modal::ScheduleDetails(_)) => "schedule",
    }
}

/// The confirmation's button row, with the focused button marked `[…]`.
fn buttons(h: &mut Harness) -> String {
    let buffer = h.buffer();
    for y in 0..buffer.area.height {
        let row: String = (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol())
            .collect();
        if row.contains("n cancel") {
            return (0..buffer.area.width)
                .map(|x| {
                    let cell = &buffer[(x, y)];
                    let lit = cell.modifier.contains(ratatui::style::Modifier::REVERSED);
                    if lit {
                        cell.symbol().to_uppercase()
                    } else {
                        cell.symbol().to_owned()
                    }
                })
                .collect::<String>()
                .trim()
                .to_owned();
        }
    }
    panic!("no button row");
}

// R1 / oracle pilot: ConfirmGrabScreen's VerticalScroll is always a focus
// stop (Textual 7 ScrollableContainer), before the buttons. From Cancel,
// Shift+Tab focuses the body, where Enter answers nothing.
#[tokio::test]
async fn the_confirmation_body_is_a_focus_stop_even_when_it_fits() {
    let fake = Fake::start().await;
    let mut h = Harness::new(&fake, false, 80, 24);
    h.workflows
        .confirm_grab(&rows(vec![release("Film A", "a", 1)]), &|_| None);
    let Some(Modal::ConfirmGrab(confirm)) = h.workflows.modals().top() else {
        panic!()
    };
    let (sheet, _) = confirm.sheet(Rect::new(0, 0, 80, 24));
    assert!(sheet.body_len() <= sheet.body_rows(), "the body fits");
    assert!(
        buttons(&mut h).contains("N CANCEL"),
        "Cancel starts focused"
    );
    // Real terminals send Shift+Tab as BackTab with Shift.
    h.press(&[with(KeyCode::BackTab, KeyModifiers::SHIFT)]);
    let focused = buttons(&mut h);
    assert!(
        !focused.contains("N CANCEL") && !focused.contains("Y GRAB"),
        "{focused}"
    );
    h.press(&[key(KeyCode::Enter), key(KeyCode::Enter)]);
    assert_eq!(top_name(&h), "confirm");
    assert!(h.effects.is_empty() && fake.posts().is_empty());
    // Tab cycles body → Cancel → Grab → body.
    h.press(&[key(KeyCode::Tab)]);
    assert!(buttons(&mut h).contains("N CANCEL"));
    h.press(&[key(KeyCode::Tab)]);
    assert!(buttons(&mut h).contains("Y GRAB 1"));
    h.press(&[key(KeyCode::Tab), key(KeyCode::Enter)]);
    assert_eq!(top_name(&h), "confirm");
    h.press(&[ch('n')]);
    assert_eq!(top_name(&h), "main");
    assert!(fake.posts().is_empty() && h.workflows.grabs().reports().is_empty());
}

// R1: a binding takes only its own key. Textual names modified keys apart
// (alt+q, ctrl+y, shift+enter), so none of these may act.
#[tokio::test]
async fn modified_keys_do_not_trigger_plain_bindings() {
    let fake = Fake::start().await;
    let mut h = Harness::new(&fake, false, 80, 24);
    let modified = [
        alt(KeyCode::Enter),
        with(KeyCode::Enter, KeyModifiers::SHIFT),
        with(KeyCode::Enter, KeyModifiers::CONTROL),
        alt(KeyCode::Char('y')),
        ctrl('y'),
        ch('Y'),
        alt(KeyCode::Char('n')),
        alt(KeyCode::Esc),
        with(KeyCode::Esc, KeyModifiers::SHIFT),
        alt(KeyCode::Char('q')),
        ctrl('q'),
        alt(KeyCode::Char('D')),
        with(KeyCode::Char('?'), KeyModifiers::ALT),
        // Explicitly shifted lowercase letters (kitty `CSI 121;2u` decodes
        // to `y` + Shift): Textual's `shift+y`, not `y` and not `Y`.
        with(KeyCode::Char('y'), KeyModifiers::SHIFT),
        with(KeyCode::Char('n'), KeyModifiers::SHIFT),
        with(KeyCode::Char('q'), KeyModifiers::SHIFT),
        with(KeyCode::Char('d'), KeyModifiers::SHIFT),
        with(KeyCode::Char('?'), KeyModifiers::SHIFT),
        // Legacy `Q` (Q + Shift) is the key `Q`, which nothing binds.
        with(KeyCode::Char('Q'), KeyModifiers::SHIFT),
        with(KeyCode::Char('y'), KeyModifiers::SUPER),
        with(KeyCode::Enter, KeyModifiers::SUPER),
    ];
    // Confirmation with the grab button focused.
    h.workflows
        .confirm_grab(&rows(vec![release("Film A", "a", 1)]), &|_| None);
    h.press(&[key(KeyCode::Tab)]);
    assert!(buttons(&mut h).contains("Y GRAB 1"));
    h.press(&modified);
    assert_eq!(top_name(&h), "confirm");
    assert!(h.effects.is_empty() && fake.posts().is_empty());
    h.press(&[key(KeyCode::Esc)]);
    h.effects.clear();
    // Help.
    h.workflows.open_help();
    h.press(&modified);
    assert_eq!(top_name(&h), "help");
    h.press(&[ch('q')]);
    assert_eq!(top_name(&h), "main");
    // Progress, quit guard and log of a held batch.
    fake.hold_grabs();
    h.workflows
        .confirm_grab(&rows(vec![release("Film A", "a", 1)]), &|_| None);
    h.confirm();
    fake.wait_grabs(1).await;
    h.effects.clear();
    h.press(&modified);
    assert_eq!(top_name(&h), "progress");
    h.press(&[ch('q')]);
    h.press(&modified);
    assert_eq!(top_name(&h), "guard");
    assert!(!h.workflows.grabs().quit_after());
    h.press(&[key(KeyCode::Esc), key(KeyCode::Esc)]);
    h.workflows.show_log();
    h.press(&modified);
    assert_eq!(top_name(&h), "log");
    h.press(&[ch('D')]);
    assert_eq!(top_name(&h), "main");
    assert!(h.effects.is_empty(), "{:?}", h.effects);
    fake.grab_permits.add_permits(1);
    h.until(|h| !h.workflows.grabs().running()).await;
    assert_eq!(fake.posts().len(), 1);
    // History: modified Enter runs nothing; Ctrl+N / Ctrl+P still move.
    h.effects.clear();
    h.workflows
        .open_history(&["one".to_owned(), "two".to_owned()], "");
    h.press(&[
        alt(KeyCode::Enter),
        with(KeyCode::Enter, KeyModifiers::SHIFT),
        alt(KeyCode::Esc),
    ]);
    assert_eq!(top_name(&h), "history");
    h.press(&[ctrl('n')]);
    assert_eq!(history(&h).highlighted(), Some(1));
    h.press(&[ctrl('p')]);
    assert_eq!(history(&h).highlighted(), Some(0));
    assert!(h.effects.is_empty());
}

// R1 / oracle pilot: Textual's Input selects its whole value on focus, so
// the first key typed replaces the draft, at open and after Tab returns.
#[tokio::test]
async fn the_history_filter_selects_its_text_when_focused() {
    let fake = Fake::start().await;
    let mut h = Harness::new(&fake, false, 80, 24);
    let entries = ["beta", "etc", "et al"].map(str::to_owned);
    h.workflows.open_history(&entries, "et");
    // R2 / oracle: Textual's Input binds none of these chords, so the
    // selected draft stays (and the next character still replaces it).
    let ctrl_shift = KeyModifiers::CONTROL.union(KeyModifiers::SHIFT);
    h.press(&[
        with(KeyCode::Delete, KeyModifiers::SHIFT),
        with(KeyCode::Char('k'), ctrl_shift),
        with(KeyCode::Backspace, KeyModifiers::SHIFT),
        with(KeyCode::Char('u'), ctrl_shift),
        with(KeyCode::Char('w'), ctrl_shift),
        with(KeyCode::Char('d'), ctrl_shift),
        with(KeyCode::Char('x'), KeyModifiers::SHIFT),
        alt(KeyCode::Char('x')),
    ]);
    assert_eq!(history(&h).filter(), "et");
    h.press(&[ch('a')]);
    assert_eq!(history(&h).filter(), "a");
    h.press(&[key(KeyCode::Esc)]);
    h.workflows.open_history(&entries, "et");
    h.press(&[key(KeyCode::Right), ch('a')]);
    assert_eq!(history(&h).filter(), "eta");
    h.press(&[key(KeyCode::Esc)]);
    h.workflows.open_history(&entries, "et");
    h.press(&[key(KeyCode::Tab)]);
    assert!(!history(&h).filter_focused());
    h.press(&[ch('x')]);
    assert_eq!(history(&h).filter(), "et", "the list takes no text");
    h.press(&[with(KeyCode::BackTab, KeyModifiers::SHIFT), ch('x')]);
    assert!(history(&h).filter_focused());
    assert_eq!(history(&h).filter(), "x");
    assert_eq!(history(&h).highlighted(), None);
}

// R1 / Textual OptionList: arrows wrap; pages move by rendered rows.
#[tokio::test]
async fn history_arrows_wrap_and_pages_follow_rendered_rows() {
    let fake = Fake::start().await;
    let mut h = Harness::new(&fake, false, 80, 24);
    h.workflows
        .open_history(&["old".to_owned(), "mid".to_owned(), "new".to_owned()], "");
    h.press(&[key(KeyCode::Up)]);
    assert_eq!(history(&h).highlighted(), Some(2));
    h.press(&[key(KeyCode::Down)]);
    assert_eq!(history(&h).highlighted(), Some(0));
    h.press(&[key(KeyCode::Up), key(KeyCode::Enter)]);
    assert!(matches!(&h.effects[..], [Effect::RunHistoryQuery(q)] if q == "old"));
    // Long entries wrap to several rows; a page is the list's rows.
    let long: Vec<String> = (0..8)
        .map(|i| format!("{i} {}", "word ".repeat(30)))
        .collect();
    h.workflows.open_history(&long, "");
    h.press(&[key(KeyCode::Tab)]);
    let shown = h.screen();
    let list_rows = shown.iter().filter(|l| l.contains("word")).count();
    assert!(list_rows >= 6, "{shown:?}");
    h.press(&[key(KeyCode::PageDown)]);
    // Entry 7 (newest first: index 0) wraps to 3 rows at 80 columns, so a
    // page of `list_rows` rows lands on the option covering that row.
    let heights = 3;
    assert_eq!(history(&h).highlighted(), Some(list_rows / heights));
}

#[tokio::test]
async fn an_oversized_history_option_renders_stably() {
    let fake = Fake::start().await;
    let mut h = Harness::new(&fake, false, 80, 24);
    let huge = format!("START {}END", "word ".repeat(200));
    // Newest first: "short", then the huge entry.
    h.workflows.open_history(&[huge, "short".to_owned()], "");
    h.press(&[key(KeyCode::Down)]);
    assert_eq!(history(&h).highlighted(), Some(1));
    let frames: Vec<_> = (0..4).map(|_| h.screen()).collect();
    assert!(
        frames.windows(2).all(|pair| pair[0] == pair[1]),
        "{frames:#?}"
    );
}

/// Every dialog, opened on its own harness.
async fn every_dialog(fake: &Fake) -> Vec<(&'static str, Harness)> {
    let mut out = Vec::new();
    let picks = rows(
        (0..6)
            .map(|i| {
                release(
                    &format!("Film {i} {}", "long ".repeat(12)),
                    &format!("g{i}"),
                    1,
                )
            })
            .collect(),
    );
    let mut h = Harness::new(fake, false, 80, 24);
    h.workflows
        .confirm_grab(&picks, &|_| Some("Film (2020)".to_owned()));
    out.push(("confirm", h));
    let mut h = Harness::new(fake, false, 80, 24);
    h.workflows.open_help();
    out.push(("help", h));
    let mut h = Harness::new(fake, false, 80, 24);
    let entries: Vec<String> = (0..12)
        .map(|i| format!("query {i} {}", "x".repeat(i * 9)))
        .collect();
    h.workflows.open_history(&entries, "query");
    out.push(("history", h));
    fake.hold_grabs();
    let mut h = Harness::new(fake, false, 80, 24);
    h.workflows.confirm_grab(&picks, &|_| None);
    h.confirm();
    out.push(("progress", h));
    let mut h = Harness::new(fake, false, 80, 24);
    h.workflows.confirm_grab(&picks, &|_| None);
    h.confirm();
    h.workflows.quit_guarded();
    out.push(("guard", h));
    let mut h = Harness::new(fake, false, 80, 24);
    h.workflows.confirm_grab(&picks, &|_| None);
    h.confirm();
    h.press(&[key(KeyCode::Esc)]);
    h.workflows.show_log();
    out.push(("log", h));
    out
}

// R1: no dialog panics at any small size, and a frame repeats exactly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_dialog_draws_at_tiny_sizes_and_repeats_its_frame() {
    let fake = Fake::start().await;
    let mut sizes: Vec<(u16, u16)> = (1..=24)
        .flat_map(|w| (1..=8).map(move |h| (w, h)))
        .collect();
    sizes.extend([(80, 2), (20, 3), (80, 1), (200, 3), (3, 60)]);
    for (name, mut h) in every_dialog(&fake).await {
        for &(width, height) in &sizes {
            h.cx = ModalCx { width, height };
            let first = h.screen();
            let again = h.screen();
            assert_eq!(first, again, "{name} at {width}x{height}");
            // Scrolling keys at that size keep it drawable.
            h.press(&[key(KeyCode::PageDown), key(KeyCode::End)]);
            let _ = h.screen();
        }
        assert_eq!(top_name(&h), name);
    }
    fake.grab_permits.add_permits(64);
}

// R2: Textual's `Content.wrap` (Rich `divide_line`), verbatim from the
// oracle venv: `[c.plain for c in Content(text).wrap(width)]`. A long word
// folds by cells, never at `.`, `-` or `_` as release text does.
#[test]
fn widget_text_wraps_as_textual_content() {
    let y75 = "y".repeat(75);
    let cases: &[(&str, usize, &[&str])] = &[
        (
            &format!("Q00 x.{y75}"),
            59,
            &["Q00", &format!("x.{}", "y".repeat(57)), &"y".repeat(18)],
        ),
        (
            &format!("Q00 x.{y75}"),
            75,
            &["Q00", &format!("x.{}", "y".repeat(73)), "yy"],
        ),
        (
            "Alpha.Beta.Gamma-Delta_Epsilon 2160p WEB-DL",
            12,
            &["Alpha.Beta.G", "amma-Delta_E", "psilon 2160p", "WEB-DL"],
        ),
        (
            &"word  ".repeat(6),
            10,
            &["word  word", "word  word", "word  word"],
        ),
        ("ab cd", 2, &["ab", "cd"]),
        ("a  b", 1, &["a", "b"]),
        ("tail spaces    ", 6, &["tail", "spaces"]),
        (
            "Show · ready S01E04 · older gaps: S01E02 · upcoming S01E05 2026-12-10",
            20,
            &[
                "Show · ready S01E04",
                "· older gaps: S01E02",
                "· upcoming S01E05",
                "2026-12-10",
            ],
        ),
        (
            "line one\nline two is longer",
            8,
            &["line one", "line two", "is", "longer"],
        ),
        ("", 5, &[""]),
        (
            "日本語のテキスト abc",
            5,
            &["日本", "語の", "テキ", "スト", "abc"],
        ),
        ("xxxxxxx yyy", 7, &["xxxxxxx", "yyy"]),
        // R3: whole graphemes, from `Content(text).wrap(width)` too. A wide
        // grapheme straddling the edge becomes a space.
        ("👩\u{200d}💻!", 2, &["👩\u{200d}💻", "!"]),
        ("♥\u{fe0f}", 1, &[" "]),
        ("♥\u{fe0f}x", 2, &["♥\u{fe0f}", "x"]),
        (
            "♥\u{fe0f}♥\u{fe0f} ok",
            3,
            &["♥\u{fe0f}", "♥\u{fe0f}", "ok"],
        ),
        ("日本語", 1, &[" ", " ", " "]),
        ("a日本", 2, &["a", "日", "本"]),
        ("e\u{301}x", 1, &["e\u{301}", "x"]),
        ("ab👩\u{200d}💻", 3, &["ab", "👩\u{200d}💻"]),
        ("ab 日本語", 3, &["ab", "日", "本", "語"]),
        ("x日", 2, &["x", "日"]),
        ("日 ", 1, &[" ", " "]),
        ("ab  ", 2, &["ab"]),
        ("ab   cd", 3, &["ab", "cd"]),
    ];
    for &(text, width, expected) in cases {
        let lines: Vec<String> =
            chrome::wrap_content(&ratatui::text::Span::raw(text).into(), width)
                .iter()
                .map(plain)
                .collect();
        assert_eq!(lines, expected, "{text:?} at {width}");
    }
}

// R3: wrapping keeps each span's style, and a straddling glyph's space
// takes that glyph's style.
#[test]
fn widget_text_wrapping_keeps_span_styles() {
    use ratatui::style::{Style, Stylize};
    use ratatui::text::{Line, Span};
    let bold = Style::new().bold();
    let line = Line::from(vec![Span::raw("ab "), Span::styled("cd日", bold)]).italic();
    let wrapped = chrome::wrap_content(&line, 3);
    let parts: Vec<Vec<(String, Style)>> = wrapped
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| (s.content.to_string(), s.style))
                .collect()
        })
        .collect();
    assert_eq!(
        parts,
        [
            vec![("ab".to_owned(), Style::new())],
            vec![("cd".to_owned(), bold)],
            vec![("日".to_owned(), bold)],
        ]
    );
    assert!(wrapped.iter().all(|l| l.style == Style::new().italic()));
    let straddle = chrome::wrap_content(&Line::from(Span::styled("日", bold)), 1);
    assert_eq!(straddle[0].spans, [Span::styled(" ", bold)]);
}

/// The history list's cells as the terminal shows them: each glyph once,
/// the cells a wide glyph covers skipped.
fn list_cells(h: &mut Harness, x: u16, y: u16, width: u16, height: u16) -> Vec<String> {
    let buffer = h.buffer();
    (y..y + height)
        .map(|row| {
            let mut text = String::new();
            let mut column = x;
            while column < x + width {
                let symbol = buffer[(column, row)].symbol();
                text.push_str(symbol);
                column += u16::try_from(unicode_width::UnicodeWidthStr::width(symbol).max(1))
                    .expect("glyph width");
            }
            text
        })
        .collect()
}

// R3 / oracle pilot (`/tmp/ft-m4w-pilot/uniwrap.py`: Textual 7.5's
// compositor strips cropped to the list region): wide glyphs, VS16 hearts and
// accents fold by cells exactly as the oracle draws them.
#[tokio::test]
async fn history_draws_wide_glyphs_as_the_oracle() {
    let fake = Fake::start().await;
    let entries = [
        format!("a{}", "日".repeat(20)),
        format!("{} end", "♥\u{fe0f}".repeat(20)),
        "x 日本語テキスト wide".to_owned(),
        format!("Q{}", "é".repeat(40)),
    ];
    let hearts = |n| "♥\u{fe0f}".repeat(n);
    // (screen width, list region x/y/width/rows, rows the oracle draws)
    let cases = [
        (
            40,
            (6, 10, 28, 7),
            vec![
                format!("Q{}", "é".repeat(27)),
                format!("{:<28}", "é".repeat(13)),
                format!("x 日本語テキスト wide{}", " ".repeat(7)),
                hearts(14),
                format!("{} end{}", hearts(6), " ".repeat(12)),
                format!("a{} ", "日".repeat(13)),
                format!("{}{}", "日".repeat(7), " ".repeat(14)),
            ],
        ),
        (
            30,
            (5, 8, 20, 11),
            vec![
                format!("Q{}", "é".repeat(19)),
                "é".repeat(20),
                format!("é{}", " ".repeat(19)),
                "x 日本語テキスト    ".to_owned(),
                format!("wide{}", " ".repeat(16)),
                hearts(10),
                hearts(10),
                format!(" end{}", " ".repeat(16)),
                format!("a{} ", "日".repeat(9)),
                "日".repeat(10),
                format!("日{}", " ".repeat(18)),
            ],
        ),
    ];
    for (width, (x, y, w, rows), expected) in cases {
        let mut h = Harness::new(&fake, false, width, 24);
        h.workflows.open_history(&entries, "");
        assert_eq!(list_cells(&mut h, x, y, w, rows), expected, "{width}×24");
    }
}

/// The oracle pilot's history: `Q00`…`Q29`, each a space, `x.` and 75 `y`s.
fn dotted() -> Vec<String> {
    (0..30)
        .map(|i| format!("Q{i:02} x.{}", "y".repeat(75)))
        .collect()
}

/// (highlighted, first rendered row in view) after drawing.
fn history_view(h: &mut Harness) -> (Option<usize>, usize) {
    let _ = h.screen();
    (history(h).highlighted(), history(h).list().offset())
}

// R2 / oracle pilot (Textual 7.5 `OptionList._move_page`, 80×24: a 12-row
// list, 59 text cells, 3 rows per option): pages land on 4, 8, then 4.
#[tokio::test]
async fn history_pages_by_the_rows_textual_renders() {
    let fake = Fake::start().await;
    let mut h = Harness::new(&fake, false, 80, 24);
    h.workflows.open_history(&dotted(), "");
    h.press(&[key(KeyCode::Tab)]);
    assert_eq!(history_view(&mut h), (Some(0), 0));
    let mut trail = Vec::new();
    for code in [KeyCode::PageDown, KeyCode::PageDown, KeyCode::PageUp] {
        h.press(&[key(code)]);
        trail.push(history_view(&mut h));
    }
    assert_eq!(trail, [(Some(4), 3), (Some(8), 15), (Some(4), 12)]);
}

// R2 / oracle pilot: a resize keeps the scroll row (clamped), as Textual
// does; the options rewrap at the new width.
#[tokio::test]
async fn history_keeps_its_scroll_row_across_a_resize() {
    let fake = Fake::start().await;
    let mut h = Harness::new(&fake, false, 100, 24);
    h.workflows.open_history(&dotted(), "");
    h.press(&[key(KeyCode::Tab), key(KeyCode::End)]);
    assert_eq!(history_view(&mut h), (Some(29), 78));
    h.cx = ModalCx {
        width: 80,
        height: 24,
    };
    assert_eq!(history_view(&mut h), (Some(29), 78));
    assert!(
        h.text().contains("Q00"),
        "the highlighted option still shows"
    );
    // From the third page at 80×24, a larger screen clamps the scroll row.
    let mut h = Harness::new(&fake, false, 80, 24);
    h.workflows.open_history(&dotted(), "");
    h.press(&[key(KeyCode::Tab)]);
    for _ in 0..3 {
        h.press(&[key(KeyCode::PageDown)]);
    }
    assert_eq!(history_view(&mut h), (Some(12), 27));
    h.cx = ModalCx {
        width: 120,
        height: 30,
    };
    assert_eq!(history_view(&mut h), (Some(12), 15));
}

/// Rich layout at 92 columns, with the fullscreen Ctrl+G shortcut.
const ORACLE_HELP_92: &[&str] = &[
    "Search & browse                                  Filter & sort",
    "/       Focus query; Enter searches              f       Open or close filters",
    "b       Browse by category                       Ctrl+F  Filter visible titles",
    "↑↓      Recall matching queries in input         p       Change protocol",
    "Ctrl+R  Search query history                     s       Cycle sorts incl. Season",
    "Ctrl+N  Up Next for running shows                l       Hide or show owned releases",
    "↓       Pick category or indexer in field        L       Rescan libraries",
    "r       Retry or repeat request                  x       Hide or show suspect releases",
    "                                                 e       Toggle English-only results",
    "Navigate results                                 t       All seasons / query season",
    "j/↓ · k/↑      Move down / up                    m       All kinds / packs / episodes",
    "g/G            First / last row                  v       Cycle resolution",
    "Ctrl+D/Ctrl+U  Half page down / up               0       Restore launch filters",
    "+/= · -/_      Show more / fewer rows",
    "z              Expand/fold versions or packs     General",
    "Enter          Full title and details            ?              Show help",
    "c              Copy download link                Ctrl+G/Esc     Back (Ctrl+G is immediate)",
    "o              Open page (SSH: copy)             q              Quit from results",
    "Tab            Next field or scrollable pane     Ctrl+Q/Ctrl+C  Quit, including while typing",
    "",
    "Pick & grab                                      Row marks",
    "Space  Toggle pick and move down                 ▪  Picked",
    "a/A    Pick shown rows / clear picks             ◆  Owned",
    "d      Review picks or row; show progress        ✓  Grabbed",
    "y/n    Confirm / cancel grab                     !  Suspect",
    "D      Open session grab log                     ▸  ▸3 counts the shown row and two more",
    "                                                 +  +E: folded group includes extras",
    "                                                 –  Not grabbable",
];

/// Rich layout at 60 columns, with the fullscreen Ctrl+G shortcut.
const ORACLE_HELP_60: &[&str] = &[
    "Search & browse",
    "/       Focus query; Enter searches",
    "b       Browse by category",
    "↑↓      Recall matching queries in input",
    "Ctrl+R  Search query history",
    "Ctrl+N  Up Next for running shows",
    "↓       Pick category or indexer in field",
    "r       Retry or repeat request",
    "",
    "Navigate results",
    "j/↓ · k/↑      Move down / up",
    "g/G            First / last row",
    "Ctrl+D/Ctrl+U  Half page down / up",
    "+/= · -/_      Show more / fewer rows",
    "z              Expand/fold versions or packs",
    "Enter          Full title and details",
    "c              Copy download link",
    "o              Open page (SSH: copy)",
    "Tab            Next field or scrollable pane",
    "",
    "Pick & grab",
    "Space  Toggle pick and move down",
    "a/A    Pick shown rows / clear picks",
    "d      Review picks or row; show progress",
    "y/n    Confirm / cancel grab",
    "D      Open session grab log",
    "",
    "Filter & sort",
    "f       Open or close filters",
    "Ctrl+F  Filter visible titles",
    "p       Change protocol",
    "s       Cycle sorts incl. Season",
    "l       Hide or show owned releases",
    "L       Rescan libraries",
    "x       Hide or show suspect releases",
    "e       Toggle English-only results",
    "t       All seasons / query season",
    "m       All kinds / packs / episodes",
    "v       Cycle resolution",
    "0       Restore launch filters",
    "",
    "General",
    "?              Show help",
    "Ctrl+G/Esc     Back (Ctrl+G is immediate)",
    "q              Quit from results",
    "Ctrl+Q/Ctrl+C  Quit, including while typing",
    "",
    "Row marks",
    "▪  Picked",
    "◆  Owned",
    "✓  Grabbed",
    "!  Suspect",
    "▸  ▸3 counts the shown row and two more",
    "+  +E: folded group includes extras",
    "–  Not grabbable",
];
