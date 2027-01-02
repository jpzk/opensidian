// SPDX-License-Identifier: GPL-3.0-or-later
//! #611 "file context menu is inconsistent - should be the same for all": ONE file menu builder
//! (ui/main.js fileMenuRows) for every file type and every entry point that shows file rows
//! (explorer note / canvas / other-file rows, the tab menu and the pane "More options" menu of
//! every view with a file behind it). Source tests pin the wiring; the per-type row lists run the
//! REAL fileMenuRows in JavaScriptCore (the engine the webview runs) with its collaborators
//! stubbed, against the list stock 1.13.7 shows (goal ctx-menu RECON.md §2: one list for every
//! type, only Markdown adds "Merge entire file with...", Delete is the danger row for every type,
//! the plugin "file-menu" rows have their own group before Rename / Delete). The live menus per
//! type are the harness phase filemenu's job.
#![cfg(target_os = "linux")]

#[path = "support/i18n_en.rs"]
mod i18n_en;

use javascriptcore::{ContextExt, ExceptionExt, ValueExt};
use std::path::PathBuf;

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
/// The one line of ui/main.js that starts with `head` (a top-level const).
fn line(src: &str, head: &str) -> String {
    src.lines().find(|l| l.starts_with(head)).unwrap_or_else(|| panic!("{head} not in ui/main.js")).to_string()
}

/// fileMenuRows + fmKind + fmOpener out of ui/main.js, every collaborator a stub that records nothing:
/// rows(path, where, frOn, bookmarked) -> "Label{d}{w} ; | ; <plugin:src> ; ..." ({d} disabled, {w} danger).
fn ctx() -> javascriptcore::Context {
    let src = ui("main.js");
    let c = javascriptcore::Context::new();
    i18n_en::load(&c);
    let prelude = r#"
      var Ed = { isPdf: function (p) { return /\.pdf$/i.test(p); },
                 isImg: function (p) { return /\.(png|jpe?g|gif|webp|svg|avif|bmp)$/i.test(p); },
                 isAudio: function (p) { return /\.(webm|mp3|wav|m4a|ogg|flac)$/i.test(p); } };
      var EXCAL_ON = true; function excalOn() { return EXCAL_ON; }
      function bsOpens(p) { return false; } function openBase() {}   // goal bases-p2: the .base opener, Bases off (core plugin default)
      function openPdf() {} function openImage() {} function openAudio() {} function openExcal() {} function openCanvas() {}
      function closeMenu() {} function splitWith() {} function mkTab() {} function fg() {} function openNewTab() {}
      function cvCopy() {} function openMoveModal() {} function toggleBm() {} function toggleBmPath() {}
      function exRenStart() { return true; } function cvRename() {} function rowOpen() {} function cmdRename() {}
      function askDelete() {} function cvDelete() {} function fopsAskDelete() {} function fopsCopyPaths() {} function bmReveal() {}
      var FR = { open: function () {} };
      var FR_ON = true; function frOn() { return FR_ON; }
      var CMT_ON = false, CMT = { can: function () { return CMT_ON; }, addNote: function (n) { this.got = n; } };   // #781: the Comments core plugin, off = the stock list
      var bmCache = []; var BM = []; function bmHasPath(p) { return BM.indexOf(p) >= 0; }
      function wsPathIn(f) { return f.slice(-3) === ".md" ? f.slice(0, -3) : f; }
      function rows(p, where, fr, bm) {
        FR_ON = fr; bmCache = bm ? [wsPathIn(p)] : []; BM = bm ? [p] : [];
        var out = [];
        var R = { item: function (l, fn, why, icon, warn) { out.push(l + (why != null ? "{d}" : "") + ((warn || icon === "delete" || icon === "remove") ? "{w}" : "") + (why == null && typeof fn !== "function" ? "{nofn}" : "")); },
                  sep: function () { out.push("|"); },
                  plugin: function (src) { out.push("<plugin:" + src + ">"); } };
        fileMenuRows(R, p, where, { hdr: false });
        return out.join(" ; ");
      }
    "#;
    c.evaluate(prelude);
    if let Some(e) = c.exception() { panic!("prelude: {}", e.to_str()); }
    for l in [line(&src, "const fmKind = "), line(&src, "const fmOpener = "), func(&src, "fileMenuRows")] {
        c.evaluate(&l);
        if let Some(e) = c.exception() { panic!("{l}: {}", e.to_str()); }
    }
    c
}
fn ev(c: &javascriptcore::Context, js: &str) -> String {
    let v = c.evaluate(js).map(|v| v.to_str().to_string()).unwrap_or_default();
    if let Some(e) = c.exception() { panic!("{js}: threw {}", e.to_str()); }
    v
}

