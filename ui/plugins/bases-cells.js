// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* Bases cell editing (goal bases-p4, SPEC §5 P4): BASES-UI-20, 43, 59, BASES-SEM-15..17, 33..39, §3 D-4.
   Clean room: written from the SPEC and our own Properties model; no stock code.

   The table (bases-table.js, o.edit) hands every click / double click / right click / key / hover on a body
   cell to this controller. The ONE write rule is the Properties model's (ui/props-model.js, D-4): a commit
   changes the bytes of the edited entry and nothing else.
     open    start = the note's text (the open editor's buffer, else read_note) — read-only cells (invalid
             frontmatter, an entry the model cannot rewrite, computed file.* / formula.* columns) open nothing
             and carry the reason as their tooltip (SEM-37)
     commit  PropsModel.input(type, raw) (bad number / date / datetime / tag -> inline error, nothing written,
             SEM-34..36) -> now = the text again -> PropsModel.commit(start, now, ...): the entry changed since
             start -> the conflict prompt (keep mine / take theirs, SEM-17); an empty change = 0 bytes (SEM-39)
     write   the note open in an editor: ONE CM6 change in its buffer (the editor shows the cell at once, its
             save merges, its undo works); else bases_cell(name, expect = now, content): the backend writes only
             over exactly those bytes (a write landing in between -> "conflict" -> re-read, rebase / prompt)
     undo    Ctrl+Z in a selected cell (or in its editor with nothing typed) writes the edited span back,
             only while it still holds what the cell wrote
   The file-name cell (UI-59): a click selects it; double click / Enter opens the name editor with the whole
   name selected; the rename (the app's own rename path) happens only on a commit of a changed, valid name.
   Right click (UI-20): a property cell is selected, no menu; the file-name link opens the file menu.
   This file defines window.__osBasesCells and runs nothing else at load. */
(function () {
  "use strict";
  const isMd = p => /\.md$/i.test(String(p || ""));
  const el = (tag, cls, txt) => { const e = document.createElement(tag); if (cls) e.className = cls; if (txt != null) e.textContent = txt; return e; };
  const nameOf = p => String(p).replace(/\.md$/i, "");
  // PropsModel.input error ids -> the inline message
  const ERR = {
    number: ["bases-cell-err-number", "Not a number"],
    date: ["bases-cell-err-date", "Not a date (YYYY-MM-DD)"],
    datetime: ["bases-cell-err-datetime", "Not a date or date and time (YYYY-MM-DD or YYYY-MM-DDTHH:MM)"],
    year: ["bases-cell-err-year", "Years before 1000 are not written"],
    "tag-space": ["bases-cell-err-tag-space", "A tag cannot contain spaces"],
    name: ["bases-cell-err-name", "Not a valid file name"],
    write: ["bases-cell-err-write", "This value cannot be written here; the note was not changed"],
  };
  const BAD_NAME = /[\\/:*?"<>|\u0000-\u001f]/;

  /* the frontmatter key a column edits; null = a computed column (file.*, formula.*, this.*): read-only */
  function keyOf(col) {
    const c = String(col || "");
    if (c.startsWith("note.")) return c.slice(5) || null;
    if (/^(file|formula|this)\./.test(c)) return null;
    return c || null;
  }

  function create(deps) {
    deps = deps || {};
    const inv = deps.inv;
    const tx = deps.tx || ((id, en, args) => { if (args) for (const k of Object.keys(args)) en = en.split("{ $" + k + " }").join(String(args[k])); return en; });
    const PM = () => window.PropsModel;
    const P = () => (deps.props ? deps.props() : window.Props);
    const types = () => { const p = P(); return (p && p.types) || {}; };
    const changed = () => { if (typeof deps.changed === "function") try { deps.changed(); } catch (_) {} };
    const touched = () => { if (typeof deps.touched === "function") try { deps.touched(); } catch (_) {} };
    const notice = m => { if (typeof deps.notice === "function") deps.notice(m); else console.log(m); };
    const errMsg = id => { const e = ERR[id] || ERR.write; return tx(e[0], e[1]); };
    const st = { writes: 0, zero: 0, conflicts: 0, undos: 0, renames: 0, err: "-", ro: "-", last: "-" };
    let ed = null;            // the open editor {view, path, ci, col, key, type, start, w, host, busy, pending}
    let seq = 0;              // the newest open request (an older one that resolves late opens nothing)
    let conflictEl = null;
    const undos = [];         // [{view, path, from, before, after}] newest last
    const hoverCache = new Map();   // path -> {t, text} (tooltips only; a commit always reads fresh)

    /* the note's text: an editor's buffer when the note is open (its unsaved typing is part of it), else the disk */
    async function textOf(path) {
      const cms = typeof deps.cms === "function" ? deps.cms(path) || [] : [];
      if (cms.length) return { text: cms[0].state.doc.toString(), cms };
      const t = await inv("read_note", { name: nameOf(path) });
      return { text: t == null ? "" : String(t), cms: [] };
    }
    /* what the cell (path, column key) is: {text, cms, row, type, key, ro} — ro = the tooltip of a read-only cell */
    function inspect(text, key, m) {
      const M = PM(), p = M.parse(text);
      if (p && p.invalid) return { ro: tx("bases-cell-ro", "Read-only: { $text }", { text: p.invalid }) };
      const rs = M.rows(text, types()), list = (rs && rs.rows) || [];
      const lc = key.toLowerCase();
      const row = list.find(r => r.key === key) || list.find(r => r.key.toLowerCase() === lc) || null;
      if (row && !row.ok) return { row, ro: tx("bases-cell-ro", "Read-only: { $text }", { text: row.why }) };
      let type = row ? row.type : types()[lc] || M.RESERVED[lc] || (m && m.t === "check" ? "checkbox" : m && m.t === "chips" ? "multitext" : "text");
      if (M.KNOWN.indexOf(type) < 0) return { row, ro: tx("bases-cell-ro", "Read-only: { $text }", { text: "unknown type " + type }) };
      return { row, type, key: row ? row.key : key };
    }
    function markRo(T, c, why) {
      const td = T.tdOf(c.path, c.ci) || c.td;
      if (td) { td.classList.add("is-readonly"); td.title = why; }
      st.ro = why;
    }
    const focusTd = (T, path, ci) => { const td = T.tdOf(path, ci); if (td && typeof td.focus === "function") try { td.focus({ preventScroll: true }); } catch (_) { td.focus(); } };

    /* ---------------------------------------------------------------- the write (D-4, SEM-17) */
    async function write(view, path, key, type, start, value) {
      const M = PM();
      let base = start;
      for (let round = 0; round < 4; round++) {
        const { text: now, cms } = await textOf(path);
        const res = M.commit(base, now, key, type, value, types());
        if (!res) return "refused";
        if (res.conflict) {
          st.conflicts++;
          const pick = await askConflict();
          if (pick !== "mine") return "theirs";
          base = now;                       // keep mine: my value over what is there NOW
          continue;
        }
        const ch = res.change;
        if (ch.from === ch.to && !ch.insert) { st.zero++; return "zero"; }
        const out = await put(view, path, now, cms, ch);
        if (out === "retry") continue;   // a write landed between the read and ours: re-read (rebase or prompt)
        return out;
      }
      return "refused";
    }
    /* one change over the text `now`: ONE CM6 change in the open editors (their undo works), else bases_cell with
       expect = now (the backend writes only over exactly those bytes) -> "ok" | "retry" (conflict) | "refused" */
    async function put(view, path, now, cms, ch) {
      if (cms.length) {
        const seen = new Set();
        for (const cm of cms) {
          if (seen.has(cm.state.doc)) continue;
          seen.add(cm.state.doc);
          if (cm.state.doc.toString() === now) cm.dispatch({ changes: ch, userEvent: "input.props" });
        }
      } else {
        try { await inv("bases_cell", { name: nameOf(path), expect: now, content: PM().apply(now, ch) }); }
        catch (e) {
          if (/conflict/i.test(String(e && e.message || e))) return "retry";
          console.error("[bases] cell write:", e);
          return "refused";
        }
      }
      undos.push({ view, path, from: ch.from, before: now.slice(ch.from, ch.to), after: ch.insert });
      if (undos.length > 100) undos.shift();
      st.writes++;
      hoverCache.delete(path);
      touched();
      return "ok";
    }

    /* goal bases-p5a Kanban card drop (BASES-SEM-27): the groupBy key of the note set to the column value, or
       REMOVED for the None column (value null) — a single-entry write through the same path as a cell commit:
       read-before-write (the open editor's buffer first), invalid frontmatter / an entry the model cannot rewrite
       = read-only (nothing written, the reason as a notice), the value it already holds = 0 bytes, BOM / CRLF kept
       by the model, Ctrl+Z (undoLast) takes it back. -> "ok" | "zero" | "ro" | "refused" */
    async function drop(view, path, key, value) {
      const M = PM();
      if (!isMd(path) || !key) { st.last = "refused"; return "refused"; }
      for (let round = 0; round < 4; round++) {
        let got;
        try { got = await textOf(path); } catch (x) { console.error("[bases] drop read:", x); return "refused"; }
        const i = inspect(got.text, key, null);
        if (i.ro) { st.ro = i.ro; st.last = "ro"; notice(i.ro); return "ro"; }
        let ch;
        if (value === null || value === undefined) {
          if (!i.row) { st.zero++; st.last = "zero"; return "zero"; }
          ch = M.remove(got.text, i.key);
        } else {
          const kt = types()[String(key).toLowerCase()];
          const type = i.row && M.fits(i.type, value) ? i.type : kt && M.fits(kt, value) ? kt : M.infer(value);
          // the `""` column (SEM-25: not None) is written `key: ""` — the model writes an empty text as a bare `key:` (null)
          const blank = value === "", SENT = "osKanbanBlank0";
          const res = M.commit(got.text, got.text, i.key, blank ? "text" : type, blank ? SENT : value, types());
          ch = res && !res.conflict ? res.change : null;
          if (ch && blank) ch = ch.insert.indexOf(SENT) >= 0 ? { from: ch.from, to: ch.to, insert: ch.insert.replace(SENT, '""') } : null;
        }
        if (!ch) { st.last = "refused"; notice(errMsg("write")); return "refused"; }
        if ((ch.from === ch.to && !ch.insert) || M.apply(got.text, ch) === got.text) { st.zero++; st.last = "zero"; return "zero"; }
        const out = await put(view, path, got.text, got.cms, ch);
        if (out === "retry") continue;
        st.last = out === "ok" ? "drop" : out;
        changed();
        return out;
      }
      return "refused";
    }

    /* Ctrl+Z: the newest cell write of this table goes back, only while its span still holds what it wrote */
    async function undoLast(view) {
      let i = undos.length - 1;
      while (i >= 0 && undos[i].view !== view) i--;
      if (i < 0) return false;
      const u = undos.splice(i, 1)[0];
      for (let round = 0; round < 3; round++) {
        const { text, cms } = await textOf(u.path);
        if (text.slice(u.from, u.from + u.after.length) !== u.after) {
          notice(tx("bases-cell-undo-changed", "The note changed after that edit; nothing was undone"));
          return false;
        }
        const ch = { from: u.from, to: u.from + u.after.length, insert: u.before };
        if (cms.length) {
          const seen = new Set();
          for (const cm of cms) { if (seen.has(cm.state.doc)) continue; seen.add(cm.state.doc); if (cm.state.doc.toString() === text) cm.dispatch({ changes: ch, userEvent: "input.props" }); }
        } else {
          try { await inv("bases_cell", { name: nameOf(u.path), expect: text, content: PM().apply(text, ch) }); }
          catch (e) { if (/conflict/i.test(String(e && e.message || e))) continue; console.error("[bases] cell undo:", e); return false; }
        }
        st.undos++; st.last = "undo";
        hoverCache.delete(u.path);
        touched(); changed();
        return true;
      }
      return false;
    }

    /* ---------------------------------------------------------------- the conflict prompt (SEM-17) */
    function closeConflict() { if (conflictEl) { const c = conflictEl; conflictEl = null; c.remove(); changed(); } }
    function askConflict() {
      return new Promise(res => {
        if (conflictEl && conflictEl._done) conflictEl._done("theirs");
        const wrap = el("div", "modal-container bases-cell-conflict mod-dim");
        const bg = el("div", "modal-bg");
        const m = el("div", "modal");
        m.appendChild(el("div", "modal-title", tx("bases-cell-conflict-title", "The note changed")));
        m.appendChild(el("div", "modal-content", tx("bases-cell-conflict", "This note changed on disk while you were editing the cell.")));
        const bc = el("div", "modal-button-container");
        const mine = el("button", "mod-cta", tx("bases-cell-keep-mine", "Keep mine"));
        const theirs = el("button", "mod-theirs", tx("bases-cell-take-theirs", "Take theirs"));
        bc.append(mine, theirs);
        m.appendChild(bc);
        wrap.append(bg, m);
        let over = false;
        const done = v => { if (over) return; over = true; if (conflictEl === wrap) closeConflict(); else wrap.remove(); res(v); };
        wrap._done = done;
        mine.addEventListener("click", e => { e.stopPropagation(); done("mine"); });
        theirs.addEventListener("click", e => { e.stopPropagation(); done("theirs"); });
        bg.addEventListener("click", () => done("theirs"));
        wrap.addEventListener("mousedown", e => e.stopPropagation());
        wrap.addEventListener("keydown", e => {   // the prompt owns the keyboard; Escape = take theirs (nothing written)
          e.stopPropagation();
          if (e.key === "Escape") { e.preventDefault(); done("theirs"); }
        });
        conflictEl = wrap;
        document.body.appendChild(wrap);
        try { theirs.focus(); } catch (_) {}    // the default is the choice that writes nothing
        changed();
      });
    }

    /* ---------------------------------------------------------------- the editor */
    function close(e, refocus) {
      if (ed !== e) return;
      ed = null;                                // first: the blur of the removed input is ignored
      const T = e.view.table;
      T.release();
      const p = P(); if (p && p.closeSuggest) p.closeSuggest();
      e.host.remove();
      T.select(e.path, e.ci);
      T.repaint(e.path);
      if (refocus) focusTd(T, e.path, e.ci);
      changed();
    }
    function cancel(e) { if (ed !== e || e.busy) return; st.zero++; st.last = "cancel"; close(e, true); }

    function commit(e, raw, via) {
      if (ed !== e || e.busy) return e.pending;
      if (via === "blur" && e.view.table.moving()) return null;   // a re-bind moved the editor: not a leave
      e.busy = true;
      e.pending = (async () => {
        try {
          if (e.type === "file") return await commitName(e, raw, via);
          const r = PM().input(e.type, raw);
          if (r.err) {
            st.err = r.err;
            if (via === "enter") { e.w.setError(errMsg(r.err)); changed(); return; }   // the editor stays open on the typed text
            close(e, via === "tab");            // blur / Tab with a bad value: nothing written (SEM-34..36)
            notice(errMsg(r.err));
            return;
          }
          st.err = "-";
          const out = await write(e.view, e.path, e.key, e.type, e.start, r.v);
          st.last = out;
          if (out === "refused") notice(errMsg("write"));
          close(e, via !== "blur");
        } catch (x) {
          console.error("[bases] cell commit:", x);
          close(e, false);
        } finally { e.busy = false; e.pending = null; }
      })();
      return e.pending;
    }
    async function commitName(e, raw, via) {
      const nn = String(raw).trim();
      if (!nn || nn === e.stem) { st.zero++; st.last = "zero"; close(e, via !== "blur"); return; }
      if (BAD_NAME.test(nn) || nn.startsWith(".")) {
        st.err = "name";
        if (via === "enter") { e.w.setError(errMsg("name")); changed(); return; }
        close(e, via === "tab"); notice(errMsg("name")); return;
      }
      close(e, false);
      st.renames++; st.last = "rename";
      if (typeof deps.rename === "function") await deps.rename(e.dir + e.stem, e.dir + nn);
      touched();
    }
    /* leave the open editor as a click elsewhere does (commit what it holds) */
    async function leave() {
      const e = ed;
      if (!e) return;
      if (e.pending) await e.pending;
      if (ed === e) await commit(e, e.w.value(), "blur");
    }

    function mount(view, c, type, value, extra) {
      const T = view.table, p = P();
      if (!p || typeof p.cellEditor !== "function") return null;
      const td = T.tdOf(c.path, c.ci) || c.td;
      if (!td) return null;
      const host = el("div", "bases-table-cell bases-cell-editing");
      const e = Object.assign({ view, path: c.path, ci: c.ci, col: c.col, type, host, busy: false, pending: null }, extra);
      e.w = p.cellEditor(type, host, value, {
        key: e.key || "",
        placeholder: tx("bases-cell-empty", "Empty"),
        commit: (raw, via) => commit(e, raw, via),
        cancel: () => cancel(e),
        undo: type === "file" ? null : () => { cancel(e); undoLast(view); },
      });
      ed = e;
      td.textContent = "";
      td.classList.add("is-editing");
      td.appendChild(host);
      T.hold(c.path, c.ci, host);
      T.select(c.path, c.ci);
      e.w.focus();
      st.last = "open";
      changed();
      return e;
    }

    async function openCell(view, c) {
      const T = view.table, key = keyOf(c.col);
      T.select(c.path, c.ci);
      if (!key) { focusTd(T, c.path, c.ci); return; }    // computed column: selected, nothing to edit
      const my = ++seq;
      let got;
      try { got = await textOf(c.path); } catch (x) { console.error("[bases] cell read:", x); return; }
      if (my !== seq || ed) return;
      const i = inspect(got.text, key, c.m);
      if (i.ro) { markRo(T, c, i.ro); focusTd(T, c.path, c.ci); changed(); return; }
      if (i.type === "checkbox") {                     // UI-43: one click toggles
        const out = await write(view, c.path, i.key, "checkbox", got.text, !(i.row && i.row.value === true));
        st.last = out;
        if (out === "refused") notice(errMsg("write"));
        focusTd(T, c.path, c.ci); changed();
        return;
      }
      mount(view, c, i.type, i.row ? i.row.value : null, { key: i.key, start: got.text });
    }
    function openName(view, c) {                       // UI-59
      const file = String(c.path).split("/").pop(), stem = file.replace(/\.md$/i, "");
      mount(view, c, "file", stem, { stem, dir: String(c.path).slice(0, c.path.length - file.length) });
    }
    async function hover(view, c) {
      const key = keyOf(c.col);
      if (!key || !c.td || c.td._probed || c.td.classList.contains("is-editing")) return;
      c.td._probed = true;
      let h = hoverCache.get(c.path);
      if (!h || Date.now() - h.t > 1500) {
        try { h = { t: Date.now(), text: (await textOf(c.path)).text }; } catch (_) { return; }
        hoverCache.set(c.path, h);
        if (hoverCache.size > 200) hoverCache.delete(hoverCache.keys().next().value);
      }
      const i = inspect(h.text, key, c.m);
      if (i.ro && c.td.isConnected !== false) { c.td.classList.add("is-readonly"); c.td.title = i.ro; }
    }

    /* the table's o.edit hook: everything before the first await runs inside the DOM event (preventDefault works) */
    async function handle(view, c) {
      const T = view.table, ev = c.ev || {};
      if (!isMd(c.path)) return;                       // non-md rows carry file.* only (SEM-18)
      if (ed && ed.host.contains(ev.target)) return;   // inside the open editor: its own handlers
      if (c.kind === "hover") return hover(view, c);
      if (c.kind === "context") {
        ev.preventDefault(); if (ev.stopPropagation) ev.stopPropagation();
        if (c.link && c.col === "file.name") { if (typeof deps.fileMenu === "function") deps.fileMenu(ev, c.path); return; }
        await leave();
        T.select(c.path, c.ci); focusTd(T, c.path, c.ci); changed();   // UI-20: selects, no menu
        return;
      }
      if (c.kind === "key") {
        const z = (ev.ctrlKey || ev.metaKey) && !ev.shiftKey && !ev.altKey && (ev.key === "z" || ev.key === "Z");
        if (z) { ev.preventDefault(); if (ev.stopPropagation) ev.stopPropagation(); await undoLast(view); return; }
        if (ev.key === "Enter") {
          ev.preventDefault(); if (ev.stopPropagation) ev.stopPropagation();
          if (c.col === "file.name") return openName(view, c);
          return openCell(view, c);
        }
        if (ev.key === "Escape") { T.select(null); changed(); }
        return;
      }
      if (c.link) return;                              // the file-name link opens the note (bases-table)
      if (c.kind === "click" && ev.target && ev.target.tagName === "INPUT") ev.preventDefault();   // a checkbox shows its new state after the write
      await leave();
      if (c.col === "file.name") {                     // UI-59: a click only selects; double click opens the name editor
        if (c.kind === "dbl") return openName(view, c);
        T.select(c.path, c.ci); focusTd(T, c.path, c.ci); changed();
        return;
      }
      if (c.kind === "click") return openCell(view, c);
    }

    return {
      hook: view => c => { handle(view, c).catch(x => console.error("[bases] cell:", x)); },
      moved: () => { if (ed && ed.w) try { ed.w.input.focus(); } catch (_) {} },
      editing: () => (ed ? { path: ed.path, ci: ed.ci, col: ed.col, type: ed.type, err: ed.w.error() } : null),
      conflictOpen: () => !!conflictEl,
      answer: v => { if (conflictEl && conflictEl._done) conflictEl._done(v); },
      undo: view => undoLast(view),
      drop: (view, path, key, value) => drop(view, path, key, value),
      stats: () => Object.assign({}, st),
      closeAll(view) { if (ed && (!view || ed.view === view)) { const e = ed; e.busy = false; ed = null; try { e.view.table.release(); e.host.remove(); } catch (_) {} } if (conflictEl && conflictEl._done) conflictEl._done("theirs"); },
      keyOf, inspect,
    };
  }

  Object.defineProperty(window, "__osBasesCells", { configurable: true, enumerable: false, writable: false, value: { create, keyOf } });
})();
