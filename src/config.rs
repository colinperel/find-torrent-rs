//! Resolve local configuration before handing settings to any network client.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::File;
#[cfg(unix)]
use std::fs::OpenOptions;
#[cfg(unix)]
use std::io::Write;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};
use expat::{Events, Handler, Options, Parser, Stopper};
use icu_properties::{CodePointMapData, props::GeneralCategory};
use regex::bytes::Regex;
use toml::de::{DeInteger, DeTable, DeValue};
use url::{Host, Url};

use crate::models::{
    ConfigDefaults, DEFAULT_PROWLARR_URL, DEFAULT_TVMAZE_URL, Magnitude, Settings, category_ids,
    nonnegative_int, parse_resolution, size_to_bytes,
};

mod xml_codecs;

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

history = true
airdates = true

# Optional: store your Prowlarr API key here instead of PROWLARR_API_KEY or PROWLARR_CONFIG_XML.
# api_key = \"your-prowlarr-api-key\"

# Optional: HTTPS URL used when passing --remote.
# remote_url = \"https://prowlarr.example.invalid\"

[library]
# movies_dir = \"~/Movies\"
# tv_dir = \"~/TV Shows\"

[defaults]
# min_seeders = 5
# max_size = \"10GiB\"
# resolution = [\"1080p\", \"720p\"]
# categories = [\"movies\", \"tv\"]
# protocol = \"torrent\"
# sort = \"quality\"
# english_only = false
# hide_suspect = true
# hide_in_library = false
# season_only = false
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

fn open_config(path: &Path, source: &str) -> Result<Option<File>> {
    match File::open(path) {
        Ok(file) => Ok(Some(file)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(error(format!("cannot read {source}"))),
    }
}

fn read_config(mut file: &File, source: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|_| error(format!("cannot read {source}")))?;
    Ok(bytes)
}

struct UserConfig {
    history: bool,
    airdates: bool,
    api_key: Option<String>,
    remote_url: Option<String>,
    movies_dir: Option<PathBuf>,
    tv_dir: Option<PathBuf>,
    defaults: ConfigDefaults,
}

fn load_toml(path: &Path, env: &Environment<'_>) -> Result<UserConfig> {
    let file = open_config(path, "config.toml")?;
    let bytes;
    let mut config = if let Some(file) = &file {
        bytes = read_config(file, "config.toml")?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| error("cannot parse config.toml: expected UTF-8"))?;
        // Read the parser's checked scalar text before conversion to i64.
        DeTable::parse(text)
            .map_err(|err| {
                // TOML errors can contain the entire source line, including api_key.
                let location = err
                    .span()
                    .and_then(|span| text.get(..span.start))
                    .map_or_else(String::new, |prefix| {
                        format!(
                            " at line {}",
                            1 + prefix.bytes().filter(|&b| b == b'\n').count()
                        )
                    });
                error(format!("cannot parse config.toml{location}"))
            })?
            .into_inner()
    } else {
        DeTable::new()
    };

    let history = take(&mut config, "", "history", "a boolean", |v| v.as_bool())?.unwrap_or(true);
    let airdates = take(&mut config, "", "airdates", "a boolean", |v| v.as_bool())?.unwrap_or(true);
    let api_key = take_text(&mut config, "", "api_key")?.filter(|s| !s.is_empty());
    let remote_url = take_text(&mut config, "", "remote_url")?.filter(|s| !s.is_empty());
    let mut library = take_table(&mut config, "library")?;
    let movies_dir = take_text(&mut library, "library.", "movies_dir")?
        .map(|s| library_path(env, OsStr::new(&s), "library.movies_dir"))
        .transpose()?
        .flatten();
    let tv_dir = take_text(&mut library, "library.", "tv_dir")?
        .map(|s| library_path(env, OsStr::new(&s), "library.tv_dir"))
        .transpose()?
        .flatten();
    reject_unknown(&library, "library.")?;
    let defaults = take_table(&mut config, "defaults")?;
    let ranking = take_table(&mut config, "ranking")?;
    reject_unknown(&config, "")?;
    if let (Some(_), Some(file)) = (&api_key, &file) {
        private_mode(file)?;
    }
    Ok(UserConfig {
        history,
        airdates,
        api_key,
        remote_url,
        movies_dir,
        tv_dir,
        defaults: parse_defaults(defaults, ranking)?,
    })
}

