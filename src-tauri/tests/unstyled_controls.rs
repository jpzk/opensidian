// SPDX-License-Identifier: GPL-3.0-or-later
//! Design audit: no control falls back to the browser's own look.
//!
//! The app has no global `button` / `input` rule, so a control that no rule paints shows WebKit's grey button or
//! white field in every theme. `mod-cta` alone does not help: it is only painted inside some containers. This test
//! finds every `el("button" | "input" | "select" | "textarea", "<classes>")` in ui/ and wants a CSS rule that sets a
//! background for one of the control's OWN classes. A control that its container paints (`#ldcard .ldbtns button`)
//! is named in BY_CONTAINER, and that container rule must exist. Limits: it reads source, so it does not see
//! `createElement`, classes added later, or whether the painted colour fits the theme.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn ui() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui") }
fn read(p: &Path) -> String { std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display())) }

/// ui/*.<ext> and ui/plugins/**/*.<ext>, never ui/vendor.
fn files(ext: &str) -> Vec<PathBuf> {
    fn walk(d: &Path, ext: &str, deep: bool, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(d).unwrap_or_else(|e| panic!("{}: {e}", d.display())) {
            let p = e.expect("dir entry").path();
            if p.is_dir() {
                if deep { walk(&p, ext, true, out); }
            } else if p.extension().is_some_and(|x| x == ext) {
                out.push(p);
            }
        }
    }
    let mut v = Vec::new();
    walk(&ui(), ext, false, &mut v);
    walk(&ui().join("plugins"), ext, true, &mut v);
    v.sort();
    v
}

/// Classes that say what a button means, not how a rule finds it: painted only inside some container.
const GENERIC: &[&str] = &["mod-cta", "mod-cancel", "mod-warning", "mod-destructive", "mod-theirs", "clickable-icon", "dropdown"];

/// (file, tag, classes as written, container): the rule `<container> <tag>` paints it.
const BY_CONTAINER: &[(&str, &str, &str, &str)] = &[
    ("agentchat-settings.js", "button", "clickable-icon acs-refresh", "#spage"),
    ("agentchat.js", "button", "agc-cno", ".agc-dlg-btns"),
    ("filerec.js", "button", "fr-copy", ".fr-ctl"),
    ("filerec.js", "button", "fr-restore", ".fr-ctl"),
    ("filerec.js", "button", "mod-cta mod-destructive fr-yes", "#frconf"),
    ("filerec.js", "button", "mod-cancel fr-no", "#frconf"),
    ("keychain.js", "button", "kc-edit", ".kcrow"),
    ("keychain.js", "button", "kc-del mod-warning", ".kcrow"),
    ("keychain.js", "button", "kc-cancel", ".kc-btns"),
    ("keychain.js", "button", "kc-ok mod-warning", ".kc-btns"),
    ("keychain.js", "button", "kc-ok mod-cta", ".kc-btns"),
    ("main.js", "button", "mod-cta", ".osvim-modal"),
    ("main.js", "button", "mod-cancel", ".osvim-modal"),
    ("security.js", "button", "mod-cancel", ".ldbtns"),
    ("security.js", "button", "", ".ldbtns"),
    ("security.js", "button", "mod-cta", ".ldbtns"),
    ("editor.js", "button", "pdf-zoom-out", ".pdf-toolbar"),
    ("editor.js", "button", "pdf-zoom-in", ".pdf-toolbar"),
    ("bases-cells.js", "button", "mod-cta", ".bases-cell-conflict"),
    ("bases-cells.js", "button", "mod-theirs", ".bases-cell-conflict"),
    ("bases.js", "button", "mod-cta", ".bases-kanban-move"),
    ("bases.js", "button", "mod-cancel", ".bases-kanban-move"),
    ("bases-toolbar.js", "button", "mod-cta", ".bases-toolbar-menu-actions"),
    ("bases-toolbar.js", "button", "clickable-icon filer-expression-mode-toggle", ".bases-toolbar-menu"),
    ("bases-toolbar.js", "button", "clickable-icon", ".bases-toolbar-menu"),
    ("bases-toolbar.js", "input", "", ".bases-toolbar-menu"),
    ("bases-toolbar.js", "input", "bases-add-group-input", ".bases-toolbar-menu"),
    ("bases-toolbar.js", "input", "formula-editor", ".bases-toolbar-menu"),
    ("bases-toolbar.js", "textarea", "formula-editor", ".bases-toolbar-menu"),
    ("bases-toolbar.js", "select", "dropdown ", ".bases-toolbar-menu"),
    ("canvas-cards.js", "button", "canvas-selection-btn mod-", ".canvas-selection-toolbar"),
    ("canvas-select.js", "button", "canvas-selection-btn mod-", ".canvas-selection-toolbar"),
    ("canvas-edges.js", "button", "", ".canvas-edge-toolbar"),
    ("canvas-media.js", "button", "mod-cta cvm-", ".cvm-missing-btns"),
    ("canvas-media.js", "button", "cvm-pdf-outline", ".pdf-toolbar"),
    ("canvas-export.js", "button", "mod-cta cvx-go", ".os-plugin-modal"),
    ("canvas-export.js", "input", "cvx-zin", ".os-plugin-modal"),
    ("canvas-menus.js", "button", "mod-cta", ".os-plugin-modal"),
    ("canvas-menus.js", "button", "mod-cancel", ".os-plugin-modal"),
    ("canvas-menus.js", "input", "", ".os-plugin-modal"),
    ("canvas-files.js", "input", "", ".os-plugin-modal"),
    ("comments.js", "button", "", "#rpane-cmt"),
];

