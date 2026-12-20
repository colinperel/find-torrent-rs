//! Resolve local configuration before handing settings to any network client.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::File;
#[cfg(unix)]
use std::fs::OpenOptions;
use std::io;
#[cfg(unix)]
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use crate::library::LibraryRoots;
use crate::models::{DEFAULT_TVMAZE_URL, Settings};
use crate::state_file;

mod credentials;
mod urls;
mod user_config;
mod xml_codecs;

use credentials::load_api_key;
use urls::prowlarr_url;
pub use urls::tvmaze_base_url;
use user_config::load_toml;

const APP_NAME: &str = env!("CARGO_PKG_NAME");
const MOVIES_ENV: &str = "FIND_TORRENT_MOVIES_DIR";
const TV_ENV: &str = "FIND_TORRENT_TV_DIR";
const TVMAZE_ENV: &str = "FIND_TORRENT_TVMAZE_URL";

/// Optional deployment defaults; standalone callers leave both unset.
#[derive(Clone, Default)]
pub struct HostDefaults {
    pub prowlarr_xml: Option<PathBuf>,
    pub media_dir: Option<PathBuf>,
}

/// A configuration error whose diagnostic does not include raw inputs.
#[derive(Debug)]
pub struct ConfigurationError(String);

impl fmt::Display for ConfigurationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigurationError {}

type Result<T> = std::result::Result<T, ConfigurationError>;

fn error(message: impl Into<String>) -> ConfigurationError {
    ConfigurationError(message.into())
}

struct Environment<'a> {
    get: &'a dyn Fn(&str) -> Option<OsString>,
    system_home: fn() -> Option<PathBuf>,
    named_home: fn(&str) -> Option<PathBuf>,
}

const PROCESS_ENV: Environment<'_> = Environment {
    get: &|name| std::env::var_os(name),
    system_home: std::env::home_dir,
    named_home: system_named_home,
};

#[cfg(unix)]
fn system_named_home(name: &str) -> Option<PathBuf> {
    nix::unistd::User::from_name(name)
        .ok()
        .flatten()
        .map(|user| user.dir)
}

#[cfg(not(unix))]
fn system_named_home(_: &str) -> Option<PathBuf> {
    None
}

impl Environment<'_> {
    fn var(&self, name: &str) -> Option<OsString> {
        (self.get)(name)
    }

    fn text(&self, name: &str) -> Result<Option<String>> {
        self.var(name)
            .map(|raw| {
                raw.into_string()
                    .map_err(|_| error(format!("{name} must be valid UTF-8")))
            })
            .transpose()
    }

    fn home(&self) -> Result<PathBuf> {
        let home = match self.var("HOME") {
            Some(raw) if raw.is_empty() => return Err(error("HOME cannot be empty")),
            Some(raw) => PathBuf::from(raw),
            None => (self.system_home)().ok_or_else(|| {
                error("cannot determine home directory; set HOME or XDG_CONFIG_HOME")
            })?,
        };
        reject_nul(&home, "HOME")?;
        if !home.is_absolute() {
            return Err(error("HOME must be an absolute path"));
        }
        Ok(home)
    }

    fn xdg_root(&self, name: &str, home_subdir: &str) -> Result<PathBuf> {
        if let Some(raw) = self.var(name) {
            let path = Path::new(&raw);
            reject_nul(path, name)?;
            if path.is_absolute() {
                return Ok(path.into());
            }
        }
        Ok(self.home()?.join(home_subdir))
    }

    fn config_path(&self) -> Result<PathBuf> {
        Ok(self
            .xdg_root("XDG_CONFIG_HOME", ".config")?
            .join(APP_NAME)
            .join("config.toml"))
    }

    fn state_dir(&self) -> Option<PathBuf> {
        Some(
            self.xdg_root("XDG_STATE_HOME", ".local/state")
                .ok()?
                .join(APP_NAME),
        )
    }

    fn history_path(&self) -> Option<PathBuf> {
        Some(self.state_dir()?.join("history"))
    }

    fn tvmaze_cache_path(&self) -> Option<PathBuf> {
        Some(self.state_dir()?.join("tvmaze-cache.json"))
    }

    fn flag(&self, name: &str) -> Result<bool> {
        match self
            .text(name)?
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "1" | "true" | "yes" | "on" => Ok(true),
            "0" | "false" | "no" | "off" | "" => Ok(false),
            _ => Err(error(format!(
                "{name} must be one of: 1, 0, true, false, yes, no, on, or off"
            ))),
        }
    }

    fn expand_path(&self, raw: &OsStr, source: &str) -> Result<PathBuf> {
        let path = Path::new(raw);
        reject_nul(path, source)?;
        let mut components = path.components();
        match components.find(|c| *c != Component::CurDir) {
            Some(Component::Normal(prefix)) if prefix == OsStr::new("~") => self
                .home()
                .map(|home| home.join(components.as_path()))
                .map_err(|err| error(format!("{source}: {err}"))),
            Some(Component::Normal(prefix)) if prefix.as_encoded_bytes().starts_with(b"~") => {
                let home = prefix
                    .to_str()
                    .and_then(|s| (self.named_home)(&s[1..]))
                    .filter(|dir| dir.is_absolute())
                    .ok_or_else(|| error(format!("{source}: cannot expand home directory")))?;
                reject_nul(&home, source)?;
                Ok(home.join(components.as_path()))
            }
            _ => Ok(path.into()),
        }
    }
}

