// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* tpl::date — the moment.js-compatible date subset the template engine needs
   (P0): a local date-time with a FIXED zone offset (the one the webview
   handed in for "now"; no tz database, so a DST change between "now" and the
   computed date keeps the offset of "now"), plus moment's documented
   semantics for
     - add/subtract (n, unit) and durations (number = days in tp.date.now,
       ISO-8601 "P-1M" / "P1W", ASP.NET "d.hh:mm:ss", numeric string = ms),
       days/months rounded half away from zero, month-end clamping
       (Jan 31 + 1 month = Feb 28/29), order ms -> days -> months;
     - startOf/endOf (year quarter month week isoWeek day/date hour minute second);
     - day()/weekday()/isoWeekday() getters and setters (en: week starts Sunday);
     - parse moment(str, fmt[, strict]) — moment's forgiving token-by-token
       scan (each token's pattern is searched, not anchored; skipped input is
       ignored unless strict), defaults for missing parts, overflow => invalid;
     - format through crate::datefmt (the existing moment FORMAT port).
   Independent implementation from moment's public documentation, checked by
   black-box comparison (golden matrix in tests). Invalid dates format as
   "Invalid date", like moment. */

use crate::datefmt::{self, Tm};

pub const DAY: i64 = 86_400_000;
/// JS Date range: +-8.64e15 ms around the epoch
const EPOCH_MAX: i64 = 8_640_000_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dt {
    /// local wall-clock milliseconds since 1970-01-01T00:00 (as if UTC)
    lms: i64,
    /// minutes EAST of UTC
    off: i32,
    valid: bool,
}

pub(crate) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        2 => {
            if datefmt::leap(y) {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Math.round for the |x| part, sign kept (moment absRound)
pub fn abs_round(x: f64) -> f64 {
    if x < 0.0 {
        -(-x).round()
    } else {
        x.round()
    }
}

fn abs_floor(x: f64) -> f64 {
    if x < 0.0 {
        let c = x.ceil();
        if c == 0.0 {
            0.0
        } else {
            c
        }
    } else {
        x.floor()
    }
}

/// moment normalizeUnits (aliases[u] || aliases[u.toLowerCase()])
pub fn normalize_unit(u: &str) -> Option<&'static str> {
    fn exact(u: &str) -> Option<&'static str> {
        Some(match u {
            "year" | "years" | "y" => "year",
            "month" | "months" | "M" => "month",
            "week" | "weeks" | "w" => "week",
            "isoweek" | "isoweeks" | "W" => "isoWeek",
            "day" | "days" | "d" => "day",
            "date" | "dates" | "D" => "date",
            "hour" | "hours" | "h" => "hour",
            "minute" | "minutes" | "m" => "minute",
            "second" | "seconds" | "s" => "second",
            "millisecond" | "milliseconds" | "ms" => "millisecond",
            "quarter" | "quarters" | "Q" => "quarter",
            "dayofyear" | "dayofyears" | "DDD" => "dayOfYear",
            "weekday" | "weekdays" | "e" => "weekday",
            "isoweekday" | "isoweekdays" | "E" => "isoWeekday",
            "weekyear" | "weekyears" | "gg" => "weekYear",
            "isoweekyear" | "isoweekyears" | "GG" => "isoWeekYear",
            _ => return None,
        })
    }
    exact(u).or_else(|| exact(&u.to_lowercase()))
}

/// The three fields moment's add/subtract reads off a duration.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Duration {
    pub ms: f64,
    pub days: f64,
    pub months: f64,
}

impl Duration {
    /// moment.duration(n, unit): an unknown unit (or "date") contributes nothing
    pub fn of(n: f64, unit: &str) -> Duration {
        let mut d = Duration::default();
        match normalize_unit(unit) {
            Some("year") => d.months = n * 12.0,
            Some("quarter") => d.months = n * 3.0,
            Some("month") => d.months = n,
            Some("week") | Some("isoWeek") => d.days = n * 7.0,
            Some("day") => d.days = n,
            Some("hour") => d.ms = n * 3_600_000.0,
            Some("minute") => d.ms = n * 60_000.0,
            Some("second") => d.ms = n * 1000.0,
            Some("millisecond") => d.ms = n,
            _ => {}
        }
        d
    }

    /// moment.duration(string): numeric string = milliseconds, then the
    /// ASP.NET form "[-][d.]hh:mm[:ss[.fff]]", then ISO 8601 "[-]P..". Anything
    /// else is an empty (zero) duration.
    pub fn parse(s: &str) -> Duration {
        let n = js_to_number(s);
        if !n.is_nan() {
            return Duration { ms: n, ..Default::default() };
        }
        asp_net(s).or_else(|| iso8601(s)).unwrap_or_default()
    }
}

fn asp_net(s: &str) -> Option<Duration> {
    // /^(-|\+)?(?:(\d*)[. ])?(\d+):(\d+)(?::(\d+)(\.\d*)?)?$/
    let b = s.as_bytes();
    let mut i = 0;
    let sign = match b.first() {
        Some(b'-') => {
            i = 1;
            -1.0
        }
        Some(b'+') => {
            i = 1;
            1.0
        }
        _ => 1.0,
    };
    let rest = &s[i..];
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|c| c.is_ascii_digit());
    // optional "(\d*)[. ]" prefix: the first '.' or ' ' before the first ':'
    let colon = rest.find(':')?;
    let (day_part, hms) = match rest[..colon].rfind(['.', ' ']) {
        Some(p) => (Some(&rest[..p]), &rest[p + 1..]),
        None => (None, rest),
    };
    if let Some(dp) = day_part {
        if !dp.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
    }
    let parts: Vec<&str> = hms.splitn(3, ':').collect();
    if parts.len() < 2 || !digits(parts[0]) || !digits(parts[1]) {
        return None;
    }
    let (mut sec, mut frac) = (0.0, 0.0);
    if parts.len() == 3 {
        let p = parts[2];
        let (sp, fp) = match p.find('.') {
            Some(k) => (&p[..k], Some(&p[k..])),
            None => (p, None),
        };
        if !digits(sp) {
            return None;
        }
        sec = sp.parse::<f64>().ok()?;
        if let Some(f) = fp {
            if !f[1..].bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            // toInt(absRound(match[MILLISECOND] * 1000)): ".5" -> 500
            frac = abs_round(js_to_number(f) * 1000.0);
            if frac.is_nan() {
                frac = 0.0;
            }
        }
    }
    let to_int = |t: &str| t.parse::<f64>().unwrap_or(0.0);
    let d = day_part.map(to_int).unwrap_or(0.0);
    let h = to_int(parts[0]);
    let m = to_int(parts[1]);
    Some(Duration {
        ms: sign * (h * 3_600_000.0 + m * 60_000.0 + sec * 1000.0 + frac),
        days: sign * d,
        months: 0.0,
    })
}

