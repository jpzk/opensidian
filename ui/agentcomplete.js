// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* #714: completion in the Agent's prompt box (ui/agentchat.js). "[[" lists the vault's files (notes, canvases,
   and every other file the quick switcher knows); typing narrows the list; Enter, Tab or a click writes
   [[<vault path with extension>]], the exact path the Agent's tools take (mcp-core VaultPath). Arrows move, Escape
   closes and keeps the text. #723: "/" as the first word lists the saved prompts (the notes in agent/prompts); a
   pick writes "/<name> ", and Rust puts the note's text in its place when the message is sent (agentchat/prompts.rs).
   Nothing is sent and no file is read here: it only edits the draft.
   agentchat.js repaints its whole pane on every run event, so the open list lives here and is drawn again on the
   new box: bind(box, foot, session) while painting, sync() once the focus and the selection are back.
   Strings: agc-* (locales/<lang>/main.ftl). */
(() => {
  "use strict";
  const T = window.__TAURI__;   // captured at load: plugins/loader.js deletes window.__TAURI__ before any plugin runs
  if (!T || !T.core) return;
  const inv = (c, a) => T.core.invoke(c, a);
  const tr = (id, en) => { try { if (window.I18N && typeof window.I18N.tk === "function") return window.I18N.tk(id, en); } catch (_) {} return en; };
  const icon = n => (typeof lucideSvg === "function" ? lucideSvg(n) : "");
  const MAX = 8;   // rows, as the editor's [[ list

  let ta = null, foot = null, sess = "";   // the box on screen
  let open = null;                         // { kind, from, to, q, rows, sel }
  let off = -1;                            // Escape closed the list of the [[ or / at this offset: it stays closed
  let files = null, prompts = null, loading = 0;   // the vault's files, the saved prompts ([{name, hint}]); read again each time a list opens (the last ones show meanwhile)

  /* what the caret is in -> the text a pick replaces. #723: the first word of the message, "/name" -> a saved
     prompt. #714: an open [[ on the caret's line -> a file; a caret inside a finished [[x]] replaces all of it, so
     a pick never leaves half a link behind. */
  function context(text, caret) {
    const cmd = /^\s*\/([^\s/]*)$/.exec(text.slice(0, caret));
    if (cmd) return { kind: "prompt", from: caret - cmd[1].length - 1, to: caret + /^\S*/.exec(text.slice(caret))[0].length, q: cmd[1] };
    const line = text.slice(0, caret).split("\n").pop(), at = line.lastIndexOf("[[");
    if (at < 0) return null;
    const q = line.slice(at + 2);
    if (q.includes("]]")) return null;
    const rest = text.slice(caret).split("\n")[0], end = rest.indexOf("]]");
    const inside = end >= 0 && !rest.slice(0, end).includes("[[");
    return { kind: "file", from: caret - q.length - 2, to: inside ? caret + end + 2 : caret, q };
  }

  // a path that can stand in [[ ]] and that the tools take: no control character or backslash, no "]]" of its own
  function mentionable(p) { return !/[\u0000-\u001f\u007f-\u009f\\]/.test(p) && !p.includes("]]") && !p.endsWith("]"); }

  /* lower = better, -1 = no match: in the file name, then in the path, then the letters in order */
  function score(q, path) {
    const l = path.toLowerCase(), k = q.trim().toLowerCase();
    if (!k) return 0;
    const inName = l.slice(l.lastIndexOf("/") + 1).indexOf(k);
    if (inName >= 0) return inName;
    const inPath = l.indexOf(k);
    if (inPath >= 0) return 1000 + inPath;
    let pos = 0;
    for (const c of k) { pos = l.indexOf(c, pos); if (pos < 0) return -1; pos += c.length; }
    return 100000;
  }
  /* the best rows for q; of equal ones the open and recently used files come first, then the shorter path */
  function rank(q, all, recent, max) {
    const seen = new Map(recent.map((p, i) => [p, i])), age = p => (seen.has(p) ? seen.get(p) : recent.length);
    return all.map(p => [score(q, p), p]).filter(x => x[0] >= 0)
      .sort((a, b) => a[0] - b[0] || age(a[1]) - age(b[1]) || a[1].length - b[1].length || (a[1] < b[1] ? -1 : 1))
      .slice(0, max).map(x => x[1]);
  }

  function recent() {
    const out = [], add = n => { if (n) out.push(n + ".md"); };
    try {
      const g = typeof state !== "undefined" && state && typeof fg === "function" ? fg() : null;
      if (g && g.active >= 0 && g.tabs[g.active] && !g.tabs[g.active].kind) add(g.tabs[g.active].name);
      if (g) for (const t of g.tabs) if (t && !t.kind) add(t.name);
      if (typeof mruList !== "undefined") mruList.forEach(add);
    } catch (_) {}
    return [...new Set(out)];
  }
  async function load(kind) {
    const n = ++loading, none = () => [];
    if (kind === "prompt") {
      const got = await inv("agentchat_prompts").catch(none);
      if (n !== loading) return;
      prompts = got;
      if (open) update();
      return;
    }
    const [notes, boards, rest] = await Promise.all([
      inv("list_notes").catch(none), typeof qsCanvasList === "function" ? qsCanvasList().catch(none) : [], inv("qs_files").catch(none)]);
    if (n !== loading) return;
    files = [...new Set(notes.map(p => p + ".md").concat(boards, rest))].filter(mentionable);
    if (open) update();
  }

  /* after every change of the text or the caret: open, narrow or close the list. typed = the user changed the
     text; only that opens a list, moving the caret through an old draft does not. */
  function update(typed) {
    if (!ta || !ta.isConnected || document.activeElement !== ta || ta.selectionStart !== ta.selectionEnd) return close();
    const c = context(ta.value, ta.selectionStart);
    if (!c) { off = -1; return close(); }
    if (c.from === off) return close();
    off = -1;
    if (!open && !typed) return;
    if (!open || open.kind !== c.kind) load(c.kind);
    const rows = c.kind === "prompt" ? rank(c.q, (prompts || []).map(p => p.name), [], MAX) : rank(c.q, files || [], recent(), MAX);
    const same = open && open.kind === c.kind && open.from === c.from && open.q === c.q ? rows.indexOf(open.rows[open.sel]) : -1;   // a repaint keeps the marked row
    open = { ...c, rows, sel: Math.max(0, same) };
    draw();
  }
  function close() {
    open = null; undraw();
  }
  function undraw() {
    for (const n of document.querySelectorAll("#pane-agent .agc-ac")) n.remove();
    if (ta) { ta.removeAttribute("aria-activedescendant"); ta.removeAttribute("aria-controls"); }
  }
  function rowIcon(p) {
    const e = p.slice(p.lastIndexOf(".") + 1).toLowerCase();
    return e === "md" ? "file-text" : e === "canvas" ? "layout-dashboard" : e === "base" ? "table"
      : /^(png|jpe?g|gif|webp|svg|bmp|avif)$/.test(e) ? "image" : "file";
  }
  function row(p, i) {
    const d = document.createElement("div"), cut = p.lastIndexOf("/"), saved = open.kind === "prompt" ? prompts.find(x => x.name === p) : null;
    d.className = "agc-acopt" + (i === open.sel ? " is-sel" : ""); d.id = "agc-ac-" + i; d.dataset.path = p;
    d.setAttribute("role", "option"); d.setAttribute("aria-selected", i === open.sel ? "true" : "false");
    const ic = document.createElement("span"), name = document.createElement("span"), dir = document.createElement("span");
    ic.className = "agc-acic"; ic.innerHTML = icon(saved ? "text" : rowIcon(p));
    name.className = "agc-acname"; name.textContent = saved ? "/" + p : p.slice(cut + 1).replace(/\.md$/, "");
    if (saved) name.dir = "auto";   // the slash stands before the name, also in a right-to-left UI (it is neutral: without this it lands behind a Latin name)
    dir.className = "agc-acdir"; dir.textContent = saved ? saved.hint : cut > 0 ? p.slice(0, cut) : "";
    d.append(ic, name, dir);
    d.onmousedown = ev => { ev.preventDefault(); if (ev.button === 0) pick(i); };   // preventDefault: the box keeps the focus
    return d;
  }
  function draw() {
    undraw();
    if (!open || !foot) return;
    const none = open.kind === "prompt" && prompts && !prompts.length && !open.q;   // "/" alone and no saved prompt: say where they live
    if (!open.rows.length && !none) return;
    const box = document.createElement("div");
    box.className = "agc-ac"; box.id = "agc-ac"; box.dataset.kind = open.kind;
    if (none) { box.classList.add("agc-ac-none"); box.setAttribute("role", "status"); box.textContent = tr("agc-ac-no-prompts", "No saved prompts yet. A note in agent/prompts becomes a / command."); foot.appendChild(box); return; }
    box.setAttribute("role", "listbox"); box.setAttribute("aria-label", open.kind === "prompt" ? tr("agc-ac-prompts", "Saved prompts") : tr("agc-ac-files", "Files to mention"));
    open.rows.forEach((p, i) => box.appendChild(row(p, i)));
    foot.appendChild(box);
    ta.setAttribute("aria-controls", "agc-ac"); ta.setAttribute("aria-activedescendant", "agc-ac-" + open.sel);
    box.children[open.sel].scrollIntoView({ block: "nearest" });
  }
  function pick(i) {
    const p = open && open.rows[i]; if (!p) return;
    const { from, to } = open, text = open.kind === "file" ? "[[" + p + "]]" : "/" + p + (/^\s/.test(ta.value.slice(to)) ? "" : " ");
    ta.focus({ preventScroll: true }); ta.setSelectionRange(from, to);
    // insertText keeps the box's undo history and fires "input", which closes the list (the caret is past the ]] or the name)
    if (!document.execCommand("insertText", false, text)) {
      ta.setRangeText(text, from, to, "end");
      ta.dispatchEvent(new Event("input"));
    }
  }

  /* a keydown of the box; true = it belonged to the list */
  function key(ev) {
    if (!open || ev.isComposing || ev.ctrlKey || ev.metaKey || ev.altKey || ev.shiftKey) return false;
    if (ev.key === "Escape") {   // also while the first load runs: the list must not open after it
      const shown = document.querySelectorAll("#pane-agent .agc-ac").length > 0;
      off = open.from; close();
      if (shown) { ev.preventDefault(); ev.stopPropagation(); }
      return shown;
    }
    if (!open.rows.length) return false;
    /* a prompt name typed out in full is ready: Enter sends it (Tab still writes the space after it). The case may
       differ, as in prompts.rs, unless two names differ only in case: then Enter takes the marked row */
    const same = p => p.toLowerCase() === open.q.toLowerCase();
    if (ev.key === "Enter" && open.kind === "prompt" && (open.rows[open.sel] === open.q || (same(open.rows[open.sel]) && open.rows.filter(same).length === 1))) return false;
    const n = open.rows.length;
    if (ev.key === "ArrowDown" || ev.key === "ArrowUp") { open.sel = (open.sel + (ev.key === "ArrowDown" ? 1 : n - 1)) % n; draw(); }
    else if (ev.key === "Enter" || ev.key === "Tab") pick(open.sel);
    else return false;
    ev.preventDefault(); ev.stopPropagation();
    return true;
  }

  function bind(box, parent, session) {
    if (session !== sess) { open = null; off = -1; sess = session; }
    ta = box; foot = parent;
    box.setAttribute("aria-autocomplete", "list");
    box.addEventListener("input", () => update(true));
    for (const ty of ["keyup", "mouseup"]) box.addEventListener(ty, () => { if (open) update(); });
    box.addEventListener("blur", () => setTimeout(() => { if (open && document.activeElement !== ta) close(); }, 0));   // a repaint gives the focus back at once
  }

  Object.defineProperty(window, "__osAgentComplete", { value: Object.freeze({ bind, key, sync: () => { if (open) update(); } }), writable: false, configurable: false });
})();