/// (file, tag, classes): never seen, or its class only arrives at run time.
const EXEMPT: &[(&str, &str, &str)] = &[
    ("agentchat.js", "button", ""),            // btn(cls, ..) and the permission row's b(cls, ..): the class is a variable
    ("views.js", "button", ""),                // mk(tag, { cls }): .stab, painted by style.css
    ("canvas.js", "input", "view-header-title-input"), // painted by its inline style, transparent like the title it is
    ("bases-toolbar.js", "textarea", ""),      // the off-screen copy helper
    ("canvas-files.js", "textarea", ""),       // the off-screen copy helper
    ("canvas-menus.js", "textarea", ""),       // the off-screen copy helper
];

/// CSS text: comments out, and the parts of strings that hold braces do not occur in our sheets.
fn strip_comments(s: &str) -> String {
    let (mut o, mut r) = (String::with_capacity(s.len()), s);
    while let Some(i) = r.find("/*") {
        o.push_str(&r[..i]);
        r = r[i + 2..].find("*/").map_or("", |j| &r[i + 2 + j + 2..]);
    }
    o.push_str(r);
    o
}

/// CSS a script injects: the double-quoted literals of lines that start with one.
fn css_in_js(src: &str) -> String {
    let mut o = String::new();
    for l in src.lines() {
        let l = l.trim_start();
        if !l.starts_with('"') && !l.starts_with("(DEFER") { continue; }
        let (mut inside, mut esc) = (false, false);
        for c in l.chars() {
            if !inside {
                if c == '/' { break; } // a trailing comment
                if c == '"' { inside = true; }
            } else if esc {
                esc = false;
                if c == 'n' { o.push('\n'); }
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                inside = false;
            } else {
                o.push(c);
            }
        }
        o.push('\n');
    }
    o
}

/// Selectors of every rule that sets a background.
fn painting_selectors(css: &str) -> Vec<String> {
    let (mut out, mut pre, mut stack) = (Vec::new(), String::new(), Vec::<String>::new());
    let mut body = String::new();
    for c in css.chars() {
        match c {
            '{' => { stack.push(pre.trim().to_string()); pre.clear(); body.clear(); }
            '}' => {
                let sel = stack.pop().unwrap_or_default();
                let paints = body.split(';').filter_map(|d| d.split_once(':')).any(|(k, _)| matches!(k.trim(), "background" | "background-color"));
                if paints && !sel.starts_with('@') { out.push(sel); }
                pre.clear();
                body.clear();
            }
            _ => { pre.push(c); body.push(c); }
        }
    }
    out
}

