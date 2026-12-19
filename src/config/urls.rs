//! Endpoint validation and explicit opt-ins for non-loopback Prowlarr access.

use icu_properties::{CodePointMapData, props::GeneralCategory};
use url::{Host, Url};

use super::{Environment, Result, TVMAZE_ENV, error};
use crate::models::DEFAULT_PROWLARR_URL;

pub(super) fn prowlarr_url(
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
