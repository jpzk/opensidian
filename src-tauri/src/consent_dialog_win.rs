// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows: the native consent dialog (consent.rs `show_dialog` on cfg(windows)). Raw user32, no
//! new crate. winaudit 04-F1 / 04-F7 hardening:
//!
//! - presentation(kind) is honoured, as on Linux (#296): a Spawn question is shown WITHOUT the
//!   keyboard (SW_SHOWNOACTIVATE, no SetForegroundWindow / SetFocus) and WITHOUT disabling the
//!   owner, so what the user is typing elsewhere stays there. The other kinds stay modal + focused.
//! - only the refusing button carries a mnemonic. IsDialogMessage clicks a push button for its
//!   bare mnemonic letter (no Alt needed), so "Allow &once" / "Al&ways" let a typed `o` / `w`
//!   answer yes. The affirmative labels have none, and a literal `&` is shown as `&`.
//! - the refusing button is the default (BS_DEFPUSHBUTTON) and has the focus, also after every
//!   re-activation: Enter, Space, Esc (IDCANCEL), the X / Alt+F4 all answer No.
//! - activation delay (Gate): Allow once / Always are disabled, and their clicks ignored, until the
//!   dialog has been the ACTIVE window for ARM_MS without interruption. Every activation restarts
//!   the delay; deactivation disarms. A click aimed at where the dialog is about to appear, or
//!   type-ahead, cannot answer yes. For the focused kinds, key input queued before the dialog
//!   was shown is dropped.
//! - the displayed text (display_text): control characters, bidi embeddings / overrides /
//!   isolates, zero-width and other invisible format characters, and the Unicode line / paragraph
//!   separators are shown as visible `\u{..}` escapes (\0 \r \t as such), so nothing can cut the
//!   UTF-16 string, fake a line, flip direction or hide text. Only our own '\n' breaks a line.
//!   A line longer than LINE_MAX characters is cut with a visible "…" and a note, and then the
//!   question can only be refused: the user approves only what they could read.
//! - the owner going away under the dialog (now possible, a Spawn dialog leaves the owner usable)
//!   ends the nested loop with No (WM_NCDESTROY, IsWindow), never a wedge.

use super::Answer;

/// how long the dialog must be the active window before Allow once / Always work (04-F7)
pub const ARM_MS: u32 = 600;

/// the most characters one displayed line may have. Longer lines are cut with a visible "…" and
/// the question can then only be refused. cmd.exe takes at most 8191 characters and CreateProcess
/// at most 32767, so a line beyond this, even with escaping, is not something a person reviews.
pub const LINE_MAX: usize = 16 * 1024;

/// shown after a cut line
pub const CUT_NOTE: &str = "characters not shown: this line is too long to review, so this question can only be refused";

/// a button label from its GTK form ("_Deny", "Allow _once"): a literal '&' is doubled (Win32
/// shows "&&" as "&"), and '_' becomes the '&' mnemonic only when `mnemonic` (the refusing button
/// alone); otherwise it is dropped and the label has no access key at all
pub fn label(gtk: &str, mnemonic: bool) -> String {
    let s = gtk.replace('&', "&&");
    if mnemonic {
        s.replacen('_', "&", 1).replace('_', "")
    } else {
        s.replace('_', "")
    }
}

/// a character that must not reach the edit control as itself
fn invisible(c: char) -> bool {
    c.is_control()
        || matches!(c as u32,
            0x00AD | 0x034F | 0x061C | 0x115F | 0x1160 | 0x17B4 | 0x17B5 | 0x180B..=0x180F
            | 0x200B..=0x200F | 0x2028..=0x202E | 0x2060..=0x206F | 0x3164 | 0xFE00..=0xFE0F
            | 0xFEFF | 0xFFA0 | 0xFFF9..=0xFFFB | 0xE0000..=0xE007F)
}

