// SPDX-License-Identifier: GPL-3.0-or-later
/* EDMENU — the editor right-click menu (issue #37, C3-3). Live Preview and
   Source mode share it, as in stock (RECON §A1: "Source mode uses the same
   editor menu as LP").

   THE SPEC is stock 1.13.7's lists, measured (goal recon37 dom/stock/lp-*.json):
     no selection: Add link | Add external link | --- | Format > | Paragraph > |
                   Insert > | --- | Cut | Copy | Paste | Paste as plain text | Select all
     selection:    the same, with Search for “…” | Extract current selection...
                   before Format
   Format / Paragraph / Insert are submenus (OMenu, ui/menu.js). Cut and Copy are
   disabled without a selection, Paste and Paste as plain text without text on
   the clipboard (clip_has_text, src-tauri/src/clip.rs — asked when the menu
   opens; the TEXT only crosses when Paste is picked).
   C3-4: a right-click ON a link or an image embed gets stock's target lists
   instead (lp-link-internal / lp-link-external / lp-image), and the reading
   view gets its link menus plus a one-row "Copy" for a selection
   (openReading; no target = no menu, as in stock). Rows we cannot back yet are
   shown DISABLED with the missing subsystem as the hover title.
   Plugin "editor-menu" rows (ui/plugins/views.js PM.editorMenu) follow the core
   rows after a rule — stock's order.

   Every row edits through the SAME paths the palette/hotkeys use (main.js
   edWrap / edList / edEdit / Ed.replace), so an edit is one undo step and the
   save/census plumbing is the usual one. Loaded before main.js: main.js names
   are used at run time only. */
