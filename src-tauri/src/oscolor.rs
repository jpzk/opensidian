// SPDX-License-Identifier: GPL-3.0-or-later
//! #643: Settings ▸ Appearance ▸ Base color scheme "Adapt to system" follows the OS LIVE.
//!
//! THE SIGNAL, per OS:
//! - Linux: the desktop's dark/light switch (GNOME "Style", KDE colour scheme, any
//!   xdg-desktop-portal backend) is published as the portal setting
//!   `org.freedesktop.appearance` / `color-scheme` (0 no preference, 1 prefer dark,
//!   2 prefer light) on the session bus, and changes arrive as
//!   `org.freedesktop.portal.Settings.SettingChanged`. The webview's prefers-color-scheme
//!   follows GTK3's `gtk-application-prefer-dark-theme` / a `*-dark` GTK theme (harness
//!   notes/theme/detect-recon.md). Whether GTK3 itself maps the portal value onto that
//!   depends on the GTK version: the box's GTK 3.24.52 does (measured: develop followed a
//!   SettingChanged in ~150 ms with nothing stored), older GTK3 releases still shipped
//!   by LTS distributions may not, and without a session bus nothing can. So the app does
//!   not depend on it:
//!   this module reads the portal once at startup (before the first window, so there
//!   is no flash), subscribes to SettingChanged, and on every value (a) mirrors it into
//!   GTK's `gtk-application-prefer-dark-theme` (the webview media query, GTK dialogs
//!   and the window decoration follow) and (b) emits `os-color-scheme` to every window
//!   (ui/main.js osScheme), so the UI does not depend on WebKit re-reading GTK.
//!   No portal / no session bus = nothing changes: the media query stays the signal.
//! - macOS (WKWebView) and Windows (WebView2): the webview's own prefers-color-scheme
//!   tracks the OS appearance and fires `change` live; nothing to do here.
//!
//! The stored MODE preference ("theme" in ~/.opensidian.json) is NOT this module's:
//! "dark"/"light" = an explicit choice the OS never overrides, "system" or absent =
//! adapt (main.rs get_theme / set_theme, ui/main.js resolveScheme).
//! gio is gtk's own re-export (gtk 0.19 -> gio 0.22, already in Cargo.lock): no new crate.

use std::sync::atomic::{AtomicU8, Ordering};

/// The OS answer as last read: 0 = unknown / no preference, 1 = dark, 2 = light.
static OS: AtomicU8 = AtomicU8::new(0);

pub const NS: &str = "org.freedesktop.appearance";
pub const KEY: &str = "color-scheme";
pub const EVENT: &str = "os-color-scheme";

/// portal color-scheme -> dark? (None = the desktop states no preference / an unknown value)
pub fn scheme_of(v: u32) -> Option<bool> {
    match v {
        1 => Some(true),
        2 => Some(false),
        _ => None,
    }
}

/// the closed set handed to the UI: "dark" | "light" | "" (no OS answer: the UI uses its media query)
pub fn scheme_str(dark: Option<bool>) -> &'static str {
    match dark {
        Some(true) => "dark",
        Some(false) => "light",
        None => "",
    }
}

fn store(dark: Option<bool>) {
    OS.store(
        match dark {
            Some(true) => 1,
            Some(false) => 2,
            None => 0,
        },
        Ordering::SeqCst,
    );
}

/// the current OS answer ("dark" | "light" | ""), for the boot script and the os_color_scheme command
pub fn current() -> &'static str {
    scheme_str(match OS.load(Ordering::SeqCst) {
        1 => Some(true),
        2 => Some(false),
        _ => None,
    })
}

/// The portal's value as a u32, whatever the nesting: ReadOne answers (v) = u, the older
/// Read answers (v) = v(u) (a variant inside the variant), SettingChanged carries (s, s, v).
#[cfg(target_os = "linux")]
pub fn unwrap_u32(v: &gtk::glib::Variant) -> Option<u32> {
    let mut v = v.clone();
    for _ in 0..4 {
        if let Some(n) = v.get::<u32>() {
            return Some(n);
        }
        if v.is_container() && v.n_children() == 1 {
            v = v.child_value(0);
        } else if let Some(inner) = v.as_variant() {
            v = inner;
        } else {
            return None;
        }
    }
    None
}

