//! Resolve local configuration before handing settings to any network client.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use icu_properties::{CodePointMapData, props::GeneralCategory};
use toml::{Table, Value};
use url::{Host, Url};

use crate::models::{
    ConfigDefaults, DEFAULT_PROWLARR_URL, DEFAULT_TVMAZE_URL, Settings, category_ids,
    parse_resolution, size_to_bytes,
};

const APP_NAME: &str = env!("CARGO_PKG_NAME");
const MOVIES_ENV: &str = "FIND_TORRENT_MOVIES_DIR";
const TV_ENV: &str = "FIND_TORRENT_TV_DIR";
const TVMAZE_ENV: &str = "FIND_TORRENT_TVMAZE_URL";
const CONFIG_LIMIT: u64 = 1024 * 1024;
const SETTINGS_ENV: &[&str] = &[
    "HOME",
    "XDG_CONFIG_HOME",
    "XDG_STATE_HOME",
    "PROWLARR_APP_URL",
    "PROWLARR_URL",
    "PROWLARR_ALLOW_REMOTE",
    "PROWLARR_ALLOW_INSECURE_HTTP",
    "PROWLARR_API_KEY",
    "PROWLARR_CONFIG_XML",
    MOVIES_ENV,
    TV_ENV,
    TVMAZE_ENV,
];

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
    values: &'a HashMap<String, String>,
    use_system_home: bool,
}