#[cfg(unix)]
fn private_mode(file: &File) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = file
        .metadata()
        .map_err(|_| error("cannot stat config.toml"))?
        .permissions()
        .mode()
        & 0o777;
    if mode & 0o077 != 0 {
        return Err(error(format!(
            "config.toml holds an API key but is mode {mode:04o}; run chmod 600 on config.toml"
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
fn private_mode(_: &File) -> Result<()> {
    Err(error(
        "cannot verify private config.toml permissions; use PROWLARR_API_KEY or PROWLARR_CONFIG_XML",
    ))
}

// Inspect TOML types explicitly: never coerce a string, number, or boolean.
fn take<'i, T>(
    table: &mut DeTable<'i>,
    prefix: &str,
    key: &str,
    expected: &str,
    parse: impl FnOnce(DeValue<'i>) -> Option<T>,
) -> Result<Option<T>> {
    table
        .remove(key)
        .map(|v| {
            parse(v.into_inner())
                .ok_or_else(|| error(format!("{prefix}{key}: expected {expected}")))
        })
        .transpose()
}

fn take_table<'i>(table: &mut DeTable<'i>, key: &str) -> Result<DeTable<'i>> {
    Ok(take(table, "", key, "a table", |v| match v {
        DeValue::Table(table) => Some(table),
        _ => None,
    })?
    .unwrap_or_default())
}

fn take_text(table: &mut DeTable<'_>, prefix: &str, key: &str) -> Result<Option<String>> {
    take(table, prefix, key, "a string", |v| {
        v.as_str().map(|s| s.trim().to_owned())
    })
}

fn reject_unknown(table: &DeTable<'_>, prefix: &str) -> Result<()> {
    if let Some(key) = table.keys().next() {
        let key = key.get_ref().as_ref();
        // Only show ordinary key names, not arbitrary quoted text.
        let key = if !key.is_empty()
            && key.len() <= 64
            && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            key
        } else {
            "<unknown>"
        };
        return Err(error(format!("{prefix}{key}: unknown key in config.toml")));
    }
    Ok(())
}

fn toml_magnitude(integer: &DeInteger<'_>) -> std::result::Result<Magnitude, String> {
    if integer.radix() == 10 {
        nonnegative_int(integer.as_str())
    } else {
        Magnitude::from_radix(integer.as_str(), integer.radix())
            .ok_or_else(|| "must be an integer".into())
    }
}

fn take_list(table: &mut DeTable<'_>, key: &str, integers: bool) -> Result<Option<String>> {
    let expected = || {
        let kinds = if integers {
            "strings or integers"
        } else {
            "strings"
        };
        error(format!(
            "defaults.{key}: expected a string or array of {kinds}"
        ))
    };
    let Some(value) = table.remove(key) else {
        return Ok(None);
    };
    match value.into_inner() {
        DeValue::String(text) => Ok(Some(text.into_owned())),
        DeValue::Array(parts) => {
            let parts = parts
                .into_iter()
                .map(|part| match part.into_inner() {
                    DeValue::String(text) => Ok(text.into_owned()),
                    DeValue::Integer(id) if integers => {
                        let id = toml_magnitude(&id).map_err(|reason| {
                            error(format!("defaults.{key}: category ID {reason}"))
                        })?;
                        // The reference converts array elements to decimal text
                        // during config parsing, before resolving any CLI override.
                        if !id.fits_python_decimal() {
                            return Err(error(format!(
                                "defaults.{key}: category ID exceeds the decimal digit limit"
                            )));
                        }
                        Ok(id.to_string())
                    }
                    _ => Err(expected()),
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(Some(parts.join(",")))
        }
        _ => Err(expected()),
    }
}

fn parse_option<T>(
    text: Option<String>,
    field: &str,
    expected: &str,
    parse: impl FnOnce(&str) -> std::result::Result<T, String>,
) -> Result<Option<T>> {
    // Some CLI parsers quote the invalid item. Keep only the config field and a static hint.
    text.as_deref()
        .map(|s| parse(s).map_err(|_| error(format!("defaults.{field}: expected {expected}"))))
        .transpose()
}

fn parse_ranking(mut table: DeTable<'_>) -> Result<crate::titles::Ranking> {
    use crate::titles::{CODEC_RANK, RESOLUTION_RANK, Ranking};
    let mut prefs = Ranking::default();
    for (key, target) in [
        ("prefer_english", &mut prefs.prefer_english),
        ("penalize_yts", &mut prefs.penalize_yts),
    ] {
        if let Some(value) = take(&mut table, "ranking.", key, "a boolean", |v| v.as_bool())? {
            *target = value;
        }
    }
    for (key, target) in [
        ("movie_min_1080p", &mut prefs.movie_min_1080p),
        ("movie_min_2160p", &mut prefs.movie_min_2160p),
    ] {
        if let Some(value) = take_text(&mut table, "ranking.", key)? {
            *target = size_to_bytes(&value).map_err(|_| {
                error(format!(
                    "ranking.{key}: expected a positive size such as 2GiB"
                ))
            })?;
        }
    }
    for (key, target, ranks) in [
        (
            "resolution_order",
            &mut prefs.resolution_order,
            &*RESOLUTION_RANK,
        ),
        ("codec_order", &mut prefs.codec_order, &*CODEC_RANK),
    ] {
        if let Some(order) = take(
            &mut table,
            "ranking.",
            key,
            "a nonempty array of distinct supported labels",
            |v| {
                let DeValue::Array(items) = v else {
                    return None;
                };
                let mut labels = Vec::new();
                for item in items {
                    let text = item.get_ref().as_str()?.trim();
                    let label = *ranks
                        .keys()
                        .find(|label| label.eq_ignore_ascii_case(text))?;
                    if labels.contains(&label) {
                        return None;
                    }
                    labels.push(label);
                }
                (!labels.is_empty()).then_some(labels)
            },
        )? {
            *target = order;
        }
    }
    reject_unknown(&table, "ranking.")?;
    Ok(prefs)
}

fn parse_defaults(mut table: DeTable<'_>, ranking: DeTable<'_>) -> Result<ConfigDefaults> {
    let defaults = ConfigDefaults {
        ranking: parse_ranking(ranking)?,
        min_seeders: take(
            &mut table,
            "defaults.",
            "min_seeders",
            "a nonnegative integer",
            |v| match v {
                DeValue::Integer(integer) => toml_magnitude(&integer).ok(),
                _ => None,
            },
        )?,
        max_size_bytes: parse_option(
            take_text(&mut table, "defaults.", "max_size")?,
            "max_size",
            "a positive size such as 700M or 8GiB",
            size_to_bytes,
        )?,
        resolution: parse_option(
            take_list(&mut table, "resolution", false)?,
            "resolution",
            "one or more of 2160p, 1080p, 720p, SD",
            parse_resolution,
        )?,
        categories: parse_option(
            take_list(&mut table, "categories", true)?,
            "categories",
            "one or more Torznab category names or nonnegative IDs",
            category_ids,
        )?,
        protocol_filter: parse_option(
            take_text(&mut table, "defaults.", "protocol")?,
            "protocol",
            "torrent, usenet, or any",
            str::parse,
        )?,
        sort_order: parse_option(
            take_text(&mut table, "defaults.", "sort")?,
            "sort",
            "a supported sort order",
            str::parse,
        )?,
        english_only: take(&mut table, "defaults.", "english_only", "a boolean", |v| {
            v.as_bool()
        })?,
        hide_suspect: take(&mut table, "defaults.", "hide_suspect", "a boolean", |v| {
            v.as_bool()
        })?,
        hide_in_library: take(
            &mut table,
            "defaults.",
            "hide_in_library",
            "a boolean",
            |v| v.as_bool(),
        )?,
        season_only: take(&mut table, "defaults.", "season_only", "a boolean", |v| {
            v.as_bool()
        })?,
    };
    reject_unknown(&table, "defaults.")?;
    Ok(defaults)
}

fn validate_key(raw: &str, source: &str) -> Result<String> {
    let key = raw.trim();
    let issue = if key.is_empty() {
        "is empty"
    } else if key.chars().any(|c| c.is_whitespace() || c.is_control()) {
        "contains whitespace or control characters"
    } else if !key.is_ascii() {
        "must use printable ASCII characters"
    } else {
        return Ok(key.to_owned());
    };
    Err(error(format!("API key from {source} {issue}")))
}

fn load_api_key(
    env: &Environment<'_>,
    host: &HostDefaults,
    toml_key: Option<String>,
) -> Result<String> {
    if let Some(raw) = env.text("PROWLARR_API_KEY")? {
        return validate_key(&raw, "PROWLARR_API_KEY");
    }
    if let Some(raw) = env.var("PROWLARR_CONFIG_XML") {
        let source = "PROWLARR_CONFIG_XML";
        let raw = trim_os(&raw);
        if raw.is_empty() {
            return Err(error("PROWLARR_CONFIG_XML cannot be empty"));
        }
        let path = env.expand_path(raw, source)?;
        let file = open_config(&path, source)?
            .ok_or_else(|| error("PROWLARR_CONFIG_XML points to a missing file"))?;
        return xml_key(&file, source);
    }
    if let Some(path) = &host.prowlarr_xml {
        let source = "host Prowlarr config.xml";
        reject_nul(path, source)?;
        if let Some(file) = open_config(path, source)? {
            return xml_key(&file, source);
        }
    }
    toml_key
        .map(|key| validate_key(&key, "config.toml"))
        .transpose()?
        .ok_or_else(|| {
            error(
                "no API key. Set api_key in config.toml, PROWLARR_API_KEY, or PROWLARR_CONFIG_XML",
            )
        })
}

// The outer Option distinguishes a malformed declaration from an absent encoding.
fn declared_xml_encoding(bytes: &[u8]) -> Option<Option<&[u8]>> {
    static DECLARATION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r#"(?x)\A<\?xml[\x20\t\r\n]+version[\x20\t\r\n]*=[\x20\t\r\n]*(?:"[a-zA-Z0-9._-]*"|'[a-zA-Z0-9._-]*')"#,
            r#"(?:[\x20\t\r\n]+encoding[\x20\t\r\n]*=[\x20\t\r\n]*(?:"([a-zA-Z][a-zA-Z0-9._-]*)"|'([a-zA-Z][a-zA-Z0-9._-]*)'))?"#,
            r#"(?:[\x20\t\r\n]+standalone[\x20\t\r\n]*=[\x20\t\r\n]*(?:"(?:yes|no)"|'(?:yes|no)'))?[\x20\t\r\n]*\?>"#,
        ))
        .expect("literal XML declaration pattern")
    });
    // xml-stylesheet and other PIs do not declare the document encoding.
    if !bytes
        .get(..5)
        .is_some_and(|start| start.eq_ignore_ascii_case(b"<?xml"))
        || !matches!(
            bytes.get(5),
            None | Some(b' ' | b'\t' | b'\r' | b'\n' | b'?')
        )
    {
        return Some(None);
    }
    let captures = DECLARATION.captures(bytes)?;
    Some(
        captures
            .get(1)
            .or_else(|| captures.get(2))
            .map(|label| label.as_bytes()),
    )
}

