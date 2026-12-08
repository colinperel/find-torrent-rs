use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    time::Duration,
};

use reqwest::{Client, StatusCode};
use serde_json::Value;
use url::Url;

use super::{Episode, ShowSchedule};
use crate::{
    client::transport::{BodyError, bounded_json, safe_http_client, transport_kind},
    config::tvmaze_base_url,
    datetime::parse_date,
    models::{Magnitude, wire_text},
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
        StatusCode::OK => bounded_json(response, "TVmaze", "schedule lookup", None)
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
/// an ambiguous remake. Each request has a five-second connect and read budget,
/// not a five-second total deadline. Send only the show name; never borrow
/// Prowlarr's client.
pub async fn fetch_schedule(
    base_url: &str,
    show: &str,
    unique: bool,
) -> Result<Option<ShowSchedule>, AirdatesError> {
    let base = tvmaze_base_url(base_url).map_err(|_| AirdatesError::CannotReach("InvalidURL"))?;
    let http = safe_http_client(Some(Duration::from_secs(5)))
        .map_err(|_| AirdatesError::CannotReach("InitializationError"))?;
    let tokens = title_tokens(show);
    let body = if unique {
        let list = request(&http, &base, "search/shows", &[("q", show)], false)
            .await?
            .ok_or(AirdatesError::UnexpectedResponse)?;
        let candidates = list.as_array().ok_or(AirdatesError::UnexpectedResponse)?;
        let mut ids = BTreeSet::new();
        for candidate in candidates {
            let show = &candidate["show"];
            let id = Magnitude::from_json(&show["id"])
                .filter(|id| !id.is_zero())
                .ok_or(AirdatesError::UnexpectedResponse)?;
            let name = show["name"]
                .as_str()
                .ok_or(AirdatesError::UnexpectedResponse)?;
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
