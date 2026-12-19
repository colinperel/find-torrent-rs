//! Python's `date.fromisoformat` and `datetime.fromisoformat` grammar.
//!
//! Adapted from CPython 3.14.6 `Modules/_datetimemodule.c` (PSF License;
//! see `third_party/README.md`). The parsing steps mirror its
//! `parse_isoformat_date`, `_find_isoformat_datetime_separator`,
//! `parse_hh_mm_ss_ff`, `parse_isoformat_time`, and `datetime_fromisoformat`,
//! including their quirks: compact and extended calendar or ISO week dates,
//! any single date/time separator character, compact times, `.` or `,`
//! fractions truncated to microseconds, `24:00` as next midnight (also after
//! a zero day or month, which CPython rolls into the first of the month or
//! year), and `Z` or signed offsets of hours with optional minutes, seconds,
//! and fraction. Reads past the end see a NUL byte, as in the C string.
//! Results are validated with `time` instead of CPython's constructors.
use time::{Date, PlainDateTime, SignedDuration, UtcDateTime, Weekday};

/// A parsed `datetime`; `offset` is None for a naive value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IsoDateTime {
    pub local: PlainDateTime,
    // Python accepts fractional-second offsets, not just whole seconds.
    pub offset: Option<SignedDuration>,
}

impl IsoDateTime {
    /// Python's `astimezone(UTC)` for an aware value. None for a naive value
    /// or when the instant falls outside Python's year range 1..=9999.
    pub fn utc(&self) -> Option<UtcDateTime> {
        let utc = self.local.checked_sub(self.offset?)?;
        (1..=9999).contains(&utc.year()).then(|| utc.as_utc())
    }
}

/// Python `date.fromisoformat`.
pub fn parse_date(s: &str) -> Option<Date> {
    if ![7, 8, 10].contains(&s.len()) {
        return None;
    }
    let (year, month, day) = Text(s.as_bytes()).date(s.len())?;
    calendar_date(year, month, day)
}

/// Python `datetime.fromisoformat`.
pub fn parse_datetime(s: &str) -> Option<IsoDateTime> {
    if s.chars().count() < 7 {
        return None;
    }
    let text = Text(s.as_bytes());
    let separator = text.separator()?;
    let (mut year, mut month, mut day) = text.date(separator)?;
    let mut time = Time::default();
    if s.len() > separator {
        let width = match text.at(separator) {
            b if b & 0x80 == 0 => 1,
            b if b & 0xf0 == 0xe0 => 3,
            b if b & 0xf0 == 0xf0 => 4,
            _ => 2,
        };
        time = Text(s.as_bytes().get(separator + width..)?).time()?;
    }
    // CPython reads a zero-second offset as UTC, ignoring its fraction.
    let offset = match time.offset {
        None => None,
        Some((0, _)) => Some(SignedDuration::ZERO),
        Some((seconds, micros)) => {
            let offset = SignedDuration::seconds(seconds.into())
                + SignedDuration::microseconds(micros.into());
            if offset.abs() >= SignedDuration::days(1) {
                return None;
            }
            Some(offset)
        }
    };
    let mut hour = time.hour;
    if hour == 24 && month <= 12 && day <= days_in_month(year, month) {
        if (time.minute, time.second, time.micro) != (0, 0, 0) {
            return None;
        }
        hour = 0;
        day += 1;
        if day > days_in_month(year, month) {
            (day, month) = (1, month + 1);
            if month > 12 {
                (month, year) = (1, year + 1);
            }
        }
    }
    let local = calendar_date(year, month, day)?
        .with_hms_micro(
            hour.try_into().ok()?,
            time.minute.try_into().ok()?,
            time.second.try_into().ok()?,
            time.micro,
        )
        .ok()?;
    Some(IsoDateTime { local, offset })
}

fn calendar_date(year: u32, month: u32, day: u32) -> Option<Date> {
    if !(1..=9999).contains(&year) {
        return None;
    }
    Date::from_calendar_date(
        year.try_into().ok()?,
        u8::try_from(month).ok()?.try_into().ok()?,
        day.try_into().ok()?,
    )
    .ok()
}

