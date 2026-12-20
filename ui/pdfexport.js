// SPDX-License-Identifier: GPL-3.0-or-later
/* PDF export modal. The backend command `export_pdf` opens the native save
   dialog, renders the note and writes the PDF where the user chose. It
   resolves to null when that dialog was cancelled: the modal stays open.
   This file only collects the options and shows the result notice. */
(function () {
  "use strict";
  const T = window.__TAURI__;
  const $ = id => document.getElementById(id);
  const t = (id, args, fallback) => (window.I18N ? I18N.t(id, args) : fallback);
  let noteName = null, busy = false, lastFocus = null, noticeT = 0;

  function notice(msg) {
    if (window.say) { window.say(msg, "pdf-export"); return; }
    const b = $("notice");
    if (!b) return;
    b.textContent = msg;
    b.hidden = !msg;
    clearTimeout(noticeT);
    if (msg) noticeT = setTimeout(() => { b.hidden = true; }, 4000);
  }

  function setToggle(btn, on) {
    btn.classList.toggle("on", !!on);
    btn.setAttribute("aria-checked", on ? "true" : "false");
  }

  function syncScale() {
    const r = $("pdf-scale"), v = $("pdf-scale-v");
    if (!r || !v) return;
    const min = Number(r.min), max = Number(r.max), val = Number(r.value);
    const pct = max > min ? ((val - min) / (max - min)) * 100 : 50;
    r.style.setProperty("--pdf-scale", pct.toFixed(2) + "%");
    v.textContent = String(val);
  }

  function setBusy(on) {
    busy = on;
    const card = $("pdfcard");
    if (!card) return;
    card.classList.toggle("busy", on);
    for (const id of ["pdf-title", "pdf-size", "pdf-landscape", "pdf-margin", "pdf-scale", "pdf-cancel", "pdf-export", "pdfx"]) {
      const el = $(id);
      if (el) el.disabled = on;
    }
    $("pdf-export").textContent = on
      ? t("pdf-export-exporting", null, "Exporting...")
      : t("pdf-export-submit", null, "Export to PDF");
  }

  function openPdfExport(name) {
    if (!name) return;
    noteName = String(name);
    lastFocus = document.activeElement;
    const base = noteName.split("/").pop().replace(/\.md$/i, "");
    $("pdfdesc").textContent = t("pdf-export-desc", { name: base }, 'Export "' + base + '" to PDF with the following settings.');
    setToggle($("pdf-title"), true);
    setToggle($("pdf-landscape"), false);
    $("pdf-size").value = "A4";
    $("pdf-margin").value = "Normal";
    $("pdf-scale").value = "100";
    syncScale();
    setBusy(false);
    $("pdfbox").hidden = false;
    setTimeout(() => { const b = $("pdf-export"); if (b) b.focus(); }, 0);
  }

  function closePdfExport() {
    if (busy) return;
    const box = $("pdfbox");
    if (!box) return;
    box.hidden = true;
    noteName = null;
    if (lastFocus && lastFocus.focus) { try { lastFocus.focus(); } catch (_) {} }
    lastFocus = null;
  }

  async function runExport() {
    if (busy || !noteName) return;
    const opts = {
      include_title: $("pdf-title").classList.contains("on"),
      page_size: $("pdf-size").value,
      landscape: $("pdf-landscape").classList.contains("on"),
      margin: $("pdf-margin").value,
      scale: Number($("pdf-scale").value) || 100,
    };
    setBusy(true);
    try {
      const path = await T.core.invoke("export_pdf", { name: noteName, opts });
      setBusy(false);
      busy = false;
      if (path == null) return;
      const box = $("pdfbox");
      box.hidden = true;
      noteName = null;
      notice(t("pdf-export-done", { path: String(path) }, "Exported to " + path));
    } catch (e) {
      busy = false;
      setBusy(false);
      const msg = (e && (e.message || e.toString)) ? (e.message || String(e)) : String(e);
      notice(t("pdf-export-error", { error: msg }, "PDF export failed: " + msg));
    }
  }

  function init() {
    const box = $("pdfbox");
    if (!box) return;
    for (const id of ["pdf-title", "pdf-landscape"]) {
      const b = $(id);
      if (b) b.addEventListener("click", () => { if (!busy) setToggle(b, !b.classList.contains("on")); });
    }
    $("pdf-scale").addEventListener("input", syncScale);
    $("pdf-cancel").addEventListener("click", closePdfExport);
    $("pdfx").addEventListener("click", closePdfExport);
    $("pdf-export").addEventListener("click", runExport);
    box.addEventListener("mousedown", e => { if (e.target === box) closePdfExport(); });
    document.addEventListener("keydown", e => {
      if (box.hidden) return;
      if (e.key === "Escape") { e.preventDefault(); closePdfExport(); return; }
      if (e.key === "Enter" && !e.shiftKey && e.target && e.target.tagName === "INPUT" && e.target.type === "range") {
        e.preventDefault();
        runExport();
      }
      if (e.key === "Tab") {
        const f = [...$("pdfcard").querySelectorAll("button, select, input")].filter(el => !el.disabled && el.offsetParent !== null);
        if (!f.length) return;
        const i = f.indexOf(document.activeElement);
        if (e.shiftKey && i <= 0) { e.preventDefault(); f[f.length - 1].focus(); }
        else if (!e.shiftKey && i === f.length - 1) { e.preventDefault(); f[0].focus(); }
      }
    });
  }

  window.openPdfExport = openPdfExport;
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", init);
  else init();
})();
