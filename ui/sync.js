// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* Sync M6c — the sync window (ui/sync.html): the sync settings pane
   (docs/sync/spec.md §7). File history is NOT here: it is the File recovery
   core plugin's modal in the main window. Runs ONLY in the "sync" webview;
   every sync_* command refuses any other webview
   (src-tauri/src/syncui.rs gate), so nothing here is reachable from plugins.
   Backup words: shown after the native question (sync_reveal), no copy
   button, not selectable, copy/cut/drag refused, hidden after 60 s and
   dropped from the DOM; the quiz checks 3 random positions in the backend. */
(function () {
  "use strict";
  const T = window.__TAURI__;
  const inv = (c, a) => T.core.invoke(c, a || {});
  const $ = id => document.getElementById(id);
  const REVEAL_S = 60;

  const err = (id, e) => { $(id).textContent = e ? String(e && e.message || e) : ""; };
  const el = (tag, cls, text) => { const n = document.createElement(tag); if (cls) n.className = cls; if (text != null) n.textContent = text; return n; };

  /* ---- sync pane ---- */
  const MODE_TEXT = { "auto-merge": "Automatically merge", "conflict-file": "Create conflict file" };
  async function refresh() {
    err("s-err");
    let v;
    try { v = await inv("sync_status"); } catch (e) { return err("s-err", e); }
    $("sync-off").hidden = v.configured;
    $("sync-on").hidden = !v.configured;
    if (!v.configured) return;
    const s = v.status, dl = $("s-status");
    dl.innerHTML = "";
    const rows = [
      ["Server", s.url],
      ["Connection", s.server_ok ? "connected" : "offline — " + (s.server_error || "unreachable")],
      ["This device", s.device_name + (s.device_id ? " (" + s.device_id.slice(0, 8) + ")" : "")],
      ["Devices", s.active_devices == null ? "—" : String(s.active_devices)],
      ["Key epoch", s.vk_epoch == null ? "—" : String(s.vk_epoch)],
      ["Files synced", String(s.files)],
      ["Last commit", s.head ? s.head.slice(0, 12) : "none yet"],
    ];
    for (const [k, val] of rows) { dl.appendChild(el("dt", null, k)); dl.appendChild(el("dd", null, val)); }
    $("s-mode").value = s.conflict_mode;
  }
  function joinMode() { return document.querySelector("input[name=s-join]:checked").value; }
  for (const r of document.querySelectorAll("input[name=s-join]")) r.onchange = () => {
    $("s-secret-l").firstChild.textContent = joinMode() === "create" ? "Enrollment token " : "Backup words (12) ";
  };
  $("s-setup").onclick = async () => {
    err("s-err");
    const b = $("s-setup"); b.disabled = true;
    try {
      const r = await inv("sync_setup", { url: $("s-url").value, device: $("s-device").value, join: joinMode(), secret: $("s-secret").value, caFile: $("s-ca").value || null });
      $("s-secret").value = "";
      if (r.words) showWords(r.words);
      await refresh();
    } catch (e) { err("s-err", e); } finally { b.disabled = false; }
  };
  $("s-now").onclick = async () => {
    err("s-err");
    const b = $("s-now"); b.disabled = true; $("s-result").textContent = "syncing…";
    try {
      const r = await inv("sync_now");
      const parts = [r.pulled + " pulled", r.pushed + " pushed", r.written + " written", r.removed + " removed"];
      if (r.losers) parts.push(r.losers + " kept in File recovery");
      if (r.skipped) parts.push(r.skipped + " changed meanwhile (next pass)");
      if (r.replica_errors.length) parts.push("errors: " + r.replica_errors.join("; "));
      $("s-result").textContent = parts.join(", ");
      await refresh();
    } catch (e) { $("s-result").textContent = ""; err("s-err", e); } finally { b.disabled = false; }
  };
  $("s-mode").onchange = async () => {
    err("s-err");
    try { await inv("sync_set_mode", { mode: $("s-mode").value }); } catch (e) { err("s-err", e); refresh(); }
  };

  /* ---- backup words: no copy, auto-hide, quiz ---- */
  let hideTimer = null, quizPos = [];
  const box = $("words-box");
  for (const ev of ["copy", "cut", "dragstart", "contextmenu", "selectstart"]) box.addEventListener(ev, e => e.preventDefault());
  function hideWords() {
    clearInterval(hideTimer); hideTimer = null;
    $("words").innerHTML = "";          // the words leave the DOM, not just the screen
    $("words").hidden = true;
    $("words-left").parentNode.hidden = true;
  }
  function showWords(text) {
    const ws = String(text).split(/\s+/).filter(Boolean);
    text = null;
    const ol = $("words"); ol.innerHTML = ""; ol.hidden = false;
    for (const w of ws) ol.appendChild(el("li", null, w));
    box.hidden = false;
    $("words-left").parentNode.hidden = false;
    let left = REVEAL_S; $("words-left").textContent = String(left);
    clearInterval(hideTimer);
    hideTimer = setInterval(() => { left -= 1; $("words-left").textContent = String(left); if (left <= 0) hideWords(); }, 1000);
    // 3 distinct random positions of ws.length
    const pool = ws.map((_, i) => i + 1), r = new Uint32Array(3);
    crypto.getRandomValues(r);
    quizPos = [0, 1, 2].map(k => pool.splice(r[k] % pool.length, 1)[0]).sort((a, b) => a - b);
    const f = $("quiz-fields"); f.innerHTML = "";
    for (const p of quizPos) {
      const l = el("label", "row", "Word #" + p + " ");
      const i = el("input"); i.type = "text"; i.autocomplete = "off"; i.spellcheck = false; i.dataset.pos = String(p);
      l.appendChild(i); f.appendChild(l);
    }
    $("quiz-result").textContent = "";
  }
  $("words-hide").onclick = hideWords;
  $("s-reveal").onclick = async () => {
    err("s-err");
    try { showWords(await inv("sync_reveal")); } catch (e) { err("s-err", e); }
  };
  $("quiz-check").onclick = async () => {
    const picks = [...$("quiz-fields").querySelectorAll("input")].map(i => [Number(i.dataset.pos), i.value]);
    try {
      const ok = await inv("sync_quiz", { picks });
      $("quiz-result").textContent = ok ? "✓ correct — the words are written down right" : "✗ not matching — reveal them again and re-check";
    } catch (e) { $("quiz-result").textContent = String(e); }
  };

  /* ---- vault compromised -> move to a new vault (burn and move, no revocation) ---- */
  $("m-move").onclick = async () => {
    err("s-err");
    const b = $("m-move"); b.disabled = true; $("m-result").textContent = "asking…";
    try {
      const words = $("m-words").value.trim() || null;
      const r = await inv("sync_move", { token: $("m-token").value, words });
      $("m-token").value = ""; $("m-words").value = "";
      $("m-result").textContent = "moved: new vault " + r.moved.new_vault_id.slice(0, 8) + " (" + r.moved.files + " files); old vault " +
        r.moved.old_vault_id.slice(0, 8) + " destroyed (" + r.moved.destroyed.objects + " objects). Write down the NEW words." +
        (r.moved.destroyed.cleanup_error ? " WARNING: removing the old vault's local keys failed (" + r.moved.destroyed.cleanup_error +
          "); its keystore entries for vault " + r.moved.old_vault_id.slice(0, 8) + " are still on this device, delete them by hand." : "");
      showWords(r.words);
      await refresh();
    } catch (e) { $("m-result").textContent = ""; err("s-err", e); } finally { b.disabled = false; }
  };

  /* ---- census-gate (#30): the TEST probe of this window ----
     Only when the app was started with the census on (window.__OS_CENSUS,
     injected by sync_open): the page state goes into the native title as
     [token:value] pairs, the way the main window publishes it, so the GUI
     harness can read this window with xdotool. Counts, modes, rects and
     status text only — never a backup word, a token or a secret. */
  if (window.__OS_CENSUS === true) {
    const vis = n => !!n && !n.hidden && n.getClientRects().length > 0;
    const clean = s => String(s == null ? "" : s).replace(/[\[\]|\n\r]+/g, " ").trim().slice(0, 160);
    const rc = n => { const r = n.getBoundingClientRect(); return [r.x, r.y, r.width, r.height].map(Math.round).join(","); };
    function tokens() {
      const t = [], put = (k, v) => t.push("[" + k + ":" + v + "]");
      put("spane", "sync");   // one pane: file history is the File recovery modal (main window)
      put("sync", vis($("sync-on")) ? "on" : vis($("sync-off")) ? "off" : "?");
      if (vis($("sync-on"))) {
        put("smode", $("s-mode").value);
        const dd = [...$("s-status").querySelectorAll("dd")].map(d => clean(d.textContent));
        put("sstat", dd.join(";"));
      }
      const ws = $("words"), nw = vis(ws) ? ws.children.length : 0;
      put("swords", nw + (nw ? ":" + clean($("words-left").textContent) + "s" : ""));
      if (nw) put("swsel", getComputedStyle(ws).userSelect || getComputedStyle(ws).webkitUserSelect || "?");
      const qf = [...$("quiz-fields").querySelectorAll("input")];
      if (vis($("words-box"))) put("squiz", qf.map(i => i.dataset.pos).join(",") + "|" + clean($("quiz-result").textContent));
      put("sres", clean($("s-result").textContent));
      put("serr", clean($("s-err").textContent));
      const R = [];
      for (const id of ["s-url", "s-device", "s-secret", "s-ca", "s-setup", "s-now", "s-mode", "s-reveal", "words-hide", "quiz-check"])
        if (vis($(id))) R.push(id + "=" + rc($(id)));
      for (const r of document.querySelectorAll("input[name=s-join]")) if (vis(r)) R.push("join-" + r.value + "=" + rc(r));
      for (const i of qf) if (vis(i)) R.push("q" + i.dataset.pos + "=" + rc(i));
      if (nw) R.push("words=" + rc(ws));
      put("srect", R.join(";"));
      return t.join(" ");
    }
    let last = "", due = null;
    const publish = () => { due = null; const s = tokens(); if (s !== last) { last = s; inv("sync_census", { tokens: s }).catch(() => {}); } };
    const soon = () => { if (!due) due = setTimeout(publish, 40); };
    new MutationObserver(soon).observe(document.body, { subtree: true, childList: true, attributes: true, characterData: true });
    for (const ev of ["input", "change", "resize", "scroll"]) window.addEventListener(ev, soon, true);
    soon();
  }

  /* ---- boot ---- */
  refresh();
})();