fn decode_xml_bytes<'a>(bytes: &'a [u8], label: &[u8]) -> Option<Cow<'a, str>> {
    if label.eq_ignore_ascii_case(b"UTF-8") {
        return UTF_8.decode_without_bom_handling_and_without_replacement(bytes);
    }
    if label.eq_ignore_ascii_case(b"ISO-8859-1") {
        return Some(encoding_rs::mem::decode_latin1(bytes));
    }
    // Expat uses these byte tables, not WHATWG's label registry: for example,
    // the alias UTF8 supports ASCII only, and Shift_JIS cannot be used at all.
    // Python normalizes the '-' and '_' runs of XML EncNames to underscores.
    let label = std::str::from_utf8(label).ok()?.to_ascii_lowercase();
    let label = label
        .split(['-', '_'])
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("_");
    let lookup = |label: &str, registered_only: bool| {
        xml_codecs::CODECS.iter().find_map(|(names, mapping)| {
            names
                .iter()
                .any(|&(name, registered)| name == label && (!registered_only || registered))
                .then_some(*mapping)
        })
    };
    let mapping = lookup(&label, false).or_else(|| {
        if label.contains('.') {
            lookup(&label.replace('.', "_"), true)
        } else {
            None
        }
    })?;
    let mut text = String::with_capacity(bytes.len());
    for &byte in bytes {
        let code = match byte.checked_sub(xml_codecs::FIRST) {
            Some(i) => mapping[usize::from(i)],
            None => u16::from(byte),
        };
        if code == xml_codecs::UNMAPPED {
            return None;
        }
        text.push(char::from_u32(u32::from(code))?);
    }
    Some(Cow::Owned(text))
}