/// one file of every type the issue asks for ("check for all supported types"), RECON.md's vault
const ALL: &[&str] = &[
    "FmNote.md", "FmDraw.excalidraw.md", "FmBoard.canvas", "FmSketch.excalidraw",
    "FmPic.png", "FmPic.jpg", "FmPic.gif", "FmPic.webp", "FmPic.svg", "FmPic.avif", "FmPic.bmp",
    "FmSound.mp3", "FmSound.wav", "FmSound.m4a", "FmSound.ogg", "FmSound.flac", "FmClip.webm",
    "FmVideo.mp4", "FmVideo.mov", "FmVideo.ogv", "FmDoc.pdf", "FmData.zip", "sub/dir/FmPic.png",
];
/// the stock explorer list (RECON.md §2) with this build's disabled rows: labels and separators only
fn stock_explorer(p: &str) -> String {
    let md = p.ends_with(".md");
    let mut v = vec!["Open in new tab", "Open to the right", "Open in new window", "|", "Make a copy", "Move file to...", "Bookmark..."];
    if md { v.push("Merge entire file with..."); }
    v.extend(["|", "Copy path", "|", "Open version history", "|", "Open in default app", "Show in system explorer",
              "<plugin:file-explorer-context-menu>", "|", "Rename...", "Delete"]);
    v.join(" ; ")
}
fn strip(s: &str) -> String { s.replace("{d}", "").replace("{w}", "") }

