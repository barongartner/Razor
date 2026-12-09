//! Dates without a date crate: a local calendar date and time, parsing the formats phones write
//! (QuickTime ISO dates, EXIF `2026:12:05 19:32:10`), and converting UTC to this PC's local
//! time through Windows (so the day a clip lands in is the day it was shot here).

use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

/// A calendar day.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Ymd {
    pub year: i32,
    pub month: u8,
    pub day: u8,
}

impl Ymd {
    pub fn new(year: i32, month: u8, day: u8) -> Ymd {
        Ymd { year, month, day }
    }

    /// `2026-12-05`.
    pub fn parse(s: &str) -> Option<Ymd> {
        let s = s.trim();
        let mut it = s.splitn(3, '-');
        let y = it.next()?.parse().ok()?;
        let m: u8 = it.next()?.parse().ok()?;
        let d: u8 = it.next()?.get(..2)?.parse().ok()?;
        valid(y, m, d).then_some(Ymd::new(y, m, d))
    }

    /// The month as `2026-12`.
    pub fn month_key(&self) -> String {
        format!("{:04}-{:02}", self.year, self.month)
    }

    pub fn add_days(&self, n: i64) -> Ymd {
        let (y, m, d) = civil_from_days(days_from_civil(self.year, self.month as u32, self.day as u32) + n);
        Ymd::new(y, m as u8, d as u8)
    }
}

impl fmt::Display for Ymd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

fn valid(y: i32, m: u8, d: u8) -> bool {
    (1900..=9999).contains(&y) && (1..=12).contains(&m) && d >= 1 && d <= days_in_month(y, m)
}

fn days_in_month(y: i32, m: u8) -> u8 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        _ => 0,
    }
}

/// A wall-clock date and time with no zone (local wherever it was taken).
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LocalDateTime {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl LocalDateTime {
    pub fn date(&self) -> Ymd {
        Ymd::new(self.year, self.month, self.day)
    }

    fn checked(year: i32, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> Option<LocalDateTime> {
        (valid(year, month, day) && hour < 24 && minute < 60 && second < 61)
            .then_some(LocalDateTime { year, month, day, hour, minute, second: second.min(59) })
    }

    /// An ISO date as phones and FFmpeg write it: `2026-11-06T19:52:10-0600`,
    /// `2026-11-07T01:52:10.000000Z`, `2026-11-06 19:52:10`. Returns the wall-clock part and
    /// whether it was marked UTC (`Z`). An explicit offset means the wall clock is already local
    /// to where it was shot, so it's kept as is.
    pub fn parse_iso(s: &str) -> Option<(LocalDateTime, bool)> {
        let s = s.trim();
        let b = s.as_bytes();
        if b.len() < 19 {
            return None;
        }
        let num = |r: std::ops::Range<usize>| -> Option<u32> { s.get(r)?.parse().ok() };
        if b[4] != b'-' || b[7] != b'-' || !(b[10] == b'T' || b[10] == b' ') || b[13] != b':' || b[16] != b':' {
            return None;
        }
        let dt = LocalDateTime::checked(
            num(0..4)? as i32,
            num(5..7)? as u8,
            num(8..10)? as u8,
            num(11..13)? as u8,
            num(14..16)? as u8,
            num(17..19)? as u8,
        )?;
        let rest = s[19..].trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
        Some((dt, rest.eq_ignore_ascii_case("z")))
    }

    /// EXIF's `2026:12:05 19:32:10`.
    pub fn parse_exif(s: &str) -> Option<LocalDateTime> {
        let s = s.trim_matches(|c: char| c == '\0' || c.is_whitespace());
        let b = s.as_bytes();
        if b.len() < 19 || b[4] != b':' || b[7] != b':' || b[13] != b':' || b[16] != b':' {
            return None;
        }
        let num = |r: std::ops::Range<usize>| -> Option<u32> { s.get(r)?.trim().parse().ok() };
        LocalDateTime::checked(
            num(0..4)? as i32,
            num(5..7)? as u8,
            num(8..10)? as u8,
            num(11..13)? as u8,
            num(14..16)? as u8,
            num(17..19)? as u8,
        )
    }

    /// Seconds since 1970 when this wall clock is read as UTC.
    pub fn as_utc_secs(&self) -> i64 {
        let days = days_from_civil(self.year, self.month as u32, self.day as u32);
        days * 86400 + self.hour as i64 * 3600 + self.minute as i64 * 60 + self.second as i64
    }

    /// The wall clock of `secs` since 1970, read as UTC.
    pub fn from_utc_secs(secs: i64) -> LocalDateTime {
        let days = secs.div_euclid(86400);
        let rem = secs.rem_euclid(86400);
        let (y, m, d) = civil_from_days(days);
        LocalDateTime {
            year: y,
            month: m as u8,
            day: d as u8,
            hour: (rem / 3600) as u8,
            minute: (rem % 3600 / 60) as u8,
            second: (rem % 60) as u8,
        }
    }
}

impl fmt::Display for LocalDateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }
}

