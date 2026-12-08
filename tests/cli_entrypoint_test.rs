//! Exercise startup with the real binary, without a Prowlarr instance.
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

fn run(root: &TempDir, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_find-torrent"))
        .env_clear()
        .env("HOME", root.path())
        .env("XDG_CONFIG_HOME", root.path().join("percent%config"))
        .env("PROWLARR_CONFIG_XML", root.path().join("missing.xml"))
        .env("NO_COLOR", "1")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn help_and_version_keep_their_layout_and_never_read_settings() {
    let root = TempDir::new().unwrap();
    let help = run(&root, &["--help"]);
    assert!(help.status.success());
    assert!(help.stderr.is_empty());
    let help = String::from_utf8(help.stdout).unwrap();
    let config = root.path().join("percent%config/find-torrent/config.toml");
    assert!(help.contains(config.to_str().unwrap()));
    assert!(help.contains("Examples:\n  find-torrent ubuntu"));
    assert!(help.contains("Exit codes:\n  0  success"));
    let version = run(&root, &["--version"]);
    assert!(version.status.success() && version.stderr.is_empty());
    assert_eq!(
        version.stdout,
        format!("find-torrent {}\n", env!("CARGO_PKG_VERSION")).as_bytes()
    );
}

#[test]
fn malformed_cli_is_diagnosed_before_config_without_ansi_from_argv() {
    let root = TempDir::new().unwrap();
    let result = run(&root, &["sample", "--protocol", "\x1b[5mnot-a-protocol"]);
    assert_eq!(result.status.code(), Some(2));
    assert!(result.stdout.is_empty());
    let text = String::from_utf8(result.stderr).unwrap();
    assert!(text.contains("--protocol") && text.contains("usenet"));
    assert!(!text.contains('\x1b') && !text.contains("config.xml"));
}

#[test]
fn valid_tui_launch_loads_settings_before_checking_for_a_terminal() {
    let root = TempDir::new().unwrap();
    let result = run(&root, &["--tui"]);
    assert_eq!(result.status.code(), Some(2));
    assert!(result.stdout.is_empty());
    let text = String::from_utf8(result.stderr).unwrap();
    assert!(text.contains("PROWLARR_CONFIG_XML"), "{text}");
    assert!(!text.contains("interactive terminal"));
}
