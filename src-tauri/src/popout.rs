// SPDX-License-Identifier: GPL-3.0-or-later
//! #763 pop-out windows.
//!
//! A pop-out is a second OS window whose page is an empty `about:blank` document made by the app
//! page's own `window.open`. It shares the app page's JS context: there is ONE editor model, ONE
//! save queue and ONE writer per note, and ui/popout.js only hosts a pane's DOM in the other
//! document. Nothing is loaded into it and it gets no IPC of its own.
//!
//! The rules here (pure, unit-tested):
//!   * a window opens only against a fresh one-shot grant, for exactly `about:blank`, up to MAX;
//!   * a pop-out never navigates and every command it sends is refused (`refuses_ipc`).
//!
//! Limit, stated: plugin code runs in the app page and can reach the same commands the UI can, so a
//! plugin can open a pop-out too. What it gets is an empty same-page window: no URL, no new origin.
use std::sync::Mutex;
use std::time::{Duration, Instant};

const PREFIX: &str = "popout-";
/// pop-outs open at the same time
pub const MAX: usize = 8;
/// a grant is for the `window.open` that follows it at once
const FRESH: Duration = Duration::from_secs(5);
/// a closing pop-out waits this long for the UI to flush and take its panes down
pub const GRACE: Duration = Duration::from_secs(5);
/// to the app page: this pop-out was asked to close (payload: its label)
pub const CLOSE_EVENT: &str = "popout-close";

pub fn is_popout(label: &str) -> bool {
    label.starts_with(PREFIX)
}

/// may window `label` take the keyboard? Only the app window and pop-outs, and only while one of our own
/// windows has it (`ours`): the app never pulls the keyboard out of another program.
pub fn may_front(label: &str, ours: bool) -> bool {
    ours && (label == "main" || is_popout(label))
}

/// a webview that may call no command at all
pub fn refuses_ipc(label: &str) -> bool {
    is_popout(label)
}

/// the app's command handler behind the one rule for a pop-out: it may call nothing. Tauri's ACL
/// already stops core commands there (capabilities name "main" only), but app commands have no ACL
/// manifest, so this is the check that holds for them.
pub fn guard<R: tauri::Runtime>(h: impl Fn(tauri::ipc::Invoke<R>) -> bool + Send + Sync + 'static) -> impl Fn(tauri::ipc::Invoke<R>) -> bool + Send + Sync + 'static {
    move |i| {
        if refuses_ipc(i.message.webview_ref().label()) {
            eprintln!("[popout] refused a command from {}", i.message.webview_ref().label());
            i.resolver.reject("not allowed");
            return true;
        }
        h(i)
    }
}

/// where a pop-out opens, in logical px (stock: a moved tab 680x760, a dragged one 600x600 at the drop)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub w: f64,
    pub h: f64,
    pub at: Option<(f64, f64)>,
}

pub const MIN: (f64, f64) = (300.0, 200.0);
const DEFAULT: (f64, f64) = (600.0, 600.0);
const LARGEST: f64 = 16384.0;

impl Place {
    /// The numbers come from the page (a workspace.json, a plugin): anything that is not a usable number
    /// is dropped, a size is clamped, half a position is none.
    pub fn new(w: Option<f64>, h: Option<f64>, x: Option<f64>, y: Option<f64>) -> Self {
        let size = |v: Option<f64>, min: f64, def: f64| v.filter(|v| v.is_finite()).map_or(def, |v| v.round().clamp(min, LARGEST));
        let pos = |v: Option<f64>| v.filter(|v| v.is_finite() && v.abs() <= LARGEST * 4.0).map(f64::round);
        Place { w: size(w, MIN.0, DEFAULT.0), h: size(h, MIN.1, DEFAULT.1), at: pos(x).zip(pos(y)) }
    }
    /// The position, unless the window's top strip (what the user drags it by) would be on no screen: a
    /// monitor that is gone must not take the window with it. `screens` = x, y, w, h in logical px.
    pub fn visible_at(&self, screens: &[(f64, f64, f64, f64)]) -> Option<(f64, f64)> {
        let (x, y) = self.at?;
        const GRIP: f64 = 60.0;
        let seen = |&(sx, sy, sw, sh): &(f64, f64, f64, f64)| x + self.w - GRIP >= sx && x + GRIP <= sx + sw && y >= sy && y + 32.0 <= sy + sh;
        screens.iter().any(seen).then_some((x, y))
    }
}

/// the grant: at most one waits, and the first request takes it, whatever the answer is
#[derive(Default)]
pub struct Gate {
    grant: Option<Instant>,
    /// of the window the last arm() asked for
    pub place: Option<Place>,
    seq: u32,
}

impl Gate {
    pub const fn new() -> Self {
        Gate { grant: None, place: None, seq: 0 }
    }
    /// -> the label the next window will get
    pub fn arm(&mut self, from: &str, open: usize, now: Instant) -> Result<String, String> {
        if from != "main" {
            return Err("not the app window".into());
        }
        if open >= MAX {
            return Err(format!("{MAX} windows are open already"));
        }
        self.grant = Some(now);
        self.seq += 1;
        Ok(format!("{PREFIX}{}", self.seq))
    }
    /// a page asked for a new window: -> its label, or why not
    pub fn take(&mut self, url: &str, open: usize, now: Instant) -> Result<String, &'static str> {
        let t = self.grant.take().ok_or("no grant")?;
        if now.saturating_duration_since(t) > FRESH {
            return Err("the grant is too old");
        }
        if url != "about:blank" {
            return Err("not about:blank");
        }
        if open >= MAX {
            return Err("too many windows");
        }
        Ok(format!("{PREFIX}{}", self.seq))
    }
}