fn decode_xml(bytes: &[u8]) -> Option<Cow<'_, str>> {
    let (encoding, bom_len) = Encoding::for_bom(bytes).unwrap_or(match bytes {
        // Unmarked UTF-16 starts with a two-byte '<' or XML whitespace, whether
        // or not it has an XML declaration. All other unmarked input starts as UTF-8.
        [0, b'<' | b' ' | b'\t' | b'\r' | b'\n', ..] => (UTF_16BE, 0),
        [b'<' | b' ' | b'\t' | b'\r' | b'\n', 0, ..] => (UTF_16LE, 0),
        _ => (UTF_8, 0),
    });
    let bytes = &bytes[bom_len..];
    let text = if encoding == UTF_8 {
        // As in Expat, a UTF-8 mark is consumed, but the declaration still
        // selects the byte encoding. A UTF-16 label cannot select byte input.
        decode_xml_bytes(bytes, declared_xml_encoding(bytes)?.unwrap_or(b"UTF-8"))?
    } else {
        let text = encoding.decode_without_bom_handling_and_without_replacement(bytes)?;
        let endian_label: &[u8] = if encoding == UTF_16BE {
            b"UTF-16BE"
        } else {
            b"UTF-16LE"
        };
        if declared_xml_encoding(text.as_bytes())?.is_some_and(|label| {
            !label.eq_ignore_ascii_case(b"UTF-16") && !label.eq_ignore_ascii_case(endian_label)
        }) {
            return None;
        }
        text
    };
    (!text.starts_with('\u{feff}')).then_some(text)
}

