// SPDX-License-Identifier: GPL-3.0-or-later
//! #672 / #697: a CM6 redraw inside its measure loop must not move the note scroller.
//!
//! WebKitGTK was seen dropping scrollTop by 450-1050 px while CM6 rebuilt the drawn lines. Runs the REAL
//! `Ed.scrollKeep` out of ui/editor.js in JavaScriptCore (same setup as tests/edcluster.rs, no new crate) on a
//! mock view whose redraw drops scrollTop, with the scroll height unchanged (#697) and changed (#672).
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn root() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..") }
fn ui(f: &str) -> String { std::fs::read_to_string(root().join("ui").join(f)).unwrap() }

const CHECKS: &str = r#"(function () {
  "use strict";
  const out = [];
  const eq = (tag, got, want) => { if (String(got) !== String(want)) out.push(tag + " got " + got + " want " + want); };
  // a scroller that clamps like the DOM; the redraw sets the height, then drops scrollTop by `drop`;
  // measure = redraw, then CM6's relative anchor correction `fix`
  const view = o => {
    const sc = { h: 8000, clientHeight: 800, _t: 0, get scrollHeight() { return this.h; }, get scrollTop() { return this._t; },
      set scrollTop(v) { this._t = Math.max(0, Math.min(this.h - this.clientHeight, v)); } };
    class DV { update() { sc.h = o.h; sc.scrollTop -= o.drop; return "ret"; } }
    class V { measure() { this.got = this.docView.update(); sc.scrollTop += o.fix || 0; } }
    const cm = new V(); cm.scrollDOM = sc; cm.docView = new DV(); cm.DV = DV;
    Ed.scrollKeep(cm); sc.scrollTop = 3000;
    return cm;
  };
  const run = o => { const cm = view(o); cm.measure(); return cm.scrollDOM.scrollTop; };
  eq("same height", run({ h: 8000, drop: 700 }), 3000);
  eq("taller", run({ h: 8240, drop: 700 }), 3000);
  eq("shorter", run({ h: 7600, drop: 700 }), 3000);
  eq("to the top", run({ h: 8240, drop: 9999 }), 3000);
  eq("anchor correction still applies", run({ h: 8240, drop: 700, fix: 40 }), 3040);
  eq("shorter than the position clamps", run({ h: 2000, drop: 700 }), 1200);
  eq("no jump, untouched", run({ h: 8240, drop: 0 }), 3000);
  const a = view({ h: 8240, drop: 700 });
  a.measure(); eq("return value", a.got, "ret");
  a.docView = new a.DV(); a.measure();
  eq("a replaced docView is wrapped too", a.scrollDOM.scrollTop, 3000);
  const b = view({ h: 8240, drop: 700 });
  b.docView.update(); eq("outside measure: not ours", b.scrollDOM.scrollTop, 2300);
  return out.length ? out.join("; ") : "OK";
})()"#;

#[test]
fn redraw_keeps_the_scroll_position() {
    let ctx = javascriptcore::Context::new();
    // same stubs as tests/edcluster.rs (CENSUS_ON off, as in a shipped build)
    ctx.evaluate("var window = {}; var document = { addEventListener() {} }; var CENSUS_ON = false;");
    ctx.evaluate(&ui("editor.js"));
    if let Some(e) = ctx.exception() { panic!("editor.js did not load: {}", e.to_str()); }
    let r = ctx.evaluate(CHECKS).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("checks threw: {}", e.to_str()); }
    assert_eq!(r, "OK", "Ed.scrollKeep rows");
}

/// The page around the REAL `fReveal` (ui/main.js): a DOM scroller, one find hit, frames run by hand.
const REVEAL_ENV: &str = r#"
var fRv = "-", fRvEnd = null, F_MARK = "fmark", F_CUR = "fcur", frames = [], S = null;
var requestAnimationFrame = f => { frames.push(f); }, updateTitle = () => {};
var fSurf = () => S.sc, fState = () => ({ hits: [{ l: 5, c: 0 }], idx: 0 });
var Element = class { get scrollHeight() { return this.h; } get scrollTop() { return this._t; }
  set scrollTop(v) { this._t = Math.max(0, Math.min(this.h - this.clientHeight, v)); } scrollIntoView() {} };
var HTMLElement = class extends Element { focus() {} };
var Selection = class { setBaseAndExtent() {} collapse() {} addRange() {} removeAllRanges() {} extend() {} setPosition() {} };
document.activeElement = null; document.getSelection = () => null;
"#;

const REVEAL_CHECKS: &str = r#"(function () {
  "use strict";
  const out = [];
  const eq = (tag, got, want) => { if (String(got) !== String(want)) out.push(tag + " got " + got + " want " + want); };
  const mk = () => {
    const sc = new HTMLElement(); sc.h = 8000; sc.clientHeight = 800; sc._t = 0;
    let drawn = false;                                      // the hit's mark exists after the first redraw
    sc.addEventListener = sc.removeEventListener = () => {}; sc.contains = () => false;
    sc.getBoundingClientRect = () => ({ top: 0, bottom: 800, height: 800 });
    sc.querySelector = () => drawn ? { getBoundingClientRect: () => ({ top: 300, bottom: 320, height: 20 }) } : null;
    class DV { update() { drawn = true; sc.scrollTop -= 700; } }
    class V { measure() { this.docView.update(); } requestMeasure(o) { this.measure(); if (o.write) o.write(); } }
    const cm = new V(); cm.scrollDOM = sc; cm.docView = new DV(); cm.DV = DV;
    Ed.scrollKeep(cm); S = { sc, cm };
    Ed.cm = () => cm; Ed.sc = () => sc; Ed.revealAt = () => true;
    return cm;
  };
  const check = (tag, fresh) => {
    const cm = mk(), sc = cm.scrollDOM; let done = 0;
    if (fresh) cm.docView = new cm.DV();                    // setState (a note was opened), no measure yet
    fReveal({}, () => { done++; });
    for (let i = 0; i < 20 && frames.length; i++) frames.shift()();
    eq(tag + ": reveal done", done, 1); eq(tag + ": no reveal in flight", fRvEnd, null);
    const log = fRv;
    for (const n of [1, 2]) { sc.scrollTop = 3000; cm.measure(); eq(tag + ": position kept, redraw " + n, sc.scrollTop, 3000); }
    // the guard puts the position back INSIDE the reveal's hook, so a hook left on logs nothing: look at the wrapper itself
    eq(tag + ": reveal's own hook is off", fRv === log && !/fRv/.test(String(cm.docView.update)), true);
  };
  check("open note", false);
  check("note opened a moment ago", true);
  return out.length ? out.join("; ") : "OK";
})()"#;