const EdMenu = (() => {
  const NO_EXTRACT = () => whySoon();   // note extraction (a new note from the selection, linked back)
  const NO_BASE = () => I18N.tk("bases-off", "Bases is turned off (Settings › Core plugins)");   // goal bases-p2: the reason the row is grey
  const SEARCH_LABEL_MAX = 40, SEARCH_TIP_MAX = 200;   // #639: user-perceived characters shown in / behind the "Search for" row
  const groupAt = t => groups().find(g => { const cm = Ed.cm(g); return cm && cm.dom.contains(t); }) || null;

  // ---- text ops: (value, selStart, selEnd) -> [value, selStart, selEnd] (main.js edEdit) ----
  const perLine = f => ch => ch.split("\n").map(l => (l.trim() ? f(l) : l)).join("\n");
  const heading = n => perLine(l => { const m = /^#{1,6}[ \t]+/.exec(l), body = m ? l.slice(m[0].length) : l; return n ? "#".repeat(n) + " " + body : body; });
  const task = perLine(l => {
    const t = /^(\s*)[-*+] \[.\] /.exec(l);
    if (t) return t[1] + l.slice(t[0].length);                       // a task already: off
    const m = /^(\s*)(?:[-*+]|\d+[.)])[ \t]+/.exec(l), ind = m ? m[1] : /^\s*/.exec(l)[0];
    return ind + "- [ ] " + l.slice(m ? m[0].length : ind.length);
  });
  const quote = ch => {
    const L = ch.split("\n"), on = L.every(l => /^>/.test(l));
    return L.map(l => (on ? l.replace(/^> ?/, "") : "> " + l)).join("\n");
  };
  const clearFmt = (v, a, b) => {
    if (a === b) return null;
    const s = v.slice(a, b).replace(/\*\*|~~|==|%%|[*`$]/g, "");
    return [v.slice(0, a) + s + v.slice(b), a, a + s.length];
  };
  const link = (o, c) => (v, a, b) => { const s = v.slice(a, b); return [v.slice(0, a) + o + s + c + v.slice(b), a + o.length, a + o.length + s.length]; };
  const extLink = (v, a, b) => {      // [sel]() — the caret goes where the next thing to type is: the URL, or the text when there is none
    const s = v.slice(a, b), at = s ? a + s.length + 3 : a + 1;
    return [v.slice(0, a) + "[" + s + "]()" + v.slice(b), at, at];
  };
  /* a BLOCK at the caret's line: an empty line takes it in place, a line with
     text gets it below after a blank line (stock Insert>Table, stock-actions.txt).
     apart (#533): the block must not touch a text line above it — "---" in place on
     the empty line directly under "Para" makes "Para" a setext H2 (CommonMark 4.3),
     so it goes in after a blank line there */
  const block = (text, at, apart) => (v, a, b) => {
    const l0 = v.lastIndexOf("\n", a - 1) + 1;
    let l1 = v.indexOf("\n", b); if (l1 < 0) l1 = v.length;
    if (!v.slice(l0, l1).trim()) {
      const up = l0 > 0 && apart && v.slice(v.lastIndexOf("\n", l0 - 2) + 1, l0 - 1).trim() ? "\n" : "";
      return [v.slice(0, l0) + up + text + v.slice(l1), l0 + up.length + at, l0 + up.length + at];
    }
    const ins = "\n\n" + text;
    return [v.slice(0, l1) + ins + v.slice(l1), l1 + 2 + at, l1 + 2 + at];
  };
  const fence = f => (v, a, b) => {   // ``` / $$: a selection is wrapped, a caret gets an empty block
    if (a === b) return block(f + "\n\n" + f, f.length + 1)(v, a, b);
    const s = v.slice(a, b), t = f + "\n" + s + "\n" + f;
    return [v.slice(0, a) + t + v.slice(b), a + f.length + 1, a + f.length + 1 + s.length];
  };
  const footnote = (v, a, b) => {      // [^n] at the caret, its definition at the end of the note, the caret there
    let n = 1;
    for (const m of v.matchAll(/\[\^(\d+)\]/g)) n = Math.max(n, +m[1] + 1);
    const ref = "[^" + n + "]", v1 = v.slice(0, b) + ref + v.slice(b);
    const v2 = v1 + (v1.endsWith("\n") || !v1 ? "" : "\n") + "\n" + ref + ": ";
    return [v2, v2.length, v2.length];
  };
  const TABLE = "|     |     |\n| --- | --- |\n|     |     |";

  /* the menu for the editor of group g. sel = the selected text ("" = caret),
     clip = the clipboard holds text. Rows run on g, focused first. */
  function rows(g, sel, clip, hit, word) {
    const go = fn => () => { closeMenu(); if (fg() !== g) focusGroup(g); Ed.focus(g); fn(); };
    const ed = f => go(() => edEdit(f));
    const line = f => go(() => edLine(f));
    const R = (title, fn, section, why, icon) => ({ title, fn, section, why, icon });
    const FORMAT = [
      R(I18N.m("Bold"), go(() => edWrap("**")), "selection.format.basic", undefined, "bold"),
      R(I18N.m("Italic"), go(() => edWrap("*")), "selection.format.basic", undefined, "italic"),
      R(I18N.m("Strikethrough"), go(() => edWrap("~~")), "selection.format.basic", undefined, "strikethrough"),
      R(I18N.m("Highlight"), go(() => edWrap("==")), "selection.format.basic", undefined, "highlight"),
      "---",
      R(I18N.m("Code"), go(() => edWrap("`", "code")), "selection.format.advanced", undefined, "code"),
      R(I18N.m("Math"), go(() => edWrap("$", "math")), "selection.format.advanced", undefined, "math"),
      R(I18N.m("Comment"), go(() => edWrap("%%", "comment")), "selection.format.advanced", undefined, "comment"),
      "---",
      R(I18N.m("Clear formatting"), ed(clearFmt), "selection.format.danger", undefined, "clearFormatting"),
    ];
    const PARAGRAPH = [
      R(I18N.m("Bullet list"), go(() => edList("bullet")), "paragraph.list", undefined, "bulletList"),
      R(I18N.m("Numbered list"), go(() => edList("numbered")), "paragraph.list", undefined, "numberedList"),
      R(I18N.m("Task list"), line(task), "paragraph.list", undefined, "taskList"),
      "---",
      ...[1, 2, 3, 4, 5, 6].map(n => R(I18N.tk("menu-heading-" + n, "Heading " + n), line(heading(n)), "paragraph.heading", undefined, "heading" + n)),
      R(I18N.m("Body"), line(heading(0)), "paragraph.heading", undefined, "bodyText"),
      "---",
      R(I18N.m("Quote"), line(quote), "paragraph.block", undefined, "quote"),
    ];
    const INSERT = [
      R(I18N.m("Footnote"), ed(footnote), "insert.basic", undefined, "footnote"),
      R(I18N.m("Table"), ed(block(TABLE, 2)), "insert.basic", undefined, "table"),
      R(I18N.m("Callout"), ed(block("> [!note]\n> ", 12)), "insert.basic", undefined, "callout"),
      R(I18N.m("Horizontal rule"), ed(block("---", 3, true)), "insert.basic", undefined, "horizontalRule"),
      "---",
      R(I18N.m("Code block"), ed(fence("```")), "insert.advanced", undefined, "codeBlock"),
      R(I18N.m("Math block"), ed(fence("$$")), "insert.advanced", undefined, "mathBlock"),
      // goal bases-p2 BASES-UI-6: a new base embedded at the cursor as ![[<path>]] (main.js bsInsertNew); Bases off = disabled
      (typeof basesOn === "function" && basesOn()) ? R(I18N.m("New base"), go(() => { bsInsertNew().catch(e => console.error("[bases] insert:", e)); }), "insert.advanced", undefined, "newBase")
        : R(I18N.m("New base"), null, "insert.advanced", NO_BASE(), "newBase"),
    ];
    const none = sel ? undefined : "";      // disabled with no hover reason: stock greys them the same way
    const ADD = [
      R(I18N.m("Add link"), ed(link("[[", "]]")), "selection-link", undefined, "addLink"),
      R(I18N.m("Add external link"), ed(extLink), "selection-link", undefined, "addExternalLink"),
      "---",
    ];
    const PAR = { title: I18N.m("Paragraph"), sub: PARAGRAPH, section: "", icon: "paragraph" }, INS = { title: I18N.m("Insert"), sub: INSERT, section: "", icon: "insert" };
    /* #144 toggles 8 + 9: clip = true | false | { off: "<refusal naming the toggle>" } (clip_has_text
       refused). App clipboard off: every clipboard row disabled with the refusal as its reason.
       Plugin clipboard off (a plugin is on this page): Copy / Cut run WebKit's own copy inside this
       click (execCommand: a real user gesture, CM6 fills the data), Paste rows disabled. */
    const off = clip && clip.off ? clip.off : "", appOff = /App clipboard\)/.test(off);
    const pasteWhy = appOff ? off : off ? off + " — use " + (/Mac/.test(navigator.platform) ? "Cmd" : "Ctrl") + "+V" : clip ? undefined : "";
    const viaKey = off && !appOff ? cmd => go(() => { if (!((g.pane && g.pane.ownerDocument) || document).execCommand(cmd)) say(off, "secclip"); }) : null;
    const CLIP = [
      R(I18N.m("Cut"), viaKey ? viaKey("cut") : go(() => clipCut(g)), "clipboard", appOff ? off : none, "cut"),
      R(I18N.m("Copy"), viaKey ? viaKey("copy") : go(() => clipCopy(g)), "clipboard", appOff ? off : none, "copy"),
      R(I18N.m("Paste"), go(() => clipPaste(g)), "clipboard", pasteWhy, "paste"),
      R(I18N.m("Paste as plain text"), go(() => clipPaste(g)), "clipboard", pasteWhy, "pasteAsPlainText"),
      R(I18N.m("Select all"), go(() => Ed.selectAll(g)), "clipboard", undefined, "selectAll"),
    ];
    /* C3-4: a right-click ON a link / embed (hit = linkHit(), the source span under
       the pointer) gets stock's target menus (RECON §A1 lp-link-internal / -external / lp-image) */
    if (hit && hit.kind === "image") return imageRows(g, hit, go);
    if (hit) {
      const editLink = R(I18N.m("Edit link"), go(() => { const cm = Ed.cm(g); if (cm) cm.dispatch({ selection: { anchor: hit.ea, head: hit.eb }, scrollIntoView: true }); }), "selection-link", undefined, "editLink");
      if (hit.kind === "ext") return [
        R(I18N.m("Open link in default browser"), go(() => openUrl(hit.url)), "open", undefined, "openLinkInDefaultBrowser"), "---",
        ...ADD, editLink, PAR, INS, "---", ...CLIP, "---",
        R(I18N.m("Copy URL"), go(() => clipPut(hit.url)), "clipboard", undefined, "copyUrl"),
      ];
      return [...noteOpenRows(g, hit, go), "---", ...ADD, editLink, PAR, INS, "---", ...CLIP, "---",
        copyPath(hit.path), "---", ...noteFileRows(hit, go), "---", "---", ...noteSysRows(hit, go)];
    }
    /* #639: the label shows the selection CLIPPED (whitespace collapsed, 40 characters + "…",
       OMenu.clip), localized with its placeholder (menu-search-for, every locales/<lang>/main.ftl);
       the hover title carries up to 200; the search itself runs on the FULL selection */
    const searchRow = () => {
      const shown = OMenu.clip(sel, SEARCH_LABEL_MAX);
      return { ...R(I18N.tk("menu-search-for", "Search for “" + shown + "”", { text: shown }), go(() => searchFor(sel)), "selection", undefined, "searchFor"), tip: OMenu.clip(sel, SEARCH_TIP_MAX) };
    };
    // #781: a comment on this passage, kept beside the note (Format > Comment writes %% markup into it); the first row. Without a selection: on the word under the pointer
    const out = (sel || word) && CMT.on() ? [R(I18N.m("Add comment"), go(() => CMT.addSelection(sel ? undefined : word)), "selection", undefined, "addComment"), "---", ...ADD] : [...ADD];
    if (sel) out.push(
      searchRow(),
      R(I18N.m("Extract current selection..."), null, "selection", NO_EXTRACT(), "extractSelection"));
    out.push({ title: I18N.m("Format"), sub: FORMAT, section: "selection.format", icon: "format" }, PAR, INS, "---", ...CLIP);
    return out;
  }

  // ---- C3-4: link / embed targets ----
  // why a row is disabled: the user reads one sentence (whySoon, ui/main.js); what is missing stands here
  const NO_RENAME = () => whySoon();    // renaming a note from a link: Rename... (cmdRename) renames the active tab's note
  const NO_MOVE = () => whySoon();      // moving a note from a link: the folder list (moveNoteTo) is wired on the tab menu only
  const NO_FILEOPEN = () => whySoon();  // a file-path opener: open_external takes a URL, not a vault path
  const NO_SYSEXP = () => whySoon();    // a file-manager handler: no command reveals a path in a file manager
  const NO_IMGTAB = () => whySoon();    // an image view: a tab here always holds a note, a graph or a canvas
  const NO_IMGCLIP = () => whySoon();   // an image clipboard write: clip_set_text (src-tauri/src/clip.rs) carries text only
  const NO_SWAP = () => whySoon();      // an attachment picker (a modal file suggester for the embed's new target)
  const NO_IMGFILE = () => whySoon();   // attachment file operations: rename/move/delete here work on notes (.md) only
  const R = (title, fn, section, why, icon) => ({ title, fn, section, why, icon });

  /* the note name a link target resolves to (notesCache = vault names without .md, main.js refreshTree) */
  function noteName(n) {
    const b = String(n || "").replace(/\.md$/i, "");
    const L = typeof notesCache !== "undefined" ? notesCache : [];
    return L.find(x => x === b) || L.find(x => x.endsWith("/" + b)) || b;
  }
  function imgName(n) {
    const L = typeof imgsCache !== "undefined" && imgsCache ? imgsCache : [];
    return L.find(x => x === n) || L.find(x => x.endsWith("/" + n)) || n;
  }
  /* the stock Copy path submenu: as Obsidian URL | from vault folder | from system root */
  function copyPath(path) {
    const root = String(vaultPath || "").replace(/[\\/]+$/, ""), vn = root.split(/[\\/]/).pop();
    const url = "obsidian://open?vault=" + encodeURIComponent(vn) + "&file=" + encodeURIComponent(path.replace(/\.md$/i, ""));
    const put = t => () => { closeMenu(); clipPut(t); };
    return { title: I18N.m("Copy path"), section: "info", icon: "copyPath", sub: [
      R(I18N.m("as Obsidian URL"), put(url), "info", undefined, "copyPath"),
      R(I18N.m("from vault folder"), put(path), "info", undefined, "copyPath"),
      R(I18N.m("from system root"), put(root + "/" + path), "info", undefined, "copyPath"),
    ] };
  }
  async function openNote(g, n, an, how) {     // the ctrl+click path of wikiClick, or a split to the right
    if (await cvLinkOpen(n, an, how === "window")) return;
    if (!Ed.resolves(n)) await createNote(n);  // stock: opening an unresolved link creates the note
    await flushSave(g);
    if (how === "window") return Popout.into(() => navigate(fg(), n, an));   // #763
    const t = mkTab(n);
    if (how === "right") { await splitWith(g, "row", t); return; }
    g.tabs.push(t);
    g.active = g.tabs.length - 1;
    await loadActive(g);
    if (an) await navAnchor(g, an);
  }
  const noteOpenRows = (g, h, go) => [
    R(I18N.m("Open in new tab"), go(() => openNote(g, h.note, h.anchor, "tab")), "open", undefined, "openInNewTab"),
    R(I18N.m("Open to the right"), go(() => openNote(g, h.note, h.anchor, "right")), "open", undefined, "openToRight"),
    R(I18N.m("Open in new window"), go(() => openNote(g, h.note, h.anchor, "window")), "open", undefined, "openNewWindow"),
  ];
  const noteFileRows = (h, go) => [
    R(I18N.m("Rename..."), null, "action", NO_RENAME(), "rename"),
    R(I18N.m("Move file to..."), null, "action", NO_MOVE(), "moveFileTo"),
    R(bmCache.includes(h.name) ? I18N.m("Remove bookmark") : I18N.m("Bookmark..."), go(() => toggleBm(h.name)), "action", undefined, bmCache.includes(h.name) ? "removeBookmark" : "bookmark"),
  ];
  const noteSysRows = (h, go) => [
    R(I18N.m("Open in default app"), null, "system", NO_FILEOPEN(), "openInDefaultApp"),
    R(I18N.m("Show in system explorer"), null, "system", NO_SYSEXP(), "showInSystemExplorer"),
    R(I18N.m("Reveal file in navigation"), go(() => bmReveal(h.name)), "system", undefined, "revealFileInNavigation"),
  ];
  function imageRows(g, h, go) {
    const cut = ed => go(() => {                // the embed's source span, replaced as ONE edit (edEdit)
      const cm = Ed.cm(g); if (!cm) return;
      cm.dispatch({ selection: { anchor: h.from, head: h.to } });
      edEdit((v, a, b) => { const s = ed(v.slice(a, b)); return [v.slice(0, a) + s + v.slice(b), a, a + s.length]; });
    });
    const sized = /\|\s*\d+(?:x\d+)?\s*\]\]$/.test(h.text);
    return [
      R(I18N.m("Copy image"), null, "clipboard", NO_IMGCLIP(), "copy"),
      R(I18N.m("Swap file..."), null, "action", NO_SWAP(), "swapFile"),
      R(I18N.m("Remove image"), cut(() => ""), "action", undefined, "removeImage"),
      R(I18N.m("Reset size"), sized ? cut(s => s.replace(/\|\s*\d+(?:x\d+)?\s*\]\]$/, "]]")) : null, "action", sized ? undefined : "", "resetSize"),
      "---",
      R(I18N.m("Open in new tab"), null, "open", NO_IMGTAB(), "openInNewTab"),
      R(I18N.m("Open to the right"), null, "open", NO_IMGTAB(), "openToRight"),
      R(I18N.m("Open in new window"), go(() => Popout.into(() => openImage(h.path))), "open", undefined, "openNewWindow"),   // #763
      "---",
      R(I18N.m("Rename..."), null, "action", NO_IMGFILE(), "rename"),
      R(I18N.m("Move file to..."), null, "action", NO_IMGFILE(), "moveFileTo"),
      R(I18N.m("Bookmark..."), null, "action", whySoon(), "bookmark"),   // no bookmarks of attachments: a bookmark is a note or PDF name (R9.4)
      "---",
      copyPath(h.path),
      "---",
      R(I18N.m("Open in default app"), null, "system", NO_FILEOPEN(), "openInDefaultApp"),
      R(I18N.m("Show in system explorer"), null, "system", NO_SYSEXP(), "showInSystemExplorer"),
      R(I18N.m("Reveal file in navigation"), go(() => bmReveal(h.path)), "system", undefined, "revealFileInNavigation"),
      "---",
      { title: I18N.m("Delete image"), section: "danger", why: NO_IMGFILE(), warn: true, icon: "delete" },
    ];
  }
  /* classify one source span: [[x]] / ![[x]] / [t](u) / ![a](u) / a bare url */
  function classify(text) {
    let m;
    if ((m = /^(!?)\[\[([^\]|#]*)(?:#([^\]|]*))?(?:\|[^\]]*)?\]\]$/.exec(text))) {
      const t = m[2].trim(), inner = 2 + m[1].length;
      const ea = inner, eb = inner + m[2].length;
      if (m[1] && Ed.isImg(t)) return { kind: "image", target: t, ea, eb };
      return { kind: "note", target: t, anchor: m[3] || "", ea, eb };
    }
    if ((m = /^(!?)\[([^\]]*)\]\(([^)]*)\)$/.exec(text))) {
      const u = m[3].trim(), ea = m[1].length + m[2].length + 3, eb = ea + m[3].length;
      if (/^https?:\/\//i.test(u)) return m[1] ? { kind: "imgremote" } : { kind: "ext", url: u, ea, eb };
      if (/^[a-z][a-z0-9+.-]*:/i.test(u)) return null;
      let p = u; try { p = decodeURIComponent(u); } catch (_) { /* keep raw */ }
      const h = p.indexOf("#"), f = h >= 0 ? p.slice(0, h) : p;
      if (m[1]) return Ed.isImg(f) ? { kind: "image", target: f, ea, eb } : null;
      return { kind: "note", target: f, anchor: h >= 0 ? p.slice(h + 1) : "", ea, eb };
    }
    if (/^https?:\/\//i.test(text)) return { kind: "ext", url: text, ea: 0, eb: text.length };
    return null;
  }
  const SPAN_RE = /!?\[\[[^\]\n]*\]\]|!?\[[^\]\n]*\]\([^)\n]*\)|https?:\/\/[^\s<>()]+/g;
  /* the document position under a right-click. Over an LP image embed the app logged
     [jserr:TypeError: ... evaluating 's.isText'] and opened no menu (#37 box run), so a throw
     from posAtCoords falls back to the target's own DOM position */
  function ptPos(cm, e) {
    try { return cm.posAtCoords({ x: e.clientX, y: e.clientY }); } catch (_) {}
    try { return cm.posAtDOM(e.target, 0); } catch (_) { return null; }
  }
  /* the link / embed under a right-click, BEFORE the caret moves (a moved caret re-renders the LP row
     raw and the element is gone). Column = the text before the element in its .cm-line (an LP row's
     textContent === its source line); Source mode has no link elements, so it falls back to the
     position under the pointer. */
  function linkHit(cm, e) {
    const el = e.target.closest && e.target.closest("a.wl, a.lt, a.ext, a.url, img.vimg, span.imgmiss");
    let line, col;
    const row = el && Ed.rowOf(el);
    if (row) {
      try { line = cm.state.doc.lineAt(cm.posAtDOM(row, 0)); } catch (_) { return null; }
      col = 0;
      const w = document.createTreeWalker(row, NodeFilter.SHOW_TEXT);
      for (let n; (n = w.nextNode());) {
        if (el.contains(n) || !(n.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_FOLLOWING)) break;
        col += n.nodeValue.length;
      }
      if (el.tagName === "A") col += 1;      // inside the label, past any opening marker
    } else {
      const p = ptPos(cm, e);
      if (p == null) return null;
      line = cm.state.doc.lineAt(p); col = p - line.from;
    }
    for (const m of line.text.matchAll(SPAN_RE)) {
      if (col < m.index || col > m.index + m[0].length) continue;
      const c = classify(m[0]);
      if (!c || c.kind === "imgremote") return null;
      const from = line.from + m.index, h = Object.assign(c, { from, to: from + m[0].length, text: m[0], ea: from + c.ea, eb: from + c.eb });
      if (h.kind === "note") { h.note = h.target || curOf(fg()); h.name = noteName(h.note); h.path = h.name + ".md"; }
      if (h.kind === "image") h.path = imgName(h.target);
      return h;
    }
    return null;
  }
  /* #144 toggles 8 + 9: a clipboard refusal names its toggle — say it (the notice), do not just log it */
  const clipErr = what => err => { console.warn(what + ":", err); const m = String(err && err.message || err); if (/^EPERM: /.test(m) && typeof say === "function") say(m, "secclip"); };
  async function clipPut(t) { await inv("clip_set_text", { text: t }).catch(clipErr("clip_set_text")); }
  function openUrl(u) {          // the S1 choke point: open_external re-checks the scheme in Rust
    inv("open_external", { url: u }).catch(err => console.warn("open_external:", err));
  }

  /* reading view (RECON §A1 rv-*): menus on links only; a selection gets "Add comment" (#781) and "Copy"
     (Q4: an app .menu, not WebKit's native one). Anywhere else: no menu, as in stock. */
  function openReading(e) {
    const P = e.target.closest(".preview");
    if (!P) return false;
    const g = (typeof gOf === "function" && gOf(P)) || fg(), x = e.clientX, y = e.clientY;
    const go = fn => () => { closeMenu(); fn(); };
    const a = e.target.closest("a.wiki, a.internal-link, a.ext");
    const s = Cur.sel(), st = s && !s.isCollapsed && P.contains(s.anchorNode) ? s.toString() : "";
    let rows = null, mt = "";
    if (a && a.classList.contains("ext")) {
      const u = a.getAttribute("href");
      mt = "read:ext";
      rows = [R(I18N.m("Open link in default browser"), go(() => openUrl(u)), "open", undefined, "openLinkInDefaultBrowser"), "---",
        R(I18N.m("Copy"), go(() => clipPut(st || a.textContent)), "clipboard", undefined, "copy"), "---",
        R(I18N.m("Copy URL"), go(() => clipPut(u)), "clipboard", undefined, "copyUrl")];
    } else if (a) {
      const n = wikiTarget(a) || curOf(g), h = { note: n, anchor: wikiAnchor(a), name: noteName(n) };
      h.path = h.name + ".md";
      mt = "read:link";
      rows = [...noteOpenRows(g, h, go), "---", ...noteFileRows(h, go), "---",
        R(I18N.m("Copy"), go(() => clipPut(st || a.textContent)), "clipboard", undefined, "copy"), "---",
        copyPath(h.path), "---", ...noteSysRows(h, go)];
    } else if (st) {
      mt = "read:sel";
      rows = [R(I18N.m("Copy"), go(() => clipPut(st)), "clipboard", undefined, "copy")];
    }
    const ps = rows && st ? CMT.readPassage(g) : null;     // #781: read now, the click on the row may take the selection away
    if (ps) rows.unshift(R(I18N.m("Add comment"), go(() => { if (fg() !== g) focusGroup(g); CMT.addSelection(ps); }), "selection", undefined, "addComment"), "---");
    if (!rows) return true;                  // reading view, no target: no menu (stock)
    closeMenu();
    const B = OMenu.shell();
    B.el.dataset.mt = mt;
    B.add(rows);
    placeMenu(B.el, x, y);
    return true;
  }
  function searchFor(s) {
    if (!sideOpen) cmdToggleSide();
    setPane("search");
    const q = $("sinput");
    q.value = s;
    q.dispatchEvent(new Event("input", { bubbles: true }));
  }
  const selText = g => { const s = Ed.sel(g); return s && !s.empty ? Ed.slice(g, s) : ""; };
  async function clipCopy(g) { const t = selText(g); if (t) await inv("clip_set_text", { text: t }).catch(clipErr("clip_set_text")); }
  async function clipCut(g) {
    const s = Ed.sel(g), t = selText(g);
    if (!t) return;
    try { await inv("clip_set_text", { text: t }); } catch (err) { clipErr("clip_set_text")(err); return; }   // never delete what did not reach the clipboard
    if (!edEditable()) return;
    Ed.replace(g, s, "", "cut");
  }
  async function clipPaste(g) {
    let t = null;
    try { t = await inv("clip_text"); } catch (err) { clipErr("clip_text")(err); }
    if (!t || !edEditable()) return;
    Ed.replace(g, Ed.sel(g), t, "paste");
  }

  /* the contextmenu event inside a .cm-editor. A right-click OUTSIDE the
     selection moves the caret there first (stock); inside it keeps it, so the
     selection rows act on it. Returns true when the menu is ours. */
  /* C3-7 (T3): the LP table widget's menu (RECON §A1 lp-table-cell / lp-table-header):
       Row > | Column > | --- | Sort by column (A to Z) | Sort by column (Z to A)
     No generic editor rows, no plugin rows, and the caret does NOT move (the
     widget stays rendered). Every op is a text transform on the table's pipe
     source in Rust (src-tauri/src/mdtable.rs table_op, unit-tested against
     stock's outputs), re-padded like stock, applied as ONE undo step. */
  const tidy = L => L.filter((x, i, a) => !(x === "---" && (i === 0 || a[i - 1] === "---" || i === a.length - 1)));
  async function tableOp(cm, from, src, op, row, col) {
    if (!edEditable()) return;
    let out;
    try { out = await inv("table_op", { src, op, row, col }); } catch (err) { console.warn("table_op:", err); return; }
    const to = from + src.length;
    if (cm.state.sliceDoc(from, to) !== src || out === src) return;      // edited while Rust worked: drop it
    cm.dispatch({ changes: { from, to, insert: out },
                  annotations: [CMc.isolateHistory.of("full"), CMs.Transaction.userEvent.of("os.table")] });
  }
  function openTable(e, g, cm, cell) {
    const w = cell.closest(".cm-table-widget");
    let p0;
    try { p0 = cm.posAtDOM(w, 0); } catch (_) { return; }
    const b = Ed.tblBlocks(cm.state.doc).find(x => x.from === p0);
    if (!b) return;
    if (fg() !== g) focusGroup(g);
    const src = cm.state.sliceDoc(b.from, b.to), r = +cell.dataset.r || 0, c = +cell.dataset.c || 0;
    const nr = b.rows.length, nc = b.cols;
    const R = (title, o, section, why, icon) => ({ title, section, why, icon, fn: () => { closeMenu(); tableOp(cm, b.from, src, o, r, c); } });
    const rowSub = tidy([R(I18N.m("Add row above"), "row-above", "table.row.add", undefined, "tableAddRow"), R(I18N.m("Add row below"), "row-below", "table.row.add", undefined, "tableAddRow"), "---",
      ...(r > 0 ? [R(I18N.m("Move row up"), "row-up", "table.row.move", undefined, "moveUp")] : []),
      ...(r < nr - 1 ? [R(I18N.m("Move row down"), "row-down", "table.row.move", undefined, "moveDown")] : []), "---",
      R(I18N.m("Duplicate row"), "row-dup", "table.row.edit", undefined, "duplicate"),
      R(I18N.m("Delete row"), "row-del", "table.row.edit", nr > 1 ? undefined : I18N.t("tbl-no-row"), "delete")]);
    const colSub = tidy([R(I18N.m("Add column to the left"), "col-left", "table.col.add", undefined, "tableAddColumn"), R(I18N.m("Add column to the right"), "col-right", "table.col.add", undefined, "tableAddColumn"), "---",
      ...(c > 0 ? [R(I18N.m("Move column left"), "col-move-left", "table.col.move", undefined, "moveLeft")] : []),
      ...(c < nc - 1 ? [R(I18N.m("Move column right"), "col-move-right", "table.col.move", undefined, "moveRight")] : []), "---",
      R(I18N.m("Align left"), "align-left", "table.col.align", undefined, "alignLeft"), R(I18N.m("Align center"), "align-center", "table.col.align", undefined, "alignCenter"), R(I18N.m("Align right"), "align-right", "table.col.align", undefined, "alignRight"), "---",
      R(I18N.m("Duplicate column"), "col-dup", "table.col.edit", undefined, "duplicate"),
      R(I18N.m("Delete column"), "col-del", "table.col.edit", nc > 1 ? undefined : I18N.t("tbl-no-col"), "delete")]);
    const x = e.clientX, y = e.clientY;
    closeMenu();
    const B = OMenu.shell();
    B.el.dataset.mt = "editor:lp-table-" + (r === 0 ? "header" : "cell");
    B.add([{ title: I18N.m("Row"), section: "table", icon: "tableRow", sub: rowSub }, { title: I18N.m("Column"), section: "table", icon: "tableColumn", sub: colSub }, "---",
      R(I18N.m("Sort by column (A to Z)"), "sort-asc", "table-sort", nr > 2 ? undefined : I18N.t("tbl-no-sort"), "sortAsc"),
      R(I18N.m("Sort by column (Z to A)"), "sort-desc", "table-sort", nr > 2 ? undefined : I18N.t("tbl-no-sort"), "sortDesc")]);
    placeMenu(B.el, x, y);
  }

  function open(e) {
    const g = groupAt(e.target), cm = g && Ed.cm(g);
    const t = g && g.active >= 0 ? g.tabs[g.active] : null;
    if (!cm || !t || t.kind || t.mode === "reading") return false;
    const cell = e.target.closest(".cm-table-widget th, .cm-table-widget td");
    if (cell && cm.dom.contains(cell)) { openTable(e, g, cm, cell); return true; }   // C3-7: before the caret moves into the table
    const p = ptPos(cm, e), r = cm.state.selection.main;
    const inSel = !r.empty && p != null && p >= r.from && p <= r.to;
    const hit = inSel ? null : linkHit(cm, e);            // C3-4: read the target BEFORE the caret re-renders the row
    if (p != null && !inSel) cm.dispatch({ selection: { anchor: p } });
    if (fg() !== g) focusGroup(g);
    // a right-click on a link/embed never reaches CM's mousedown (C3-1), so nothing focused the
    // editor: focus it like a native right-click would, or keys after Escape go nowhere
    if (!cm.hasFocus) cm.focus();
    const sel = selText(g), x = e.clientX, y = e.clientY, word = !sel && !hit && p != null ? CMT.word(cm, p, e) : null;
    closeMenu();
    const ask = inv("clip_has_text").catch(err => { const m = String(err && err.message || err); return /^EPERM: /.test(m) ? { off: m } : false; });   // #144: a refusal disables the rows WITH its reason
    ask.then(clip => {
      if (fg() !== g || selText(g) !== sel) return;       // the world moved while we asked: no stale menu
      const B = OMenu.shell();
      B.el.dataset.mt = "editor:" + (t.mode === "source" ? "src" : "lp") + (hit ? "-" + (hit.kind === "note" ? "link" : hit.kind) : sel ? "-sel" : "");
      B.add(rows(g, sel, clip && clip.off ? clip : !!clip, hit, word));
      if (PMENU && PMENU.editorMenu) PMENU.editorMenu(e, B);   // plugin rows after the core rows (stock order)
      closeMenu();
      placeMenu(B.el, x, y);
    });
    return true;
  }
  return { open, openReading, rows, linkHit, classify, ops: { heading, task, quote, clearFmt, extLink, block, fence, footnote, TABLE } };
})();