fn iso8601(s: &str) -> Option<Duration> {
    // /^(-|\+)?P(?:([-+]?[0-9,.]*)Y)?(?:([-+]?[0-9,.]*)M)?(?:([-+]?[0-9,.]*)W)?
    //   (?:([-+]?[0-9,.]*)D)?(?:T(?:([-+]?[0-9,.]*)H)?(?:([-+]?[0-9,.]*)M)?(?:([-+]?[0-9,.]*)S)?)?$/
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    let sign = match c.first() {
        Some('-') => {
            i = 1;
            -1.0
        }
        Some('+') => {
            i = 1;
            1.0
        }
        _ => 1.0,
    };
    if c.get(i) != Some(&'P') {
        return None;
    }
    i += 1;
    // a number piece followed by its designator
    fn piece(c: &[char], i: usize, des: char) -> Option<(String, usize)> {
        let mut j = i;
        if matches!(c.get(j), Some('-' | '+')) {
            j += 1;
        }
        while matches!(c.get(j), Some(x) if x.is_ascii_digit() || *x == ',' || *x == '.') {
            j += 1;
        }
        if c.get(j) == Some(&des) {
            Some((c[i..j].iter().collect(), j + 1))
        } else {
            None
        }
    }
    // parseIso: parseFloat(inp.replace(',', '.')), NaN -> 0, times sign
    let val = |t: &str| -> f64 {
        let t = t.replacen(',', ".", 1);
        let v = parse_float(&t);
        if v.is_nan() {
            0.0
        } else {
            v * sign
        }
    };
    let mut f = [0.0f64; 7]; // Y M W D H M S
    for (k, des) in ['Y', 'M', 'W', 'D'].iter().enumerate() {
        if let Some((t, j)) = piece(&c, i, *des) {
            f[k] = val(&t);
            i = j;
        }
    }
    if c.get(i) == Some(&'T') {
        i += 1;
        for (k, des) in ['H', 'M', 'S'].iter().enumerate() {
            if let Some((t, j)) = piece(&c, i, *des) {
                f[4 + k] = val(&t);
                i = j;
            }
        }
    }
    if i != c.len() {
        return None;
    }
    Some(Duration {
        ms: f[4] * 3_600_000.0 + f[5] * 60_000.0 + f[6] * 1000.0,
        days: f[3] + f[2] * 7.0,
        months: f[1] + f[0] * 12.0,
    })
}

fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\u{9}' | '\u{a}' | '\u{b}' | '\u{c}' | '\u{d}' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

