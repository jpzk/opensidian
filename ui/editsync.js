// SPDX-License-Identifier: GPL-3.0-or-later
/* editsync (goal 098 file history, area "editor"): every OPEN editor of a note
   follows the note's disk bytes — a File recovery Restore, an external write, or
   a save made in another pane of the same note.

   - one undo step: a followed change is dispatched as ONE minimal change with
     isolateHistory "full" (EdSync.apply), never a fresh editor state, so Ctrl+Z in
     that pane takes the restore (or the other pane's save) back and Ctrl+Y /
     Ctrl+Shift+Z redoes it (FR-CONC-03 / FR-CONC-08). setText would wipe history.
   - every pane: split panes, other groups and BACKGROUND tabs of the note all
     follow (FR-CONC-01 / FR-CONC-08); a background tab is no longer re-read
     from disk on activation (that re-read was a fresh state = no undo).
   - unsaved typing is never dropped (FR-CONC-06 / DEVIATE-SAFER FR-CONC-07): a
     dirty editor gets a three-way merge (EdSync.merge3: base = the bytes it last saw
     on disk, mine = its buffer, theirs = the new disk bytes). Non-overlapping
     changes are both applied; overlapping ones keep the buffer. The merged
     buffer is saved at once with the notice "<note> has been modified
     externally, merging changes automatically.".
   - while the File recovery modal is open the typing autosave is HELD (released
     on close, flushed before open), so text typed into an editor just before
     Restore is merged on top of the restored version instead of racing it.

   Pure helpers (diff / merge3) carry no DOM and are unit-tested in
   src-tauri/tests/editsync.rs (JavaScriptCore). */
