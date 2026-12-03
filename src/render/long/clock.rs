//! Timestamps of the long view, written field by field with the UTC offsets of the local time
//! zone remembered by hour.

use crate::bytes::{push_pair, push_u64};
use crate::context::time::Format;
use std::time::{SystemTime, UNIX_EPOCH};
use tz::UtcDateTime;

/// Length of the spans over which one UTC offset is reused.
const WINDOW: i64 = 3600;

/// Spans remembered; file times cluster in time, so a small direct-mapped table suffices.
const SLOTS: usize = 256;

const SLOT_MASK: i64 = 255;

#[derive(Clone, Copy)]
struct Slot {
    window: i64,

    /// The offset in seconds, `None` if it changes within the span.
    offset: Option<i32>,
}

/// Remembers local UTC offsets by hour. An hour whose first and last second have the same
/// offset has that offset throughout, since no zone changes its offset twice within an hour;
/// an hour with a transition is looked up every time.
pub struct Clock {
    slots: Vec<Option<Slot>>,

    /// The second and format of the last text, which is `text`: files written together share a
    /// second, and neighbors in a listing often are.
    last: Option<(i64, Format)>,
    text: Vec<u8>,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            slots: vec![None; SLOTS],
            last: None,
            text: Vec::new(),
        }
    }
}

impl Clock {
    fn offset(&mut self, secs: i64, lookup: impl Fn(i64) -> i32) -> i32 {
        let window = secs.div_euclid(WINDOW);
        let slot = &mut self.slots[usize::try_from(window & SLOT_MASK).unwrap_or_default()];

        let offset = match *slot {
            Some(slot) if slot.window == window => slot.offset,
            _ => {
                let start = window * WINDOW;
                let (first, last) = (lookup(start), lookup(start + WINDOW - 1));
                let offset = (first == last).then_some(first);
                *slot = Some(Slot { window, offset });
                offset
            },
        };

        offset.unwrap_or_else(|| lookup(secs))
    }

    /// Appends `time` in `format` in the local time zone. Returns `false`, appending nothing,
    /// for a time beyond the years an `i32` holds.
    pub fn write(&mut self, out: &mut Vec<u8>, time: SystemTime, format: Format) -> bool {
        self.write_with(out, time, format, super::zone::local_offset)
    }

    /// [`Self::write`] with the offsets found by `lookup`.
    fn write_with(
        &mut self,
        out: &mut Vec<u8>,
        time: SystemTime,
        format: Format,
        lookup: impl Fn(i64) -> i32,
    ) -> bool {
        let secs = match time.duration_since(UNIX_EPOCH) {
            Ok(after) => i64::try_from(after.as_secs()),
            // Whole seconds, rounded down, as for times after the epoch.
            Err(before) => i64::try_from(before.duration().as_nanos().div_ceil(1_000_000_000))
                .map(|secs| -secs),
        };
        let Ok(secs) = secs else {
            return false;
        };

        if self.last == Some((secs, format)) {
            out.extend_from_slice(&self.text);
            return true;
        }

        let offset = self.offset(secs, lookup);
        let Some(local) = secs
            .checked_add(i64::from(offset))
            .and_then(|local| UtcDateTime::from_timespec(local, 0).ok())
        else {
            return false;
        };

        self.text.clear();
        write_fields(&mut self.text, &local, offset, format);
        self.last = Some((secs, format));
        out.extend_from_slice(&self.text);
        true
    }
}

/// Appends the fields of `local`, which is `offset` seconds east of UTC, in `format`:
/// `DD Mon HH:MM YY`, `YYYY-MM-DD HH:MM:SS`, `YYYY-MM-DD` or
/// `YYYY-MM-DDTHH:MM:SS+HH:MM` (`+HH:MM:SS` for an offset with seconds).
fn write_fields(out: &mut Vec<u8>, local: &UtcDateTime, offset: i32, format: Format) {
    const MONTHS: [&[u8; 3]; 12] = [
        b"Jan", b"Feb", b"Mar", b"Apr", b"May", b"Jun", b"Jul", b"Aug", b"Sep", b"Oct", b"Nov",
        b"Dec",
    ];

    let time = |out: &mut Vec<u8>, seconds: bool| {
        push_pair(out, u32::from(local.hour()));
        out.push(b':');
        push_pair(out, u32::from(local.minute()));
        if seconds {
            out.push(b':');
            push_pair(out, u32::from(local.second()));
        }
    };

    let date = |out: &mut Vec<u8>| {
        push_year(out, local.year());
        out.push(b'-');
        push_pair(out, u32::from(local.month()));
        out.push(b'-');
        push_pair(out, u32::from(local.month_day()));
    };

    match format {
        Format::Default => {
            push_pair(out, u32::from(local.month_day()));
            out.push(b' ');
            out.extend_from_slice(MONTHS[usize::from(local.month() - 1)]);
            out.push(b' ');
            time(out, false);
            out.push(b' ');
            push_pair(out, local.year().rem_euclid(100).unsigned_abs());
        },
        Format::Iso => {
            date(out);
            out.push(b' ');
            time(out, true);
        },
        Format::Short => date(out),
        Format::IsoStrict => {
            date(out);
            out.push(b'T');
            time(out, true);
            out.push(if offset < 0 { b'-' } else { b'+' });
            let abs = offset.unsigned_abs();
            push_pair(out, abs / 3600);
            out.push(b':');
            push_pair(out, abs / 60 % 60);
            if !abs.is_multiple_of(60) {
                out.push(b':');
                push_pair(out, abs % 60);
            }
        },
    }
}