impl Serialize for LocalDateTime {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for LocalDateTime {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        LocalDateTime::parse_iso(&s).map(|(t, _)| t).ok_or_else(|| serde::de::Error::custom(format!("bad date {s}")))
    }
}

/// Days since 1970-01-01 (Howard Hinnant's algorithm).
fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y as i64 - 1 } else { y as i64 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    ((if m <= 2 { y + 1 } else { y }) as i32, m, d)
}

/// UTC wall clock to this PC's local wall clock (Windows time zone rules for that date).
pub fn utc_to_local(utc: LocalDateTime) -> LocalDateTime {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::SYSTEMTIME;
        use windows::Win32::System::Time::SystemTimeToTzSpecificLocalTime;
        let st = SYSTEMTIME {
            wYear: utc.year as u16,
            wMonth: utc.month as u16,
            wDayOfWeek: 0,
            wDay: utc.day as u16,
            wHour: utc.hour as u16,
            wMinute: utc.minute as u16,
            wSecond: utc.second as u16,
            wMilliseconds: 0,
        };
        let mut out = SYSTEMTIME::default();
        if unsafe { SystemTimeToTzSpecificLocalTime(None, &st, &mut out) }.is_ok() {
            if let Some(t) = from_systemtime(&out) {
                return t;
            }
        }
    }
    utc
}

#[cfg(windows)]
pub(crate) fn from_systemtime(st: &windows::Win32::Foundation::SYSTEMTIME) -> Option<LocalDateTime> {
    LocalDateTime::checked(st.wYear as i32, st.wMonth as u8, st.wDay as u8, st.wHour as u8, st.wMinute as u8, st.wSecond as u8)
}

/// A Windows FILETIME (100 ns ticks since 1601, UTC) as local wall clock. 0 means unknown.
pub fn filetime_to_local(ticks: u64) -> Option<LocalDateTime> {
    if ticks == 0 {
        return None;
    }
    let secs = (ticks / 10_000_000) as i64 - 11_644_473_600;
    // Devices that don't know the date report 1601 or 1970; neither is a real capture date.
    if secs < 86_400 * 366 {
        return None;
    }
    Some(utc_to_local(LocalDateTime::from_utc_secs(secs)))
}

/// A file time from the OS as local wall clock.
pub fn system_time_to_local(t: SystemTime) -> Option<LocalDateTime> {
    let secs = t.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    if secs < 86_400 * 366 {
        return None;
    }
    Some(utc_to_local(LocalDateTime::from_utc_secs(secs)))
}

/// Now, on this PC's clock.
pub fn now() -> LocalDateTime {
    #[cfg(windows)]
    {
        let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        if let Some(t) = from_systemtime(&st) {
            return t;
        }
    }
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    LocalDateTime::from_utc_secs(secs)
}

pub fn today() -> Ymd {
    now().date()
}

/// Days from `from` to `to`, both included.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "RawDateRange")]
pub struct DateRange {
    pub from: Ymd,
    pub to: Ymd,
}

/// A range as written, put in order on the way in (the UI or Ask AI may send it backwards).
#[derive(Deserialize)]
struct RawDateRange {
    from: Ymd,
    to: Ymd,
}

impl From<RawDateRange> for DateRange {
    fn from(r: RawDateRange) -> DateRange {
        DateRange::new(r.from, r.to)
    }
}

