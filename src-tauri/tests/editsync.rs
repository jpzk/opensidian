// SPDX-License-Identifier: GPL-3.0-or-later
//! goal 098 file history, area "editor": the REAL `EdSync.diff` / `EdSync.merge3` / `EdSync.apply`
//! out of ui/editsync.js, run in JavaScriptCore (webkit2gtk's own engine, as tests/listtoggle.rs).
//!
//! merge3 is what keeps unsaved typing when a Restore (or an external write, or a save from the
//! other split pane) lands under a dirty editor: FR-CONC-06 (same pane: typing merged on top of
//! the restored version) and FR-CONC-07 DEVIATE-SAFER (the other pane's typing is never dropped).
//! apply is the "one undo step per restore" seam (FR-CONC-03 / FR-CONC-08): ONE minimal change,
//! isolated in history, never a fresh editor state.
#![cfg(target_os = "linux")]

#[path = "support/i18n_en.rs"]
mod i18n_en;

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn ctx() -> javascriptcore::Context {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let src = std::fs::read_to_string(root.join("ui/editsync.js")).unwrap();
    let ctx = javascriptcore::Context::new();
    i18n_en::load(&ctx);
    // CM6 stand-ins: apply() only needs isolateHistory / userEvent annotations and a view to dispatch on
    ctx.evaluate("var CMc = { isolateHistory: { of: v => ({ iso: v }) } }; \
                  var CMs = { Transaction: { userEvent: { of: v => ({ ev: v }) } } };");
    ctx.evaluate(&src);
    if let Some(e) = ctx.exception() { panic!("editsync.js did not load: {}", e.to_str()); }
    for f in ["diff", "merge3", "apply", "follow"] {
        assert_eq!(ctx.evaluate(&format!("typeof EdSync.{f}")).unwrap().to_str().as_str(), "function", "EdSync.{f} missing");
    }
    ctx
}

fn js(c: &javascriptcore::Context, code: &str) -> String {
    let v = c.evaluate(code).unwrap().to_str().to_string();
    if let Some(e) = c.exception() { panic!("{code}: {}", e.to_str()); }
    v
}

/// merge3(base, mine, theirs) -> "<text>|<conflict>" (newlines as \n literally kept)
fn merge(c: &javascriptcore::Context, base: &str, mine: &str, theirs: &str) -> (String, bool) {
    let code = format!("(function(){{var r=EdSync.merge3({base:?},{mine:?},{theirs:?});return JSON.stringify([r.text,r.conflict])}})()");
    let out = js(c, &code);
    let v: (String, bool) = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{out}: {e}"));
    v
}

