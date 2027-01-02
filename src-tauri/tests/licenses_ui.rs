// SPDX-License-Identifier: GPL-3.0-or-later
//! #727 Settings › Licenses: the REAL ui/licenses.js, run in JavaScriptCore (webkit2gtk's own engine,
//! as tests/navkeys.rs) on a small stand-in for the DOM. The list is one Tab stop with a roving
//! tabindex, and a load that failed is shown in the error style. Real focus, scrolling and the
//! right-to-left page are the harness phase `licenses`.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};

const DOM: &str = r##"
var window = globalThis, settingsOpen = true, sPane = "licenses", focused = null, seen = [], frames = [], mouse = false;
function El(tag) {
  this.tag = tag; this.className = ""; this.kids = []; this.up = null; this.style = {}; this.attrs = {}; this.tabIndex = -1; this.hidden = false; this.text = "";
  var me = this, has = function (c) { return me.className.split(" ").indexOf(c) >= 0; };
  this.classList = { contains: has, add: function (c) { if (!has(c)) me.className += " " + c; },
    remove: function (c) { me.className = me.className.split(" ").filter(function (x) { return x !== c; }).join(" "); } };
}
El.prototype = {
  get textContent() { return this.text + this.kids.map(function (k) { return k.textContent; }).join(""); },
  set textContent(t) { this.kids = []; this.text = String(t); },
  appendChild(k) { k.up = this; this.kids.push(k); return k; },
  append() { for (var i = 0; i < arguments.length; i++) this.appendChild(arguments[i]); },
  after(k) { k.up = this.up; this.up.kids.splice(this.up.kids.indexOf(this) + 1, 0, k); },
  remove() { this.up.kids.splice(this.up.kids.indexOf(this), 1); },
  setAttribute(k, v) { this.attrs[k] = String(v); },
  matches(s) { return s === ":focus-visible" && focused === this && !mouse; },
  focus() { if (focused === this) return; if (focused && focused.onblur) focused.onblur(); focused = this; if (this.onfocus) this.onfocus(); },
  scrollIntoView() { seen.push(this); },
  find(c) { return this.kids.reduce(function (a, k) { return a.concat(k.classList.contains(c) ? [k] : [], k.find(c)); }, []); }
};
var page = new El("div"), answers = {};
var document = { createElement: function (t) { return new El(t); }, createTextNode: function (t) { var e = new El("#text"); e.text = t; return e; },
  getElementById: function () { return page; }, get activeElement() { return focused; } };
var Cur = { id: function () { return page; }, get active() { return focused; } };   // #763: ui/curdoc.js, one window
function requestAnimationFrame(f) { frames.push(f); }
function svgIconEl() { return new El("svg"); }
window.__TAURI__ = { core: { invoke: function (c) { return c in answers ? Promise.resolve(answers[c]) : Promise.reject("no " + c); } } };
function rowsOf() { return page.find("licrow"); }
function name(r) { return r ? r.kids[0].kids[0].kids[0].textContent : "-"; }
function stops() { return rowsOf().filter(function (r) { return r.tabIndex === 0; }).map(name).join(","); }
function press(k, mod) { var e = { key: k, stopped: false, preventDefault: function () { this.stopped = true; } }; if (mod) e[mod] = true; focused.onkeydown(e); return name(focused) + (e.stopped ? "!" : ""); }
function search(t) { var s = page.find("licsearch")[0]; s.value = t; s.oninput(); return stops(); }
function errors(root) { return root.find("cpb-err").map(function (e) { return e.attrs.role + ":" + e.textContent; }).join("|"); }
"##;

struct Page(javascriptcore::Context);

impl Page {
    fn new(setup: &str) -> Page {
        let p = Page(javascriptcore::Context::new());
        p.js(DOM);
        p.js(include_str!("../../ui/licenses.js"));
        p.js(setup);
        p.js("__osLicenses.build(page)");   // the promise settles before the next js()
        p
    }
    fn js(&self, src: &str) -> String {
        let v = self.0.evaluate(src);
        if let Some(e) = self.0.exception() {
            panic!("{}: {}", e.to_str(), src.lines().next().unwrap_or(""));
        }
        v.map(|v| v.to_str().to_string()).unwrap_or_default()
    }
}

