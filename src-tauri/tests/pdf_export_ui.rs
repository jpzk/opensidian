// SPDX-License-Identifier: GPL-3.0-or-later
//! PDF export modal: the REAL ui/pdfexport.js runs in JavaScriptCore with a
//! small DOM stub. It opens with the reference defaults, follows the toggles
//! and slider, and invokes `export_pdf` with the selected options.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn ctx() -> javascriptcore::Context {
    ctx_seed("{}")
}

fn ctx_seed(seed: &str) -> javascriptcore::Context {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let src = std::fs::read_to_string(root.join("ui/pdfexport.js")).unwrap();
    let html = std::fs::read_to_string(root.join("ui/index.html")).unwrap();
    // Structural pins: the modal has the controls in the reference order.
    let order = [
        "id=\"pdf-title\"", "id=\"pdf-size\"", "id=\"pdf-landscape\"", "id=\"pdf-margin\"", "id=\"pdf-scale\"",
        "id=\"pdf-more-toggle\"", "id=\"pdf-font-size\"", "id=\"pdf-page-numbers\"", "id=\"pdf-keep-headings\"",
        "id=\"pdf-neutral-colors\"", "id=\"pdf-mermaid-align\"", "id=\"pdf-open-after\"",
    ];
    let mut at = 0;
    for mark in order {
        let p = html[at..].find(mark).unwrap_or_else(|| panic!("missing {mark} after byte {at}"));
        at += p + mark.len();
    }
    let c = javascriptcore::Context::new();
    let mock = r#"
var window = {};
var __ls = __LS_SEED__;
var __listeners = {};
var __els = {};
function El(id, tag) {
  this.id = id; this.tagName = tag || "DIV"; this.hidden = false; this.textContent = "";
  this.value = ""; this.disabled = false; this.attrs = {}; this.offsetParent = {};
  this.listeners = {};
  this.style = { props: {}, setProperty: function (k, v) { this.props[k] = String(v); } };
  var set = new Set();
  this.classList = {
    add: function (c) { set.add(c); }, remove: function (c) { set.delete(c); },
    contains: function (c) { return set.has(c); },
    toggle: function (c, on) { if (on === undefined) { if (set.has(c)) set.delete(c); else set.add(c); }
                               else if (on) set.add(c); else set.delete(c); }
  };
  this.addEventListener = function (t, f) { (this.listeners[t] = this.listeners[t] || []).push(f); };
  this.setAttribute = function (k, v) { this.attrs[k] = String(v); };
  this.getAttribute = function (k) { return this.attrs[k]; };
  this.focus = function () { document.activeElement = this; };
  this.querySelectorAll = function () { return []; };
}
function el(id, tag) { var e = __els[id] = new El(id, tag); return e; }
el("pdfbox").hidden = true;
el("pdfcard");
el("pdftitle", "DIV");
el("pdfdesc");
el("pdf-title", "BUTTON").classList.add("on");
el("pdf-size", "SELECT");
el("pdf-landscape", "BUTTON");
el("pdf-margin", "SELECT");
el("pdf-scale", "INPUT");
el("pdf-scale-v", "SPAN");
el("pdf-more-toggle", "BUTTON");
el("pdf-more-body"); __els["pdf-more-body"].hidden = true;
el("pdf-font-size", "INPUT");
el("pdf-font-size-v", "SPAN");
el("pdf-page-numbers", "BUTTON");
el("pdf-keep-headings", "BUTTON");
el("pdf-neutral-colors", "BUTTON");
el("pdf-mermaid-align", "SELECT");
el("pdf-open-after", "BUTTON");
el("pdf-cancel", "BUTTON");
el("pdf-export", "BUTTON");
el("pdfx", "BUTTON");
el("notice");
__els["pdf-size"].value = "A4";
__els["pdf-margin"].value = "Normal";
__els["pdf-mermaid-align"].value = "left";
__els["pdf-scale"].min = "10"; __els["pdf-scale"].max = "200"; __els["pdf-scale"].value = "100";
__els["pdf-font-size"].min = "8"; __els["pdf-font-size"].max = "24"; __els["pdf-font-size"].value = "14";
var document = {
  readyState: "complete", activeElement: null,
  getElementById: function (id) { return __els[id] || null; },
  addEventListener: function (t, f) { (__listeners[t] = __listeners[t] || []).push(f); }
};
function setTimeout(fn) { return 0; }
function clearTimeout() {}
window.I18N = { t: function (id, args) {
  if (id === "pdf-export-desc") return 'Esporta "' + args.name + '" in PDF con le seguenti impostazioni.';
  if (id === "pdf-export-done") return 'Esportato in ' + args.path;
  if (id === "pdf-export-error") return 'Esportazione PDF non riuscita: ' + args.error;
  return id;
} };
var I18N = window.I18N;
window.say = function (msg, tag) { window.__notice = msg; window.__noticeTag = tag; };
window.__TAURI__ = { core: { invoke: function (cmd, args) {
  if (cmd === "ls_get") return Promise.resolve(Object.prototype.hasOwnProperty.call(__ls, args.key) ? __ls[args.key] : null);
  if (cmd === "ls_set") { __ls[args.key] = args.value; window.__lsCall = { cmd: cmd, args: args }; return Promise.resolve(null); }
  window.__call = { cmd: cmd, args: args };
  return Promise.resolve("folder/Nota di prova.pdf");
} } };
"#.replace("__LS_SEED__", seed);
    c.evaluate(&mock);
    c.evaluate(&src);
    if let Some(e) = c.exception() {
        panic!("pdfexport.js did not load: {}", e.to_str());
    }
    c
}