/// Appends `year` with four digits, and a sign outside the years 0 to 9999, as ISO 8601
/// writes expanded years.
fn push_year(out: &mut Vec<u8>, year: i32) {
    let abs = year.unsigned_abs();
    if year < 0 {
        out.push(b'-');
    } else if abs > 9999 {
        out.push(b'+');
    }
    if abs > 9999 {
        push_u64(out, u64::from(abs));
    } else {
        push_pair(out, abs / 100);
        push_pair(out, abs % 100);
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use std::time::Duration;

    fn at(secs: i64) -> SystemTime {
        if secs >= 0 {
            UNIX_EPOCH + Duration::from_secs(secs.unsigned_abs())
        } else {
            UNIX_EPOCH - Duration::from_secs(secs.unsigned_abs())
        }
    }

    fn shown(secs: i64, offset: i32, format: Format) -> String {
        let mut out = vec![];
        assert!(Clock::default().write_with(&mut out, at(secs), format, |_| offset));
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn formats() {
        // 2024-12-30 12:00:05 UTC: the calendar year, not the ISO week year (2025).
        let secs = 1_735_560_005;
        assert_eq!(shown(secs, 0, Format::Default), "30 Dec 12:00 24");
        assert_eq!(shown(secs, 0, Format::Iso), "2024-12-30 12:00:05");
        assert_eq!(shown(secs, 0, Format::Short), "2024-12-30");
        assert_eq!(
            shown(secs, 0, Format::IsoStrict),
            "2024-12-30T12:00:05+00:00"
        );
        assert_eq!(
            shown(secs, 19_800, Format::IsoStrict),
            "2024-12-30T17:30:05+05:30"
        );
        assert_eq!(shown(secs, -43_200, Format::Default), "30 Dec 00:00 24");
        assert_eq!(
            shown(secs, -17_762, Format::IsoStrict),
            "2024-12-30T07:04:03-04:56:02"
        );
    }

    #[test]
    fn times_outside_1970_to_2100() {
        assert_eq!(shown(-1, 0, Format::Iso), "1969-12-31 23:59:59");
        assert_eq!(shown(-2_208_988_800, 0, Format::Default), "01 Jan 00:00 00");
        assert_eq!(shown(4_102_444_800, 0, Format::Short), "2100-01-01");
        assert_eq!(shown(-62_167_219_201, 0, Format::Short), "-0001-12-31");
        assert_eq!(shown(253_402_300_800, 0, Format::Short), "+10000-01-01");
        assert_eq!(
            shown(-62_198_755_200, 0, Format::Default),
            "01 Jan 00:00 99"
        );
    }

    /// The fields of `UtcDateTime` in every format, over random times and the edges of years.
    #[test]
    fn fields_follow_the_date() {
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut clock = Clock::default();

        let mut secs: Vec<i64> = vec![0, 1, 86_399, 86_400];
        for year in 1900..2200 {
            let jan1 = UtcDateTime::new(year, 1, 1, 0, 0, 0, 0)
                .unwrap()
                .unix_time();
            secs.extend([jan1 - 1, jan1]);
        }
        secs.extend(
            (0..50_000).map(|_| i64::try_from(next() % 8_000_000_000).unwrap() - 3_000_000_000),
        );

        for s in secs {
            let t = UtcDateTime::from_timespec(s, 0).unwrap();
            let (y, mo, d, h, mi, se) = (
                t.year(),
                t.month(),
                t.month_day(),
                t.hour(),
                t.minute(),
                t.second(),
            );
            let mon = [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ][usize::from(mo - 1)];
            for (format, expected) in [
                (
                    Format::Default,
                    format!("{d:02} {mon} {h:02}:{mi:02} {:02}", y.rem_euclid(100)),
                ),
                (
                    Format::Iso,
                    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{se:02}"),
                ),
                (Format::Short, format!("{y:04}-{mo:02}-{d:02}")),
                (
                    Format::IsoStrict,
                    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{se:02}+00:00"),
                ),
            ] {
                let mut out = vec![];
                assert!(clock.write_with(&mut out, at(s), format, |_| 0));
                assert_eq!(String::from_utf8(out).unwrap(), expected, "{s} {format:?}");
            }
        }
    }

    /// An hour with a change of offset looks up each second; the others reuse the hour's offset.
    #[test]
    fn offsets_change_within_an_hour() {
        let change = 1_710_054_000;
        let zone = |s: i64| if s < change { -18_000 } else { -14_400 };
        let mut clock = Clock::default();
        for s in [change - 1800, change - 1, change, change + 1800] {
            let mut out = vec![];
            assert!(clock.write_with(&mut out, at(s), Format::IsoStrict, zone));
            let expected = if s < change { "-05:00" } else { "-04:00" };
            assert!(String::from_utf8(out).unwrap().ends_with(expected), "{s}");
        }
    }
}
