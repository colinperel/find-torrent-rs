//! The platform opener for a release page, started with the program's
//! original signal mask.
//!
//! Each candidate is the `open` crate's own command (its launchers, their
//! order, and its option-safe arguments), started with `posix_spawn` so
//! the launcher gets the mask the program had before the fullscreen owner
//! blocked SIGTSTP, SIGINT, SIGTERM and SIGHUP. `std::process::Command` would
//! pass the block on. No handler is installed, so the launcher's dispositions are
//! the program's. The policy is `open::that_detached`'s (open 5.4): on
//! macOS wait for `/usr/bin/open`, which hands the page to LaunchServices;
//! elsewhere start each launcher in a new session with null standard
//! streams, try the next one if it is missing or fails within 250 ms, and
//! otherwise count it as handed off.
use crate::tui::fullscreen::original_mask;
use nix::{
    errno::Errno,
    fcntl::OFlag,
    spawn::{PosixSpawnAttr, PosixSpawnFileActions, PosixSpawnFlags, posix_spawnp},
    sys::{
        signal::SigSet,
        stat::Mode,
        wait::{WaitPidFlag, WaitStatus, waitpid},
    },
    unistd::Pid,
};
use std::{
    collections::BTreeMap,
    ffi::{CString, OsString},
    os::unix::ffi::{OsStrExt, OsStringExt},
    process::Command,
    thread,
    time::{Duration, Instant},
};

const FAILURE_CHECK: Duration = Duration::from_millis(250);

/// Open `url` with the platform's opener; whether it was handed off.
pub(super) fn page(url: &str) -> bool {
    let Some(mask) = original_mask().or_else(|| SigSet::thread_get_mask().ok()) else {
        return false;
    };
    launch(open::commands(url), &mask)
}

/// Try `commands` in order under `mask`, as described for the module.
fn launch(commands: Vec<Command>, mask: &SigSet) -> bool {
    for command in commands {
        let Some((program, argv, env)) = spawnable(&command) else {
            return false;
        };
        let Ok(pid) = spawn(&program, &argv, &env, mask) else {
            continue;
        };
        match settle(pid) {
            Settled::Exited(code) => {
                if code == 0 {
                    return true;
                }
            }
            Settled::Running => {
                thread::spawn(move || waitpid(pid, None));
                return true;
            }
            Settled::Unknown => return false,
        }
        if cfg!(target_os = "macos") {
            break;
        }
    }
    false
}

type Spawnable = (CString, Vec<CString>, Vec<CString>);

fn spawnable(command: &Command) -> Option<Spawnable> {
    let cstring = |bytes: Vec<u8>| CString::new(bytes).ok();
    let program = cstring(command.get_program().as_bytes().to_vec())?;
    let argv = std::iter::once(command.get_program())
        .chain(command.get_args())
        .map(|arg| cstring(arg.as_bytes().to_vec()))
        .collect::<Option<Vec<_>>>()?;
    let mut vars: BTreeMap<OsString, OsString> = std::env::vars_os().collect();
    for (name, value) in command.get_envs() {
        match value {
            Some(value) => vars.insert(name.to_owned(), value.to_owned()),
            None => vars.remove(name),
        };
    }
    // Desktop launchers need the session environment, not Prowlarr credentials.
    vars.remove(std::ffi::OsStr::new("PROWLARR_API_KEY"));
    vars.remove(std::ffi::OsStr::new("PROWLARR_CONFIG_XML"));
    let env = vars
        .into_iter()
        .map(|(name, value)| {
            let mut pair = name.into_vec();
            pair.push(b'=');
            pair.extend(value.into_vec());
            cstring(pair)
        })
        .collect::<Option<Vec<_>>>()?;
    Some((program, argv, env))
}

