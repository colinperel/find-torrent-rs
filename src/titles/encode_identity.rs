use std::collections::{BTreeMap, BTreeSet};

use super::kind::has_loose_episode;
use super::tokens::{WORD_TOKEN, normalized_name};
use super::{
    EPISODE_PATTERN, Kind, decimal, indexed_episodes, parsed_title, pattern, quality_tokens,
    release_episodes, release_kind, season_markers,
};

pattern!(NAME_SEPARATORS: regex = r"[\s._-]+");
pattern!(YEAR: fancy_regex = r"(?<![\pL\pN])(?:19|20)[0-9]{2}(?![\pL\pN])");
pattern!(EXTRA_CONTENT: fancy_regex = concat!(
    r"(?i)(?<![\pL\pN_])(?:\d{1,2}x\d{1,3}|(?:parts?|pt|vol(?:ume)?s?|d[iİı]s[ck]s?|cd)[0-9]*|",
    r"spec[iİı]als?|extras?|bonus|collect[iİı]on|anthology|complete|",
    r"extended|unrated|uncut|theatr[iİı]cal|ed[iİı]t[iİı]on|open[ .-]+matte|fan[ .-]+ed[iİı]t|",
    r"d[iİı]rector(?:[' .-]?s)?[ .-]+cut|f[iİı]nal[ .-]+cut|w[iİı]th|and)\b",
    r"|(?<![\pL\pN_])\+(?![\pL\pN_])|&"
));
const MARKER_SEPARATORS: [char; 8] = [' ', '.', '_', '-', '(', ')', '[', ']'];

/// Casefolded, NFC name with normalized separators; season (or film year);
/// and exact episodes (empty for films). Other name punctuation is preserved.
pub type EncodeIdentity = (String, u32, Vec<u32>);

fn name(value: &str) -> String {
    // Keep punctuation unrelated to release-name separators: C++ is not C.
    NAME_SEPARATORS
        .replace_all(&normalized_name(value), " ")
        .trim()
        .to_owned()
}

fn plain_suffix(tail: &str) -> bool {
    if !matches!(EXTRA_CONTENT.is_match(&tail.replace('_', " ")), Ok(false))
        || !matches!(YEAR.is_match(tail), Ok(false))
    {
        return false;
    }
    let (seasons, ranges) = season_markers(tail);
    seasons.is_empty() && ranges.is_empty() && !has_loose_episode(tail)
}

/// Identifies alternate encodes only when an exact episode/span or film year
/// meets video metadata at the identity boundary. Packs, sparse episode runs,
/// extra-content clues and titles past the parse limit remain ungrouped.
pub fn encode_identity(title: &str) -> Option<EncodeIdentity> {
    if parsed_title(title).len() != title.len() {
        return None;
    }
    encode_from_tokens(title, &quality_tokens(title))
}

pub(crate) fn encode_from_tokens(
    title: &str,
    tokens: &[super::QualityToken],
) -> Option<EncodeIdentity> {
    if parsed_title(title).len() != title.len() {
        return None;
    }
    let video_starts: BTreeSet<_> = tokens
        .iter()
        .filter(|tag| matches!(tag.role, "resolution" | "source" | "codec"))
        .map(|tag| tag.start)
        .collect();
    let first_video = *video_starts.first()?;
    let metadata_follows = |end| {
        let tail = &title[end..];
        video_starts.contains(&(title.len() - tail.trim_start_matches(MARKER_SEPARATORS).len()))
            && plain_suffix(tail)
    };
    if let Some(marker) = EPISODE_PATTERN.find(title).ok()? {
        if !title[..marker.start()].ends_with(MARKER_SEPARATORS) || first_video < marker.start() {
            return None;
        }
        let (_, season, span) = release_episodes(title)?;
        if !metadata_follows(marker.end()) {
            return None;
        }
        // The ownership span may conservatively fill holes; that does not
        // prove identical content to a true range.
        if indexed_episodes(title)
            .into_iter()
            .ne(span.iter().map(|&number| (season, number)))
        {
            return None;
        }
        return Some((name(&title[..marker.start()]), season, span));
    }
    if release_kind(title) == Kind::Pack || has_loose_episode(title) {
        return None;
    }
    let year = YEAR.find_iter(title).last()?.ok()?;
    if first_video < year.start() || !metadata_follows(year.end()) {
        return None;
    }
    let name = name(title[..year.start()].trim_end_matches(MARKER_SEPARATORS));
    if !WORD_TOKEN.is_match(&name) {
        return None;
    }
    Some((name, decimal(year.as_str())?, Vec::new()))
}

/// Whether an [`EncodeIdentity`] represents a film or an episode/span.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Film,
    Episode,
}

impl MediaKind {
    pub fn of(identity: &EncodeIdentity) -> Self {
        if identity.2.is_empty() {
            Self::Film
        } else {
            Self::Episode
        }
    }
}

/// Count duplicate encodes sharing the same media identity across a set of
/// picks, returning `(kind, count)` for each identity with `count >= 2` in
/// first-seen order.
pub fn duplicate_media_counts<'a>(
    items: impl IntoIterator<Item = (Option<&'a EncodeIdentity>, &'a str)>,
) -> Vec<(MediaKind, usize)> {
    let mut counts: BTreeMap<EncodeIdentity, usize> = BTreeMap::new();
    let mut order: Vec<EncodeIdentity> = Vec::new();
    for (cached, title) in items {
        let Some(identity) = cached.cloned().or_else(|| encode_identity(title)) else {
            continue;
        };
        let count = counts.entry(identity.clone()).or_insert(0);
        if *count == 0 {
            order.push(identity);
        }
        *count += 1;
    }
    order
        .into_iter()
        .filter_map(|identity| {
            let count = counts[&identity];
            (count >= 2).then(|| (MediaKind::of(&identity), count))
        })
        .collect()
}