/// Split at `sep` characters outside parentheses and brackets.
fn split_top(s: &str, sep: &[char]) -> Vec<String> {
    let (mut v, mut cur, mut d) = (Vec::new(), String::new(), 0i32);
    for c in s.chars() {
        match c { '(' | '[' => d += 1, ')' | ']' => d -= 1, _ => {} }
        if d == 0 && sep.contains(&c) { v.push(std::mem::take(&mut cur)); } else { cur.push(c); }
    }
    v.push(cur);
    v.into_iter().map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

/// Every way to write a selector without :is() / :where().
fn expand(sel: &str) -> Vec<String> {
    for f in [":is(", ":where("] {
        let Some(i) = sel.find(f) else { continue };
        // inside :not(..) it takes away, it does not name the subject
        if sel[..i].matches('(').count() > sel[..i].matches(')').count() { continue; }
        let (from, mut d, mut end) = (i + f.len(), 1i32, sel.len());
        for (j, c) in sel[from..].char_indices() {
            match c { '(' => d += 1, ')' => d -= 1, _ => {} }
            if d == 0 { end = from + j; break; }
        }
        let tail = sel.get(end + 1..).unwrap_or("");
        return split_top(&sel[from..end], &[',']).iter().flat_map(|a| expand(&format!("{}{a}{tail}", &sel[..i]))).collect();
    }
    vec![sel.to_string()]
}

/// A compound without its functional parts: `button:not(.x)` -> `button`.
fn bare(c: &str) -> String {
    let (mut o, mut d) = (String::new(), 0i32);
    for ch in c.chars() {
        match ch { '(' | '[' => d += 1, ')' | ']' => d -= 1, _ if d == 0 => o.push(ch), _ => {} }
    }
    o
}

/// The `.class` / `#id` names of a compound.
fn names(c: &str) -> Vec<String> {
    let b = bare(c);
    let mut v = Vec::new();
    for (i, ch) in b.char_indices() {
        if ch == '.' || ch == '#' {
            let n: String = b[i + 1..].chars().take_while(|x| x.is_ascii_alphanumeric() || *x == '-' || *x == '_').collect();
            if !n.is_empty() { v.push(format!("{ch}{n}")); }
        }
    }
    v
}

struct Paint { own: BTreeSet<String>, inside: BTreeSet<(String, String)> }

fn paint(css: &str) -> Paint {
    let mut p = Paint { own: BTreeSet::new(), inside: BTreeSet::new() };
    for list in painting_selectors(&strip_comments(css)) {
        for s in split_top(&list, &[',']).iter().flat_map(|s| expand(s)) {
            // a state (hover, focus, checked, ..) or a pseudo element is not the resting look
            let parts = split_top(&s, &[' ', '>', '+', '~', '\n']);
            let Some((last, before)) = parts.split_last() else { continue };
            let b = bare(last);
            if b.contains("::") || [":hover", ":focus", ":active", ":checked", ":disabled", ":after", ":before"].iter().any(|x| b.contains(x)) { continue; }
            let own = names(last);
            if let Some(first) = own.first() { p.own.insert(first.clone()); }
            let tag: String = b.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
            if ["button", "input", "select", "textarea"].contains(&tag.as_str()) {
                for c in before.iter().flat_map(|x| names(x)) { p.inside.insert((c, tag.clone())); }
            }
        }
    }
    p
}

/// (file, line, tag, classes) of every el("<tag>", "<classes>") text control in a script.
fn sites() -> Vec<(String, usize, String, String)> {
    let mut v = Vec::new();
    for f in files("js") {
        let name = f.file_name().expect("name").to_string_lossy().to_string();
        if name == "census.js" { continue; } // test tokens, draws nothing
        for (n, l) in read(&f).lines().enumerate() {
            let t = l.trim_start();
            if t.starts_with("//") || t.starts_with("/*") || t.starts_with('*') { continue; }
            for tag in ["button", "input", "select", "textarea"] {
                let mut from = 0;
                while let Some(i) = l[from..].find(&format!("(\"{tag}\"")) {
                    let at = from + i;
                    from = at + tag.len() + 3;
                    let fun: String = l[..at].chars().rev().take_while(|c| c.is_ascii_alphanumeric()).collect::<Vec<_>>().into_iter().rev().collect();
                    if !["el", "fel", "mk"].contains(&fun.as_str()) { continue; }
                    let rest = &l[from..];
                    if tag == "input" && [r#"type = "checkbox""#, r#"type = "range""#, r#"type = "color""#].iter().any(|x| rest.contains(x)) { continue; }
                    let cls = rest.trim_start().strip_prefix(',').map(|r| r.trim_start()).and_then(|r| r.strip_prefix('"')).and_then(|r| r.split('"').next()).unwrap_or("");
                    v.push((name.clone(), n + 1, tag.to_string(), cls.to_string()));
                }
            }
        }
    }
    v
}

fn all_css() -> String {
    let mut s: String = files("css").iter().map(|p| read(p) + "\n").collect();
    for p in files("js") { s.push_str(&css_in_js(&read(&p))); }
    s
}

#[test]
fn every_control_is_painted() {
    let p = paint(&all_css());
    let sites = sites();
    assert!(sites.len() > 80, "only {} controls found: the scan no longer matches how ui/ builds them", sites.len());
    let mut bad = Vec::new();
    for (f, n, tag, cls) in &sites {
        // the task / property checkboxes get their type on the next line; painted by input[type=checkbox] rules
        if cls == "tbox" || cls == "metadata-input-checkbox" { continue; }
        if cls.split_whitespace().any(|c| !GENERIC.contains(&c) && p.own.contains(&format!(".{c}"))) { continue; }
        if EXEMPT.contains(&(f.as_str(), tag.as_str(), cls.as_str())) { continue; }
        let held = BY_CONTAINER.iter().any(|(a, b, c, d)| a == f && b == tag && c == cls && p.inside.contains(&(d.to_string(), tag.clone())));
        if !held { bad.push(format!("  ui/**/{f}:{n} <{tag} class=\"{cls}\">")); }
    }
    assert!(bad.is_empty(), "{} control(s) without a CSS rule that paints them, so WebKit's own grey button / white field shows.\n\
        Give the class a rule, or add it to the shared list at the end of ui/plugins/plugins.css:\n{}", bad.len(), bad.join("\n"));
}

#[test]
fn the_lists_name_real_controls() {
    let sites = sites();
    for (f, t, c) in BY_CONTAINER.iter().map(|(f, t, c, _)| (f, t, c)).chain(EXEMPT.iter().map(|(f, t, c)| (f, t, c))) {
        assert!(sites.iter().any(|(a, _, b, d)| a == f && b == t && d == c), "no <{t} class=\"{c}\"> in {f} any more: drop its line");
    }
}

#[test]
fn the_scan_sees_an_unpainted_button() {
    let p = paint(".a .mod-cta { background: red } .b:hover { background: red } :where(.c button, .d) { background-color: red } /* .e { background: red } */ .f { color: red }");
    assert!(p.own.contains(".d") && p.inside.contains(&(".c".into(), "button".into())));
    for c in [".a", ".b", ".e", ".f"] { assert!(!p.own.contains(c), "{c} is not painted"); }
}

/// A control written as HTML, in index.html or in a string of a script: its own names, and those of the elements open around it.
struct Html { file: String, line: usize, tag: String, own: Vec<String>, around: Vec<String> }

fn attr<'a>(tag: &'a str, name: &str) -> &'a str {
    tag.split_once(&format!(" {name}=\"")).and_then(|(_, r)| r.split('"').next()).unwrap_or("")
}