impl Environment<'_> {
    fn get(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(String::as_str)
    }

    fn home(&self) -> Result<PathBuf> {
        let home = match self.get("HOME") {
            Some("") => return Err(error("HOME cannot be empty")),
            Some(raw) => PathBuf::from(raw),
            None => self
                .use_system_home
                .then(std::env::home_dir)
                .flatten()
                .ok_or_else(|| {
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
        if let Some(raw) = self.get(name) {
            let path = Path::new(raw);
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

    fn history_path(&self) -> Option<PathBuf> {
        Some(
            self.xdg_root("XDG_STATE_HOME", ".local/state")
                .ok()?
                .join(APP_NAME)
                .join("history"),
        )
    }

    fn flag(&self, name: &str) -> Result<bool> {
        match self
            .get(name)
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

    fn expand_path(&self, raw: &str, source: &str) -> Result<PathBuf> {
        let path = Path::new(raw);
        reject_nul(path, source)?;
        let mut components = path.components();
        match components.find(|c| *c != Component::CurDir) {
            Some(Component::Normal(prefix)) if prefix == OsStr::new("~") => self
                .home()
                .map(|home| home.join(components.as_path()))
                .map_err(|err| error(format!("{source}: {err}"))),
            Some(Component::Normal(prefix)) if prefix.as_encoded_bytes().starts_with(b"~") => {
                Err(error(format!("{source}: cannot expand home directory")))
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

fn process_environment(names: &[&str]) -> Result<HashMap<String, String>> {
    names
        .iter()
        .filter_map(|&name| std::env::var_os(name).map(|raw| (name, raw)))
        .map(|(name, raw)| {
            let value = raw
                .into_string()
                .map_err(|_| error(format!("{name} must be valid UTF-8")))?;
            Ok((name.to_owned(), value))
        })
        .collect()
}

/// Resolve the TOML location for help text without opening it or reading credentials.
pub fn default_config_path() -> Result<PathBuf> {
    Environment {
        values: &process_environment(&["HOME", "XDG_CONFIG_HOME"])?,
        use_system_home: true,
    }
    .config_path()
}

/// Load settings from the process's supported environment variables and local files.
pub fn load_settings(remote: bool, host: &HostDefaults) -> Result<Settings> {
    load(
        remote,
        host,
        &Environment {
            values: &process_environment(SETTINGS_ENV)?,
            use_system_home: true,
        },
    )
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
            values: env,
            use_system_home: false,
        },
    )
}

fn load(remote: bool, host: &HostDefaults, env: &Environment<'_>) -> Result<Settings> {
    let path = env.config_path()?;
    if env.get("PROWLARR_APP_URL").is_some() {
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
            .then(|| tvmaze_base_url(env.get(TVMAZE_ENV).unwrap_or(DEFAULT_TVMAZE_URL)))
            .transpose()?,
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
    if let Some(raw) = env.get(name) {
        return Ok((library_path(env, raw, name)?, true));
    }
    let explicit = configured.is_some();
    Ok((
        configured.or_else(|| host.map(|root| root.join(child))),
        explicit,
    ))
}

fn library_path(env: &Environment<'_>, raw: &str, source: &str) -> Result<Option<PathBuf>> {
    let raw = raw.trim();
    (!raw.is_empty())
        .then(|| env.expand_path(raw, source))
        .transpose()
}

fn open_config(path: &Path, source: &str) -> Result<Option<File>> {
    match File::open(path) {
        Ok(file) => Ok(Some(file)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(error(format!("cannot read {source}"))),
    }
}

fn read_config(file: &File, source: &str) -> Result<String> {
    let mut bytes = Vec::new();
    file.take(CONFIG_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| error(format!("cannot read {source}")))?;
    if bytes.len() as u64 > CONFIG_LIMIT {
        return Err(error(format!("cannot read {source}: file exceeds 1 MiB")));
    }
    String::from_utf8(bytes).map_err(|_| error(format!("cannot parse {source}: expected UTF-8")))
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
    let mut config = if let Some(file) = &file {
        let text = read_config(file, "config.toml")?;
        toml::from_str::<Table>(&text).map_err(|err| {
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
    } else {
        Table::new()
    };

    let history = take(&mut config, "", "history", "a boolean", |v| v.as_bool())?.unwrap_or(true);
    let airdates = take(&mut config, "", "airdates", "a boolean", |v| v.as_bool())?.unwrap_or(true);
    let api_key = take_text(&mut config, "", "api_key")?.filter(|s| !s.is_empty());
    let remote_url = take(&mut config, "", "remote_url", "a string", |v| {
        v.as_str().map(str::to_owned)
    })?
    .filter(|s| !s.trim().is_empty() || s.chars().any(char::is_control));
    let mut library = take_table(&mut config, "library")?;
    let movies_dir = take_text(&mut library, "library.", "movies_dir")?
        .map(|s| library_path(env, &s, "library.movies_dir"))
        .transpose()?
        .flatten();
    let tv_dir = take_text(&mut library, "library.", "tv_dir")?
        .map(|s| library_path(env, &s, "library.tv_dir"))
        .transpose()?
        .flatten();
    reject_unknown(&library, "library.")?;
    let defaults = take_table(&mut config, "defaults")?;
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
        defaults: parse_defaults(defaults)?,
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
fn take<T>(
    table: &mut Table,
    prefix: &str,
    key: &str,
    expected: &str,
    parse: impl FnOnce(Value) -> Option<T>,
) -> Result<Option<T>> {
    table
        .remove(key)
        .map(|v| parse(v).ok_or_else(|| error(format!("{prefix}{key}: expected {expected}"))))
        .transpose()
}

fn take_table(table: &mut Table, key: &str) -> Result<Table> {
    Ok(take(table, "", key, "a table", |v| match v {
        Value::Table(table) => Some(table),
        _ => None,
    })?
    .unwrap_or_default())
}

fn take_text(table: &mut Table, prefix: &str, key: &str) -> Result<Option<String>> {
    take(table, prefix, key, "a string", |v| {
        v.as_str().map(|s| s.trim().to_owned())
    })
}

fn reject_unknown(table: &Table, prefix: &str) -> Result<()> {
    if let Some(key) = table.keys().next() {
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

fn take_list(table: &mut Table, key: &str, integers: bool) -> Result<Option<String>> {
    take(
        table,
        "defaults.",
        key,
        if integers {
            "a string or array of strings or integers"
        } else {
            "a string or array of strings"
        },
        |v| match v {
            Value::String(text) => Some(text),
            Value::Array(parts) => parts
                .into_iter()
                .map(|part| match part {
                    Value::String(text) => Some(text),
                    Value::Integer(id) if integers => Some(id.to_string()),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()
                .map(|parts| parts.join(",")),
            _ => None,
        },
    )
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

fn parse_defaults(mut table: Table) -> Result<ConfigDefaults> {
    let defaults = ConfigDefaults {
        min_seeders: take(
            &mut table,
            "defaults.",
            "min_seeders",
            "a nonnegative integer",
            |v| u64::try_from(v.as_integer()?).ok(),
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
    if let Some(raw) = env.get("PROWLARR_API_KEY") {
        return validate_key(raw, "PROWLARR_API_KEY");
    }
    if let Some(raw) = env.get("PROWLARR_CONFIG_XML") {
        let source = "PROWLARR_CONFIG_XML";
        let raw = raw.trim();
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

fn xml_key(file: &File, source: &str) -> Result<String> {
    let xml = read_config(file, source)?;
    let parse_error = || {
        error(format!(
            "cannot parse {source}: malformed XML or unsupported DTD"
        ))
    };
    let doc = match roxmltree::Document::parse(&xml) {
        Ok(doc) => doc,
        Err(roxmltree::Error::DtdDetected) => {
            // Permit only a bare <!DOCTYPE name>. roxmltree still validates the name
            // and syntax; do not let it process internal subsets or external IDs.
            if !xml.match_indices("<!DOCTYPE").all(|(start, marker)| {
                xml[start + marker.len()..]
                    .split_once('>')
                    .is_some_and(|(declaration, _)| {
                        !declaration.contains(['<', '[', '\'', '"'])
                            && declaration.split_ascii_whitespace().count() == 1
                    })
            }) {
                return Err(parse_error());
            }
            roxmltree::Document::parse_with_options(
                &xml,
                roxmltree::ParsingOptions {
                    allow_dtd: true,
                    ..Default::default()
                },
            )
            .map_err(|_| parse_error())?
        }
        Err(_) => return Err(parse_error()),
    };
    let element = doc
        .root_element()
        .descendants()
        .skip(1)
        .find(|node| node.has_tag_name("ApiKey") && node.tag_name().namespace().is_none())
        .ok_or_else(|| error(format!("no <ApiKey> element in {source}")))?;
    validate_key(element.text().unwrap_or_default(), source)
}

fn prowlarr_url(
    env: &Environment<'_>,
    remote: bool,
    configured: Option<&str>,
    allow_remote: bool,
    allow_http: bool,
) -> Result<Url> {
    let override_url = env.get("PROWLARR_URL");
    if remote && override_url.is_some() {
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
    let url = base_url(override_url.unwrap_or(DEFAULT_PROWLARR_URL), "PROWLARR_URL")?;
    let is_loopback = match url.host() {
        Some(Host::Domain(domain)) => domain == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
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
    if raw.chars().any(char::is_control) || text.contains('\\') {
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
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        && allowed_chars(raw)
        && (!labels.split('.').any(|label| label.starts_with("xn--"))
            || allowed_chars(&url::quirks::domain_to_unicode(ascii)))
}
