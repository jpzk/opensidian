// SPDX-License-Identifier: GPL-3.0-or-later
//! ONE menu icon system (ui/icons.js): the semantic key -> Lucide glyph table,
//! the shared 16 px / 1.75 stroke wrapper, the OMenu row renderer, and the
//! editor's six distinct Heading rows. Runs in JavaScriptCore, like the real
//! webview; no new crate.
#![cfg(target_os = "linux")]

#[path = "support/i18n_en.rs"]
mod i18n_en;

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
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    i18n_en::load(&ctx);
    ctx.evaluate("var window = {}; var document = { createElement() { throw new Error('DOM not expected'); } };");
    ctx.evaluate("globalThis.DOMParser = globalThis.DOMParser || function () {};");   // goal pr619-merge: develop's #604 snav block builds its XML parser at load
    ctx.evaluate(&read("ui/icons.js"));
    if let Some(e) = ctx.exception() { panic!("ui/icons.js did not load: {}", e.to_str()); }

    let mappings: &[(&str, &str)] = &[
        ("newNote", "edit"), ("newFolder", "folder-open"), ("newCanvas", "layout-dashboard"),
        ("newBase", "database"), ("tag", "tag"), ("tags", "tags"), ("properties", "tags"),
        ("openInNewTab", "file-plus"), ("openToRight", "separator-vertical"), ("bookmark", "bookmark"),
        ("fileVersionHistory", "history"), ("rename", "edit-3"), ("delete", "trash-2"),
        ("readingView", "book-open"), ("sourceMode", "code-2"), ("splitRight", "separator-vertical"),
        ("splitDown", "separator-horizontal"), ("moveFileTo", "folder-tree"), ("backlinksInDocument", "link"),
        ("mergeFile", "git-merge"), ("addFileProperty", "plus-circle"), ("exportPdf", "file-down"),
        ("find", "file-search"), ("replace", "file-search"), ("findAndReplace", "file-search"),
        ("copyPath", "clipboard"), ("openLinkedView", "link"), ("revealFileInNavigation", "folder-open"),
        ("addLink", "link"), ("addExternalLink", "external-link"), ("format", "paintbrush"),
        ("bold", "bold"), ("italic", "italic"), ("strikethrough", "strikethrough"), ("highlight", "highlighter"),
        ("code", "code-xml"), ("math", "sigma"), ("comment", "percent"), ("clearFormatting", "eraser"),
        ("bulletList", "list"), ("numberedList", "list-ordered"), ("taskList", "square-check-big"),
        ("heading1", "heading-1"), ("heading2", "heading-2"), ("heading3", "heading-3"),
        ("heading4", "heading-4"), ("heading5", "heading-5"), ("heading6", "heading-6"),
        ("bodyText", "text-align-start"), ("quote", "quote"), ("footnote", "file-pen-line"),
        ("table", "table"), ("callout", "quote"), ("horizontalRule", "minus"), ("codeBlock", "code"),
        ("mathBlock", "square-sigma"), ("pasteAsPlainText", "clipboard-type"), ("selectAll", "box-select"),
        // the newest requested mappings
        ("addAnnotation", "sticky-note"), ("canvasAddNote", "file-text"), ("canvasAddMedia", "file-image"),
        ("canvasCreateGroup", "group"), ("paragraph", "pilcrow"), ("insert", "list-plus"),
        ("openNewWindow", "picture-in-picture-2"), ("showInSystemExplorer", "arrow-up-right"),
        ("propTags", "tags"),
        // goal pr619-merge: the Templater folder row (#620, merged after this PR was opened)
        ("newNoteFromTemplate", "copy"),
        // goal pr619-2 all-menus: every row wears the svg class stock 1.13.7 shows on it (black-box DOM census,
        // class names only); renamed upstream names (edit-3, code-2, plus-circle, box-select, grid, globe-2) are
        // the 1.94.0 alias files, same geometry as their canonical names
        ("copy", "copy"), ("makeCopy", "files"), ("paste", "clipboard-check"), ("edit", "edit"), ("editLabel", "edit"),
        ("snapGrid", "grid"), ("openInDefaultApp", "arrow-up-right"), ("openLinkInDefaultBrowser", "globe-2"),
        ("convertFile", "file-input"), ("canvasAddCard", "sticky-note"), ("copyUrl", "link"), ("remove", "trash-2"),
        ("editLink", "text-cursor-input"), ("moveToNewWindow", "picture-in-picture"), ("removeImage", "image-minus"),
        ("searchInFolder", "folder-search"),
        // the settings left nav keeps its own #604 table (SNAV_ICON) — asserted by
        // the_settings_nav_keeps_its_604_glyphs below, not through MENU_ICON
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
    // goal pr619-merge: no whitespace text nodes between the glyph elements (a row's textContent stays its bare title)
    assert!(!delete_svg.contains("> <"), "whitespace between the svg elements: {delete_svg}");

    let missing = ev(&ctx, r#"Object.keys(MENU_ICON).filter(k => !SVG_ICON["lucide-" + MENU_ICON[k]]).join(",")"#);
    assert_eq!(missing, "", "MENU_ICON keys without registered Lucide geometry");
    assert_eq!(ev(&ctx, "String(Object.isFrozen(SVG_ICON))"), "true",
        "SVG_ICON must stay frozen so page code cannot swap or inject glyph geometry");
    let n = ev(&ctx, "Object.keys(MENU_ICON).length");
    assert!(n.parse::<u32>().unwrap() > 100, "only {n} semantic menu keys");
}

#[test]
fn omenu_row_uses_the_shared_icon_element_and_keeps_its_title() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    i18n_en::load(&ctx);
    install_dom(&ctx);
    ctx.evaluate("globalThis.DOMParser = globalThis.DOMParser || function () {};");   // goal pr619-merge: develop's #604 snav block builds its XML parser at load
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
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    i18n_en::load(&ctx);
    install_dom(&ctx);
    ctx.evaluate("var navigator = { platform: 'Linux' };");
    ctx.evaluate("globalThis.DOMParser = globalThis.DOMParser || function () {};");   // goal pr619-merge: develop's #604 snav block builds its XML parser at load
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

// ---------------------------------------------------------------- the file-selection menus
#[test]
fn the_file_selection_menu_labels_are_localized_in_every_locale() {
    let main = read("ui/main.js");
    // the file-selection menus paint their labels through I18N.m, never a raw literal
    for needle in [
        r#"item(I18N.m("Rename...")"#,
        r#"del(I18N.m("Delete"))"#,
        r#"I18N.m("Remove bookmark") : I18N.m("Bookmark...")"#,
        r#"I18N.m("Delete file")"#,
        r#"I18N.m("Move file to...")"#,
        r#"I18N.m("Open in new tab")"#,
        r#"I18N.m("Reveal file in navigation")"#,
        r#"I18N.m("Show in system explorer")"#,
    ] {
        assert!(main.contains(needle), "ui/main.js: a file-selection menu label is not localized ({needle})");
    }
    // ... and the labels they carry exist in EVERY locale
    for lang in ["en", "zh-CN", "ko", "ru", "es", "ja", "fr", "it", "de", "tr", "vi", "th", "id", "hi", "pt-BR", "ar", "fa", "he", "ur"] {
        let ftl = read(&format!("locales/{lang}/main.ftl"));
        for id in ["menu-rename-dots", "menu-bookmark", "menu-bookmark-dots", "menu-remove-bookmark",
                   "menu-delete", "menu-delete-file", "menu-move-file-to-dots", "menu-open-in-new-tab",
                   "menu-reveal-file-in-navigation"] {
            assert!(ftl.contains(&format!("\n{id} = ")), "{lang}: the {id} message is missing");
        }
    }
    // the canvas file card menu speaks the UI language too
    let canvas = read("ui/plugins/canvas-menus.js");
    assert!(canvas.contains(r#"item(bookmarked(d.file) ? I18N.m("Remove bookmark") : I18N.m("Bookmark")"#),
        "ui/plugins/canvas-menus.js: the canvas card menu's bookmark labels are not localized");
}

// ---------------------------------------------------------------- the danger rule
#[test]
fn every_trash_row_is_destructive_and_every_other_row_is_not() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    i18n_en::load(&ctx);
    ctx.evaluate("var window = {}; var document = { createElement() { throw new Error('DOM not expected'); } };");
    ctx.evaluate("globalThis.DOMParser = globalThis.DOMParser || function () {};");   // goal pr619-merge: develop's #604 snav block builds its XML parser at load
    ctx.evaluate(&read("ui/icons.js"));
    if let Some(e) = ctx.exception() { panic!("ui/icons.js did not load: {}", e.to_str()); }

    for key in ["delete", "remove"] {
        assert_eq!(ev(&ctx, &format!("menuIsDanger({})", serde_json::to_string(key).unwrap())), "true",
            "the {key} row must be a destructive row");
    }
    for key in ["rename", "bookmark", "removeBookmark", "newNote", "copyPath", "revert", "removeImage"] {   // goal pr619-2: stock 1.13.7 draws Remove image (image-minus) in normal ink
        assert_eq!(ev(&ctx, &format!("menuIsDanger({})", serde_json::to_string(key).unwrap())), "false",
            "the {key} row must not be a destructive row");
    }
    // the trash rows and only those carry the trash glyph
    assert_eq!(ev(&ctx, "menuIconName('delete')"), "trash-2");
    assert_eq!(ev(&ctx, "menuIconName('remove')"), "trash-2");
}

#[test]
fn the_destructive_rows_are_red_and_their_glyph_takes_the_row_ink() {
    // the row's TEXT is --text-error ink ...
    let style = read("ui/style.css");
    assert!(style.contains(".ctxmenu div.is-warning { color: var(--text-error, var(--accent-red)) }"),
        "the .ctxmenu warning row is not --text-error ink");
    // ... and so is its GLYPH (an icon with its own colour would stay grey)
    assert!(style.contains(".ctxmenu div.is-warning .os-menu-icon { color: inherit }"),
        "the .ctxmenu trash glyph does not take the row's red ink");
    let menu = read("ui/menu.css");
    assert!(menu.contains(".menu[data-om] .menu-item.is-warning { color: var(--text-error, var(--accent-red)) }"),
        "the OMenu warning row is not --text-error ink");
    let warn_icon = ".menu[data-om] .menu-item.is-warning .menu-item-icon { color: inherit }";
    let dis_icon = ".menu[data-om] .menu-item.is-disabled .menu-item-icon { color: var(--text-faint, var(--text-chrome-muted)) }";
    assert!(menu.contains(warn_icon),
        "the OMenu trash glyph does not take the row's red ink");
    let warn_pos = menu.find(warn_icon).expect("warning icon rule");
    let dis_pos = menu.find(dis_icon).expect("disabled icon rule");
    assert!(warn_pos > dis_pos,
        "the warning glyph rule must come after the disabled glyph rule, so a disabled Delete row still gets the warning ink");
    assert!(menu.contains("width: var(--icon-m, 16px); height: var(--icon-m, 16px);")
        && menu.contains("stroke-width: var(--icon-m-stroke-width, 1.75)"),
        "the OMenu icon slot must consume the shared icon tokens");
    // every surface asks the ONE table
    for rel in ["ui/main.js", "ui/menu.js", "ui/props.js", "ui/plugins/canvas-menus.js"] {
        assert!(read(rel).contains("menuIsDanger"), "{rel}: a menu surface does not ask the danger table");
    }
}

// ---------------------------------------------------------------- the editor submenus
#[test]
fn the_editor_submenu_headers_carry_their_own_glyphs() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    i18n_en::load(&ctx);
    install_dom(&ctx);
    ctx.evaluate("var navigator = { platform: 'Linux' };");
    ctx.evaluate("globalThis.DOMParser = globalThis.DOMParser || function () {};");   // goal pr619-merge: develop's #604 snav block builds its XML parser at load
    ctx.evaluate(&read("ui/icons.js"));
    ctx.evaluate(&read("ui/edmenu.js"));
    if let Some(e) = ctx.exception() { panic!("edmenu.js did not load: {}", e.to_str()); }

    let out = ev(&ctx, r#"(function () {
      const rows = EdMenu.rows(null, "", false, null);
      const pick = t => rows.find(r => r && r.title === t);
      const par = pick("Paragraph"), ins = pick("Insert");
      if (!par || !ins) return JSON.stringify({ err: "no Paragraph / Insert submenu" });
      return JSON.stringify({
        paragraph: { key: par.icon, lucide: menuIconName(par.icon) },
        insert: { key: ins.icon, lucide: menuIconName(ins.icon) },
      });
    })()"#);
    if let Some(e) = ctx.exception() { panic!("EdMenu rows check failed: {}", e.to_str()); }
    let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad JSON {out:?}: {e}"));
    assert_eq!(v["paragraph"]["key"], "paragraph", "{v}");
    assert_eq!(v["paragraph"]["lucide"], "pilcrow", "{v}");
    assert_eq!(v["insert"]["key"], "insert", "{v}");
    assert_eq!(v["insert"]["lucide"], "list-plus", "{v}");
}