impl DateRange {
    pub fn new(from: Ymd, to: Ymd) -> DateRange {
        if from <= to { DateRange { from, to } } else { DateRange { from: to, to: from } }
    }
    pub fn day(d: Ymd) -> DateRange {
        DateRange { from: d, to: d }
    }
    pub fn contains(&self, d: Ymd) -> bool {
        self.from <= d && d <= self.to
    }
    /// True when any day of that month is in the range.
    pub fn touches_month(&self, year: i32, month: u8) -> bool {
        let first = Ymd::new(year, month, 1);
        let last = Ymd::new(year, month, days_in_month(year, month));
        first <= self.to && self.from <= last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_phone_dates() {
        let (t, utc) = LocalDateTime::parse_iso("2026-11-06T19:52:10-0600").unwrap();
        assert_eq!((t.to_string(), utc), ("2026-11-06T19:52:10".to_string(), false));
        let (t, utc) = LocalDateTime::parse_iso("2026-11-07T01:52:10.000000Z").unwrap();
        assert_eq!((t.to_string(), utc), ("2026-11-07T01:52:10".to_string(), true));
        assert_eq!(LocalDateTime::parse_exif("2026:12:05 19:32:10\0").unwrap().to_string(), "2026-12-05T19:32:10");
        assert!(LocalDateTime::parse_exif("0000:00:00 00:00:00").is_none(), "cameras with no clock write zeros");
        assert!(LocalDateTime::parse_iso("2026-02-30T00:00:00").is_none());
        assert_eq!(Ymd::parse("2026-12-05"), Some(Ymd::new(2026, 12, 5)));
        assert_eq!(Ymd::parse("2026-12-05T10:00:00"), Some(Ymd::new(2026, 12, 5)));
    }

    #[test]
    fn civil_round_trip() {
        for secs in [0i64, 951_782_400, 1_796_000_000, 4_102_444_799] {
            assert_eq!(LocalDateTime::from_utc_secs(secs).as_utc_secs(), secs);
        }
        assert_eq!(LocalDateTime::from_utc_secs(951_782_400).to_string(), "2000-02-29T00:00:00");
    }

    #[test]
    fn ranges() {
        let r = DateRange::new(Ymd::new(2026, 12, 7), Ymd::new(2026, 12, 3));
        assert!(r.contains(Ymd::new(2026, 12, 5)));
        assert!(!r.contains(Ymd::new(2026, 12, 8)));
        assert!(r.touches_month(2026, 12));
        assert!(!r.touches_month(2026, 11));
        assert!(DateRange::new(Ymd::new(2026, 11, 30), Ymd::new(2026, 12, 1)).touches_month(2026, 11));
        assert_eq!(Ymd::new(2026, 12, 31).add_days(1), Ymd::new(2027, 1, 1));
        assert_eq!(Ymd::new(2028, 3, 1).add_days(-1), Ymd::new(2028, 2, 29));
    }

    #[test]
    fn a_backwards_range_from_json_is_put_in_order() {
        // An import options file or an Ask AI call naming the later day first. Read as is, the
        // range holds no day at all: the import copies the month, then deletes every copy as
        // outside the dates.
        let r: DateRange = serde_json::from_str(r#"{"from":{"year":2026,"month":12,"day":7},"to":{"year":2026,"month":12,"day":3}}"#).unwrap();
        assert_eq!(r, DateRange::new(Ymd::new(2026, 12, 3), Ymd::new(2026, 12, 7)));
        assert!(r.contains(Ymd::new(2026, 12, 5)));
        assert!(r.touches_month(2026, 12));
    }

    #[test]
    fn local_conversion_keeps_the_clock_sane() {
        // Whatever this PC's zone is, it's within 14 hours of UTC.
        let utc = LocalDateTime::parse_iso("2026-11-07T01:52:10Z").unwrap().0;
        let local = utc_to_local(utc);
        assert!((local.as_utc_secs() - utc.as_utc_secs()).abs() <= 14 * 3600);
        assert!(filetime_to_local(0).is_none());
        assert!(now().year >= 2026);
    }
}