struct XmlKey {
    stopper: Stopper,
    depth: usize,
    text: Option<Vec<u8>>,
    capturing: bool,
    rejected_doctype: bool,
}

impl Handler for XmlKey {
    const EVENTS: Events = Events::NONE
        .start_element(true)
        .end_element(true)
        .character_data(true)
        .start_doctype_decl(true);

    fn start_element(&mut self, name: &[u8], _: &[(&[u8], &[u8])], _: usize) {
        // A new element ends .text of the already selected ApiKey. Only the
        // first unnamespaced descendant (never the root) can start a capture.
        self.capturing = self.depth != 0 && self.text.is_none() && name == b"ApiKey";
        if self.capturing {
            self.text = Some(Vec::new());
        }
        self.depth += 1;
    }

    fn end_element(&mut self, _: &[u8]) {
        self.capturing = false;
        self.depth -= 1;
    }

    fn character_data(&mut self, data: &[u8]) {
        if self.capturing
            && let Some(text) = &mut self.text
        {
            text.extend_from_slice(data);
        }
    }

    fn start_doctype_decl(
        &mut self,
        _: &[u8],
        system: Option<&[u8]>,
        public: Option<&[u8]>,
        subset: bool,
    ) {
        if subset || system.is_some() || public.is_some() {
            // This event precedes subset processing. Keep the rejection
            // even if the parser refuses the non-resumable stop.
            self.rejected_doctype = true;
            let _ = self.stopper.stop(false);
        }
    }
}

