// SPDX-License-Identifier: GPL-3.0-or-later
//! ONE menu icon system (ui/icons.js): the semantic key -> Lucide glyph table,
//! the shared 16 px / 1.75 stroke wrapper, the OMenu row renderer, and the
//! editor's six distinct Heading rows. Runs in JavaScriptCore, like the real
//! webview; no new crate.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

fn root() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..") }

fn read(rel: &str) -> String { std::fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}")) }

fn ev(ctx: &javascriptcore::Context, js: &str) -> String {
    match ctx.evaluate(js) {
        Some(v) => v.to_str().to_string(),
        None => String::new(),
    }
}

fn install_dom(ctx: &javascriptcore::Context) {
    ctx.evaluate(r##"
var window = { addEventListener() {}, removeEventListener() {} };
class ClassList {
  constructor(el) { this.el = el; }
  _set() { return new Set(String(this.el.className || "").split(/\s+/).filter(Boolean)); }
  _save(s) { this.el.className = [...s].join(" "); }
  add(...c) { const s = this._set(); c.forEach(x => s.add(x)); this._save(s); }
  remove(...c) { const s = this._set(); c.forEach(x => s.delete(x)); this._save(s); }
  contains(c) { return this._set().has(c); }
  toggle(c, f) { const s = this._set(); const on = f === undefined ? !s.has(c) : !!f; if (on) s.add(c); else s.delete(c); this._save(s); return on; }
}
class El {
  constructor(tag) {
    this.tagName = String(tag).toUpperCase(); this.children = []; this.parentNode = null;
    this.dataset = {}; this.style = {}; this._class = ""; this._text = ""; this._html = "";
    this.attrs = {}; this.classList = new ClassList(this);
  }
  get className() { return this._class; }
  set className(v) { this._class = String(v || ""); }
  get textContent() {
    if (this._text !== "" || !this.children.length) return this._text;
    return this.children.map(c => c.textContent).join("");
  }
  set textContent(v) { this._text = String(v == null ? "" : v); this._html = ""; this.children = []; }
  get innerHTML() { return this._html; }
  set innerHTML(v) { this._html = String(v == null ? "" : v); this._text = ""; this.children = []; }
  appendChild(c) { c.parentNode = this; this.children.push(c); return c; }
  addEventListener() {}
  remove() { if (this.parentNode) { const i = this.parentNode.children.indexOf(this); if (i >= 0) this.parentNode.children.splice(i, 1); this.parentNode = null; } }
  removeAttribute(k) { delete this.attrs[k]; }
  setAttribute(k, v) { this.attrs[k] = String(v); }
  setAttributeNS(_ns, k, v) { this.attrs[k] = String(v); }
  getAttribute(k) { return this.attrs[k]; }
  querySelector() { return null; }
  querySelectorAll() { return []; }
  contains(t) { return t === this || this.children.some(c => c.contains(t)); }
  getBoundingClientRect() { return { left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0 }; }
}
var document = {
  createElement: t => new El(t),
  createTextNode: t => { const e = new El("#text"); e.textContent = t; return e; },
  body: new El("body"),
  addEventListener() {}, removeEventListener() {},
};
"##);
}

#[test]
fn menu_icon_registry_covers_every_requested_mapping() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate("var window = {}; var document = { createElement() { throw new Error('DOM not expected'); } };");
    ctx.evaluate(&read("ui/icons.js"));
    if let Some(e) = ctx.exception() { panic!("ui/icons.js did not load: {}", e.to_str()); }

    let mappings: &[(&str, &str)] = &[
        ("newNote", "square-pen"), ("newFolder", "folder-open"), ("newCanvas", "layout-dashboard"),
        ("newBase", "layout-list"), ("tag", "tag"), ("properties", "tags"),
        ("openInNewTab", "file-plus"), ("openToRight", "separator-vertical"), ("bookmark", "bookmark"),
        ("fileVersionHistory", "file-clock"), ("rename", "pen-line"), ("delete", "trash"),
        ("readingView", "book-open"), ("sourceMode", "code-xml"), ("splitRight", "separator-vertical"),
        ("splitDown", "separator-horizontal"), ("moveFileTo", "folder-tree"), ("backlinksInDocument", "link"),
        ("mergeFile", "git-merge"), ("addFileProperty", "circle-plus"), ("exportPdf", "file-down"),
        ("find", "file-search"), ("replace", "file-search"), ("findAndReplace", "file-search"),
        ("copyPath", "clipboard"), ("openLinkedView", "link-interlocked"), ("revealFileInNavigation", "folder-open"),
        ("addLink", "link-interlocked"), ("addExternalLink", "external-link"), ("format", "paintbrush"),
        ("bold", "bold"), ("italic", "italic"), ("strikethrough", "strikethrough"), ("highlight", "highlighter"),
        ("code", "code-xml"), ("math", "sigma"), ("comment", "percent"), ("clearFormatting", "eraser"),
        ("bulletList", "list"), ("numberedList", "list-ordered"), ("taskList", "square-check-big"),
        ("heading1", "heading-1"), ("heading2", "heading-2"), ("heading3", "heading-3"),
        ("heading4", "heading-4"), ("heading5", "heading-5"), ("heading6", "heading-6"),
        ("bodyText", "text-align-start"), ("quote", "quote"), ("footnote", "file-pen-line"),
        ("table", "table"), ("callout", "quote"), ("horizontalRule", "minus"), ("codeBlock", "code"),
        ("mathBlock", "square-sigma"), ("pasteAsPlainText", "clipboard-type"), ("selectAll", "square-dashed"),
    ];
    for (key, want) in mappings {
        let got = ev(&ctx, &format!("menuIconName({})", serde_json::to_string(key).unwrap()));
        assert_eq!(got, *want, "menu icon {key}");
    }
    if let Some(e) = ctx.exception() { panic!("mapping check failed: {}", e.to_str()); }

    let unknown = ev(&ctx, "menuIcon('nope')");
    assert_eq!(unknown, "", "unknown semantic key renders no box");
    let delete_svg = ev(&ctx, "menuIcon('delete')");
    assert!(delete_svg.contains(r#"width="16""#), "{delete_svg}");
    assert!(delete_svg.contains(r#"height="16""#), "{delete_svg}");
    assert!(delete_svg.contains(r#"stroke-width="1.75""#), "{delete_svg}");
    assert!(delete_svg.contains("os-lucide-icon"), "{delete_svg}");
    assert!(delete_svg.contains("lucide-trash"), "{delete_svg}");

    let missing = ev(&ctx, r#"Object.keys(MENU_ICON).filter(k => !SVG_ICON["lucide-" + MENU_ICON[k]]).join(",")"#);
    assert_eq!(missing, "", "MENU_ICON keys without registered Lucide geometry");
    let n = ev(&ctx, "Object.keys(MENU_ICON).length");
    assert!(n.parse::<u32>().unwrap() > 100, "only {n} semantic menu keys");
}

#[test]
fn omenu_row_uses_the_shared_icon_element_and_keeps_its_title() {
    let ctx = javascriptcore::Context::new();
    install_dom(&ctx);
    ctx.evaluate(&read("ui/icons.js"));
    ctx.evaluate(&read("ui/menu.js"));
    if let Some(e) = ctx.exception() { panic!("menu.js did not load: {}", e.to_str()); }

    let out = ev(&ctx, r#"(function () {
      const b = OMenu.shell();
      const d = b.item({ title: "Delete", icon: "delete" });
      const icons = d.children.filter(c => c.classList.contains("menu-item-icon"));
      const title = d.children.filter(c => c.classList.contains("menu-item-title"));
      return JSON.stringify({
        text: d.textContent,
        hasSvg: icons.length === 1 && icons[0].innerHTML.indexOf("<svg") >= 0,
        cls: icons.length === 1 ? icons[0].innerHTML : "",
        title: title.length === 1 ? title[0].textContent : "",
      });
    })()"#);
    if let Some(e) = ctx.exception() { panic!("OMenu row check failed: {}", e.to_str()); }
    let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad JSON {out:?}: {e}"));
    assert_eq!(v["text"], "Delete", "row textContent is the bare title: {v}");
    assert_eq!(v["title"], "Delete");
    assert_eq!(v["hasSvg"], true, "row icon must be an svg: {v}");
    let cls = v["cls"].as_str().unwrap_or("");
    assert!(cls.contains("os-lucide-icon"), "{cls}");
    assert!(cls.contains(r#"width="16""#), "{cls}");
    assert!(cls.contains(r#"stroke-width="1.75""#), "{cls}");

    let el = ev(&ctx, r#"(function () {
      const s = menuIconEl("rename");
      const empty = menuIconEl("nope");
      return JSON.stringify({ cls: s.className, html: s.innerHTML, emptyHtml: empty.innerHTML });
    })()"#);
    let e: serde_json::Value = serde_json::from_str(&el).unwrap();
    assert_eq!(e["cls"], "menu-item-icon os-menu-icon");
    assert!(e["html"].as_str().unwrap_or("").contains("<svg"), "{e}");
    assert_eq!(e["emptyHtml"], "", "unknown key renders an empty span, never a broken box");
}

#[test]
fn editor_heading_rows_are_six_distinct_iconised_entries() {
    let ctx = javascriptcore::Context::new();
    install_dom(&ctx);
    ctx.evaluate("var I18N = { m: s => s, tk: (id, fb) => fb }; var navigator = { platform: 'Linux' };");
    ctx.evaluate(&read("ui/icons.js"));
    ctx.evaluate(&read("ui/edmenu.js"));
    if let Some(e) = ctx.exception() { panic!("edmenu.js did not load: {}", e.to_str()); }

    let out = ev(&ctx, r#"(function () {
      const rows = EdMenu.rows(null, "", false, null);
      const par = rows.find(r => r && r.title === "Paragraph");
      if (!par || !Array.isArray(par.sub)) return JSON.stringify({ err: "no Paragraph submenu" });
      const hs = par.sub.filter(r => r && /^Heading [1-6]$/.test(r.title));
      return JSON.stringify(hs.map(r => ({ title: r.title, key: r.icon, lucide: menuIconName(r.icon) })));
    })()"#);
    if let Some(e) = ctx.exception() { panic!("EdMenu rows check failed: {}", e.to_str()); }
    let v: Vec<serde_json::Value> = serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad JSON {out:?}: {e}"));
    assert_eq!(v.len(), 6, "heading rows: {v:?}");
    let mut titles = std::collections::BTreeSet::new();
    for (i, row) in v.iter().enumerate() {
        let n = i + 1;
        let title = format!("Heading {n}");
        assert_eq!(row["title"], title);
        assert_eq!(row["key"], format!("heading{n}"));
        assert_eq!(row["lucide"], format!("heading-{n}"));
        assert!(titles.insert(title), "duplicate heading title");
    }
}

#[test]
fn menu_builders_use_the_one_shared_icon_builder() {
    // The shared wrapper is the ONE way a menu row gets its glyph; no builder
    // hand-writes the icon span or injects raw svg into a row.
    for rel in ["ui/main.js", "ui/edmenu.js", "ui/props.js", "ui/plugins/canvas-menus.js"] {
        let src = read(rel);
        assert!(!src.contains(r#"className = "menu-item-icon os-menu-icon""#), "{rel}: hand-written menu icon span");
        assert!(!src.contains(r#"className = "os-menu-icon""#), "{rel}: hand-written menu icon span");
    }
    let main = read("ui/main.js");
    for key in ["newNote", "newFolder", "newCanvas", "newBase", "tag", "bookmark", "rename", "copyPath"] {
        assert!(main.contains(&format!("\"{key}\"")), "ui/main.js never routes semantic menu icon {key}");
    }
    assert!(main.contains("menuIconEl(icon)"), "ui/main.js menu row builders must use menuIconEl");
    let ed = read("ui/edmenu.js");
    assert!(ed.contains("menu-heading-\" + n"), "ui/edmenu.js heading rows must use the menu-heading-N ids");
}