fn reject_nul(path: &Path, name: &str) -> Result<()> {
    if path.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(error(format!("{name}: path cannot contain a NUL byte")));
    }
    Ok(())
}

#[cfg(unix)]
const STARTER_CONFIG_TOML: &str = "\
# find-torrent configuration
# Keep this file private (chmod 600) if you store api_key here.

# Save up to 200 recent fullscreen searches on this machine.
history = true
# Send show names to TVmaze to check unaired episodes and enable Up Next.
airdates = true

# Optional: store your Prowlarr API key here instead of PROWLARR_API_KEY or PROWLARR_CONFIG_XML.
# api_key = \"your-prowlarr-api-key\"

# Optional: HTTPS URL used when passing --remote.
# remote_url = \"https://prowlarr.example.invalid\"

[library]
# movies_dir = \"~/Movies\"
# tv_dir = \"~/TV Shows\"

[defaults]
# Built-in defaults shown below; uncomment and edit to override.
# protocol = \"torrent\"
# min_seeders = 5
# hide_suspect = true
# hide_in_library = true
# season_only = true
# Optional overrides (unset by default; leaving sort unset follows protocol and
# mode and keeps [ranking].prefer_english active for searches; setting sort
# fixes the order and skips prefer_english; english_only defaults on in --tui
# and off in CLI):
# max_size = \"10GiB\"
# resolution = [\"1080p\", \"720p\"]
# categories = [\"movies\", \"tv\"]
# sort = \"seeders\"
# english_only = false
";

/// Resolve the TOML location for help text without opening it or reading credentials.
pub fn default_config_path() -> Result<PathBuf> {
    PROCESS_ENV.config_path()
}

/// Create a private starter `config.toml` at the resolved config path without overwriting.
pub fn init_config_file() -> Result<PathBuf> {
    init_config_in(&PROCESS_ENV)
}

/// Create a private starter `config.toml` for an explicit environment map without overwriting.
pub fn init_config_file_with_env(env: &HashMap<String, String>) -> Result<PathBuf> {
    init_config_in(&Environment {
        get: &|name| env.get(name).map(OsString::from),
        system_home: || None,
        named_home: |_| None,
    })
}

fn init_config_in(env: &Environment<'_>) -> Result<PathBuf> {
    #[cfg(not(unix))]
    {
        let _ = env;
        Err(error(
            "cannot create private config.toml on this platform; use PROWLARR_API_KEY or PROWLARR_CONFIG_XML",
        ))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;

        let path = env.config_path()?;
        let parent = path
            .parent()
            .ok_or_else(|| error("cannot determine config directory"))?;
        std::fs::create_dir_all(parent).map_err(|_| error("cannot create config directory"))?;

        let mut options = OpenOptions::new();
        options.write(true).create_new(true).mode(0o600);

        let mut file = match options.open(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                return Err(error("config.toml already exists; refusing to overwrite"));
            }
            Err(_) => return Err(error("cannot create config.toml")),
        };

        if file.write_all(STARTER_CONFIG_TOML.as_bytes()).is_err() || file.flush().is_err() {
            let _ = std::fs::remove_file(&path);
            return Err(error("cannot write config.toml"));
        }
        Ok(path)
    }
}

/// Load settings from the process's supported environment variables and local files.
pub fn load_settings(remote: bool, host: &HostDefaults) -> Result<Settings> {
    load(remote, host, &PROCESS_ENV)
}

/// Load settings without consulting the process environment or system home directory.
pub fn load_settings_with_env(
    remote: bool,
    host: &HostDefaults,
    env: &HashMap<String, String>,
) -> Result<Settings> {
    load(
        remote,
        host,
        &Environment {
            get: &|name| env.get(name).map(OsString::from),
            system_home: || None,
            named_home: |_| None,
        },
    )
}

