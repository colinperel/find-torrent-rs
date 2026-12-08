use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    time::Duration,
};

use chrono::{NaiveDate, Weekday};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use serde_json::Value;
use url::Url;

use super::ShowSchedule;
use crate::{
    client::transport::{BodyError, bounded_json, safe_http_client, transport_kind},
    config::tvmaze_base_url,
    models::wire_text,
    titles::title_tokens,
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

#[derive(Deserialize)]
struct Candidate {
    id: u64,
    name: String,
}
#[derive(Deserialize)]
struct CandidateMatch {
    show: Candidate,
}

async fn request(
    http: &Client,
    base: &Url,
    path: &str,
    params: &[(&str, &str)],
    allow_missing: bool,
) -> Result<Option<Value>, AirdatesError> {
    let url = base
        .join(path)
        .map_err(|_| AirdatesError::CannotReach("InvalidURL"))?;
    let response = http
        .get(url)
        .query(params)
        .send()
        .await
        .map_err(|e| AirdatesError::CannotReach(transport_kind(&e)))?;
    match response.status() {
        StatusCode::OK => bounded_json(response, "TVmaze", "schedule lookup")
            .await
            .map(Some)
            .map_err(|e| match e {
                BodyError::Transport(kind) => AirdatesError::CannotReach(kind),
                BodyError::Rejected(_) => AirdatesError::UnexpectedResponse,
            }),
        StatusCode::NOT_FOUND if allow_missing => Ok(None),
        StatusCode::TOO_MANY_REQUESTS => Err(AirdatesError::RateLimited),
        status => Err(AirdatesError::Http(status)),
    }
}

/// Fetch a schedule for an exact show name. Bulk library checks (`unique`) refuse
/// an ambiguous remake. Send only the show name; never borrow Prowlarr's client.
pub async fn fetch_schedule(
    base_url: &str,
    show: &str,
    unique: bool,
) -> Result<Option<ShowSchedule>, AirdatesError> {
    let base = tvmaze_base_url(base_url).map_err(|_| AirdatesError::CannotReach("InvalidURL"))?;
    let http = safe_http_client(Duration::from_secs(5))
        .map_err(|_| AirdatesError::CannotReach("InitializationError"))?;
    let tokens = title_tokens(show);
    let body = if unique {
        let list = request(&http, &base, "search/shows", &[("q", show)], false)
            .await?
            .ok_or(AirdatesError::UnexpectedResponse)?;
        let candidates: Vec<CandidateMatch> =
            serde_json::from_value(list).map_err(|_| AirdatesError::UnexpectedResponse)?;
        let mut ids = BTreeSet::new();
        for CandidateMatch { show: candidate } in candidates {
            if candidate.id == 0 {
                return Err(AirdatesError::UnexpectedResponse);
            }
            if title_tokens(&candidate.name) == tokens {
                ids.insert(candidate.id);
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
    body.map(|v| parse_show(v, &tokens))
        .transpose()
        .map(Option::flatten)
}

#[derive(Deserialize)]
struct Show {
    name: String,
    #[serde(default)]
    status: Value,
    #[serde(rename = "_embedded")]
    embedded: Embedded,
}

#[derive(Deserialize)]
struct Embedded {
    #[serde(default)]
    episodes: Vec<serde_json::Map<String, Value>>,
}

fn parse_show(body: Value, wanted: &[String]) -> Result<Option<ShowSchedule>, AirdatesError> {
    let show: Show = serde_json::from_value(body).map_err(|_| AirdatesError::UnexpectedResponse)?;
    if wanted.is_empty() || title_tokens(&show.name) != wanted {
        return Ok(None);
    }
    let mut airdates = BTreeMap::new();
    let mut known = BTreeSet::new();
    for episode in show.embedded.episodes {
        let count = |field: &str| u32::try_from(episode.get(field)?.as_u64()?).ok();
        let (Some(season), Some(number)) = (count("season"), count("number")) else {
            continue;
        };
        if number == 0
            || episode
                .get("type")
                .and_then(wire_text)
                .is_some_and(|kind| kind != "regular")
        {
            continue;
        }
        known.insert((season, number));
        if let Some(day) = episode
            .get("airdate")
            .and_then(wire_text)
            .and_then(iso_date)
        {
            airdates.entry((season, number)).or_insert(day);
        }
    }
    Ok(Some(ShowSchedule::new(
        show.name,
        airdates,
        wire_text(&show.status).map(str::to_owned),
        known,
    )))
}

// Python date.fromisoformat accepts both compact and extended calendar/week dates.
fn iso_date(s: &str) -> Option<NaiveDate> {
    if !s.is_ascii() {
        return None;
    }
    let decimal = |digits: &str| {
        if digits.bytes().all(|b| b.is_ascii_digit()) {
            digits.parse::<u32>().ok()
        } else {
            None
        }
    };
    let year = i32::try_from(decimal(s.get(..4)?)?).ok()?;
    if year == 0 {
        return None;
    }
    let rest = &s[4..];
    let day = match rest.as_bytes() {
        [b'0'..=b'9', _, _, _] => {
            NaiveDate::from_ymd_opt(year, decimal(&rest[..2])?, decimal(&rest[2..])?)
        }
        [b'-', _, _, b'-', _, _] => {
            NaiveDate::from_ymd_opt(year, decimal(&rest[1..3])?, decimal(&rest[4..])?)
        }
        [b'W', _, _] | [b'W', _, _, _] | [b'-', b'W', _, _] | [b'-', b'W', _, _, b'-', _] => {
            let week = rest.trim_start_matches('-').strip_prefix('W')?;
            let weekday = match &week.as_bytes()[2..] {
                [] => Weekday::Mon,
                [d @ b'1'..=b'7'] | [b'-', d @ b'1'..=b'7'] => Weekday::try_from(d - b'1').ok()?,
                _ => return None,
            };
            NaiveDate::from_isoywd_opt(year, decimal(&week[..2])?, weekday)
        }
        _ => None,
    }?;
    (day >= NaiveDate::from_ymd_opt(1, 1, 1)? && day <= NaiveDate::from_ymd_opt(9999, 12, 31)?)
        .then_some(day)
}
