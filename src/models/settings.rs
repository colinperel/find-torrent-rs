//! Effective configuration records and built-in defaults.
use std::collections::BTreeSet;

use super::{Magnitude, ProtocolFilter, SortOrder};

pub const DEFAULT_MIN_SEEDERS: u64 = 5;
pub const DEFAULT_SEARCH_LIMIT: u64 = 400;
pub const DEFAULT_PROWLARR_URL: &str = "http://127.0.0.1:9696/";
pub const DEFAULT_TVMAZE_URL: &str = "https://api.tvmaze.com/";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigDefaults {
    pub ranking: crate::titles::Ranking,
    pub min_seeders: Option<Magnitude>,
    pub max_size_bytes: Option<Magnitude>,
    pub resolution: Option<BTreeSet<String>>,
    pub protocol_filter: Option<ProtocolFilter>,
    pub sort_order: Option<SortOrder>,
    pub english_only: Option<bool>,
    pub hide_suspect: Option<bool>,
    pub hide_in_library: Option<bool>,
    pub season_only: Option<bool>,
    pub categories: Option<Vec<Magnitude>>,
}

#[derive(Clone)]
pub struct Settings {
    pub base_url: url::Url,
    pub api_key: String,
    pub movies_dir: Option<std::path::PathBuf>,
    pub movies_dir_explicit: bool,
    pub tv_dir: Option<std::path::PathBuf>,
    pub tv_dir_explicit: bool,
    pub media_dir: Option<std::path::PathBuf>,
    pub history: bool,
    pub history_path: Option<std::path::PathBuf>,
    pub tvmaze_url: Option<url::Url>,
    pub tvmaze_cache_path: Option<std::path::PathBuf>,
    pub defaults: ConfigDefaults,
}