/// Every tag of the page (or of one script line) in order, with a stack of what is open.
fn html_controls(file: &str, line0: usize, src: &str, script: bool, out: &mut Vec<Html>) {
    let (mut open, mut i) = (Vec::<(String, Vec<String>)>::new(), 0);
    while let Some(k) = src[i..].find('<') {
        let at = i + k;
        i = at + 1;
        if src[at..].starts_with("<!--") { i = at + src[at..].find("-->").map_or(src.len() - at, |e| e + 3); continue; }
        // in a script only what a string can hold: a tag right after a quote or after another tag
        if script && !src[..at].ends_with(['\'', '"', '`', '>']) { continue; }
        let end = at + src[at..].find('>').unwrap_or(src.len() - at);
        let t = &src[at + 1..end];
        if let Some(name) = t.strip_prefix('/') {
            if let Some(p) = open.iter().rposition(|(n, _)| n == name.trim()) { open.truncate(p); }
            continue;
        }
        let name: String = t.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
        if name.is_empty() || !(t.len() == name.len() || t[name.len()..].starts_with([' ', '/', '\n'])) { continue; }
        let mut own: Vec<String> = attr(t, "class").split_whitespace().map(|c| format!(".{c}")).collect();
        if !attr(t, "id").is_empty() { own.push(format!("#{}", attr(t, "id"))); }
        if ["button", "input", "select", "textarea"].contains(&name.as_str()) && !["checkbox", "range", "color"].contains(&attr(t, "type")) {
            let around = open.iter().flat_map(|(_, n)| n.clone()).collect();
            out.push(Html { file: file.into(), line: line0 + src[..at].matches('\n').count(), tag: name.clone(), own: own.clone(), around });
        }
        if !["input", "br", "img", "meta", "link", "path", "circle", "line", "rect", "hr", "polyline", "polygon", "ellipse"].contains(&name.as_str()) { open.push((name, own)); }
    }
}

