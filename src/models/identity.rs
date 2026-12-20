//! Content and grab-target identity of a release.
use std::collections::BTreeSet;

use data_encoding::{BASE32_NOPAD, HEXLOWER};
use url::form_urlencoded;

use super::{Magnitude, Release, ReleaseProtocol};

#[derive(Clone, PartialEq, Eq, Hash)]
pub enum ContentKey {
    Hash(String),
    Listing(ReleaseProtocol, Magnitude, String, String, BTreeSet<String>),
}

fn normalized_hash(s: &str) -> Option<String> {
    if s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(s.to_ascii_lowercase());
    }
    if s.len() != 32 {
        return None;
    }
    BASE32_NOPAD
        .decode(s.to_ascii_uppercase().as_bytes())
        .ok()
        .map(|v| HEXLOWER.encode(&v))
}
pub(crate) fn magnet_hashes(value: Option<&str>) -> Vec<String> {
    let Some(s) = value else { return vec![] };
    if !s
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("magnet:?"))
        || s.contains(['\t', '\r', '\n'])
    {
        return vec![];
    }
    form_urlencoded::parse(s[8..].split('#').next().unwrap_or("").as_bytes())
        .filter_map(|(k, v)| {
            (k == "xt"
                && v.get(..9)
                    .is_some_and(|p| p.eq_ignore_ascii_case("urn:btih:")))
            .then(|| normalized_hash(&v[9..]))
            .flatten()
        })
        .collect()
}

impl Release {
    pub fn grab_target(&self) -> Option<(&Magnitude, &str)> {
        Some((self.indexer_id.as_ref()?, self.guid.as_deref()?))
    }
    pub fn can_grab(&self) -> bool {
        self.grab_target().is_some()
    }
    pub fn content_key(&self) -> Option<ContentKey> {
        let mut hashes = BTreeSet::new();
        if self.protocol == ReleaseProtocol::Torrent {
            hashes.extend(self.info_hash.as_deref().and_then(normalized_hash));
            for url in [&self.guid, &self.magnet_url, &self.download_url] {
                hashes.extend(magnet_hashes(url.as_deref()))
            }
            if hashes.len() == 1 {
                return hashes.pop_first().map(ContentKey::Hash);
            }
        }
        let (id, guid) = self.grab_target()?;
        Some(ContentKey::Listing(
            self.protocol,
            id.clone(),
            guid.to_owned(),
            self.title.clone(),
            hashes,
        ))
    }
}