#[test]
fn find_reveal_keeps_the_guard() {
    let main = ui("main.js");
    let from = main.find("function fReveal(g, done) {").expect("fReveal in ui/main.js");
    let len = main[from..].find("\n}\n").expect("end of fReveal") + 3;
    let ctx = javascriptcore::Context::new();
    ctx.evaluate("var window = {}; var document = { addEventListener() {} }; var CENSUS_ON = false;");
    ctx.evaluate(&ui("editor.js"));
    ctx.evaluate(REVEAL_ENV);
    ctx.evaluate(&main[from..from + len]);
    if let Some(e) = ctx.exception() { panic!("setup did not load: {}", e.to_str()); }
    let r = ctx.evaluate(REVEAL_CHECKS).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("checks threw: {}", e.to_str()); }
    assert_eq!(r, "OK", "fReveal and Ed.scrollKeep");
}

/// #672, the jump far up: CM6 measures its BASE line height on the first short line it has drawn. With another value it
/// throws the whole height map away (viewState.measure: `Rt.empty()`), the note shrinks and the scroller is clamped far up.
/// The base must not depend on what is drawn: a text line (24 px) here, a code line (21 px) there.
const BASE_CHECKS: &str = r#"(function () {
  "use strict";
  const out = [];
  const eq = (tag, got, want) => { if (String(got) !== String(want)) out.push(tag + " got " + got + " want " + want); };
  let ignored = 0, inside = false; const kids = [];
  document.createElement = () => ({ style: {}, in: [], appendChild(d) { this.in.push(d); }, getBoundingClientRect: () => ({ height: 24 }), remove() { eq("removed unseen by CM6", inside, true); kids.splice(kids.indexOf(this), 1); } });
  document.createRange = () => ({ selectNodeContents() {}, getBoundingClientRect: () => ({ width: 189, height: 17 }) });
  class DV { update() {} measureTextSize() { return { lineHeight: this.first, charWidth: 7, textHeight: 17 }; } }
  class V { measure() { const r = this.docView.measureTextSize(); if (Math.abs(r.lineHeight - this.base) > .3) this.wiped++; this.base = r.lineHeight; this.r = r; } }
  const cm = new V(); cm.scrollDOM = { scrollTop: 0 }; cm.docView = new DV(); cm.base = 24; cm.wiped = 0;
  cm.observer = { ignore(f) { ignored++; inside = true; try { f(); } finally { inside = false; } } };
  cm.contentDOM = { appendChild(d) { eq("added unseen by CM6", inside, true); eq("one plain line, alone in its box", d.in.map(x => x.className).join() + "/" + d.className, "cm-line/undefined"); kids.push(d); } };
  Ed.scrollKeep(cm);
  for (const h of [24, 21, 24, 32, 21]) { cm.docView.first = h; cm.measure(); }
  eq("height map thrown away", cm.wiped, 0);
  eq("size", [cm.r.lineHeight, cm.r.charWidth, cm.r.textHeight].join(), "24,7,17");
  eq("nothing left in the editor", kids.length, 0);
  cm.docView = new DV(); cm.docView.first = 21; cm.measure();
  eq("a replaced docView too", cm.wiped, 0);
  return out.length ? out.join("; ") : "OK";
})()"#;

#[test]
fn base_line_height_does_not_depend_on_the_drawn_lines() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate("var window = {}; var document = { addEventListener() {} }; var CENSUS_ON = false;");
    ctx.evaluate(&ui("editor.js"));
    if let Some(e) = ctx.exception() { panic!("editor.js did not load: {}", e.to_str()); }
    let r = ctx.evaluate(BASE_CHECKS).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("checks threw: {}", e.to_str()); }
    assert_eq!(r, "OK", "Ed.scrollKeep base line height");
}

/// #672, the thumb that runs back: in a pane that got narrower the lines not drawn yet need new estimated heights. The
/// oracle below is CM6's own rule (HeightOracle.refresh): a new line length alone does not throw the old heights away.
const WIDTH_CHECKS: &str = r#"(function () {
  "use strict";
  const out = [];
  const eq = (tag, got, want) => { if (String(got) !== String(want)) out.push(tag + " got " + got + " want " + want); };
  document.createElement = () => ({ style: {}, appendChild() {}, getBoundingClientRect: () => ({ height: 24 }), remove() {} });
  document.createRange = () => ({ selectNodeContents() {}, getBoundingClientRect: () => ({ width: 189, height: 17 }) });
  let width = 700, anew = 0;
  const or = { lineWrapping: true, lineHeight: 14, lineLength: 30 };
  class DV { update() {} measureTextSize() { return { lineHeight: 24, charWidth: 7, textHeight: 17 }; } }
  class V { measure() { const r = this.docView.measureTextSize(); if (Math.abs(r.lineHeight - or.lineHeight) > .3) anew++; or.lineHeight = r.lineHeight; or.lineLength = Math.max(5, width / r.charWidth); } }
  const cm = new V(); cm.scrollDOM = { scrollTop: 0 }; cm.docView = new DV(); cm.viewState = { heightOracle: or };
  cm.observer = { ignore(f) { f(); } }; cm.contentDOM = { appendChild() {}, getBoundingClientRect: () => ({ width }) };
  Ed.scrollKeep(cm);
  const at = (tag, w, want) => { width = w; const n = anew; cm.measure(); eq(tag, anew - n, want); eq(tag + ": base", or.lineHeight, 24); };
  at("first measure", 700, 1); at("same width", 700, 0); at("less than a letter", 704, 0);
  at("narrower", 252, 1); at("narrower, measured again", 252, 0); at("wider", 700, 1);
  at("hardly any room", 20, 1); at("hardly any room, measured again", 20, 0);
  or.lineWrapping = false; at("no wrapping, the width does not matter", 700, 0);
  return out.length ? out.join("; ") : "OK";
})()"#;

