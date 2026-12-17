//! Timestamp syntax shared by tagged literals and default validation.

use chrono::{DateTime, Datelike};

// UTC insertion dates from IERS Bulletin C 72:
// https://hpiers.obspm.fr/iers/bul/bulc/Leap_Second.dat
const POSITIVE_LEAP_SECONDS: [(i32, u32, u32); 27] = [
    (1972, 6, 30),
    (1972, 12, 31),
    (1973, 12, 31),
    (1974, 12, 31),
    (1975, 12, 31),
    (1976, 12, 31),
    (1977, 12, 31),
    (1978, 12, 31),
    (1979, 12, 31),
    (1981, 6, 30),
    (1982, 6, 30),
    (1983, 6, 30),
    (1985, 6, 30),
    (1987, 12, 31),
    (1989, 12, 31),
    (1990, 12, 31),
    (1992, 6, 30),
    (1993, 6, 30),
    (1994, 6, 30),
    (1995, 12, 31),
    (1997, 6, 30),
    (1998, 12, 31),
    (2005, 12, 31),
    (2008, 12, 31),
    (2012, 6, 30),
    (2015, 6, 30),
    (2016, 12, 31),
];

/// Parse RFC 3339 text, including offsets and recorded UTC leap seconds.
///
/// Returns UTC epoch seconds and subsecond milliseconds. A leap second is
/// represented by the preceding second and a millisecond fraction of 1000–1999.
/// Callers enforce any additional offset or instant range restrictions.
#[must_use]
pub fn parse_rfc3339(text: &str) -> Option<(i64, u32)> {
    if !text.is_ascii() || !matches!(text.as_bytes().get(10), Some(b'T' | b't')) {
        return None;
    }
    let instant = DateTime::parse_from_rfc3339(text).ok()?.to_utc();
    let seconds = instant.timestamp();
    let fraction = instant.timestamp_subsec_millis();
    if fraction >= 1000
        && (seconds.rem_euclid(86400) != 86399
            || !POSITIVE_LEAP_SECONDS.contains(&(instant.year(), instant.month(), instant.day())))
    {
        return None;
    }
    Some((seconds, fraction))
}
