use std::collections::BTreeSet;

use super::seasons::SEASON_BARE;
use super::tokens::{WORD_TOKEN, title_whitespace};
use super::{EPISODE_PATTERN, decimal, is_decimal, parsed_title, pattern};

fn language_tag(token: &str) -> Option<&'static str> {
    Some(match token {
        "EN" | "ENG" | "ENGLISH" => "English",
        "ITA" | "ITALIAN" => "Italian",
        "FRENCH" | "TRUEFRENCH" | "VFF" | "VFQ" => "French",
        "GERMAN" => "German",
        "SPANISH" | "LATINO" | "CASTELLANO" | "ESP" => "Spanish",
        "HINDI" => "Hindi",
        "TAMIL" => "Tamil",
        "TELUGU" => "Telugu",
        "RUS" | "RUSSIAN" => "Russian",
        "KOREAN" => "Korean",
        "JAPANESE" => "Japanese",
        "CHINESE" => "Chinese",
        "POLISH" => "Polish",
        "PORTUGUESE" => "Portuguese",
        "DUTCH" => "Dutch",
        "TURKISH" => "Turkish",
        "ARABIC" => "Arabic",
        _ => return None,
    })
}

fn subtitle_tag(token: &str) -> Option<&'static str> {
    match token {
        "VOSTFR" | "SUBFRENCH" => Some("French"),
        "VOSE" => Some("Spanish"),
        _ => None,
    }
}

fn subtitle_word(token: &str) -> bool {
    matches!(
        token,
        "SUB"
            | "SUBS"
            | "SUBBED"
            | "SUBTITLE"
            | "SUBTITLES"
            | "SUBTITLED"
            | "SUBTITULADO"
            | "SUBTITULADOS"
            | "SUBTITULADA"
            | "SUBTITULADAS"
    )
}

fn unnamed_track(token: &str) -> bool {
    matches!(token, "MULTI" | "DUAL")
}

fn language_context(token: &str) -> bool {
    unnamed_track(token)
        || matches!(token, "NORDIC" | "DL")
        || subtitle_word(token)
        || subtitle_tag(token).is_some()
}

fn subtitle_list_tag(token: &str) -> bool {
    unnamed_track(token)
        || language_tag(token).is_some()
        || matches!(token, "FR" | "DE" | "ES" | "IT" | "PL" | "GER" | "NORDIC")
}

pattern!(LANGUAGE_ANCHOR: fancy_regex = r"(?i)(?<![\pL\pN])(?:19\d{2}|20\d{2}|S\d{2}(?:E\d{2,3})?|\d{3,4}p)(?![\pL\pN])");
pattern!(WHOLE_EPISODE: fancy_regex = r"(?i)(?<![\pL\pN])S\d{1,2}E\d");
pattern!(LANGUAGE_METADATA: fancy_regex = concat!(
    r"(?i)(?<![\pL\pN])(?:\d{3,4}p|1080[iİı]|4k|uhd|web[ ._-]?(?:dl|r[iİı]p)|web|",
    r"blu[ ._-]?ray|bd[ ._-]?r[iİı]p|br[ ._-]?r[iİı]p|hdtv|dvd(?:r[iİı]p)?|remux|",
    r"x26[45]|h[ .]?26[45]|hevc|avc|av1|xv[iİı]d)(?![\pL\pN])"
));
pattern!(LANGUAGE_AUDIO: regex = concat!(
    r"\A(?:DTS(?:HD|MA|D|MD|LD)?|(?:E?AC3)(?:D|MD|LD)?|DDP?\d*|DUBBED|",
    r"AAC|TRUEHD|ATMOS|SYNCED|AUDIO|HD|MD|LD|\d)\z"
));
pattern!(LANGUAGE_GROUP: regex = r"(?i)\s*-(?P<group>[\pL\pN]+)(?P<tail>(?:\.(?:mkv|mp4|av[iİı]))?(?:\s*\[[^\]]*\])*\s*)\z");
pattern!(TECH_ACRONYM: regex = r"\A[A-Z]{2,3}\z");
pattern!(TECH_ALNUM: regex = r"\A[A-Z]{1,3}\d{1,3}[A-Z]{0,2}\z");
pattern!(TRAILING_WORD: fancy_regex = r"[\pL\pN]+(?=\n?\z)");

fn language_audio_token(raw: &str, upper: &str) -> bool {
    if LANGUAGE_METADATA
        .find(upper)
        .is_ok_and(|found| found.is_some_and(|m| m.start() == 0 && m.end() == upper.len()))
    {
        return false;
    }
    LANGUAGE_AUDIO.is_match(upper) || TECH_ACRONYM.is_match(raw) || TECH_ALNUM.is_match(upper)
}

// Only reached for tokens whose uppercase form is an ASCII language tag;
// any titlecase-category character would uppercase to a non-ASCII letter.
fn is_title_case(token: &str) -> bool {
    let mut chars = token.chars();
    chars.next().is_some_and(char::is_uppercase) && chars.all(char::is_lowercase)
}

fn language_prefix(tokens: &[&str], season: u32, episode: bool) -> bool {
    for (index, &raw) in tokens.iter().enumerate() {
        let upper = raw.to_uppercase();
        let token = upper.as_str();
        if language_tag(token).is_some() {
            // Title Case is probably the episode name. German scene tags
            // explicitly use that casing, so German is the exception.
            if episode && token != "GERMAN" && is_title_case(raw) {
                return false;
            }
        } else if token == "SEASON" {
            if episode || tokens.get(index + 1).and_then(|next| decimal(next)) != Some(season) {
                return false;
            }
        } else if token.chars().all(is_decimal) {
            if (episode || decimal(token) != Some(season)) && !language_audio_token(raw, token) {
                return false;
            }
        } else if !(matches!(token, "REPACK" | "PROPER" | "INTERNAL")
            || (!episode && matches!(token, "COMPLETE" | "SERIES" | "PACK"))
            || language_context(token)
            || language_audio_token(raw, token))
        {
            return false;
        }
    }
    true
}

