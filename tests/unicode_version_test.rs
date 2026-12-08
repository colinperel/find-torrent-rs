//! Rich reads `UNICODE_VERSION` once per process, so each case runs this
//! binary's probe in a child process instead of changing the shared test
//! environment.
use std::process::Command;

use find_torrent::formatting::{cell_len, ellipsize};

const EXPECTED: &str = "FIND_TORRENT_TEST_EXPECTED_ELLIPSIS";

#[test]
#[ignore = "run by unicode_version_selects_rich_tables in a child process"]
fn unicode_version_probe() {
    if let Ok(expected) = std::env::var(EXPECTED) {
        assert_eq!(ellipsize("🫠a", 2), expected);
        assert_eq!(cell_len("🫠"), if expected == "…" { 2 } else { 1 });
    }
}

#[test]
fn unicode_version_selects_rich_tables() {
    // U+1FAE0 (Unicode 14) is two cells from 14.0.0 on and one cell before.
    // Expected values come from Rich 14.3.4 under the same variable.
    let old = "🫠a";
    let new = "…";
    for (value, expected) in [
        (None, new),
        (Some("latest"), new),
        (Some("9.0"), old),
        (Some("9"), old),
        (Some(" 9 "), old),
        (Some("٩"), old),
        (Some("9.0.0.1"), old),
        (Some("-1"), old),
        (Some("13.5"), old),
        (Some("14"), new),
        (Some("9_0"), new),
        (Some("99999999999999999999999"), new),
        (Some("x.y"), new),
        (Some("9.x"), new),
        (Some(""), new),
    ] {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args(["--exact", "unicode_version_probe", "--ignored"])
            .env(EXPECTED, expected)
            .env_remove("UNICODE_VERSION");
        if let Some(value) = value {
            child.env("UNICODE_VERSION", value);
        }
        let output = child.output().unwrap();
        assert!(
            output.status.success(),
            "UNICODE_VERSION={value:?}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    }
}