// ---------------------------------------------------------------- the note properties
#[test]
fn the_note_properties_tags_use_the_shared_tags_glyph() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    i18n_en::load(&ctx);
    install_dom(&ctx);
    ctx.evaluate("var window = { addEventListener() {}, removeEventListener() {} }; var Ed = {};");
    ctx.evaluate("globalThis.DOMParser = globalThis.DOMParser || function () {};");   // goal pr619-merge: develop's #604 snav block builds its XML parser at load
    ctx.evaluate(&read("ui/icons.js"));
    ctx.evaluate(&read("ui/props-model.js"));
    ctx.evaluate(&read("ui/props.js"));
    if let Some(e) = ctx.exception() { panic!("props.js did not load: {}", e.to_str()); }

    let out = ev(&ctx, r#"(function () {
      const rows = [{ key: "tags", type: "tags", ok: true, value: ["one", "two"], raw: ": one" }];
      const block = window.Props.block(null, rows, true);
      const all = [];
      const walk = e => { for (const c of (e.children || [])) { all.push(c); walk(c); } };
      walk(block);
      const cls = x => String(x.className || "");
      const ic = all.find(x => cls(x).indexOf("metadata-property-icon") >= 0);
      const pills = all.filter(x => cls(x).indexOf("multi-select-pill-icon") >= 0);
      return JSON.stringify({
        icon: ic ? ic.innerHTML : "",
        pills: pills.map(p => p.innerHTML),
        text: block.textContent,
      });
    })()"#);
    if let Some(e) = ctx.exception() { panic!("props block check failed: {}", e.to_str()); }
    let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad JSON {out:?}: {e}"));
    let icon = v["icon"].as_str().unwrap_or("");
    assert!(icon.contains("lucide-tags"), "the property row's type glyph is not the shared tags glyph: {icon}");
    assert!(icon.contains(r#"stroke-width="1.75""#), "{icon}");
    let pills = v["pills"].as_array().expect("tag pills");
    assert_eq!(pills.len(), 2, "one glyph per tag value: {v}");
    for p in pills {
        let p = p.as_str().unwrap_or("");
        assert!(p.contains("lucide-tags"), "a tag value does not carry the shared tags glyph: {p}");
    }
    // the property menu's Delete row is a destructive row (red text AND red glyph)
    let props = read("ui/props.js");
    assert!(props.contains("if (menuIsDanger(icon)) it.className = \"is-warning\";"),
        "the property menu's Delete row is not a warning row");
}
#[test]
fn the_settings_nav_keeps_its_604_glyphs() {
    // goal pr619-merge (operator 2026-12-20): the menus take this PR's Lucide icons, the
    // Settings sidebar keeps develop's #604/#605 icons. So this test pins develop's
    // SNAV_ICON table (pane id -> lucide id, drawn by snavIconEl) instead of the PR's
    // settings* semantic keys / navIconEl, which were not merged.
    let ctx = javascriptcore::Context::new();
    ctx.evaluate(include_str!("../../ui/curdoc.js"));   // #763: `Cur`, the focused window
    i18n_en::load(&ctx);
    ctx.evaluate("var window = {}; var document = { createElement() { throw new Error('DOM not expected'); } }");
    ctx.evaluate("globalThis.DOMParser = globalThis.DOMParser || function () {};");   // goal pr619-merge: develop's #604 snav block builds its XML parser at load
    ctx.evaluate(&read("ui/icons.js"));
    if let Some(e) = ctx.exception() { panic!("ui/icons.js did not load: {}", e.to_str()); }

    let panes: &[(&str, &str)] = &[
        ("general", "lucide-sliders-horizontal"), ("appearance", "lucide-contrast"),
        ("interface", "lucide-panels-top-left"), ("editor", "lucide-pencil-line"),
        ("fileslinks", "lucide-link"), ("hotkeys", "lucide-keyboard"), ("keychain", "lucide-key-round"),
        ("core", "lucide-package"), ("community", "lucide-plug"), ("security", "lucide-shield-check"), ("licenses", "lucide-scale"),
        ("core-calendar", "lucide-calendar"), ("core-canvas", "lucide-layout-dashboard"),
        ("core-daily-notes", "lucide-file-text"), ("core-excalidraw", "lucide-pen-tool"),
        ("core-file-recovery", "lucide-rotate-ccw-clock"), ("core-templates", "lucide-copy"),
        ("agent", "lucide-workflow"), ("agentchat", "lucide-astroid"), ("core-bases", "lucide-database"),
    ];
    for (pane, glyph) in panes {
        let out = ev(&ctx, &format!("SNAV_ICON[{}]", serde_json::to_string(pane).unwrap()));
        assert_eq!(out, *glyph, "the settings nav entry {pane}");
        let has = ev(&ctx, &format!("String(!!SVG_ICON[{}])", serde_json::to_string(glyph).unwrap()));
        assert_eq!(has, "true", "the settings nav glyph {glyph} has no geometry");
    }
    assert_eq!(ev(&ctx, "SNAV_ICON_PLUGIN"), "lucide-puzzle", "a community plugin tab without an icon");
    assert_eq!(ev(&ctx, "String(Object.isFrozen(SNAV_ICON))"), "true", "SNAV_ICON must stay frozen");
    // both nav builders keep the #604 element builder
    assert!(read("ui/main.js").contains("d.insertBefore(snavIconEl(e.id), d.firstChild);"), "ui/main.js does not draw the #604 nav glyphs");
    assert!(read("ui/plugins/settings.js").contains("snavIconEl(pane)"), "ui/plugins/settings.js does not draw the #604 nav glyphs");
    assert!(!read("ui/icons.js").contains("const navIconEl"), "the PR's settings navIconEl was not merged");   // not "navIconEl =": develop's "const snavIconEl =" contains that substring
    // the nav slot is develop's 16 px box at the 1.75 stroke
    let style = read("ui/style.css");
    assert!(style.contains(".snavi-icon { display: inline-flex; flex: 0 0 auto; width: var(--icon-m, 16px); height: var(--icon-m, 16px); margin-inline-end: 8px; color: var(--icon-color, var(--text-muted)) }"),
        "the settings nav icon slot is not the shared box");
    assert!(style.contains(".snavi-icon > svg { width: var(--icon-m, 16px); height: var(--icon-m, 16px); stroke-width: var(--icon-m-stroke-width, 1.75) }"),
        "the settings nav glyph is not the 16 px / 1.75 stroke box");
}
/// #711: Agent ("agentchat") and Bases ("core-bases") had an options pane but no SNAV_ICON row, so the Settings
/// sidebar drew the community-plugin puzzle for them. Every pane in plugins/settings.js CORE_PANE needs its own row.
#[test]
fn every_core_plugin_pane_has_its_own_settings_nav_glyph() {
    let ctx = javascriptcore::Context::new();
    ctx.evaluate("var window = {}; var document = { createElement() { throw new Error('DOM not expected'); } }");
    ctx.evaluate("globalThis.DOMParser = globalThis.DOMParser || function () {};");
    ctx.evaluate(&read("ui/icons.js"));
    if let Some(e) = ctx.exception() { panic!("ui/icons.js did not load: {}", e.to_str()); }

    let settings = read("ui/plugins/settings.js");
    let body = settings.split("const CORE_PANE = {").nth(1).expect("CORE_PANE in ui/plugins/settings.js")
        .split('}').next().unwrap();
    // `key: "pane"` pairs: the pane id is the quoted text after each ": "
    let panes: Vec<&str> = body.split(": \"").skip(1).map(|s| s.split('"').next().unwrap()).collect();
    assert!(panes.len() >= 9, "CORE_PANE was not parsed: {panes:?}");
    assert!(panes.contains(&"agentchat") && panes.contains(&"core-bases"), "CORE_PANE lost Agent or Bases: {panes:?}");
    let mut seen = std::collections::BTreeSet::new();
    for pane in &panes {
        let key = serde_json::to_string(pane).unwrap();
        assert_eq!(ev(&ctx, &format!("String(Object.prototype.hasOwnProperty.call(SNAV_ICON, {key}))")), "true",
            "the core plugin pane {pane} has no SNAV_ICON row (it would draw the puzzle fallback)");
        let glyph = ev(&ctx, &format!("SNAV_ICON[{key}]"));
        assert_ne!(glyph, "lucide-puzzle", "the core plugin pane {pane} draws the community fallback");
        assert!(seen.insert(glyph.clone()), "two core plugin panes share {glyph}");
    }
}
/// #711 "use throughout": one glyph per feature on every surface that stands for the plugin itself.
#[test]
fn agent_and_bases_draw_their_711_glyph_on_every_surface() {
    assert!(read("ui/index.html").contains("data-i18n-title=\"agc-tab\" hidden><svg data-lucide=\"astroid\""), "the Agent sidebar tab");
    assert!(read("ui/agentchat.js").contains("tile.innerHTML = icon(\"astroid\")"), "the agent chat's new-session tile");
    assert!(read("ui/main.js").contains("b.innerHTML = lucideSvg(\"database\");"), "the Create new base ribbon button");
    assert!(read("ui/plugins/bases.js").contains("this.icon = \"lucide-database\";"), "the base view's icon");
}