#[test]
fn i611_explorer_list_is_the_stock_list_for_every_type() {
    let c = ctx();
    for p in ALL {
        let got = ev(&c, &format!("rows({p:?}, 'explorer', true, false)"));
        assert_eq!(strip(&got), stock_explorer(p), "#611: explorer menu of {p}");
        assert!(!got.contains("{nofn}"), "#611: {p}: an enabled row without a handler: {got}");
    }
}
#[test]
fn i611_delete_is_the_one_danger_row_for_every_type() {
    let c = ctx();
    for p in ALL {
        for w in ["explorer", "tab"] {
            let got = ev(&c, &format!("rows({p:?}, {w:?}, true, false)"));
            let last = got.rsplit(" ; ").next().unwrap();
            assert!(last == "Delete{w}" || last == "Delete file{w}", "#611: {p} ({w}): Delete is not the last, danger row: {got}");
            assert_eq!(got.matches("{w}").count(), 1, "#611: {p} ({w}): a non-destructive row is danger-styled: {got}");
        }
    }
}
#[test]
fn i611_plugin_event_fires_once_for_every_type() {
    let c = ctx();
    for p in ALL {
        let ex = ev(&c, &format!("rows({p:?}, 'explorer', false, false)"));
        assert_eq!(ex.matches("<plugin:file-explorer-context-menu>").count(), 1, "#611: {p}: file-menu not fired once: {ex}");
        let tb = ev(&c, &format!("rows({p:?}, 'tab', false, false)"));
        assert_eq!(tb.matches("<plugin:").count(), 1, "#611: {p} tab: file-menu not fired once: {tb}");
    }
}
#[test]
fn i611_only_markdown_adds_merge_and_the_rest_is_identical() {
    let c = ctx();
    let base = ev(&c, "rows('FmBoard.canvas', 'explorer', true, false)");
    for p in ALL {
        let got = ev(&c, &format!("rows({p:?}, 'explorer', true, false)"));
        let has = got.contains("Merge entire file with...");
        assert_eq!(has, p.ends_with(".md"), "#611: Merge row on {p}: {got}");
        // the SAME labels as a canvas once Merge is set aside (enabled/disabled may differ by backend)
        assert_eq!(strip(&got).replace(" ; Merge entire file with...", ""), strip(&base), "#611: {p} differs from the canvas list");
    }
}
#[test]
fn i611_bookmark_row_follows_the_state_not_the_type() {
    let c = ctx();
    for p in ALL {
        assert!(ev(&c, &format!("rows({p:?}, 'explorer', true, true)")).contains("Remove bookmark"), "#611: {p} bookmarked");
        assert!(ev(&c, &format!("rows({p:?}, 'explorer', true, false)")).contains("Bookmark..."), "#611: {p} not bookmarked");
    }
}
#[test]
fn i611_rows_without_a_backend_are_disabled_never_missing() {
    let c = ctx();
    // Open: a view exists for notes, canvas, drawings, images, audio, PDF; video and unknown files have none here
    for (p, open) in [("FmNote.md", true), ("FmBoard.canvas", true), ("FmSketch.excalidraw", true), ("FmPic.png", true),
                      ("FmClip.webm", true), ("FmDoc.pdf", true), ("FmVideo.mp4", false), ("FmData.zip", false)] {
        let got = ev(&c, &format!("rows({p:?}, 'explorer', true, false)"));
        assert_eq!(got.starts_with("Open in new tab ; Open to the right ;"), open, "#611: {p} Open rows: {got}");
        assert_eq!(got.starts_with("Open in new tab{d} ; Open to the right{d} ;"), !open, "#611: {p} Open rows: {got}");
        // Make a copy for every type (copy_file, binary-safe; a canvas keeps cvCopy), Open in default app (consent on
        // every open) and Show in system explorer are wired; only a second window has no backend (one window per vault)
        assert!(got.contains("Open in new window{d}"), "#611: {p}: {got}");
        // and Merge (md only): no merge backend in this build
        let extra = if open { 0 } else { 2 } + usize::from(p.ends_with(".md"));
        assert_eq!(got.matches("{d}").count(), 1 + extra, "#611: {p}: a disabled row besides new window / merge: {got}");
        assert_eq!(got.contains("Merge entire file with...{d}"), p.ends_with(".md"), "#611: {p}: {got}");
        for on in ["Make a copy ;", "Open in default app ;", "Show in system explorer ;", "Move file to... ;", "Copy path ;", "Open version history ;", "Rename... ;"] {
            assert!(got.contains(on), "#611: {p}: {on} is not an enabled row: {got}");
        }
    }
    // File recovery off: the history row and its group go, as before (no empty group, no double rule)
    let off = ev(&c, "rows('FmPic.png', 'explorer', false, false)");
    assert!(!off.contains("Open version history") && !off.contains("| ; |"), "{off}");
}
#[test]
fn i611_tab_block_is_the_same_for_every_type() {
    let c = ctx();
    let want = |md: bool| {
        let mut v = vec!["Rename...", "Move file to...", "Bookmark..."];
        if md { v.push("Merge entire file with..."); }
        v.extend(["|", "Copy path", "|", "Open version history", "Open linked view", "|", "Open in default app",
                  "Show in system explorer", "Reveal file in navigation", "<plugin:tab-header>", "|", "Delete file"]);
        v.join(" ; ")
    };
    for p in ALL {
        assert_eq!(strip(&ev(&c, &format!("rows({p:?}, 'tab', true, false)"))), want(p.ends_with(".md")), "#611: tab file block of {p}");
    }
}

