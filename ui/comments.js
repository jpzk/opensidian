// SPDX-License-Identifier: GPL-3.0-or-later
/* COMMENTS (issue #781): the comments of a note in the right sidebar, and the passages they are on,
   marked in the note. The files, finding a passage again and every rule (who may change what) are in
   src-tauri/src/comments/; this file shows what comments_list answers and calls the comments_* commands.

   A CORE PLUGIN, "os-comments" (our own key, no stock id), on without a key in core-plugins.json. Off: no tab,
   no marks, no menu rows, no commands; the agent and MCP tools follow the same key in Rust (commentcmd.rs). The
   comment files are not touched, and stay hidden.

   A VAULT WITHOUT COMMENTS pays one call (comments_notes) after the start. Its tab stays hidden, no
   listener is on the page, no editor gets an extension, and a save looks into one empty Set.

   POSITIONS. comments_list finds the passages in the text that is on disk. They go into a CodeMirror
   field that moves them while the user types (no search, no disk); after the save the list is asked
   again. An answer is used only if the editor still has the text that was asked about, else the
   positions of the editor stay until the next save.

   UNTRUSTED. Anybody who can write to the vault can write a comment file. Names and quotes reach the
   page as text. A message is rendered by the app's own Markdown renderer (raw HTML is text there),
   parsed in a document that loads nothing, and everything that would load something is taken out.

   Loaded before main.js: main.js names are used at run time only.
   Census: [cmt:notes=|open=|n=|act=|draft=|err=|hl=<ids marked in the focused editor>] and, while the
   view is open, [cmtth=<i>:x,y,<id>,<state>,<resolved 0|1>,<messages>] [cmtb=<id>/<what>:x,y]. */
