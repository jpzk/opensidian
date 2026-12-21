// SPDX-License-Identifier: GPL-3.0-or-later
/* bases/time.rs — dates and durations of the formula language (BASES-FMT-23,
   49, 51, 52, 61 values). A date is an instant in ms since the epoch (f64, the
   JS Date range ±8.64e15 ms; outside → invalid) plus a `has_time` flag. Local
   wall-clock fields come from the IANA zone of the evaluation (jiff bundled
   tzdb, no zoneinfo file read); the proleptic Gregorian calendar math is our
   own (days_from_civil) so years ≥ 10000 work like JS (`12024-01-31`).

   Arithmetic (FMT-49): every duration unit is added to the LOCAL wall-clock
   fields, then normalised the JS Date way (Jan 31 + 1M = Mar 2/3, overflow, no
   clamp); a wall time inside a DST gap moves forward by the gap. */

use jiff::tz::TimeZone;

pub const MS_MAX: f64 = 8.64e15;
pub const DAY_MS: f64 = 86_400_000.0;
/// y = 365.2425 d, M = y / 12 (FMT-52 unit table)
pub const YEAR_MS: f64 = 365.2425 * DAY_MS;
pub const MONTH_MS: f64 = YEAR_MS / 12.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Civil { pub y: i64, pub mo: i64, pub d: i64, pub h: i64, pub mi: i64, pub s: i64, pub ms: i64 }

/// Howard Hinnant's days_from_civil: days since 1970-01-01 (proleptic Gregorian).
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Normalise possibly-overflowing fields (month 14, day 31 of Feb, hour 25, …)
/// to "UTC" ms of that wall clock, JS Date.UTC style.
pub fn civil_to_wall_ms(c: &Civil) -> f64 {
    let mo0 = c.mo - 1;
    let y = c.y + mo0.div_euclid(12);
    let m = mo0.rem_euclid(12) + 1;
    let days = days_from_civil(y, m, 1) + (c.d - 1);
    days as f64 * DAY_MS + c.h as f64 * 3_600_000.0 + c.mi as f64 * 60_000.0 + c.s as f64 * 1000.0 + c.ms as f64
}

pub fn wall_ms_to_civil(w: f64) -> Civil {
    let w = w as i64;
    let days = w.div_euclid(86_400_000);
    let rem = w.rem_euclid(86_400_000);
    let (y, mo, d) = civil_from_days(days);
    Civil { y, mo, d, h: rem / 3_600_000, mi: rem / 60_000 % 60, s: rem / 1000 % 60, ms: rem % 1000 }
}

/// Offset (ms east of UTC) of `tz` at the instant `ms`. Outside jiff's range
/// the nearest representable instant's offset is used.
pub fn offset_at(tz: &TimeZone, ms: f64) -> f64 {
    let lo = jiff::Timestamp::MIN.as_millisecond() as f64;
    let hi = jiff::Timestamp::MAX.as_millisecond() as f64;
    let c = ms.clamp(lo, hi) as i64;
    match jiff::Timestamp::from_millisecond(c) {
        Ok(ts) => tz.to_offset(ts).seconds() as f64 * 1000.0,
        Err(_) => 0.0,
    }
}

pub fn to_local(tz: &TimeZone, ms: f64) -> Civil { wall_ms_to_civil(ms + offset_at(tz, ms)) }

/// Local wall clock → instant. Gap (spring forward): the wall time moves
/// forward by the gap (02:30 → 03:30). Fold: the earlier instant.
pub fn from_local(tz: &TimeZone, c: &Civil) -> f64 {
    let w = civil_to_wall_ms(c);
    // offsets in force 12 h before / after: the only candidates (one transition max)
    let oa = offset_at(tz, w - 43_200_000.0);
    let ob = offset_at(tz, w + 43_200_000.0);
    let ok = |t: f64| offset_at(tz, t) + t == w;
    let (t1, t2) = (w - oa, w - ob);
    match (ok(t1), ok(t2)) {
        (true, true) => t1.min(t2),     // fold: the earlier instant
        (true, false) => t1,
        (false, true) => t2,
        (false, false) => w - oa,        // gap: forward by the gap (JS / compatible)
    }
}

pub fn valid(ms: f64) -> bool { ms.is_finite() && ms.abs() <= MS_MAX }