/// SettingChanged parameters (s namespace, s key, v value) -> Some(color-scheme) when it is ours
#[cfg(target_os = "linux")]
pub fn changed_value(p: &gtk::glib::Variant) -> Option<u32> {
    if p.n_children() != 3 {
        return None;
    }
    let ns = p.child_value(0).str().map(String::from)?;
    let key = p.child_value(1).str().map(String::from)?;
    if ns != NS || key != KEY {
        return None;
    }
    unwrap_u32(&p.child_value(2))
}

/// is there a session bus to ask? (no address and no $XDG_RUNTIME_DIR/bus: do not let gio
/// try X11 autolaunch at startup — a bare X session simply has no portal)
#[cfg(target_os = "linux")]
fn have_bus() -> bool {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|a| !a.is_empty()) {
        return true;
    }
    std::env::var_os("XDG_RUNTIME_DIR").is_some_and(|d| std::path::Path::new(&d).join("bus").exists())
}

#[cfg(target_os = "linux")]
thread_local! {
    /// GTK's own prefer-dark value before we touched it: "no preference" from the desktop
    /// gives it back instead of forcing light
    static GTK_ORIG: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// mirror the OS answer into GTK (main thread only)
#[cfg(target_os = "linux")]
fn apply_gtk(dark: Option<bool>) {
    use gtk::glib::prelude::ObjectExt;
    let Some(s) = gtk::Settings::default() else { return };
    const P: &str = "gtk-application-prefer-dark-theme";
    let orig = GTK_ORIG.with(|o| {
        if o.get().is_none() {
            o.set(Some(s.property::<bool>(P)));
        }
        o.get().unwrap_or(false)
    });
    let want = dark.unwrap_or(orig);
    if s.property::<bool>(P) != want {
        s.set_property(P, want);
    }
}

/// setup(), on the GTK main thread, BEFORE the first window: read the portal once (bounded),
/// then follow SettingChanged for the life of the app.
#[cfg(target_os = "linux")]
pub fn init(app: &tauri::AppHandle) {
    use gtk::gio;
    use gtk::glib::prelude::ToVariant;
    if !have_bus() {
        eprintln!("[oscolor] no session bus: the webview media query is the only system signal");
        return;
    }
    let conn = match gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[oscolor] session bus: {e}");
            return;
        }
    };
    // subscribe FIRST, so a change racing the read is not lost. No sender filter: the
    // portal's unique name is not known before it starts (it is D-Bus activated), and a
    // session-bus peer that fakes the signal can only flip light/dark of an app that is
    // set to adapt — the same power it already has over every GTK setting of the session.
    let h = app.clone();
    let sub = conn.subscribe_to_signal(
        None,
        Some("org.freedesktop.portal.Settings"),
        Some("SettingChanged"),
        Some("/org/freedesktop/portal/desktop"),
        None,
        gio::DBusSignalFlags::NONE,
        move |s| {
            if let Some(v) = changed_value(s.parameters) {
                set(&h, scheme_of(v), "changed");
            }
        },
    );
    std::mem::forget(sub); // app-lifetime subscription (it keeps the connection)
    let args = (NS, KEY).to_variant();
    let r = conn.call_sync(
        Some("org.freedesktop.portal.Desktop"),
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Settings",
        "Read",
        Some(&args),
        None,
        gio::DBusCallFlags::NO_AUTO_START,
        300,
        None::<&gio::Cancellable>,
    );
    match r {
        Ok(v) => match unwrap_u32(&v) {
            Some(n) => set(app, scheme_of(n), "startup"),
            None => eprintln!("[oscolor] portal answered a non-u32 color-scheme: {}", v.type_()),
        },
        Err(e) => eprintln!("[oscolor] no portal color-scheme at startup ({e}); following its SettingChanged only"),
    }
    // the portal may be D-Bus activated after us: ask again once it shows up, without blocking boot
    let h2 = app.clone();
    let _ = gio::bus_watch_name_on_connection(
        &conn,
        "org.freedesktop.portal.Desktop",
        gio::BusNameWatcherFlags::NONE,
        move |c, _, _| {
            let h3 = h2.clone();
            c.call(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.Settings",
                "Read",
                Some(&(NS, KEY).to_variant()),
                None,
                gio::DBusCallFlags::NO_AUTO_START,
                1000,
                None::<&gio::Cancellable>,
                move |r| {
                    if let Ok(v) = r {
                        if let Some(n) = unwrap_u32(&v) {
                            set(&h3, scheme_of(n), "appeared");
                        }
                    }
                },
            );
        },
        |_, _| {},
    );
}