#[test]
fn i781_comment_row_only_on_the_tab_of_a_note_and_only_while_comments_are_on() {
    let c = ctx();
    let row = "Comment on the whole note";
    for p in ALL {
        let off = ev(&c, &format!("CMT_ON = false; rows({p:?}, 'tab', true, false)"));
        assert!(!off.contains(row), "#781: {p}: the row shows while Comments is off: {off}");
        let on = ev(&c, &format!("CMT_ON = true; rows({p:?}, 'tab', true, false)"));
        assert_eq!(on.matches(row).count(), usize::from(p.ends_with(".md")), "#781: {p}: {on}");
        assert!(!on.contains("{nofn}"), "#781: {p}: a row without a handler: {on}");
        if p.ends_with(".md") {
            // for the note of the menu, not for the note of the pane that has the focus
            let got = ev(&c, &format!("(function () {{ var f = null; var R = {{ item: function (l, fn) {{ if (l === {row:?}) f = fn; }}, sep: function () {{}}, plugin: function () {{}} }}; CMT.got = null; fileMenuRows(R, {p:?}, 'tab', {{ hdr: false }}); f(); return String(CMT.got); }})()"));
            assert_eq!(got, p.trim_end_matches(".md"), "#781: {p}");
        }
        // nothing else moves: without the row it is the same list
        assert_eq!(on.replace(&format!("{row} ; "), ""), off, "#781: {p}: the row changes the others");
        let ex = ev(&c, &format!("rows({p:?}, 'explorer', true, false)"));
        assert!(!ex.contains(row), "#781: {p}: the row is in the explorer menu: {ex}");
    }
}
// ---------------------------------------------------------------- wiring: one builder, every entry point
#[test]
fn i611_every_explorer_file_row_opens_the_one_file_menu() {
    let src = ui("main.js");
    for f in ["noteMenu", "fileMenu"] { let _ = func(&src, f); }
    assert!(!src.contains("\nfunction otherFileMenu(") && !src.contains("\nfunction canvasFileMenu("),
        "#611: a per-type explorer file menu builder is back");
    // the three explorer FILE row kinds (note, other file, canvas) all bind fileMenu
    let n = src.matches("row.oncontextmenu = e => fileMenu(e, ").count();
    assert_eq!(n, 3, "#611: {n} explorer row kinds bind fileMenu (want note, file, canvas)");
    assert_eq!(func(&src, "noteMenu").matches("fileMenu(e, wsPathOut(nm))").count(), 1, "#611: noteMenu (calendar) is not the one menu");
    let fm = func(&src, "fileMenu");
    assert!(fm.contains("if (treeMultiMenu(e, p)) return;"), "#611: a multi selection keeps its own menu (stock)");
    assert_eq!(fm.matches("fileMenuRows(").count(), 1, "#611: fileMenu does not build through fileMenuRows");
    assert!(fm.contains("PMENU.filePathMenu(m, p, src)"), "#611: the explorer menu does not fire file-menu by path");
}
#[test]
fn i611_tab_and_more_options_use_the_one_builder_for_every_file_view() {
    let src = ui("main.js");
    let tm = func(&src, "tabMenu");
    assert_eq!(tm.matches("fileMenuRows(fmR(").count(), 2, "#611: tabMenu must build the note tab AND every file view through fileMenuRows");
    assert!(tm.contains("fileTabPath(tab)") && tm.contains("pvNoteName(tab)"), "#611: file views (canvas, viewer, drawing, note-backed board) not routed");
    assert!(tm.contains("PMENU.filePathMenu(s, fp, src); B.plugin(s);"), "#611: tab file-menu rows do not join through OMenu.plugin");
    // the old per-kind file rows are gone from tabMenu: they live in fileMenuRows only
    for gone in ["askDelete(tab.name)", "toggleBm(tab.name)", "toggleBmPath(cvp)", "Copy path\"), null"] {
        assert!(!tm.contains(gone), "#611: tabMenu still builds its own file row: {gone}");
    }
}
#[test]
fn i611_file_menu_event_has_one_source_for_files() {
    let src = ui("main.js");
    assert!(!src.contains("PMENU.fileMenu("), "#611: the name-based (notes only) file-menu hook is still called");
    assert_eq!(src.matches("PMENU.filePathMenu(").count(), 2, "#611: file-menu for a file fires from fileMenu and tabMenu only");
    let fr = func(&src, "fileMenuRows");
    assert_eq!(fr.matches("R.plugin(").count(), 2, "#611: one plugin seam per surface");
    let v = ui("plugins/views.js");
    assert!(v.contains("filePathMenu(m, path, source) {") && v.contains("files.get(normalizePath(String(path || \"\")))"),
        "#611: plugin-views has no by-path file-menu hook");
}
#[test]
fn i611_negative_folder_multi_and_bookmark_menus_stay_their_own() {
    // stock: a folder, a multi selection and a bookmarks-pane row each show their OWN menu (RECON.md §2)
    let src = ui("main.js");
    for f in ["treeMultiMenu", "bmRowMenu", "folderMenuFull"] {
        assert!(!func(&src, f).contains("fileMenuRows("), "#611: {f} must not become the file menu");
    }
}
#[test]
fn i611_folder_and_selection_delete_is_danger_too() {
    // stock 1.13.7 (RECON.md §2b): the folder menu and the multi-selection menu end in a danger Delete as well
    let src = ui("main.js");
    assert!(func(&src, "treeMultiMenu").contains("item(I18N.m(\"Delete\"), () => fopsAskDelete(sel), null, \"delete\");"),
        "#611: the selection menu's Delete is not the danger row");
    assert!(func(&src, "folderMenuFull").contains("item(I18N.m(\"Delete\"), () => fopsAskDelete([dir]), null, \"delete\");"),
        "#611: the folder menu's Delete is not the danger row");
}
#[test]
fn i611_copy_default_app_and_reveal_are_wired_to_core_commands() {
    // follow-up of #611: the rows that were disabled have a core backend now (RESULT.md "Re-goal review")
    let src = ui("main.js");
    let fr = func(&src, "fileMenuRows");
    assert!(fr.contains("run(() => k === \"canvas\" ? cvCopy(p) : fmCopy(p))"), "#611: Make a copy is not wired for every type");
    assert!(fr.contains("fmShell(\"file_open_default\", p)") && fr.contains("fmShell(\"file_reveal\", p)"), "#611: default app / explorer not wired");
    assert!(func(&src, "folderMenuFull").contains("fmShell(\"file_reveal\", dir)"), "#611: folder Show in system explorer not wired");
    let fc = func(&src, "fmCopy");
    assert!(fc.contains("inv(\"copy_file\", { path: p })"), "#611: fmCopy does not use copy_file");
    // PR #616 review: the copy opens in a new tab (like cvCopy), and an unsaved drawing is not copied
    assert!(fc.contains("openNewTab(np.replace(") && fc.contains("f(np, null, \"tab\")") && !fc.contains("rowOpen("), "#611: the copy replaces the active tab");
    assert!(fc.contains("left.includes(p)") && fc.find("left.includes(p)") < fc.find("inv(\"copy_file\""), "#611: a drawing that failed to save is still copied");
    assert!(!src.contains("Only a canvas can be copied"), "#611: the canvas-only copy reason is back");
    let rs = std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/main.rs")).unwrap();
    for c in ["copy_file", "file_reveal", "file_open_default"] {
        assert!(rs.contains(&format!(" {c}, ")), "#611: {c} is not in the invoke handler");
    }
    // Open in default app: lockdown first, vault confinement, then the native question BEFORE anything is started
    let a = rs.find("async fn file_open_default(").expect("file_open_default");
    let b = &rs[a..a + rs[a..].find("\n}\n").expect("end")];
    let at = |s: &str| b.find(s).unwrap_or_else(|| panic!("file_open_default lacks {s}"));
    assert!(at("spawn_allowed(\"shell vault\", None)?") < at("desk_proc::vault_open_target(&root, &path)?"));
    assert!(at("desk_proc::shell_prepare(&root, \"vault\", &path)?") < at("consent::ask(slot, win, consent::Kind::Spawn"));
    assert!(at("consent::ask(slot, win, consent::Kind::Spawn") < at("let r = desk_proc::shell_open("), "#611: opened before the user said yes");
    assert!(at("if !ask {") < at("consent::ask("), "#611: an op that does not ask is not refused");
    // Show in system explorer: lockdown, confinement, the window's sandbox, a folder only
    let a = rs.find("fn file_reveal(").expect("file_reveal");
    let b = &rs[a..a + rs[a..].find("\n}\n").expect("end")];
    for s in ["spawn_allowed(\"reveal\", None)?", "desk_proc::vault_open_target(&root, &path)?", "sandbox::allows(&dir)", "reveal_now(&dir)"] {
        assert!(b.contains(s), "#611: file_reveal lacks {s}");
    }
}