fn xml_key(file: &File, source: &str) -> Result<String> {
    let bytes = read_config(file, source)?;
    let parse_error = || {
        error(format!(
            "cannot parse {source}: malformed XML or unsupported DTD"
        ))
    };
    let xml = decode_xml(&bytes).ok_or_else(|| {
        error(format!(
            "cannot parse {source}: invalid or unsupported XML encoding"
        ))
    })?;
    // Expat's name tables use a keyed hash; untrusted XML must not know its salt.
    let mut salt = [0; 16];
    getrandom::fill(&mut salt).map_err(|_| error("cannot obtain randomness for the XML parser"))?;
    // The input has already been decoded; don't reinterpret a legacy encoding
    // declaration. Use the same namespace separator as ElementTree.
    let options = Options::new().encoding(b"UTF-8").namespace_separator(b'}');
    let mut parser = Parser::try_with_options(salt, options).ok_or_else(parse_error)?;
    let mut key = XmlKey {
        stopper: parser.stopper(),
        depth: 0,
        text: None,
        capturing: false,
        rejected_doctype: false,
    };
    parser
        .parse_with(&mut key, xml.as_bytes(), true)
        .map_err(|_| parse_error())?;
    if key.rejected_doctype {
        return Err(parse_error());
    }
    let text = key
        .text
        .ok_or_else(|| error(format!("no <ApiKey> element in {source}")))?;
    let text = std::str::from_utf8(&text).map_err(|_| parse_error())?;
    validate_key(text, source)
}