#[test]
fn a_new_pane_width_measures_the_note_anew() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate("var window = {}; var document = { addEventListener() {} }; var CENSUS_ON = false;");
    ctx.evaluate(&ui("editor.js"));
    if let Some(e) = ctx.exception() { panic!("editor.js did not load: {}", e.to_str()); }
    let r = ctx.evaluate(WIDTH_CHECKS).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("checks threw: {}", e.to_str()); }
    assert_eq!(r, "OK", "Ed.scrollKeep pane width");
}

/// #672, the text that moves back under the wheel: CM6 leaves its measure loop before the anchor correction when the pass that
/// found new heights above the view also moved the viewport. The loop below does just that (`late`), or corrects itself (`own`).
const ANCHOR_CHECKS: &str = r#"(function () {
  "use strict";
  const out = [];
  const eq = (tag, got, want) => { if (String(got) !== String(want)) out.push(tag + " got " + got + " want " + want); };
  const run = o => {
    const sc = { h: 20000, clientHeight: 800, _t: 0, get scrollHeight() { return this.h; }, get scrollTop() { return this._t; },
      set scrollTop(v) { this._t = Math.max(0, Math.min(this.h - this.clientHeight, v)); } };
    class DV { update() {} }
    const on = {}; sc.addEventListener = (t, f) => { on[t] = f; };
    window.addEventListener = (t, f) => { on["w" + t] = f; }; window.removeEventListener = t => { delete on["w" + t]; };
    let grown = 0;                                          // px found above the anchor so far
    const vs = { scrollParent: sc, scaleY: 1, scrollTarget: o.target || null,
      scrollAnchorHeight: o.edit ? 5 : -1, getScrollOffset: () => 0, scrollOffset: 0,
      scrollAnchorAt(y) { return { from: 7, top: 2900 + grown + (o.guess || 0) }; }, lineBlockAt(p) { eq("asked for the anchor", p, 7); return { top: 2900 + grown }; } };
    class V { measure() {
      n++; const a = o.stored ? null : this.viewState.scrollAnchorAt(sc.scrollTop);
      const k = n === 1 ? o.grow : 0; grown += k; sc.h += k;
      if (o.own && k) { sc.scrollTop += this.viewState.lineBlockAt(7).top - a.top; this.viewState.scrollAnchorAt(sc.scrollTop); }
      return n; } }
    let n = 0;
    const cm = new V(); cm.scrollDOM = sc; cm.docView = new DV(); cm.viewState = vs;
    Ed.scrollKeep(cm); sc.scrollTop = o.at || 3000;
    // the view was painted at 3000, then the bar is pressed (let go again) and the scroller moved by `jump`
    if (o.jump) { const g = o.grow; o.grow = 0; cm.measure(); o.grow = g; n = 0; on.pointerdown({ target: o.text ? {} : sc }); if (o.let) on.wpointerup({ type: "pointerup" }); sc.scrollTop += o.jump; }
    cm.measure();
    return sc.scrollTop + "/" + n;
  };
  eq("a table above grew", run({ grow: 6057 }), "9057/2");
  eq("lines above got shorter", run({ grow: -108 }), "2892/2");
  eq("nothing new", run({ grow: 0 }), "3000/1");
  eq("CM6 corrected it itself", run({ grow: 6057, own: true }), "9057/1");
  // the line on top is not drawn yet: CM6 answers with a guessed place for it (half its height above the view) and the height map with the real one
  eq("a line not drawn yet, nothing above it changed", run({ grow: 0, guess: 2950 }), "3000/1");
  eq("a line not drawn yet, a table above grew", run({ grow: 6057, guess: -2950 }), "9057/2");
  eq("a line not drawn yet, CM6 corrects by itself", run({ grow: 6057, own: true, guess: 2950 }), "9057/1");
  // a held thumb pulled further than a pane (800): no text seen before is in view, the pointer's place stays
  eq("held thumb, far", run({ grow: 1560, jump: 1100 }), "4100/1");
  eq("held thumb, far, CM6 corrects by itself", run({ grow: 1560, own: true, jump: 1100 }), "4100/2");
  eq("held thumb, far up, lines got shorter", run({ grow: -480, own: true, jump: -900 }), "2100/2");
  eq("held thumb, less than a pane: the text stays", run({ grow: 1560, jump: 700 }), "5260/2");
  eq("thumb let go", run({ grow: 1560, jump: 1100, let: true }), "5660/2");
  eq("a press in the text is no thumb", run({ grow: 1560, jump: 1100, text: true }), "5660/2");
  eq("a jump to a target is under way", run({ grow: 6057, target: {} }), "3000/1");
  eq("CM6's own stored anchor is its business", run({ grow: 50, stored: true }), "3000/1");
  eq("at the very end", run({ grow: -108, at: 99999 }), "19200/1");
  eq("at the very end, a callout above was drawn", run({ grow: 226, at: 99999, stored: true }), "19426/2");
  eq("at the very end, an edit", run({ grow: 226, at: 99999, stored: true, edit: true }), "19200/1");
  return out.length ? out.join("; ") : "OK";
})()"#;

#[test]
fn new_heights_above_the_view_keep_the_text_in_place() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate("var window = {}; var document = { addEventListener() {} }; var CENSUS_ON = false;");
    ctx.evaluate(&ui("editor.js"));
    if let Some(e) = ctx.exception() { panic!("editor.js did not load: {}", e.to_str()); }
    let r = ctx.evaluate(ANCHOR_CHECKS).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("checks threw: {}", e.to_str()); }
    assert_eq!(r, "OK", "Ed.scrollKeep anchor");
}