#[cfg(not(target_os = "linux"))]
pub fn init(_app: &tauri::AppHandle) {}

#[cfg(target_os = "linux")]
fn set(app: &tauri::AppHandle, dark: Option<bool>, why: &str) {
    use tauri::Emitter;
    let prev = current();
    store(dark);
    apply_gtk(dark);
    let now = current();
    eprintln!("[oscolor] {why}: color-scheme -> {}", if now.is_empty() { "none" } else { now });
    if prev != now || why == "startup" {
        let _ = app.emit(EVENT, now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_values_map_to_the_closed_set() {
        assert_eq!(scheme_of(0), None);
        assert_eq!(scheme_of(1), Some(true));
        assert_eq!(scheme_of(2), Some(false));
        assert_eq!(scheme_of(3), None, "an unknown future value is no preference, not a mode");
        assert_eq!(scheme_of(u32::MAX), None);
        assert_eq!(scheme_str(Some(true)), "dark");
        assert_eq!(scheme_str(Some(false)), "light");
        assert_eq!(scheme_str(None), "");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn portal_variants_unwrap_at_any_nesting() {
        use gtk::glib::prelude::ToVariant;
        use gtk::glib::Variant;
        let plain = 1u32.to_variant();
        assert_eq!(unwrap_u32(&plain), Some(1));
        // ReadOne: (v) with u inside
        let one = Variant::tuple_from_iter([Variant::from_variant(&2u32.to_variant())]);
        assert_eq!(unwrap_u32(&one), Some(2));
        // legacy Read: (v) with v(u) inside
        let two = Variant::tuple_from_iter([Variant::from_variant(&Variant::from_variant(&1u32.to_variant()))]);
        assert_eq!(unwrap_u32(&two), Some(1));
        assert_eq!(unwrap_u32(&"dark".to_variant()), None, "a string is not a color-scheme");
        assert_eq!(unwrap_u32(&Variant::tuple_from_iter([1i32.to_variant()])), None, "i32 is not the portal's u32");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn setting_changed_filters_namespace_and_key() {
        use gtk::glib::prelude::ToVariant;
        use gtk::glib::Variant;
        let sig = |ns: &str, k: &str, v: u32| Variant::tuple_from_iter([ns.to_variant(), k.to_variant(), Variant::from_variant(&v.to_variant())]);
        assert_eq!(changed_value(&sig(NS, KEY, 1)), Some(1));
        assert_eq!(changed_value(&sig(NS, KEY, 2)), Some(2));
        assert_eq!(changed_value(&sig(NS, KEY, 0)), Some(0));
        assert_eq!(changed_value(&sig(NS, "accent-color", 1)), None);
        assert_eq!(changed_value(&sig("org.gnome.desktop.interface", KEY, 1)), None);
        assert_eq!(changed_value(&Variant::tuple_from_iter([NS.to_variant(), KEY.to_variant()])), None);
    }

    #[test]
    fn current_tracks_the_last_store() {
        store(Some(true));
        assert_eq!(current(), "dark");
        store(Some(false));
        assert_eq!(current(), "light");
        store(None);
        assert_eq!(current(), "");
    }
}