fn load(remote: bool, host: &HostDefaults, env: &Environment<'_>) -> Result<Settings> {
    let path = env.config_path()?;
    if env.var("PROWLARR_APP_URL").is_some() {
        return Err(error(
            "unrecognised environment variable: PROWLARR_APP_URL should be PROWLARR_URL",
        ));
    }
    let allow_remote = env.flag("PROWLARR_ALLOW_REMOTE")?;
    let allow_http = env.flag("PROWLARR_ALLOW_INSECURE_HTTP")?;
    let user = load_toml(&path, env)?;
    let (movies_dir, movies_dir_explicit) = library_root(
        env,
        MOVIES_ENV,
        user.movies_dir,
        host.media_dir.as_deref(),
        "Movies",
    )?;
    let (tv_dir, tv_dir_explicit) = library_root(
        env,
        TV_ENV,
        user.tv_dir,
        host.media_dir.as_deref(),
        "TV Shows",
    )?;
    let media_dir = if !movies_dir_explicit || !tv_dir_explicit {
        host.media_dir.clone()
    } else {
        None
    };
    if let Some(root) = &media_dir {
        reject_nul(root, "media_dir")?;
    }
    Ok(Settings {
        base_url: prowlarr_url(
            env,
            remote,
            user.remote_url.as_deref(),
            allow_remote,
            allow_http,
        )?,
        api_key: load_api_key(env, host, user.api_key)?,
        movies_dir,
        movies_dir_explicit,
        tv_dir,
        tv_dir_explicit,
        media_dir,
        history: user.history,
        history_path: user.history.then(|| env.history_path()).flatten(),
        tvmaze_url: user
            .airdates
            .then(|| {
                tvmaze_base_url(
                    env.text(TVMAZE_ENV)?
                        .as_deref()
                        .unwrap_or(DEFAULT_TVMAZE_URL),
                )
            })
            .transpose()?,
        tvmaze_cache_path: user.airdates.then(|| env.tvmaze_cache_path()).flatten(),
        defaults: user.defaults,
    })
}

impl Settings {
    /// The only configuration needed by a library scan, safe to send to a worker.
    pub fn library_roots(&self) -> LibraryRoots {
        LibraryRoots {
            movies_dir: self.movies_dir.clone(),
            movies_dir_explicit: self.movies_dir_explicit,
            tv_dir: self.tv_dir.clone(),
            tv_dir_explicit: self.tv_dir_explicit,
        }
    }
}

fn library_root(
    env: &Environment<'_>,
    name: &str,
    configured: Option<PathBuf>,
    host: Option<&Path>,
    child: &str,
) -> Result<(Option<PathBuf>, bool)> {
    if let Some(raw) = env.var(name) {
        return Ok((library_path(env, &raw, name)?, true));
    }
    let explicit = configured.is_some();
    Ok((
        configured.or_else(|| host.map(|root| root.join(child))),
        explicit,
    ))
}

fn library_path(env: &Environment<'_>, raw: &OsStr, source: &str) -> Result<Option<PathBuf>> {
    let raw = trim_os(raw);
    (!raw.is_empty())
        .then(|| env.expand_path(raw, source))
        .transpose()
}

fn trim_os(raw: &OsStr) -> &OsStr {
    if let Some(text) = raw.to_str() {
        return OsStr::new(text.trim());
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        OsStr::from_bytes(raw.as_bytes().trim_ascii())
    }
    #[cfg(not(unix))]
    raw
}

const MAX_CONFIG_BYTES: u64 = 4 * 1024 * 1024;

/// Only a missing path permits fallback. Keep the descriptor for TOML mode checks.
fn read_config(path: &Path, source: &str) -> Result<Option<(File, Vec<u8>)>> {
    let file = match state_file::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(error(format!("cannot read {source}"))),
    };
    let bytes =
        state_file::read_bounded(&file, MAX_CONFIG_BYTES).map_err(|err| match err.kind() {
            io::ErrorKind::FileTooLarge => error(format!(
                "cannot read {source}: exceeds {MAX_CONFIG_BYTES} bytes"
            )),
            io::ErrorKind::InvalidInput => {
                error(format!("cannot read {source}: expected a regular file"))
            }
            _ => error(format!("cannot read {source}")),
        })?;
    Ok(Some((file, bytes)))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn named_tilde_uses_the_requested_user_not_home() {
        let env = Environment {
            get: &|name| (name == "HOME").then(|| OsString::from("/synthetic/current-home")),
            system_home: || panic!("fixture must not consult implicit home"),
            named_home: |name| {
                (name == "fixture-owner").then(|| PathBuf::from("/synthetic/owner-home"))
            },
        };
        let expanded = env
            .expand_path(OsStr::new("./~fixture-owner/Movies"), MOVIES_ENV)
            .unwrap();
        assert_eq!(expanded, Path::new("/synthetic/owner-home/Movies"));
        let expanded = env.expand_path(OsStr::new("~/Movies"), MOVIES_ENV).unwrap();
        assert_eq!(expanded, Path::new("/synthetic/current-home/Movies"));
        assert!(
            env.expand_path(OsStr::new("~fixture-unknown/Movies"), MOVIES_ENV)
                .is_err()
        );
    }
}
