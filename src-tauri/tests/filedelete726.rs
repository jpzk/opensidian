// SPDX-License-Identifier: GPL-3.0-or-later
//! #726 "all artefacts should be deletable in the filebrowser": Delete in the explorer's file menu and the Delete
//! key work for EVERY listed file type, with the confirmation and the .trash destination notes have. The REAL
//! functions of ui/main.js run in JavaScriptCore (the engine the webview runs) with the backend call recorded.
//! The move itself is filemove.rs i726_*; the live app is the harness phase filedelete.
#![cfg(target_os = "linux")]

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;
#[path = "support/i18n_en.rs"]
mod i18n_en;

fn ui(f: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ui").join(f);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}
/// Source of top-level `function NAME(...) { ... }`: brace-matched, skipping strings and comments.
fn func(src: &str, name: &str) -> String {
    // top-level `function NAME(` or `async function NAME(` (fmCopy is async)
    let start = [format!("\nfunction {name}("), format!("\nasync function {name}(")]
        .iter()
        .find_map(|h| src.find(h.as_str()))
        .unwrap_or_else(|| panic!("function {name} not in ui/main.js"))
        + 1;
    let b = src.as_bytes();
    let (mut i, mut depth, mut q, mut seen) = (start, 0i32, 0u8, false);
    while i < b.len() {
        let c = b[i];
        if q != 0 {
            if c == b'\\' { i += 2; continue; }
            if c == q { q = 0; }
        } else if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' { i += 1; }
            continue;
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') { i += 1; }
            i += 2;
            continue;
        } else if c == b'"' || c == b'\'' || c == b'`' {
            q = c;
        } else if c == b'{' {
            depth += 1; seen = true;
        } else if c == b'}' {
            depth -= 1;
            if seen && depth == 0 { return src[start..=i].to_string(); }
        }
        i += 1;
    }
    panic!("unbalanced function {name}");
}

