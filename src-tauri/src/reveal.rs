//! #281 (startup reveal): a window that boots into a vault is created HIDDEN and
//! shown ONCE, when the UI has the restored layout, the vault theme + snippets,
//! the file tree and the restored tabs in (main.js enterVault -> `boot_reveal`).
//! Before this the window was mapped at the config default size and the user
//! watched it fill in part by part (resize, sidebar, tree, ribbon, tabs, editor).
//!
//! Fail open: the UI may never report (a script throws, the webview stalls). A
//! backend timer shows the window anyway once the boot has made NO progress for
//! [`FALLBACK`] — every boot step reports progress (`boot_progress` from main.js,
//! the page load from the backend), so a boot that stopped is shown within
//! FALLBACK of its last step, never blank forever. A boot that is still moving
//! (a slow machine, a loaded box) keeps its one reveal instead of being mapped
//! half-built at a fixed wall-clock deadline (#376/#281 T2: a 3 s deadline on a
//! loaded box mapped every boot mid-way: median 5 visible steps vs stock 3).
//! [`CAP`] bounds the hidden time of even a steadily progressing boot.
//! Community plugins load AFTER the reveal, so a hung plugin cannot delay it.
//! Whichever comes first wins; the other is a no-op.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// the longest the window stays hidden after the boot's LAST progress step if the
/// UI never reports ready (a stalled or thrown boot)
pub const FALLBACK: Duration = Duration::from_millis(3000);
/// the longest the window stays hidden at all, progress or not
pub const CAP: Duration = Duration::from_millis(10000);

/// why the window was shown
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// the UI called `boot_reveal` (layout + theme + tree + tabs are in)
    Ready,
    /// no boot progress for [`FALLBACK`] (or [`CAP`] passed) first: shown anyway,
    /// whatever state the UI is in
    Timeout,
}

/// one reveal per process. `armed` = the window really was created hidden
/// (a vault boot); unarmed (the picker, a switch-started window that has its own
/// path) every `take` is a no-op. `beat` = the last boot progress, in ms after
/// the fallback timer started (0 = none yet).
pub struct Gate {
    armed: AtomicBool,
    shown: AtomicBool,
    beat: AtomicU64,
    epoch: std::sync::OnceLock<Instant>,
}

impl Gate {
    pub const fn new() -> Self {
        Gate { armed: AtomicBool::new(false), shown: AtomicBool::new(false), beat: AtomicU64::new(0), epoch: std::sync::OnceLock::new() }
    }
    pub fn arm(&self) {
        self.armed.store(true, Ordering::SeqCst);
    }
    pub fn armed(&self) -> bool {
        self.armed.load(Ordering::SeqCst)
    }
    /// true for exactly ONE caller of an armed gate: that caller shows the window
    pub fn take(&self) -> bool {
        self.armed() && !self.shown.swap(true, Ordering::SeqCst)
    }
    pub fn shown(&self) -> bool {
        self.shown.load(Ordering::SeqCst)
    }
    fn since(&self) -> Duration {
        self.epoch.get_or_init(Instant::now).elapsed()
    }
    /// the boot moved one step on (a page load, a main.js boot stage): the fail-open
    /// window restarts from now. A no-op once shown.
    pub fn progress(&self) {
        if !self.shown() {
            let ms = self.since().as_millis() as u64;
            self.beat.fetch_max(ms.max(1), Ordering::SeqCst);
        }
    }
    /// the last progress step (or the timer start when there was none)
    fn last(&self) -> Duration {
        Duration::from_millis(self.beat.load(Ordering::SeqCst))
    }
}

/// the UI said ready: show now (once)
pub fn ready(g: &Gate, show: impl FnOnce(Why)) -> bool {
    if g.take() {
        show(Why::Ready);
        true
    } else {
        false
    }
}

/// how long the fail-open timer still waits at `now` (time since it started), or
/// None = fire: no progress for `stall`, or `cap` passed
fn wait_left(now: Duration, last: Duration, stall: Duration, cap: Duration) -> Option<Duration> {
    let due = (last + stall).min(cap);
    if now >= due { None } else { Some(due - now) }
}

