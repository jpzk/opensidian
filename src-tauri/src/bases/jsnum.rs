// SPDX-License-Identifier: GPL-3.0-or-later
/* bases/jsnum.rs — ECMAScript Number::toString(10) for f64 (shortest
   round-trip digits, exponent form outside [1e-7, 1e21)), so number cells read
   exactly like the reference app (BASES-FMT-18: 0.30000000000000004, 1e+21). */

/// Shortest round-trip decimal digits and the decimal exponent `n` such that
/// value = 0.d1d2d3... × 10^n (ECMAScript's k/n). `x` must be finite and > 0.
fn digits(x: f64) -> (String, i32) {
    // Rust's LowerExp prints the shortest round-trip representation: d.ddde±x
    let s = format!("{:e}", x);
    let (mant, exp) = s.split_once('e').unwrap_or((&s, "0"));
    let e: i32 = exp.parse().unwrap_or(0);
    let d: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let d = d.trim_end_matches('0').to_string();
    let d = if d.is_empty() { "0".to_string() } else { d };
    (d, e + 1)
}

pub fn fmt_num(x: f64) -> String {
    if x.is_nan() { return "NaN".into(); }
    if x == 0.0 { return "0".into(); }
    if x.is_infinite() { return if x > 0.0 { "Infinity".into() } else { "-Infinity".into() }; }
    let neg = x < 0.0;
    let (d, n) = digits(x.abs());
    let k = d.len() as i32;
    let mut out = String::new();
    if neg { out.push('-'); }
    if k <= n && n <= 21 {
        out.push_str(&d);
        for _ in 0..(n - k) { out.push('0'); }
    } else if 0 < n && n <= 21 {
        out.push_str(&d[..n as usize]);
        out.push('.');
        out.push_str(&d[n as usize..]);
    } else if -6 < n && n <= 0 {
        out.push_str("0.");
        for _ in 0..(-n) { out.push('0'); }
        out.push_str(&d);
    } else {
        out.push_str(&d[..1]);
        if k > 1 { out.push('.'); out.push_str(&d[1..]); }
        out.push('e');
        let e = n - 1;
        out.push(if e >= 0 { '+' } else { '-' });
        out.push_str(&e.abs().to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::fmt_num;
    #[test]
    fn bases_jsnum_table() {
        for (x, s) in [
            (0.1 + 0.2, "0.30000000000000004"), (1e21, "1e+21"), (1e20, "100000000000000000000"),
            (123.0, "123"), (-0.5, "-0.5"), (1e-7, "1e-7"), (1.5e-6, "0.0000015"), (0.0, "0"), (-0.0, "0"),
            (9007199254740993.0, "9007199254740992"), (2.5, "2.5"), (1000.0, "1000"), (1.2345e25, "1.2345e+25"),
            (f64::NAN, "NaN"), (f64::INFINITY, "Infinity"), (3.14159, "3.14159"), (-7.0, "-7"),
        ] {
            assert_eq!(fmt_num(x), s, "{x}");
        }
    }
}