/// Parse a date string of the formula language / frontmatter:
/// `YYYY-MM-DD`, `YYYY-MM-DD[T ]HH:MM[:SS[.sss]][Z|±HH:MM]`. Returns (ms, has_time).
pub fn parse_date(tz: &TimeZone, s: &str) -> Option<(f64, bool)> {
    let s = s.trim();
    let b = s.as_bytes();
    let num = |a: usize, n: usize| -> Option<i64> {
        let t = b.get(a..a + n)?;
        if !t.iter().all(|c| c.is_ascii_digit()) { return None; }
        std::str::from_utf8(t).ok()?.parse().ok()
    };
    // expanded years (`+010000-01-01`, `-000001-01-01`) and 5-digit years are
    // not dates (corpus 1152: `.year` empty, `+ "1d"` concatenates)
    if matches!(b.first(), Some(b'+' | b'-')) { return None; }
    let (y, mut i) = (num(0, 4)?, 4);
    if b.get(i) != Some(&b'-') { return None; }
    let mo = num(i + 1, 2)?;
    if b.get(i + 3) != Some(&b'-') { return None; }
    let d = num(i + 4, 2)?;
    i += 6;
    // day 29..31 past the month end rolls over like JS Date (1142 `2024-02-30` → 03-01)
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) { return None; }
    if i == b.len() {
        let c = Civil { y, mo, d, h: 0, mi: 0, s: 0, ms: 0 };
        return Some((from_local(tz, &c), false));
    }
    if b[i] != b'T' && b[i] != b' ' { return None; }
    let h = num(i + 1, 2)?;
    if b.get(i + 3) != Some(&b':') { return None; }
    let mi = num(i + 4, 2)?;
    i += 6;
    let mut sec = 0; let mut ms = 0;
    if b.get(i) == Some(&b':') {
        sec = num(i + 1, 2)?; i += 3;
        if b.get(i) == Some(&b'.') {
            let st = i + 1; let mut j = st;
            while j < b.len() && b[j].is_ascii_digit() { j += 1; }
            if j == st { return None; }
            let frac = &s[st..j.min(st + 3)];
            ms = format!("{frac:0<3}").parse().ok()?;
            i = j;
        }
    }
    if h > 24 || mi > 59 || sec > 59 || (h == 24 && (mi > 0 || sec > 0)) { return None; }
    let c = Civil { y, mo, d, h, mi, s: sec, ms };
    let rest = &s[i..];
    let t = if rest.is_empty() {
        from_local(tz, &c)
    } else if rest == "Z" || rest == "z" {
        civil_to_wall_ms(&c)
    } else {
        let rb = rest.as_bytes();
        if rb.len() != 6 || !(rb[0] == b'+' || rb[0] == b'-') || rb[3] != b':' { return None; }
        let oh: i64 = rest[1..3].parse().ok()?; let om: i64 = rest[4..6].parse().ok()?;
        let off = (oh * 60 + om) as f64 * 60_000.0 * if rb[0] == b'-' { -1.0 } else { 1.0 };
        civil_to_wall_ms(&c) - off
    };
    valid(t).then_some((t, true))
}