pub static GATE: Mutex<Gate> = Mutex::new(Gate::new());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keyboard_moves_only_between_our_own_windows() {
        assert!(may_front("main", true) && may_front("popout-1", true));
        assert!(!may_front("main", false) && !may_front("popout-1", false), "taken from another program");
        assert!(!may_front("consent", true) && !may_front("", true), "a window that is neither the app's nor a pop-out");
    }

    /// popout_front was called by the page for a day before it existed, and the error was swallowed
    #[test]
    fn every_popout_command_the_page_calls_is_registered() {
        let (js, rs) = (include_str!("../../ui/popout.js"), include_str!("main.rs"));
        let list = &rs[rs.find("popout_arm, ").expect("the command list")..];
        let list = &list[..list.find('\n').unwrap()];
        let mut n = 0;
        for s in js.split("inv(\"popout_").skip(1) {
            let name = format!("popout_{}", &s[..s.find('"').unwrap()]);
            assert!(list.contains(&format!("{name},")), "ui/popout.js calls {name}, main.rs does not register it");
            n += 1;
        }
        assert!(n >= 4, "found only {n} calls: did the page's way to call change?");
    }

    #[test]
    fn a_grant_opens_one_blank_window() {
        let (mut g, t) = (Gate::new(), Instant::now());
        assert_eq!(g.take("about:blank", 0, t), Err("no grant"));
        let l = g.arm("main", 0, t).unwrap();
        assert_eq!(g.take("about:blank", 0, t).as_deref(), Ok(l.as_str()));
        assert!(is_popout(&l) && refuses_ipc(&l));
        assert_eq!(g.take("about:blank", 1, t), Err("no grant"), "used twice");
        assert_ne!(g.arm("main", 1, t).unwrap(), l, "a label is never reused");
    }

    #[test]
    fn a_grant_is_spent_by_a_refused_request() {
        let t = Instant::now();
        for url in ["https://example.org/", "about:blank#x", "javascript:1", "file:///etc/passwd", "tauri://localhost/", "data:text/html,x", ""] {
            let mut g = Gate::new();
            g.arm("main", 0, t).unwrap();
            assert_eq!(g.take(url, 0, t), Err("not about:blank"), "{url}");
            assert_eq!(g.take("about:blank", 0, t), Err("no grant"), "{url} left the grant standing");
        }
        let mut g = Gate::new();
        g.arm("main", 0, t).unwrap();
        assert!(g.take("about:blank", 0, t + FRESH + Duration::from_millis(1)).is_err(), "stale");
    }

    #[test]
    fn a_place_is_usable_whatever_the_page_sent() {
        let d = Place::new(None, None, None, None);
        assert_eq!(d, Place { w: 600.0, h: 600.0, at: None });
        assert_eq!(Place::new(Some(f64::NAN), Some(f64::INFINITY), Some(f64::NAN), Some(1.0)), d);
        assert_eq!(Place::new(Some(1.0), Some(-5.0), None, None), Place { w: 300.0, h: 200.0, at: None });
        assert_eq!(Place::new(Some(1e9), Some(700.4), Some(10.0), None), Place { w: LARGEST, h: 700.0, at: None }, "half a position is none");
        assert_eq!(Place::new(Some(680.0), Some(760.0), Some(-40.0), Some(20.0)).at, Some((-40.0, 20.0)));
    }

    #[test]
    fn a_window_never_opens_off_every_screen() {
        let two = [(0.0, 0.0, 1920.0, 1080.0), (1920.0, 0.0, 1280.0, 1024.0)];
        let at = |x: f64, y: f64, s: &[(f64, f64, f64, f64)]| Place { w: 600.0, h: 600.0, at: Some((x, y)) }.visible_at(s);
        assert_eq!(at(2000.0, 50.0, &two), Some((2000.0, 50.0)));
        assert_eq!(at(2000.0, 50.0, &two[..1]), None, "the second screen is gone");
        assert_eq!(at(-300.0, 50.0, &two), Some((-300.0, 50.0)), "partly out stays");
        assert_eq!(at(-580.0, 50.0, &two), None, "nothing left to grab");
        assert_eq!(at(100.0, -200.0, &two), None, "its top strip is above the screen");
        assert_eq!(at(100.0, 1075.0, &two), None);
        assert_eq!(at(100.0, 100.0, &[]), None);
    }

    #[test]
    fn only_the_app_window_asks_and_only_up_to_max() {
        let (mut g, t) = (Gate::new(), Instant::now());
        for from in ["popout-1", "main-rec", "rec-main", ""] {
            assert!(g.arm(from, 0, t).is_err(), "{from}");
        }
        assert!(g.arm("main", MAX, t).is_err());
        g.arm("main", MAX - 1, t).unwrap();
        assert!(g.take("about:blank", MAX, t).is_err());
        assert!(!is_popout("main") && !refuses_ipc("main"));
    }
}