/// Named audio, subtitles and unnamed tracks claimed by release metadata.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LanguageEvidence {
    /// Canonical names explicitly tagged as audio.
    pub audio: BTreeSet<&'static str>,
    /// Canonical names explicitly tagged as subtitles.
    pub subtitles: BTreeSet<&'static str>,
    /// Other tracks are signaled without their languages being named.
    pub unnamed_audio: bool,
}

impl LanguageEvidence {
    /// Whether an audio tag explicitly names English.
    pub fn english_audio(&self) -> bool {
        self.audio.contains("English")
    }

    /// Whether there is named non-English audio and neither English nor
    /// unnamed audio evidence. Subtitle evidence does not affect this test.
    pub fn foreign_audio(&self) -> bool {
        !self.audio.is_empty() && !(self.english_audio() || self.unnamed_audio)
    }
}

/// Returns only named audio languages, not subtitles or unnamed tracks.
pub fn release_languages(title: &str) -> BTreeSet<&'static str> {
    language_evidence(title).audio
}

/// Reads language tags in the release metadata, excluding title text,
/// unconfirmed episode-name tags, and uploader group names.
pub fn language_evidence(title: &str) -> LanguageEvidence {
    parse_evidence(title).unwrap_or_default()
}

fn parse_evidence(title: &str) -> Option<LanguageEvidence> {
    let mut probe = parsed_title(title);
    if probe.len() != title.len() {
        // Do not turn a word cut by the parse limit into a valid tag.
        if let Some(last) = TRAILING_WORD.find(probe).ok()? {
            probe = &probe[..last.start()];
        }
    }
    let anchor = LANGUAGE_ANCHOR.find(probe).ok()?;
    let episode = EPISODE_PATTERN.captures(probe).ok()?;
    let mut whole_marker = false;
    let marker = if let Some(episode) = &episode {
        let found = episode.get(0)?;
        // Without another anchor, a marker inside a longer word proves nothing.
        whole_marker = WHOLE_EPISODE
            .find_from_pos(probe, found.start())
            .ok()?
            .is_some_and(|m| m.start() == found.start())
            && WORD_TOKEN
                .find(&probe[found.end()..])
                .is_none_or(|m| m.start() != 0);
        Some((found.end(), decimal(&episode["season"])?))
    } else if let Some(season) = SEASON_BARE.captures(probe).ok()? {
        whole_marker = true;
        Some((season.get(0)?.end(), decimal(&season[1])?))
    } else {
        None
    };
    if anchor.is_none() && !whole_marker {
        return None;
    }
    let metadata_start = if let Some((end, season)) = marker {
        let technical = LANGUAGE_METADATA.find_from_pos(probe, end).ok()??;
        let prefix: Vec<_> = WORD_TOKEN
            .find_iter(&probe[end..technical.start()])
            .map(|m| m.as_str())
            .collect();
        if language_prefix(&prefix, season, episode.is_some()) {
            end
        } else {
            technical.start()
        }
    } else {
        anchor?.end()
    };
    let metadata = &probe[metadata_start..];
    if let Some(group) = LANGUAGE_GROUP.captures(metadata) {
        let tag = group["group"].to_uppercase();
        let prefix = &metadata[..group.get(0)?.start()];
        let paired = TRAILING_WORD
            .find(prefix.trim_end_matches(title_whitespace))
            .ok()?
            .is_some_and(|previous| {
                let previous = previous.as_str().to_uppercase();
                language_context(&previous) || language_tag(&previous).is_some()
            });
        // Strip plain uploader groups, but not paired tags (ITA-ENG),
        // subtitle indicators, or bracket metadata attached to the group.
        if !(language_context(&tag) || (language_tag(&tag).is_some() && paired)) {
            return Some(classify_metadata(&format!("{prefix}{}", &group["tail"])));
        }
    }
    Some(classify_metadata(metadata))
}

fn classify_metadata(metadata: &str) -> LanguageEvidence {
    let raw: Vec<_> = WORD_TOKEN.find_iter(metadata).map(|m| m.as_str()).collect();
    let tokens: Vec<_> = raw.iter().map(|token| token.to_uppercase()).collect();
    let mut subtitle_positions = vec![false; tokens.len()];
    let mut evidence = LanguageEvidence::default();
    for (index, token) in tokens.iter().enumerate() {
        if let Some(language) = subtitle_tag(token) {
            evidence.subtitles.insert(language);
        } else if subtitle_word(token) {
            let start = index + 1;
            let end = start
                + tokens[start..]
                    .iter()
                    .take_while(|tag| subtitle_list_tag(tag))
                    .count();
            if start < end {
                subtitle_positions[start..end].fill(true);
            } else if index > 0 {
                subtitle_positions[index - 1] = true;
            }
        }
    }
    let mut language_run = false;
    for (index, (raw, token)) in raw.into_iter().zip(tokens).enumerate() {
        let language = language_tag(&token);
        if subtitle_positions[index] {
            evidence.subtitles.extend(language);
            language_run = false;
        } else if let Some(language) = language {
            evidence.audio.insert(language);
            language_run = true;
        } else if unnamed_track(&token) || (token == "DL" && language_run) {
            evidence.unnamed_audio = true;
            language_run = false;
        } else if !language_audio_token(raw, &token) {
            language_run = false;
        }
    }
    evidence
}