/// #672: a table or a callout that CM6 has not drawn yet counts with about the height it will have, in a wide and in a narrow
/// pane; as one line each (36 px for a table of 4000) the note grew while the thumb was held and the next px took the view back.
const ESTIMATE_CHECKS: &str = r#"(function () {
  "use strict";
  const out = [];
  const eq = (tag, got, want) => { if (String(got) !== String(want)) out.push(tag + " got " + got + " want " + want); };
  const within = (tag, got, a, b) => { if (!(got >= a && got <= b)) out.push(tag + " got " + got + " want " + a + ".." + b); };
  const pane = (n, cw) => ({ cm: { viewState: { heightOracle: { lineLength: n, charWidth: cw, lineHeight: 24 } } } });
  const lines = s => ({ length: s.length, lines: s.length, line: i => ({ text: s[i - 1], from: 0, to: 0 }) });
  eq("wraps word by word", [Ed.wrapRows("aa bb cc", 5), Ed.wrapRows("aa bb cc", 8), Ed.wrapRows("abcdefgh i", 3), Ed.wrapRows("", 3)].join(), "2,1,4,1");
  const tb = s => { Ed._tbDoc = null; const b = Ed.tblBlocks(lines(s))[0]; return { src: s.join("\n"), tb: { rows: b.rows, al: b.al, cols: b.cols } }; };
  // the table of seed 22: 6093 px on the box in a pane of 120 px
  const t = tb(["| a | b | c |", "|---|---|---|", "| flash  | data takes first check reboot  | 0 |", "| boot partition reboot  | image boot few official then the  | 1 |",
    "| vendor  | reboot data minutes keeps takes then bootloader  | 2 |", "| updating  | boot official boot vendor keeps module tree device data then minutes few  | 3 |",
    "| current  | tree module flash keeps boot official  | 4 |", "| your your  | tree few current build data your bootloader  | 5 |"]);
  const wide = Ed.tblEst(t, pane(110, 8)), narrow = Ed.tblEst(t, pane(13, 9.5));
  within("wide: one row each", wide, 7 * 28, 7 * 34); within("narrow: wrapped", narrow, 2000, 6000);
  eq("the same pane again", Ed.tblEst(t, pane(13, 9.5)), narrow);
  within("no editor yet", Ed.tblEst(tb(["| a |", "|---|", "| b |"]), {}), 50, 80);
  const body = "word ".repeat(60);
  within("callout, wide", Ed.coEst("> [!note] T\n> " + body, pane(105, 7)), 100, 150);
  within("callout, narrow", Ed.coEst("> [!note] T\n> " + body, pane(25, 7)), 380, 600);
  eq("callout, closed", Ed.coEst("> [!note]- T\n> " + body, pane(25, 7)), 48);
  // a callout of seed 246 in a pane of 120 px: CM6 counts 9 px per letter, the letters of the font are 7 wide. Counted with the letters it was a third too high
  let fonts = 0; globalThis.getComputedStyle = () => { fonts++; return { fontStyle: "normal", fontWeight: "400", fontSize: "19px", fontFamily: "x" }; };
  document.createElement = () => ({ getContext: () => ({ measureText: s => ({ width: s.length * 7 }) }) });
  const real = pane(120 / 9, 9); real.cm.contentDOM = {};
  const co = "> [!warning] Callout 16\n> few the device bootloader bootloader first few your kernel module takes then kernel vendor official flash module boot";
  eq("callout, the real width of the words", Ed.coEst(co, real), 28 + 24 * (1 + 9));
  eq("the same pane again", Ed.coEst(co, real), 28 + 24 * (1 + 9)); eq("the font is read once", fonts, 1);
  return out.length ? out.join("; ") : "OK";
})()"#;

#[test]
fn undrawn_tables_and_callouts_count_with_their_height() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate("var window = {}; var document = { addEventListener() {} }; var CENSUS_ON = false;");
    ctx.evaluate(&ui("editor.js"));
    if let Some(e) = ctx.exception() { panic!("editor.js did not load: {}", e.to_str()); }
    let r = ctx.evaluate(ESTIMATE_CHECKS).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("checks threw: {}", e.to_str()); }
    assert_eq!(r, "OK", "estimated block heights");
}

/// #672 in reading view: another process wrote the note, preview() writes the whole DOM anew, and the embeds, diagrams and
/// pictures in it are short until they are filled. The block that was on top must stay there, in px, whatever grows above it
/// later; a scroll by the user in the meantime wins.
const READING_CHECKS: &str = r#"(function () {
  "use strict";
  const out = [];
  const eq = (tag, got, want) => { if (String(got) !== String(want)) out.push(tag + " got " + got + " want " + want); };
  const P = { _t: 0, clientHeight: 300, children: [], getBoundingClientRect: () => ({ top: 50, bottom: 350, height: 300 }),
    get scrollHeight() { return this.children.reduce((a, b) => a + H(b), 0); },
    get scrollTop() { return this._t = Math.max(0, Math.min(this._t, this.scrollHeight - 300)); }, set scrollTop(v) { this._t = v; void this.scrollTop; } };
  const H = b => Math.max(b.h, parseFloat(b.style.minHeight) || 0);
  const draw = hs => { P.children = hs.map(h => ({ h, style: {}, get i() { return P.children.indexOf(this); }, get isConnected() { return this.i >= 0; }, contains() { return false; }, getClientRects() { return this.isConnected ? [0] : []; },
    get previousElementSibling() { return P.children[this.i - 1] || null; }, get nextElementSibling() { return P.children[this.i + 1] || null; },
    getBoundingClientRect() { let y = 50 - P.scrollTop; for (const b of P.children) { if (b === this) break; y += H(b); } return { top: y, bottom: y + H(this), height: H(this) }; } })); };
  const frame = () => { const f = frames.splice(0); for (const x of f) x(); };
  const html = n => Array.from({ length: n }, (_, i) => "line " + i).join("/"), NL = "/";
  document.createElement = () => ({ set innerHTML(h) { this.content = { children: h ? h.split(NL).map(textContent => ({ tagName: "P", textContent })) : [] }; } });
  const g = { preview: P };
  const top = () => { const b = P.children.find(b => b.getBoundingClientRect().bottom > 51); return b.i + ":" + (50 - b.getBoundingClientRect().top); };
  const open = () => { draw(Array(20).fill(100)); P._pvOf = { name: "N", html: html(20), els: P.children.slice() }; P.scrollTop = 1230; };
  // the write: two new blocks in front, every block 20 px until it is filled
  const write = (h, lead) => { const at = pvPlace(g, P, h), n = h.split(NL).length + (lead || 0); P.scrollTop = 0; draw(Array(n).fill(20)); P.children[n - 2].h = 0; P._pvOf = { name: "N", html: h, els: P.children.slice(lead || 0) }; if (at) pvLand(g, P, at); };
  open(); eq("before", top(), "12:30");
  write("new a/new b/" + html(20)); eq("the same block at the same px at once, nothing is filled yet", top(), "14:30"); eq("the note is as high as it was", P.scrollHeight, 2040);
  for (const k of [3, 9, 14, 20, 0, 1, 2, 4, 5, 6, 7, 8, 10, 11, 12, 13, 15, 16, 17, 18, 19, 21]) { P.children[k].h = 100; frame(); }
  eq("the same block at the same px", top(), "14:30");
  P.scrollTop = 700; frame(); P.children[0].h = 400; frame(); eq("the user scrolled: his place is the one that is held", top(), "7:0");
  P.children[2].h = 20; frame(); eq("a block that got shorter keeps its height for a while", P.scrollHeight, 2500);
  clock = 3000; frame(); eq("then not", P.scrollHeight, 2420); eq("and the place is held", top(), "7:0"); eq("no style left", P.children.some(b => b.style.minHeight || b.style.boxSizing), false);
  clock = 6000; frame(); eq("the hold ends", frames.length, 0);
  clock = 0; open(); P.scrollTop = 0; write("x/" + html(20)); eq("at the top: nothing to hold", frames.length, 0);
  open(); P._pvOf.name = "other"; eq("another note: no place", pvPlace(g, P, "x"), null);
  open(); write(html(20) + "/new", 1); for (const b of P.children) b.h = 100; frame(); eq("a block added at the end, Properties now shown on top", top(), "13:30");
  eq("which block", [[3, "abcdef", "abXcdef"], [1, "abcdef", "abXcdef"], [2, "abc", "abX"], [2, "abcdef", "abdef"], [-1, "ab", "Xab"], [5, "aaaaaa", "aaaaaaa"]].map(([i, a, b]) => pvSame([...a], [...b])(i)).join(), "4,1,2,2,-1,5");
  return out.length ? out.join("; ") : "OK";
})()"#;