fn ev(c: &javascriptcore::Context, js: &str) -> String {
    let v = c.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() {
        panic!("{js}: {}", e.to_str());
    }
    v
}

#[test]
fn modal_opens_with_reference_defaults_and_invokes_export() {
    let c = ctx();
    ev(&c, "document.activeElement = __els['pdf-cancel']");
    ev(&c, r#"window.openPdfExport("folder/Nota di prova.md")"#);
    assert_eq!(ev(&c, "__els.pdfbox.hidden"), "false", "modal must open");
    assert_eq!(
        ev(&c, "__els.pdfdesc.textContent"),
        "Esporta \"Nota di prova\" in PDF con le seguenti impostazioni.",
        "description shows the note basename"
    );
    assert_eq!(ev(&c, "__els['pdf-title'].classList.contains('on')"), "true", "title toggle defaults ON");
    assert_eq!(ev(&c, "__els['pdf-title'].attrs['aria-checked']"), "true");
    assert_eq!(ev(&c, "__els['pdf-landscape'].classList.contains('on')"), "false", "landscape defaults OFF");
    assert_eq!(ev(&c, "__els['pdf-size'].value"), "A4");
    assert_eq!(ev(&c, "__els['pdf-margin'].value"), "Normal");
    assert_eq!(ev(&c, "__els['pdf-scale'].value"), "100");
    assert_eq!(ev(&c, "__els['pdf-scale'].style.props['--pdf-range']"), "47.37%", "slider fill at 100 on the 10..200 track");
    assert_eq!(ev(&c, "__els['pdf-scale-v'].textContent"), "100");
    assert_eq!(ev(&c, "__els['pdf-font-size'].value"), "14");
    assert_eq!(ev(&c, "__els['pdf-font-size-v'].textContent"), "14");
    assert_eq!(ev(&c, "__els['pdf-font-size'].style.props['--pdf-range']"), "37.50%", "font slider fill at 14 on the 8..24 track");
    assert_eq!(ev(&c, "__els['pdf-page-numbers'].classList.contains('on')"), "true", "page numbers default ON");
    assert_eq!(ev(&c, "__els['pdf-keep-headings'].classList.contains('on')"), "true", "keep headings default ON");
    assert_eq!(ev(&c, "__els['pdf-neutral-colors'].classList.contains('on')"), "false", "neutral colours default OFF");
    assert_eq!(ev(&c, "__els['pdf-mermaid-align'].value"), "left", "Mermaid diagrams default to left alignment");
    assert_eq!(ev(&c, "__els['pdf-open-after'].classList.contains('on')"), "false", "open after export defaults OFF");
    assert_eq!(ev(&c, "__els['pdf-more-body'].hidden"), "true", "more options start collapsed");
    assert_eq!(ev(&c, "__els['pdf-more-toggle'].attrs['aria-expanded']"), "false");

    // change options through the real controls
    ev(&c, "__els['pdf-landscape'].listeners.click[0]()");
    assert_eq!(ev(&c, "__els['pdf-landscape'].classList.contains('on')"), "true");
    ev(&c, "__els['pdf-size'].value = 'Letter'");
    ev(&c, "__els['pdf-margin'].value = 'None'");
    ev(&c, "__els['pdf-scale'].value = '80'; __els['pdf-scale'].listeners.input[0]()");
    assert_eq!(ev(&c, "__els['pdf-scale'].style.props['--pdf-range']"), "36.84%");
    assert_eq!(ev(&c, "__els['pdf-scale-v'].textContent"), "80");
    assert_eq!(ev(&c, "window.__lsCall && window.__lsCall.cmd"), "ls_set", "changing a toggle saves the options");
    assert_eq!(ev(&c, "window.__lsCall.args.key"), "opensidian.pdf-export-options");

    // click the primary button: the command receives the chosen options
    ev(&c, "__els['pdf-export'].listeners.click[0]()");
    assert_eq!(ev(&c, "JSON.stringify(window.__call)"),
        r#"{"cmd":"export_pdf","args":{"name":"folder/Nota di prova.md","opts":{"include_title":true,"page_size":"Letter","landscape":true,"margin":"None","scale":80,"font_size":14,"page_numbers":true,"keep_headings":true,"neutral_colors":false,"mermaid_center":false,"open_after_export":false}}}"#);
    // let await/resume run
    ev(&c, "0");
    assert_eq!(ev(&c, "__els.pdfbox.hidden"), "true", "modal closes on success");
    assert_eq!(ev(&c, "document.activeElement === __els['pdf-cancel']"), "true", "focus returns to the opener after export");
    assert!(ev(&c, "window.__notice || ''").contains("folder/Nota di prova.pdf"), "success notice names the PDF");
}

#[test]
fn cancel_and_escape_close_without_invoking() {
    let c = ctx();
    ev(&c, r#"window.openPdfExport("Nota.md")"#);
    ev(&c, "__els['pdf-title'].listeners.click[0]()");
    assert_eq!(ev(&c, "__els['pdf-title'].classList.contains('on')"), "false", "toggle title OFF");
    ev(&c, "__els['pdf-cancel'].listeners.click[0]()");
    assert_eq!(ev(&c, "__els.pdfbox.hidden"), "true");
    assert_eq!(ev(&c, "typeof window.__call"), "undefined", "cancel must not export");
    ev(&c, r#"window.openPdfExport("Nota.md")"#);
    assert_eq!(ev(&c, "__els['pdf-title'].classList.contains('on')"), "false", "reopening remembers the options chosen before cancelling");
    ev(&c, "document.activeElement = __els['pdf-size']; __listeners.keydown[0]({key:'Escape', preventDefault:function(){}});");
    assert_eq!(ev(&c, "__els.pdfbox.hidden"), "true", "Escape closes");
}

#[test]
fn cancelled_save_dialog_keeps_modal_open() {
    let c = ctx();
    ev(&c, "window.__TAURI__.core.invoke = function (cmd, args) { window.__call = { cmd: cmd, args: args }; return Promise.resolve(null); }");
    ev(&c, r#"window.openPdfExport("Nota.md")"#);
    ev(&c, "__els['pdf-export'].listeners.click[0]()");
    ev(&c, "0");
    assert_eq!(ev(&c, "__els.pdfbox.hidden"), "false", "a cancelled save dialog leaves the modal open");
    assert_eq!(ev(&c, "__els['pdf-export'].disabled"), "false", "export button is usable again");
    assert_eq!(ev(&c, "__els['pdf-cancel'].disabled"), "false", "cancel button is usable again");
    assert_eq!(ev(&c, "__els['pdf-export'].textContent"), "pdf-export-submit", "button label is not left as Exporting");
    assert_eq!(ev(&c, "window.__notice || ''"), "", "no notice for a cancelled dialog");
    // a second click invokes again and the modal still closes on a chosen path
    ev(&c, "window.__TAURI__.core.invoke = function (cmd, args) { window.__call = { cmd: cmd, args: args }; return Promise.resolve('/tmp/Nota.pdf'); }");
    ev(&c, "__els['pdf-export'].listeners.click[0]()");
    ev(&c, "0");
    assert_eq!(ev(&c, "__els.pdfbox.hidden"), "true", "a chosen path closes the modal");
    assert!(ev(&c, "window.__notice || ''").contains("/tmp/Nota.pdf"));
}

#[test]
fn more_options_panel_expands_and_sends_its_values() {
    let c = ctx();
    ev(&c, r#"window.openPdfExport("Nota.md")"#);
    // the panel is an accordion that opens and closes
    ev(&c, "__els['pdf-more-toggle'].listeners.click[0]()");
    assert_eq!(ev(&c, "__els['pdf-more-body'].hidden"), "false", "more options open");
    assert_eq!(ev(&c, "__els['pdf-more-toggle'].attrs['aria-expanded']"), "true");
    ev(&c, "__els['pdf-more-toggle'].listeners.click[0]()");
    assert_eq!(ev(&c, "__els['pdf-more-body'].hidden"), "true", "more options close");
    assert_eq!(ev(&c, "__els['pdf-more-toggle'].attrs['aria-expanded']"), "false");
    // change every option in the panel
    ev(&c, "__els['pdf-font-size'].value = '18'; __els['pdf-font-size'].listeners.input[0]()");
    assert_eq!(ev(&c, "__els['pdf-font-size'].style.props['--pdf-range']"), "62.50%");
    assert_eq!(ev(&c, "__els['pdf-font-size-v'].textContent"), "18");
    ev(&c, "__els['pdf-page-numbers'].listeners.click[0]()");
    ev(&c, "__els['pdf-keep-headings'].listeners.click[0]()");
    ev(&c, "__els['pdf-neutral-colors'].listeners.click[0]()");
    ev(&c, "__els['pdf-mermaid-align'].value = 'center'; __els['pdf-mermaid-align'].listeners.change[0]()");
    ev(&c, "__els['pdf-open-after'].listeners.click[0]()");
    assert_eq!(ev(&c, "__els['pdf-page-numbers'].classList.contains('on')"), "false");
    assert_eq!(ev(&c, "__els['pdf-keep-headings'].classList.contains('on')"), "false");
    assert_eq!(ev(&c, "__els['pdf-neutral-colors'].classList.contains('on')"), "true");
    assert_eq!(ev(&c, "__els['pdf-mermaid-align'].value"), "center");
    assert_eq!(ev(&c, "__els['pdf-open-after'].classList.contains('on')"), "true");
    ev(&c, "__els['pdf-export'].listeners.click[0]()");
    assert_eq!(ev(&c, "JSON.stringify(window.__call.args.opts)"),
        r#"{"include_title":true,"page_size":"A4","landscape":false,"margin":"Normal","scale":100,"font_size":18,"page_numbers":false,"keep_headings":false,"neutral_colors":true,"mermaid_center":true,"open_after_export":true}"#);
    ev(&c, "0");
    // reopening remembers the options and collapses the panel again
    ev(&c, r#"window.openPdfExport("Nota.md")"#);
    assert_eq!(ev(&c, "__els['pdf-font-size'].value"), "18");
    assert_eq!(ev(&c, "__els['pdf-page-numbers'].classList.contains('on')"), "false");
    assert_eq!(ev(&c, "__els['pdf-keep-headings'].classList.contains('on')"), "false");
    assert_eq!(ev(&c, "__els['pdf-neutral-colors'].classList.contains('on')"), "true");
    assert_eq!(ev(&c, "__els['pdf-mermaid-align'].value"), "center");
    assert_eq!(ev(&c, "__els['pdf-open-after'].classList.contains('on')"), "true");
    assert_eq!(ev(&c, "__els['pdf-more-body'].hidden"), "true");
    assert_eq!(ev(&c, "JSON.stringify(__ls['opensidian.pdf-export-options'])"),
        r#"{"include_title":true,"page_size":"A4","landscape":false,"margin":"Normal","scale":100,"font_size":18,"page_numbers":false,"keep_headings":false,"neutral_colors":true,"mermaid_center":true,"open_after_export":true}"#);
}

#[test]
fn saved_options_are_restored_and_bad_values_fall_back_to_defaults() {
    let c = ctx_seed(r#"{"opensidian.pdf-export-options":{"include_title":false,"page_size":"Legal","landscape":true,"margin":"Minimal","scale":80,"font_size":18,"page_numbers":false,"keep_headings":false,"neutral_colors":true,"mermaid_center":true,"open_after_export":true}}"#);
    ev(&c, "0"); // let the ls_get promise resolve
    ev(&c, r#"window.openPdfExport("Nota.md")"#);
    assert_eq!(ev(&c, "__els['pdf-title'].classList.contains('on')"), "false", "saved include-title");
    assert_eq!(ev(&c, "__els['pdf-size'].value"), "Legal", "saved page size");
    assert_eq!(ev(&c, "__els['pdf-landscape'].classList.contains('on')"), "true", "saved landscape");
    assert_eq!(ev(&c, "__els['pdf-margin'].value"), "Minimal", "saved margin");
    assert_eq!(ev(&c, "__els['pdf-scale'].value"), "80", "saved scale");
    assert_eq!(ev(&c, "__els['pdf-scale-v'].textContent"), "80");
    assert_eq!(ev(&c, "__els['pdf-font-size'].value"), "18", "saved font size");
    assert_eq!(ev(&c, "__els['pdf-page-numbers'].classList.contains('on')"), "false", "saved page numbers");
    assert_eq!(ev(&c, "__els['pdf-keep-headings'].classList.contains('on')"), "false", "saved keep headings");
    assert_eq!(ev(&c, "__els['pdf-neutral-colors'].classList.contains('on')"), "true", "saved neutral colors");
    assert_eq!(ev(&c, "__els['pdf-mermaid-align'].value"), "center", "saved Mermaid alignment");
    assert_eq!(ev(&c, "__els['pdf-open-after'].classList.contains('on')"), "true", "saved open after export");
    ev(&c, "__els['pdf-export'].listeners.click[0]()");
    assert_eq!(ev(&c, "JSON.stringify(window.__call.args.opts)"),
        r#"{"include_title":false,"page_size":"Legal","landscape":true,"margin":"Minimal","scale":80,"font_size":18,"page_numbers":false,"keep_headings":false,"neutral_colors":true,"mermaid_center":true,"open_after_export":true}"#);

    // corrupted or out-of-range stored values never break the modal
    let c = ctx_seed(r#"{"opensidian.pdf-export-options":{"include_title":"yes","page_size":"Bogus","landscape":1,"margin":"Wide","scale":999,"font_size":1,"page_numbers":null,"keep_headings":false,"neutral_colors":"no","mermaid_center":"yes","open_after_export":"yes"}}"#);
    ev(&c, "0");
    ev(&c, r#"window.openPdfExport("Nota.md")"#);
    assert_eq!(ev(&c, "__els['pdf-title'].classList.contains('on')"), "true");
    assert_eq!(ev(&c, "__els['pdf-size'].value"), "A4");
    assert_eq!(ev(&c, "__els['pdf-landscape'].classList.contains('on')"), "false");
    assert_eq!(ev(&c, "__els['pdf-margin'].value"), "Normal");
    assert_eq!(ev(&c, "__els['pdf-scale'].value"), "200", "scale clamps to the slider range");
    assert_eq!(ev(&c, "__els['pdf-font-size'].value"), "8", "font size clamps to the slider range");
    assert_eq!(ev(&c, "__els['pdf-page-numbers'].classList.contains('on')"), "true");
    assert_eq!(ev(&c, "__els['pdf-keep-headings'].classList.contains('on')"), "false", "the one valid boolean is kept");
    assert_eq!(ev(&c, "__els['pdf-neutral-colors'].classList.contains('on')"), "false");
    assert_eq!(ev(&c, "__els['pdf-mermaid-align'].value"), "left", "bad Mermaid alignment falls back to left");
    assert_eq!(ev(&c, "__els['pdf-open-after'].classList.contains('on')"), "false");
}
