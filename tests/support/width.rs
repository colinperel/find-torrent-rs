//! Run latest-specific golden tests under Rich's default cell table, even if
//! the developer exports an older UNICODE_VERSION. Never mutate the shared
//! process environment while cargo runs tests in parallel.

pub fn rerun_for_latest(name: &str) -> bool {
    if std::env::var_os("UNICODE_VERSION").is_none_or(|value| value == "latest") {
        return false;
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name])
        .env_clear()
        .env("UNICODE_VERSION", "latest")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains(&format!("test {name} ... ok")),
        "{stdout}"
    );
    true
}
