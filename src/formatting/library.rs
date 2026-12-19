//! CLI and fullscreen library annotations. No terminal I/O.
use super::{cell_len, ellipsize, grouped, terminal_text};
use crate::airdates::{Episode, ShowSchedule};
use crate::library::{LibraryScan, Series, episode_progress};
use chrono::NaiveDate;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Weak};

/// Cache the fitted text only for the current presentation snapshot.
/// Keep at most the two widths used for the inline and standalone status.
#[derive(Default)]
pub struct StatusCache {
    library: Weak<LibraryScan>,
    schedule: Option<ShowSchedule>,
    day: Option<NaiveDate>,
    fitted: BTreeMap<usize, Arc<str>>,
}

impl StatusCache {
    pub fn render(
        &mut self,
        library: &Arc<LibraryScan>,
        schedule: Option<&ShowSchedule>,
        today: NaiveDate,
        width: usize,
    ) -> Option<Arc<str>> {
        let library_id = Arc::downgrade(library);
        if self.day != Some(today)
            || !self.library.ptr_eq(&library_id)
            || !self
                .schedule
                .as_ref()
                .zip(schedule)
                .is_some_and(|(old, new)| old.same_snapshot(new))
        {
            self.fitted.clear();
            self.library = library_id;
            self.schedule = schedule.cloned();
            self.day = Some(today);
        }
        if let Some(hit) = self.fitted.get(&width) {
            return Some(hit.clone());
        }
        let status = show_status(library, schedule, today, width)?;
        if self.fitted.len() == 2 {
            self.fitted.clear();
        }
        self.fitted.insert(width, status.clone());
        Some(status)
    }
}

pub fn library_counts(library: &LibraryScan) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(count) = library.movie_count() {
        parts.push(describe_count(count, "film"));
    }
    if let Some(index) = library.episodes() {
        parts.push(describe_count(index.episode_count(), "episode"));
    }
    (!parts.is_empty()).then(|| parts.join(" + "))
}

fn describe_count(count: usize, noun: &str) -> String {
    format!(
        "{} {noun}{}",
        grouped(count as u64),
        if count == 1 { "" } else { "s" }
    )
}

pub fn show_status(
    library: &LibraryScan,
    schedule: Option<&ShowSchedule>,
    today: NaiveDate,
    width: usize,
) -> Option<Arc<str>> {
    let schedule = schedule?;
    let series = library.episodes()?.series().get(schedule.tokens());
    Some(render_status(schedule, series, today, width).into())
}

fn render_status(
    schedule: &ShowSchedule,
    series: Option<&Series>,
    today: NaiveDate,
    width: usize,
) -> String {
    let coverage = schedule.episode_coverage(today);
    let aired = &coverage.aired;
    let empty = BTreeSet::new();
    let owned = series.map_or(&empty, Series::episodes);
    let progress = episode_progress(schedule, owned, today);
    let tail = if let Some((day, Episode(season, episode))) = progress.future() {
        format!(" · next S{season:02}E{episode:02} {day}")
    } else if schedule.status() == Some("Ended") {
        " · ended".to_owned()
    } else {
        String::new()
    };
    let prefix = format!("{} · ", terminal_text(schedule.name()));
    let count = aired.len();
    let body = if series.is_some_and(Series::is_incomplete) {
        "library scan incomplete".to_owned()
    } else if aired.is_empty() {
        if progress.future().is_some() {
            "no known episodes aired"
        } else {
            "episode dates unavailable"
        }
        .to_owned()
    } else if owned.is_empty() {
        format!("not in library · {count} aired")
    } else if progress.missing.is_empty() && progress.dates_incomplete {
        format!("{count} of {count} known aired · other dates unknown")
    } else if progress.missing.is_empty() {
        format!("library complete: {count} of {count} aired")
    } else {
        let new = progress.backlog.is_empty();
        let count = progress.missing.len();
        let lead = if new {
            format!("{prefix}new: ")
        } else {
            format!("{prefix}missing {count}: ")
        };
        let latest = progress
            .missing
            .iter()
            .filter_map(|ep| schedule.airdates().get(ep))
            .max();
        let groups = episode_groups(progress.missing.iter(), aired.iter());
        // Python measures each joined line with Rich, not the sum of its parts.
        if let Some(latest) = latest {
            let dated = format!(" ({} {latest})", if new { "aired" } else { "latest aired" });
            let budget = width.saturating_sub(cell_len(&format!("{lead}{dated}{tail}")));
            if let Some(labels) = fit_episode_groups(&groups, budget) {
                return format!("{lead}{labels}{dated}{tail}");
            }
        }
        let budget = width.saturating_sub(cell_len(&format!("{lead}{tail}")));
        if let Some(labels) = fit_episode_groups(&groups, budget) {
            return format!("{lead}{labels}{tail}");
        }
        format!("{} {count}", if new { "new" } else { "missing" })
    };
    ellipsize(&format!("{prefix}{body}{tail}"), width)
}