fn push_escaped(out: &mut String, c: char) {
    match c {
        '\0' => out.push_str("\\0"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        c if invisible(c) => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
        c => out.push(c),
    }
}

/// the dialog body: head, a blank line, the question text. Every line escaped (see the module
/// doc) and joined with CRLF (a multiline EDIT breaks only on CRLF). Returns the text and whether
/// a line was cut (then nothing may be allowed).
pub fn display_text(head: &str, text: &str) -> (String, bool) {
    let all = format!("{head}\n\n{}", text.replace("\r\n", "\n"));
    let mut out = String::with_capacity(all.len() + 16);
    let mut cut = false;
    for (i, line) in all.split('\n').enumerate() {
        if i > 0 {
            out.push_str("\r\n");
        }
        let mut esc = String::with_capacity(line.len());
        for c in line.chars() {
            push_escaped(&mut esc, c);
        }
        let n = esc.chars().count();
        if n > LINE_MAX {
            cut = true;
            out.extend(esc.chars().take(LINE_MAX));
            out.push_str(&format!("… [{} {CUT_NOTE}]", n - LINE_MAX));
        } else {
            out.push_str(&esc);
        }
    }
    (out, cut)
}

/// the activation-delay state of one dialog: whether an affirmative answer is accepted now
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gate {
    armed: bool,
    /// a line was cut: never armed
    locked: bool,
}

impl Gate {
    pub fn new(locked: bool) -> Self {
        Gate { armed: false, locked }
    }
    /// the dialog became active: disarmed until the delay runs out (the caller starts the timer)
    pub fn activated(&mut self) {
        self.armed = false;
    }
    /// the dialog lost activation: disarmed (the caller kills the timer)
    pub fn deactivated(&mut self) {
        self.armed = false;
    }
    /// the delay ran out while the dialog stayed active; returns whether yes is now accepted
    pub fn elapsed(&mut self) -> bool {
        self.armed = !self.locked;
        self.armed
    }
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn armed(&self) -> bool {
        self.armed
    }
    /// the answer a button press means now: None = ignored (an affirmative button before the
    /// delay ran out, or an unknown id). The refusing ids always answer No.
    pub fn answer_for(&self, id: isize) -> Option<Answer> {
        match id {
            ID_NO | ID_CANCEL => Some(Answer::No),
            ID_YES if self.armed => Some(Answer::Once),
            ID_ALWAYS if self.armed => Some(Answer::Always),
            _ => None,
        }
    }
}

const ID_CANCEL: isize = 2; // IsDialogMessage sends IDCANCEL for Esc
const ID_NO: isize = 1001;
const ID_YES: isize = 1002;
const ID_BODY: isize = 1003;
const ID_ALWAYS: isize = 1004;
const ID_NOTE: isize = 1005;
const ID_ARM_TIMER: usize = 1;

#[cfg(windows)]
pub use imp::ask;

#[cfg(windows)]
mod imp {
    use super::*;
    use std::sync::atomic::{AtomicIsize, Ordering};

    pub type Hwnd = *mut core::ffi::c_void;

    const WS_OVERLAPPED: u32 = 0x0000_0000;
    const WS_CAPTION: u32 = 0x00C0_0000;
    const WS_SYSMENU: u32 = 0x0008_0000;
    const WS_VISIBLE: u32 = 0x1000_0000;
    const WS_DISABLED: u32 = 0x0800_0000;
    const WS_POPUP: u32 = 0x8000_0000;
    const WS_CHILD: u32 = 0x4000_0000;
    const WS_TABSTOP: u32 = 0x0001_0000;
    const WS_VSCROLL: u32 = 0x0020_0000;
    const WS_BORDER: u32 = 0x0080_0000;
    const ES_MULTILINE: u32 = 0x0004;
    const ES_READONLY: u32 = 0x0800;
    const ES_AUTOVSCROLL: u32 = 0x0040;
    const BS_DEFPUSHBUTTON: u32 = 0x1;
    const SS_LEFT: u32 = 0x0;
    const WM_ACTIVATE: u32 = 0x0006;
    const WM_COMMAND: u32 = 0x0111;
    const WM_TIMER: u32 = 0x0113;
    const WM_CLOSE: u32 = 0x0010;
    const WM_NCDESTROY: u32 = 0x0082;
    const WM_SETFONT: u32 = 0x0030;
    const WM_KEYFIRST: u32 = 0x0100;
    const WM_KEYLAST: u32 = 0x0109;
    const WA_INACTIVE: usize = 0;
    const BN_CLICKED: u16 = 0;
    const SW_SHOW: i32 = 5;
    const SW_SHOWNOACTIVATE: i32 = 4;
    const PM_REMOVE: u32 = 1;

    #[repr(C)]
    struct WndClassW {
        style: u32,
        wnd_proc: Option<unsafe extern "system" fn(Hwnd, u32, usize, isize) -> isize>,
        cls_extra: i32,
        wnd_extra: i32,
        instance: *mut core::ffi::c_void,
        icon: *mut core::ffi::c_void,
        cursor: *mut core::ffi::c_void,
        background: *mut core::ffi::c_void,
        menu_name: *const u16,
        class_name: *const u16,
    }

    #[repr(C)]
    struct Msg {
        hwnd: Hwnd,
        message: u32,
        w_param: usize,
        l_param: isize,
        time: u32,
        pt_x: i32,
        pt_y: i32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassW(c: *const WndClassW) -> u16;
        fn CreateWindowExW(
            ex: u32,
            class: *const u16,
            name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            parent: Hwnd,
            menu: *mut core::ffi::c_void,
            instance: *mut core::ffi::c_void,
            param: *mut core::ffi::c_void,
        ) -> Hwnd;
        fn DestroyWindow(h: Hwnd) -> i32;
        fn IsWindow(h: Hwnd) -> i32;
        fn ShowWindow(h: Hwnd, cmd: i32) -> i32;
        fn UpdateWindow(h: Hwnd) -> i32;
        fn GetMessageW(m: *mut Msg, h: Hwnd, min: u32, max: u32) -> i32;
        fn PeekMessageW(m: *mut Msg, h: Hwnd, min: u32, max: u32, remove: u32) -> i32;
        fn TranslateMessage(m: *const Msg) -> i32;
        fn DispatchMessageW(m: *const Msg) -> isize;
        fn DefWindowProcW(h: Hwnd, msg: u32, w: usize, l: isize) -> isize;
        fn SetWindowLongPtrW(h: Hwnd, idx: i32, val: isize) -> isize;
        fn GetWindowLongPtrW(h: Hwnd, idx: i32) -> isize;
        fn EnableWindow(h: Hwnd, enable: i32) -> i32;
        fn SetFocus(h: Hwnd) -> Hwnd;
        fn SetForegroundWindow(h: Hwnd) -> i32;
        fn SetTimer(h: Hwnd, id: usize, ms: u32, f: *const core::ffi::c_void) -> usize;
        fn KillTimer(h: Hwnd, id: usize) -> i32;
        fn GetSystemMetrics(i: i32) -> i32;
        fn SendMessageW(h: Hwnd, msg: u32, w: usize, l: isize) -> isize;
        fn IsDialogMessageW(h: Hwnd, m: *mut Msg) -> i32;
        fn PostQuitMessage(code: i32);
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(n: *const u16) -> *mut core::ffi::c_void;
    }
    #[link(name = "gdi32")]
    extern "system" {
        fn GetStockObject(i: i32) -> *mut core::ffi::c_void;
    }

    const GWLP_USERDATA: i32 = -21;
    const DEFAULT_GUI_FONT: i32 = 17;
    const COLOR_WINDOW: isize = 5;
    const SM_CXSCREEN: i32 = 0;
    const SM_CYSCREEN: i32 = 1;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct State {
        answer: Answer,
        done: bool,
        gate: Gate,
        btn_no: Hwnd,
        /// Allow once and (when offered) Always: disabled until the gate is armed
        affirm: Vec<Hwnd>,
    }

    impl State {
        unsafe fn set_affirm(&self, on: bool) {
            for &b in &self.affirm {
                if !b.is_null() {
                    EnableWindow(b, on as i32);
                }
            }
        }
    }

    static CLASS_ATOM: AtomicIsize = AtomicIsize::new(0);

    /// answer (once), then destroy. The nested loop in `ask` ends on `done`; no WM_QUIT is
    /// posted here, it would outlive this loop and quit the app's own event loop.
    unsafe fn finish(hwnd: Hwnd, st: *mut State, a: Answer) -> isize {
        if !st.is_null() && !(*st).done {
            (*st).answer = a;
            (*st).done = true;
        }
        DestroyWindow(hwnd);
        0
    }

    unsafe extern "system" fn wnd_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
        let st = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
        match msg {
            WM_COMMAND => {
                let id = (w & 0xffff) as isize;
                let code = ((w >> 16) & 0xffff) as u16;
                // Esc arrives as IDCANCEL with code 0 from IsDialogMessage
                if code == BN_CLICKED {
                    if id == ID_NO || id == ID_CANCEL {
                        return finish(hwnd, st, Answer::No);
                    }
                    if st.is_null() {
                        return 0;
                    }
                    // an affirmative press before the delay ran out is ignored, not answered
                    return match (*st).gate.answer_for(id) {
                        Some(a) => finish(hwnd, st, a),
                        None => 0,
                    };
                }
            }
            WM_ACTIVATE if !st.is_null() => {
                if (w & 0xffff) == WA_INACTIVE {
                    (*st).gate.deactivated();
                    KillTimer(hwnd, ID_ARM_TIMER);
                    (*st).set_affirm(false);
                } else {
                    // every (re-)activation restarts the delay, and the focus goes back to the
                    // refusing button (DefWindowProc would put it on the window itself)
                    (*st).gate.activated();
                    (*st).set_affirm(false);
                    SetTimer(hwnd, ID_ARM_TIMER, ARM_MS, std::ptr::null());
                    if !(*st).btn_no.is_null() {
                        SetFocus((*st).btn_no);
                    }
                }
                return 0;
            }
            WM_TIMER if w == ID_ARM_TIMER => {
                KillTimer(hwnd, ID_ARM_TIMER);
                if !st.is_null() {
                    let on = (*st).gate.elapsed();
                    (*st).set_affirm(on);
                }
                return 0;
            }
            // the window's X / Alt+F4: a refusal
            WM_CLOSE => return finish(hwnd, st, Answer::No),
            // destroyed without an answer (the owner went away): a refusal, and the loop ends
            WM_NCDESTROY => {
                if !st.is_null() && !(*st).done {
                    (*st).answer = Answer::No;
                    (*st).done = true;
                }
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, w, l)
    }

    fn ensure_class(instance: *mut core::ffi::c_void) -> Vec<u16> {
        let name = wide("opensidian_consent_dialog");
        if CLASS_ATOM.load(Ordering::SeqCst) == 0 {
            let wc = WndClassW {
                style: 0,
                wnd_proc: Some(wnd_proc),
                cls_extra: 0,
                wnd_extra: 0,
                instance,
                icon: std::ptr::null_mut(),
                cursor: std::ptr::null_mut(),
                background: (COLOR_WINDOW + 1) as *mut core::ffi::c_void,
                menu_name: std::ptr::null(),
                class_name: name.as_ptr(),
            };
            let atom = unsafe { RegisterClassW(&wc) };
            if atom != 0 {
                CLASS_ATOM.store(atom as isize, Ordering::SeqCst);
            }
        }
        name
    }

    /// Blocks in a nested message loop until the user answers. `body` is display_text's output,
    /// `cut` its flag (true = only No can be answered). Labels are label()'s output: only `no`
    /// may carry a mnemonic. `no` is the default button (Enter, Esc and the X all refuse);
    /// `always` adds the third button, `note` the plain-text any-arguments note above the
    /// buttons. `modal` disables the owner; `take_focus` shows it active and focused, otherwise
    /// it is shown without activation and the owner keeps the keyboard (#296).
    #[allow(clippy::too_many_arguments)]
    pub fn ask(
        parent: Option<Hwnd>,
        title: &str,
        body: &str,
        cut: bool,
        note: Option<&str>,
        yes: &str,
        no: &str,
        always: Option<&str>,
        modal: bool,
        take_focus: bool,
    ) -> Answer {
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let class = ensure_class(instance);
            let mut state = State { answer: Answer::No, done: false, gate: Gate::new(cut), btn_no: std::ptr::null_mut(), affirm: Vec::new() };

            let sw = GetSystemMetrics(SM_CXSCREEN);
            let sh = GetSystemMetrics(SM_CYSCREEN);
            let ww = 680i32.min(sw.saturating_sub(40));
            let wh = (if note.is_some() { 560i32 } else { 480i32 }).min(sh.saturating_sub(80));
            let x = (sw - ww) / 2;
            let y = (sh - wh) / 2;

            let title_w = wide(title);
            // not WS_VISIBLE: shown below, activated or not per take_focus
            let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_POPUP;
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                title_w.as_ptr(),
                style,
                x,
                y,
                ww,
                wh,
                parent.unwrap_or(std::ptr::null_mut()),
                std::ptr::null_mut(),
                instance,
                std::ptr::null_mut(),
            );
            if hwnd.is_null() {
                return Answer::No;
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut state as *mut State as isize);

            let font = GetStockObject(DEFAULT_GUI_FONT);
            let edit_class = wide("EDIT");
            let btn_class = wide("BUTTON");
            let static_class = wide("STATIC");
            // layout (client area ~ ww-16 x wh-39): body, optional note, one button row
            let note_h = if note.is_some() { 84 } else { 0 };
            let edit_style = WS_CHILD | WS_VISIBLE | WS_VSCROLL | WS_BORDER | WS_TABSTOP | ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL;
            let body_w = wide(body);
            let edit = CreateWindowExW(
                0,
                edit_class.as_ptr(),
                body_w.as_ptr(),
                edit_style,
                12,
                12,
                ww - 40,
                wh - 100 - note_h,
                hwnd,
                ID_BODY as *mut core::ffi::c_void,
                instance,
                std::ptr::null_mut(),
            );
            if !edit.is_null() {
                SendMessageW(edit, WM_SETFONT, font as usize, 1);
            }
            if let Some(n) = note {
                let note_w = wide(n);
                let lbl = CreateWindowExW(
                    0,
                    static_class.as_ptr(),
                    note_w.as_ptr(),
                    WS_CHILD | WS_VISIBLE | SS_LEFT,
                    12,
                    wh - 100 - note_h + 20,
                    ww - 40,
                    note_h - 8,
                    hwnd,
                    ID_NOTE as *mut core::ffi::c_void,
                    instance,
                    std::ptr::null_mut(),
                );
                if !lbl.is_null() {
                    SendMessageW(lbl, WM_SETFONT, font as usize, 1);
                }
            }

            // buttons, left to right: [Always] [Allow once] [No (default)]; Always is wider (its
            // label). The affirmative ones start disabled (the activation delay arms them).
            let btn_y = wh - 70;
            let btn_style = WS_CHILD | WS_VISIBLE | WS_TABSTOP;
            let mut right = ww - 28;
            let mut place = |text: &str, id: isize, w: i32, extra: u32| -> Hwnd {
                let t = wide(text);
                let left = right - w;
                right = left - 10;
                CreateWindowExW(
                    0,
                    btn_class.as_ptr(),
                    t.as_ptr(),
                    btn_style | extra,
                    left,
                    btn_y,
                    w,
                    28,
                    hwnd,
                    id as *mut core::ffi::c_void,
                    instance,
                    std::ptr::null_mut(),
                )
            };
            let btn_no = place(no, ID_NO, 130, BS_DEFPUSHBUTTON);
            let btn_yes = place(yes, ID_YES, 130, WS_DISABLED);
            let mut affirm = vec![btn_yes];
            if let Some(a) = always {
                affirm.push(place(a, ID_ALWAYS, (a.chars().count() as i32 * 8 + 24).max(120), WS_DISABLED));
            }
            for &b in affirm.iter().chain(std::iter::once(&btn_no)) {
                if !b.is_null() {
                    SendMessageW(b, WM_SETFONT, font as usize, 1);
                }
            }
            state.btn_no = btn_no;
            state.affirm = affirm;

            if modal {
                if let Some(p) = parent {
                    EnableWindow(p, 0);
                }
            }
            if take_focus {
                ShowWindow(hwnd, SW_SHOW);
                UpdateWindow(hwnd);
                SetForegroundWindow(hwnd);
                // Enter / Esc / X answer the refusal even though the edit can take focus
                if !btn_no.is_null() {
                    SetFocus(btn_no);
                }
                // type-ahead queued before the dialog was up was meant for something else
                let mut junk = std::mem::MaybeUninit::<Msg>::zeroed();
                while PeekMessageW(junk.as_mut_ptr(), std::ptr::null_mut(), WM_KEYFIRST, WM_KEYLAST, PM_REMOVE) != 0 {}
            } else {
                // #296: shown in front of its owner (an owned popup), but the keyboard stays where
                // the user is typing; it is armed only after the user activates it
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                UpdateWindow(hwnd);
            }

            let mut msg = std::mem::MaybeUninit::<Msg>::zeroed();
            while !state.done && IsWindow(hwnd) != 0 {
                let r = GetMessageW(msg.as_mut_ptr(), std::ptr::null_mut(), 0, 0);
                if r < 0 {
                    break;
                }
                if r == 0 {
                    // a WM_QUIT for the app's own loop: put it back and refuse
                    PostQuitMessage((*msg.as_ptr()).w_param as i32);
                    break;
                }
                let m = msg.as_mut_ptr();
                if IsDialogMessageW(hwnd, m) == 0 {
                    TranslateMessage(m);
                    DispatchMessageW(m);
                }
            }
            // re-enable the owner BEFORE the dialog is gone (else the owner loses activation)
            if modal {
                if let Some(p) = parent {
                    EnableWindow(p, 1);
                }
            }
            if IsWindow(hwnd) != 0 {
                // the window still points at `state`, which dies with this frame
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                DestroyWindow(hwnd);
            }
            if state.done {
                state.answer
            } else {
                Answer::No
            }
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// 04-F1: no access key on an affirmative button (a bare typed letter clicks it via
    /// IsDialogMessage); the refusing one keeps its own
    #[test]
    fn win_affirmative_labels_have_no_mnemonic() {
        for yes in ["_Trust", "Allow _once", "_Lower protection", "_Open in browser", "_Record", "_Allow once", "_Attach", "_Allow", crate::consent::ALWAYS_LABEL] {
            let l = label(yes, false);
            assert!(!l.contains('&'), "{yes:?} -> {l:?} still has an access key");
            assert!(!l.contains('_'), "{l:?}");
        }
        assert_eq!(label("Allow _once", false), "Allow once");
        assert_eq!(label("Al_ways allow this program", false), "Always allow this program");
        assert_eq!(label("_Deny", true), "&Deny");
        assert_eq!(label("_Keep protection", true), "&Keep protection");
        // a literal '&' is shown, never an access key
        assert_eq!(label("A & B", false), "A && B");
        assert_eq!(label("_A & B", true), "&A && B");
    }

    /// 04-F7: Allow once / Always answer only after the dialog stayed active for the delay;
    /// every (re-)activation and deactivation disarms; No / Esc always answer No
    #[test]
    fn win_affirmative_buttons_need_the_activation_delay() {
        let mut g = Gate::new(false);
        assert!(!g.armed());
        assert_eq!(g.answer_for(ID_YES), None, "yes before the dialog was ever active");
        assert_eq!(g.answer_for(ID_ALWAYS), None);
        assert_eq!(g.answer_for(ID_NO), Some(Answer::No));
        assert_eq!(g.answer_for(ID_CANCEL), Some(Answer::No), "Esc");
        g.activated();
        assert_eq!(g.answer_for(ID_YES), None, "yes inside the delay");
        assert!(g.elapsed());
        assert_eq!(g.answer_for(ID_YES), Some(Answer::Once));
        assert_eq!(g.answer_for(ID_ALWAYS), Some(Answer::Always));
        assert_eq!(g.answer_for(ID_NO), Some(Answer::No));
        assert_eq!(g.answer_for(ID_BODY), None);
        assert_eq!(g.answer_for(1), None, "IDOK (Enter with no default id) answers nothing");
        g.deactivated();
        assert_eq!(g.answer_for(ID_YES), None, "yes while inactive");
        g.activated();
        assert_eq!(g.answer_for(ID_ALWAYS), None, "re-activation restarts the delay");
        assert!(ARM_MS >= 500 && ARM_MS <= 1000, "{ARM_MS}");
    }

    /// a cut line locks the question: it can only be refused
    #[test]
    fn win_a_cut_question_can_only_be_refused() {
        let mut g = Gate::new(true);
        g.activated();
        assert!(!g.elapsed());
        assert_eq!(g.answer_for(ID_YES), None);
        assert_eq!(g.answer_for(ID_ALWAYS), None);
        assert_eq!(g.answer_for(ID_NO), Some(Answer::No));
    }

    /// display_text: control, bidi and invisible characters become visible escapes; only our
    /// '\n' breaks a line (as CRLF); nothing can cut the UTF-16 string
    #[test]
    fn win_display_text_escapes_controls_bidi_and_invisibles() {
        let (t, cut) = display_text("Head", "Program: a\u{202e}gpj.exe\nx\0y\rz\u{2028}w\u{2066}\u{2069}\u{200b}\u{feff}\u{61c}\u{1b}[2J\t.");
        assert!(!cut);
        assert_eq!(t, "Head\r\n\r\nProgram: a\\u{202e}gpj.exe\r\nx\\0y\\rz\\u{2028}w\\u{2066}\\u{2069}\\u{200b}\\u{feff}\\u{61c}\\u{1b}[2J\\t.");
        for c in t.chars() {
            assert!(c == '\r' || c == '\n' || !super::invisible(c), "{c:?} reached the dialog");
        }
        // every line break is ours and CRLF; a lone \r never reaches the edit as itself
        assert_eq!(t.matches('\n').count(), t.matches("\r\n").count());
        for c in ['\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{200e}', '\u{200f}', '\u{2029}', '\u{85}'] {
            let (t, _) = display_text("h", &c.to_string());
            assert!(!t.contains(c), "{c:?} not escaped: {t:?}");
            assert!(t.contains(&format!("\\u{{{:x}}}", c as u32)), "{t:?}");
        }
        // printable non-ASCII stays as it is (paths with umlauts, CJK)
        assert_eq!(display_text("h", "C:\\Users\\Jörg\\文書").0, "h\r\n\r\nC:\\Users\\Jörg\\文書");
        // CRLF in the text is one break, not two
        assert_eq!(display_text("h", "a\r\nb").0, "h\r\n\r\na\r\nb");
    }

    /// a line over LINE_MAX is cut with a visible ellipsis + the count, and flagged
    #[test]
    fn win_display_text_cuts_long_lines_visibly() {
        let long = "x".repeat(LINE_MAX + 10);
        let (t, cut) = display_text("h", &format!("a\n{long}\nb"));
        assert!(cut);
        let line = t.split("\r\n").nth(3).unwrap();
        assert!(line.starts_with(&"x".repeat(LINE_MAX)), "head of the line kept");
        assert!(line.contains(&format!("… [10 {CUT_NOTE}]")), "{}", &line[LINE_MAX..]);
        assert!(t.ends_with("\r\nb"), "later lines still shown");
        let (_, cut) = display_text("h", &"x".repeat(LINE_MAX));
        assert!(!cut, "exactly LINE_MAX is not cut");
        // escaping counts: 4000 NULs = 8000 shown characters, not cut; 9000 = 18000, cut
        assert!(!display_text("h", &"\0".repeat(4000)).1);
        assert!(display_text("h", &"\0".repeat(9000)).1);
    }

    /// the Windows show_dialog follows presentation(): Spawn neither disables the owner nor takes
    /// the focus; only the refusing label keeps a mnemonic; the text goes through display_text
    #[test]
    fn win_show_dialog_follows_the_presentation_policy() {
        let src = include_str!("consent.rs");
        let at = src.find("#[cfg(windows)]\nfn show_dialog(").expect("windows show_dialog");
        let sd = &src[at..];
        let sd = &sd[..sd.find("\n}\n").expect("show_dialog unterminated")];
        assert!(sd.contains("let how = presentation(kind);"), "{sd}");
        assert!(sd.contains("how.modal, how.take_focus"), "{sd}");
        assert!(sd.contains("display_text(&q.head, &q.text)"), "{sd}");
        assert!(sd.contains("label(no, true)"), "{sd}");
        assert!(sd.contains("label(yes, false)"), "{sd}");
        assert!(sd.contains("label(crate::consent::ALWAYS_LABEL, false)") || sd.contains("label(ALWAYS_LABEL, false)"), "{sd}");
        assert!(!sd.contains("'&'"), "a mnemonic map outside label(): {sd}");
        let me = include_str!("consent_dialog_win.rs");
        let ask = &me[me.find("    pub fn ask(").expect("ask")..me.find("#[cfg(all(test, windows))]").expect("tests")];
        // the owner is disabled only under `modal`, foreground + focus only under `take_focus`
        let en = ask.find("EnableWindow(p, 0)").expect("modal disable");
        assert!(ask[..en].rfind("if modal {").is_some_and(|g| en - g < 160), "EnableWindow(p, 0) not under if modal");
        let fg = ask.find("SetForegroundWindow(hwnd)").expect("foreground");
        assert!(ask[..fg].rfind("if take_focus {").is_some_and(|g| fg - g < 240), "SetForegroundWindow not under take_focus");
        assert_eq!(ask.matches("SetForegroundWindow(").count(), 1);
        assert!(ask.contains("SW_SHOWNOACTIVATE"), "the unfocused path must show without activation");
        assert!(!ask.contains("WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_VISIBLE"), "a WS_VISIBLE top-level shows itself activated at create");
        assert!(ask.contains("place(no, ID_NO, 130, BS_DEFPUSHBUTTON)"), "No is the default button");
        assert!(ask.contains("place(yes, ID_YES, 130, WS_DISABLED)"), "yes starts disabled");
    }
}