#[test]
fn a_reading_view_written_anew_keeps_its_place() {
    let main = ui("main.js");
    let ctx = javascriptcore::Context::new();
    ctx.evaluate("var frames = [], clock = 0, curOf = () => 'N', isReading = () => true; var document = {}; var performance = { now: () => clock }; var requestAnimationFrame = f => { frames.push(f); }, pvQuiet = (P, f) => f();");
    ctx.evaluate(&ui("editsync.js"));
    for f in ["function ssTopOf(", "function pvWrite(", "function pvPlace(", "function pvBlocks(", "function pvSame(", "function pvLand("] {
        let from = main.find(f).unwrap_or_else(|| panic!("{f} in ui/main.js"));
        let len = main[from..].find("\n}\n").expect("end of the function") + 3;
        ctx.evaluate(&main[from..from + len]);
    }
    if let Some(e) = ctx.exception() { panic!("setup did not load: {}", e.to_str()); }
    let r = ctx.evaluate(READING_CHECKS).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("checks threw: {}", e.to_str()); }
    assert_eq!(r, "OK", "pvPlace and pvLand");
    let p = &main[main.find("async function preview(g, sw)").unwrap()..];
    let (a, b, c) = (p.find("pvPlace(g, P, pvHtml)").unwrap(), p.find("pvWrite(P, pvHtml)").unwrap(), p.find("pvLand(g, P, place)").unwrap());
    assert!(a < b && b < c, "preview() notes the place before it writes the DOM and gives it back after");
    // a held scroll bar thumb: every layout sees a pane at least as high as before, and the padding is as it was after it
    assert!(!p[b..c].contains("await "), "nothing waits between the write and the place");
    let r = ctx.evaluate(r#"(function(){
      const later = [], kids = [], log = [], rows = () => kids.filter(k => !k.gap).length;
      globalThis.queueMicrotask = f => later.push(f);
      const el = o => Object.assign({ style: {}, remove() { kids.splice(kids.indexOf(this), 1); } }, o);
      document.createElement = () => el({ gap: 1, insertAdjacentHTML(at, h) { kids.splice(kids.indexOf(this), 0, ...h.split("").map(() => el({}))); } });
      // what a layout sees: the height of the pane, and how many blocks are in it
      const P = { clientHeight: 500, style: { paddingBottom: "7px" }, get firstChild() { return kids[0]; }, appendChild(e) { kids.push(e); },
        get scrollHeight() { const g = kids.find(k => k.gap), h = rows() * 300 + (g ? parseFloat(g.style.height) : 0) + parseFloat(P.style.paddingBottom); log.push(rows() + (g ? "+gap" : "") + ":" + h); return h; },
        set innerHTML(h) { kids.length = 0; h.split("").forEach(() => kids.push(el({}))); log.push("plain"); } };
      P.innerHTML = "abcd"; pvWrite(P, "xyz"); log.push(P.style.paddingBottom, rows(), kids.length); later.forEach(f => f()); log.push(P.style.paddingBottom);
      P.innerHTML = "a"; pvWrite(P, "bc");           // nothing to scroll: a plain write
      return log.join(" ");
    })()"#).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("pvWrite threw: {}", e.to_str()); }
    assert_eq!(r, "plain 4:1207 4+gap:3614 3+gap:3314 1207px 3 3 7px plain 1:307 plain");
}

