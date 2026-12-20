// SPDX-License-Identifier: GPL-3.0-or-later
/* bases/collate.rs — text collation and the cross-type total order
   (BASES-SEM-3, 4, 12; SPEC §4.2 collate).

   Text: NFD, combining marks stripped, case-folded, digit runs compared as
   numbers ("9" < "10"); ties broken by lower case before upper case, then by
   the raw UTF-16 sequence, so the order is total and deterministic.
   Values: number < date < text < bool < list < other, null last. */

use std::cmp::Ordering;

use jiff::tz::TimeZone;

use super::expr::value::{str_view, Value};

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    /// digit run: (length without leading zeros, digits without leading zeros)
    Num(usize, String),
    Text(String),
}

fn is_mark(c: char) -> bool {
    matches!(c as u32, 0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F)
}

/// primary key: folded text split into digit / non-digit runs
fn key(s: &str) -> Vec<Part> {
    let nfd = icu_normalizer::DecomposingNormalizerBorrowed::new_nfd().normalize(s);
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut digits = false;
    let flush = |cur: &mut String, digits: bool, out: &mut Vec<Part>| {
        if cur.is_empty() { return; }
        if digits {
            let t = cur.trim_start_matches('0');
            out.push(Part::Num(t.len(), t.to_string()));
        } else {
            out.push(Part::Text(std::mem::take(cur)));
        }
        cur.clear();
    };
    for c in nfd.chars() {
        if is_mark(c) { continue; }
        let d = c.is_ascii_digit();
        if d != digits { flush(&mut cur, digits, &mut out); digits = d; }
        if d { cur.push(c); } else { cur.extend(c.to_lowercase()); }
    }
    flush(&mut cur, digits, &mut out);
    out
}

/// lower case sorts before upper case on otherwise equal text
fn case_tiebreak(a: &str, b: &str) -> Ordering {
    for (x, y) in a.chars().zip(b.chars()) {
        if x != y {
            let (xl, yl) = (x.is_lowercase(), y.is_lowercase());
            if xl != yl { return if xl { Ordering::Less } else { Ordering::Greater }; }
        }
    }
    Ordering::Equal
}

/// natural, accent- and case-insensitive text order (total)
pub fn cmp_text(a: &str, b: &str) -> Ordering {
    key(a).cmp(&key(b))
        .then_with(|| case_tiebreak(a, b))
        .then_with(|| a.encode_utf16().cmp(b.encode_utf16()))
}

fn rank(v: &Value) -> u8 {
    match v {
        Value::Num(_) => 0,
        Value::Date { .. } => 1,
        Value::Str(_) | Value::Link(_) | Value::Tag(_) | Value::File(_) | Value::Url(_) => 2,
        Value::Bool(_) => 3,
        Value::List(_) => 4,
        Value::Null => 6,
        _ => 5,
    }
}

fn cmp_f64(x: f64, y: f64) -> Ordering {
    // NaN after every number, deterministic
    x.partial_cmp(&y).unwrap_or_else(|| x.is_nan().cmp(&y.is_nan()))
}

/// the documented total order over values (ascending)
pub fn cmp_values(tz: &TimeZone, a: &Value, b: &Value) -> Ordering {
    let (ra, rb) = (rank(a), rank(b));
    if ra != rb { return ra.cmp(&rb); }
    match (a, b) {
        (Value::Num(x), Value::Num(y)) => cmp_f64(*x, *y),
        (Value::Date { ms: x, .. }, Value::Date { ms: y, .. }) => cmp_f64(*x, *y),
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        (Value::List(x), Value::List(y)) => {
            for (p, q) in x.iter().zip(y.iter()) {
                let o = cmp_values(tz, p, q);
                if o != Ordering::Equal { return o; }
            }
            x.len().cmp(&y.len())
        }
        (Value::Null, Value::Null) => Ordering::Equal,
        (Value::Dur(x), Value::Dur(y)) => cmp_f64(x.total_ms(), y.total_ms()),
        _ => cmp_text(&str_view(tz, a), &str_view(tz, b)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bases::expr::value::{list, s};

    #[test]
    fn bases_collate_text() {
        let mut v = vec!["b", "a10", "B", "a9", "é", "e", "A", "a"];
        v.sort_by(|a, b| cmp_text(a, b));
        assert_eq!(v, ["a", "A", "a9", "a10", "b", "B", "e", "é"]);
        assert_eq!(cmp_text("x007", "x7"), Ordering::Less); // leading zeros tie → raw order
        assert_eq!(cmp_text("", "a"), Ordering::Less);
    }

    #[test]
    fn bases_collate_values() {
        let tz = TimeZone::UTC;
        let mut v = vec![s("b"), Value::Bool(true), s("a"), Value::Num(10.0), list(vec![]), Value::Null, Value::Num(9.0), s("A")];
        v.sort_by(|a, b| cmp_values(&tz, a, b));
        assert_eq!(v, vec![Value::Num(9.0), Value::Num(10.0), s("a"), s("A"), s("b"), Value::Bool(true), list(vec![]), Value::Null]);
        assert_eq!(cmp_values(&tz, &Value::Num(f64::NAN), &Value::Num(1.0)), Ordering::Greater);
    }
}
