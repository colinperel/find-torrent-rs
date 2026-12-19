use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    time::Duration,
};

use chrono::{DateTime, NaiveDateTime, Utc};
use reqwest::{Client, StatusCode};
use serde_json::Value;
use url::Url;

use super::{Episode, ShowSchedule};
use crate::{
    config::tvmaze_base_url,
    datetime::parse_date,
    models::{Magnitude, wire_text},
    titles::title_tokens,
    transport::{BodyError, bounded_json, safe_http_client, transport_kind},
};

/// Air-date failures skip an optional check, never the release search itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AirdatesError {
    RateLimited,
    Http(StatusCode),
    UnexpectedResponse,
    CannotReach(&'static str),
}
impl fmt::Display for AirdatesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RateLimited => f.write_str("TVmaze rate limit reached; try again later"),
            Self::Http(status) => write!(f, "TVmaze returned HTTP {}", status.as_u16()),
            Self::UnexpectedResponse => f.write_str("TVmaze returned an unexpected response"),
            Self::CannotReach(kind) => write!(f, "cannot reach TVmaze ({kind})"),
        }
    }
}
impl std::error::Error for AirdatesError {}

const MAX_RETRY_AFTER_SECS: u64 = 30;
const OPTIONAL_AIRDATES_DEADLINE: Duration = Duration::from_secs(5);

fn parse_http_date(raw: &str) -> Option<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc2822(raw) {
        return Some(dt.to_utc());
    }
    // RFC 9110 §5.6.7 obsolete HTTP-date formats (RFC 850 and ANSI C asctime).
    for fmt in ["%A, %d-%b-%y %H:%M:%S GMT", "%a %b %e %H:%M:%S %Y"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(raw, fmt) {
            return Some(naive.and_utc());
        }
    }
    None
}

fn parse_retry_after_value(raw: &str, now: DateTime<Utc>) -> Option<Duration> {
    let raw = raw.trim();
    if let Ok(secs) = raw.parse::<u64>() {
        return Some(Duration::from_secs(secs.min(MAX_RETRY_AFTER_SECS)));
    }
    let until = parse_http_date(raw)?;
    let wait = (until - now).to_std().unwrap_or(Duration::ZERO);
    Some(wait.min(Duration::from_secs(MAX_RETRY_AFTER_SECS)))
}

fn parse_retry_after(response: &reqwest::Response) -> Option<Duration> {
    let raw = response.headers().get("retry-after")?.to_str().ok()?;
    parse_retry_after_value(raw, Utc::now())
}

async fn request(
    http: &Client,
    base: &Url,
    path: &str,
    params: &[(&str, &str)],
    allow_missing: bool,
) -> Result<Option<Value>, (AirdatesError, Option<Duration>)> {
    let url = base
        .join(path)
        .map_err(|_| (AirdatesError::CannotReach("InvalidURL"), None))?;
    let response = http
        .get(url)
        .query(params)
        .send()
        .await
        .map_err(|e| (AirdatesError::CannotReach(transport_kind(&e).name()), None))?;
    match response.status() {
        StatusCode::OK => bounded_json(response, "TVmaze", "schedule lookup", None)
            .await
            .map(Some)
            .map_err(|e| match e {
                BodyError::Transport(kind) => (AirdatesError::CannotReach(kind.name()), None),
                BodyError::Rejected(_) => (AirdatesError::UnexpectedResponse, None),
            }),
        StatusCode::NOT_FOUND if allow_missing => Ok(None),
        StatusCode::TOO_MANY_REQUESTS => {
            let retry_after = parse_retry_after(&response);
            Err((AirdatesError::RateLimited, retry_after))
        }
        status => Err((AirdatesError::Http(status), None)),
    }
}

/// Fetch a schedule for an exact show name. Bulk library checks (`unique`) refuse
/// an ambiguous remake. Each request has a five-second connect and read budget,
/// not a five-second total deadline. Send only the show name; never borrow
/// Prowlarr's client.
pub async fn fetch_schedule(
    base_url: &str,
    show: &str,
    unique: bool,
) -> Result<Option<ShowSchedule>, AirdatesError> {
    fetch_schedule_with_retry_after(base_url, show, unique)
        .await
        .map_err(|(err, _)| err)
}

/// Fetch an optional non-bulk schedule bounded by a five-second total deadline.
pub async fn fetch_optional_schedule(
    base_url: &str,
    show: &str,
) -> Result<Option<ShowSchedule>, AirdatesError> {
    tokio::time::timeout(
        OPTIONAL_AIRDATES_DEADLINE,
        fetch_schedule_with_retry_after(base_url, show, false),
    )
    .await
    .map_err(|_| AirdatesError::CannotReach("Timeout"))?
    .map_err(|(err, _)| err)
}