/// #672, the text under the wheel or the thumb moves by itself: CM6 corrects scrollTop from its height map, which can be a
/// pass behind the page (the correction came twice, or with the wrong sign). The drawn line on top of the view, in a very
/// long line the letter on top, must have the same place on the screen after the measure as before.
const PAGE_CHECKS: &str = r#"(function () {
  "use strict";
  const out = [];
  const eq = (tag, got, want) => { if (String(got) !== String(want)) out.push(tag + " got " + got + " want " + want); };
  // lines of `hs` px; the measure makes line 0 `grow` px higher and moves the scroller by `wrong`
  const run = o => {
    const hs = (o.hs || Array(100).fill(100)).slice(), sum = n => hs.slice(0, n).reduce((a, b) => a + b, 0);
    const sc = { clientHeight: 800, _t: 0, get scrollHeight() { return sum(hs.length); }, get scrollTop() { return this._t; },
      set scrollTop(v) { this._t = Math.max(0, Math.min(this.scrollHeight - 800, v)); }, getBoundingClientRect: () => ({ top: 50, bottom: 850, height: 800 }) };
    const line = i => ({ i, isConnected: true, get parentNode() { return cm.contentDOM; }, classList: { contains: c => !!o.gap && c === "cm-gap" }, contains: () => true,
      getBoundingClientRect: () => ({ left: 0, top: 50 + sum(i) - sc.scrollTop, bottom: 50 + sum(i + 1) - sc.scrollTop, height: hs[i] }) });
    // one letter per 20 px; letters of the top line below `spacer` px of it
    // `hole` = [first letter after it, px]: an empty part inside that line, as CM6 leaves it in a very long one
    let spacer = 0; const text = { nodeType: 3, length: 9999 }, hole = (o.hole || [1e9, 0]).slice(), at = p => p * 20 + (p >= hole[0] ? hole[1] : 0);
    document.caretRangeFromPoint = (x, y) => ({ startContainer: text, startOffset: (q => q < hole[0] * 20 ? Math.floor(q / 20) : Math.max(hole[0], Math.floor((q - hole[1]) / 20)))(y - 50 + sc.scrollTop - sum(o.tall) - spacer) });
    document.createRange = () => ({ setStart(n, p) { this.p = p; }, setEnd() {}, getClientRects() { return [{ top: 50 + sum(o.tall) + spacer + at(this.p) - sc.scrollTop }]; } });
    const vs = { scrollParent: sc, scaleY: 1, scrollTarget: o.target || null, scrollAnchorHeight: o.edit ? 2900 : -1, scrollOffset: o.edit ? 3000 : 0, getScrollOffset: () => sc.scrollTop,
      viewport: o.vp || { from: 0, to: 1e9 }, scrollAnchorAt: () => ({ from: 7, top: 0 }), lineBlockAt: () => ({ top: 0 }) };
    let n = 0, quiet = false, seen = null;
    globalThis.ResizeObserver = class { constructor(f) { seen = f; } observe() {} };
    class DV { update() {} scrollIntoView(t) { sc.scrollTop = t.y; } }
    class V { measure() { if (quiet || n++) return; hs[0] += o.grow || 0; spacer += o.spacer || 0; hole[1] += o.wider || 0; if (o.redraw) cm.contentDOM.children = hs.map((h, i) => line(i)); sc.scrollTop += o.wrong || 0; }
      posAtDOM(node, p) { return node === text ? p : 100000 + node.i; } domAtPos(p) { if (p > vs.viewport.to) return { node: cm.contentDOM, offset: hs.length - 1 }; return p >= 100000 ? { node: cm.contentDOM, offset: p - 100000 } : { node: text, offset: p }; } }
    const cm = new V(); cm.scrollDOM = sc; cm.docView = new DV(); cm.viewState = vs; cm.measureRequests = o.req ? [{ key: o.req }] : [];
    cm.contentDOM = { children: hs.map((h, i) => line(i)), get childNodes() { return this.children; } };
    Ed.scrollKeep(cm); sc.scrollTop = o.at === undefined ? 3000 : o.at;
    if (o.redraw) for (const k of cm.contentDOM.children) Object.defineProperty(k, "isConnected", { get: () => n === 0 });
    // `late`: line 0 grows after a measure that saw it small; the frame is shown with or without a scroll and a measure after it
    if (o.late) { quiet = true; cm.measure(); quiet = false; hs[0] += o.late; if (o.cut) cm.contentDOM.children.forEach(k => Object.defineProperty(k, "isConnected", { value: false })); if (o.wheel) sc.scrollTop += o.wheel; else { seen(); return sc.scrollTop + "/" + n; } }
    // `wrap`: the pane gets another width, every line is `wrap` px high now and the browser clamps the scroller; nobody scrolled
    if (o.wrap) { quiet = true; sc.clientWidth = 900; cm.measure(); quiet = false; sc.clientWidth = 640; hs.fill(o.wrap); sc.scrollTop += 0; vs.scrollAnchorHeight = 2900; vs.getScrollOffset = () => vs.scrollOffset; }
    if (o.stuck) vs.editorHeight = 800;
    cm.measure(); if (o.stuck) eq("nothing left to scroll to", vs.scrollTarget, null);
    return sc.scrollTop + "/" + n;
  };
  eq("corrected once, as it should", run({ grow: 115, wrong: 115 }), "3115/1");
  eq("corrected twice", run({ grow: 115, wrong: 321 }), "3115/2");
  eq("corrected the wrong way", run({ grow: 365, wrong: -330 }), "3365/2");
  eq("not corrected", run({ grow: -80 }), "2920/2");
  eq("moved for nothing", run({ wrong: 200 }), "3000/2");
  eq("the lines were drawn anew", run({ grow: 115, wrong: 321, redraw: true }), "3115/2");
  // CM6 answers a place outside the drawn lines with the last line of the note: the view jumped there
  eq("the line on top is no longer drawn", run({ grow: 115, wrong: 115, redraw: true, vp: { from: 0, to: 100010 } }), "3115/1");
  eq("in a very long line: the letter on top", run({ hs: [1000, 9000, 1000, 1000], tall: 1, spacer: 140 }), "3140/2");
  eq("in a very long line: nothing but an empty part on the screen", run({ hs: [1000, 9000, 1000, 1000], tall: 1, hole: [75, 2500], wider: 1000 }), "3000/1");
  eq("in a very long line: text below an empty part", run({ hs: [1000, 9000, 1000, 1000], tall: 1, hole: [75, 1000], wider: 600 }), "3600/2");
  // a callout above the view gets its text after the measure: put right before the paint, not a frame later
  eq("grew after the measure", run({ late: 196 }), "3196/0");
  eq("grew after the measure, the wheel turned too", run({ late: 196, wheel: 50 }), "3246/2");
  eq("grew after the measure, other lines drawn", run({ late: 196, cut: true }), "3000/0");
  eq("after an edit CM6's anchor counts", run({ grow: 115, wrong: 20, edit: true }), "3020/1");
  eq("a jump to a target", run({ wrong: 500, target: {} }), "3500/1");
  // another process wrote the note, CM6 gave up before it scrolled back to the place: an empty pane
  eq("a target CM6 left undone", run({ at: 0, target: { isSnapshot: true, y: 5000, range: { head: 5 } }, stuck: true }), "5000/2");
  // a sidebar opens or closes: the same line, at the same part of it, stays on top
  eq("narrower, the note shrinks below the view", run({ at: 8000, wrap: 60 }), "4800/2");
  eq("another width, in the middle of a line", run({ at: 8050, wrap: 60 }), "4830/2");
  eq("another width, the note grows", run({ at: 8000, wrap: 150 }), "12000/2");
  eq("another width, at the very end", run({ at: 99999, wrap: 60 }), "5200/1");
  eq("a find reveal scrolls in the measure", run({ wrong: 500, req: "osFindReveal" }), "3500/1");
  eq("nothing drawn there", run({ wrong: 500, gap: true }), "3500/1");
  eq("at the top", run({ grow: 50, at: 0 }), "0/1");
  eq("at the very end", run({ grow: -50, at: 99999 }), "9150/1");
  return out.length ? out.join("; ") : "OK";
})()"#;