/// (file, first class, container): a script writes the control here and puts the string into `container` elsewhere.
const HTML_BY_CONTAINER: &[(&str, &str, &str)] = &[
    ("main.js", ".findprev", ".findbar"),
    ("main.js", ".findnext", ".findbar"),
    ("main.js", ".findclose", ".findbar"),
    ("main.js", ".repone", ".findbar"),
    ("main.js", ".repall", ".findbar"),
];

#[test]
fn every_html_control_is_painted() {
    let p = paint(&all_css());
    let mut v = Vec::new();
    html_controls("index.html", 1, &read(&ui().join("index.html")), false, &mut v);
    let page = v.len();
    for f in files("js") {
        let name = f.file_name().expect("name").to_string_lossy().to_string();
        for (n, l) in read(&f).lines().enumerate() {
            let t = l.trim_start();
            if t.starts_with("//") || t.starts_with("/*") || t.starts_with('*') { continue; }
            html_controls(&name, n + 1, l, true, &mut v);
        }
    }
    assert!(page > 40 && v.len() - page > 10, "only {page} controls in index.html and {} in scripts: the scan no longer matches", v.len() - page);
    let mut bad = Vec::new();
    for c in &v {
        let first = c.own.first().cloned().unwrap_or_default();
        let held = c.own.iter().any(|n| !GENERIC.contains(&&n[1..]) && p.own.contains(n))
            || c.around.iter().any(|n| p.inside.contains(&(n.clone(), c.tag.clone())))
            || HTML_BY_CONTAINER.iter().any(|(f, n, d)| *f == c.file && *n == first && p.inside.contains(&(d.to_string(), c.tag.clone())));
        if !held { bad.push(format!("  ui/{}:{} <{}> {}", c.file, c.line, c.tag, c.own.join(" "))); }
    }
    assert!(bad.is_empty(), "{} control(s) written as HTML without a CSS rule that paints them:\n{}", bad.len(), bad.join("\n"));
}

#[test]
fn the_html_scan_knows_what_is_open() {
    let mut v = Vec::new();
    html_controls("x", 1, "<div id=\"a\"><!-- <button> --><p class=\"b c\"><br>\n<input id=\"d\"></p><button class=\"e\">x</button></div><select></select>", false, &mut v);
    let got: Vec<_> = v.iter().map(|c| format!("{}:{}:{}:{}", c.line, c.tag, c.own.join(""), c.around.join(""))).collect();
    assert_eq!(got, ["2:input:#d:#a.b.c", "2:button:.e:#a", "2:select::"]);
}