/// JS ToNumber(string)
pub fn js_to_number(s: &str) -> f64 {
    let t = s.trim_matches(is_js_space);
    if t.is_empty() {
        return 0.0;
    }
    for (p, radix) in [("0x", 16), ("0X", 16), ("0o", 8), ("0O", 8), ("0b", 2), ("0B", 2)] {
        if let Some(r) = t.strip_prefix(p) {
            if r.is_empty() || !r.chars().all(|c| c.is_digit(radix)) {
                return f64::NAN;
            }
            let mut v = 0.0f64;
            for ch in r.chars() {
                v = v * radix as f64 + ch.to_digit(radix).unwrap_or(0) as f64;
            }
            return v;
        }
    }
    match t {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    match decimal_prefix(t) {
        Some(n) if n == t.len() => t.parse::<f64>().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

/// length of the longest StrDecimalLiteral prefix ([+-]? digits [. digits] [e[+-]digits]) or None
fn decimal_prefix(t: &str) -> Option<usize> {
    let b = t.as_bytes();
    let mut i = 0;
    if matches!(b.first(), Some(b'+' | b'-')) {
        i = 1;
    }
    let d0 = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let mut nd = i - d0;
    if i < b.len() && b[i] == b'.' {
        let k = i + 1;
        let mut j = k;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if nd > 0 || j > k {
            nd += j - k;
            i = j;
        }
    }
    if nd == 0 {
        return None;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        let mut j = i + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        let k = j;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j > k {
            i = j;
        }
    }
    Some(i)
}

/// JS parseFloat (leading whitespace skipped, longest decimal prefix, Infinity)
pub fn parse_float(s: &str) -> f64 {
    let t = s.trim_start_matches(is_js_space);
    for (p, v) in [("Infinity", f64::INFINITY), ("+Infinity", f64::INFINITY), ("-Infinity", f64::NEG_INFINITY)] {
        if t.starts_with(p) {
            return v;
        }
    }
    match decimal_prefix(t) {
        Some(n) => t[..n].parse::<f64>().unwrap_or(f64::NAN),
        None => f64::NAN,
    }
}

/// JS ToString(number)
pub fn js_num_to_string(v: f64) -> String {
    if v.is_nan() {
        return "NaN".into();
    }
    if v.is_infinite() {
        return if v > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if v == 0.0 {
        return "0".into();
    }
    // shortest round-trip digits via Rust's {:e}: "d.ddde±x"
    let e = format!("{:e}", v.abs());
    let (mant, exp) = e.split_once('e').unwrap_or((&e, "0"));
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let k = digits.len() as i64;
    let n = exp.parse::<i64>().unwrap_or(0) + 1; // value = 0.digits * 10^n
    let sign = if v < 0.0 { "-" } else { "" };
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let es = if n - 1 >= 0 { format!("+{}", n - 1) } else { format!("{}", n - 1) };
        if k == 1 {
            format!("{digits}e{es}")
        } else {
            format!("{}.{}e{es}", &digits[..1], &digits[1..])
        }
    };
    format!("{sign}{body}")
}

impl Dt {
    pub fn from_tm(t: &Tm) -> Dt {
        let lms = datefmt::days_from_civil(t.y, t.mo, t.d) * DAY
            + (t.h as i64 * 3600 + t.mi as i64 * 60 + t.s as i64) * 1000
            + t.ms as i64;
        Dt { lms, off: t.off.clamp(-24 * 60, 24 * 60), valid: true }.checked()
    }

    pub fn invalid() -> Dt {
        Dt { lms: 0, off: 0, valid: false }
    }

    /// from an instant (ms since the epoch) in the zone `off`
    pub fn from_epoch(ms: f64, off: i32) -> Dt {
        if !ms.is_finite() || ms.abs() > EPOCH_MAX as f64 {
            return Dt::invalid();
        }
        Dt { lms: ms.trunc() as i64 + off as i64 * 60_000, off, valid: true }
    }

    fn checked(self) -> Dt {
        if !self.valid || self.epoch_ms().abs() > EPOCH_MAX {
            Dt::invalid()
        } else {
            self
        }
    }

    pub fn is_valid(&self) -> bool {
        self.valid
    }
    pub fn offset(&self) -> i32 {
        self.off
    }

    pub fn epoch_ms(&self) -> i64 {
        self.lms - self.off as i64 * 60_000
    }

    /// (y, month 1..=12, d, h, mi, s, ms)
    pub fn fields(&self) -> (i64, u32, u32, u32, u32, u32, u32) {
        let days = self.lms.div_euclid(DAY);
        let tod = self.lms.rem_euclid(DAY);
        let (y, m, d) = civil_from_days(days);
        let s = tod / 1000;
        (y, m, d, (s / 3600) as u32, ((s / 60) % 60) as u32, (s % 60) as u32, (tod % 1000) as u32)
    }

    pub fn to_tm(&self) -> Tm {
        let (y, mo, d, h, mi, s, ms) = self.fields();
        Tm { y, mo, d, h, mi, s, ms, off: self.off, epoch_ms: self.epoch_ms() }
    }

    pub fn format(&self, fmt: &str) -> String {
        if !self.valid {
            return "Invalid date".into();
        }
        datefmt::format(fmt, &self.to_tm())
    }

    /// local wall clock from parts; month0 may be outside 0..12 (JS Date normalizes)
    fn from_parts(y: i64, month0: i64, d: i64, tod_ms: i64, off: i32) -> Dt {
        if y.abs() > 400_000 || month0.abs() > 4_800_000 || d.abs() > 200_000_000 {
            return Dt::invalid();
        }
        let yy = y + month0.div_euclid(12);
        let mo = (month0.rem_euclid(12) + 1) as u32;
        let days = datefmt::days_from_civil(yy, mo, 1) + d - 1;
        Dt { lms: days * DAY + tod_ms, off, valid: true }.checked()
    }

    fn tod(&self) -> i64 {
        self.lms.rem_euclid(DAY)
    }

    pub fn add_duration(&self, du: &Duration, sign: f64) -> Dt {
        if !self.valid {
            return *self;
        }
        let days = abs_round(du.days);
        let months = abs_round(du.months);
        let mut r = *self;
        // order observed black-box on moment 2.31 (oracle D20: 2028-02-29 + "P1Y1M1D" = 2029-03-30):
        // months first (with month-end clamp), then days, then the exact milliseconds
        if months != 0.0 {
            let mm = months * sign;
            if !mm.is_finite() || mm.abs() > 4.0e6 {
                return Dt::invalid();
            }
            let (y, mo, d, ..) = r.fields();
            let m0 = mo as i64 - 1 + mm as i64;
            let yy = y + m0.div_euclid(12);
            let mo2 = (m0.rem_euclid(12) + 1) as u32;
            let d2 = d.min(days_in_month(yy, mo2));
            r = Dt::from_parts(yy, mo2 as i64 - 1, d2 as i64, r.tod(), r.off).checked();
            if !r.valid {
                return r;
            }
        }
        if days != 0.0 {
            let dd = days * sign;
            if !dd.is_finite() || dd.abs() > 2.0e8 {
                return Dt::invalid();
            }
            r.lms += dd as i64 * DAY;
            r = r.checked();
            if !r.valid {
                return r;
            }
        }
        if du.ms != 0.0 {
            let t = (r.epoch_ms() as f64 + du.ms * sign).trunc();
            if !t.is_finite() || t.abs() > EPOCH_MAX as f64 {
                return Dt::invalid();
            }
            r.lms = t as i64 + r.off as i64 * 60_000;
        }
        r.checked()
    }

    pub fn add(&self, n: f64, unit: &str) -> Dt {
        self.add_duration(&Duration::of(n, unit), 1.0)
    }
    pub fn subtract(&self, n: f64, unit: &str) -> Dt {
        self.add_duration(&Duration::of(n, unit), -1.0)
    }

    /// day of week, 0 = Sunday
    pub fn day(&self) -> i64 {
        let (y, m, d, ..) = self.fields();
        datefmt::weekday(y, m, d)
    }
    pub fn iso_weekday(&self) -> i64 {
        let d = self.day();
        if d == 0 {
            7
        } else {
            d
        }
    }
    /// moment day(n) / weekday(n) (en: identical): add(n - day, 'd')
    pub fn set_day(&self, n: f64) -> Dt {
        self.add(n - self.day() as f64, "d")
    }
    /// moment isoWeekday(n) = day(day() % 7 ? n : n - 7)
    pub fn set_iso_weekday(&self, n: f64) -> Dt {
        if self.day() % 7 != 0 {
            self.set_day(n)
        } else {
            self.set_day(n - 7.0)
        }
    }

    pub fn start_of(&self, unit: &str) -> Dt {
        if !self.valid {
            return *self;
        }
        let (y, mo, d, h, mi, s, _) = self.fields();
        let day0 = self.lms.div_euclid(DAY);
        let at = |days: i64, tod: i64| Dt { lms: days * DAY + tod, off: self.off, valid: true }.checked();
        match normalize_unit(unit) {
            Some("year") => Dt::from_parts(y, 0, 1, 0, self.off),
            Some("quarter") => Dt::from_parts(y, (mo as i64 - 1) - (mo as i64 - 1) % 3, 1, 0, self.off),
            Some("month") => Dt::from_parts(y, mo as i64 - 1, 1, 0, self.off),
            Some("week") => at(day0 - self.day(), 0),
            Some("isoWeek") => at(day0 - (self.day() + 6) % 7, 0),
            Some("day") | Some("date") => at(day0, 0),
            Some("hour") => at(day0, h as i64 * 3_600_000),
            Some("minute") => at(day0, h as i64 * 3_600_000 + mi as i64 * 60_000),
            Some("second") => at(day0, h as i64 * 3_600_000 + mi as i64 * 60_000 + s as i64 * 1000),
            _ => {
                let _ = d;
                *self
            }
        }
    }

    pub fn end_of(&self, unit: &str) -> Dt {
        if !self.valid {
            return *self;
        }
        let u = normalize_unit(unit);
        let s = self.start_of(unit);
        let next = match u {
            Some("year") => s.add(1.0, "y"),
            Some("quarter") => s.add(3.0, "M"),
            Some("month") => s.add(1.0, "M"),
            Some("week") | Some("isoWeek") => s.add(7.0, "d"),
            Some("day") | Some("date") => s.add(1.0, "d"),
            Some("hour") => s.add(1.0, "h"),
            Some("minute") => s.add(1.0, "m"),
            Some("second") => s.add(1.0, "s"),
            _ => return *self,
        };
        Dt { lms: next.lms - 1, ..next }.checked()
    }

    /// moment getters by unit name (month is 0-based like moment)
    pub fn get(&self, unit: &str) -> Option<f64> {
        let (y, mo, d, h, mi, s, ms) = self.fields();
        if !self.valid {
            return Some(f64::NAN);
        }
        let tm = self.to_tm();
        let num = |f: &str| datefmt::format(f, &tm).parse::<f64>().unwrap_or(f64::NAN);
        Some(match normalize_unit(unit)? {
            "year" => y as f64,
            "month" => (mo - 1) as f64,
            "date" => d as f64,
            "day" | "weekday" => self.day() as f64,
            "isoWeekday" => self.iso_weekday() as f64,
            "hour" => h as f64,
            "minute" => mi as f64,
            "second" => s as f64,
            "millisecond" => ms as f64,
            "quarter" => mo.div_ceil(3) as f64,
            "dayOfYear" => num("DDD"),
            "week" => num("w"),
            "isoWeek" => num("W"),
            "weekYear" => num("gggg"),
            "isoWeekYear" => num("GGGG"),
            _ => return None,
        })
    }

    /// set a unit to a value (moment set / month(n) / date(n) / year(n) / hour(n) ...)
    pub fn set(&self, unit: &str, v: f64) -> Dt {
        if !self.valid || !v.is_finite() {
            return if v.is_nan() { Dt::invalid() } else { *self };
        }
        let (y, mo, d, h, mi, s, ms) = self.fields();
        let v = v.trunc() as i64;
        let tod = |hh: i64, mm: i64, ss: i64, mss: i64| hh * 3_600_000 + mm * 60_000 + ss * 1000 + mss;
        let (hh, mm, ss, mss) = (h as i64, mi as i64, s as i64, ms as i64);
        match normalize_unit(unit) {
            // moment setMonth clamps the day; year() too (Feb 29 -> Feb 28)
            Some("month") => {
                if v.abs() > 4_800_000 {
                    return Dt::invalid();
                }
                let yy = y + v.div_euclid(12);
                let m2 = (v.rem_euclid(12) + 1) as u32;
                Dt::from_parts(yy, m2 as i64 - 1, d.min(days_in_month(yy, m2)) as i64, self.tod(), self.off)
            }
            Some("year") => {
                Dt::from_parts(v, mo as i64 - 1, d.min(days_in_month(v, mo)) as i64, self.tod(), self.off)
            }
            Some("date") => Dt::from_parts(y, mo as i64 - 1, v, self.tod(), self.off),
            Some("day") | Some("weekday") => self.set_day(v as f64),
            Some("isoWeekday") => self.set_iso_weekday(v as f64),
            Some("hour") => Dt::from_parts(y, mo as i64 - 1, d as i64, tod(v, mm, ss, mss), self.off),
            Some("minute") => Dt::from_parts(y, mo as i64 - 1, d as i64, tod(hh, v, ss, mss), self.off),
            Some("second") => Dt::from_parts(y, mo as i64 - 1, d as i64, tod(hh, mm, v, mss), self.off),
            Some("millisecond") => Dt::from_parts(y, mo as i64 - 1, d as i64, tod(hh, mm, ss, v), self.off),
            Some("quarter") => {
                let m0 = (v - 1) * 3 + (mo as i64 - 1) % 3;
                self.set("month", m0 as f64)
            }
            _ => *self,
        }
    }

    /// moment diff(that, unit, asFloat)
    pub fn diff(&self, that: &Dt, unit: &str, as_float: bool) -> f64 {
        if !self.valid || !that.valid {
            return f64::NAN;
        }
        let zone_delta = (that.off as f64 - self.off as f64) * 60_000.0;
        let dms = (self.epoch_ms() - that.epoch_ms()) as f64;
        let out = match normalize_unit(unit) {
            Some("year") => month_diff(self, that) / 12.0,
            Some("month") => month_diff(self, that),
            Some("quarter") => month_diff(self, that) / 3.0,
            Some("second") => dms / 1e3,
            Some("minute") => dms / 6e4,
            Some("hour") => dms / 36e5,
            Some("day") => (dms - zone_delta) / 864e5,
            Some("week") => (dms - zone_delta) / 6048e5,
            _ => dms,
        };
        if as_float {
            out
        } else {
            abs_floor(out)
        }
    }

    // ---- parsing -------------------------------------------------------------------------

    /// moment(input, fmt, strict) in the zone of `now` (defaults come from `now`).
    /// Err(token) = a format token this engine does not parse (visible error upstream).
    pub fn parse(input: &str, fmt: &str, strict: bool, now: &Dt) -> Result<Dt, String> {
        parse_fmt(input, fmt, strict, now)
    }

    /// moment(string) without a format: the ISO-8601 forms moment documents
    /// (YYYY-MM-DD, YYYY-MM-DDTHH:mm[:ss[.SSS]][Z|±HH:mm], YYYYMMDD, space instead
    /// of T). Anything else -> Err (moment would fall back to the browser's Date
    /// parser, which is not specified; we refuse visibly instead).
    pub fn parse_iso(input: &str, now: &Dt) -> Result<Dt, String> {
        parse_iso(input, now)
    }
}

fn month_diff(a: &Dt, b: &Dt) -> f64 {
    let (ay, am, ad, ..) = a.fields();
    let (by, bm, bd, ..) = b.fields();
    if ad < bd {
        return -month_diff(b, a);
    }
    let whole = (by - ay) * 12 + (bm as i64 - am as i64);
    let anchor = a.add(whole as f64, "M");
    let bv = b.epoch_ms() as f64;
    let av = anchor.epoch_ms() as f64;
    let adjust = if bv - av < 0.0 {
        let a2 = a.add((whole - 1) as f64, "M").epoch_ms() as f64;
        (bv - av) / (av - a2)
    } else {
        let a2 = a.add((whole + 1) as f64, "M").epoch_ms() as f64;
        (bv - av) / (a2 - av)
    };
    let r = -(whole as f64 + adjust);
    if r == 0.0 || r.is_nan() {
        0.0
    } else {
        r
    }
}

#[derive(Debug)]
enum PTok {
    Fmt(String),
    Lit(String),
}

const FORMAT_TOKENS: &[&str] = &[
    "M", "Mo", "MM", "MMM", "MMMM", "D", "Do", "DD", "DDD", "DDDo", "DDDD", "d", "do", "dd", "ddd", "dddd", "e",
    "E", "w", "wo", "ww", "W", "Wo", "WW", "Q", "Qo", "N", "NN", "NNN", "NNNN", "NNNNN", "y", "yo", "yy", "yyy",
    "yyyy", "Y", "YY", "YYYY", "YYYYY", "YYYYYY", "gg", "gggg", "ggggg", "GG", "GGGG", "GGGGG", "a", "A", "H",
    "HH", "h", "hh", "k", "kk", "hmm", "hmmss", "Hmm", "Hmmss", "m", "mm", "s", "ss", "S", "SS", "SSS", "SSSS",
    "SSSSS", "SSSSSS", "SSSSSSS", "SSSSSSSS", "SSSSSSSSS", "z", "zz", "Z", "ZZ", "X", "x",
];

fn tokenize(fmt: &str) -> Vec<PTok> {
    let c: Vec<char> = datefmt::expand(fmt).chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < c.len() {
        if let Some(n) = datefmt::bracket_at(&c, i) {
            out.push(PTok::Lit(c[i + 1..i + n - 1].iter().collect()));
            i += n;
            continue;
        }
        if c[i] == '\\' && i + 1 < c.len() {
            let n = datefmt::tok_at(&c, i + 1);
            if n > 0 {
                out.push(PTok::Lit(c[i + 1..i + 1 + n].iter().filter(|&&x| x != '\\').collect()));
                i += 1 + n;
                continue;
            }
        }
        let n = datefmt::tok_at(&c, i);
        if n == 0 {
            i += 1;
            continue;
        }
        let t: String = c[i..i + n].iter().collect();
        if FORMAT_TOKENS.contains(&t.as_str()) {
            out.push(PTok::Fmt(t));
        } else {
            out.push(PTok::Lit(t.chars().filter(|&x| x != '\\').collect()));
        }
        i += n;
    }
    out
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphabetic()
        || c == '\''
        || ('\u{00A0}'..='\u{05FF}').contains(&c)
        || ('\u{0700}'..='\u{D7FF}').contains(&c)
        || ('\u{F900}'..='\u{FDCF}').contains(&c)
        || ('\u{FDF0}'..='\u{FF07}').contains(&c)
        || ('\u{FF10}'..='\u{FFEF}').contains(&c)
}

/// leftmost match of \d{min,max} (greedy) -> (start, len) in chars
fn find_digits(c: &[char], min: usize, max: usize) -> Option<(usize, usize)> {
    let mut p = 0;
    while p < c.len() {
        if c[p].is_ascii_digit() {
            let run = c[p..].iter().take_while(|x| x.is_ascii_digit()).count();
            if run >= min {
                return Some((p, run.min(max)));
            }
            p += run;
        } else {
            p += 1;
        }
    }
    None
}

/// leftmost match of moment's matchWord (digits* then word chars+)
fn find_word(c: &[char]) -> Option<(usize, usize)> {
    for p in 0..c.len() {
        let dg = c[p..].iter().take(256).take_while(|x| x.is_ascii_digit()).count();
        let w = c[p + dg..].iter().take(256).take_while(|x| is_word_char(**x)).count();
        if w > 0 {
            return Some((p, dg + w));
        }
    }
    None
}

/// leftmost case-insensitive match of any of `names` (longest alternative first at a position)
fn find_names(c: &[char], names: &[&str]) -> Option<(usize, usize)> {
    for p in 0..c.len() {
        let mut best = 0;
        for n in names {
            let nl: Vec<char> = n.chars().collect();
            if p + nl.len() <= c.len()
                && c[p..p + nl.len()].iter().zip(&nl).all(|(a, b)| a.to_lowercase().eq(b.to_lowercase()))
            {
                best = best.max(nl.len());
            }
        }
        if best > 0 {
            return Some((p, best));
        }
    }
    None
}

fn lower(s: &str) -> String {
    s.to_lowercase()
}

/// en monthsParse non-strict: first i with /^January|^Jan/i
fn month_index(t: &str) -> Option<usize> {
    let l = lower(t);
    (0..12).find(|&i| {
        let full = lower(datefmt::MONTHS[i]);
        l.starts_with(&full) || l.starts_with(&full[..3])
    })
}

const DAYS_MIN: [&str; 7] = ["Su", "Mo", "Tu", "We", "Th", "Fr", "Sa"];

fn weekday_index(t: &str) -> Option<usize> {
    let l = lower(t);
    (0..7).find(|&i| {
        let full = lower(datefmt::DAYS[i]);
        l.starts_with(&full) || l.starts_with(&full[..3]) || l.starts_with(&lower(DAYS_MIN[i]))
    })
}

#[derive(Default)]
struct PState {
    a: [Option<i64>; 7], // Y M(0-based) D h m s ms
    doy: Option<i64>,
    wd: Option<i64>,
    /// week-based fields (moment's _w): locale w/gggg/gg/e and ISO W/GGGG/GG/E
    w_loc: Option<i64>,
    gy_loc: Option<i64>,
    e_loc: Option<i64>,
    w_iso: Option<i64>,
    gy_iso: Option<i64>,
    e_iso: Option<i64>,
    meridiem: Option<bool>, // Some(is_pm)
    instant: Option<f64>,
    empty: bool,
    invalid: bool,
    unused_tokens: bool,
    big_hour: bool,
}

fn two_digit_year(v: i64) -> i64 {
    v + if v > 68 { 1900 } else { 2000 }
}

fn parse_fmt(input: &str, fmt: &str, strict: bool, now: &Dt) -> Result<Dt, String> {
    if !now.valid {
        return Ok(Dt::invalid());
    }
    let toks = tokenize(fmt);
    let mut s: Vec<char> = input.chars().collect();
    let total = s.len();
    let mut parsed_len = 0usize;
    let mut st = PState { empty: true, ..Default::default() };
    for tk in &toks {
        let (tok, is_fmt) = match tk {
            PTok::Fmt(t) => (t.as_str(), true),
            PTok::Lit(t) => (t.as_str(), false),
        };
        let m: Option<(usize, usize)> = if !is_fmt {
            let lc: Vec<char> = tok.chars().collect();
            if lc.is_empty() {
                None
            } else {
                (0..s.len()).find(|&p| s[p..].starts_with(&lc)).map(|p| (p, lc.len()))
            }
        } else {
            match tok {
                "M" | "D" | "H" | "h" | "k" | "m" | "s" | "d" => find_digits(&s, 1, 2),
                "MM" | "DD" | "HH" | "hh" | "kk" | "mm" | "ss" | "YY" => {
                    if strict {
                        find_digits(&s, 2, 2)
                    } else {
                        find_digits(&s, 1, 2)
                    }
                }
                "YYYY" => {
                    if strict {
                        find_digits(&s, 4, 4)
                    } else {
                        find_digits(&s, 1, 4)
                    }
                }
                "w" | "W" | "e" | "E" | "gg" | "GG" => find_digits(&s, 1, 2),
                "ww" | "WW" => {
                    if strict {
                        find_digits(&s, 2, 2)
                    } else {
                        find_digits(&s, 1, 2)
                    }
                }
                "gggg" | "GGGG" => {
                    if strict {
                        find_digits(&s, 4, 4)
                    } else {
                        find_digits(&s, 1, 4)
                    }
                }
                "DDD" => find_digits(&s, 1, 3),
                "DDDD" => find_digits(&s, 3, 3),
                "Q" => find_digits(&s, 1, 1),
                "S" | "SS" | "SSS" => {
                    if strict {
                        let n = tok.len();
                        find_digits(&s, n, n)
                    } else {
                        find_digits(&s, 1, 3)
                    }
                }
                "Do" => {
                    // \d{1,2}(th|st|nd|rd) [| \d{1,2} when lenient]
                    let mut r = None;
                    let mut p = 0;
                    while p < s.len() {
                        if s[p].is_ascii_digit() {
                            let run = s[p..].iter().take_while(|x| x.is_ascii_digit()).count().min(2);
                            let mut hit = None;
                            for l in (1..=run).rev() {
                                let suf: String = s[p + l..].iter().take(2).collect();
                                if matches!(suf.as_str(), "th" | "st" | "nd" | "rd") {
                                    hit = Some((p, l + 2));
                                    break;
                                }
                            }
                            if hit.is_none() && !strict {
                                hit = Some((p, run));
                            }
                            if hit.is_some() {
                                r = hit;
                                break;
                            }
                        }
                        p += 1;
                    }
                    r
                }
                "MMM" | "MMMM" => {
                    if strict {
                        let names: Vec<String> = datefmt::MONTHS
                            .iter()
                            .map(|n| if tok == "MMM" { n[..3].to_string() } else { n.to_string() })
                            .collect();
                        let r: Vec<&str> = names.iter().map(|x| x.as_str()).collect();
                        find_names(&s, &r)
                    } else {
                        find_word(&s)
                    }
                }
                "dd" | "ddd" | "dddd" => {
                    if strict {
                        let names: Vec<String> = (0..7)
                            .map(|i| match tok {
                                "dd" => DAYS_MIN[i].to_string(),
                                "ddd" => datefmt::DAYS[i][..3].to_string(),
                                _ => datefmt::DAYS[i].to_string(),
                            })
                            .collect();
                        let r: Vec<&str> = names.iter().map(|x| x.as_str()).collect();
                        find_names(&s, &r)
                    } else {
                        find_word(&s)
                    }
                }
                "a" | "A" => {
                    // /[ap]\.?m?\.?/i
                    (0..s.len()).find(|&p| matches!(s[p], 'a' | 'p' | 'A' | 'P')).map(|p| {
                        let mut l = 1;
                        if s.get(p + l) == Some(&'.') {
                            l += 1;
                        }
                        if matches!(s.get(p + l), Some('m' | 'M')) {
                            l += 1;
                        }
                        if s.get(p + l) == Some(&'.') {
                            l += 1;
                        }
                        (p, l)
                    })
                }
                "X" | "x" => {
                    // [+-]?\d+ (\.\d{1,3})? for X
                    let mut r = None;
                    for p in 0..s.len() {
                        let sg = usize::from(matches!(s[p], '+' | '-'));
                        let dg = s[p + sg..].iter().take_while(|x| x.is_ascii_digit()).count();
                        if dg > 0 {
                            let mut l = sg + dg;
                            if tok == "X" && s.get(p + l) == Some(&'.') {
                                let fr = s[p + l + 1..].iter().take(3).take_while(|x| x.is_ascii_digit()).count();
                                if fr > 0 {
                                    l += 1 + fr;
                                }
                            }
                            r = Some((p, l));
                            break;
                        }
                    }
                    r
                }
                other => return Err(other.to_string()),
            }
        };
        match m {
            Some((p, l)) => {
                let txt: String = s[p..p + l].iter().collect();
                s.drain(..p + l);
                parsed_len += l;
                if is_fmt {
                    st.empty = false;
                    apply_token(&mut st, tok, &txt);
                }
            }
            None => {
                if is_fmt && strict {
                    st.unused_tokens = true;
                }
            }
        }
    }
    let chars_left = total - parsed_len;
    // meridiem fix
    if let (Some(pm), Some(h)) = (st.meridiem, st.a[3]) {
        if pm && h < 12 {
            st.a[3] = Some(h + 12);
        } else if !pm && h == 12 {
            st.a[3] = Some(0);
        }
    }
    if st.a[3].is_some_and(|h| h <= 12 && h > 0) {
        st.big_hour = false;
    }
    let mut d = if let Some(x) = st.instant {
        if x.is_nan() {
            Dt::invalid()
        } else {
            Dt::from_epoch(x, now.off)
        }
    } else {
        build(&mut st, now)
    };
    if st.empty || st.invalid {
        d = Dt::invalid();
    }
    if strict && (chars_left != 0 || st.unused_tokens || st.big_hour) {
        d = Dt::invalid();
    }
    Ok(d)
}

fn apply_token(st: &mut PState, tok: &str, txt: &str) {
    let int = |t: &str| -> i64 {
        let digits: String = t.chars().take_while(|c| c.is_ascii_digit() || *c == '+' || *c == '-').collect();
        digits.parse::<i64>().unwrap_or(0)
    };
    match tok {
        "YYYY" => st.a[0] = Some(if txt.chars().count() == 2 { two_digit_year(int(txt)) } else { int(txt) }),
        "YY" => st.a[0] = Some(two_digit_year(int(txt))),
        "M" | "MM" => st.a[1] = Some(int(txt) - 1),
        "MMM" | "MMMM" => match month_index(txt) {
            Some(i) => st.a[1] = Some(i as i64),
            None => st.invalid = true,
        },
        "Q" => st.a[1] = Some((int(txt) - 1) * 3),
        "D" | "DD" | "Do" => st.a[2] = Some(int(txt)),
        "DDD" | "DDDD" => st.doy = Some(int(txt)),
        "d" => st.wd = Some(int(txt)),
        "w" | "ww" => st.w_loc = Some(int(txt)),
        "W" | "WW" => st.w_iso = Some(int(txt)),
        "gggg" => st.gy_loc = Some(int(txt)),
        "GGGG" => st.gy_iso = Some(int(txt)),
        "gg" => st.gy_loc = Some(two_digit_year(int(txt))),
        "GG" => st.gy_iso = Some(two_digit_year(int(txt))),
        "e" => st.e_loc = Some(int(txt)),
        "E" => st.e_iso = Some(int(txt)),
        "dd" | "ddd" | "dddd" => match weekday_index(txt) {
            Some(i) => st.wd = Some(i as i64),
            None => st.invalid = true,
        },
        "H" | "HH" => st.a[3] = Some(int(txt)),
        "h" | "hh" => {
            st.a[3] = Some(int(txt));
            st.big_hour = true;
        }
        "k" | "kk" => {
            let v = int(txt);
            st.a[3] = Some(if v == 24 { 0 } else { v });
        }
        "m" | "mm" => st.a[4] = Some(int(txt)),
        "s" | "ss" => st.a[5] = Some(int(txt)),
        "S" | "SS" | "SSS" => {
            // toInt(('0.' + input) * 1000)
            let v = js_to_number(&format!("0.{txt}")) * 1000.0;
            st.a[6] = Some(v.trunc() as i64);
        }
        "a" | "A" => st.meridiem = Some(txt.to_lowercase().starts_with('p')),
        "X" => st.instant = Some(parse_float(txt) * 1000.0),
        "x" => st.instant = Some(int(txt) as f64),
        _ => {}
    }
}

fn build(st: &mut PState, now: &Dt) -> Dt {
    let (ny, nm, nd, ..) = now.fields();
    let cur = [ny, nm as i64 - 1, nd as i64];
    // week-based input (moment dayOfYearFromWeekInfo): only when neither month nor date was parsed
    let mut week_based = false;
    let iso = st.w_iso.is_some() || st.gy_iso.is_some() || st.e_iso.is_some();
    let loc = st.wd.is_some() || st.w_loc.is_some() || st.gy_loc.is_some() || st.e_loc.is_some();
    if (iso || loc) && st.a[1].is_none() && st.a[2].is_none() {
        let tm = now.to_tm();
        let (dow, doy, wy, wk, wd) = if iso {
            let (_, cy) = datefmt::week_of_year(&tm, 1, 4);
            let wd = st.e_iso.unwrap_or(1);
            if !(1..=7).contains(&wd) {
                return Dt::invalid();
            }
            (1, 4, st.gy_iso.or(st.a[0]).unwrap_or(cy), st.w_iso.unwrap_or(1), wd)
        } else {
            let (cw, cy) = datefmt::week_of_year(&tm, 0, 6);
            let wd = if let Some(d) = st.wd {
                d
            } else if let Some(e) = st.e_loc {
                e
            } else {
                0
            };
            if !(0..=6).contains(&wd) {
                return Dt::invalid();
            }
            (0, 6, st.gy_loc.or(st.a[0]).unwrap_or(cy), st.w_loc.unwrap_or(cw), wd)
        };
        if wk < 1 || wk > datefmt::weeks_in_year(wy, dow, doy) {
            return Dt::invalid();
        }
        // dayOfYearFromWeeks
        let local_wd = (7 + wd - dow).rem_euclid(7);
        let d0 = 1 + 7 * (wk - 1) + local_wd + datefmt::first_week_offset(wy, dow, doy);
        let diy = |y: i64| if datefmt::leap(y) { 366 } else { 365 };
        let (ry, rd) = if d0 <= 0 {
            (wy - 1, diy(wy - 1) + d0)
        } else if d0 > diy(wy) {
            (wy + 1, d0 - diy(wy))
        } else {
            (wy, d0)
        };
        st.a[0] = Some(ry);
        st.doy = Some(rd);
        week_based = true;
    }
    if let Some(doy) = st.doy {
        let y = st.a[0].unwrap_or(ny);
        let diy = if datefmt::leap(y) { 366 } else { 365 };
        if doy > diy || doy == 0 {
            return Dt::invalid();
        }
        let (_, m, d) = civil_from_days(datefmt::days_from_civil(y, 1, 1) + doy - 1);
        st.a[1] = Some(m as i64 - 1);
        st.a[2] = Some(d as i64);
    }
    let mut i = 0;
    while i < 3 && st.a[i].is_none() {
        st.a[i] = Some(cur[i]);
        i += 1;
    }
    let v: Vec<i64> = (0..7).map(|k| st.a[k].unwrap_or(if k == 2 { 1 } else { 0 })).collect();
    let (y, mo, d, h, mi, s, ms) = (v[0], v[1], v[2], v[3], v[4], v[5], v[6]);
    // checkOverflow
    if !(0..=11).contains(&mo) {
        return Dt::invalid();
    }
    if d < 1 || d > days_in_month(y, mo as u32 + 1) as i64 {
        return Dt::invalid();
    }
    let next_day = h == 24 && mi == 0 && s == 0 && ms == 0;
    if !(0..=24).contains(&h) || (h == 24 && !next_day) {
        return Dt::invalid();
    }
    if !(0..=59).contains(&mi) || !(0..=59).contains(&s) || !(0..=999).contains(&ms) {
        return Dt::invalid();
    }
    let hh = if next_day { 0 } else { h };
    let mut r = Dt::from_parts(y, mo, d, hh * 3_600_000 + mi * 60_000 + s * 1000 + ms, now.off);
    if next_day {
        r = r.add(1.0, "d");
    }
    if let Some(w) = st.wd {
        if !week_based && r.valid && r.day() != w {
            return Dt::invalid();
        }
    }
    r
}

fn parse_iso(input: &str, now: &Dt) -> Result<Dt, String> {
    let s = input.trim();
    let err = || Err(format!("moment(\"{}\") without a format", input.chars().take(40).collect::<String>()));
    let b = s.as_bytes();
    let num = |a: usize, n: usize| -> Option<i64> {
        let t = s.get(a..a + n)?;
        if t.bytes().all(|c| c.is_ascii_digit()) {
            t.parse().ok()
        } else {
            None
        }
    };
    // ISO week dates (moment isoDates: GGGG-[W]WW-E, GGGG-[W]WW, GGGG[W]WWE, GGGG[W]WW), date only
    let wk = |p: usize| b.get(p) == Some(&b'W') && b.len() >= p + 3 && b[p + 1].is_ascii_digit() && b[p + 2].is_ascii_digit();
    if b.len() >= 4 && b[..4].iter().all(|c| c.is_ascii_digit()) {
        let f = if b.len() == 10 && b[4] == b'-' && wk(5) && b[8] == b'-' && b[9].is_ascii_digit() {
            Some("GGGG-[W]WW-E")
        } else if b.len() == 8 && b[4] == b'-' && wk(5) {
            Some("GGGG-[W]WW")
        } else if b.len() == 8 && wk(4) && b[7].is_ascii_digit() {
            Some("GGGG[W]WWE")
        } else if b.len() == 7 && wk(4) {
            Some("GGGG[W]WW")
        } else {
            None
        };
        if let Some(f) = f {
            return parse_fmt(s, f, false, now);
        }
    }
    let (y, mo, d, mut i) = if b.len() >= 10 && b[4] == b'-' && b[7] == b'-' {
        match (num(0, 4), num(5, 2), num(8, 2)) {
            (Some(y), Some(m), Some(d)) => (y, m, d, 10),
            _ => return err(),
        }
    } else if b.len() >= 8 && b[..8].iter().all(|c| c.is_ascii_digit()) && (b.len() == 8 || b[8] == b'T') {
        (num(0, 4).unwrap_or(0), num(4, 2).unwrap_or(0), num(6, 2).unwrap_or(0), 8)
    } else if b.len() == 7 && b[4] == b'-' {
        match (num(0, 4), num(5, 2)) {
            (Some(y), Some(m)) => (y, m, 1, 7),
            _ => return err(),
        }
    } else {
        return err();
    };
    let (mut h, mut mi, mut sec, mut ms) = (0i64, 0i64, 0i64, 0i64);
    let mut zone: Option<i32> = None;
    if i < b.len() && (b[i] == b'T' || b[i] == b' ') {
        i += 1;
        h = match num(i, 2) {
            Some(v) => v,
            None => return err(),
        };
        i += 2;
        if b.get(i) == Some(&b':') {
            mi = match num(i + 1, 2) {
                Some(v) => v,
                None => return err(),
            };
            i += 3;
            if b.get(i) == Some(&b':') {
                sec = match num(i + 1, 2) {
                    Some(v) => v,
                    None => return err(),
                };
                i += 3;
                if matches!(b.get(i), Some(b'.' | b',')) {
                    let k = i + 1;
                    let mut j = k;
                    while j < b.len() && b[j].is_ascii_digit() {
                        j += 1;
                    }
                    if j == k {
                        return err();
                    }
                    ms = (js_to_number(&format!("0.{}", &s[k..j])) * 1000.0).trunc() as i64;
                    i = j;
                }
            }
        }
        if i < b.len() {
            if b[i] == b'Z' && i + 1 == b.len() {
                zone = Some(0);
                i += 1;
            } else if matches!(b[i], b'+' | b'-') {
                let sg = if b[i] == b'-' { -1 } else { 1 };
                let zh = num(i + 1, 2);
                let (zm, l) = if b.get(i + 3) == Some(&b':') { (num(i + 4, 2), 6) } else { (num(i + 3, 2), 5) };
                match (zh, zm) {
                    (Some(a), Some(c)) => {
                        zone = Some(sg * (a * 60 + c) as i32);
                        i += l;
                    }
                    _ => return err(),
                }
            }
        }
    }
    if i != b.len() {
        return err();
    }
    if !(1..=12).contains(&mo)
        || d < 1
        || d > days_in_month(y, mo as u32) as i64
        || h > 24
        || mi > 59
        || sec > 59
        || (h == 24 && (mi | sec | ms) != 0)
    {
        return Ok(Dt::invalid());
    }
    let tod = h * 3_600_000 + mi * 60_000 + sec * 1000 + ms;
    let local = Dt::from_parts(y, mo - 1, d, tod, now.off);
    Ok(match zone {
        None => local,
        Some(z) => {
            // the instant given in zone z, shown in our zone
            Dt::from_epoch((local.lms - z as i64 * 60_000) as f64, now.off)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i64, mo: u32, d: u32, h: u32, mi: u32, s: u32, ms: u32) -> Dt {
        let tm = Tm { y, mo, d, h, mi, s, ms, off: 60, epoch_ms: 0 };
        Dt::from_tm(&tm)
    }
    const F: &str = "YYYY-MM-DD HH:mm:ss.SSS";

    #[test]
    fn month_end_clamping_and_order() {
        let d = at(2024, 1, 31, 10, 0, 0, 0);
        assert_eq!(d.add(1.0, "M").format(F), "2024-02-29 10:00:00.000");
        assert_eq!(at(2023, 1, 31, 0, 0, 0, 0).add(1.0, "months").format(F), "2023-02-28 00:00:00.000");
        assert_eq!(at(2024, 3, 31, 0, 0, 0, 0).subtract(1.0, "M").format(F), "2024-02-29 00:00:00.000");
        assert_eq!(at(2024, 2, 29, 0, 0, 0, 0).add(1.0, "y").format(F), "2025-02-28 00:00:00.000");
        assert_eq!(at(2024, 5, 31, 0, 0, 0, 0).add(1.0, "Q").format(F), "2024-08-31 00:00:00.000");
        // months before days (oracle: moment 2.31 via Templater): Jan 30 +1M = Feb 29, +1d = Mar 1
        let du = Duration { ms: 0.0, days: 1.0, months: 1.0 };
        assert_eq!(at(2024, 1, 30, 0, 0, 0, 0).add_duration(&du, 1.0).format("YYYY-MM-DD"), "2024-03-01");
        // fractional days are rounded (half away from zero)
        assert_eq!(at(2024, 1, 1, 0, 0, 0, 0).add(1.5, "d").format("YYYY-MM-DD"), "2024-01-03");
        assert_eq!(at(2024, 1, 3, 0, 0, 0, 0).add(-1.5, "d").format("YYYY-MM-DD"), "2024-01-01");
        // fractional hours are not
        assert_eq!(at(2024, 1, 1, 0, 0, 0, 0).add(1.5, "h").format("HH:mm"), "01:30");
        // unknown unit / "date": no-op
        assert_eq!(at(2024, 1, 1, 0, 0, 0, 0).add(3.0, "D").format("YYYY-MM-DD"), "2024-01-01");
        assert_eq!(at(2024, 1, 1, 0, 0, 0, 0).add(3.0, "fortnight").format("YYYY-MM-DD"), "2024-01-01");
        assert_eq!(at(2024, 1, 1, 0, 0, 0, 0).add(2.0, "W").format("YYYY-MM-DD"), "2024-01-15");
    }

    #[test]
    fn durations() {
        assert_eq!(Duration::parse("P-1M"), Duration { ms: 0.0, days: 0.0, months: -1.0 });
        assert_eq!(Duration::parse("P1W"), Duration { ms: 0.0, days: 7.0, months: 0.0 });
        assert_eq!(Duration::parse("-P1Y2M3DT4H5M6S").months, -14.0);
        assert_eq!(Duration::parse("-P1Y2M3DT4H5M6S").days, -3.0);
        assert_eq!(Duration::parse("PT1.5H").ms, 5_400_000.0);
        assert_eq!(Duration::parse("P1,5D").days, 1.5);
        assert_eq!(Duration::parse("5").ms, 5.0);
        assert_eq!(Duration::parse(""), Duration::default());
        assert_eq!(Duration::parse("nonsense"), Duration::default());
        assert_eq!(Duration::parse("1.02:03:04.5").days, 1.0);
        assert_eq!(Duration::parse("1.02:03:04.5").ms, 2.0 * 3_600_000.0 + 3.0 * 60_000.0 + 4_500.0);
        assert_eq!(Duration::parse("-02:00").ms, -7_200_000.0);
    }

    #[test]
    fn start_end_weekday() {
        let d = at(2026, 12, 18, 17, 22, 37, 123); // Friday
        assert_eq!(d.day(), 5);
        assert_eq!(d.start_of("week").format(F), "2026-12-13 00:00:00.000");
        assert_eq!(d.start_of("isoWeek").format(F), "2026-12-14 00:00:00.000");
        assert_eq!(d.end_of("month").format(F), "2026-12-31 23:59:59.999");
        assert_eq!(d.start_of("quarter").format(F), "2026-10-01 00:00:00.000");
        assert_eq!(d.end_of("year").format(F), "2026-12-31 23:59:59.999");
        assert_eq!(d.start_of("hour").format(F), "2026-12-18 17:00:00.000");
        assert_eq!(d.end_of("day").format(F), "2026-12-18 23:59:59.999");
        assert_eq!(d.set_day(1.0).format("YYYY-MM-DD"), "2026-12-14");
        assert_eq!(d.set_day(7.0).format("YYYY-MM-DD"), "2026-12-20");
        assert_eq!(d.set_day(-7.0).format("YYYY-MM-DD"), "2026-12-06");
        let sun = at(2026, 12, 20, 0, 0, 0, 0);
        assert_eq!(sun.set_iso_weekday(1.0).format("YYYY-MM-DD"), "2026-12-14");
        assert_eq!(d.set_iso_weekday(7.0).format("YYYY-MM-DD"), "2026-12-20");
        assert_eq!(d.get("month"), Some(11.0));
        assert_eq!(d.get("week"), Some(51.0));
        assert_eq!(d.set("month", 1.0).format("YYYY-MM-DD"), "2026-02-18");
        assert_eq!(at(2026, 1, 31, 0, 0, 0, 0).set("month", 1.0).format("YYYY-MM-DD"), "2026-02-28");
    }

    #[test]
    fn parsing() {
        let now = at(2026, 12, 18, 17, 22, 37, 0);
        let p = |s: &str, f: &str| Dt::parse(s, f, false, &now).unwrap().format(F);
        assert_eq!(p("2024-01-15", "YYYY-MM-DD"), "2024-01-15 00:00:00.000");
        assert_eq!(p("Daily 2024-01-15 notes", "YYYY-MM-DD"), "2024-01-15 00:00:00.000");
        assert_eq!(p("2024-02-30", "YYYY-MM-DD"), "Invalid date");
        assert_eq!(p("hello", "YYYY-MM-DD"), "Invalid date");
        assert_eq!(p("15.03.24", "DD.MM.YY"), "2024-03-15 00:00:00.000");
        assert_eq!(p("Monday, January 15th 2024", "dddd, MMMM Do YYYY"), "2024-01-15 00:00:00.000");
        assert_eq!(p("Tuesday, January 15th 2024", "dddd, MMMM Do YYYY"), "Invalid date");
        assert_eq!(p("3pm", "ha"), "2026-12-18 15:00:00.000");
        assert_eq!(p("12 AM", "h A"), "2026-12-18 00:00:00.000");
        assert_eq!(p("03", "MM"), "2026-03-01 00:00:00.000");
        assert_eq!(p("24", "YYYY"), "2024-01-01 00:00:00.000");
    }

    #[test]
    fn unsupported_parse_token_is_an_error() {
        let now = at(2026, 12, 18, 0, 0, 0, 0);
        assert_eq!(Dt::parse("2024-W03", "GGGG-[W]WW", false, &now).unwrap().format("YYYY-MM-DD"), "2024-01-15");
        assert_eq!(Dt::parse("AD 2024", "NNNN YYYY", false, &now), Err("NNNN".to_string()));
        assert!(Dt::parse("2024-01-15", "YYYY-MM-DD", true, &now).unwrap().is_valid());
        assert!(!Dt::parse("2024-1-15", "YYYY-MM-DD", true, &now).unwrap().is_valid());
        assert!(!Dt::parse("2024-01-15x", "YYYY-MM-DD", true, &now).unwrap().is_valid());
    }

    #[test]
    fn iso_and_epoch() {
        let now = at(2026, 12, 18, 0, 0, 0, 0);
        assert_eq!(Dt::parse_iso("2024-01-15", &now).unwrap().format(F), "2024-01-15 00:00:00.000");
        assert_eq!(Dt::parse_iso("2024-01-15T10:20", &now).unwrap().format(F), "2024-01-15 10:20:00.000");
        // 09:00Z shown at +01:00
        assert_eq!(Dt::parse_iso("2024-01-15T09:00:00Z", &now).unwrap().format(F), "2024-01-15 10:00:00.000");
        assert!(Dt::parse_iso("next tuesday", &now).is_err());
        assert_eq!(Dt::from_epoch(0.0, 60).format(F), "1970-01-01 01:00:00.000");
        assert_eq!(at(2026, 12, 18, 0, 0, 0, 0).add(1e300, "d").format(F), "Invalid date");
    }

    #[test]
    fn diff_units() {
        let a = at(2024, 3, 31, 0, 0, 0, 0);
        let b = at(2024, 1, 31, 0, 0, 0, 0);
        assert_eq!(a.diff(&b, "months", false), 2.0);
        assert_eq!(a.diff(&b, "days", false), 60.0);
        assert_eq!(b.diff(&a, "days", false), -60.0);
        assert_eq!(a.diff(&b, "weeks", false), 8.0);
    }

    #[test]
    fn js_numbers() {
        for (v, s) in [
            (1.0, "1"),
            (-0.5, "-0.5"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1e21, "1e+21"),
            (123456789012345680000.0, "123456789012345680000"),
            (1e-7, "1e-7"),
            (0.000001, "0.000001"),
            (1.5e-10, "1.5e-10"),
            (f64::NAN, "NaN"),
            (-f64::INFINITY, "-Infinity"),
            (100.0, "100"),
        ] {
            assert_eq!(js_num_to_string(v), s);
        }
        assert_eq!(js_to_number(" 12 "), 12.0);
        assert_eq!(js_to_number("0x1F"), 31.0);
        assert!(js_to_number("12px").is_nan());
        assert!(js_to_number("inf").is_nan());
        assert_eq!(js_to_number(".5"), 0.5);
        assert_eq!(js_to_number("5."), 5.0);
        assert!(js_to_number(".").is_nan());
        assert_eq!(parse_float("12px"), 12.0);
        assert_eq!(parse_float("1e3x"), 1000.0);
    }
}