#[test]
fn a_measure_does_not_move_the_text_on_the_screen() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate("var window = {}; var document = { addEventListener() {} }; var CENSUS_ON = false;");
    ctx.evaluate(&ui("editor.js"));
    if let Some(e) = ctx.exception() { panic!("editor.js did not load: {}", e.to_str()); }
    let r = ctx.evaluate(PAGE_CHECKS).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("checks threw: {}", e.to_str()); }
    assert_eq!(r, "OK", "Ed.scrollKeep and the page");
}

/// #672: the reading view is laid out anew for another width: the same part of the same block stays on top.
const WIDE_CHECKS: &str = r#"(function () {
  "use strict";
  const out = [];
  const eq = (tag, got, want) => { if (String(got) !== String(want)) out.push(tag + " got " + got + " want " + want); };
  let ro = null, scroll = null, moved = false, frames = [];
  globalThis.ResizeObserver = class { constructor(f) { ro = f; } observe() {} };
  globalThis.requestAnimationFrame = f => { frames.push(f); return 1; };
  // 100 blocks of 100 px at width 900; at width w they are 900 / w times as high
  const page = () => {
    const P = { clientWidth: 900, clientHeight: 800, _t: 0, hs: Array(100).fill(100), h(i) { return this.hs[i] * 900 / (this.clientWidth || 900); },
      sum(n) { let s = 0; for (let i = 0; i < n; i++) s += this.h(i); return s; },
      get scrollTop() { return this._t; }, set scrollTop(v) { this._t = Math.max(0, Math.min(this.sum(100) - 800, v)); moved = true; },
      addEventListener(t, f) { scroll = f; }, getBoundingClientRect: () => ({ top: 50 }), get firstElementChild() { return this.ch[0]; } };
    P.ch = P.hs.map((h, i) => ({ parentNode: P, get nextElementSibling() { return P.ch[i + 1] || null; }, get previousElementSibling() { return P.ch[i - 1] || null; },
      getBoundingClientRect: () => ({ top: 50 + P.sum(i) - P._t, bottom: 50 + P.sum(i + 1) - P._t, height: P.h(i) }) }));
    scroll = null; frames = []; pvWide(P); pvWide(P); return P;
  };
  const run = () => { if (moved) { moved = false; scroll(); } const f = frames; frames = []; for (const g of f) g(); };   // the scroll event comes with the next frame
  const width = (P, w) => { P.clientWidth = w; P._t = Math.min(P._t, Math.max(0, P.sum(100) - 800)); ro(); run(); };
  let P = page(); P.scrollTop = 5050; run(); width(P, 600);
  eq("narrower: the middle of block 50 stays on top", P._t, 7575);
  width(P, 900); eq("and back", P._t, 5050);
  for (const w of [850, 800, 750, 700, 650, 600, 900]) width(P, w);
  eq("in many steps: no drift", P._t, 5050);
  P.scrollTop = 2000; run(); width(P, 450); eq("after a way up", P._t, 4000);
  P = page(); P.scrollTop = 0; run(); width(P, 600); eq("at the top: the top", P._t, 0);
  P = page(); P.hs[49] = 0; P.scrollTop = 4950; run(); width(P, 450); eq("a folded block above", P._t, 9900);
  P = page(); P.scrollTop = 5050; run(); width(P, 0); P._t = 1234; width(P, 600); eq("hidden and shown: not ours", P._t, 1234);
  return out.length ? out.join("; ") : "OK";
})()"#;

#[test]
fn a_reading_view_with_another_width_keeps_its_place() {
    let main = ui("main.js");
    let ctx = javascriptcore::Context::new();
    let f = "function pvWide(";
    let from = main.find(f).unwrap_or_else(|| panic!("{f} in ui/main.js"));
    let len = main[from..].find("\n}\n").expect("end of the function") + 3;
    ctx.evaluate(&main[from..from + len]);
    let r = ctx.evaluate(WIDE_CHECKS).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("checks threw: {}", e.to_str()); }
    assert_eq!(r, "OK", "pvWide");
    let p = &main[main.find("async function preview(g, sw)").unwrap()..];
    assert!(p[..p.find("\n}\n").unwrap()].contains("pvWide(P);"), "preview() sets it up");
}

