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
   view is open, [cmtth=<i>:x,y,<id>,<state>,<resolved 0|1>,<messages>] [cmtb=<id>/<what>:x,y]. The agent:
   [cmtai=<field>:<sending calls it 0|1>,<button: 1, 0 = disabled, - = hidden>,<model>,<what is missing>]
   [cmtrun=<thread>:<state>,<message to answer>,<model>,<tool, with ? while it asks>,<text shown>] [cmted=<thread>:<seq>,<state>,<change shown>]. */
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
  let showRes = false;        // the tab: resolved threads, else open ones
  let flt = "all";            // whose threads are listed: "all" | "you" | "agent"
  const AGENT = new Set();    // threads an agent began: their marks have its colour
  let draft = null;           // { note, whole, from, to, quote }: a new comment that is not written yet
  let open = null;            // { kind: "edit" | "delete" | "attach" | "reply", id, th }: what is open in the list ("reply" only where the active thread has no field)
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
    e.classList.toggle("is-agent", ids.length > 0 && ids.every(i => AGENT.has(i)));
    if (ids.length) e.dataset.cmt = ids.join(" "); else delete e.dataset.cmt;
  }
  const mark = id => CMv.Decoration.mark({ class: "cmt-mark" + (id === act || id === DRAFT ? " is-active" : "") + (AGENT.has(id) ? " is-agent" : ""), attributes: { "data-cmt": id }, cmt: id });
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
    if (v && v.threads.length) toned();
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
    let r = null, err = null, ed = [];
    try { [r, ed] = await Promise.all([inv("comments_list", { note: n }), inv("comments_edits", { note: n }).catch(() => [])]); } catch (e) { err = e; }
    if (asked.get(n) !== q) return;
    if (err) bad.set(n, why(err));
    else {
      bad.delete(n); V.set(n, r); EDITS.set(n, ed);
      for (const t of r.threads) if (kindOf(t.messages[0]) === "agent") AGENT.add(t.id);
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
    TAURI.event.listen("agentchat:ev", agentEvent).catch(() => {});
    agentRuns();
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
  function preview(g) { if (V.has(curOf(g)) || (!on && listening)) reading(g); arrange(); }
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
    const th = n && thread(n, id); if (th) { showRes = !!th.resolved; if (!fits(th)) flt = "all"; }
    if (n) repaintMarks(n);
    if (from === "note") { await showPane(); sync(); }
    else { paint(); sync(); reveal(n, id); }
    scrollTo(id);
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
    if (/was changed after this edit/.test(s)) return tr("cmt-err-revert", "The passage was changed after this edit. File recovery still has the older versions.");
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
  // the word under a right click in the editor, for a comment without a selection
  function word(cm, p, e) {
    if (!on) return null;
    const r = cm.state.wordAt(p); if (!r || r.empty) return null;
    const a = cm.coordsAtPos(r.from, 1), b = cm.coordsAtPos(r.to, -1); if (!a || !b) return null;
    if (Math.abs(a.top - b.top) < 2 && (e.clientX < Math.min(a.left, b.left) - 2 || e.clientX > Math.max(a.right, b.right) + 2)) return null;   // beside the line
    return { cm, from: r.from, to: r.to, quote: cm.state.sliceDoc(r.from, r.to) };
  }
  async function start(n, whole, read) {
    if (!on) return;
    const s = whole ? null : read || selection(n);
    if (!whole && !s) { say(tr("cmt-err-select", "Select the passage in the note first."), "comments"); return; }
    draft = whole ? { note: n, whole: true } : { note: n, whole: false, cm: s.cm, from: s.from, to: s.to, quote: s.quote };
    open = null; fail = null; act = null; showRes = false;
    repaintMarks(n); listen();
    await showPane();
    sync();
    const t = boxes.get("new"); if (t) { t.focus({ preventScroll: true }); t.closest(".cmt-card").scrollIntoView({ block: "nearest" }); }
  }
  async function add(ask) {
    const d = draft, t = boxes.get("new"); if (!d || !t || !t.value.trim()) return;
    let id = null; const call = wanted("new", null, ask);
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
      drop("new"); draft = null; act = id; if (flt === "agent") flt = "all";
    });
    if (ok) { focusCard(id); repaintMarks(d.note); if (call) callAgent(d.note, id, id, call.picked); }
  }
  async function reply(n, th, ask) {
    const k = "reply/" + th.id, t = boxes.get(k), call = wanted(k, th, ask); let id = null; if (!t) return;
    if (!t.value.trim()) { if (call) callAgent(n, lastOf(th).id, th.id, call.picked); return; }
    if (await write(k, n, async () => { await save(n); id = (await inv("comments_reply", { id: target(th).id, text: t.value })).id; drop(k); TO.delete(th.id); open = null; })) { focusCard(th.id); if (call) callAgent(n, id, th.id, call.picked); }
  }
  async function edit(n, th, m) {
    const k = "edit/" + m.id, t = boxes.get(k); if (!t || !t.value.trim()) return;
    if (await write(k, n, async () => { if (t.value !== m.text) await inv("comments_edit", { id: m.id, text: t.value }); drop(k); open = null; })) focusCard(th.id);
  }
  async function resolve(n, th) {
    const i = cards().findIndex(c => c.dataset.id === th.id);
    if (await write(th.id, n, () => inv("comments_resolve", { id: th.id, resolved: !th.resolved }))) {
      if (act === th.id) act = null;      // it went to the other tab
      repaintMarks(n); paint(); near(i);
    }
  }
  // the thread that took the place of one that left the list
  function near(i) { const c = cards(), to = c[Math.min(Math.max(i, 0), c.length - 1)] || $("cmt-tab-open"); if (to && !typingElsewhere(fg())) { to.focus({ preventScroll: true }); to.scrollIntoView({ block: "nearest" }); } }
  async function remove(n, th, m) {
    const top = m.id === th.id;  if (top && running(th.id)) inv("agentchat_comment_stop", { thread: th.id }).catch(() => {});
    const i = cards().findIndex(c => c.dataset.id === th.id);
    if (await write(th.id, n, () => inv("comments_delete", { id: m.id, thread: top }))) {
      open = null; if (top && act === th.id) act = null;
      for (const x of top ? th.messages : [m]) { drop("edit/" + x.id); drop("reply/" + x.id); }
      paint();
      near(i);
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

  /* ---------- the agent in a comment ----------
     Only these three call it: a comment or reply the user sends with @agent in it, a reply the user sends to a comment of
     the agent, the button "Ask agent". Nothing that reads the list or hears of a changed file does. What it was asked and
     what came of it is kept in Rust (agentchat/comment.rs) and asked for at the start: a closed note loses nothing. */
  const BUILTIN = "agent:opensidian";
  const CALLS = new Map();    // thread -> { thread, note, asked, picked, model, state: "running" | "error" | "stopped", error }
  const LIVE = new Map();     // thread -> what its run does now: { tool, card }
  const PICK = new Map();     // key of a text field -> the model its next request uses
  const TO = new Map();       // thread -> the message its reply field answers, when it was chosen in a menu
  const EDITS = new Map();    // note -> what agents changed in it for its comments (commentedit.rs)
  const EOPEN = new Map();    // seq of an edit whose change is shown -> its lines
  const chat = () => { const a = window.__osAgentChat; return a && a.enabled() ? a.cfg() : null; };
  const agentCfg = () => { const c = chat(); return c ? [c.models.map(m => [m.id, m.name]), c.commentModelNow, c.commentModelWhy] : null; };
  const mentions = s => /(?:^|[^\p{L}\p{N}_@./-])@agent(?![\p{L}\p{N}_-])/iu.test(s);
  const lastOf = th => th.messages[th.messages.length - 1];
  const ofAgent = m => m.verified && m.author_id === BUILTIN;
  const running = id => { const c = CALLS.get(id); return !!c && c.state === "running"; };
  // the message a reply goes to: the one chosen, else the agent's if it spoke last, else the thread
  function target(th) { const id = TO.get(th.id), l = lastOf(th); return th.messages.find(m => m.id === id) || (ofAgent(l) ? l : th.messages[0]); }
  // the model of the next request of a field, or null
  function modelFor(k) { const c = chat(), by = id => c && c.models.find(m => m.id === id) || null; return by(PICK.get(k)) || by(c && c.commentModelNow); }
  // will what is sent from field k call the agent?
  function wanted(k, th, ask) {
    const t = boxes.get(k); if (!chat() || !t) return null;
    return ask || mentions(t.value) || (th && t.value.trim() && ofAgent(target(th))) ? { picked: PICK.get(k) || null } : null;
  }
  async function callAgent(n, asked, id, picked) {
    PICK.delete("new"); PICK.delete("reply/" + id);
    if (running(id)) return;
    const old = CALLS.get(id);
    try { await inv("agentchat_comment_ask", { id: asked, model: picked }); }      // its state comes as an event
    catch (e) { if (on && !running(id)) CALLS.set(id, { thread: id, note: n, asked, picked, model: "", state: "error", error: String(e && e.message || e) }); }
    if (old && CALLS.get(id) === old && !running(id)) CALLS.delete(id);
    paint(); census();
  }
  async function agentRuns() {
    let l = []; if (!on) return;
    try { l = await inv("agentchat_comment_runs"); } catch (_) { return; }
    for (const c of l) if (on && !CALLS.has(c.thread)) CALLS.set(c.thread, c);
    paint();
  }
  function agentEvent(e) {
    const p = e.payload; if (!on || !p || !String(p.session).startsWith("comment:")) return;
    const id = p.session.slice(8), now = LIVE.get(id) || {};
    if (p.kind === "comment") { LIVE.delete(id); if (p.call) CALLS.set(id, p.call); else CALLS.delete(id); soon(p.note); }
    else if (p.kind === "step" || p.kind === "tool_result") LIVE.set(id, { card: now.card });
    else if (p.kind === "tool_call") LIVE.set(id, { tool: String(p.name || "").slice(0, 64), card: now.card });
    else if (p.kind === "perm") LIVE.set(id, { tool: now.tool, card: { nonce: p.nonce, hash: p.argsHash, tool: p.tool, target: p.target || "", text: p.diff || p.preview || "", grants: p.grants || [] } });
    else if (p.kind === "perm_end") LIVE.set(id, { tool: now.tool });
    else if (p.kind === "toast" || p.kind === "notify") { say([p.title, p.message || p.text].filter(Boolean).join(": "), "comments"); return; }
    else return;
    paint(); census();
  }
  async function agentSettings() {
    await openSettings();
    if (chat()) showSettingsPage("agentchat"); else if (window.__osPluginSettings) __osPluginSettings.show("core");
  }
  const settingsB = () => button("settings", tr("cmt-agent-settings", "Open settings"), () => agentSettings());
  const noModel = y => y === "removed" ? tr("cmt-agent-removed", "The model chosen for comments was removed.") : y === "no-default" ? tr("cmt-agent-nodef", "New chats have no default model.") : tr("cmt-agent-none", "No model is set up for the agent.");
  /* The line between a text field and its buttons: the button, the model the request will use, and if sending calls the agent, that it does. */
  function agentLine(k, n, th, ask) {
    const d = el("div", "cmt-agentline"), c = chat(), m = modelFor(k);
    const off = el("span", "cmt-note", tr("cmt-agent-off", "The agent is switched off. Nobody is asked.")), offB = settingsB();
    const b = button("ask", "", () => ask(), "cmt-flat"); b.append(icon("astroid"), el("span", null, tr("cmt-ask-agent", "Ask agent")));
    const will = el("span", "cmt-will"); will.append(icon("astroid"), el("span", null, tr("cmt-agent-will", "The agent will answer")));
    if (!c) d.append(off, offB);
    else {
      d.append(b, will);
      if (!m) d.append(el("span", "cmt-note", noModel(c.commentModelWhy)), settingsB());
      if (c.models.length) {
        const p = button("model", m ? m.name : tr("cmt-agent-pick", "Choose a model"), e => modelMenu(e, k), "cmt-flat cmt-pick");
        p.setAttribute("aria-label", tr("cmt-agent-model", "Model for this request") + (m ? ": " + m.name : "")); p.setAttribute("aria-haspopup", "menu"); p.appendChild(icon("chevron-down")); d.appendChild(p);      // no title: its tooltip would lie on the open menu
      }
    }
    d._sync = t => {
      if (!c) { d.hidden = !mentions(t.value); return; }
      const w = !!wanted(k, th, false), busyT = !!th && running(th.id), idle = !t.value.trim() && (!th || ofAgent(lastOf(th)));
      will.hidden = !w || !m || busyT; b.hidden = w && !!m && !busyT; b.disabled = busy || !m || busyT || idle;
    };
    return d;
  }
  function modelMenu(e, k) {
    const b = e.currentTarget.getBoundingClientRect(), B = OMenu.shell(), c = chat(), m = modelFor(k); B.el.dataset.mt = "comment:model";
    for (const x of c ? c.models : []) B.item({ title: x.name, chk: !!m && x.id === m.id, fn: () => { closeMenu(); if (x.id === c.commentModelNow) PICK.delete(k); else PICK.set(k, x.id); paint(); const t = boxes.get(k); if (t) t.focus({ preventScroll: true }); } });
    placeMenu(B.el, Math.round(I18.dir() === "rtl" ? b.left : b.right - B.el.offsetWidth), Math.round(b.bottom + 2));
  }
  // below the messages of a thread: the answer on its way, its question to the user, or why there is none
  function callRow(n, th) {
    const c = CALLS.get(th.id), l = LIVE.get(th.id) || {}; if (!c) return null;
    const d = el("div", "cmt-state cmt-run"), again = () => button("again", tr("cmt-retry", "Try again"), () => callAgent(n, c.asked, th.id, c.picked));
    d.dataset.state = c.state; d.setAttribute("role", "status");
    if (c.state === "running") {
      const t = l.card ? tr("cmt-agent-waits", "The agent waits for you.") : l.tool ? tr("cmt-agent-tool", "The agent is using { $name }…", { name: l.tool }) : tr("cmt-agent-running", "The agent is answering…");
      const s = el("span", null, t); s.title = c.model || "";
      put(d, icon("astroid"), s, button("stop", tr("agc-stop", "Stop"), () => inv("agentchat_comment_stop", { thread: th.id }).catch(x => say(why(x), "comments"))), l.card ? permAsk(th.id, l.card) : null);
      return d;
    }
    if (c.state === "stopped") return put(d, icon("astroid"), el("span", null, tr("cmt-agent-stopped", "The agent was stopped.")), again());
    const e = String(c.error || ""), no = /no model for comments \(([\w-]+)\)/.exec(e), shut = /not shared with the agent/.test(e);
    const t = no ? noModel(no[1]) + " " + tr("cmt-agent-saved", "The agent was not asked. Your comment is saved.") : shut ? tr("cmt-agent-unshared", "This note is not shared with the agent.") : tr("cmt-agent-error", "The agent did not answer: { $error }", { error: clip(e.replace(/^agent: /, ""), 300) });
    return put(d, icon("alert-circle"), el("span", null, t), no || shut ? settingsB() : null, again());
  }
  // the agent wants to do what the user has to allow: the same question as in a chat (agentchat.js permCard)
  function permAsk(id, c) {
    const d = el("div", "cmt-ask cmt-perm"), r = el("div", "cmt-row");
    put(d, el("div", "cmt-who", tr("agc-perm-title", "The agent wants to use { $name }", { name: c.tool })), c.target ? el("div", "cmt-label", c.target) : null, c.text ? el("pre", "cmt-pre", clip(c.text, 4000)) : null,
      c.grants.length ? el("div", "cmt-label", tr("agc-perm-always-grants", "Always allow grants") + ": " + c.grants.join(", ")) : null);
    const b = (what, label, answer, cls) => button(what, label, () => {
      for (const x of r.children) x.disabled = true;
      inv("agentchat_perm_answer", { session: "comment:" + id, nonce: c.nonce, argsHash: c.hash, answer }).catch(x => { say(why(x), "comments"); for (const y of r.children) y.disabled = false; });
    }, cls);
    r.append(b("decline", tr("agc-decline", "Decline"), "decline"));
    if (c.grants.length) r.append(b("always", tr("agc-always-allow", "Always allow"), "always_allow"));
    r.append(b("allow", tr("agc-allow-once", "Allow once"), "allow_once", "mod-cta"));
    d.appendChild(r); return d;
  }
  // what an agent changed in the note for a message, with the change and the way back
  function editRow(n, th, e) {
    const d = el("div", "cmt-edit"), r = el("div", "cmt-state"), lines = EOPEN.get(e.seq);
    d.dataset.seq = e.seq; d.dataset.state = e.state;
    r.append(icon("pencil"), el("span", null, e.state === "reverted" ? tr("cmt-edit-reverted", "Change to the note reverted") : tr("cmt-edit-made", "Changed the note")));
    if (e.state !== "gone") {
      const b = button("change", lines ? tr("cmt-edit-hide", "Hide change") : tr("cmt-edit-show", "Show change"), async () => {
        if (EOPEN.has(e.seq)) EOPEN.delete(e.seq);
        else try { EOPEN.set(e.seq, await inv("comments_edit_diff", { seq: e.seq })); } catch (x) { fail = { key: th.id, text: why(x) }; }
        paint();
      }); b.setAttribute("aria-expanded", String(!!lines)); r.appendChild(b);
    }
    if (e.state === "applied") r.appendChild(button("revert", tr("cmt-edit-revert", "Revert"), () => write(th.id, n, async () => { await save(n); await inv("comments_edit_revert", { seq: e.seq }); })));
    d.appendChild(r);
    if (lines) {
      const p = el("div", "cmt-diff"); p.dir = "auto";
      lines.forEach((l, i) => { if (l.op !== "eq" || l.text.trim() && [i - 1, i + 1].some(j => lines[j] && lines[j].op !== "eq")) p.appendChild(el("div", "is-" + l.op, l.text || " ")); });
      d.appendChild(p);
    }
    return d;
  }

  /* ---------- the view ---------- */
  const pane = () => $("rpane-cmt");
  const cards = () => [...pane().querySelectorAll(".cmt-card[data-id]")];
  const cardOf = id => cards().find(c => c.dataset.id === id) || null;
  function focusCard(id) { const c = cardOf(id); if (c && !typingElsewhere(fg())) { c.focus({ preventScroll: true }); c.scrollIntoView({ block: "nearest" }); } }
  const typed = () => { const t = open && boxes.get(open.kind + "/" + open.id); return !!t && t.value.trim() !== "" && t.value !== t.dataset.was; };
  function drop(k) { boxes.delete(k); }      // the field itself stays until the next paint: no empty block while the answer is on its way

  // today: the time; yesterday and the last days: day and time; older: the date. [shown, in full]
  function when(s) {
    const ms = Date.parse(s || ""); if (!(ms > 0)) return null;
    const lang = I18.lang(), d = new Date(ms), now = new Date(), day = x => new Date(x.getFullYear(), x.getMonth(), x.getDate()).getTime();
    const ago = Math.round((day(now) - day(d)) / 864e5), F = o => new Intl.DateTimeFormat(lang, o).format(d), R = (v, u) => { const t = new Intl.RelativeTimeFormat(lang, { numeric: "auto" }).format(v, u), c = [...t]; return c[0].toLocaleUpperCase(lang) + c.slice(1).join(""); };
    const hm = { hour: "2-digit", minute: "2-digit" };
    try {
      const t = Math.abs(now - d) < 45000 ? R(0, "second") : ago === 0 ? F(hm) : ago === 1 ? R(-1, "day") + " " + F(hm) : ago > 1 && ago < 7 ? F({ weekday: "short" }) + " " + F(hm)
        : d.getFullYear() === now.getFullYear() ? F({ day: "numeric", month: "short" }) : F({ day: "numeric", month: "short", year: "numeric" });
      return [t, F({ dateStyle: "full", timeStyle: "short" })];
    } catch (_) { return [s, s]; }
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
  function field(k, was, ph, ok, done, cancel, left, line) {      // left: what stands in the place of Cancel; line: agentLine()
    const w = el("div", "cmt-write");
    let t = boxes.get(k);
    if (!t) {
      t = el("textarea", "cmt-input"); t.value = was; t.dataset.was = was; t.dataset.k = k; t.rows = 2; t.dir = "auto"; t.onblur = unsuggest;
      t.oninput = () => { fit(t); const b = t._ok; if (b) b.disabled = busy || !t.value.trim(); if (t._line) t._line._sync(t); clearTimeout(inT); inT = setTimeout(census, 150); if (!composing) suggest(t); };
      t.addEventListener("compositionstart", () => { composing = true; });
      t.addEventListener("compositionend", () => { composing = false; setTimeout(paint, 0); });
      boxes.set(k, t);
    }
    t.placeholder = ph; t.setAttribute("aria-label", ph); t.readOnly = busy;
    t.onkeydown = e => {
      if (e.isComposing) return;
      if (sug && sug.t === t && sugKey(e)) return;
      if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); e.stopPropagation(); done(); return; }
      if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); cancel(); return; }
      const c = typeof keymap === "object" && keymap[chordOf(e)];
      if (c && /^editor:/.test(c.id)) e.stopPropagation();
    };
    const r = el("div", "cmt-row");
    const b = button("ok", ok, done, "mod-cta"); if (left) left.classList.add("cmt-left"); b.disabled = busy || !t.value.trim(); b.title = chordLabel("ctrl+enter"); t._ok = b;
    r.append(left || button("cancel", tr("cmt-cancel", "Cancel"), cancel), b);
    t._line = line || null; if (line) line._sync(t);
    put(w, t, line, r);
    return w;
  }
  const fit = t => { t.style.height = "auto"; t.style.height = Math.min(t.scrollHeight, 320) + "px"; };
  const error = k => { if (!fail || fail.key !== k) return null; const d = el("div", "cmt-err", fail.text); d.setAttribute("role", "alert"); return d; };
  const put = (p, ...c) => { for (const x of c) if (x) p.appendChild(x); return p; };
  /* The passage a thread is on, shown only when the note does not show it: its text was changed, or the thread is resolved. */
  function passage(label, tip, text, gone) {
    const d = el("div", "cmt-was"), l = el("div", "cmt-label", label); if (tip) l.title = tip;
    d.appendChild(l);
    if (text) { const q = el(gone ? "s" : "div", "cmt-qtext", clip(text, 400)); q.dir = "auto"; d.appendChild(q); }
    return d;
  }
  const kindOf = m => { const id = m.author_id || ""; return id === "user:local" ? "you" : id.startsWith("agent:") ? "agent" : "other"; };
  function avatar(kind, name) { const a = el("span", "cmt-av is-" + kind, ([...name.trim()][0] || "?").toLocaleUpperCase()); a.setAttribute("aria-hidden", "true"); return a; }

  function newCard() {
    const c = el("div", "cmt-card is-active is-new");
    const stop = () => { const n = draft && draft.note; draft = null; drop("new"); fail = null; if (n) repaintMarks(n); paint(); const g = n && viewOfNote(n); if (g && !isReading(g)) Ed.focus(g); };
    put(c, el("div", "cmt-who", tr("cmt-you", "You")), draft.whole ? el("div", "cmt-label", tr("cmt-whole-note", "Whole note")) : null,
      field("new", "", tr("cmt-write-comment", "Write a comment…"), tr("cmt-comment", "Comment"), () => add(), stop, null, agentLine("new", draft.note, null, () => add(true))), error("new"));
    c._at = draft.whole ? { top: true } : { draft: true };
    return c;
  }
  function message(n, th, m, first) {
    const d = el("div", "cmt-msg"), hd = el("div", "cmt-head"), h = el("div", "cmt-by"), [name, more, all] = who(m), t = when(m.created);
    d.dataset.mid = m.id;
    h.appendChild(el("span", "cmt-who", name));
    if (t) { const s = el("span", "cmt-time", t[0]); s.title = t[1]; h.appendChild(s); }
    if (more) { const s = el("span", "cmt-model", more); s.title = all; h.appendChild(s); }
    if (!m.verified) { const u = el("span", "cmt-tag", tr("cmt-unverified", "unverified")); u.title = tr("cmt-unverified-tip", "This comment was not written by this app, or its author was changed."); h.appendChild(u); }
    hd.append(avatar(kindOf(m), name), h, iconButton("more", "ellipsis-vertical", tr("cmt-more", "More options"), e => menu(e, n, th, m)));
    d.appendChild(hd);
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
    if (th.state === "not located yet") return say1("clock", tr("cmt-not-located", "The passage was not found in time."), button("retry", tr("cmt-retry", "Try again"), () => refresh(n)));
    return null;
  }
  const canAttach = th => th.kind === "top" && !th.whole_note && !th.messages[0].read_only;
  const canResolve = th => th.kind === "top" && !th.messages[0].read_only;
  // what the active thread offers below its messages
  function actions(n, th, c) {
    const it = open && open.th === th.id ? open.kind : null;
    if (it === "edit" || it === "delete") return;
    const attachB = () => button("attach", tr("cmt-attach-here", "Attach to selected text"), () => attach(n, th), "mod-cta cmt-wide");
    if (it === "attach") {
      const d = el("div", "cmt-ask"), r = el("div", "cmt-row"); r.appendChild(button("cancel", tr("cmt-cancel", "Cancel"), () => { open = null; fail = null; paint(); focusCard(th.id); }));
      d.append(el("div", null, tr("cmt-attach-hint", "Select the passage in the note, then attach the comment to it.")), attachB(), r); c.appendChild(d);
      return;
    }
    if (th.resolved) { if (canResolve(th)) { const r = el("div", "cmt-row cmt-start"); r.appendChild(button("resolve", tr("cmt-reopen", "Reopen"), () => resolve(n, th))); c.appendChild(r); } return; }
    if (th.state === "orphaned" && canAttach(th)) { const b = attachB(); b.title = tr("cmt-attach-hint", "Select the passage in the note, then attach the comment to it."); c.appendChild(b); if (it !== "reply") return; }
    const k = "reply/" + th.id; let res = null;
    if (canResolve(th)) { res = button("resolve", "", () => resolve(n, th), "cmt-flat"); res.append(icon("check"), el("span", null, tr("cmt-resolve", "Resolve"))); }
    put(c, field(k, "", tr("cmt-reply", "Reply"), tr("cmt-reply", "Reply"), () => reply(n, th), () => { if (it === "reply") open = null; fail = null; paint(); focusCard(th.id); }, res || el("span"), agentLine(k, n, th, () => reply(n, th, true))), error(k));
  }
  function card(n, th) {
    const c = el("div", "cmt-card"), on = th.id === act;
    c.dataset.id = th.id; c.tabIndex = 0; c.setAttribute("role", "listitem"); c._at = th.whole_note ? { top: true } : { id: th.id, at: th.at };
    c.classList.toggle("is-active", on); c.classList.toggle("is-resolved", th.resolved);
    if (th.state) c.dataset.state = th.state;
    if (th.whole_note) c.appendChild(el("div", "cmt-label", tr("cmt-whole-note", "Whole note")));
    if (th.resolved) c.appendChild(passage(tr("cmt-resolved", "Resolved"), "", th.quote, false));
    else if (th.quote && (th.state === "changed" || th.state === "orphaned"))
      c.appendChild(passage(tr("cmt-text-changed", "Original text was changed"), th.state === "changed" ? tr("cmt-changed", "The passage was changed after this comment.") : tr("cmt-orphaned", "The passage is not in the note any more."), th.quote, true));
    put(c, stateRow(n, th));
    th.messages.forEach((m, i) => { c.appendChild(message(n, th, m, i === 0)); for (const e of EDITS.get(n) || []) if (e.comment === m.id) c.appendChild(editRow(n, th, e)); });
    put(c, callRow(n, th));
    put(c, error(th.id));
    if (on) actions(n, th, c);
    c.onclick = e => {
      const a = e.target.closest("a"); if (a) { link(a, e); return; }
      const s = getSelection(); if (e.target.closest("button, textarea") || (!s.isCollapsed && c.contains(s.anchorNode))) return;
      activate(th.id, "list");
    };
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
    open = th.state === "orphaned" ? { kind: "reply", id: th.id, th: th.id } : null; fail = null; paint();
    const t = boxes.get("reply/" + th.id); if (t) { t.focus({ preventScroll: true }); scrollTo(th.id); }
  }
  function ask(th, m) {
    open = { kind: "delete", id: m.id, th: th.id }; fail = null; paint();
    const b = pane().querySelector(".cmt-ask button"); if (b) { b.focus({ preventScroll: true }); b.scrollIntoView({ block: "nearest" }); }      // Cancel
  }
  function menu(e, n, th, m) {
    const at = e.currentTarget || e.target, b = at.getBoundingClientRect(), B = OMenu.shell(), first = m.id === th.id;
    const row = (title, ic, fn, section) => B.item({ title, icon: ic, section, fn: () => { closeMenu(); fn(); } });
    B.el.dataset.mt = "comment:" + m.id;
    if (!th.resolved) row(tr("cmt-reply", "Reply"), "followConnection", () => { TO.set(th.id, m.id); startReply(th); }, "action");
    if (m.mine && !m.read_only) row(tr("cmt-edit", "Edit"), "rename", () => { open = { kind: "edit", id: m.id, th: th.id }; fail = null; paint(); const t = boxes.get("edit/" + m.id); if (t) { t.focus({ preventScroll: true }); t.scrollIntoView({ block: "nearest" }); t.setSelectionRange(t.value.length, t.value.length); } }, "action");
    if (first && canResolve(th)) row(th.resolved ? tr("cmt-reopen", "Reopen") : tr("cmt-resolve", "Resolve"), "taskList", () => resolve(n, th), "action");
    if (first && canAttach(th)) row(tr("cmt-attach-other", "Attach to another passage…"), "addLink", () => { open = { kind: "attach", id: th.id, th: th.id }; fail = null; act = th.id; repaintMarks(n); paint(); scrollTo(th.id); }, "action");
    if (frOn()) { B.sep(); row(tr("cmt-view-version", "View version"), "fileVersionHistory", () => version(n, m, false), "view"); row(tr("cmt-compare", "Compare with now"), "find", () => version(n, m, true), "view"); }
    B.sep(); row(tr("cmt-delete", "Delete"), "delete", () => ask(th, m), "danger");
    placeMenu(B.el, Math.round(I18.dir() === "rtl" ? b.left : b.right - B.el.offsetWidth), Math.round(b.bottom + 2));
  }

  /* ---------- links in a message ---------- */
  // a comment file is not trusted: a link never navigates the window, and a click on an unresolved one makes no note
  function link(a, e) {
    e.preventDefault(); e.stopPropagation(); unpeek();
    if (a.classList.contains("wiki")) { if (!a.classList.contains("wiki-unresolved")) pvWikiClick(a, e); return; }
    const u = a.getAttribute("href") || ""; if (/^https?:\/\//i.test(u)) inv("open_external", { url: u }).catch(err => console.warn("open_external:", err));
  }
  // the pointer on a link: name, folder and first lines of that note, as text
  let pk = null, pkA = null, pkT = 0;
  function unpeek() { clearTimeout(pkT); pkA = null; if (pk) { pk.remove(); pk = null; census(); } }
  function hover(e) {
    const a = e.target instanceof Element ? e.target.closest("a.wiki:not(.wiki-unresolved)") : null;
    if (a === pkA) return;
    unpeek(); if (!a) return;
    pkA = a; pkT = setTimeout(async () => {
      const n = wikiTarget(a); let s = "";
      if (!n) return;
      if (!/\.(?:excalidraw|canvas|base)$/i.test(n)) try { s = await inv("read_note", { name: n }); } catch (_) { return; }
      if (pkA !== a || !a.isConnected) return;
      s = s.replace(/^---\n[\s\S]*?\n---(?:\n|$)/, "").replace(/%%[\s\S]*?%%/g, "").replace(/^[ \t]*(?:#{1,6}|>|[-*+])[ \t]+/gm, "").replace(/\*\*|__|==|~~|`|\[\[|\]\]/g, "").trim();
      const i = n.lastIndexOf("/"), d = el("div", "cmt-peek"), r = a.getBoundingClientRect();
      put(d, el("div", "cmt-who", n.slice(i + 1)), i > 0 ? el("div", "cmt-label", n.slice(0, i)) : null, s ? el("div", "cmt-peektext", clip(s, 400)) : null); d.dir = "auto";
      document.body.appendChild(d); pk = d;
      const b = d.getBoundingClientRect(), y = r.bottom + 6 + b.height > innerHeight - 8 ? r.top - 6 - b.height : r.bottom + 6;
      d.style.left = Math.max(8, Math.min(r.left, innerWidth - b.width - 8)) + "px"; d.style.top = Math.max(8, y) + "px"; census();
    }, 300);
  }

  /* ---------- [[ in a text field offers the notes the editor offers ---------- */
  let sug = null;             // { t, box, from, items, i }
  function unsuggest() { if (sug) { sug.box.remove(); sug = null; census(); } }
  function suggest(t) {
    const end = t.selectionStart, up = t.value.slice(0, end), a = up.lastIndexOf("[["), q = up.slice(a + 2);
    if (a < 0 || end !== t.selectionEnd || /\]\]|[\n#|]/.test(q)) { unsuggest(); return; }
    const items = notesCache.map(n => [fuzzy(q, n), n]).filter(x => x[0] >= 0).sort((x, y) => x[0] - y[0] || x[1].localeCompare(y[1])).slice(0, 8).map(x => x[1]);
    unsuggest(); if (!items.length) return;
    const box = el("div", "ac cmt-ac"), r = t.getBoundingClientRect();
    sug = { t, box, from: a + 2, items, i: 0 };
    items.forEach((n, i) => { const d = el("div", i ? "" : "sel", n); d.onmousedown = e => { e.preventDefault(); accept(i); }; box.appendChild(d); });
    document.body.appendChild(box); box.style.width = r.width + "px"; box.style.left = r.left + "px";
    const h = box.offsetHeight; box.style.top = (r.bottom + 4 + h > innerHeight - 4 ? Math.max(4, r.top - 4 - h) : r.bottom + 4) + "px"; census();
  }
  function accept(i) {
    const { t, from, items } = sug, end = t.selectionStart, ins = items[i] + "]]";
    unsuggest(); t.focus({ preventScroll: true }); t.setSelectionRange(from, t.value.startsWith("]]", end) ? end + 2 : end);
    if (!document.execCommand("insertText", false, ins)) { t.setRangeText(ins, t.selectionStart, t.selectionEnd, "end"); t.dispatchEvent(new Event("input")); }   // the command keeps undo
  }
  function sugKey(e) {
    const d = { ArrowDown: 1, ArrowUp: -1 }[e.key];
    if (d) { const L = sug.items.length; sug.i = (sug.i + d + L) % L; [...sug.box.children].forEach((x, i) => { x.className = i === sug.i ? "sel" : ""; if (i === sug.i) x.scrollIntoView({ block: "nearest" }); }); }
    else if ((e.key === "Enter" && !e.ctrlKey && !e.metaKey) || e.key === "Tab") accept(sug.i);
    else if (e.key === "Escape") unsuggest();
    else return false;
    e.preventDefault(); e.stopPropagation(); return true;
  }

  /* ---------- each thread at the height of its passage ----------
     The threads stay in the flow of the list; layout() gives each the margin that brings it to its passage. The list has
     the scroll range of the note and is scrolled with it, so one pixel is the same in both. Where threads crowd they
     stand below each other, and the active one keeps its place: those above it move up, as far as the list begins. */
  const GAP = 6;
  let sc0 = null, ro = null, layF = 0;
  // next to a sliver of a note (narrow window, both sidebars open) the passages lie thousands of pixels apart: then the blocks just follow each other
  const beside = sc => !!sc && sc.clientWidth >= 120;
  const visible = () => on && rightOpen && !pane().hidden;
  const list = () => pane().querySelector(".cmt-list");
  function follow() { if (!visible()) return; const b = list(); if (b && beside(sc0)) b.scrollTop = sc0.scrollTop; unpeek(); unsuggest(); arrange(); }
  function arrange() { if (!layF && visible()) layF = requestAnimationFrame(() => { layF = 0; layout(); }); }
  function watch(sc, box) {
    if (sc0 !== sc) { if (sc0) sc0.removeEventListener("scroll", follow); sc0 = sc; if (sc) sc.addEventListener("scroll", follow, { passive: true }); }
    if (ro) ro.disconnect(); else ro = new ResizeObserver(arrange);
    if (!box) return;
    ro.observe(box); for (const c of box.querySelectorAll(".cmt-card")) ro.observe(c);
    if (sc) { ro.observe(sc); const t = sc.querySelector(".cm-content"); if (t) ro.observe(t); }
  }
  // where the passage is, in pixels of the list, or null
  function passageTop(g, w, sc, top) {
    if (w.top) return 0;
    const y = v => v - top + sc.scrollTop - 8;
    try {
      if (isReading(g)) {
        const bl = g.pvLines, ch = g.preview.children, l = w.draft ? g.editor.value.slice(0, draft.from).split("\n").length : w.at && w.at.first_line;
        if (!l || !bl || bl.length !== ch.length) return null;
        let k = 0; while (k + 1 < bl.length && bl[k + 1] <= l) k++;
        return y(ch[k].getBoundingClientRect().top);
      }
      const cm = Ed.cm(g), r = ranges(cm).get(w.draft ? DRAFT : w.id), p = r ? r[0] : w.draft ? draft.from : w.at ? w.at.from : -1;
      if (p < 0 || p > cm.state.doc.length) return null;
      const c = p >= cm.viewport.from && p <= cm.viewport.to ? cm.coordsAtPos(p, 1) : null;
      return y(c ? c.top : cm.documentTop + cm.lineBlockAt(p).top);
    } catch (_) { return null; }
  }
  function layout() {
    const box = visible() && list(); if (!box) return;
    const n = rNote(), g = n && viewOfNote(n), sc = g ? (isReading(g) ? g.preview : Ed.sc(g)) : null;
    const by = beside(sc);
    if (sc !== sc0) { watch(sc, box); if (by) box.scrollTop = sc.scrollTop; }
    const cs = [...box.querySelectorAll(".cmt-card")], end = box.querySelector(".cmt-end"), top = box.getBoundingClientRect().top;
    const H = cs.map(c => c.offsetHeight), W = cs.map(c => by ? passageTop(g, c._at, sc, top) : null), at = [];
    const down = f => { let y = 0; for (let i = 0; i < cs.length; i++) { const w = f(i); at[i] = Math.round(w == null ? y : Math.max(y, w)); y = at[i] + H[i] + GAP; } };
    down(i => W[i]);
    const a = cs.findIndex(c => c.classList.contains("is-active"));
    if (a > 0 && W[a] != null && at[a] > W[a]) {
      at[a] = Math.max(0, W[a]);
      for (let i = a - 1; i >= 0; i--) at[i] = Math.min(at[i], at[i + 1] - GAP - H[i]);
      const over = Math.max(0, -at[0]);       // nothing above the start of the list: no wheel would reach it
      const up = at.slice(0, a + 1).map(y => y + over); down(i => i <= a ? up[i] : W[i]);
    }
    let y = 0, moved = false;
    cs.forEach((c, i) => { const m = at[i] - y + "px"; if (c.style.marginTop !== m) { c.style.marginTop = m; moved = true; } y = at[i] + H[i]; });
    const h = Math.max(cs.length ? 12 : 0, by && cs.length ? sc.scrollHeight - sc.clientHeight + box.clientHeight - y : 0) + "px";
    if (end.style.height !== h) { end.style.height = h; moved = true; }
    if (moved) { clearTimeout(inT); inT = setTimeout(census, 150); }
  }
  function sync() { layout(); const b = list(); if (b && beside(sc0)) b.scrollTop = sc0.scrollTop; }

  let inT = 0;                // the text field tells the census of its size once typing stops
  let sig = "", composing = false;       // a repaint moves the text field: not in the middle of an input method's word
  const fits = t => flt === "all" || t.messages.some(m => kindOf(m) === flt);
  const FLT = () => [["all", tr("cmt-everyone", "Everyone")], ["you", tr("cmt-you", "You")], ["agent", tr("cmt-agent", "Agent")]];
  function bar(all) {
    const head = el("div", "cmt-bar"), res = all.filter(t => t.resolved).length;
    const tb = (what, r, label) => { const b = button(what, label, () => { showRes = r; act = null; open = null; const n = rNote(); if (n) repaintMarks(n); paint(); sync(); }, "cmt-tab"); b.disabled = false; b.classList.toggle("is-on", showRes === r); b.setAttribute("aria-pressed", String(showRes === r)); return b; };
    const o = tb("open", false, tr("cmt-tab-open", "Open { $n }", { n: String(all.length - res) })); o.id = "cmt-tab-open";
    const f = button("filter", FLT().find(x => x[0] === flt)[1], e => {
      const b = e.currentTarget.getBoundingClientRect(), B = OMenu.shell(); B.el.dataset.mt = "comment:filter";
      for (const [k, title] of FLT()) B.item({ title, chk: k === flt, fn: () => { closeMenu(); flt = k; paint(); sync(); } });
      placeMenu(B.el, Math.round(I18.dir() === "rtl" ? b.left : b.right - B.el.offsetWidth), Math.round(b.bottom + 2));
    }, "cmt-tab cmt-filter"); f.disabled = false; f.title = tr("cmt-filter", "Filter by author"); f.setAttribute("aria-haspopup", "menu"); f.classList.toggle("is-on", flt !== "all"); f.appendChild(icon("chevron-down"));
    head.append(o, tb("resolved", true, tr("cmt-tab-resolved", "Resolved { $n }", { n: String(res) })), f);
    return head;
  }
  function paint() {
    const P = pane();
    if (!on || !P || P.hidden || !rightOpen || composing) return;
    const n = rNote(), v = n ? V.get(n) : null, mine = draft && draft.note === n;
    const s = JSON.stringify([n, v && v.threads, n && bad.get(n), act, showRes, flt, mine && [draft.whole, draft.quote], open, fail, busy, I18.lang(), frOn(), n && EDITS.get(n), [...EOPEN], v && v.threads.map(t => [CALLS.get(t.id), LIVE.get(t.id), TO.get(t.id)]), [...PICK], agentCfg()]);
    if (s === sig && P.firstChild) { arrange(); return; }
    sig = s; unpeek(); unsuggest();
    const a = document.activeElement, inP = a && P.contains(a);
    const keep = inP ? { k: a.dataset.k, id: a.closest("[data-id]") && a.closest("[data-id]").dataset.id, mid: a.closest("[data-mid]") && a.closest("[data-mid]").dataset.mid, what: a.dataset.do } : null;
    const old = list(), same = old && old.dataset.note === String(n), top = same ? old.scrollTop : 0;
    const a0 = same && act && cardOf(act), h0 = a0 ? a0.offsetHeight : 0, in0 = a0 && (r => r.bottom > 0 && a0.getBoundingClientRect().bottom <= r.bottom + 2)(old.getBoundingClientRect());
    const all = (v ? v.threads : []).filter(fits), L = all.filter(t => !!t.resolved === showRes), isBad = n && bad.has(n);

    const box = el("div", "cmt-list"); box.dataset.note = String(n); box.setAttribute("role", "list"); box.onmouseover = hover; box.onmouseleave = unpeek; box.addEventListener("scroll", () => { clearTimeout(inT); inT = setTimeout(census, 150); }, { passive: true });
    const cs = L.map(t => card(n, t));
    if (mine) { const i = draft.whole ? 0 : L.findIndex(t => !t.whole_note && (!t.at || t.at.from > draft.from)); cs.splice(i < 0 ? cs.length : i, 0, newCard()); }
    box.append(...cs);
    if (!cs.length && !isBad) {
      const e = el("div", "cmt-empty");
      if (!n) e.appendChild(el("p", null, tr("cmt-no-note", "No note is open.")));
      else {
        e.appendChild(el("p", null, showRes ? tr("cmt-none-resolved", "No resolved comments.") : v && v.threads.length ? tr("cmt-none-open", "No open comments.") : tr("cmt-none", "No comments on this note.")));
        if (!showRes) e.appendChild(el("p", "cmt-note", tr("cmt-none-hint", "Select text in the note and choose “Add comment” in its context menu.")));
      }
      box.appendChild(e);
    }
    box.appendChild(el("div", "cmt-end"));
    let err = null;
    if (isBad) { err = el("div", "cmt-err cmt-top", tr("cmt-list-error", "The comments of this note could not be read.") + " " + bad.get(n)); err.setAttribute("role", "alert"); const r = el("div", "cmt-row"); r.appendChild(button("retry", tr("cmt-retry", "Try again"), () => refresh(n))); err.appendChild(r); }
    P.replaceChildren(...[bar(all), err, box].filter(Boolean));
    for (const t of box.querySelectorAll("textarea")) fit(t);
    const g = n && viewOfNote(n); watch(g ? (isReading(g) ? g.preview : Ed.sc(g)) : null, box);
    layout(); box.scrollTop = same ? top : beside(sc0) ? sc0.scrollTop : 0;
    if (in0) { const c = cardOf(act); if (c && c.offsetHeight > h0) scrollTo(act); }      // the active thread grew (a run, an answer): what was whole in view stays so
    if (keep) {
      const q = x => CSS.escape(x), c = keep.id ? cardOf(keep.id) : null, sc = keep.mid && c ? c.querySelector('[data-mid="' + q(keep.mid) + '"]') || c : c || P;
      const f = keep.k ? boxes.get(keep.k) : keep.what ? sc.querySelector('[data-do="' + q(keep.what) + '"]') : c;
      const to = f && f.isConnected && !f.disabled ? f : c; if (to) to.focus({ preventScroll: true });
    }
    census();
  }
  /* ---------- the second colour and the letters of the avatars ----------
     Themes choose any accent, in some it is their orange. So the colour of the agent is the first colour of the theme that is clearly
     not the accent, and the letter on each avatar is the first text colour of the theme that can be read on it (4.5:1), black or white if
     none can. Measured once per theme, and only when there is something to paint. */
  // any other notation (a theme may say oklch(from …), which computes to oklch()) is painted on one pixel and read back
  let px = null; const seen = new Map();
  const painted = s => {
    if (!s || s === "transparent") return [0, 0, 0, 0];
    if (seen.has(s)) return seen.get(s);
    if (!px) { const c = document.createElement("canvas"); c.width = c.height = 1; px = c.getContext("2d", { willReadFrequently: true }); }
    px.clearRect(0, 0, 1, 1); px.fillStyle = "rgba(0, 0, 0, 0)"; px.fillStyle = s; px.fillRect(0, 0, 1, 1);
    const d = px.getImageData(0, 0, 1, 1).data, r = [d[0], d[1], d[2], d[3] / 255]; if (seen.size > 200) seen.clear(); seen.set(s, r); return r;
  };
  const col = s => { const m = (s || "").match(/^(rgba?|color)\((?:srgb )?([^)]*)\)/); if (!m) return painted(s); const v = m[2].split(/[\s,/]+/).filter(Boolean).map(Number), k = m[1] === "color" ? 255 : 1; return [v[0] * k, v[1] * k, v[2] * k, v.length > 3 ? v[3] : 1]; };
  const over = (c, b) => [0, 1, 2].map(i => c[i] * c[3] + b[i] * (1 - c[3])), lin = c => c.slice(0, 3).map(x => (x /= 255) <= .04045 ? x / 12.92 : Math.pow((x + .055) / 1.055, 2.4));
  const lum = c => { const f = lin(c); return .2126 * f[0] + .7152 * f[1] + .0722 * f[2]; }, ct = (a, b) => { const x = lum(a), y = lum(b); return (Math.max(x, y) + .05) / (Math.min(x, y) + .05); };
  const lab = c => { const [r, g, b] = lin(c), q = (x, y, z) => Math.cbrt(x * r + y * g + z * b), l = q(.4122, .5363, .0815), m = q(.2119, .6807, .1074), s = q(.0883, .2817, .6300);
    return [.2105 * l + .7936 * m - .0041 * s, 1.9780 * l - 2.4286 * m + .4506 * s, .0259 * l + .7828 * m - .8087 * s]; };     // OKLab
  const apart = (a, b) => { const x = lab(a), y = lab(b); return Math.hypot(x[0] - y[0], x[1] - y[1], x[2] - y[2]); };
  const OTHER = "color-mix(in srgb, var(--text-muted) 80%, var(--text-normal))";
  let sheet = null, toneObs = null, toneAt = 0;
  function tones() {
    toneAt = 0; if (!on) return;
    const P = pane(), cs = getComputedStyle(P), e = document.createElement("span"); e.style.transition = "none"; P.append(e);
    const val = x => { const v = x.startsWith("--") ? cs.getPropertyValue(x).trim() && "var(" + x + ")" : x; if (!v) return null; e.style.color = v; return col(getComputedStyle(e).color); };
    const bg = over(val("--background-primary") || [255, 255, 255, 1], [255, 255, 255]), solid = x => { const c = val(x); return c && over(c, bg); };
    const acc = solid("--interactive-accent") || bg, clr = ["orange", "cyan", "green", "pink", "purple", "blue", "yellow", "red"].map(x => "--color-" + x).filter(val), name = x => x.startsWith("--") ? "var(" + x + ")" : x;
    // a muted theme may have no colour far enough from its accent: then the same colours nearer to the page (a bright accent), nearer to the text, the farthest first, then the text colours
    const mix = (p, to) => clr.map(x => "color-mix(in srgb, var(" + x + ") " + p + "%, var(" + to + "))"), sol = L => L.map(x => [x, solid(x)]).filter(x => x[1]), far = L => L.sort((a, b) => apart(b[1], acc) - apart(a[1], acc));
    const hues = [...sol(clr), ...far(sol(mix(65, "--background-primary"))), ...far(sol(mix(55, "--text-normal"))), ...sol(["--text-warning", "--text-muted", "--text-normal"])];
    const ag = hues.find(x => apart(x[1], acc) >= .16 && ct(x[1], bg) >= 1.8) || far(hues)[0];
    const ink = (on, L) => { const f = L.find(x => { const c = solid(x); return c && ct(c, on) >= 4.5; }); return f ? "var(" + f + ")" : ct([0, 0, 0], on) > ct([255, 255, 255], on) ? "black" : "white"; };
    // The fill of the blocks. The active one has the colour of the page and has to stand out, so the others go the other way from the
    // sidebar: with a page lighter than the sidebar they are darker than it, in dark themes too. 9 % of the text colour does that in light
    // themes; in dark ones it is a share of black, unless the sidebar is almost black itself.
    const up = []; for (let p = P; p; p = p.parentElement) up.unshift(col(getComputedStyle(p).backgroundColor));
    const side = up.reduce((b, c) => over(c, b), [255, 255, 255]), txt = val("--text-normal") || [0, 0, 0, 1], page = over(val("--background-primary") || [0, 0, 0, 0], side);
    const told = (t, k) => { const f = over([t[0], t[1], t[2], t[3] * k / 100], side); return Math.min(ct(f, side), ct(f, page) / 1.05); };
    const pick = (t, shares) => shares.find(k => told(t, k) >= 1.1) || shares.sort((a, b) => told(t, b) - told(t, a))[0];
    const deep = lum(txt) > lum(side) && lum(page) >= lum(side) ? pick([0, 0, 0, 1], [25, 30, 35, 40, 45, 50, 55, 60]) : 0, dark = deep && told([0, 0, 0, 1], deep) >= 1.09;
    const share = dark ? deep : pick(txt, [9, 10, 8, 11, 7, 12, 13, 14, 15, 16, 17, 18]);
    const T = ["--background-primary", "--text-normal", "--text-on-accent"], css = "#rpane-cmt { --cmt-ink: " + share + "%; --cmt-ink-hover: " + (share + (dark ? 12 : 4)) + "%; --cmt-tone: " + (dark ? "black" : "var(--text-normal)") + " } " + (ag ? ".cmt-mark, .cmt-block, #rpane-cmt { --cmt-agent: " + name(ag[0]) + "; --cmt-ink-agent: " + ink(ag[1], T) + "; --cmt-ink-you: " + ink(acc, ["--text-on-accent", ...T]) + "; --cmt-ink-other: " + ink(solid(OTHER), T) + " }" : "");
    e.remove();
    try { if (!sheet) { sheet = new CSSStyleSheet(); document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet]; } if (sheet._css !== css) { sheet.replaceSync(css); sheet._css = css; } } catch (_) {}     // the colours of comments.css stay
  }
  function toned() {          // before the first paint; from then on after each change of the theme
    if (toneObs) return;
    toneObs = new MutationObserver(() => { if (!toneAt) toneAt = requestAnimationFrame(tones); });
    toneObs.observe(document.head, { childList: true, subtree: true, characterData: true, attributes: true });
    for (const e of [document.documentElement, document.body]) toneObs.observe(e, { attributes: true, attributeFilter: ["class", "style"] });
    tones();
  }
  // called by main.js when the tab is shown or the active note changed
  function render(n) {
    if (!on) return;
    shown = true; toned(); tab();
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
    if (on) { if (booted) { idle(() => names()); agentRuns(); } }
    else {
      clearTimeout(allT); for (const t of later.values()) clearTimeout(t); later.clear();
      for (const [n, q] of asked) asked.set(n, q + 1);      // an answer on its way is not shown
      if (menuEl && /^comment:/.test(menuEl.dataset.mt || "")) closeMenu();
      // a text that is not sent yet stays in its field (boxes)
      notes = new Set(); V.clear(); bad.clear(); draft = null; open = null; act = null; fail = null; shown = false; showRes = false; flt = "all"; sig = ""; CALLS.clear(); LIVE.clear(); PICK.clear(); TO.clear(); EDITS.clear(); EOPEN.clear(); unpeek(); unsuggest(); watch(null, null);
      for (const g of groups()) if (g.view && curOf(g)) paintView(g, curOf(g), false);
      for (const g of groups()) if (g.preview) pvQuiet(g.preview, () => { for (const e of g.preview.querySelectorAll(":scope > .cmt-block")) blockMark(e, []); });   // also the page kept while the editor is shown
      pane().replaceChildren();
      if (toneObs) { toneObs.disconnect(); toneObs = null; }
      if (rTab === "cmt") setRTab("bl", false);
    }
    tab(); census();
  }
  if (ip && ip.plugins) { ip.plugins[plugin.id] = plugin; if (ip.config) ip.config[plugin.id] = false; }

  /* ---------- commands ---------- */
  const can = () => on && mdActive() && !fg().graphOn;
  const canSel = () => can() && (isReading(fg()) ? !!readPassage(fg()) : edEditable() && !!selection(cur()));
  const addSelection = p => { const n = cur(); if (n) start(n, false, p || readPassage(fg())); };
  // from a menu: for the note of the menu, also when another pane has the focus
  const addNote = m => { const n = m || cur(), g = m && m !== cur() && viewOfNote(m); if (g) focusGroup(g); if (n) start(n, true); };
  async function show() {
    if (!on) return;
    const n = rNote(), g = n && viewOfNote(n), cm = g && !isReading(g) && Ed.cm(g);
    let id = null;
    if (cm) { const p = cm.state.selection.main.head; for (const [k, [a, b]] of ranges(cm)) if (k !== DRAFT && p >= a && p <= b) id = k; }
    if (id) { act = id; const t = thread(n, id); showRes = !!(t && t.resolved); if (t && !fits(t)) flt = "all"; }
    await showPane();
    if (n) repaintMarks(n);
    sync();
    const c = (id && cardOf(id)) || cards()[0] || $("cmt-tab-open"); if (c) { c.focus({ preventScroll: true }); c.scrollIntoView({ block: "nearest" }); }
  }
  const any = () => notes.size > 0;

  /* How the flat blocks are painted: [cmtfl:<fill of a block|sidebar>,<active block|other blocks>,<lines drawn in the list>,<px between blocks>,<1: the active block and the others lie on
     different sides of the sidebar, so it is the one that stands out>]
     (contrast as in WCAG, the weakest of all blocks; 0 = there is no such pair). A line = a border, outline or shadow of anything but the
     focused element and the Markdown of a message. */
  /*#census-fn*/
  function tokCards(P) {
    const L = P.querySelector(".cmt-list"), up = []; for (let e = L; e; e = e.parentElement) up.unshift(col(getComputedStyle(e).backgroundColor));
    const side = up.reduce((b, c) => over(c, b), [255, 255, 255]), all = [...P.querySelectorAll(".cmt-card")], fill = c => over(col(getComputedStyle(c).backgroundColor), side);
    const act1 = all.find(c => c.classList.contains("is-active")), rest = all.filter(c => c !== act1);
    let f1 = 99, f2 = 99, gap = 999, lines = 0, opp = act1 && rest.length ? 1 : 0; const sl = lum(side);
    for (const c of rest) { f1 = Math.min(f1, ct(fill(c), side)); if (act1) { f2 = Math.min(f2, ct(fill(act1), fill(c))); if ((lum(fill(act1)) - sl) * (lum(fill(c)) - sl) > 0) opp = 0; } }
    for (let i = 1; i < all.length; i++) gap = Math.min(gap, all[i].getBoundingClientRect().top - all[i - 1].getBoundingClientRect().bottom);
    for (const e of L ? [L, ...L.querySelectorAll("*")] : []) {
      if (e === document.activeElement || e.closest(".cmt-text")) continue;
      const s = getComputedStyle(e);
      if (["Top", "Right", "Bottom", "Left"].some(k => parseFloat(s["border" + k + "Width"]) > 0 && s["border" + k + "Style"] !== "none" && col(s["border" + k + "Color"])[3] > 0) || (s.outlineStyle !== "none" && parseFloat(s.outlineWidth) > 0) || (s.boxShadow && s.boxShadow !== "none")) lines++;
    }
    // [cmtav:<weakest letter on its avatar>,<distance of the colours of You and Agent, OKLab x 100>]
    let ink = 99, far = 0; const avs = k => [...P.querySelectorAll(".cmt-av" + k)], face = a => over(col(getComputedStyle(a).backgroundColor), side);
    for (const a of avs("")) ink = Math.min(ink, ct(over(col(getComputedStyle(a).color), face(a)), face(a)));
    const ay = avs(".is-you")[0], aa = avs(".is-agent")[0]; if (ay && aa) far = Math.round(apart(face(ay), face(aa)) * 100);
    const f = (x, no) => x === no ? 0 : Math.round(x * 100) / 100;
    return " [cmtfl:" + [f(f1, 99), f(f2, 99), lines, f(gap, 999), opp].join(",") + "] [cmtav:" + f(ink, 99) + "," + far + "]";
  }
  /*#census-fn*/
  function tok() {
    // off: counted on the page, not from what this file knows
    if (!on) return booted ? " [cmtoff:marks=" + document.querySelectorAll(".cmt-mark, .cmt-block, .cmt-card").length + "|tab=" + ($("rtab-cmt").hidden ? 0 : 1) + "]" : "";
    if (!shown && !notes.size) return "";
    const q = s => String(s == null ? "" : s).replace(/[[\]|,\n]/g, "").slice(0, 120), xy = e => { const b = e.getBoundingClientRect(); return Math.round(b.left + b.width / 2) + "," + Math.round(b.top + b.height / 2); };
    const P = pane(), seen = rightOpen && !P.hidden, g = fg(), cm = g && !isReading(g) && Ed.cm(g), n = rNote();
    const hl = cm ? [...ranges(cm)].map(([k, [a, b]]) => k + "=" + a + "-" + b) : g && g.preview ? [...g.preview.children].map((e, i) => e.dataset.cmt ? i + "=" + e.dataset.cmt : "").filter(Boolean) : [];
    let t = " [cmt:notes=" + notes.size + "|open=" + (seen ? 1 : 0) + "|n=" + (n && V.get(n) ? V.get(n).threads.length : "-") + "|act=" + (act || "-") + "|draft=" + (draft ? (draft.whole ? "note" : "sel") : "-") + "|busy=" + (busy ? 1 : 0) + "|tab=" + (showRes ? "resolved" : "open") + "|flt=" + flt + "|err=" + q(fail && fail.text) + "|hl=" + hl.join(";") + "]";
    const mk = cm ? cm.contentDOM.querySelector(".cmt-mark, .cmt-block") : g && g.preview && g.preview.querySelector(".cmt-block"); if (mk) t += " [cmthl:" + xy(mk) + "," + q(mk.dataset.cmt) + "]";
    if (!seen) return t;
    cards().slice(0, 20).forEach((c, i) => { const th = thread(n, c.dataset.id); if (th) t += " [cmtth=" + i + ":" + (b => Math.round(b.left + b.width / 2) + "," + Math.round(b.top + 4))(c.getBoundingClientRect()) + "," + th.id + "," + (th.state || th.kind) + "," + (th.resolved ? 1 : 0) + "," + th.messages.length + "]"; });
    t += tokCards(P); const L0 = list();
    if (L0 && sc0) t += " [cmtal:" + [...L0.querySelectorAll(".cmt-card[data-id]")].map(c => { const w = c._at.id ? passageTop(g, c._at, sc0, L0.getBoundingClientRect().top) : null; return w == null ? "" : c.dataset.id + "=" + Math.round(c.getBoundingClientRect().top - L0.getBoundingClientRect().top + sc0.scrollTop - w); }).filter(Boolean).join(";") + "]";
    if (sug) t += " [cmtsg:" + sug.items.length + "," + q(sug.items[sug.i]) + "]";
    if (pk) t += " [cmtpk:" + q(pk.firstChild.textContent) + "]";
    const lk = P.querySelector("a.wiki"); if (lk) t += " [cmtlk:" + xy(lk) + "]";
    // the agent: what a field would do, a run, an edit made for a message
    const u = s => q(s).replace(/\s+/g, "_"), vis = e => !!e && e.getClientRects().length > 0;
    for (const x of P.querySelectorAll("textarea")) { const L = x._line; if (!L || L.hidden || !L.isConnected) continue;
      const b = L.querySelector("[data-do=ask]"), m = L.querySelector("[data-do=model]"), no = L.querySelector(".cmt-note");
      t += " [cmtai=" + x.dataset.k + ":" + (vis(L.querySelector(".cmt-will")) ? 1 : 0) + "," + (vis(b) ? (b.disabled ? 0 : 1) : "-") + "," + u(m && m.textContent) + "," + u(no && no.textContent) + "]"; }
    for (const c of cards()) { const r = c.querySelector(".cmt-run"), k = CALLS.get(c.dataset.id), l = LIVE.get(c.dataset.id) || {};
      if (r && k) t += " [cmtrun=" + k.thread + ":" + r.dataset.state + "," + k.asked + "," + u(k.model) + "," + u(l.card ? "?" + l.card.tool : l.tool) + "," + u(r.querySelector("span:not(.cmt-ic)").textContent) + "]";
      for (const e of c.querySelectorAll(".cmt-edit")) t += " [cmted=" + c.dataset.id + ":" + e.dataset.seq + "," + e.dataset.state + "," + [...e.querySelectorAll(".cmt-diff > div")].map(x => x.className.slice(3) + "_" + u(x.textContent)).join(";") + "]"; }
    for (const b of [...P.querySelectorAll("[data-do], textarea")].slice(0, 60)) { const m = b.closest("[data-mid]"), c = b.closest("[data-id]"); t += " [cmtb=" + (m ? m.dataset.mid : c ? c.dataset.id : "-") + "/" + (b.dataset.do || "text") + ":" + xy(b) + "]"; }
    return t;
  }
  /*#census*/if (typeof CENSUS !== "undefined") CENSUS.push(() => tok());/*#/census*/

  return Object.freeze({ boot, opened, saved, preview, moved, vaultChanged, render, addSelection, addNote, readPassage, word, show, can, canSel, any, on: () => on, agentChanged: () => { if (on) paint(); }, active: n => on && act && thread(n, act) ? act : null });
})();