const FIVE: &str = r#"answers.licenses_list = ["ant", "bee", "cat", "dog", "bear"].map(function (n, i) { return { id: i, name: n, version: "1", license: "MIT", origin: "npm" }; });"#;

#[test]
fn the_list_is_one_tab_stop_and_the_keys_move_over_the_shown_rows() {
    let p = Page::new(FIVE);
    assert_eq!(p.js("rowsOf().length"), "5");
    assert_eq!(p.js("stops()"), "ant", "only the first row is a Tab stop");
    p.js("rowsOf()[0].focus()");
    // (key, focused row, "!" = the key was taken)
    for (k, want) in [("ArrowDown", "bee!"), ("ArrowUp", "ant!"), ("ArrowUp", "ant!"), ("End", "bear!"), ("ArrowDown", "bear!"), ("Home", "ant!"), ("ArrowRight", "ant"), ("PageDown", "ant"), ("Tab", "ant")] {
        assert_eq!(p.js(&format!("press({k:?})")), want, "{k}");
        assert_eq!(p.js("stops()"), want.trim_end_matches('!'), "the Tab stop follows {k}");
    }
    for m in ["ctrlKey", "altKey", "metaKey", "shiftKey"] {
        assert_eq!(p.js(&format!("press('ArrowDown', {m:?})")), "ant", "{m}+ArrowDown is not ours");
    }
    // a search hides rows: the keys skip them, and a hidden row is never the Tab stop
    p.js("press('End'); press('ArrowUp')");
    assert_eq!(p.js("stops()"), "dog");
    assert_eq!(p.js("search('be')"), "bee", "the Tab stop was hidden: the first row shown takes over");
    p.js("rowsOf()[1].focus()");
    assert_eq!(p.js("press('ArrowDown')"), "bear!");
    assert_eq!(p.js("press('Home')"), "bee!");
    assert_eq!(p.js("search('zz')"), "", "no row, no Tab stop");
    assert_eq!(p.js("search('')"), "ant");
}

#[test]
fn a_row_reached_by_a_key_is_scrolled_into_view_and_has_the_ring() {
    let p = Page::new(FIVE);
    p.js("mouse = true; rowsOf()[0].focus()");
    assert_eq!(p.js("seen.length"), "0", "a mouse press must not move the row");
    p.js("press('End')");
    assert_eq!(p.js("name(seen[0]) + rowsOf()[4].classList.contains('lickey')"), "beartrue");
    // again after the layout, but only while the row still has the focus
    p.js("seen = []; frames.shift()()");
    assert_eq!(p.js("seen.map(name).join()"), "bear");
    p.js("press('Home'); seen = []; frames.splice(0, 1)[0]()");
    assert_eq!(p.js("seen.length"), "0", "the row before has lost the focus");
    assert_eq!(p.js("rowsOf()[4].classList.contains('lickey')"), "false");
}

#[test]
fn enter_and_space_open_the_focused_row() {
    let p = Page::new(&format!("{FIVE} answers.licenses_text = [{{ file: 'LICENSE', text: 'terms' }}];"));
    p.js("rowsOf()[0].focus(); press('ArrowDown'); press('Enter')");
    assert_eq!(p.js("rowsOf().map(function (r) { return r.attrs['aria-expanded']; }).join()"), "false,true,false,false,false");
    assert_eq!(p.js("page.find('lictext')[0].textContent"), "terms");
    assert_eq!(p.js("press('ArrowDown')"), "cat!", "the open text between two rows is no stop");
    p.js("press('ArrowUp'); press(' ')");
    assert_eq!(p.js("page.find('lictext').length"), "0");
}

#[test]
fn a_failed_load_is_shown_in_the_error_style() {
    let want = |c: &str| format!("alert:The licenses could not be read: no {c}");
    let p = Page::new("");
    assert_eq!(p.js("errors(page)"), want("licenses_list"), "the list");
    assert_eq!(p.js("page.find('sempty').length"), "0");
    let p = Page::new(FIVE);
    p.js("rowsOf()[0].onclick()");
    assert_eq!(p.js("errors(page.find('lictexts')[0])"), want("licenses_text"), "the text of a row");
    let css = include_str!("../../ui/style.css");
    assert!(css.lines().any(|l| l.starts_with(".cpb-err {") && l.contains("color: var(--text-error)")), "ui/style.css: .cpb-err has no error colour");
}