/// Same as [`fetch_schedule`], also returning any bounded `Retry-After` hint
/// received with an HTTP 429 response.
pub async fn fetch_schedule_with_retry_after(
    base_url: &str,
    show: &str,
    unique: bool,
) -> Result<Option<ShowSchedule>, (AirdatesError, Option<Duration>)> {
    let base =
        tvmaze_base_url(base_url).map_err(|_| (AirdatesError::CannotReach("InvalidURL"), None))?;
    let http = safe_http_client(Some(Duration::from_secs(5)))
        .map_err(|_| (AirdatesError::CannotReach("InitializationError"), None))?;
    let tokens = title_tokens(show);
    let body = if unique {
        let list = request(&http, &base, "search/shows", &[("q", show)], false)
            .await?
            .ok_or((AirdatesError::UnexpectedResponse, None))?;
        let candidates = list
            .as_array()
            .ok_or((AirdatesError::UnexpectedResponse, None))?;
        let mut ids = BTreeSet::new();
        for candidate in candidates {
            let show = &candidate["show"];
            let id = Magnitude::from_json(&show["id"])
                .filter(|id| !id.is_zero())
                .ok_or((AirdatesError::UnexpectedResponse, None))?;
            let name = show["name"]
                .as_str()
                .ok_or((AirdatesError::UnexpectedResponse, None))?;
            if title_tokens(name) == tokens {
                ids.insert(id);
            }
        }
        let mut ids = ids.into_iter();
        let Some(id) = ids.next() else {
            return Ok(None);
        };
        if ids.next().is_some() {
            return Ok(None);
        }
        request(
            &http,
            &base,
            &format!("shows/{id}"),
            &[("embed", "episodes")],
            true,
        )
        .await?
    } else {
        request(
            &http,
            &base,
            "singlesearch/shows",
            &[("q", show), ("embed", "episodes")],
            true,
        )
        .await?
    };
    body.as_ref()
        .map(|v| parse_show(v, &tokens))
        .transpose()
        .map(Option::flatten)
        .map_err(|err| (err, None))
}

fn parse_show(body: &Value, wanted: &[String]) -> Result<Option<ShowSchedule>, AirdatesError> {
    let name = body["name"]
        .as_str()
        .ok_or(AirdatesError::UnexpectedResponse)?;
    let embedded = body["_embedded"]
        .as_object()
        .ok_or(AirdatesError::UnexpectedResponse)?;
    let episodes = match embedded.get("episodes") {
        Some(value) => value
            .as_array()
            .ok_or(AirdatesError::UnexpectedResponse)?
            .as_slice(),
        None => &[],
    };
    if episodes.iter().any(|ep| !ep.is_object()) {
        return Err(AirdatesError::UnexpectedResponse);
    }
    if wanted.is_empty() || title_tokens(name) != wanted {
        return Ok(None);
    }
    let mut airdates = BTreeMap::new();
    let mut undated = BTreeSet::new();
    for episode in episodes {
        let count = |field: &str| Magnitude::from_json(&episode[field]);
        let (Some(season), Some(number)) = (count("season"), count("number")) else {
            continue;
        };
        if number.is_zero()
            || episode
                .get("type")
                .and_then(wire_text)
                .is_some_and(|kind| kind != "regular")
        {
            continue;
        }
        let ep = Episode(season, number);
        if let Some(day) = episode
            .get("airdate")
            .and_then(wire_text)
            .and_then(parse_date)
        {
            airdates.entry(ep).or_insert(day);
        } else {
            undated.insert(ep);
        }
    }
    Ok(Some(ShowSchedule::new(
        name,
        airdates,
        wire_text(&body["status"]).map(str::to_owned),
        undated,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_parses_delay_seconds_and_http_dates_bounded() {
        let now = DateTime::parse_from_rfc2822("Thu, 10 Dec 2026 19:00:00 GMT")
            .unwrap()
            .to_utc();
        assert_eq!(
            parse_retry_after_value("12", now),
            Some(Duration::from_secs(12))
        );
        assert_eq!(
            parse_retry_after_value("120", now),
            Some(Duration::from_secs(MAX_RETRY_AFTER_SECS))
        );
        assert_eq!(
            parse_retry_after_value("Thu, 10 Dec 2026 19:00:20 GMT", now),
            Some(Duration::from_secs(20))
        );
        assert_eq!(
            parse_retry_after_value("Thu, 10 Dec 2026 19:05:00 GMT", now),
            Some(Duration::from_secs(MAX_RETRY_AFTER_SECS))
        );
        assert_eq!(
            parse_retry_after_value("Thu, 10 Dec 2026 18:59:50 GMT", now),
            Some(Duration::ZERO)
        );
        assert_eq!(
            parse_retry_after_value("Thursday, 10-Dec-26 19:00:15 GMT", now),
            Some(Duration::from_secs(15))
        );
        assert_eq!(parse_retry_after_value("not-a-delay", now), None);
    }
}
