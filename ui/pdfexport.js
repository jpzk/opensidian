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
  const OPTS_KEY = "opensidian.pdf-export-options";
  const SIZES = ["A4", "A3", "A5", "Letter", "Legal"];
  const MARGINS = ["Normal", "Minimal", "None"];

  function defaultOpts() {
    return {
      include_title: true,
      page_size: "A4",
      landscape: false,
      margin: "Normal",
      scale: 100,
      font_size: 14,
      page_numbers: true,
      keep_headings: true,
      neutral_colors: false,
      open_after_export: false,
    };
  }

  function normInt(v, lo, hi, fallback) {
    if (typeof v !== "number" || !isFinite(v)) return fallback;
    return Math.min(hi, Math.max(lo, Math.round(v)));
  }

  function normalizeOpts(raw) {
    const o = defaultOpts();
    if (!raw || typeof raw !== "object") return o;
    for (const k of ["include_title", "landscape", "page_numbers", "keep_headings", "neutral_colors", "open_after_export"]) {
      if (typeof raw[k] === "boolean") o[k] = raw[k];
    }
    if (SIZES.indexOf(raw.page_size) >= 0) o.page_size = raw.page_size;
    if (MARGINS.indexOf(raw.margin) >= 0) o.margin = raw.margin;
    o.scale = normInt(raw.scale, 10, 200, o.scale);
    o.font_size = normInt(raw.font_size, 8, 24, o.font_size);
    return o;
  }

  function readOpts() {
    return normalizeOpts({
      include_title: $("pdf-title").classList.contains("on"),
      page_size: $("pdf-size").value,
      landscape: $("pdf-landscape").classList.contains("on"),
      margin: $("pdf-margin").value,
      scale: Number($("pdf-scale").value),
      font_size: Number($("pdf-font-size").value),
      page_numbers: $("pdf-page-numbers").classList.contains("on"),
      keep_headings: $("pdf-keep-headings").classList.contains("on"),
      neutral_colors: $("pdf-neutral-colors").classList.contains("on"),
      open_after_export: $("pdf-open-after").classList.contains("on"),
    });
  }

  function applyOpts(o) {
    setToggle($("pdf-title"), o.include_title);
    setToggle($("pdf-landscape"), o.landscape);
    setToggle($("pdf-page-numbers"), o.page_numbers);
    setToggle($("pdf-keep-headings"), o.keep_headings);
    setToggle($("pdf-neutral-colors"), o.neutral_colors);
    setToggle($("pdf-open-after"), o.open_after_export);
    $("pdf-size").value = o.page_size;
    $("pdf-margin").value = o.margin;
    $("pdf-scale").value = String(o.scale);
    $("pdf-font-size").value = String(o.font_size);
  }

  function remember(o) {
    const saved = normalizeOpts(o || readOpts());
    savedOpts = saved;
    try {
      if (T && T.core && T.core.invoke) {
        const p = T.core.invoke("ls_set", { key: OPTS_KEY, value: saved });
        if (p && typeof p.catch === "function") p.catch(() => {});
      }
    } catch (_) {}
  }

  let savedOpts = defaultOpts();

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

  function syncRange(id) {
    const r = $(id), v = $(id + "-v");
    if (!r || !v) return;
    const min = Number(r.min), max = Number(r.max), val = Number(r.value);
    const pct = max > min ? ((val - min) / (max - min)) * 100 : 50;
    r.style.setProperty("--pdf-range", pct.toFixed(2) + "%");
    v.textContent = String(val);
  }

  function syncScale() { syncRange("pdf-scale"); }
  function syncFontSize() { syncRange("pdf-font-size"); }

  function setBusy(on) {
    busy = on;
    const card = $("pdfcard");
    if (!card) return;
    card.classList.toggle("busy", on);
    for (const id of ["pdf-title", "pdf-size", "pdf-landscape", "pdf-margin", "pdf-scale", "pdf-more-toggle", "pdf-font-size", "pdf-page-numbers", "pdf-keep-headings", "pdf-neutral-colors", "pdf-open-after", "pdf-cancel", "pdf-export", "pdfx"]) {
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
    applyOpts(savedOpts);
    $("pdf-more-body").hidden = true;
    $("pdf-more-toggle").setAttribute("aria-expanded", "false");
    syncScale();
    syncFontSize();
    setBusy(false);
    $("pdfbox").hidden = false;
    setTimeout(() => { const b = $("pdf-export"); if (b) b.focus(); }, 0);
  }

  function hidePdfExport() {
    const box = $("pdfbox");
    if (!box) return;
    box.hidden = true;
    noteName = null;
    if (lastFocus && lastFocus.focus) { try { lastFocus.focus(); } catch (_) {} }
    lastFocus = null;
  }

  function closePdfExport() {
    if (busy) return;
    hidePdfExport();
  }

  async function runExport() {
    if (busy || !noteName) return;
    const opts = readOpts();
    remember(opts);
    setBusy(true);
    try {
      // android: the result is a print job for the system's print screen, which asks where to save and writes the file
      const droid = window.__osAndroid && typeof window.__osAndroid.printPdf === "function" ? window.__osAndroid : null;
      if (droid) opts.open_after_export = false;
      const path = await T.core.invoke("export_pdf", { name: noteName, opts });
      setBusy(false);
      busy = false;
      if (path == null) return;
      if (droid) {
        if (!droid.printPdf(String(path))) throw new Error("no print service");
        hidePdfExport();
        return;
      }
      hidePdfExport();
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
    for (const id of ["pdf-title", "pdf-landscape", "pdf-page-numbers", "pdf-keep-headings", "pdf-neutral-colors", "pdf-open-after"]) {
      const b = $(id);
      if (b) b.addEventListener("click", () => {
        if (busy) return;
        setToggle(b, !b.classList.contains("on"));
        remember();
      });
    }
    for (const id of ["pdf-size", "pdf-margin"]) {
      const el = $(id);
      if (el) el.addEventListener("change", () => { if (!busy) remember(); });
    }
    const moreToggle = $("pdf-more-toggle"), moreBody = $("pdf-more-body");
    if (moreToggle && moreBody) {
      moreToggle.addEventListener("click", () => {
        if (busy) return;
        const open = moreBody.hidden;
        moreBody.hidden = !open;
        moreToggle.setAttribute("aria-expanded", open ? "true" : "false");
      });
    }
    $("pdf-scale").addEventListener("input", syncScale);
    $("pdf-scale").addEventListener("change", () => { if (!busy) remember(); });
    $("pdf-font-size").addEventListener("input", syncFontSize);
    $("pdf-font-size").addEventListener("change", () => { if (!busy) remember(); });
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
    try {
      if (T && T.core && T.core.invoke) {
        Promise.resolve(T.core.invoke("ls_get", { key: OPTS_KEY }))
          .then(v => { savedOpts = normalizeOpts(v); })
          .catch(() => {});
      }
    } catch (_) {}
  }

  window.openPdfExport = openPdfExport;
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", init);
  else init();
})();
