//! Parse and validate TOML, including defaults and private key storage.

use std::ffi::OsStr;
use std::fs::File;
use std::path::{Path, PathBuf};

use toml::de::{DeInteger, DeTable, DeValue};

use super::{Environment, Result, error, library_path, read_config};
use crate::models::{
    ConfigDefaults, Magnitude, category_ids, nonnegative_int, parse_resolution, size_to_bytes,
};

pub(super) struct UserConfig {
    pub(super) history: bool,
    pub(super) airdates: bool,
    pub(super) api_key: Option<String>,
    pub(super) remote_url: Option<String>,
    pub(super) movies_dir: Option<PathBuf>,
    pub(super) tv_dir: Option<PathBuf>,
    pub(super) defaults: ConfigDefaults,
}

pub(super) fn load_toml(path: &Path, env: &Environment<'_>) -> Result<UserConfig> {
    let file = read_config(path, "config.toml")?;
    let mut config = if let Some((_, bytes)) = &file {
        let text = std::str::from_utf8(bytes)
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

    let history = take(&mut config, "", "history", "a boolean", |v| v.as_bool())?.unwrap_or(false);
    let airdates =
        take(&mut config, "", "airdates", "a boolean", |v| v.as_bool())?.unwrap_or(false);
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
    if let (Some(_), Some((file, _))) = (&api_key, &file) {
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