/// start the fail-open timer: once the boot made no progress for `stall` (or after
/// [`CAP`]), if nobody has shown the window, show it
pub fn arm_fallback(g: &'static Gate, stall: Duration, show: impl FnOnce(Why) + Send + 'static) {
    arm_fallback_cap(g, stall, CAP, show)
}

fn arm_fallback_cap(g: &'static Gate, stall: Duration, cap: Duration, show: impl FnOnce(Why) + Send + 'static) {
    g.since(); // the epoch = now
    std::thread::spawn(move || {
        while let Some(d) = wait_left(g.since(), g.last(), stall, cap) {
            if g.shown() {
                return;
            }
            std::thread::sleep(d.min(Duration::from_millis(250)));
        }
        if g.take() {
            show(Why::Timeout);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Mutex;
    use std::time::Instant;

    fn leak() -> &'static Gate {
        let g: &'static Gate = Box::leak(Box::new(Gate::new()));
        g.arm();
        g
    }

    /// the hung plugin: the UI never reports ready (its boot awaits a plugin's
    /// onload that never settles). The window is still shown, by the timer,
    /// within the bound — never blank forever.
    #[test]
    fn hung_plugin_cannot_keep_window_blank() {
        let g = leak();
        let got: &'static Mutex<Option<(Why, Instant)>> = Box::leak(Box::new(Mutex::new(None)));
        let t0 = Instant::now();
        arm_fallback(g, Duration::from_millis(60), move |w| *got.lock().unwrap() = Some((w, Instant::now())));
        // the UI side: nothing ever calls ready()
        let deadline = t0 + Duration::from_secs(5);
        while got.lock().unwrap().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let (why, at) = got.lock().unwrap().expect("window never shown: a hung plugin kept it blank");
        assert_eq!(why, Why::Timeout);
        assert!(at - t0 >= Duration::from_millis(60), "shown before the bound");
        assert!(g.shown());
    }

    /// the normal path: ready first -> shown once (Ready); the timer firing later shows nothing
    #[test]
    fn ready_wins_and_timer_is_noop() {
        let g = leak();
        let n: &'static AtomicUsize = Box::leak(Box::new(AtomicUsize::new(0)));
        arm_fallback(g, Duration::from_millis(40), move |w| {
            assert_eq!(w, Why::Timeout);
            n.fetch_add(100, Ordering::SeqCst);
        });
        assert!(ready(g, |w| {
            assert_eq!(w, Why::Ready);
            n.fetch_add(1, Ordering::SeqCst);
        }));
        assert!(!ready(g, |_| { n.fetch_add(1, Ordering::SeqCst); }), "second ready showed again");
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(n.load(Ordering::SeqCst), 1, "shown more than once");
    }

    /// an unarmed gate (picker boot, switch-started window): nothing to reveal
    #[test]
    fn unarmed_gate_never_shows() {
        let g = Gate::new();
        assert!(!ready(&g, |_| panic!("showed an unarmed window")));
        assert!(!g.shown());
    }

    /// the production bound itself is finite and short (the user-visible worst case)
    #[test]
    fn fallback_is_bounded() {
        assert!(FALLBACK > Duration::ZERO && FALLBACK <= Duration::from_secs(5), "{FALLBACK:?}");
    }

    /// the cap is finite, short, and never below the stall window
    #[test]
    fn cap_is_bounded() {
        assert!(CAP >= FALLBACK && CAP <= Duration::from_secs(15), "{CAP:?}");
    }

    /// the pure deadline: stall after the last step, never past the cap
    #[test]
    fn wait_left_is_stall_after_last_step_capped() {
        let ms = Duration::from_millis;
        assert_eq!(wait_left(ms(0), ms(0), ms(3000), ms(10000)), Some(ms(3000)));
        assert_eq!(wait_left(ms(2999), ms(0), ms(3000), ms(10000)), Some(ms(1)));
        assert_eq!(wait_left(ms(3000), ms(0), ms(3000), ms(10000)), None, "no progress: fires at the stall bound");
        assert_eq!(wait_left(ms(4000), ms(2500), ms(3000), ms(10000)), Some(ms(1500)), "a step restarts the window");
        assert_eq!(wait_left(ms(5500), ms(2500), ms(3000), ms(10000)), None);
        assert_eq!(wait_left(ms(9000), ms(8900), ms(3000), ms(10000)), Some(ms(1000)), "the cap wins over a late step");
        assert_eq!(wait_left(ms(10000), ms(9999), ms(3000), ms(10000)), None);
    }

    /// a slow boot that keeps moving is NOT mapped half-built at the stall bound: progress
    /// steps closer together than the bound hold the window hidden until the UI says ready
    #[test]
    fn progressing_boot_keeps_its_one_reveal() {
        let g = leak();
        let got: &'static Mutex<Vec<Why>> = Box::leak(Box::new(Mutex::new(Vec::new())));
        // steps every 50 ms against a 1 s stall bound: a CI runner may oversleep a step by up
        // to ~900 ms before this could fire (macOS runners oversleep 40 ms sleeps past 120 ms)
        let t0 = Instant::now();
        arm_fallback_cap(g, Duration::from_millis(1000), Duration::from_secs(30), move |w| got.lock().unwrap().push(w));
        while t0.elapsed() < Duration::from_millis(2500) {
            std::thread::sleep(Duration::from_millis(50));
            g.progress();
        }
        // 2.5 s in, well past the 1 s bound, still hidden: the boot kept moving
        assert!(!g.shown(), "a progressing boot was mapped at the stall bound");
        assert!(ready(g, |w| got.lock().unwrap().push(w)));
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(*got.lock().unwrap(), vec![Why::Ready], "not exactly one Ready reveal");
    }

    /// a boot that stops after some steps (a throw, a stalled webview) is still shown, by the
    /// timer, one stall bound after its LAST step - never blank forever
    #[test]
    fn stalled_boot_is_shown_after_its_last_step() {
        let g = leak();
        let got: &'static Mutex<Option<(Why, Instant)>> = Box::leak(Box::new(Mutex::new(None)));
        // the step comes right after the arm (no sleep in between: a runner oversleeping a
        // pre-step sleep past the bound made the timer fire before the step), bound 400 ms
        arm_fallback_cap(g, Duration::from_millis(400), Duration::from_secs(30), move |w| *got.lock().unwrap() = Some((w, Instant::now())));
        g.progress();
        let t_last = Instant::now();
        assert!(got.lock().unwrap().is_none(), "shown before the step");
        let deadline = t_last + Duration::from_secs(8);
        while got.lock().unwrap().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let (why, at) = got.lock().unwrap().expect("a stalled boot kept the window blank");
        assert_eq!(why, Why::Timeout);
        // the step is stored in whole ms after the epoch: due may sit <= 1 ms before t_last + bound
        assert!(at - t_last >= Duration::from_millis(390), "shown before the stall bound after the last step");
        assert!(at - t_last < Duration::from_secs(4), "shown far too late after the stall (cap is 30 s)");
    }

    /// even a boot that never stops reporting progress (and never reports ready) is shown at the cap
    #[test]
    fn endless_progress_is_capped() {
        let g = leak();
        let got: &'static Mutex<Option<(Why, Instant)>> = Box::leak(Box::new(Mutex::new(None)));
        let t0 = Instant::now();
        // steps every 20 ms against a 1 s stall bound (oversleep margin ~980 ms), cap 1.5 s
        arm_fallback_cap(g, Duration::from_millis(1000), Duration::from_millis(1500), move |w| *got.lock().unwrap() = Some((w, Instant::now())));
        while got.lock().unwrap().is_none() && t0.elapsed() < Duration::from_secs(8) {
            g.progress();
            std::thread::sleep(Duration::from_millis(20));
        }
        let (why, at) = got.lock().unwrap().expect("endless progress kept the window blank");
        assert_eq!(why, Why::Timeout);
        assert!(at - t0 >= Duration::from_millis(1500) && at - t0 < Duration::from_secs(5), "{:?}", at - t0);
    }
}