/// Compress missing episodes against the aired list; both streams are sorted and unique.
fn episode_groups<'a>(
    missing: impl Iterator<Item = &'a Episode>,
    aired: impl Iterator<Item = &'a Episode>,
) -> Vec<(String, usize)> {
    let mut groups = Vec::new();
    let mut all = aired.peekable();
    let mut missing = missing.peekable();
    while let Some(Episode(season, first)) = missing.next() {
        let numbers: Vec<_> = std::iter::once(first)
            .chain(std::iter::from_fn(|| {
                missing
                    .next_if(|Episode(s, _)| s == season)
                    .map(|Episode(_, number)| number)
            }))
            .collect();
        while all.next_if(|Episode(s, _)| s < season).is_some() {}
        let mut count = 0;
        while all.next_if(|Episode(s, _)| s == season).is_some() {
            count += 1;
        }
        if count == numbers.len() {
            groups.push((format!("S{season:02} (all {count})"), count));
            continue;
        }
        // Check adjacency without expanding any ranges or narrowing the coordinates.
        let mut numbers = numbers.into_iter().peekable();
        while let Some(start) = numbers.next() {
            let mut end = start;
            let mut count = 1;
            while let Some(next) =
                numbers.next_if(|next| end.as_biguint() + 1u32 == *next.as_biguint())
            {
                end = next;
                count += 1;
            }
            let label = if start == end {
                format!("S{season:02}E{start:02}")
            } else {
                format!("S{season:02}E{start:02}–E{end:02}")
            };
            groups.push((label, count));
        }
    }
    groups
}

fn fit_episode_groups(groups: &[(impl AsRef<str>, usize)], budget: usize) -> Option<String> {
    // Measure each candidate once; only allocate and join the winning prefix.
    let mut omitted: usize = groups.iter().map(|(_, count)| count).sum();
    let mut used = 0;
    let mut best = None;
    for (i, (label, count)) in groups.iter().enumerate() {
        used += cell_len(label.as_ref()) + if i == 0 { 0 } else { 2 };
        if used > budget {
            break;
        }
        omitted -= count;
        let suffix_width = omitted.checked_ilog10().map_or(0, |order| {
            let digits = order as usize + 1;
            ", + more".len() + digits
        });
        if used + suffix_width <= budget {
            best = Some((i + 1, omitted));
        }
    }
    let (len, omitted) = best?;
    let mut fitted = groups[..len]
        .iter()
        .map(|(label, _)| label.as_ref())
        .collect::<Vec<_>>()
        .join(", ");
    if omitted > 0 {
        fitted.push_str(&format!(", +{omitted} more"));
    }
    Some(fitted)
}

