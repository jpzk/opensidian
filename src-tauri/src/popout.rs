// SPDX-License-Identifier: GPL-3.0-or-later
//! #763 pop-out windows, phase 1 (prototype, OFF unless OPENSIDIAN_POPOUT=1).
//!
//! A pop-out is a second OS window whose page is an empty `about:blank` document made by the app
//! page's own `window.open`. It shares the app page's JS context: there is ONE editor model, ONE
//! save queue and ONE writer per note, and ui/popout.js only hosts a pane's DOM in the other
//! document. Nothing is loaded into it and it gets no IPC of its own.
//!
//! The rules here (pure, unit-tested):
//!   * a window opens only against a fresh one-shot grant, for exactly `about:blank`, up to MAX;
//!   * without the switch no new-window handler is installed at all: every request is denied by the
//!     webview layer, exactly as before;
//!   * a pop-out never navigates and every command it sends is refused (`refuses_ipc`).
//!
//! Limit, stated: plugin code runs in the app page and can reach the same commands the UI can, so a
//! plugin can open a pop-out too. What it gets is an empty same-page window: no URL, no new origin.
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// the switch: read once per process, off by default
pub const ENV: &str = "OPENSIDIAN_POPOUT";
const PREFIX: &str = "popout-";
/// pop-outs open at the same time
pub const MAX: usize = 8;
/// a grant is for the `window.open` that follows it at once
const FRESH: Duration = Duration::from_secs(5);
/// a closing pop-out waits this long for the UI to flush and take its panes down
pub const GRACE: Duration = Duration::from_secs(5);
/// to the app page: this pop-out was asked to close (payload: its label)
pub const CLOSE_EVENT: &str = "popout-close";

fn on_value(v: Option<&str>) -> bool {
    v == Some("1")
}

pub fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| on_value(std::env::var(ENV).ok().as_deref()))
}

pub fn is_popout(label: &str) -> bool {
    label.starts_with(PREFIX)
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

/// the grant: at most one waits, and the first request takes it, whatever the answer is
#[derive(Default)]
pub struct Gate {
    grant: Option<Instant>,
    seq: u32,
}

impl Gate {
    pub const fn new() -> Self {
        Gate { grant: None, seq: 0 }
    }
    /// -> the label the next window will get
    pub fn arm(&mut self, on: bool, from: &str, open: usize, now: Instant) -> Result<String, String> {
        if !on {
            return Err("pop-out windows are off".into());
        }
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
    fn off_unless_the_switch_says_one() {
        assert!(on_value(Some("1")));
        for v in [None, Some(""), Some("0"), Some("true"), Some("11")] {
            assert!(!on_value(v), "{v:?}");
        }
        assert!(Gate::new().arm(false, "main", 0, Instant::now()).is_err());
    }

    #[test]
    fn a_grant_opens_one_blank_window() {
        let (mut g, t) = (Gate::new(), Instant::now());
        assert_eq!(g.take("about:blank", 0, t), Err("no grant"));
        let l = g.arm(true, "main", 0, t).unwrap();
        assert_eq!(g.take("about:blank", 0, t).as_deref(), Ok(l.as_str()));
        assert!(is_popout(&l) && refuses_ipc(&l));
        assert_eq!(g.take("about:blank", 1, t), Err("no grant"), "used twice");
        assert_ne!(g.arm(true, "main", 1, t).unwrap(), l, "a label is never reused");
    }

    #[test]
    fn a_grant_is_spent_by_a_refused_request() {
        let t = Instant::now();
        for url in ["https://example.org/", "about:blank#x", "javascript:1", "file:///etc/passwd", "tauri://localhost/", "data:text/html,x", ""] {
            let mut g = Gate::new();
            g.arm(true, "main", 0, t).unwrap();
            assert_eq!(g.take(url, 0, t), Err("not about:blank"), "{url}");
            assert_eq!(g.take("about:blank", 0, t), Err("no grant"), "{url} left the grant standing");
        }
        let mut g = Gate::new();
        g.arm(true, "main", 0, t).unwrap();
        assert!(g.take("about:blank", 0, t + FRESH + Duration::from_millis(1)).is_err(), "stale");
    }

    #[test]
    fn only_the_app_window_asks_and_only_up_to_max() {
        let (mut g, t) = (Gate::new(), Instant::now());
        for from in ["popout-1", "main-rec", "rec-main", ""] {
            assert!(g.arm(true, from, 0, t).is_err(), "{from}");
        }
        assert!(g.arm(true, "main", MAX, t).is_err());
        g.arm(true, "main", MAX - 1, t).unwrap();
        assert!(g.take("about:blank", MAX, t).is_err());
        assert!(!is_popout("main") && !refuses_ipc("main"));
    }
}