/// CPython's `days_in_month`, whose table gives 0 for month 0.
fn days_in_month(year: u32, month: u32) -> u32 {
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    match month {
        2 if leap => 29,
        2 => 28,
        0 => 0,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

#[derive(Default)]
struct Time {
    hour: u32,
    minute: u32,
    second: u32,
    micro: u32,
    /// Signed whole seconds and microseconds, as CPython keeps them apart.
    offset: Option<(i32, i32)>,
}

struct Text<'a>(&'a [u8]);

impl Text<'_> {
    fn at(&self, i: usize) -> u8 {
        self.0.get(i).copied().unwrap_or(0)
    }

    fn digits(&self, start: usize, count: usize) -> Option<u32> {
        (start..start + count).try_fold(0, |n, i| {
            let b = self.at(i);
            b.is_ascii_digit().then(|| n * 10 + u32::from(b - b'0'))
        })
    }

    /// `_find_isoformat_datetime_separator`: where the date part ends.
    fn separator(&self) -> Option<usize> {
        let len = self.0.len();
        if len == 7 {
            return Some(7);
        }
        Some(match (self.at(4), self.at(5)) {
            (b'-', b'W') if len > 8 && self.at(8) == b'-' => match len {
                9 => return None,
                _ if len > 10 && self.at(10).is_ascii_digit() => 8,
                _ => 10,
            },
            (b'-', b'W') => 8,
            (b'-', _) => 10,
            (b'W', _) => {
                let end = (7..len)
                    .find(|&i| !self.at(i).is_ascii_digit())
                    .unwrap_or(len);
                match end {
                    ..9 => end,
                    _ if end % 2 == 0 => 7,
                    _ => 8,
                }
            }
            _ => 8,
        })
    }

    /// `parse_isoformat_date`: unvalidated year, month, and day.
    fn date(&self, len: usize) -> Option<(u32, u32, u32)> {
        let year = self.digits(0, 4)?;
        let dashed = self.at(4) == b'-';
        let mut p = 4 + usize::from(dashed);
        if self.at(p) == b'W' {
            let week = self.digits(p + 1, 2)?;
            p += 3;
            let mut weekday = 1;
            if p < len {
                if dashed {
                    if self.at(p) != b'-' {
                        return None;
                    }
                    p += 1;
                }
                weekday = self.digits(p, 1)?;
            }
            if !(1..=9999).contains(&year) || !(1..=7).contains(&weekday) {
                return None;
            }
            let weekday = Weekday::Monday.nth_next((weekday - 1).try_into().ok()?);
            let date =
                Date::from_iso_week_date(year.try_into().ok()?, week.try_into().ok()?, weekday)
                    .ok()?;
            return Some((
                date.year().try_into().ok()?,
                date.month() as u32,
                date.day().into(),
            ));
        }
        let month = self.digits(p, 2)?;
        p += 2;
        if dashed {
            if self.at(p) != b'-' {
                return None;
            }
            p += 1;
        }
        Some((year, month, self.digits(p, 2)?))
    }

    /// `parse_isoformat_time` over the whole remainder.
    fn time(&self) -> Option<Time> {
        let end = self.0.len();
        let mut zone = 0;
        while !matches!(self.at(zone), b'Z' | b'+' | b'-') {
            zone += 1;
            if zone >= end {
                break;
            }
        }
        let (trailing, [hour, minute, second, micro]) = self.clock(0, zone)?;
        let mut time = Time {
            hour,
            minute,
            second,
            micro,
            offset: None,
        };
        if zone == end {
            return (!trailing).then_some(time);
        }
        if self.at(zone) == b'Z' {
            time.offset = Some((0, 0));
            return (self.at(zone + 1) == 0).then_some(time);
        }
        let sign = if self.at(zone) == b'-' { -1 } else { 1 };
        let (trailing, [h, m, s, us]) = self.clock(zone + 1, end)?;
        if trailing {
            return None;
        }
        let seconds = i32::try_from(h * 3600 + m * 60 + s).ok()?;
        time.offset = Some((sign * seconds, sign * i32::try_from(us).ok()?));
        Some(time)
    }

    /// `parse_hh_mm_ss_ff`: `HH[:?MM[:?SS[{.,}f+]]]`; the flag reports
    /// unparsed text after the clock.
    fn clock(&self, start: usize, end: usize) -> Option<(bool, [u32; 4])> {
        let mut parts = [0; 4];
        let mut p = start;
        let mut colons = true;
        for i in 0..3 {
            parts[i] = self.digits(p, 2)?;
            let c = self.at(p + 2);
            p += 3;
            if i == 0 {
                colons = c == b':';
            }
            if p >= end {
                return Some((c != 0, parts));
            } else if colons && c == b':' {
                if i == 2 {
                    return None;
                }
            } else if c == b'.' || c == b',' {
                if i < 2 {
                    return None;
                }
                break;
            } else if !colons {
                p -= 1;
            } else {
                return None;
            }
        }
        let count = (end - p).min(6);
        parts[3] = self.digits(p, count)? * 10u32.pow(6 - count as u32);
        p += count;
        while self.at(p).is_ascii_digit() {
            p += 1;
        }
        Some((self.at(p) != 0, parts))
    }
}