pub fn is_leap(y: i64) -> bool { (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 }
pub fn month_len(y: i64, m: i64) -> i64 {
    match m { 2 => if is_leap(y) { 29 } else { 28 }, 4 | 6 | 9 | 11 => 30, _ => 31 }
}

/// Duration: calendar components, kept separate so month/year arithmetic is
/// calendar-aware (FMT-23) while `.days`/`.hours` use the unit table (FMT-52).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Dur { pub y: f64, pub mo: f64, pub w: f64, pub d: f64, pub h: f64, pub mi: f64, pub s: f64, pub ms: f64 }

impl Dur {
    pub fn from_ms(ms: f64) -> Dur { Dur { ms, ..Default::default() } }
    pub fn total_ms(&self) -> f64 {
        self.y * YEAR_MS + self.mo * MONTH_MS + self.w * 7.0 * DAY_MS + self.d * DAY_MS
            + self.h * 3_600_000.0 + self.mi * 60_000.0 + self.s * 1000.0 + self.ms
    }
    pub fn scale(&self, k: f64) -> Dur {
        Dur { y: self.y * k, mo: self.mo * k, w: self.w * k, d: self.d * k, h: self.h * k, mi: self.mi * k, s: self.s * k, ms: self.ms * k }
    }
    pub fn neg(&self) -> Dur { self.scale(-1.0) }
}

/// `duration("1d")`, `"2 hours"`, `"1y 2M"`, `"-3w"`: integer amounts only
/// (FMT-51), units y M w d h m s ms and their long names (singular/plural).
pub fn parse_duration(s: &str) -> Option<Dur> {
    let s = s.trim();
    if s.is_empty() { return None; }
    let mut d = Dur::default();
    let cs: Vec<char> = s.chars().collect();
    let mut i = 0; let mut any = false;
    while i < cs.len() {
        while i < cs.len() && cs[i].is_whitespace() { i += 1; }
        if i >= cs.len() { break; }
        // only a leading '-' is a sign: "+1d" is not a duration (corpus 1154)
        let neg = if cs[i] == '-' { i += 1; true } else { false };
        // the sign sticks to the number: "- 1d" is not a duration (corpus 1154)
        let st = i;
        while i < cs.len() && cs[i].is_ascii_digit() { i += 1; }
        if i == st || i - st > 15 { return None; }
        let n: f64 = cs[st..i].iter().collect::<String>().parse().ok()?;
        let n = if neg { -n } else { n };
        while i < cs.len() && cs[i].is_whitespace() { i += 1; }
        let us = i;
        while i < cs.len() && cs[i].is_alphabetic() { i += 1; }
        let unit: String = cs[us..i].iter().collect();
        match unit.as_str() {
            "y" | "year" | "years" | "yr" | "yrs" => d.y += n,
            "M" | "month" | "months" | "mo" => d.mo += n,
            "w" | "week" | "weeks" | "wk" | "wks" => d.w += n,
            "d" | "day" | "days" => d.d += n,
            "h" | "hour" | "hours" | "hr" | "hrs" => d.h += n,
            "m" | "minute" | "minutes" | "min" | "mins" => d.mi += n,
            "s" | "second" | "seconds" | "sec" | "secs" => d.s += n,
            "ms" | "millisecond" | "milliseconds" => d.ms += n,
            _ => return None,
        }
        any = true;
        // ONE amount + unit: "1h30m" / "1D2H" are not durations (1154/1155)
        while i < cs.len() && cs[i].is_whitespace() { i += 1; }
        if i < cs.len() { return None; }
    }
    any.then_some(d)
}

/// date + duration on the local wall clock (FMT-49).
pub fn add(tz: &TimeZone, ms: f64, d: &Dur) -> f64 {
    if !valid(ms) { return f64::NAN; }
    let c = to_local(tz, ms);
    let whole = |x: f64| x.trunc() as i64;
    // fractional components (from `duration * 1.5`) spill into ms
    let frac_ms = (d.y.fract() * YEAR_MS) + (d.mo.fract() * MONTH_MS) + (d.w.fract() * 7.0 * DAY_MS) + (d.d.fract() * DAY_MS)
        + d.h.fract() * 3_600_000.0 + d.mi.fract() * 60_000.0 + d.s.fract() * 1000.0 + d.ms.fract();
    let lim = 1e12;
    if [d.y, d.mo, d.w, d.d, d.h, d.mi, d.s, d.ms].iter().any(|x| !x.is_finite() || x.abs() > lim * 1e3) { return f64::NAN; }
    let n = Civil {
        y: c.y + whole(d.y),
        mo: c.mo + whole(d.mo),
        d: c.d + whole(d.w) * 7 + whole(d.d),
        h: c.h + whole(d.h),
        mi: c.mi + whole(d.mi),
        s: c.s + whole(d.s),
        ms: c.ms + whole(d.ms) + frac_ms.round() as i64,
    };
    if n.y.abs() > 300_000 { return f64::NAN; }
    let t = from_local(tz, &n);
    if valid(t) { t } else { f64::NAN }
}

/// Humanised duration, moment `humanize()` thresholds (en): "a few seconds",
/// "a minute", "N minutes", "an hour", "a day", "a month", "a year", …
pub fn humanize(ms: f64) -> String {
    let a = ms.abs();
    let secs = (a / 1000.0).round();
    let mins = (a / 60_000.0).round();
    let hours = (a / 3_600_000.0).round();
    let days = (a / DAY_MS).round();
    let months = (a / MONTH_MS).round();
    let years = (a / YEAR_MS).round();
    if secs < 45.0 { "a few seconds".into() }
    else if mins < 2.0 { "a minute".into() }
    else if mins < 45.0 { format!("{mins} minutes") }
    else if hours < 2.0 { "an hour".into() }
    else if hours < 22.0 { format!("{hours} hours") }
    else if days < 2.0 { "a day".into() }
    else if days < 26.0 { format!("{days} days") }
    else if months < 2.0 { "a month".into() }
    else if months < 11.0 { format!("{months} months") }
    else if years < 2.0 { "a year".into() }
    else { format!("{years} years") }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tz(n: &str) -> TimeZone { TimeZone::get(n).unwrap() }
    fn ymd(tz: &TimeZone, ms: f64) -> String { let c = to_local(tz, ms); format!("{:04}-{:02}-{:02} {:02}:{:02}", c.y, c.mo, c.d, c.h, c.mi) }

    #[test]
    fn bases_time_calendar_roundtrip() {
        for z in [-800_000i64, -1, 0, 1, 19_000, 3_000_000] {
            let (y, m, d) = civil_from_days(z);
            assert_eq!(days_from_civil(y, m, d), z);
        }
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(days_from_civil(12024, 1, 31)), (12024, 1, 31));
    }

    #[test]
    fn bases_time_month_overflow_and_dst() {
        let u = TimeZone::UTC;
        let (t, _) = parse_date(&u, "2024-01-31").unwrap();
        assert_eq!(ymd(&u, add(&u, t, &parse_duration("1M").unwrap())), "2024-03-02 00:00");
        let (t, _) = parse_date(&u, "2024-02-29").unwrap();
        assert_eq!(ymd(&u, add(&u, t, &parse_duration("1y").unwrap())), "2025-03-01 00:00");
        let (t, _) = parse_date(&u, "2024-03-31").unwrap();
        assert_eq!(ymd(&u, add(&u, t, &parse_duration("-1M").unwrap())), "2024-03-02 00:00");
        let b = tz("Europe/Berlin");
        let (t, _) = parse_date(&b, "2024-03-31 01:30").unwrap();
        assert_eq!(ymd(&b, add(&b, t, &parse_duration("1h").unwrap())), "2024-03-31 03:30");
        let (t, _) = parse_date(&b, "2024-03-30 12:00").unwrap();
        assert_eq!(add(&b, t, &parse_duration("24h").unwrap()), add(&b, t, &parse_duration("1d").unwrap()));
        let ny = tz("America/New_York");
        let (t, _) = parse_date(&ny, "2024-03-10 01:30").unwrap();
        assert_eq!(ymd(&ny, add(&ny, t, &parse_duration("90m").unwrap())), "2024-03-10 03:00");
        // gap: nonexistent wall time moves forward
        let (t, _) = parse_date(&b, "2024-03-31 02:30").unwrap();
        assert_eq!(ymd(&b, t), "2024-03-31 03:30");
    }

    #[test]
    fn bases_time_parse_and_humanize() {
        let u = TimeZone::UTC;
        assert!(parse_date(&u, "not a date").is_none());
        assert_eq!(parse_date(&u, "2024-02-30"), parse_date(&u, "2024-03-01"));
        assert!(parse_date(&u, "2024-02-32").is_none());
        assert!(parse_date(&u, "+010000-01-01").is_none());
        assert!(parse_duration("- 1d").is_none());
        assert!(parse_duration("+1d").is_none());
        assert!(parse_duration("1h30m").is_none());
        assert!(parse_duration("1D2H").is_none());
        assert_eq!(parse_duration("-1d").map(|d| d.d), Some(-1.0));
        assert_eq!(parse_date(&u, "1970-01-02").unwrap(), (86_400_000.0, false));
        assert_eq!(parse_date(&u, "2024-01-01T00:00:00Z").unwrap().1, true);
        assert!(parse_duration("1.5h").is_none());
        assert!(parse_duration("bad").is_none());
        assert_eq!(parse_duration("2 hours").unwrap().h, 2.0);
        assert_eq!(humanize(DAY_MS), "a day");
        assert_eq!(humanize(2.0 * 3_600_000.0), "2 hours");
        assert_eq!(humanize(2.0 * DAY_MS), "2 days");
        assert_eq!(humanize(29.0 * DAY_MS), "a month");
        assert_eq!(humanize(0.0), "a few seconds");
        assert_eq!(humanize(99_999_999.0 * DAY_MS), "273791 years");
        assert_eq!(parse_duration("10000y").unwrap().total_ms() / 3_600_000.0, 87_658_200.0);
    }
}

/// `YYYY-MM-DD…` whose month or day is out of range (`2024-13-01`,
/// `2024-00-10`): `date()` turns it into an Invalid Date, not null
/// (corpus 1142: `.format()` → `Invalid date`, input cell empty).
pub fn bad_ymd(s: &str) -> bool {
    let b = s.trim().as_bytes();
    if b.len() < 10 || !b[..4].iter().all(u8::is_ascii_digit) || b[4] != b'-' || b[7] != b'-' { return false; }
    if !b[5..7].iter().all(u8::is_ascii_digit) || !b[8..10].iter().all(u8::is_ascii_digit) { return false; }
    let mo = (b[5] - b'0') * 10 + (b[6] - b'0');
    let d = (b[8] - b'0') * 10 + (b[9] - b'0');
    !(1..=12).contains(&mo) || !(1..=31).contains(&d)
}
