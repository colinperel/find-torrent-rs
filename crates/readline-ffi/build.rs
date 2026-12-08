//! Find the installed GNU Readline 8 and link it dynamically.
//!
//! Search order: `FIND_TORRENT_READLINE_PREFIX` (a prefix holding
//! `include/readline/readline.h` and `lib/`), then `pkg-config readline`,
//! then the Homebrew keg on macOS or `/usr` elsewhere. The chosen header
//! must be GNU Readline's (it declares `rl_gnu_readline_p`) with
//! `RL_READLINE_VERSION` from 8.1 to 8.x. macOS's `/usr` readline is libedit
//! and is never searched; linking also references symbols libedit lacks.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// GNU Readline 8.1 up to, not including, 9.0.
const VERSIONS: std::ops::Range<u32> = 0x0801..0x0900;
const PREFIX_VAR: &str = "FIND_TORRENT_READLINE_PREFIX";

struct Install {
    include: PathBuf,
    lib: Option<PathBuf>,
    source: String,
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed={PREFIX_VAR}");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    let install = locate().unwrap_or_else(|| {
        panic!(
            "GNU Readline 8.1 or later 8.x was not found. Install it (Debian/Ubuntu: \
             libreadline-dev; macOS: brew install readline) or set {PREFIX_VAR} \
             to its prefix."
        )
    });
    let header = install.include.join("readline/readline.h");
    println!("cargo:rerun-if-changed={}", header.display());
    let text = fs::read_to_string(&header)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", header.display()));
    let Some(version) = header_version(&text) else {
        panic!("{} does not define RL_READLINE_VERSION", header.display());
    };
    if !text.contains("rl_gnu_readline_p") {
        panic!(
            "{} (from {}) is not GNU Readline; libedit's readline emulation is not supported",
            header.display(),
            install.source
        );
    }
    if !VERSIONS.contains(&version) {
        panic!(
            "{} is GNU Readline {}.{}; 8.1 or a later 8.x is required",
            header.display(),
            version >> 8,
            version & 0xff
        );
    }
    if let Some(lib) = &install.lib {
        println!("cargo:rustc-link-search=native={}", lib.display());
    }
    println!("cargo:rustc-link-lib=dylib=readline");
    println!("cargo:version={version:#06x}");
}

fn locate() -> Option<Install> {
    if let Some(prefix) = env::var_os(PREFIX_VAR) {
        let prefix = PathBuf::from(prefix);
        return Some(Install {
            include: prefix.join("include"),
            lib: Some(prefix.join("lib")),
            source: PREFIX_VAR.to_owned(),
        });
    }
    if let Some(install) = pkg_config() {
        return Some(install);
    }
    let macos = env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "macos");
    let prefixes: &[&str] = if macos {
        &["/opt/homebrew/opt/readline", "/usr/local/opt/readline"]
    } else {
        &["/usr/local", "/usr"]
    };
    prefixes
        .iter()
        .map(Path::new)
        .find(|prefix| prefix.join("include/readline/readline.h").is_file())
        .map(|prefix| Install {
            include: prefix.join("include"),
            lib: macos.then(|| prefix.join("lib")),
            source: prefix.display().to_string(),
        })
}

fn pkg_config() -> Option<Install> {
    let program = env::var_os("PKG_CONFIG").unwrap_or_else(|| "pkg-config".into());
    let variable = |name: &str| {
        let output = Command::new(&program)
            .args(["--variable", name, "readline"])
            .output()
            .ok()
            .filter(|output| output.status.success())?;
        let value = String::from_utf8(output.stdout).ok()?.trim().to_owned();
        (!value.is_empty()).then(|| PathBuf::from(value))
    };
    Some(Install {
        include: variable("includedir")?,
        lib: variable("libdir"),
        source: "pkg-config".to_owned(),
    })
}

/// `#define RL_READLINE_VERSION 0x0803`.
fn header_version(text: &str) -> Option<u32> {
    text.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        (words.next() == Some("#define") && words.next() == Some("RL_READLINE_VERSION"))
            .then(|| words.next())
            .flatten()
            .and_then(|value| u32::from_str_radix(value.strip_prefix("0x")?, 16).ok())
    })
}