fn prowlarr_url(
    env: &Environment<'_>,
    remote: bool,
    configured: Option<&str>,
    allow_remote: bool,
    allow_http: bool,
) -> Result<Url> {
    if remote && env.var("PROWLARR_URL").is_some() {
        return Err(error(
            "--remote and PROWLARR_URL are both set; unset one so the target is unambiguous",
        ));
    }
    if remote {
        let configured = configured.ok_or_else(|| error("--remote needs remote_url in config.toml, e.g. remote_url = \"https://prowlarr.example.invalid\""))?;
        let url = base_url(configured, "remote_url")?;
        if url.scheme() != "https" {
            return Err(error("remote_url must use https with --remote"));
        }
        return Ok(url);
    }
    let override_url = env.text("PROWLARR_URL")?;
    let url = base_url(
        override_url.as_deref().unwrap_or(DEFAULT_PROWLARR_URL),
        "PROWLARR_URL",
    )?;
    let is_loopback = match url.host() {
        Some(Host::Domain(domain)) => domain == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => {
            ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
        None => false,
    };
    if !is_loopback && !allow_remote {
        return Err(error(
            "refusing to send the API key to a non-loopback PROWLARR_URL; set PROWLARR_ALLOW_REMOTE=1 to allow it explicitly",
        ));
    }
    if !is_loopback && url.scheme() != "https" && !allow_http {
        return Err(error(
            "refusing to send the API key over plaintext HTTP to a non-loopback host; use https or set PROWLARR_ALLOW_INSECURE_HTTP=1 if you explicitly accept that risk",
        ));
    }
    Ok(url)
}

/// Validate a TVmaze API root before passing it to the HTTP client.
pub fn tvmaze_base_url(value: &str) -> Result<Url> {
    base_url(value, TVMAZE_ENV)
}

fn base_url(raw: &str, source: &str) -> Result<Url> {
    let invalid = || error(format!("{source} is invalid"));
    let text = raw.trim();
    if text.chars().any(char::is_control) || text.contains('\\') {
        return Err(invalid());
    }
    if text.is_empty() {
        return Err(error(format!("{source} cannot be empty")));
    }
    if text.chars().any(char::is_whitespace) {
        return Err(error(format!("{source} cannot contain whitespace")));
    }
    let (scheme, remainder) = text.split_once("://").ok_or_else(invalid)?;
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return Err(error(format!("{source} must use the http or https scheme")));
    }
    if remainder.contains('?') || remainder.contains('#') {
        return Err(error(format!(
            "{source} must not contain a query string or fragment"
        )));
    }
    let (authority, path) = remainder.split_once('/').unwrap_or((remainder, ""));
    if authority.is_empty() {
        return Err(error(format!("{source} must include a hostname")));
    }
    if authority.contains('@') {
        return Err(error(format!(
            "{source} must not contain embedded credentials"
        )));
    }
    let raw_host = if authority.starts_with('[') {
        let (host, _) = authority.split_once(']').ok_or_else(invalid)?;
        &authority[..=host.len()]
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    if authority.ends_with(':') || raw_host.contains('%') || path.split('/').any(is_dot_segment) {
        return Err(invalid());
    }
    let mut url = Url::parse(text).map_err(|_| invalid())?;
    match url.host() {
        // WHATWG accepts decimal/octal/hex and abbreviated IPv4 spellings.
        // Do not silently normalize one of those into a trusted loopback IP.
        Some(Host::Ipv4(ip)) if ip.to_string() == raw_host => (),
        Some(Host::Ipv6(_)) => (),
        Some(Host::Domain(domain)) if valid_domain(raw_host, domain) => (),
        _ => return Err(invalid()),
    }
    if !url.path().ends_with('/') || url.path().ends_with("//") {
        let path = format!("{}/", url.path().trim_end_matches('/'));
        url.set_path(&path);
    }
    Ok(url)
}

fn is_dot_segment(segment: &str) -> bool {
    [".", "..", "%2e", ".%2e", "%2e.", "%2e%2e"]
        .iter()
        .any(|dot| segment.eq_ignore_ascii_case(dot))
}

fn valid_domain(raw: &str, ascii: &str) -> bool {
    // Prevent compatibility mapping of a non-ASCII name onto loopback, while
    // retaining normal IDNs. UTS #46 also permits symbols (e.g. snowman) that
    // the reference HTTP client rejects under IDNA2008.
    if ascii == "localhost" && !raw.eq_ignore_ascii_case("localhost") {
        return false;
    }
    let categories = CodePointMapData::<GeneralCategory>::new();
    let allowed_chars = |text: &str| {
        text.chars().all(|c| {
            c.is_ascii()
                || matches!(c, '\u{3002}' | '\u{ff0e}' | '\u{ff61}')
                || matches!(
                    categories.get(c),
                    GeneralCategory::LowercaseLetter
                        | GeneralCategory::UppercaseLetter
                        | GeneralCategory::OtherLetter
                        | GeneralCategory::ModifierLetter
                        | GeneralCategory::NonspacingMark
                        | GeneralCategory::SpacingMark
                        | GeneralCategory::DecimalNumber
                )
        })
    };
    let labels = ascii.strip_suffix('.').unwrap_or(ascii);
    labels.len() <= 253
        && labels.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
        && allowed_chars(raw)
        && (!labels.split('.').any(|label| label.starts_with("xn--"))
            || allowed_chars(&url::quirks::domain_to_unicode(ascii)))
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