#[test]
fn diff_is_one_minimal_hunk() {
    let c = ctx();
    assert_eq!(js(&c, "String(EdSync.diff('abc','abc'))"), "null");
    assert_eq!(js(&c, "JSON.stringify(EdSync.diff('# R\\n\\nbase\\n a1 b1','# R\\n\\nbase\\n a1'))"), r#"{"from":13,"to":16,"insert":""}"#);
    assert_eq!(js(&c, "JSON.stringify(EdSync.diff('ab','aXb'))"), r#"{"from":1,"to":1,"insert":"X"}"#);
    assert_eq!(js(&c, "JSON.stringify(EdSync.diff('','x'))"), r#"{"from":0,"to":0,"insert":"x"}"#);
}

#[test]
fn merge3_gate_scenarios() {
    let c = ctx();
    // FR-CONC-06: saved "# U\n\nbase\n s1", unsaved " UNSAVED" typed, Restore of the oldest row "# U\n\nbase\n"
    assert_eq!(merge(&c, "# U\n\nbase\n s1", "# U\n\nbase\n s1 UNSAVED", "# U\n\nbase\n"), ("# U\n\nbase\n UNSAVED".into(), false));
    // FR-CONC-07: the OTHER pane's unsaved " UNSAVED2" survives the same Restore
    assert_eq!(merge(&c, "# W\n\nbase\n s1", "# W\n\nbase\n s1 UNSAVED2", "# W\n\nbase\n"), ("# W\n\nbase\n UNSAVED2".into(), false));
    // R11.3: an external append on top of the base is folded in after the typed text (old buf + tail rule)
    assert_eq!(merge(&c, "a\nb\n", "a\nb\nTYPED", "a\nb\nEXT"), ("a\nb\nTYPEDEXT".into(), false));
    assert_eq!(merge(&c, "a\nb\n", "aX\nb\n", "a\nb\nEXT"), ("aX\nb\nEXT".into(), false));
}

#[test]
fn merge3_trivial_sides() {
    let c = ctx();
    assert_eq!(merge(&c, "base", "base", "theirs"), ("theirs".into(), false));   // clean editor: take disk
    assert_eq!(merge(&c, "base", "mine", "base"), ("mine".into(), false));       // disk unchanged (own save echo)
    assert_eq!(merge(&c, "base", "same", "same"), ("same".into(), false));
}

#[test]
fn merge3_disjoint_and_conflicting() {
    let c = ctx();
    assert_eq!(merge(&c, "ab", "abX", "Yab"), ("YabX".into(), false));
    assert_eq!(merge(&c, "ab\ncd", "AB\ncd", "ab\nCD"), ("AB\nCD".into(), false));
    assert_eq!(merge(&c, "ab", "abX", "abY"), ("abXY".into(), false));            // same point: mine first
    assert_eq!(merge(&c, "abc", "aXc", "aYc"), ("aXc".into(), true));             // overlap: the buffer is kept whole
    assert_eq!(merge(&c, "abcdef", "abQdef", "aef"), ("abQdef".into(), true));    // typed inside a deleted range
}

#[test]
fn merge3_never_drops_typed_text() {
    let c = ctx();
    let bases = ["", "x", "# T\n\nbase\n", "one\ntwo\nthree\n", "ab"];
    let mut bad = vec![];
    for b in bases {
        for (mi, ti) in [(0usize, 0usize), (0, 1), (1, 0), (b.len(), 0), (0, b.len()), (b.len(), b.len())] {
            let (mi, ti) = (mi.min(b.len()), ti.min(b.len()));
            let mine = format!("{}TYPED{}", &b[..mi], &b[mi..]);
            for theirs in [String::new(), format!("{}EXT{}", &b[..ti], &b[ti..]), b.replace("base", "RESTORED"), "totally new".to_string()] {
                let (out, _) = merge(&c, b, &mine, &theirs);
                if !out.contains("TYPED") { bad.push(format!("base={b:?} mine={mine:?} theirs={theirs:?} -> {out:?}")); }
            }
        }
    }
    assert!(bad.is_empty(), "typed text dropped:\n{}", bad.join("\n"));
}

#[test]
fn apply_is_one_isolated_change() {
    let c = ctx();
    let out = js(&c, r##"(function(){
        var doc = "# R\n\nbase\n a1 b1", log = [];
        var cm = { state: { doc: { toString: () => doc },
                            update: spec => spec },
                   dispatch: tr => { log.push(tr); var ch = tr.changes; doc = doc.slice(0, ch.from) + ch.insert + doc.slice(ch.to); } };
        var a = EdSync.apply(cm, "# R\n\nbase\n a1");
        var b = EdSync.apply(cm, "# R\n\nbase\n a1");
        return JSON.stringify({ a: a, b: b, n: log.length, doc: doc, changes: log[0].changes, ann: log[0].annotations });
    })()"##);
    assert_eq!(out, r##"{"a":true,"b":false,"n":1,"doc":"# R\n\nbase\n a1","changes":{"from":13,"to":16,"insert":""},"ann":[{"iso":"full"},{"ev":"os.sync"}]}"##);
}

/// FR-CONC-19 (DEVIATE-SAFER): which `![[x]]` links of the reading view become a note embed, and the
/// note they resolve to (exact, case-insensitive, then basename; unresolved / heading / non-.md keep the link)
#[test]
fn embed_name_resolution() {
    let c = ctx();
    js(&c, "var notesCache = ['Meta', 'sub/Deep', 'other/Deep2', 'a/Deep2x']; \
            var wikiTarget = a => a.dataset.note.replace(/\\.md$/, ''); \
            var L = (note, o) => ({ dataset: { note, anchor: (o && o.an) || '' }, classList: { contains: k => !!(o && o.un) && k === 'wiki-unresolved' } }); 0");
    assert_eq!(js(&c, "EdSync.embedName(L('Meta'))"), "Meta");
    assert_eq!(js(&c, "EdSync.embedName(L('Meta.md'))"), "Meta");
    assert_eq!(js(&c, "EdSync.embedName(L('meta'))"), "Meta");
    assert_eq!(js(&c, "EdSync.embedName(L('Deep'))"), "sub/Deep");
    assert_eq!(js(&c, "String(EdSync.embedName(L('Meta', {an: 'Head'})))"), "null");
    assert_eq!(js(&c, "String(EdSync.embedName(L('Nope', {un: true})))"), "null");
    assert_eq!(js(&c, "String(EdSync.embedName(L('Board.canvas')))"), "null");
    assert_eq!(js(&c, "String(EdSync.embedName(L('Gone')))"), "null");
}

#[test]
fn follow_clears_stale_on_a_view_that_already_holds_the_disk_bytes() {
    // FR-CONC-08: a watcher echo / markStale re-flags a background view stale after it followed a
    // Restore; follow must clear it (a re-read on activation would wipe the undo step of the Restore).
    let c = ctx();
    let out = js(&c, r##"(function(){
        var mk = function(s){ return { loaded: true, cm: { state: { doc: { toString: function(){ return s; } } } } }; };
        var bg = { name: "Bbg.md", base: "# B\n\nbase\n", stale: true, view: mk("# B\n\nbase\n") };
        var fgv = mk("# X\n\nx\n"), fgt = { name: "Xfg.md", base: "# X\n\nx\n", stale: false, view: fgv };
        var H = { tabs: [bg, fgt], active: 1, view: fgv };
        groups = function(){ return [H]; };
        EdSync.follow("Bbg.md", "# B\n\nbase\n", null);
        return JSON.stringify([bg.stale, fgt.stale, bg.base]);
    })()"##);
    assert_eq!(out, r##"[false,false,"# B\n\nbase\n"]"##);
}

#[test]
fn follow_treats_a_crlf_note_as_clean_and_never_saves_it_back_as_lf() {
    // FR-TYPES-06: Restore of a CRLF version writes its raw bytes. An open editor of that note holds it as LF
    // (CM6): it must follow as LF WITHOUT counting as dirty, so nothing re-saves the note (the old compare of
    // the LF buffer against the CRLF base merged and wrote "# C\n\nline\nmore\n\n" over the restored bytes).
    let c = ctx();
    let out = js(&c, r##"(function(){
        var saves = [], st = 0; clearTimeout = function(){};   // JSC has no timers
        saveNote = function(n, t){ saves.push([n, t]); return Promise.resolve(true); };
        updateStatus = function(){ st++; };
        var mk = function(s){ var d = s, v = { loaded: true, cm: { state: { doc: { toString: function(){ return d; } }, update: function(x){ return x; } },
            dispatch: function(tr){ var ch = tr.changes; d = d.slice(0, ch.from) + ch.insert + d.slice(ch.to); } } }; v.doc = function(){ return d; }; return v; };
        var disk0 = "# C\r\n\r\nline\r\nmore\r\n", snap = "# C\r\n\r\nline\r\n";
        var av = mk("# C\n\nline\nmore\n"), at = { name: "Crlf.md", base: disk0, view: av };
        var bv = mk("# C\n\nline\nmore\n"), bt = { name: "Crlf.md", base: disk0, stale: true, view: bv };
        var H1 = { tabs: [at], active: 0, view: av, saveT: 7 }, H2 = { tabs: [bt, { name: "x.md", view: null }], active: 1, view: null };
        groups = function(){ return [H1, H2]; };
        EdSync.follow("Crlf.md", snap, null);
        return JSON.stringify({ a: av.doc(), b: bv.doc(), saves: saves.length, abase: at.base, bstale: bt.stale, saveT: H1.saveT, st: st,
                                clean: EdSync.lf(snap) === av.doc() });
    })()"##);
    assert_eq!(out, r##"{"a":"# C\n\nline\n","b":"# C\n\nline\n","saves":0,"abase":"# C\n\nline\n","bstale":false,"saveT":null,"st":1,"clean":true}"##);
}

/// #672: a fresh state is drawn from its top. A note that gets one (a save that first merges what is new on disk) keeps the
/// line that is on top, also when text was put in above it; a note at its top stays at the top.
#[test]
fn a_fresh_state_keeps_the_scroll_position() {
    let c = ctx();
    let out = js(&c, r##"(function(){
        globalThis.Ed = {};
        const mkDoc = t => ({ toString: () => t, line: n => { let p = 0; for (let i = 1; i < n; i++) p = t.indexOf("\n", p) + 1; return { from: p }; } });
        CMs.EditorState = { create: s => ({ doc: mkDoc(s.doc), selection: s.selection }) };
        // 20 px a line, the scroller's top edge at line `top`; setState drops to 0, as CM6 does
        const run = (old, now, top) => {
            const cm = { st: top * 20 - (top ? 5 : 0), measured: 0, state: { doc: mkDoc(old), selection: { map: () => "sel" }, changes: () => 0 },
                setState(s) { cm.state = s; cm.st = 0; }, measure() { cm.measured++; },
                dispatch(tr) { cm.st = cm.state.doc.toString().slice(0, tr.effects.pos).split("\n").length * 20 - 20 - tr.effects.ym; } };
            Ed.scOff = () => 0; Ed.snapFx = (_, pos, ym) => ({ pos, ym });
            Ed.snapOf = () => cm.st <= 0 ? { l: 0, c: 0, top: true } : { l: top, c: top * 20 - cm.st };
            const d = EdSync.diff(old, now); EdSync.keepPlace(cm, d, () => cm.setState(CMs.EditorState.create({ doc: now })));
            return [cm.st, cm.measured].join("/");
        };
        const t = "a\nb\nc\nd\ne\nf";
        return [run(t, t + "\nappended", 4), run(t, "new\nnew\n" + t, 4), run(t, "b\nc\nd\ne\nf", 4), run(t, t + "\nappended", 0)].join(" ");
    })()"##);
    assert_eq!(out, "75/1 115/1 55/1 0/0");
}

/// #672: a note that another process writes changes in the editor it is open in; it does not get a new state. A new state
/// forgets every measured height, and a scroll bar thumb held down at that moment went dead or stood for another place.
/// What R17.8 wants of the new state holds: the undo history is empty, for the write and for what was typed before it.
/// Real CM6 states, no page.
#[test]
fn an_external_write_is_a_change_with_an_empty_history() {
    let c = ctx();
    let cm6 = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui/vendor/codemirror/cm6.js");
    js(&c, "var window = globalThis; 0");
    js(&c, &format!("{};0", std::fs::read_to_string(cm6).unwrap()));
    let out = js(&c, r##"(function(){
        const S = window.__osModules["@codemirror/state"], C = window.__osModules["@codemirror/commands"];
        CMs = S; CMc = C; let folds = [], put = [], fresh = 0;
        globalThis.Ed = { HIST: new S.Compartment(), histExt: () => C.history(), snapOf: () => ({ l: 0, c: 0, top: true }),
            hfLines: () => folds, hfIO: { put: (n, f) => put.push(n + ":" + f) }, hfRestore: () => put.push("again") };
        const run = (now, f) => {
            const v = { name: "A.md", _ext: [Ed.HIST.of(Ed.histExt())], _Ld: 1 }, log = [];
            const cm = v.cm = { state: S.EditorState.create({ doc: "a\nb\nc", extensions: v._ext }), setState(s) { cm.state = s; fresh++; }, measure() {},
                dispatch(t) { const tr = t.state ? t : cm.state.update(t); cm.state = tr.state; if (tr.docChanged) { log.push(tr.annotation(S.Transaction.userEvent)); if (f && tr.annotation(S.Transaction.userEvent) === "os.sync") folds = f; } } };
            cm.dispatch({ changes: { from: 5, insert: "typed" }, selection: { anchor: 10 }, userEvent: "input.type" });
            C.undo(cm); C.redo(cm); cm.dispatch({ changes: { from: 0, insert: "x" }, userEvent: "input.type" }); C.undo(cm); cm.dispatch({ selection: { anchor: 10 } });
            const was = [C.undoDepth(cm.state), C.redoDepth(cm.state)]; log.length = 0;
            const r = EdSync.fresh(v, now), a = [C.undoDepth(cm.state), C.redoDepth(cm.state)], at = cm.state.selection.main.head;
            C.undo(cm); const kept = cm.state.doc.toString() === now.replace(/\r\n/g, "\n");
            cm.dispatch({ changes: { from: 0, insert: "y" }, userEvent: "input.type" }); const d1 = C.undoDepth(cm.state); C.undo(cm);
            return JSON.stringify([r, was, a, at, kept, d1, cm.state.doc.toString() === now.replace(/\r\n/g, "\n"), v._Ld, log[0]]);
        };
        const out = [run("new\r\na\nb\nctyped"), run("a\nb\nctyped")];
        folds = [2]; run("q\nz", []); folds = [2]; run("q\nz", [1]);   // every fold lost = the same lines again; one left = nothing
        return out.join(" ") + " fresh=" + fresh + " " + put.join(",");
    })()"##);
    assert_eq!(out, r##"[true,[1,1],[0,0],14,true,1,true,null,"os.sync"] [false,[1,1],[1,1],10,false,1,false,1,"undo"] fresh=0 A.md:2,again"##);
}

/// A selection with foreign text coming in above AND below it lies whole in the replaced part. CM6 maps it inside out
/// (from > to) over all of that part, and the next key typed replaced the whole note. It becomes a caret; a selection
/// that is not inside the part moves with its text.
#[test]
fn a_selection_inside_the_replaced_part_becomes_a_caret() {
    let c = ctx();
    let cm6 = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui/vendor/codemirror/cm6.js");
    js(&c, "var window = globalThis; 0");
    js(&c, &format!("{};0", std::fs::read_to_string(cm6).unwrap()));
    let out = js(&c, r##"(function(){
        const S = window.__osModules["@codemirror/state"], C = window.__osModules["@codemirror/commands"];
        CMs = S; CMc = C;
        globalThis.Ed = { HIST: new S.Compartment(), histExt: () => C.history(), snapOf: () => null, hfLines: () => [] };
        const run = (how, now) => {
            const v = { name: "A.md" }, cm = v.cm = { dispatch(t) { cm.state = (t.state ? t : cm.state.update(t)).state; }, setState(s) { cm.state = s; }, measure() {} };
            v._ext = [Ed.HIST.of(Ed.histExt())];
            cm.state = S.EditorState.create({ doc: "one\ntwo\nthree\nfour\nfive\n", selection: { anchor: 9, head: 15 }, extensions: v._ext });
            how === "fresh" ? EdSync.fresh(v, now) : EdSync.apply(cm, now);
            const m = cm.state.selection.main, at = m.from + "-" + m.to;
            cm.dispatch(cm.state.replaceSelection("X"));
            return at + " " + JSON.stringify(cm.state.doc.toString());
        };
        const both = "a\nb\none\ntwo\nthree\nfour\nfive\nsix\n", above = "a\nb\none\ntwo\nthree\nfour\nfive\n";
        return ["fresh", "apply"].map(h => run(h, both) + " " + run(h, above)).join(" | ");
    })()"##);
    let one = r##"0-0 "Xa\nb\none\ntwo\nthree\nfour\nfive\nsix\n" 13-19 "a\nb\none\ntwo\ntXour\nfive\n""##;
    assert_eq!(out, format!("{one} | {one}"));
}

/// #672: what Settings and plugins put into an open editor (cursor style, Vim, folds, plugin extensions: one compartment each)
/// is still in it after another process wrote the note, in the value of NOW and not in the one the editor was opened with.
/// EdSync.fresh has no list of these compartments any more: it must not make a new state.
#[test]
fn a_foreign_write_keeps_what_the_settings_put_in() {
    let c = ctx();
    let cm6 = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui/vendor/codemirror/cm6.js");
    js(&c, "var window = globalThis; 0");
    js(&c, &format!("{};0", std::fs::read_to_string(cm6).unwrap()));
    let out = js(&c, r##"(function(){
        const S = window.__osModules["@codemirror/state"], C = window.__osModules["@codemirror/commands"];
        CMs = S; CMc = C; let fresh = 0;
        globalThis.Ed = { HIST: new S.Compartment(), histExt: () => C.history(), snapOf: () => null, hfLines: () => [] };
        const F = S.Facet.define(), cs = ["caret", "vim", "fold", "plugin"].map(n => [n, new S.Compartment()]);
        const v = { name: "A.md", _ext: [Ed.HIST.of(Ed.histExt()), ...cs.map(([n, c]) => c.of(F.of(n + " at the start")))] };
        const cm = v.cm = { state: S.EditorState.create({ doc: "a\nb", extensions: v._ext }), setState(s) { cm.state = s; fresh++; }, measure() {},
            dispatch(t) { cm.state = (t.state ? t : cm.state.update(t)).state; } };
        for (const [n, c] of cs) cm.dispatch({ effects: c.reconfigure(F.of(n + " now")) });
        EdSync.fresh(v, "a\nnew\nb");
        return cm.state.doc.toString().replace(/\n/g, "/") + " " + cm.state.facet(F).join(",") + " fresh=" + fresh;
    })()"##);
    assert_eq!(out, "a/new/b caret now,vim now,fold now,plugin now fresh=0");
}