fn spawn(program: &CString, argv: &[CString], env: &[CString], mask: &SigSet) -> nix::Result<Pid> {
    let mut attr = PosixSpawnAttr::init()?;
    attr.set_sigmask(mask)?;
    let flags = PosixSpawnFlags::POSIX_SPAWN_SETSIGMASK;
    #[cfg(not(target_os = "macos"))]
    let flags = flags
        | PosixSpawnFlags::from_bits_retain(nix::libc::c_int::from(nix::libc::POSIX_SPAWN_SETSID));
    attr.set_flags(flags)?;
    let mut files = PosixSpawnFileActions::init()?;
    for fd in 0..3 {
        files.add_open(fd, c"/dev/null", OFlag::O_RDWR, Mode::empty())?;
    }
    posix_spawnp(program, &files, &attr, argv, env)
}

enum Settled {
    Exited(i32),
    Running,
    /// Started, but its exit cannot be observed: not launched twice.
    Unknown,
}

fn settle(pid: Pid) -> Settled {
    let wait = |flags| match waitpid(pid, flags) {
        Ok(WaitStatus::Exited(_, code)) => Some(Settled::Exited(code)),
        Ok(WaitStatus::Signaled(..)) => Some(Settled::Exited(-1)),
        Ok(_) | Err(Errno::EINTR) => None,
        Err(_) => Some(Settled::Unknown),
    };
    if cfg!(target_os = "macos") {
        loop {
            if let Some(settled) = wait(None) {
                return settled;
            }
        }
    }
    let start = Instant::now();
    loop {
        if let Some(settled) = wait(Some(WaitPidFlag::WNOHANG)) {
            return settled;
        }
        if start.elapsed() >= FAILURE_CHECK {
            return Settled::Running;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nix::sys::signal::Signal;
    use std::path::PathBuf;

    const REPORT: &str = "TROVA_OPENER_MASK_REPORT";

    /// Run by [`launchers_get_the_given_mask`] as a stand-in launcher.
    #[test]
    #[ignore = "a stand-in launcher started by another test"]
    fn report_mask() {
        let Some(path) = std::env::var_os(REPORT) else {
            return;
        };
        assert!(std::env::var_os("PROWLARR_API_KEY").is_none());
        assert!(std::env::var_os("PROWLARR_CONFIG_XML").is_none());
        let mask = SigSet::thread_get_mask().unwrap();
        let blocked = [
            Signal::SIGINT,
            Signal::SIGTSTP,
            Signal::SIGTERM,
            Signal::SIGHUP,
        ]
        .map(|signal| mask.contains(signal).to_string())
        .join(" ");
        std::fs::write(path, blocked).unwrap();
    }

    fn stand_in(report: &PathBuf) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "tui::links::opener::tests::report_mask"])
            .args(["--ignored", "--quiet", "--test-threads=1"])
            .env(REPORT, report)
            .env("PROWLARR_API_KEY", "synthetic")
            .env("PROWLARR_CONFIG_XML", "/synthetic/config.xml");
        command
    }

    #[test]
    fn launchers_get_the_given_mask() {
        let dir = tempfile::tempdir().unwrap();
        for (mask, want) in [
            (SigSet::empty(), "false false false false"),
            (SigSet::from(Signal::SIGINT), "true false false false"),
            (SigSet::from(Signal::SIGTSTP), "false true false false"),
            (SigSet::from(Signal::SIGTERM), "false false true false"),
            (SigSet::from(Signal::SIGHUP), "false false false true"),
        ] {
            let report = dir.path().join("report");
            let _ = std::fs::remove_file(&report);
            assert!(launch(vec![stand_in(&report)], &mask));
            // A launcher still running at the failure check is handed off.
            let deadline = Instant::now() + Duration::from_secs(20);
            while !report.exists() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(std::fs::read_to_string(&report).unwrap(), want);
        }
    }

    #[test]
    fn a_missing_launcher_falls_through_to_the_next() {
        let dir = tempfile::tempdir().unwrap();
        let report = dir.path().join("report");
        let missing = Command::new(dir.path().join("missing"));
        let opened = launch(vec![missing, stand_in(&report)], &SigSet::empty());
        assert!(opened);
    }
}
