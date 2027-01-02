// SPDX-License-Identifier: GPL-3.0-or-later
//! The time in `created`: local wall-clock time without a zone, as Obsidian
//! writes a date property. An agent comments without the window, so it cannot be
//! asked from there.

/// `2026-12-30T09:02:00`, now.
pub fn local_now() -> String {
    let [y, mo, d, h, mi, s] = parts();
    // 60 is a leap second
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{:02}", s.min(59))
}

#[cfg(unix)]
fn parts() -> [i32; 6] {
    // SAFETY: `time` takes a null pointer; `tm` is plain data for which all zeros
    // is valid; `localtime_r` writes only to the `tm` given and keeps no pointer.
    let tm = unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return [1970, 1, 1, 0, 0, 0];
        }
        tm
    };
    [tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec]
}

#[cfg(windows)]
fn parts() -> [i32; 6] {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    // SAFETY: SYSTEMTIME is plain data; GetLocalTime only fills the struct given.
    let t = unsafe {
        let mut t: SYSTEMTIME = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        t
    };
    [t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond].map(i32::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comments_clock_shape() {
        let s = local_now();
        assert_eq!(s.len(), 19, "{s}");
        for (i, b) in s.bytes().enumerate() {
            let want = match i {
                4 | 7 => Some(b'-'),
                10 => Some(b'T'),
                13 | 16 => Some(b':'),
                _ => None,
            };
            assert!(want.map_or(b.is_ascii_digit(), |w| w == b), "{s}");
        }
        assert!(s.as_str() > "2026-01-01T00:00:00", "{s}");
    }
}