/// a tree of one row per file kind plus a folder; inv() records every backend call as "cmd:path"
fn ctx() -> javascriptcore::Context {
    let src = ui("main.js");
    let c = javascriptcore::Context::new();
    let run = |js: &str| {
        c.evaluate(js);
        if let Some(e) = c.exception() { panic!("{}: {}", js.lines().next().unwrap_or(""), e.to_str()); }
    };
    run(r##"
      var LOG = [], FAIL = null, CLOSED = [];
      function inv(cmd, a) {
        a = a || {};
        if (cmd === "list_folders") return Promise.resolve(["dir", "dir/sub"]);
        if (cmd === "list_notes") return Promise.resolve(["Note", "dir/In"]);
        if (cmd === "canvas_io" && a.op === "list") return Promise.resolve(["Board.canvas"]);
        var p = a.path != null ? a.path : a.name;
        if (FAIL === p) return Promise.reject(new Error("refused " + p));
        LOG.push(cmd + (a.op ? "/" + a.op : "") + ":" + p);
        return Promise.resolve(null);
      }
      var treeOthers = ["pic.png", "doc.pdf", "clip.mp3", "movie.mp4", "draw.excalidraw", "data.base", "notes.txt", "Makefile", "dir/in.png"];
      function mk() { return { textContent: "", hidden: true, classList: { toggle: function () {}, remove: function () {} }, focus: function () { FOCUS = this.id; } }; }
      var FOCUS = null, ELS = {};
      function $(id) { if (!ELS[id]) { ELS[id] = mk(); ELS[id].id = id; ELS[id].contains = function () { return false; }; } return ELS[id]; }
      var delPending = null, treeFileFocus = null, treeSel = [], treeAnchor = null, fopsKeyOwn = true, fopsTok = "";
      var SAID = []; function updateTitle() { if (delPending) SAID.push($("delsay").textContent); } function setTimeout(f) { f(); }
      function say(m) { LOG.push("say:" + m); } function fg() { return null; } function groups() { return []; }
      function flushSave() { return Promise.resolve(); } function afterDelete() { return Promise.resolve(); }
      function refreshTree() { return Promise.resolve(); } function refreshBm() { return Promise.resolve(); }
      function treeSelClear() { treeSel = []; } function cvCloseLeaves() { return Promise.resolve(0); }
      function cvTrash(p) { return inv("canvas_io", { op: "trash", path: p }); }
      function wsPathOut(n) { return n + ".md"; } function wsPathIn(f) { return f.slice(-3) === ".md" ? f.slice(0, -3) : f; }
      function askDelete(n) { openDelete(n, 0, 0); }   // the backlinks count is not this test's subject
      function fopsPar(p) { return ""; } function fopsRename(p) { LOG.push("rename:" + p); }
      function fopsHidden(p) { return p.split("/").some(function (c) { return !c || c[0] === "."; }); }
      var FLUSHED = 0, EXCAL = { flush: function () { FLUSHED++; return Promise.resolve([]); } };
      function leaf(p) { return { view: { path: p }, detach: function () { CLOSED.push(p); return Promise.resolve(); } }; }
      var LEAVES = [leaf("pic.png"), leaf("pic.png"), leaf("doc.pdf")];
      var PLG = { app: { workspace: { iterateAllLeaves: function (cb) { LEAVES.forEach(function (l) { cb(l); }); } } } };
      var HID = {};
      function row(k, v) { var d = {}; d[k] = v; return { dataset: d, getClientRects: function () { return HID[v] ? [] : [1]; } }; }
      var ROWS = [row("folder", "dir"), row("note", "Note"), row("canvas", "Board.canvas")].concat(treeOthers.map(function (p) { return row("file", p); }));
      var document = { body: {}, activeElement: null, querySelectorAll: function (s) { return ROWS.filter(function (r) { return !/folder/.test(s) || r.dataset.folder != null; }); } };
      var Cur = { get active() { return document.activeElement; }, get body() { return document.body; }, bring: function () {} };   // #763: ui/curdoc.js, one window
      function press(k, mod) { var e = { key: k, ctrlKey: !!mod, preventDefault: function () {} }; return fopsKey(e); }
      function q() { return $("delbox").hidden ? "-" : $("delq").textContent; }
      function reset() { LOG = []; CLOSED = []; FAIL = null; treeSel = []; treeAnchor = null; delPending = null; $("delbox").hidden = true; }
    "##);
    i18n_en::load(&c);
    run(src.lines().find(|l| l.starts_with("const treeRowPath = ")).expect("treeRowPath"));
    let sen = src.find("\nconst delSentence = ").expect("delSentence");
    run(&src[sen..sen + src[sen..].find(";\n").expect("end") + 1]);
    for f in ["openDelete", "closeDelete", "delAnswer", "delKeepFocus", "askDeletePath", "cvDelete", "fileTrash", "fopsListing", "fopsRoots",
              "fopsDeletePlan", "fopsAskDelete", "fopsDeleteRun", "fopsKeyTargets", "fopsKey"] {
        run(&func(&src, f));
    }
    c
}
/// evaluate; JavaScriptCore drains the promise jobs before evaluate returns, so an async chain is done after it
fn ev(c: &javascriptcore::Context, js: &str) -> String {
    let v = c.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() { panic!("{js}: threw {}", e.to_str()); }
    v
}

const FILES: &[&str] = &["pic.png", "doc.pdf", "clip.mp3", "movie.mp4", "draw.excalidraw", "data.base", "notes.txt", "Makefile"];

#[test]
fn i726_every_file_type_asks_like_a_note_and_goes_to_the_trash() {
    let c = ctx();
    for p in FILES {
        ev(&c, &format!("reset(); askDeletePath({p:?})"));
        assert_eq!(ev(&c, "q()"), format!("Are you sure you want to delete {p}? It will be moved to .trash in this vault."));
        assert_eq!(ev(&c, "FOCUS"), "del-no", "{p}: Cancel is not the default");
        assert_eq!(ev(&c, "$('delsay').textContent"), "", "{p}: a link count nobody took");
        assert_eq!(ev(&c, "LOG.join()"), "", "{p}: touched before the answer");
        ev(&c, "delAnswer('no')");
        assert_eq!(ev(&c, "LOG.join() + q()"), "-", "{p}: Cancel is not a no-op");
        ev(&c, &format!("askDeletePath({p:?}); delAnswer('yes')"));
        assert_eq!(ev(&c, "LOG.join()"), format!("trash_file:{p}"), "{p}");
    }
    // a note and a canvas keep their own delete path
    ev(&c, "reset(); askDeletePath('Note.md'); delAnswer('yes')");
    assert_eq!(ev(&c, "LOG.join()"), "delete_note:Note");
    ev(&c, "reset(); askDeletePath('Board.canvas'); delAnswer('yes')");
    assert_eq!(ev(&c, "LOG.join()"), "canvas_io/trash:Board.canvas");
}
#[test]
fn i726_open_views_close_after_the_delete_and_stay_when_it_is_refused() {
    let c = ctx();
    ev(&c, "reset(); askDeletePath('pic.png'); delAnswer('yes')");
    assert_eq!(ev(&c, "CLOSED.join()"), "pic.png,pic.png", "every view on the file, no other");
    ev(&c, "reset(); FAIL = 'doc.pdf'; askDeletePath('doc.pdf'); delAnswer('yes')");
    assert_eq!(ev(&c, "CLOSED.join() + '|' + LOG.join()"), "|say:refused doc.pdf");
    ev(&c, "reset(); FLUSHED = 0; askDeletePath('draw.excalidraw'); delAnswer('yes')");
    assert_eq!(ev(&c, "FLUSHED"), "1", "a pending drawing edit is not in the trashed copy");
}
#[test]
fn i726_delete_key_takes_every_row_type() {
    let c = ctx();
    for p in FILES.iter().chain(&["Note.md", "Board.canvas"]) {
        ev(&c, &format!("reset(); treeAnchor = {p:?}"));
        assert_eq!(ev(&c, "press('Delete')"), "true", "{p}: the key did nothing");
        let shown = p.strip_suffix(".md").unwrap_or(p);
        assert!(ev(&c, "q()").contains(&format!("delete {shown}?")), "{p}: {}", ev(&c, "q()"));
        // F2 on a file stays the active tab's rename, a chord is never ours
        assert_eq!(ev(&c, "$('delbox').hidden = true; press('F2') + ',' + press('Delete', true) + ',' + q()"), "false,false,-", "{p}");
    }
    // not ours: the press landed elsewhere, an editor holds the focus, the row is gone or inside a collapsed folder
    for set in ["fopsKeyOwn = false", "document.activeElement = { isContentEditable: true }", "treeAnchor = 'gone.png'", "HID['pic.png'] = 1"] {
        ev(&c, &format!("reset(); HID = {{}}; fopsKeyOwn = true; document.activeElement = null; treeAnchor = 'pic.png'; {set}"));
        assert_eq!(ev(&c, "press('Delete') + q()"), "false-", "{set}");
    }
    // the note opened by that very row press holds the focus: the key is still the explorer's, for a row that is on screen
    ev(&c, "reset(); HID = {}; fopsKeyOwn = true; document.activeElement = { isContentEditable: true }; treeAnchor = 'Note.md'");
    assert_eq!(ev(&c, "fopsKey({ key: 'Delete', preventDefault: function () {} }, true) + q()"), "trueAre you sure you want to delete Note? It will be moved to .trash in this vault.");
    ev(&c, "reset(); treeAnchor = 'gone.md'");
    assert_eq!(ev(&c, "fopsKey({ key: 'Delete', preventDefault: function () {} }, true) + q()"), "false-");
}
#[test]
fn i726_a_selection_and_a_folder_with_other_files_are_deleted_whole() {
    let c = ctx();
    ev(&c, "reset(); treeSel = ['Note.md', 'Board.canvas', 'pic.png', 'Makefile']; press('Delete')");
    assert_eq!(ev(&c, "q()"), "Are you sure you want to delete 4 items (0 folders, 4 files)? They will be moved to .trash in this vault.");
    ev(&c, "delAnswer('yes')");
    assert_eq!(ev(&c, "LOG.join()"), "delete_note:Note,canvas_io/trash:Board.canvas,trash_file:pic.png,trash_file:Makefile");
    ev(&c, "reset(); treeAnchor = 'dir'; press('Delete')");
    ev(&c, "delAnswer('yes')");
    assert_eq!(ev(&c, "LOG.join()"), "delete_note:dir/In,trash_file:dir/in.png,remove_empty_dir:dir/sub,remove_empty_dir:dir");
    // a refusal stops the batch there and says so; the folder is not removed
    ev(&c, "reset(); FAIL = 'dir/in.png'; treeAnchor = 'dir'; press('Delete')");
    ev(&c, "delAnswer('yes')");
    let l = ev(&c, "LOG.join()");
    assert!(l.starts_with("delete_note:dir/In,say:Delete stopped: dir/in.png: refused dir/in.png") && !l.contains("remove_empty_dir"), "{l}");
}
#[test]
fn i726_the_dialog_is_never_published_with_a_link_count_for_a_file() {
    let c = ctx();
    for p in FILES {
        // every state the window title sees, not only the last: a sentence that is set and then removed moves the buttons
        ev(&c, &format!("reset(); SAID = []; askDeletePath({p:?})"));
        assert_eq!(ev(&c, "SAID.length > 0 && SAID.every(function (s) { return s === ''; })"), "true", "{p}: {}", ev(&c, "SAID.join('|')"));
    }
    ev(&c, "reset(); SAID = []; askDeletePath('Note.md')");
    assert!(!ev(&c, "SAID[0]").is_empty(), "a note's dialog lost its link sentence");
}
#[test]
fn i726_a_view_that_mounts_late_does_not_take_the_keyboard_from_the_dialog() {
    let c = ctx();
    // the drawing focuses itself while the question is open: the focus goes back to Cancel, never to Delete
    ev(&c, "function el(sel) { return { closest: function (s) { return sel && s.indexOf(sel) >= 0 ? this : null; } }; }
            function steal(e) { FOCUS = 'view'; document.activeElement = e; delKeepFocus({ target: e }); return FOCUS; }");
    ev(&c, "reset(); askDeletePath('draw.excalidraw')");
    assert_eq!(ev(&c, "steal(el(null))"), "del-no");
    // another layer over the dialog keeps what it asked for
    assert_eq!(ev(&c, "steal(el('.menu'))"), "view");
    // a focus inside the dialog (Delete, by Tab) is left alone
    assert_eq!(ev(&c, "var y = $('del-yes'); $('delbox').contains = function (x) { return x === y; }; steal(y)"), "view");
    // no question open: a view may focus itself
    ev(&c, "$('delbox').contains = function () { return false; }; delAnswer('no')");
    assert_eq!(ev(&c, "steal(el(null))"), "view");
    let src = ui("main.js");
    // that it is wired, and in every window: the test after this one
    assert!(src.contains("\n$(\"delcard\").tabIndex = -1;"), "a press on the dialog's text drops the keyboard focus to the page");
}
/// #763: the wiring itself, run instead of read. The line of main.js is evaluated with the real ui/curdoc.js and two
/// windows; a view that mounts late focuses itself in the window the question is in, the event goes through the
/// listeners that line has put on that window's document, and the keyboard is back on Cancel.
#[test]
fn i726_the_dialog_keeps_the_keyboard_in_the_main_window_and_in_a_pop_out() {
    let c = ctx();
    let src = ui("main.js");
    let wire: Vec<&str> = src.lines().filter(|l| l.contains("delKeepFocus") && !l.starts_with("function ")).collect();
    assert_eq!(wire.len(), 1, "delKeepFocus is wired at one place: {wire:?}");
    assert!(wire[0].contains("\"focusin\"") && wire[0].contains(", true)"), "not in the capture phase: a view can stop the event: {}", wire[0]);
    ev(&c, "function target(o) { o.L = []; o.addEventListener = function (t, f, x) { o.L.push([t, f, x]); };
              o.removeEventListener = function (t, f) { o.L = o.L.filter(function (l) { return l[0] !== t || l[1] !== f; }); }; return o; }
            function view(d) { return { closest: function () { return null; }, ownerDocument: d, focus: function () { focusOn(d, this); } }; }
            function focusOn(d, e) { d.activeElement = e; d.L.forEach(function (l) { if (l[0] === 'focusin' && l[2] === true) l[1]({ type: 'focusin', target: e }); }); }
            target(document); document.hidden = false; document.getElementById = $;
            var window = target({ document: document, requestAnimationFrame: function () { return 1; }, cancelAnimationFrame: function () {} });
            var pop = target({ closed: false, requestAnimationFrame: function () { return 1; }, cancelAnimationFrame: function () {}, document: target({ hidden: false, body: {}, activeElement: null }) }); 0");
    ev(&c, &ui("curdoc.js").replacen("const Cur = ", "var Cur = ", 1));
    // the real overlay move needs a DOM; that a dialog comes along to the window in use is the harness phase popoutapi
    ev(&c, "Cur.bring = function () {}; var no = $('del-no'); no.focus = function () { focusOn(Cur.doc, no); };
            $('delbox').contains = function (x) { return x === no; }; 0");
    ev(&c, wire[0]);
    ev(&c, "Cur.join(pop); 0");
    for (win, name) in [("window", "the main window"), ("pop", "a pop-out"), ("window", "the main window again")] {
        ev(&c, &format!("reset(); Cur.to({win}); var d = {win}.document, late = view(d); askDeletePath('draw.excalidraw')"));
        assert_eq!(ev(&c, "String(Cur.doc === d) + (d.activeElement === no)"), "truetrue", "{name}: the question does not start on Cancel");
        assert_eq!(ev(&c, "late.focus(); String(d.activeElement === no)"), "true", "{name}: the late view has the keyboard, the open question does not");
        // answered: the same view may take the focus
        assert_eq!(ev(&c, "delAnswer('no'); late.focus(); String(d.activeElement === late)"), "true", "{name}: no question is open");
    }
}
#[test]
fn i726_the_file_menu_and_the_command_are_wired() {
    let src = ui("main.js");
    assert!(func(&src, "fileMenuRows").contains("run(() => askDeletePath(p)), null, \"delete\")"), "the menu's Delete is not the one entry");
    assert!(!src.contains("this app has no delete for these files"), "a file type is refused again");
    let rs = std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/main.rs")).unwrap();
    assert!(rs.contains(" trash_file, "), "trash_file is not in the invoke handler");
}