const CMT = (() => {
  const I18 = window.I18N;
  const tr = (id, en, args) => I18.tk(id, en, args);
  const el = (t, c, txt) => { const e = document.createElement(t); if (c) e.className = c; if (txt != null) e.textContent = txt; return e; };
  const icon = n => { const s = el("span", "cmt-ic"); s.setAttribute("aria-hidden", "true"); s.innerHTML = lucideSvg(n); return s; };
  const census = () => { if (typeof updateTitle === "function") updateTitle(); };
  const DRAFT = "draft";

  let on = false;             // the core plugin is on: the boot read of ui/plugins/settings.js decides
  let notes = new Set();      // notes with comments
  const V = new Map();        // note -> the last answer of comments_list
  const bad = new Map();      // note -> why the list could not be read
  const asked = new Map();    // note -> number of the newest question
  const later = new Map();    // note -> timer of the next question
  let shown = false;          // the view was opened in this session: its tab stays
  let act = null;             // the active thread
  let showRes = false;        // resolved threads are listed
  let draft = null;           // { note, whole, from, to, quote }: a new comment that is not written yet
  let open = null;            // { kind: "reply" | "edit" | "delete" | "attach", id, th }: what is open in the list
  let busy = false, fail = null;   // fail: { key, text }
  const boxes = new Map();    // key -> its textarea, kept over repaints with text, caret and undo

  /* ---------- the note and its editors ---------- */
  const views = n => groups().filter(g => curOf(g) === n && g.view && !(g.tabs[g.active] || {}).kind);
  const viewOfNote = n => { const a = views(n); return a.includes(fg()) ? fg() : a[0] || null; };
  const thread = (n, id) => { const v = V.get(n); return v ? v.threads.find(t => t.id === id) || null : null; };

  /* ---------- marks in the editor ---------- */
  let F = null, FX = null, EXT = null;
  function mkField() {
    FX = CMs.StateEffect.define();
    F = CMs.StateField.define({
      create: () => CMv.Decoration.none,
      update(d, t) {
        if (t.docChanged) d = d.map(t.changes);
        for (const e of t.effects) if (e.is(FX)) d = e.value;
        return d;
      },
      // highest: inside the link and emphasis marks, so that it does not split them
      provide: f => CMs.Prec.highest(CMv.EditorView.decorations.from(f)),
    });
    /* A table, a formula or a diagram is drawn as one block: the mark has no text there, so the block wears it. */
    const blocks = CMv.ViewPlugin.fromClass(class {
      constructor(v) { this.ask(v); }
      update(u) { if (u.docChanged || u.viewportChanged || u.selectionSet || u.startState.field(F, false) !== u.state.field(F, false)) this.ask(u.view); }
      ask(v) { v.requestMeasure({ key: "cmt-blocks", read: w => wantBlocks(w), write: l => { for (const [e, r] of l) blockMark(e, r); } }); }
    });
    EXT = blocks;
  }
  function wantBlocks(cm) {
    const d = cm.state.field(F, false), out = [];
    if (!d) return out;
    for (const e of cm.contentDOM.children) {
      if (e.classList.contains("cm-line") || e.classList.contains("cm-gap")) continue;
      const ids = [];
      if (d.size) {
        let a;
        try { a = cm.lineBlockAt(cm.posAtDOM(e)); } catch (_) { continue; }
        d.between(a.from, a.to, (x, y, v) => { if (x < a.to && y > a.from) ids.push(v.spec.cmt); });
      }
      if (ids.length || e.dataset.cmt) out.push([e, ids]);
    }
    return out;
  }
  function blockMark(e, ids) {
    e.classList.toggle("cmt-block", ids.length > 0);
    e.classList.toggle("is-active", ids.includes(act) || ids.includes(DRAFT));
    if (ids.length) e.dataset.cmt = ids.join(" "); else delete e.dataset.cmt;
  }
  const mark = id => CMv.Decoration.mark({ class: "cmt-mark" + (id === act || id === DRAFT ? " is-active" : ""), attributes: { "data-cmt": id }, cmt: id });
  function ranges(cm) {       // id -> [from, to] as the editor has them now
    const m = new Map(), d = cm && F && cm.state.field(F, false);
    if (d) d.between(0, cm.state.doc.length, (a, b, v) => { m.set(v.spec.cmt, [a, b]); });
    return m;
  }
  function place(cm, m) {     // m: id -> [from, to]
    const has = F && cm.state.field(F, false) !== undefined;
    if (!has && !m.size) return;
    if (!F) mkField();
    const len = cm.state.doc.length, L = [];
    for (const [id, [a, b]] of m) if (a < b && b <= len) L.push(mark(id).range(a, b));
    const set = CMv.Decoration.set(L, true);
    cm.dispatch({ effects: has ? FX.of(set) : CMs.StateEffect.appendConfig.of([F.init(() => set), EXT]) });
  }
  // a resolved thread is marked only while it is the active one
  const marked = t => !!t.at && (!t.resolved || t.id === act);
  /* fresh: the positions of the answer are those of this editor's text. Otherwise only what is known moves on. */
  function paintView(g, n, fresh) {
    const cm = Ed.cm(g), v = V.get(n);
    if (cm) {
      const old = ranges(cm), m = new Map();
      for (const t of v ? v.threads : []) if (marked(t)) { const r = fresh ? [t.at.from, t.at.to] : old.get(t.id); if (r) m.set(t.id, r); }
      if (draft && draft.note === n && !draft.whole) { const r = !draft.cm || draft.cm !== cm ? null : draft.put ? old.get(DRAFT) : [draft.from, draft.to]; draft.put = draft.put || draft.cm === cm; if (r) m.set(DRAFT, r); }
      place(cm, m);
      if (fresh) g.view._cmt = v;
    }
    if (isReading(g)) pvQuiet(g.preview, () => reading(g));
  }
  function repaintMarks(n) { for (const g of views(n)) paintView(g, n, !bufDirty(g) && g.view._cmt === V.get(n) && Ed.cm(g).state.doc === g.view._cmtDoc); }
  /* Reading view: whole blocks. Block k starts at source line pvLines[k] (main.js preview). */
  function reading(g) {
    const P = g.preview, v = V.get(curOf(g)), ch = P.children, bl = g.pvLines;
    for (const e of P.querySelectorAll(":scope > .cmt-block")) blockMark(e, []);
    if (!v || !bl || bl.length !== ch.length) return;
    for (const t of v.threads) {
      if (!marked(t)) continue;
      for (let k = 0; k < ch.length; k++) {
        if (bl[k] > t.at.last_line) break;
        if (k + 1 < bl.length && bl[k + 1] <= t.at.first_line) continue;
        if (ch[k].classList.contains("metadata-container")) continue;
        blockMark(ch[k], (ch[k].dataset.cmt ? ch[k].dataset.cmt.split(" ") : []).concat(t.id));
      }
    }
  }

  /* ---------- asking ---------- */
  async function refresh(n) {
    if (!on) return;
    clearTimeout(later.get(n)); later.delete(n);
    const q = (asked.get(n) || 0) + 1; asked.set(n, q);
    const at = views(n).map(g => [g, g.view, Ed.cm(g) ? Ed.cm(g).state.doc : null, bufDirty(g)]);
    let r = null, err = null;
    try { r = await inv("comments_list", { note: n }); } catch (e) { err = e; }
    if (asked.get(n) !== q) return;
    if (err) bad.set(n, why(err));
    else {
      bad.delete(n); V.set(n, r);
      if (r.threads.length) notes.add(n); else notes.delete(n);
      if (notes.size) listen();
      for (const [g, v, doc, dirty] of at) {
        if (g.view !== v || curOf(g) !== n) continue;
        const same = !dirty && (!Ed.cm(g) || Ed.cm(g).state.doc === doc);
        if (same) v._cmtDoc = doc;
        paintView(g, n, same);
      }
    }
    tab(); paint(); census();     // the marks are there also while the view is closed
  }
  // saves and changes of other programs come in bursts
  function soon(n) { if (!on) return; clearTimeout(later.get(n)); later.set(n, setTimeout(() => refresh(n), 120)); }
  let allT = 0;
  function reload() { if (!on) return; clearTimeout(allT); allT = setTimeout(names, 150); }
  async function names() {
    let l;
    if (!on) return;
    try { l = await inv("comments_notes"); } catch (e) { console.error("[comments]", e); return; }
    if (!on) return;
    notes = new Set(l);
    for (const n of [...V.keys()]) if (!notes.has(n) && !views(n).length) V.delete(n);
    if (notes.size) listen();
    for (const g of groups()) { const n = curOf(g); if (n && views(n).includes(g) && (notes.has(n) || V.has(n))) soon(n); }
    tab(); paint();
  }

  /* ---------- hooks of main.js: each is one look into a Set for a note without comments ---------- */
  // the vault is open and painted
  let booted = false;
  const idle = window.requestIdleCallback || (f => setTimeout(f, 200));
  function boot() {
    booted = true;
    TAURI.event.listen("comments-changed", e => {
      for (const n of Array.isArray(e.payload) ? e.payload : []) { if (views(n).length) soon(n); else V.delete(n); }
      reload();
    }).catch(() => {});
    if (on) idle(() => names());
  }
  // group g shows note n (opened, or its tab brought to the front)
  function opened(g, n) {
    if (!on) { const k = F && Ed.cm(g); if (k && ranges(k).size) place(k, new Map()); return; }   // a tab kept from before it was switched off
    if (!notes.has(n) && !(draft && draft.note === n)) return;
    const cm = Ed.cm(g), v = g.view;
    if (cm && V.get(n) && v._cmt === V.get(n) && v._cmtDoc === cm.state.doc && F && cm.state.field(F, false) !== undefined) return;
    refresh(n);
  }
  function saved(n) { if (notes.has(n)) soon(n); }
  function preview(g) { if (V.has(curOf(g)) || (!on && listening)) reading(g); }
  // a note was renamed or deleted in the app
  function moved(from, to) {
    if (!notes.has(from) && !V.has(from)) return;
    V.delete(from); bad.delete(from);
    if (draft && draft.note === from) { if (to) draft.note = to; else draft = null; }
    reload();
  }
  function vaultChanged(c) {
    if (!notes.size) return;
    if (c.removed.length || c.renamed.length || (c.added || []).length) reload();
    for (const n of c.modified) if (notes.has(n) && views(n).length) soon(n);
  }

  /* ---------- a click on a marked passage ---------- */
  let listening = false, down = null;
  function listen() {
    if (listening) return;
    listening = true;
    document.addEventListener("mousedown", e => {
      down = null;
      if (e.button || e.ctrlKey || e.metaKey || e.altKey || e.shiftKey || !(e.target instanceof Element)) return;
      const m = e.target.closest("[data-cmt]");
      if (!m || e.target.closest("a, button, input, textarea, .checkbox-container") || !m.closest(".cm-editor, .preview")) return;
      const ids = m.dataset.cmt.split(" ").filter(i => i !== DRAFT);
      if (ids.length) down = { ids, x: e.clientX, y: e.clientY };   // now: the editor may redraw the line under the caret
    }, true);
    document.addEventListener("mouseup", e => {
      const d = down; down = null;
      if (!d || Math.abs(e.clientX - d.x) + Math.abs(e.clientY - d.y) > 4) return;
      const s = window.getSelection();
      if (s && !s.isCollapsed && e.detail > 1) return;      // a double click selects a word
      // several comments on one place: each click shows the next one
      activate(d.ids[(d.ids.indexOf(act) + 1) % d.ids.length], "note");
    }, true);
  }
  async function activate(id, from) {
    const n = rNote();
    if (act !== id) { act = id; if (open && open.th !== id && !typed()) open = null; }
    if (n) repaintMarks(n);
    if (from === "note") { await showPane(); scrollTo(id); }
    else { paint(); reveal(n, id); }
    census();
  }
  function scrollTo(id) { const c = cardOf(id); if (c) c.scrollIntoView({ block: "nearest" }); }
  function reveal(n, id) {    // the passage into view, without moving the caret
    const g = n && viewOfNote(n); if (!g) return;
    if (isReading(g)) {
      const e = [...g.preview.children].find(c => c.dataset.cmt && c.dataset.cmt.split(" ").includes(id));
      if (e) e.scrollIntoView({ block: "nearest" });
      return;
    }
    const cm = Ed.cm(g), r = ranges(cm).get(id);
    if (r) Ed.revealPos(cm, r[0]);
  }
  async function showPane() {
    shown = true; tab();
    if (!rightOpen) { rTab = "cmt"; await cmdToggleRight(); }
    if (rTab !== "cmt" || $("rpane-cmt").hidden) await setRTab("cmt");
    paint();
  }
  function tab() { const b = $("rtab-cmt"); if (b) b.hidden = !on || !(notes.size || shown); }

  /* ---------- writing ---------- */
  function why(e) {
    const s = String(e && e.message || e);
    if (/has changed in the meantime|changed by another program/.test(s)) return tr("cmt-err-changed", "The note or the comment was changed in the meantime. Try again.");
    if (/there is no comment/.test(s)) return tr("cmt-err-gone", "This comment does not exist any more.");
    if (/newer version/.test(s)) return tr("cmt-err-newer", "This comment was written by a newer version of the app. It can only be read here.");
    if (/^too large/.test(s)) return tr("cmt-err-large", "The text is too long for a comment.");
    if (/no text is selected/.test(s)) return tr("cmt-err-select", "Select the passage in the note first.");
    return tr("cmt-err-other", "That did not work: { $error }", { error: s });
  }
  // the note goes to disk first: a comment stands on a saved text
  async function save(n) {
    for (const g of views(n)) { await flushSave(g); if (bufDirty(g)) throw new Error(tr("cmt-err-save", "The note could not be saved.")); }
  }
  async function write(key, n, f) {
    if (busy) return false;
    busy = true; fail = null; paint();
    let ok = true;
    try { await f(); } catch (e) { ok = false; fail = { key, text: why(e) }; }
    busy = false;
    if (ok && n) await refresh(n); else paint();
    return ok;
  }
  function selection(n) {     // the selected passage of a note, or null
    for (const g of [viewOfNote(n), ...views(n)]) {
      const cm = g && !isReading(g) && Ed.cm(g), r = cm && cm.state.selection.main;
      if (r && !r.empty) return { cm, from: r.from, to: r.to, quote: cm.state.sliceDoc(r.from, r.to) };
    }
    return null;
  }
  /* What is selected in the reading view, as a passage of the source: the words themselves if they are in the selected
     blocks exactly once (marks like ** between them are skipped), else these blocks. */
  function readPassage(g) {
    const P = g.preview, bl = g.pvLines, ch = P ? P.children : [], s = getSelection();
    if (!on || !isReading(g) || !s || s.isCollapsed || !P.contains(s.anchorNode) || !P.contains(s.focusNode) || !bl || bl.length !== ch.length) return null;
    const words = s.toString().trim(), r = s.getRangeAt(0); if (!words) return null;
    let a = -1, b = -1;
    for (let k = 0; k < ch.length; k++) if (s.containsNode(ch[k], true)) { if (a < 0) a = k; b = k; }
    if (a < 0) return null;
    // a selection made by a triple click ends at the start of the next block
    for (const q = document.createRange(); b > a && ch[b].contains(r.endContainer); b--) { q.selectNodeContents(ch[b]); q.setEnd(r.endContainer, r.endOffset); if (q.toString().trim()) break; }
    const src = g.editor.value, L = src.split("\n"), off = k => { let o = 0; for (let i = 0; i < k; i++) o += L[i].length + 1; return Math.min(o, src.length); };
    const base = off(bl[a] - 1), part = src.slice(base, b + 1 < bl.length ? off(bl[b + 1] - 1) : src.length);
    const at = (i, t) => ({ from: base + i, to: base + i + t.length, quote: t });
    if (words.length <= 2000) {
      const esc = c => c.replace(/[\\^$.*+?()[\]{}|]/g, "\\$&"), MK = "[*_~=`]*";
      const re = new RegExp(words.split(/\s+/).map(w => [...w].map(esc).join(MK)).join("[\\s*_~=`>]+"), "gu");
      const m = re.exec(part); if (m && !re.exec(part)) return at(m.index, m[0]);
    }
    const all = part.trim(); return all ? at(part.indexOf(all), all) : null;
  }
  async function start(n, whole, read) {
    if (!on) return;
    const s = whole ? null : read || selection(n);
    if (!whole && !s) { say(tr("cmt-err-select", "Select the passage in the note first."), "comments"); return; }
    draft = whole ? { note: n, whole: true } : { note: n, whole: false, cm: s.cm, from: s.from, to: s.to, quote: s.quote };
    open = null; fail = null; act = null;
    repaintMarks(n); listen();
    await showPane();
    const t = boxes.get("new"); if (t) { t.focus(); t.scrollIntoView({ block: "nearest" }); }
  }
  async function add() {
    const d = draft, t = boxes.get("new"); if (!d || !t || !t.value.trim()) return;
    let id = null;
    const ok = await write("new", d.note, async () => {
      await save(d.note);
      let sel = null;
      if (!d.whole && !d.cm) {  // selected in the reading view
        const g = viewOfNote(d.note), src = g ? g.editor.value : "";
        if (src.slice(d.from, d.to) !== d.quote) throw new Error("no text is selected");
        sel = { from: d.from, to: d.to, text: d.quote };
      } else if (!d.whole) {
        const r = views(d.note).some(x => Ed.cm(x) === d.cm) && ranges(d.cm).get(DRAFT);
        if (!r) throw new Error("no text is selected");
        sel = { from: r[0], to: r[1], text: d.cm.state.sliceDoc(r[0], r[1]) };
      }
      id = (await inv("comments_add", { note: d.note, selection: sel, text: t.value })).id;
      drop("new"); draft = null; act = id;
    });
    if (ok) { focusCard(id); repaintMarks(d.note); }
  }
  async function reply(n, th) {
    const k = "reply/" + th.id, t = boxes.get(k); if (!t || !t.value.trim()) return;
    if (await write(k, n, async () => { await save(n); await inv("comments_reply", { id: th.id, text: t.value }); drop(k); open = null; })) focusCard(th.id);
  }
  async function edit(n, th, m) {
    const k = "edit/" + m.id, t = boxes.get(k); if (!t || !t.value.trim()) return;
    if (await write(k, n, async () => { if (t.value !== m.text) await inv("comments_edit", { id: m.id, text: t.value }); drop(k); open = null; })) focusCard(th.id);
  }
  async function resolve(n, th) {
    if (await write(th.id, n, () => inv("comments_resolve", { id: th.id, resolved: !th.resolved }))) {
      if (!th.resolved && act === th.id) act = null;
      repaintMarks(n); paint(); focusCard(th.id);
    }
  }
  async function remove(n, th, m) {
    const top = m.id === th.id;
    const i = cards().findIndex(c => c.dataset.id === th.id);
    if (await write(th.id, n, () => inv("comments_delete", { id: m.id, thread: top }))) {
      open = null; if (top && act === th.id) act = null;
      for (const x of top ? th.messages : [m]) { drop("edit/" + x.id); drop("reply/" + x.id); }
      paint();
      const c = cards(); (c[Math.min(i, c.length - 1)] || $("cmt-add")).focus();
    }
  }
  async function attach(n, th) {
    const s = selection(n);
    if (!s) { fail = { key: th.id, text: tr("cmt-err-select", "Select the passage in the note first.") }; paint(); return; }
    if (await write(th.id, n, async () => {
      await save(n);
      // saving may have merged a change of another program: the selection moved with it
      const r = s.cm.state.selection.main;
      await inv("comments_reattach", { id: th.id, selection: { from: r.from, to: r.to, text: s.cm.state.sliceDoc(r.from, r.to) } });
      open = null; act = th.id;
    })) { repaintMarks(n); focusCard(th.id); }
  }
  /* File recovery at the version the message was written on; without it, at the nearest one in time. */
  async function version(n, m, now) {
    try {
      await save(n);
      let v = await inv("comments_version", { id: m.id, seq: null });
      if (!v) {
        const t = Date.parse(m.created || ""), l = await inv("filehist_versions", { path: n + ".md" });
        if (!l.length || !(t > 0)) { say(tr("cmt-no-version", "File recovery has no version of this note."), "comments"); return; }
        const best = l.reduce((a, b) => Math.abs(b.ts_ms - t) < Math.abs(a.ts_ms - t) ? b : a);
        v = await inv("comments_version", { id: m.id, seq: best.seq });
        if (!v) { say(tr("cmt-no-version", "File recovery has no version of this note."), "comments"); return; }
      }
      await FR.open(v.path, v, !!now);
    } catch (e) { say(why(e), "comments"); }
  }

  /* ---------- the view ---------- */
  const pane = () => $("rpane-cmt");
  const cards = () => [...pane().querySelectorAll(".cmt-card[data-id]")];
  const cardOf = id => cards().find(c => c.dataset.id === id) || null;
  function focusCard(id) { const c = cardOf(id); if (c && !typingElsewhere(fg())) { c.focus({ preventScroll: true }); c.scrollIntoView({ block: "nearest" }); } }
  const typed = () => { const t = open && boxes.get(open.kind + "/" + open.id); return !!t && t.value.trim() !== "" && t.value !== t.dataset.was; };
  function drop(k) { const t = boxes.get(k); boxes.delete(k); if (t) t.remove(); }

  function when(s) {
    const ms = Date.parse(s || ""); if (!(ms > 0)) return null;
    const d = (ms - Date.now()) / 1000, a = Math.abs(d), lang = I18.lang();
    const [v, u] = a < 45 ? [0, "second"] : a < 3600 ? [d / 60, "minute"] : a < 86400 ? [d / 3600, "hour"] : a < 2592000 ? [d / 86400, "day"] : a < 31536000 ? [d / 2592000, "month"] : [d / 31536000, "year"];
    try { return [new Intl.RelativeTimeFormat(lang, { numeric: "auto", style: "short" }).format(Math.round(v), u), new Intl.DateTimeFormat(lang, { dateStyle: "medium", timeStyle: "short" }).format(new Date(ms))]; }
    catch (_) { return [s, s]; }
  }
  const clip = (s, n) => { const c = [...String(s)]; return c.length > n ? c.slice(0, n).join("") + "…" : c.join(""); };
  function who(m) {
    const id = m.author_id || "";
    if (id === "user:local") return [tr("cmt-you", "You"), null];
    // the built-in agent is told by its model, another program by its name (its model is not known)
    if (m.verified && id.startsWith("agent:")) return [tr("cmt-agent", "Agent"), clip(id === "agent:opensidian" && m.model || id.slice(6), 80), clip([id.slice(6), m.model].filter(Boolean).join(" · "), 200)];
    return [clip(m.author || id || tr("cmt-unknown", "Unknown author"), 60), null];
  }

  /* Markdown of a message. Kept by its text: a repaint shows it at once. */
  const MD = new Map();
  const PLAIN = /^(?![ \t]*(?:[-+#>]|\d+[.)]))[^*_`[\]<>~$\\|=!&#^%]*$/;
  const LOADS = "img, picture, source, video, audio, iframe, object, embed, link, style, script, svg, canvas, form, input, .pdf-embed, .audio-embed, .markdown-embed, .internal-embed, .cv-embed, .bases-embed";
  function body(m) {
    const d = el("div", "cmt-text agc-md markdown-rendered"); d.dir = "auto";
    if (!/\n|:\/\//.test(m.text) && PLAIN.test(m.text)) { d.appendChild(el("p", null, m.text)); return d; }
    const c = MD.get(m.text);
    if (c) { d.appendChild(c.cloneNode(true)); return d; }
    d.appendChild(el("p", "cmt-raw", m.text));
    inv("render", { content: m.text }).then(html => {
      const f = clean(html);
      if (MD.size > 600) MD.clear();
      MD.set(m.text, f);
      d.replaceChildren(f.cloneNode(true));
    }, () => {});
    return d;
  }
  function clean(html) {
    const b = new DOMParser().parseFromString(String(html), "text/html").body, f = document.createDocumentFragment();
    for (const e of b.querySelectorAll(LOADS)) e.replaceWith(document.createTextNode(e.getAttribute("alt") || e.dataset.name || ""));
    for (const e of b.querySelectorAll("*")) for (const a of [...e.attributes]) if (/^on|^(?:style|srcset|src|id)$/i.test(a.name)) e.removeAttribute(a.name);
    while (b.firstChild) f.appendChild(document.importNode(b.removeChild(b.firstChild), true));
    return f;
  }

  const button = (what, label, fn, cls) => {
    const b = el("button", cls || "cmt-btn", label); b.type = "button"; b.dataset.do = what; b.disabled = busy;
    b.onclick = e => { e.stopPropagation(); fn(e); };
    return b;
  };
  const iconButton = (what, ic, label, fn) => { const b = button(what, "", fn, "cmt-ib"); b.appendChild(icon(ic)); b.title = label; b.setAttribute("aria-label", label); return b; };

  /* One text field with its buttons. Ctrl+Enter writes, Escape closes; an app shortcut that edits the note is not meant here. */
  function field(k, was, ph, ok, done, cancel) {
    const w = el("div", "cmt-write");
    let t = boxes.get(k);
    if (!t) {
      t = el("textarea", "cmt-input"); t.value = was; t.dataset.was = was; t.dataset.k = k; t.rows = 2; t.dir = "auto";
      t.oninput = () => { fit(t); const b = t._ok; if (b) b.disabled = busy || !t.value.trim(); clearTimeout(inT); inT = setTimeout(census, 150); };
      t.addEventListener("compositionstart", () => { composing = true; });
      t.addEventListener("compositionend", () => { composing = false; setTimeout(paint, 0); });
      boxes.set(k, t);
    }
    t.placeholder = ph; t.setAttribute("aria-label", ph); t.readOnly = busy;
    t.onkeydown = e => {
      if (e.isComposing) return;
      if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); e.stopPropagation(); done(); return; }
      if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); cancel(); return; }
      const c = typeof keymap === "object" && keymap[chordOf(e)];
      if (c && /^editor:/.test(c.id)) e.stopPropagation();
    };
    const r = el("div", "cmt-row");
    const b = button("ok", ok, done, "mod-cta"); b.disabled = busy || !t.value.trim(); b.title = chordLabel("ctrl+enter"); t._ok = b;
    r.append(button("cancel", tr("cmt-cancel", "Cancel"), cancel), b);
    w.append(t, r);
    return w;
  }
  const fit = t => { t.style.height = "auto"; t.style.height = Math.min(t.scrollHeight + 2, 320) + "px"; };
  const error = k => { if (!fail || fail.key !== k) return null; const d = el("div", "cmt-err", fail.text); d.setAttribute("role", "alert"); return d; };
  const put = (p, ...c) => { for (const x of c) if (x) p.appendChild(x); return p; };
  function quote(text, orig) {
    const q = el("div", "cmt-quote"); q.dir = "auto";
    if (orig) q.appendChild(el("span", "cmt-qlabel", tr("cmt-original", "Original text")));
    q.appendChild(el("span", "cmt-qtext", clip(text, 400)));
    return q;
  }

  function newCard() {
    const c = el("div", "cmt-card is-active is-new");
    const stop = () => { const n = draft && draft.note; draft = null; drop("new"); fail = null; if (n) repaintMarks(n); paint(); const g = n && viewOfNote(n); if (g && !isReading(g)) Ed.focus(g); };
    put(c, draft.whole ? el("div", "cmt-whole", tr("cmt-whole-note", "Whole note")) : quote(draft.quote),
      field("new", "", tr("cmt-write-comment", "Write a comment…"), tr("cmt-comment", "Comment"), add, stop), error("new"));
    return c;
  }
  function message(n, th, m, first) {
    const d = el("div", "cmt-msg"), hd = el("div", "cmt-head"), h = el("div", "cmt-by"), [name, more, all] = who(m), t = when(m.created);
    d.dataset.mid = m.id;
    const md = more && el("span", "cmt-model", more); if (md) md.title = all;
    put(h, el("span", "cmt-who", name), md);
    if (!m.verified) { const u = el("span", "cmt-tag", tr("cmt-unverified", "unverified")); u.title = tr("cmt-unverified-tip", "This comment was not written by this app, or its author was changed."); h.appendChild(u); }
    if (t) { const s = el("span", "cmt-time", t[0]); s.title = t[1]; h.appendChild(s); }
    const b = el("span", "cmt-acts");
    if (first && th.kind === "top" && !m.read_only) b.appendChild(iconButton("resolve", th.resolved ? "rotate-ccw" : "check", th.resolved ? tr("cmt-reopen", "Reopen") : tr("cmt-resolve", "Resolve"), () => resolve(n, th)));
    b.appendChild(iconButton("more", "ellipsis-vertical", tr("cmt-more", "More options"), e => menu(e, n, th, m)));
    hd.append(h, b); d.appendChild(hd);
    if (open && open.kind === "edit" && open.id === m.id)
      put(d, field("edit/" + m.id, m.text, tr("cmt-edit-comment", "Edit comment"), tr("cmt-save", "Save"), () => edit(n, th, m), () => { drop("edit/" + m.id); open = null; fail = null; paint(); focusCard(th.id); }), error("edit/" + m.id));
    else d.appendChild(body(m));
    if (m.read_only) d.appendChild(el("div", "cmt-note", tr("cmt-err-newer", "This comment was written by a newer version of the app. It can only be read here.")));
    if (open && open.kind === "delete" && open.id === m.id) {
      const k = first ? th.messages.length - 1 : 0;
      const q = el("div", "cmt-ask"); q.setAttribute("role", "alertdialog");
      const r = el("div", "cmt-row");
      r.append(button("cancel", tr("cmt-cancel", "Cancel"), () => { open = null; paint(); focusCard(th.id); }), button("yes", tr("cmt-delete", "Delete"), () => remove(n, th, m), "mod-warning"));
      q.append(el("div", null, k ? tr("cmt-delete-thread", "Delete this comment and all replies to it? Replies: { $n }", { n: String(k) }) : tr("cmt-delete-one", "Delete this comment?")), r);
      d.appendChild(q);
    }
    return d;
  }
  function stateRow(n, th) {
    const say1 = (ic, t, ...more) => { const d = el("div", "cmt-state"); put(d, icon(ic), el("span", null, t), ...more); return d; };
    if (th.kind === "missing-parent") return say1("alert-circle", tr("cmt-missing-parent", "The comment this replies to is not here. It was deleted or is not synced yet."));
    if (th.kind === "loop") return say1("alert-circle", tr("cmt-loop", "These comments reply to each other."));
    if (th.state === "orphaned") return say1("alert-circle", tr("cmt-orphaned", "The passage is not in the note any more."));
    if (th.state === "not located yet") return say1("clock", tr("cmt-not-located", "The passage was not found in time."), button("retry", tr("cmt-retry", "Try again"), () => refresh(n)));
    if (th.state === "changed") return say1("pencil-line", tr("cmt-changed", "The passage was changed after this comment."));
    return null;
  }
  const canAttach = th => th.kind === "top" && !th.whole_note && !th.messages[0].read_only;
  function card(n, th) {
    const c = el("div", "cmt-card"), on = th.id === act;
    c.dataset.id = th.id; c.tabIndex = 0; c.setAttribute("role", "listitem");
    c.classList.toggle("is-active", on); c.classList.toggle("is-resolved", th.resolved);
    if (th.state) c.dataset.state = th.state;
    if (th.whole_note) c.appendChild(el("div", "cmt-whole", tr("cmt-whole-note", "Whole note")));
    else if (th.quote) c.appendChild(quote(th.quote, th.state === "changed" || th.state === "orphaned"));
    put(c, stateRow(n, th));
    if (open && open.kind === "attach" && open.id === th.id) {
      const r = el("div", "cmt-row");
      r.append(button("cancel", tr("cmt-cancel", "Cancel"), () => { open = null; fail = null; paint(); focusCard(th.id); }), button("attach", tr("cmt-attach-here", "Attach to selection"), () => attach(n, th), "mod-cta"));
      const d = el("div", "cmt-ask"); d.append(el("div", null, tr("cmt-attach-hint", "Select the passage in the note, then attach the comment to it.")), r);
      c.appendChild(d);
    } else if (th.state === "orphaned" && canAttach(th)) {
      const r = el("div", "cmt-row"); r.appendChild(button("reattach", tr("cmt-attach", "Attach again…"), () => { open = { kind: "attach", id: th.id, th: th.id }; fail = null; paint(); }));
      c.appendChild(r);
    }
    th.messages.forEach((m, i) => c.appendChild(message(n, th, m, i === 0)));
    put(c, error(th.id));
    const k = "reply/" + th.id;
    if (open && open.kind === "reply" && open.id === th.id)
      put(c, field(k, "", tr("cmt-write-reply", "Write a reply…"), tr("cmt-reply", "Reply"), () => reply(n, th), () => { drop(k); open = null; fail = null; paint(); focusCard(th.id); }), error(k));
    else if (!th.resolved) { const r = el("div", "cmt-row cmt-foot"); r.appendChild(button("reply", tr("cmt-reply", "Reply"), () => startReply(th))); c.appendChild(r); }
    c.onclick = e => { const s = getSelection(); if (e.target.closest("a, button, textarea") || (!s.isCollapsed && c.contains(s.anchorNode))) return; if (act !== th.id) activate(th.id, "list"); else reveal(n, th.id); };
    c.onkeydown = e => {
      if (e.target !== c) return;
      const all = cards(), i = all.indexOf(c), go = x => { e.preventDefault(); e.stopPropagation(); if (x) x.focus(); };
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      if (e.key === "ArrowDown") go(all[i + 1]); else if (e.key === "ArrowUp") go(all[i - 1]);
      else if (e.key === "Home") go(all[0]); else if (e.key === "End") go(all[all.length - 1]);
      else if (e.key === "Enter") { e.preventDefault(); e.stopPropagation(); if (act === th.id) startReply(th); else activate(th.id, "list"); }
      else if (e.key === "Delete") { e.preventDefault(); e.stopPropagation(); ask(th, th.messages[0]); }
      else if (e.key === "Escape") { const g = viewOfNote(n); if (g && !isReading(g) && !menuEl) { e.preventDefault(); e.stopPropagation(); Ed.focus(g); } }
    };
    return c;
  }
  function startReply(th) {
    if (th.resolved) return;
    if (act !== th.id) { act = th.id; const n = rNote(); if (n) repaintMarks(n); }
    open = { kind: "reply", id: th.id, th: th.id }; fail = null; paint();
    const t = boxes.get("reply/" + th.id); if (t) t.focus();
  }
  function ask(th, m) {
    open = { kind: "delete", id: m.id, th: th.id }; fail = null; paint();
    const b = pane().querySelector(".cmt-ask button"); if (b) b.focus();      // Cancel
  }
  function menu(e, n, th, m) {
    const at = e.currentTarget || e.target, b = at.getBoundingClientRect(), B = OMenu.shell(), first = m.id === th.id;
    const row = (title, ic, fn, section) => B.item({ title, icon: ic, section, fn: () => { closeMenu(); fn(); } });
    B.el.dataset.mt = "comment:" + m.id;
    if (!th.resolved) row(tr("cmt-reply", "Reply"), "followConnection", () => startReply(th), "action");
    if (m.mine && !m.read_only) row(tr("cmt-edit", "Edit"), "rename", () => { open = { kind: "edit", id: m.id, th: th.id }; fail = null; paint(); const t = boxes.get("edit/" + m.id); if (t) { t.focus(); t.setSelectionRange(t.value.length, t.value.length); } }, "action");
    if (first && canAttach(th)) row(tr("cmt-attach-other", "Attach to another passage…"), "addLink", () => { open = { kind: "attach", id: th.id, th: th.id }; fail = null; act = th.id; repaintMarks(n); paint(); }, "action");
    if (frOn()) { B.sep(); row(tr("cmt-view-version", "View version"), "fileVersionHistory", () => version(n, m, false), "view"); row(tr("cmt-compare", "Compare with now"), "find", () => version(n, m, true), "view"); }
    B.sep(); row(tr("cmt-delete", "Delete"), "delete", () => ask(th, m), "danger");
    placeMenu(B.el, Math.round(I18.dir() === "rtl" ? b.left : b.right - B.el.offsetWidth), Math.round(b.bottom + 2));
  }

  let inT = 0;                // the text field tells the census of its size once typing stops
  let sig = "", composing = false;       // a repaint moves the text field: not in the middle of an input method's word
  function paint() {
    const P = pane();
    if (!on || !P || P.hidden || !rightOpen || composing) return;
    const n = rNote(), v = n ? V.get(n) : null, mine = draft && draft.note === n;
    const s = JSON.stringify([n, v && v.threads, n && bad.get(n), act, showRes, mine && [draft.whole, draft.quote], open, fail, busy, I18.lang(), frOn()]);
    if (s === sig && P.firstChild) return;
    sig = s;
    const a = document.activeElement, inP = a && P.contains(a);
    const keep = inP ? { k: a.dataset.k, id: a.closest("[data-id]") && a.closest("[data-id]").dataset.id, mid: a.closest("[data-mid]") && a.closest("[data-mid]").dataset.mid, what: a.dataset.do } : null;
    const old = P.querySelector(".cmt-list"), top = old && old.dataset.note === String(n) ? old.scrollTop : 0;
    const all = v ? v.threads : [], res = all.filter(t => t.resolved).length, list = all.filter(t => !t.resolved || showRes || t.id === act);

    const head = el("div", "rhead cmt-bar");
    const ttl = el("span", "cmt-title", tr("ui-comments", "Comments")); if (all.length - res) ttl.appendChild(el("span", "scount", " " + (all.length - res)));
    head.appendChild(ttl);
    if (res) { const b = iconButton("resolved", "check-circle-2", showRes ? tr("cmt-hide-resolved", "Hide resolved comments") : tr("cmt-show-resolved", "Show resolved comments"), () => { showRes = !showRes; paint(); }); b.classList.toggle("is-on", showRes); b.setAttribute("aria-pressed", showRes ? "true" : "false"); head.appendChild(b); }
    if (n) { const b = iconButton("add", "message-square-plus", tr("cmt-add-note", "Comment on the whole note"), () => start(n, true)); b.id = "cmt-add"; head.appendChild(b); }

    const box = el("div", "rlist cmt-list"); box.dataset.note = String(n); box.setAttribute("role", "list");
    if (mine) box.appendChild(newCard());
    if (n && bad.has(n)) { const d = el("div", "cmt-err", tr("cmt-list-error", "The comments of this note could not be read.") + " " + bad.get(n)); d.setAttribute("role", "alert"); const r = el("div", "cmt-row"); r.appendChild(button("retry", tr("cmt-retry", "Try again"), () => refresh(n))); box.append(d, r); }
    for (const t of list) box.appendChild(card(n, t));
    if (!list.length && !mine && !(n && bad.has(n))) {
      const e = el("div", "cmt-empty");
      if (!n) e.appendChild(el("p", null, tr("cmt-no-note", "No note is open.")));
      else {
        e.appendChild(el("p", null, res ? tr("cmt-none-open", "No open comments.") : tr("cmt-none", "No comments on this note.")));
        e.appendChild(el("p", "cmt-note", tr("cmt-none-hint", "Select text in the note and choose “Add comment” in its context menu.")));
      }
      box.appendChild(e);
    }
    P.replaceChildren(head, box);
    for (const t of box.querySelectorAll("textarea")) fit(t);
    box.scrollTop = top;
    if (keep) {
      const q = x => CSS.escape(x), c = keep.id ? cardOf(keep.id) : null, sc = keep.mid && c ? c.querySelector('[data-mid="' + q(keep.mid) + '"]') || c : c || P;
      const f = keep.k ? boxes.get(keep.k) : keep.what ? sc.querySelector('[data-do="' + q(keep.what) + '"]') : c;
      const to = f && f.isConnected && !f.disabled ? f : c; if (to) to.focus({ preventScroll: true });
    }
    census();
  }
  // called by main.js when the tab is shown or the active note changed
  function render(n) {
    if (!on) return;
    shown = true; tab();
    if (n && !V.has(n) && !bad.has(n)) { refresh(n); }
    paint();
  }
  I18.onChange(() => { sig = ""; paint(); });

  /* ---------- the core plugin: ui/plugins/settings.js switches it, at start and in Settings › Core plugins ---------- */
  const host = window.__osPluginHost, ip = host && host.app && host.app.internalPlugins;
  const plugin = {
    id: "os-comments",
    enabled: false,           // until the boot read: on, unless core-plugins.json says "os-comments": false
    instance: { id: "os-comments", name: "Comments", description: "Comment on passages and on whole notes, in the right sidebar.", defaultOn: true },
    async load() {},
    async unload() {},
    async enable() { turn(true); },
    async disable() { turn(false); },
    async toggle(v) { turn(!!v); },
  };
  function turn(v) {
    plugin.enabled = v; if (ip && ip.config) ip.config[plugin.id] = v;
    if (v === on) return;
    on = v;
    if (on) { if (booted) idle(() => names()); }
    else {
      clearTimeout(allT); for (const t of later.values()) clearTimeout(t); later.clear();
      for (const [n, q] of asked) asked.set(n, q + 1);      // an answer on its way is not shown
      if (menuEl && /^comment:/.test(menuEl.dataset.mt || "")) closeMenu();
      // a text that is not sent yet stays in its field (boxes)
      notes = new Set(); V.clear(); bad.clear(); draft = null; open = null; act = null; fail = null; shown = false; sig = "";
      for (const g of groups()) if (g.view && curOf(g)) paintView(g, curOf(g), false);
      pane().replaceChildren();
      if (rTab === "cmt") setRTab("bl", false);
    }
    tab(); census();
  }
  if (ip && ip.plugins) { ip.plugins[plugin.id] = plugin; if (ip.config) ip.config[plugin.id] = false; }

  /* ---------- commands ---------- */
  const can = () => on && mdActive() && !fg().graphOn;
  const canSel = () => can() && (isReading(fg()) ? !!readPassage(fg()) : edEditable() && !!selection(cur()));
  const addSelection = p => { const n = cur(); if (n) start(n, false, p || readPassage(fg())); };
  const addNote = () => { const n = cur(); if (n) start(n, true); };
  async function show() {
    if (!on) return;
    const n = rNote(), g = n && viewOfNote(n), cm = g && !isReading(g) && Ed.cm(g);
    let id = null;
    if (cm) { const p = cm.state.selection.main.head; for (const [k, [a, b]] of ranges(cm)) if (k !== DRAFT && p >= a && p <= b) id = k; }
    if (id) act = id;
    await showPane();
    if (n) repaintMarks(n);
    const c = (id && cardOf(id)) || cards()[0] || $("cmt-add"); if (c) c.focus();
  }
  const any = () => notes.size > 0;

  /* How well the threads are told apart, from the painted colours: [cmtct:<card|sidebar>,<line between two messages|card>,<px between cards>,<px a reply is moved in>]
     (contrast as in WCAG, the weakest of all cards; 0 = there is no such pair). */
  /*#census-fn*/
  function tokCards(P) {
    const col = s => { const m = (s || "").match(/^(rgba?|color)\((?:srgb )?([^)]*)\)/); if (!m) return [0, 0, 0, 0]; const v = m[2].split(/[\s,/]+/).filter(Boolean).map(Number), k = m[1] === "color" ? 255 : 1; return [v[0] * k, v[1] * k, v[2] * k, v.length > 3 ? v[3] : 1]; };
    const over = (c, b) => [0, 1, 2].map(i => c[i] * c[3] + b[i] * (1 - c[3])), lum = c => { const f = c.map(x => (x /= 255) <= .03928 ? x / 12.92 : Math.pow((x + .055) / 1.055, 2.4)); return .2126 * f[0] + .7152 * f[1] + .0722 * f[2]; };
    const ct = (a, b) => { const x = lum(a), y = lum(b); return (Math.max(x, y) + .05) / (Math.min(x, y) + .05); };
    const up = []; for (let e = P.querySelector(".cmt-list"); e; e = e.parentElement) up.unshift(col(getComputedStyle(e).backgroundColor));
    const side = up.reduce((b, c) => over(c, b), [255, 255, 255]), cs = cards().filter(c => !c.classList.contains("is-active"));
    let edge = 99, line = 99, gap = 999, move = 999;
    for (const c of cs) {
      const s = getComputedStyle(c), fill = over(col(s.backgroundColor), side);
      edge = Math.min(edge, Math.max(ct(fill, side), parseFloat(s.borderTopWidth) > 0 ? ct(over(col(s.borderTopColor), fill), side) : 1));
      const ms = c.querySelectorAll(".cmt-msg");
      for (let i = 1; i < ms.length; i++) { const t = getComputedStyle(ms[i]); line = Math.min(line, parseFloat(t.borderTopWidth) > 0 ? ct(over(col(t.borderTopColor), fill), fill) : 1); move = Math.min(move, Math.abs(ms[i].getBoundingClientRect().width - ms[0].getBoundingClientRect().width)); }
      const n = c.nextElementSibling; if (n && n.matches(".cmt-card")) gap = Math.min(gap, n.getBoundingClientRect().top - c.getBoundingClientRect().bottom);
    }
    const f = (x, no) => x === no ? 0 : Math.round(x * 100) / 100;
    return " [cmtct:" + [f(edge, 99), f(line, 99), f(gap, 999), f(move, 999)].join(",") + "]";
  }
  /*#census-fn*/
  function tok() {
    // off: counted on the page, not from what this file knows
    if (!on) return booted ? " [cmtoff:marks=" + document.querySelectorAll(".cmt-mark, .cmt-block, .cmt-card").length + "|tab=" + ($("rtab-cmt").hidden ? 0 : 1) + "]" : "";
    if (!shown && !notes.size) return "";
    const q = s => String(s == null ? "" : s).replace(/[[\]|,\n]/g, "").slice(0, 120), xy = e => { const b = e.getBoundingClientRect(); return Math.round(b.left + b.width / 2) + "," + Math.round(b.top + b.height / 2); };
    const P = pane(), seen = rightOpen && !P.hidden, g = fg(), cm = g && !isReading(g) && Ed.cm(g), n = rNote();
    const hl = cm ? [...ranges(cm)].map(([k, [a, b]]) => k + "=" + a + "-" + b) : g && g.preview ? [...g.preview.children].map((e, i) => e.dataset.cmt ? i + "=" + e.dataset.cmt : "").filter(Boolean) : [];
    let t = " [cmt:notes=" + notes.size + "|open=" + (seen ? 1 : 0) + "|n=" + (n && V.get(n) ? V.get(n).threads.length : "-") + "|act=" + (act || "-") + "|draft=" + (draft ? (draft.whole ? "note" : "sel") : "-") + "|busy=" + (busy ? 1 : 0) + "|err=" + q(fail && fail.text) + "|hl=" + hl.join(";") + "]";
    const mk = cm ? cm.contentDOM.querySelector(".cmt-mark, .cmt-block") : g && g.preview && g.preview.querySelector(".cmt-block"); if (mk) t += " [cmthl:" + xy(mk) + "," + q(mk.dataset.cmt) + "]";
    if (!seen) return t;
    cards().slice(0, 20).forEach((c, i) => { const th = thread(n, c.dataset.id); if (th) t += " [cmtth=" + i + ":" + xy(c) + "," + th.id + "," + (th.state || th.kind) + "," + (th.resolved ? 1 : 0) + "," + th.messages.length + "]"; });
    t += tokCards(P);
    for (const b of [...P.querySelectorAll("[data-do], textarea")].slice(0, 60)) { const m = b.closest("[data-mid]"), c = b.closest("[data-id]"); t += " [cmtb=" + (m ? m.dataset.mid : c ? c.dataset.id : "-") + "/" + (b.dataset.do || "text") + ":" + xy(b) + "]"; }
    return t;
  }
  /*#census*/if (typeof CENSUS !== "undefined") CENSUS.push(() => tok());/*#/census*/

  return Object.freeze({ boot, opened, saved, preview, moved, vaultChanged, render, addSelection, addNote, readPassage, show, can, canSel, any, on: () => on });
})();
