use super::fake::{Fake, Harness, ch, ctrl, key, release, rows};
use super::*;
use crate::tui::presentation::plain;
use crossterm::event::KeyCode;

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
    assert!(!side(90) && side(91), "both columns need 45 + 3 + 43 cells");
}

// Oracle: test_help_groups_shortcuts_and_keeps_them_keyboard_reachable and
// test_enter_closes_the_help_dialog.
#[tokio::test]
async fn help_groups_shortcuts_scrolls_and_closes() {
    let fake = Fake::start().await;
    for (width, height) in [(80u16, 24u16), (100, 40), (120, 50), (236, 52)] {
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
/// The oracle's `help_keymap()` rendered by Rich at 92 columns.
const ORACLE_HELP_92: &[&str] = &[
    "Search & browse                                  Filter & sort",
    "/       Focus query; Enter searches              f       Open or close filters",
    "b       Browse by category                       Ctrl+F  Filter visible titles",
    "↑ ↓     Recall matching queries in input         p       Change protocol",
    "Ctrl+R  Search query history                     s       Change sort order",
    "Ctrl+N  Up Next for running shows                l       Hide or show owned releases",
    "↓       Choose indexer in indexer field          L       Rescan libraries",
    "r       Retry or repeat request                  x       Hide or show suspect releases",
    "                                                 e       Toggle English-only results",
    "Navigate results                                 t       All seasons / query season",
    "j ↓ · k ↑      Move down / up                    m       All kinds / packs / episodes",
    "g G            First / last row                  v       Cycle resolution",
    "Ctrl+D Ctrl+U  Half page down / up               0       Restore launch filters",
    "+ = · - _      Show more / fewer rows",
    "z              Toggle alternate encodes          General",
    "Enter          Full title and details            ?              Show help",
    "c              Details: copy download link       Esc            Back out one level",
    "o              Details: open page (SSH: copy)    q              Quit from results",
    "Tab            Next field or scrollable pane     Ctrl+Q Ctrl+C  Quit, including while typing",
    "",
    "Select & grab                                    Row marks",
    "Space  Pick row and move down                    ▪  Picked",
    "a A    Pick grabbable rows / clear picks         ◆  In library",
    "d      Review picks or show progress             ✓  Grabbed",
    "y n    Confirm / cancel grab                     !  Suspect",
    "D      Open session grab log                     –  Not grabbable",
    "",
];

/// The oracle's `help_keymap()` rendered by Rich at 60 columns.
const ORACLE_HELP_60: &[&str] = &[
    "Search & browse",
    "/       Focus query; Enter searches",
    "b       Browse by category",
    "↑ ↓     Recall matching queries in input",
    "Ctrl+R  Search query history",
    "Ctrl+N  Up Next for running shows",
    "↓       Choose indexer in indexer field",
    "r       Retry or repeat request",
    "",
    "Navigate results",
    "j ↓ · k ↑      Move down / up",
    "g G            First / last row",
    "Ctrl+D Ctrl+U  Half page down / up",
    "+ = · - _      Show more / fewer rows",
    "z              Toggle alternate encodes",
    "Enter          Full title and details",
    "c              Details: copy download link",
    "o              Details: open page (SSH: copy)",
    "Tab            Next field or scrollable pane",
    "",
    "Select & grab",
    "Space  Pick row and move down",
    "a A    Pick grabbable rows / clear picks",
    "d      Review picks or show progress",
    "y n    Confirm / cancel grab",
    "D      Open session grab log",
    "",
    "Filter & sort",
    "f       Open or close filters",
    "Ctrl+F  Filter visible titles",
    "p       Change protocol",
    "s       Change sort order",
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
    "Esc            Back out one level",
    "q              Quit from results",
    "Ctrl+Q Ctrl+C  Quit, including while typing",
    "",
    "Row marks",
    "▪  Picked",
    "◆  In library",
    "✓  Grabbed",
    "!  Suspect",
    "–  Not grabbable",
];
