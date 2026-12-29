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
    cm.setState(CMs.EditorState.create({ doc: t, selection: sel, extensions: v._ext }));
    v._fresh = null; v._Ld = null; v._snap = null;
    Ed.hfRestore(v);                       // fold-heading: a fresh state has no folds; the note's record re-applies (R7)
    return true;
  },
  MERGE_MSG: n => String(n).replace(/\.md$/, "") + " has been modified externally, merging changes automatically.",
  /* ---------- #763 live sync: one note, several editors, one text ----------
     Every edit goes into the other open editors of the note in the same task, in memory, before any save
     (stock 1.15.0: the other window shows it after 24 ms, and Ctrl+Z there takes it back).
     - only between editors that held the SAME text before the edit. One that differs (it is loading, a merge
       ended in a conflict) is left alone and catches up through follow(), as before.
     - undo is shared: the edit is a step of the other editor's own history too, grouped as in the editor it was
       typed in; an undo or redo pops the same step there. Where that history cannot give the same text (the
       editor was opened later) the change goes in as it is and is no step of its own.
     - one saver: the pane the edit was made in. The others are dirty until its save lands (follow, first pass). */
  LIVE: typeof CMs !== "undefined" && CMs && CMs.Annotation ? CMs.Annotation.define() : null,   // value: the source pane saves it
  _mute: 0,                              // follow() gives every editor its text itself
  _tok: typeof WeakMap === "function" ? new WeakMap() : null,   // CM text -> token; two texts with one token are equal (no O(note) compare per key)
  same(a, b) {
    if (a === b) return true;
    const T = EdSync._tok, x = T.get(a);
    if (x && x === T.get(b)) return true;
    if (a.length !== b.length || !a.eq(b)) return false;
    EdSync.pair(a, b);
    return true;
  },
  pair(a, b) { const T = EdSync._tok, x = T.get(a) || {}; T.set(a, x); T.set(b, x); },
  /* the other loaded editors of view v's note: [{h, t, v}] */
  others(v) {
    const all = [];
    let name = null;
    for (const h of groups()) for (const t of h.tabs) {
      if (t.kind || !t.view || !t.view.cm || !t.view.loaded) continue;
      if (t.view === v) name = t.name; else all.push({ h, t, v: t.view });
    }
    return name == null ? [] : all.filter(o => o.t.name === name);
  },
  peers(v) { const d = v && v.cm && v.cm.state.doc; return d ? EdSync.others(v).filter(o => EdSync.same(d, o.v.cm.state.doc)) : []; },
  /* CM6 update listener of every note editor */
  live(v, u) {
    if (!u.docChanged || EdSync._mute || !EdSync.LIVE || !v.loaded || typeof groups !== "function") return;
    if (u.transactions.some(tr => tr.annotation(EdSync.LIVE) !== undefined)) return;
    const to = EdSync.others(v);
    if (!to.length) return;
    const g = Ed.G(v), saves = !!(g && g.view === v);     // a background editor has no autosave: the pane that gets the edit saves it
    for (const o of to) {
      const cm = o.v.cm;
      if (!EdSync.same(u.startState.doc, cm.state.doc)) continue;
      try {
        for (const tr of u.transactions) if (tr.docChanged) EdSync.mirror(cm, tr, saves);
        EdSync.pair(u.state.doc, cm.state.doc);
      } catch (e) { console.error("[editsync] live:", e); }   // the texts differ now: follow() brings the saved text
    }
  },
  mirror(cm, tr, saves) {
    const ev = tr.annotation(CMs.Transaction.userEvent), A = [EdSync.LIVE.of(saves)];
    const back = tr.isUserEvent("undo"), fwd = tr.isUserEvent("redo");
    if (back || fwd) {
      let own = null;
      (back ? CMc.undo : CMc.redo)({ state: cm.state, dispatch: x => { own = x; } });
      if (own && own.docChanged && own.newDoc.eq(tr.newDoc)) {
        // the history's own annotations, without its selection and scroll: this pane's caret and view stay where they are
        cm.dispatch({ changes: own.changes, annotations: own.annotations.concat(A), filter: false });
        return;
      }
      A.push(CMs.Transaction.addToHistory.of(false));
    } else if (tr.annotation(CMs.Transaction.addToHistory) === false) A.push(CMs.Transaction.addToHistory.of(false));
    else if (CMc.undoDepth(tr.startState) !== CMc.undoDepth(tr.state)) A.push(CMc.isolateHistory.of("before"));   // a new step there = a new step here
    if (ev) A.push(CMs.Transaction.userEvent.of(ev));
    A.push(CMs.Transaction.time.of(tr.annotation(CMs.Transaction.time)));
    if (Ed.PLUGIN_EDIT && tr.annotation(Ed.PLUGIN_EDIT)) A.push(Ed.PLUGIN_EDIT.of(true));
    cm.dispatch({ changes: tr.changes, annotations: A, filter: false });
  },
  /* does this update come from another editor whose pane saves it? */
  carried: u => !!EdSync.LIVE && u.transactions.some(tr => tr.annotation(EdSync.LIVE) === true),
  /* one save at a time per NOTE: two panes hold the same unsaved text now, and a save that read the disk between
     the other one's write and its base would merge the text into itself ("x" -> "xx") */
  _noteQ: new Map(),
  async turn(nameOf, run) {
    for (let n, q; (n = nameOf()) && (q = EdSync._noteQ.get(n));) await q;
    const n = nameOf(), p = run();         // no await since the check
    if (n) {
      const q = Promise.resolve(p).then(() => {}, () => {}).then(() => { if (EdSync._noteQ.get(n) === q) EdSync._noteQ.delete(n); });
      EdSync._noteQ.set(n, q);
    }
    return p;
  },
  /* a save found foreign bytes and merged them: the editors that held this pane's text take the merged one with it */
  carry(v, text, disk) {
    for (const o of EdSync.peers(v)) {
      EdSync.fresh(o.v, text);
      o.t.base = disk; o.t.stale = false;
      if (o.h.view === o.v) EdSync.shown(o.h, o.t).catch(e => console.error("[editsync]", e));
    }
  },
  async shown(h, t) { Ed.sync(h); if (t.mode !== "reading") await lpRender(h, -1, 0); },   // the reloadInPlace render (dirty rows), caret kept
  /* every open, loaded editor of `name` except `src` (the view whose save wrote
     `text`) follows `text`, the note's bytes on disk now. -> the groups whose
     ACTIVE editor is dirty after the merge (the caller saves them). */
  async follow(name, text, src, ext) {   // ext: the bytes came from another process (onVaultChanged, no Restore open)
    const dirty = [], post = [], bg = [], lf = EdSync.lf;
    // #763 first pass: an editor in live sync with the pane that saved holds these bytes already, or these plus what
    // was typed since. Only its base moves. A merge would put the same typing in twice.
    const done = new Set(src && src.cm ? EdSync.peers(src).map(o => o.v) : []);
    // every editor gets its text in ONE task, the renders and saves come after: typing in between would go into
    // one of them only
    EdSync._mute++;
    try {
      for (const h of groups()) for (const t of h.tabs.slice()) {
        if (t.kind || t.name !== name) continue;
        const v = t.view;
        if (!v || v === src || !v.loaded || !v.cm) continue;
        const active = h.tabs[h.active] === t && h.view === v;
        // nothing new on disk for this editor. A repeated event (watcher echo of the same write, markStale of a
        // save) re-flagged it stale: it is NOT — a re-read on activation would wipe its undo history (FR-CONC-08)
        if (t.base === text && !done.has(v)) { if (!active) t.stale = false; continue; }
        const cur = v.cm.state.doc.toString();
        const base = t.base == null ? cur : t.base;
        const clean = lf(cur) === lf(base);                  // FR-TYPES-06: CRLF on disk vs the LF buffer is not "dirty"
        const r = done.has(v) ? { text: cur } : clean ? { text, conflict: false } : EdSync.merge3(lf(base), cur, lf(text));
        const same = lf(r.text) === lf(text);                // the editor now holds exactly the disk text (as LF)
        // base = the bytes on disk (dirty iff buffer differs); a CLEAN editor of a CRLF note keeps the LF form the editor
        // holds (as a fresh load does, main.js: base = editor value), so bufDirty() stays false and no flush re-saves it as LF
        t.base = same ? lf(text) : text;
        if (!active) t.stale = false;                       // its view IS current: no fresh-state re-read on activation
        if (done.has(v)) { /* the text is there */ }
        else if (ext) EdSync.fresh(v, r.text);   // R17.8: another process's write = fresh history (17.8a / 17.8b)
        else EdSync.apply(v.cm, r.text);    // Restore / another pane of this app = ONE undo step (FR-CONC-03 / -08)
        if (active) {
          if (same) { clearTimeout(h.saveT); h.saveT = null; h.saveDl = null; h.saveHeld = false; }
          else if (!done.has(v)) dirty.push(h);              // live: what was typed since has its own timer, in the pane it was typed in
          post.push(async () => {
            if (h.view !== v) return;                        // another tab came to the front meanwhile
            if (ext) await EdSync.shown(h, t);
            if (t.mode === "reading") await preview(h);
            updateStatus(h);
          });
        } else if (!same && !done.has(v)) bg.push(v);
      }
    } finally { EdSync._mute--; }
    for (const f of post) await f();
    // a dirty background view: its merge goes to disk now, unless a pane in front holds the same text and saves it
    for (const v of bg) {
      const at = () => { for (const h of groups()) for (const t of h.tabs) if (t.view === v && t.name === name) return t; return null; };
      // not awaited: the save this follow belongs to may hold the note's turn itself
      const p = EdSync.turn(() => name, async () => {
        const t = at();
        if (!t || dirty.some(h => h.view && h.view.cm && EdSync.same(h.view.cm.state.doc, v.cm.state.doc))) return;
        const now = v.cm.state.doc.toString();
        if (now === t.base) return;                          // saved with an earlier one of these
        if (await saveNote(name, now)) { t.base = now; await EdSync.follow(name, now, v); }
      }).catch(e => console.error("[editsync]", e));
      if (typeof savesInFlight !== "undefined") { savesInFlight.add(p); p.then(() => savesInFlight.delete(p)); }   // a quit waits for it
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