const EdSync = {
  /* the editor (CM6) holds every note with LF line breaks, whatever the bytes on disk: CRLF / CR are compared and
     applied as LF, so a CRLF note on disk is NOT a dirty editor (FR-TYPES-06: Restore of a CRLF version stays raw) */
  lf: s => String(s).replace(/\r\n?/g, "\n"),
  /* a -> b as ONE change (common prefix / suffix): {from, to, insert} in a's coords, or null when equal */
  diff(a, b) {
    if (a === b) return null;
    const m = Math.min(a.length, b.length);
    let p = 0, s = 0;
    while (p < m && a.charCodeAt(p) === b.charCodeAt(p)) p++;
    while (s < m - p && a.charCodeAt(a.length - 1 - s) === b.charCodeAt(b.length - 1 - s)) s++;
    return { from: p, to: a.length - s, insert: b.slice(p, b.length - s) };
  },
  /* three-way merge -> {text, conflict}. Both sides' changes are one hunk each in
     base coordinates. Disjoint (touching ends allowed) -> both applied; inserts
     at the same point -> mine first. Overlap -> conflict: mine is kept whole. */
  merge3(base, mine, theirs) {
    base = String(base); mine = String(mine); theirs = String(theirs);
    if (mine === theirs) return { text: mine, conflict: false };
    const m = EdSync.diff(base, mine), t = EdSync.diff(base, theirs);
    if (!m) return { text: theirs, conflict: false };
    if (!t) return { text: mine, conflict: false };
    if (m.to <= t.from)
      return { text: base.slice(0, m.from) + m.insert + base.slice(m.to, t.from) + t.insert + base.slice(t.to), conflict: false };
    if (t.to <= m.from)
      return { text: base.slice(0, t.from) + t.insert + base.slice(t.to, m.from) + m.insert + base.slice(m.to), conflict: false };
    return { text: mine, conflict: true };
  },
  /* replace a CM6 view's doc with `text` as ONE undoable change; true if it changed */
  apply(cm, text) {
    if (!cm) return false;
    const cur = cm.state.doc.toString(), d = EdSync.diff(cur, EdSync.lf(text));
    if (!d) return false;
    cm.dispatch(cm.state.update({ changes: d,
      annotations: [CMc.isolateHistory.of("full"), CMs.Transaction.userEvent.of("os.sync")] }));
    return true;
  },
  /* edit 17.8a/17.8b (R17.8): a write by ANOTHER process (not a File recovery Restore, not a pane of this app)
     replaces the doc with a FRESH history: ctrl+z must not resurrect the previous file, ctrl+shift+z must not
     re-apply a redo recorded against it. The selection is mapped through the change, like apply's. */
  fresh(v, text) {
    const cm = v && v.cm;
    if (!cm) return false;
    const t = EdSync.lf(text), d = EdSync.diff(cm.state.doc.toString(), t);
    if (!d) return false;
    const sel = cm.state.selection.map(cm.state.changes(d));
    if (v._pxI != null) v._ext[v._pxI] = Ed.PX.of(Ed.pxExt(v));   // the fresh state carries the CURRENT plugin extensions (Ed.setText)
    if (v._csI != null) v._ext[v._csI] = Ed.csMountExt();          // #538: and the CURRENT cursor style
    if (v._fhI != null) v._ext[v._fhI] = Ed.fhMountExt();          // fold-heading: and the CURRENT Fold heading setting
    if (v._vimI != null) v._ext[v._vimI] = Ed.vimMountExt();       // #657: and the CURRENT Vim key bindings setting
    EdSync.keepPlace(cm, d, () => {
      cm.setState(CMs.EditorState.create({ doc: t, selection: sel, extensions: v._ext }));
      v._fresh = null; v._Ld = null; v._snap = null;
      Ed.hfRestore(v);                     // fold-heading: a fresh state has no folds; the note's record re-applies (R7)
    });
    return true;
  },
  /* #672: CM6 draws a fresh state from its top and the scroller falls to 0, so a note that another process wrote while
     it was read or scrolled jumped to its first line. Run `set` (the setState) and give the line on top back, at the same
     px; `d` = the change old -> new text (EdSync.diff), null when equal. No Ed.holdLand: it would pull against a scroll
     bar thumb that is held down right now. */
  keepPlace(cm, d, set) {
    const at = Ed.snapOf(cm), p = at && !at.top ? EdSync.mapPos(d, cm.state.doc.line(at.l + 1).from) : -1, l = p < 0 ? null : EdSync.letterNow(cm);
    set();
    if (p < 0) return;
    /* In a line higher than the view the px below its top do not find the place again: CM6 draws only a part of a very long line and guesses the rest, so
       another part of the paragraph stood there (2000 px back under a held thumb). Aim at the letter that was on top: CM6 draws the text around it */
    const q = l ? EdSync.mapPos(d, l[0]) : -1, doc = cm.state.doc, same = q >= 0 && doc.lineAt(q).number === doc.lineAt(p).number;
    cm.dispatch({ effects: Ed.snapFx(cm, same ? q : p, at.c - Ed.scOff(cm)) });
    cm.measure();                          // now, not in the next frame: nobody sees the top in between
    for (let i = 0; same && i < 3; i++) {
      const y = Ed.letterY(cm, q), k = y === null ? 0 : y - cm.scrollDOM.getBoundingClientRect().top - l[1]; if (Math.abs(k) <= 1) break;
      cm.scrollDOM.scrollTop += k; cm.measure();
    }
  },
  letterNow(cm) {                          // -> [pos, px below the top of the view] of the letter on top in a line higher than the view, else null
    const b = cm.scrollDOM.getBoundingClientRect();
    for (const el of cm.contentDOM.children) { const r = el.getBoundingClientRect(); if (!r.height || r.bottom <= b.top + 1) continue;
      const s = el.classList.contains("cm-line") ? Ed.letterOnTop(cm, el, r, b) : null; return s && [s[0], s[1] - b.top]; }
    return null;
  },
  /* where a position of the old text is in the new one (`d` as in diff); a place inside the replaced part -> its start */
  mapPos: (d, p) => !d || p < d.from ? p : p >= d.to ? p + d.insert.length - (d.to - d.from) : d.from,
  MERGE_MSG: n => String(n).replace(/\.md$/, "") + " has been modified externally, merging changes automatically.",
  /* every open, loaded editor of `name` except `src` (the view whose save wrote
     `text`) follows `text`, the note's bytes on disk now. -> the groups whose
     ACTIVE editor is dirty after the merge (the caller saves them). */
  async follow(name, text, src, ext) {   // ext: the bytes came from another process (onVaultChanged, no Restore open)
    const dirty = [];
    for (const h of groups()) for (const t of h.tabs.slice()) {
      if (t.kind || t.name !== name) continue;
      const v = t.view;
      if (!v || v === src || !v.loaded || !v.cm) continue;
      const active = h.tabs[h.active] === t && h.view === v;
      // nothing new on disk for this editor. A repeated event (watcher echo of the same write, markStale of a
      // save) re-flagged it stale: it is NOT — a re-read on activation would wipe its undo history (FR-CONC-08)
      if (t.base === text) { if (!active) t.stale = false; continue; }
      const cur = v.cm.state.doc.toString();
      const base = t.base == null ? cur : t.base;
      const lf = EdSync.lf, clean = lf(cur) === lf(base);   // FR-TYPES-06: CRLF on disk vs the LF buffer is not "dirty"
      const r = clean ? { text, conflict: false } : EdSync.merge3(lf(base), cur, lf(text));
      const same = lf(r.text) === lf(text);                // the editor now holds exactly the disk text (as LF)
      // base = the bytes on disk (dirty iff buffer differs); a CLEAN editor of a CRLF note keeps the LF form the editor
      // holds (as a fresh load does, main.js: base = editor value), so bufDirty() stays false and no flush re-saves it as LF
      t.base = same ? lf(text) : text;
      if (!active) t.stale = false;                       // its view IS current: no fresh-state re-read on activation
      if (ext) EdSync.fresh(v, r.text);   // R17.8: another process's write = fresh history (17.8a / 17.8b)
      else EdSync.apply(v.cm, r.text);    // Restore / another pane of this app = ONE undo step (FR-CONC-03 / -08)
      if (active) {
        if (ext) { Ed.sync(h); if (t.mode !== "reading") await lpRender(h, -1, 0); }   // the reloadInPlace render (dirty rows), caret kept
        if (same) { clearTimeout(h.saveT); h.saveT = null; h.saveDl = null; h.saveHeld = false; }
        else dirty.push(h);
        if (t.mode === "reading") await preview(h);
        updateStatus(h);
      } else if (!same) {                       // a dirty background view: its merge goes to disk now
        if (await saveNote(name, r.text)) { t.base = r.text; await EdSync.follow(name, r.text, v); }
      }
    }
    return dirty;
  },
  /* a dirty active editor took a merge: notice + save it now (bypasses the hold) */
  async saveMerged(h, name, quiet) {   // quiet: the other side was a pane of this app, not the disk
    if (!quiet) {
      const msg = EdSync.MERGE_MSG(name);
      say(msg, "editsync");
      // the restore's own "Successfully restored" notice can land after ours (event vs reply order): say it last
      setTimeout(() => { if (noticeSrc === "file-recovery") say(msg, "editsync"); }, 400);
    }
    clearTimeout(h.saveT); h.saveT = null; h.saveDl = null; h.saveHeld = false;
    await saveBuf(h);
  },
  held: () => typeof FR !== "undefined" && FR && FR.isOpen && FR.isOpen(),
  /* the File recovery modal is opening: write every pending edit first */
  async openFlush() {
    for (const h of groups()) if (h.saveT || h.saveHeld) { h.saveHeld = false; try { await flushSave(h); } catch (e) { /* banner is up */ } }
  },
  /* the modal closed: the held autosaves run now (normal debounce) */
  release() {
    for (const h of groups()) if (h.saveHeld) { h.saveHeld = false; scheduleSave(h); }
  },
  /* FR-CONC-19 (DEVIATE-SAFER): reading-view note embeds. The renderer leaves `![[Note]]` as "!" + a.wiki;
     the reading view swaps that pair for span.internal-embed.markdown-embed[data-embed-note] holding the
     note's rendered body (depth 1: embeds inside it stay links). Every embed of a note re-renders when
     that note changes on disk (external write, Restore, a save from any pane) — stock stays stale.
     Unresolved targets, heading/block embeds, non-.md files and a note embedding itself keep the link. */
  embedName(a) {
    if (!a || a.classList.contains("wiki-unresolved") || a.dataset.anchor) return null;
    let n = wikiTarget(a);
    if (!n || /\.[a-z0-9]+$/i.test(n.replace(/^.*\//, ""))) return null;   // a file with an extension: not a note embed
    if (notesCache.includes(n)) return n;
    const lo = n.toLowerCase();
    const hit = notesCache.find(x => x.toLowerCase() === lo)
      || notesCache.filter(x => x.toLowerCase().split("/").pop() === lo).sort((p, q) => p.length - q.length)[0];
    return hit || null;
  },
  embedFill(root, self) {
    if (!root) return;
    for (const a of [...root.querySelectorAll("a.wiki")]) {
      if (a.closest(".markdown-embed")) continue;
      const bang = a.previousSibling;
      if (!bang || bang.nodeType !== 3 || !bang.nodeValue.endsWith("!")) continue;
      const n = EdSync.embedName(a);
      if (!n || n === self) continue;
      bang.nodeValue = bang.nodeValue.slice(0, -1);
      const s = document.createElement("span");
      s.className = "internal-embed markdown-embed inline-embed is-loaded";
      s.style.display = "block";
      s.dataset.embedNote = n;
      s.setAttribute("src", a.dataset.note || n);
      const c = document.createElement("span");
      c.className = "markdown-embed-content";
      c.style.display = "block";
      s.appendChild(c);
      s._link = a;
      a.replaceWith(s);
      EdSync.embedPaint(s, null);
    }
  },
  async embedPaint(s, text) {   // text: the note's bytes when the caller has them (null = read)
    const n = s.dataset.embedNote, seq = (s._seq = (s._seq || 0) + 1);
    EdSync._ePend++;
    try {
      let html;
      try {
        if (text == null) text = await inv("read_note", { name: n });
        html = (await inv("render_view", { content: text }))[0];
      } catch (e) { return; }
      if (seq !== s._seq || !s.isConnected) return;
      const c = s.firstChild, P = s.closest(".preview");
      const put = () => { c.innerHTML = html; };
      if (typeof pvQuiet === "function" && P) pvQuiet(P, put); else put();
    } finally {
      if (--EdSync._ePend === 0) for (const w of EdSync._eIdle.splice(0)) w();
    }
  },
  /* embeds still being read/rendered (embedPaint is async: two IPC asks after the reading DOM is in) */
  _ePend: 0, _eIdle: [],
  /* resolves once no embed paint is in flight, or after `ms` (never holds a caller forever). The
     reading-output fingerprint [pvh:] waits on it: before, it hashed whatever share of the embeds had
     landed at the stable paint, so the same binary gave a different [pvh:] run to run (T2 099 mswdom). */
  embedIdle(ms = 3000) {
    if (!EdSync._ePend) return Promise.resolve(true);
    return new Promise(r => {
      const t = setTimeout(() => { const i = EdSync._eIdle.indexOf(w); if (i >= 0) EdSync._eIdle.splice(i, 1); r(false); }, ms);
      const w = () => { clearTimeout(t); r(true); };
      EdSync._eIdle.push(w);
    });
  },
  /* `name` changed on disk (bytes `text` when known): every embed of it, in every pane, re-renders */
  embedRefresh(name, text) {
    for (const s of document.querySelectorAll(".markdown-embed[data-embed-note]"))
      if (s.dataset.embedNote === name) EdSync.embedPaint(s, text == null ? null : text);
  },
  /* Ctrl+Z / Ctrl+Y / Ctrl+Shift+Z pressed inside the modal (focus on its buttons):
     undo / redo in the focused pane's editor, focus stays in the modal (FR-CONC-04) */
  undoKey(redo) {
    const g = fg(), cm = Ed.cm(g);
    if (!cm) return false;
    return redo ? CMc.redo(cm) : CMc.undo(cm);
  },
};