/// #672: a held arrow key next to a block that is no text line: the webview finds no place for the caret there and
/// scrolls the page away from it. `web` = where the webview's own move ends, `next` = CM6's step over the line end.
const EDGE_CHECKS: &str = r#"(function () {
  "use strict";
  const out = [];
  const eq = (tag, got, want) => { if (String(got) !== String(want)) out.push(tag + " got " + got + " want " + want); };
  CMs = { EditorSelection: { cursor: head => ({ head }), range: (anchor, head) => ({ anchor, head }) } };
  // one line of 100 letters (200 to 300), caret at `head`; `up` / `down` = the classes of the elements around it
  const run = o => {
    const el = c => c && { classList: { contains: x => c.split(" ").includes(x) } }, sel = { anchor: o.anchor || o.head, head: o.head }, did = [];
    const row = { previousElementSibling: el(o.up), nextElementSibling: el(o.down) };
    row.closest = () => row; row.nodeType = 1; const C = { childNodes: [null, row] };
    const S = { focusNode: o.inside ? { nodeType: 1, closest: () => null } : { nodeType: 3, parentElement: row }, focusOffset: 0, modify(a, d, g) { did.push(a + "-" + d + "-" + g); this.at = o.web; } };
    const cm = { state: { selection: { main: sel, ranges: Array(o.n || 1).fill(sel) }, doc: { lineAt: p => ({ number: p < 200 ? (p < 100 ? 1 : 4) : p > 300 ? 6 : 5, from: 200, to: 300 }) } }, root: { getSelection: () => S }, contentDOM: C, domAtPos: () => o.start ? { node: C, offset: 1 } : { node: { nodeType: 3, parentElement: row }, offset: 4 },
      posAtDOM: () => S.at, moveByChar: (s, fwd) => ({ head: s.head + (fwd ? o.skip || 1 : -(o.skip || 1)) }), dispatch: t => did.push((t.selection.anchor === undefined ? "" : t.selection.anchor + "-") + t.selection.head + (t.scrollIntoView ? " shown" : "")) };
    return Ed.edgeMove(cm, !o.back, !!o.shift) + " " + did.join(" ");
  };
  eq("text below: the key as it is", run({ head: 290, down: "cm-line", web: 320 }), "false ");
  eq("nothing below", run({ head: 290, web: 290 }), "false ");
  eq("a block below, the caret can go there", run({ head: 290, down: "cm-embed-block", web: 320 }), "true move-forward-line");
  eq("a block below, more rows of the line first", run({ head: 210, down: "cm-embed-block", web: 250 }), "true move-forward-line");
  eq("a block below, the caret stays: over the line end", run({ head: 290, down: "cm-embed-block", web: 290 }), "true move-forward-line 301 shown");
  eq("the same from a line start", run({ head: 200, down: "cm-embed-block", web: 200, start: true }), "true move-forward-line 301 shown");
  eq("a block no caret may enter is skipped", run({ head: 300, down: "cm-embed-block", web: 300, skip: 40 }), "true move-forward-line 340 shown");
  eq("the end of the note", run({ head: 300, down: "cm-embed-block", web: 300, skip: 0.1 }).split(" ")[0], "true");
  eq("a block above, the caret stays", run({ head: 210, up: "cm-embed-block", web: 210, back: true }), "true move-backward-line 199 shown");
  eq("the webview went into the block: a step", run({ head: 290, down: "cm-embed-block", web: 302, inside: true }), "true move-forward-line 301 shown");
  eq("the webview went to the top of the note: a step", run({ head: 200, up: "cm-embed-block", web: 0, back: true, start: true }), "true move-backward-line 199 shown");
  eq("text above, a block below, Up", run({ head: 210, up: "cm-line", down: "cm-embed-block", web: 150, back: true }), "false ");
  eq("Shift keeps the other end", run({ head: 290, anchor: 250, down: "cm-embed-block", web: 290, shift: true }), "true extend-forward-line 250-301 shown");
  eq("more than one caret: not ours", run({ head: 290, down: "cm-embed-block", web: 290, n: 2 }), "false ");
  return out.length ? out.join("; ") : "OK";
})()"#;

#[test]
fn an_arrow_key_next_to_a_block_moves_the_caret() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate("var window = {}; var document = { addEventListener() {} }; var CENSUS_ON = false;");
    ctx.evaluate(&ui("editor.js").replacen("const CMs = ", "var CMs = ", 1));   // no bundle here: the checks bring their own
    if let Some(e) = ctx.exception() { panic!("editor.js did not load: {}", e.to_str()); }
    let r = ctx.evaluate(EDGE_CHECKS).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("checks threw: {}", e.to_str()); }
    assert_eq!(r, "OK", "Ed.edgeMove");
    let ed = ui("editor.js");
    assert!(ed.contains("if (cm && Ed.edgeMove(cm, down, e.shiftKey)) { e.preventDefault(); return; }"), "Ed.onKey uses it");
}

/// #672: a part that gets its content after it is drawn has the height it had before from the start; a caret in hidden text has a place.
const LATE_CHECKS: &str = r#"(function () {
  "use strict";
  const out = [];
  const eq = (tag, got, want) => { if (String(got) !== String(want)) out.push(tag + " got " + got + " want " + want); };
  const pane = w => ({ contentDOM: { getBoundingClientRect: () => ({ width: w }) }, viewState: { contentDOMWidth: w } });
  const el = h => ({ style: {}, offsetHeight: h, isConnected: true });
  let seen = null, later = null; ResizeObserver = class { constructor(f) { seen = f; } observe() {} }; setTimeout = f => { later = f; };
  const cm = pane(600), a = el(0);
  Ed.late(a, "k", cm, 1); eq("never seen: as it comes", a.style.minHeight, undefined);
  seen([{ target: a }]); eq("0 px is no height", Ed.lateH("k", cm), 0);
  a.offsetHeight = 260; seen([{ target: a }]); eq("the height is kept", Ed.lateH("k", cm), 260);
  eq("another width: not known", Ed.lateH("k", pane(300)), 0);
  const b = el(0); Ed.late(b, "k", cm, 1); eq("made anew: the same height at once", b.style.minHeight, "260px");
  seen([{ target: b }]); later(); eq("let go later", b.style.minHeight, "");
  let done = null; const c = el(0); Ed.late(c, "k", cm, f => { done = f; }); eq("held until it is filled", c.style.minHeight, "260px");
  done(); eq("filled", c.style.minHeight, "");
  const d = el(0); Ed.late(d, "new", cm, () => {}, 90); eq("first time: the estimate", d.style.minHeight, "90px");
  const e = el(30); Ed.late(e, "k", cm, 0); eq("content is in: nothing held", e.style.minHeight, undefined);
  for (let i = 0; i < 500; i++) Ed.capSet(Ed._lateH, "x" + i, [1, 1]); eq("bounded", Ed._lateH.size, 400);

  // text that is not shown: the next letter that is
  const Z = { left: 0, right: 0, top: 0, bottom: 0 }, q = t => ({ left: 5, right: 5, top: t, bottom: t + 20 });
  const dv = { update() {}, coordsAt: p => p > 20 && p < 40 ? Z : p >= 100 ? Z : q(p) };
  const v = { scrollDOM: { scrollTop: 0 }, docView: dv, state: { doc: { lineAt: p => p < 100 ? { from: 0, to: 60 } : { from: 100, to: 120 } } }, measure() {} };
  Ed.scrollKeep(v);
  eq("seen: as it is", dv.coordsAt(10, 1).top, 10); eq("hidden: the letter behind", dv.coordsAt(35, 1).top, 40); eq("hidden: the letter before", dv.coordsAt(23, 1).top, 20);
  eq("a whole line hidden", dv.coordsAt(110, 1), Z);
  return out.length ? out.join("; ") : "OK";
})()"#;

#[test]
fn late_parts_keep_their_height_and_hidden_text_has_a_place() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate("var window = {}; var document = { addEventListener() {} }; var CENSUS_ON = false; var ResizeObserver, setTimeout;");
    ctx.evaluate(&ui("editor.js"));
    if let Some(e) = ctx.exception() { panic!("editor.js did not load: {}", e.to_str()); }
    let r = ctx.evaluate(LATE_CHECKS).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = ctx.exception() { panic!("checks threw: {}", e.to_str()); }
    assert_eq!(r, "OK", "late parts");
}