/// Format sorted, unique episodes into compact contiguous ranges per season,
/// e.g. `["S04E08–E10", "S05E01"]`.
#[cfg(feature = "terminal")]
pub(crate) fn format_episode_ranges(episodes: &[Episode]) -> Vec<String> {
    let mut ranges = Vec::new();
    let mut iter = episodes.iter().peekable();
    while let Some(Episode(season, first)) = iter.next() {
        let mut numbers = vec![first];
        while let Some(Episode(_, number)) = iter.next_if(|Episode(s, _)| s == season) {
            numbers.push(number);
        }
        let mut numbers = numbers.into_iter().peekable();
        while let Some(start) = numbers.next() {
            let mut end = start;
            while let Some(next) =
                numbers.next_if(|next| end.as_biguint() + 1u32 == *next.as_biguint())
            {
                end = next;
            }
            if start == end {
                ranges.push(format!("S{season:02}E{start:02}"));
            } else {
                ranges.push(format!("S{season:02}E{start:02}–E{end:02}"));
            }
        }
    }
    ranges
}

/// Human summary for all aired-but-missing frontier episodes of a running show:
/// `S01E04` for one episode, `S04E08–E10 (3 aired)` for multiple.
#[cfg(feature = "terminal")]
pub(crate) fn format_ready_summary(ready_episodes: &[Episode]) -> Option<String> {
    let count = ready_episodes.len();
    if count == 0 {
        return None;
    }
    let ranges = format_episode_ranges(ready_episodes);
    if count == 1 {
        return ranges.into_iter().next();
    }
    let shown = if ranges.len() > 3 {
        format!("{}, …", ranges[..3].join(", "))
    } else {
        ranges.join(", ")
    };
    Some(format!("{shown} ({count} aired)"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn large_episode_status_groups_once_and_measures_only_the_needed_prefix() {
        let aired: Vec<_> = (1..=60)
            .flat_map(|s| (1..=250).map(move |e| Episode::new(s, e)))
            .collect();
        let missing = aired.iter().skip(1).step_by(2);
        let (mut missing_visits, mut aired_visits) = (0, 0);
        let groups = episode_groups(
            missing.inspect(|_| missing_visits += 1),
            aired.iter().inspect(|_| aired_visits += 1),
        );
        assert_eq!((missing_visits, aired_visits), (7_500, 15_000));

        struct CountedLabel<'a>(&'a str, &'a Cell<usize>);
        impl AsRef<str> for CountedLabel<'_> {
            fn as_ref(&self) -> &str {
                self.1.set(self.1.get() + self.0.len());
                self.0
            }
        }
        let bytes_read = Cell::new(0);
        let groups: Vec<_> = groups
            .iter()
            .map(|(label, count)| (CountedLabel(label, &bytes_read), *count))
            .collect();
        assert_eq!(
            fit_episode_groups(&groups, 43).as_deref(),
            Some("S01E02, S01E04, S01E06, S01E08, +7496 more")
        );
        // Four labels fit; allow reading six to find the cutoff, then four
        // more to join the result. Do not process the 7,000+ omitted labels.
        assert!(bytes_read.get() <= 10 * "S01E02".len());
    }

    #[cfg(feature = "terminal")]
    #[test]
    fn ready_summary_handles_single_multi_and_cross_season_ranges() {
        assert_eq!(format_ready_summary(&[]), None);
        assert_eq!(
            format_ready_summary(&[Episode::new(4, 8)]).as_deref(),
            Some("S04E08")
        );
        assert_eq!(
            format_ready_summary(&[Episode::new(4, 8), Episode::new(4, 9)]).as_deref(),
            Some("S04E08–E09 (2 aired)")
        );
        assert_eq!(
            format_ready_summary(&[Episode::new(4, 8), Episode::new(4, 9), Episode::new(4, 10)])
                .as_deref(),
            Some("S04E08–E10 (3 aired)")
        );

        let cross = [Episode::new(3, 10), Episode::new(4, 1), Episode::new(4, 2)];
        assert_eq!(format_episode_ranges(&cross), ["S03E10", "S04E01–E02"]);
        assert_eq!(
            format_ready_summary(&cross).as_deref(),
            Some("S03E10, S04E01–E02 (3 aired)")
        );
    }
}
