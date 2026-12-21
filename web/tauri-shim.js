// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* tauri-shim.js — the web build's stand-in for the desktop IPC (classic script,
   loaded first in <head>; scripts/web-build.sh puts it there).
   ui/ captures window.__TAURI__ at load (ui/main.js:23, i18n.js, security.js,
   otel.js, plugins/loader.js), so this file installs it synchronously:
     core.invoke(cmd, args)  -> wasm dispatch(cmd, JSON(args)), a Promise that
                                resolves/rejects like a tauri command Result
     event.listen(name, cb)  -> Promise<unlisten>; event.emit(name, payload)
                                (no fs watcher: other tabs' writes arrive over a
                                BroadcastChannel, the shim emits vault-changed)
     window.getCurrentWindow() -> setTitle (document.title) / close
   The wasm loads asynchronously, but the desktop hands the page its boot data
   (window.__OS_I18N) before any page script runs. web-build.sh therefore turns
   every ui <script src> into an inert <script type="text/x-os-ui" data-src>;
   once the backend is up this shim re-inserts them in order (async=false).
   No logic lives here: commands, validation and data are in Rust (crates/web). */
(function () {
  "use strict";
  const LANG_KEY = "opensidian.language";    // app-level (not vault) setting, like the desktop cfg
  const store = {
    get(k) { try { return localStorage.getItem(k); } catch (_) { return null; } },
    set(k, v) { try { localStorage.setItem(k, v); } catch (_) {} },
  };
  const log = (...a) => console.info("[web]", ...a);

  /* Uncaught page errors (error + unhandledrejection) are counted into
     <html data-os-web-errors="N"> and listed in a hidden <pre id="os-web-errors">,
     so a black-box harness (snapshot/text/screenshot) can assert "zero uncaught". */
  const errs = [];
  function noteErr(kind, what) {
    errs.push(kind + ": " + what);
    document.documentElement.setAttribute("data-os-web-errors", String(errs.length));
    let p = document.getElementById("os-web-errors");
    if (!p && document.body) { p = document.createElement("pre"); p.id = "os-web-errors"; p.hidden = true; document.body.appendChild(p); }
    if (p) p.textContent = errs.join("\n");
  }
  document.documentElement.setAttribute("data-os-web-errors", "0");
  /* <html data-os-web>: the ui's web-only CSS (style.css: no window frame / resize
     grips) keys on it; __OS_WEB.unsupported(cmd) answers per desktop-only command. */
  document.documentElement.setAttribute("data-os-web", "");
  let unsupported = new Set();
  window.addEventListener("error", e => noteErr("error", (e.message || "?") + " @ " + (e.filename || "") + ":" + (e.lineno || 0)));
  window.addEventListener("unhandledrejection", e => noteErr("unhandledrejection", e.reason && e.reason.message ? e.reason.message : String(e.reason)));

  /* ---- backend ---------------------------------------------------------- */
  const ready = (async () => {
    const m = await import("./pkg/opensidian_web.js");
    await m.default();                        // fetch + instantiate opensidian_web_bg.wasm
    await m.init("vault");                    // OPFS:/vault, index built
    unsupported = new Set(JSON.parse(m.unsupported_cmds()));   // crates/web table.rs, before any ui script runs
    window.__OS_I18N = JSON.parse(m.i18n_boot(store.get(LANG_KEY) || "auto", JSON.stringify(navigator.languages || [navigator.language || "en"])));
    // develop #542: an RTL language is laid out right to left before the first ui script (the desktop's
    // i18n_init_js does the same); LTR keeps the page as it was (no dir). ui/i18n.js keeps it in step.
    if (window.__OS_I18N.dir === "rtl") document.documentElement.setAttribute("dir", "rtl");
    log("backend ready, core " + m.core_version());
    return m;
  })();

  /* invoke: args go over as JSON (the desktop IPC serialises them the same
     way); the wasm resolves with the value or rejects with the error string. */
  function invoke(cmd, args) {
    return ready.then(m => m.dispatch(String(cmd), JSON.stringify(args == null ? {} : args)).finally(() => share(m))).then(v => {
      if (cmd === "i18n_set" && args && typeof args.setting === "string") store.set(LANG_KEY, args.setting);
      // desktop filehist_restore emits vault-changed to its OWN window (an open tab re-reads the note)
      if (cmd === "filehist_restore" && v && typeof v.path === "string" && v.path.endsWith(".md"))
        emit("vault-changed", { added: [], removed: [], modified: [v.path.slice(0, -3)], renamed: [] });
      return v;
    });
  }

  /* ---- the fs watcher, web edition ---------------------------------------
     The desktop watcher emits "vault-changed" for EXTERNAL writes only (a note
     the app saved itself is never reported back to it). On the web the only
     other writers of this OPFS vault are the origin's other tabs, so: after each
     command the backend's own-write record (take_change) is posted on a
     BroadcastChannel; a tab that receives one re-walks its index and emits
     vault-changed with the same payload shape (added/removed/modified/renamed). */
  const bc = typeof BroadcastChannel === "function" ? new BroadcastChannel("opensidian-vault") : null;
  function share(m) {
    const c = m.take_change();
    if (c && bc) bc.postMessage(c);
  }
  let applying = Promise.resolve();
  function external(c) {      // also the entry point for an import that replaced files (window.__OS_WEB)
    applying = applying.then(() => ready).then(m => m.reindex()).then(() => {
      const p = JSON.parse(c), arr = k => Array.isArray(p[k]) ? p[k] : [];
      // files: non-note paths (.base, csv) like the desktop watcher's Change.files (Bases P6 §4.5)
      const f = p.files && typeof p.files === "object" ? p.files : {}, fa = k => Array.isArray(f[k]) ? f[k] : [];
      return emit("vault-changed", { added: arr("added"), removed: arr("removed"), modified: arr("modified"), renamed: arr("renamed"),
        files: { added: fa("added"), removed: fa("removed"), modified: fa("modified"), renamed: fa("renamed") } });
    })
      .catch(e => console.error("[web] vault-changed:", e));
    return applying;
  }
  if (bc) bc.onmessage = e => { if (typeof e.data === "string") external(e.data); };

  /* ---- events ----------------------------------------------------------- */
  const subs = new Map();                     // name -> Map(id -> cb)
  let nextId = 1;
  function listen(name, cb) {
    if (typeof cb !== "function") return Promise.reject(new Error("listen: handler is not a function"));
    const id = nextId++;
    if (!subs.has(name)) subs.set(name, new Map());
    subs.get(name).set(id, cb);
    return Promise.resolve(() => { const s = subs.get(name); if (s) s.delete(id); });
  }
  function emit(name, payload) {
    if (name === "vault-changed") dropBlobs();   // an image may have been replaced (other tab, import)
    const s = subs.get(name);
    if (s) for (const [id, cb] of [...s]) queueMicrotask(() => cb({ event: name, id, payload }));
    return Promise.resolve();
  }


  /* ---- vault images ---------------------------------------------------------
     An OPFS file has no URL. The reading view (crates/web WebEmbeds) emits
     <img class="vimg" data-web-media="<vault path>"> and the editor's live preview
     sets src="opensidian-img://localhost/<pct path>" (the desktop scheme, which the
     page CSP blocks here). Both get a blob: URL of the bytes the wasm image_bytes
     hands over: core::imgserve decides (desktop decode / containment / type
     allowlist / 32 MiB cap) and names the MIME from its own table, so a vault file
     cannot pick its type. img only: an <img> runs no script, fetches nothing (SVG
     included). Small LRU of blob URLs; any vault-changed or import clears it.
     SVG is the one document format in the set. The desktop's second fence is the
     SVG_CSP sandbox header on its scheme response; a blob: URL carries no headers
     and shares THIS origin (OPFS) if ever opened as a document. So an SVG gets a
     data: URL instead: opaque origin when navigated, still allowed by img-src. */
  const IMG_PREFIX = "opensidian-img://localhost/";
  const blobs = new Map();                    // target -> Promise<url|null>, insertion order = LRU
  const BLOB_MAX = 64;
  const revokeLater = u => { if (u && u.startsWith("blob:")) setTimeout(() => URL.revokeObjectURL(u), 10000); };
  const dataUrl = b => new Promise(res => { const f = new FileReader(); f.onload = () => res(f.result); f.onerror = () => res(null); f.readAsDataURL(b); });
  const imgUrl = r => {
    if (!r) return null;
    const b = new Blob([r[1]], { type: r[0] });
    return r[0] === "image/svg+xml" ? dataUrl(b) : URL.createObjectURL(b);
  };
  function dropBlobs() {
    for (const p of blobs.values()) p.then(revokeLater);
    blobs.clear();
  }
  function blobFor(target) {
    let p = blobs.get(target);
    if (p) { blobs.delete(target); blobs.set(target, p); return p; }
    p = ready.then(m => m.image_bytes(target)).then(imgUrl).then(u => u, () => null);
    blobs.set(target, p);
    while (blobs.size > BLOB_MAX) {
      const [k, old] = blobs.entries().next().value;
      blobs.delete(k);
      old.then(revokeLater);   // a still-painted img keeps its decoded frame
    }
    return p;
  }
  function imgTarget(im) {
    const w = im.getAttribute("data-web-media");
    if (w !== null) return w.replace(/%/g, "%25");   // a plain vault path; imgserve percent-decodes
    const s = im.getAttribute("src") || "";
    if (s.startsWith(IMG_PREFIX) && !s.includes("?")) return s.slice(IMG_PREFIX.length);   // pdf pages (?page=) are not served
    return null;
  }
  function fillImg(im) {
    const t = imgTarget(im);
    if (t === null || im.__osImg === t) return;
    im.__osImg = t;
    blobFor(t).then(u => {
      if (im.__osImg !== t) return;            // retargeted meanwhile
      if (u) { im.__osUrl = u; im.setAttribute("src", u); } else im.setAttribute("data-web-missing", "");
    });
  }
  function scanImgs(root) {
    if (root.nodeType !== 1) return;
    if (root.tagName === "IMG") fillImg(root);
    else for (const im of root.querySelectorAll("img[data-web-media], img[src^='" + IMG_PREFIX + "']")) fillImg(im);
  }
  function watchImgs() {
    new MutationObserver(recs => {
      for (const r of recs) {
        if (r.type === "attributes") { if (r.target.tagName === "IMG") { if (r.target.getAttribute("src") !== r.target.__osUrl) r.target.__osImg = undefined; fillImg(r.target); } }
        else for (const n of r.addedNodes) scanImgs(n);
      }
    }).observe(document.documentElement, { subtree: true, childList: true, attributes: true, attributeFilter: ["src", "data-web-media"] });
    scanImgs(document.documentElement);
  }

  /* ---- vault import / export ----------------------------------------------
     OPFS is private to this origin: the user cannot reach the vault as a folder,
     so the web build ships the way in and out (crates/web import_zip /
     import_files / export_zip over core vaultzip; no logic here, only file
     plumbing). A small "Vault" button opens #os-web-vault: the persistence note
     + storage status, Export .zip, Import .zip, Import folder (input
     webkitdirectory), a drop zone (a .zip or a folder via webkitGetAsEntry) and
     "replace instead of merge" (confirmed). The first import/export asks for
     persistent storage (navigator.storage.persist(), needs the user gesture in
     some browsers). <html data-os-persist> = persisted | best-effort |
     unavailable; #os-web-vault-result carries data-written / data-skipped. */
  const PERSIST_NOTE = "This vault is stored inside this browser (Origin Private File System), not as a folder on your disk. " +
    "Unless storage is persistent, the browser may delete it when space runs low, and clearing site data always deletes it. Export a .zip regularly.";
  function persistState(s) { document.documentElement.setAttribute("data-os-persist", s); return s; }
  async function storageStatus() {
    const st = navigator.storage;
    if (!st || typeof st.persisted !== "function") return { state: persistState("unavailable") };
    const on = await st.persisted().catch(() => false);
    const est = typeof st.estimate === "function" ? await st.estimate().catch(() => null) : null;
    return { state: persistState(on ? "persisted" : "best-effort"), usage: est && est.usage, quota: est && est.quota };
  }
  async function requestPersist() {
    const st = navigator.storage;
    if (!st || typeof st.persist !== "function") return persistState("unavailable");
    if (await st.persisted().catch(() => false)) return persistState("persisted");
    return persistState(await st.persist().catch(() => false) ? "persisted" : "best-effort");
  }
  async function afterImport(json) {
    const r = JSON.parse(json);
    await window.__OS_WEB.externalChange(r.change);     // reindex here + vault-changed, other tabs too
    return r;
  }
  async function importZip(bytes, replace) {
    const m = await ready;
    return afterImport(await m.import_zip(bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes), !!replace));
  }
  /* files: [{path, file|bytes|null}] (null = folder) */
  async function importFiles(files, replace) {
    const m = await ready, paths = [], datas = [];
    for (const f of files) {
      paths.push(String(f.path));
      datas.push(f.file ? new Uint8Array(await f.file.arrayBuffer()) : f.bytes ? new Uint8Array(f.bytes) : null);
    }
    return afterImport(await m.import_files(paths, datas, !!replace));
  }
  async function exportZip() { return (await ready).export_zip(); }
  function download(bytes) {
    const a = document.createElement("a"), d = new Date(), p = n => String(n).padStart(2, "0");
    a.href = URL.createObjectURL(new Blob([bytes], { type: "application/zip" }));
    a.download = "opensidian-vault-" + d.getFullYear() + "-" + p(d.getMonth() + 1) + "-" + p(d.getDate()) + ".zip";
    document.body.appendChild(a); a.click(); a.remove();
    setTimeout(() => URL.revokeObjectURL(a.href), 60000);
  }
  /* drag-drop: FileSystemEntry tree -> [{path, file|null}] (readEntries pages) */
  async function walkEntries(roots) {
    const out = [], stack = [...roots];
    const fileOf = e => new Promise((res, rej) => e.file(res, rej));
    const page = r => new Promise((res, rej) => r.readEntries(res, rej));
    while (stack.length) {
      const e = stack.pop(), path = e.fullPath.replace(/^\/+/, "");
      if (e.isFile) out.push({ path, file: await fileOf(e) });
      else if (e.isDirectory) {
        out.push({ path, file: null });
        const r = e.createReader();
        for (let batch = await page(r); batch.length; batch = await page(r)) stack.push(...batch);
      }
    }
    return out;
  }
  function vaultPanel() {
    if (document.getElementById("os-web-vault-btn")) return;
    const el = (tag, props, ...kids) => { const n = Object.assign(document.createElement(tag), props || {}); n.append(...kids); return n; };
    const theme = "background:var(--background-secondary,#262626);color:var(--text-normal,#ddd);border:1px solid var(--background-modifier-border,#444);font:13px system-ui,sans-serif";
    const btn = el("button", { id: "os-web-vault-btn", textContent: "Vault", title: "Import / export this browser vault" });
    btn.style.cssText = "position:fixed;left:8px;bottom:8px;z-index:2147483646;padding:3px 8px;border-radius:6px;opacity:.75;" + theme;
    const status = el("p", { id: "os-web-vault-status" });
    const result = el("pre", { id: "os-web-vault-result" });
    result.style.cssText = "white-space:pre-wrap;max-height:30vh;overflow:auto;margin:8px 0 0";
    const replace = el("input", { type: "checkbox", id: "os-web-vault-replace" });
    const zipIn = el("input", { type: "file", accept: ".zip,application/zip", hidden: true, id: "os-web-vault-zip" });
    const dirIn = el("input", { type: "file", multiple: true, hidden: true, id: "os-web-vault-dir" });
    dirIn.setAttribute("webkitdirectory", "");
    const drop = el("div", { id: "os-web-vault-drop", textContent: "Drop a .zip or a folder here" });
    drop.style.cssText = "margin:10px 0;padding:18px;text-align:center;border:2px dashed var(--background-modifier-border,#555);border-radius:8px";
    const bExp = el("button", { id: "os-web-vault-export", textContent: "Export .zip" });
    const bZip = el("button", { id: "os-web-vault-import-zip", textContent: "Import .zip…" });
    const bDir = el("button", { id: "os-web-vault-import-dir", textContent: "Import folder…" });
    const close = el("button", { textContent: "Close" });
    const dlg = el("dialog", { id: "os-web-vault" },
      el("h3", { textContent: "Browser vault" }),
      el("p", { id: "os-web-vault-note", textContent: PERSIST_NOTE }), status,
      el("div", {}, bExp, " ", bZip, " ", bDir),
      el("label", {}, replace, " Replace the whole vault (default: merge, same paths are overwritten)"),
      drop, zipIn, dirIn, result, el("div", {}, close));
    dlg.style.cssText = "max-width:520px;border-radius:10px;" + theme;
    const mb = n => (n / 1048576).toFixed(1) + " MB";
    const refresh = () => storageStatus().then(s => {
      status.textContent = "Storage: " + (s.state === "persisted" ? "persistent" : s.state === "best-effort" ? "best-effort (the browser may evict it)" : "status unavailable") +
        (s.quota ? " · " + mb(s.usage || 0) + " used of " + mb(s.quota) : "");
    });
    const show = (r, what) => {
      result.dataset.written = String(r.written); result.dataset.skipped = String(r.skipped.length);
      result.textContent = what + ": " + r.written + " file(s), " + r.dirs + " folder(s)" +
        (r.skipped.length ? "\nSkipped " + r.skipped.length + ":\n" + r.skipped.slice(0, 50).map(s => "  " + s[0] + " (" + s[1] + ")").join("\n") : "");
    };
    const run = async (what, fn) => {
      for (const b of [bExp, bZip, bDir]) b.disabled = true;
      result.removeAttribute("data-error"); result.textContent = what + "…";
      try {
        await requestPersist();
        if (what !== "Exported" && replace.checked && !confirm("Replace the whole browser vault with the import? Notes that are not in the import are deleted.")) { result.textContent = "Cancelled"; return; }
        const r = await fn(replace.checked);
        if (r) show(r, what);
      } catch (e) {
        result.dataset.error = "1"; result.textContent = what + " failed: " + (e && e.message ? e.message : String(e));
      } finally {
        for (const b of [bExp, bZip, bDir]) b.disabled = false;
        refresh();
      }
    };
    bExp.onclick = () => run("Exported", async () => { const z = await exportZip(); download(z); result.dataset.bytes = String(z.length); result.textContent = "Exported " + mb(z.length); });
    bZip.onclick = () => zipIn.click();
    bDir.onclick = () => dirIn.click();
    zipIn.onchange = () => { const f = zipIn.files[0]; zipIn.value = ""; if (f) run("Imported", async rep => importZip(new Uint8Array(await f.arrayBuffer()), rep)); };
    dirIn.onchange = () => {
      const fs = [...dirIn.files].map(f => ({ path: f.webkitRelativePath || f.name, file: f })); dirIn.value = "";
      if (fs.length) run("Imported", rep => importFiles(fs, rep));
    };
    drop.ondragover = e => { e.preventDefault(); e.stopPropagation(); };
    drop.ondrop = e => {
      e.preventDefault(); e.stopPropagation();
      const items = [...(e.dataTransfer.items || [])].map(i => i.webkitGetAsEntry && i.webkitGetAsEntry()).filter(Boolean);
      const one = e.dataTransfer.files.length === 1 && items.length === 1 && items[0].isFile ? e.dataTransfer.files[0] : null;
      if (one && /\.zip$/i.test(one.name)) run("Imported", async rep => importZip(new Uint8Array(await one.arrayBuffer()), rep));
      else if (items.length) run("Imported", async rep => importFiles(await walkEntries(items), rep));
    };
    close.onclick = () => dlg.close();
    btn.onclick = () => { refresh(); result.textContent = ""; dlg.showModal(); };
    document.body.append(btn, dlg);
  }
  /* the ui's vault switcher (#vswitch, "Switch vault") lands here: one OPFS vault per origin */
  function openVault() {
    if (!document.getElementById("os-web-vault-btn")) vaultPanel();
    const b = document.getElementById("os-web-vault-btn");
    if (b) b.click();
  }
  /* open_external is desktop-only (xdg-open); a link the user clicks opens in a new
     browser tab instead, http(s)/mailto only (the scheme rule of the desktop's S1 check) */
  function openExternal(url) {
    const u = String(url || "");
    if (!/^(https?:\/\/|mailto:)/i.test(u)) return false;
    window.open(u, "_blank", "noopener,noreferrer");
    return true;
  }

  /* ---- web-drop: files dropped from the OS onto the running app -----------
     On desktop an OS file drop never reaches the DOM (xdnd.rs takes it at the GTK
     layer, stores the paths under a one-shot ticket and emits `drop-files`
     [{ticket, names}, x, y]; ui attachDrop -> attach_files). In a browser it IS a
     DOM drop, and an unhandled one makes the browser NAVIGATE to the file. So:
     window-level CAPTURE listeners, for "Files" drags only (text, links and the
     ui's own drags are left alone):
       dragenter/dragover  preventDefault everywhere (never a navigation)
       drop                preventDefault + stopImmediatePropagation (the editor
                           never pastes a dropped file's text), then the bytes
                           are staged in Rust (drop_stage -> ticket) and the SAME
                           event the desktop emits is emitted, so ui/ is unchanged
     except inside the vault import dialog, whose drop zone keeps its own import.
     A drop on a file-explorer row lands IN that folder (web-only drop_into; a note
     row = its folder, the empty tree = the vault root) and the tree refreshes.
     Folders are refused (desktop: "not a regular file"). Names, types, caps,
     collisions and link text are Rust's (core drop.rs); this only moves bytes.
     A file over its cap (drop_cap) or the drop's budget (drop_budget) is never
     read into memory. docs/web/drop.md */
  const isFileDrag = e => {
    const dt = e.dataTransfer;
    if (!dt) return false;
    if (dt.types && Array.prototype.indexOf.call(dt.types, "Files") >= 0) return true;
    return [...(dt.items || [])].some(i => i.kind === "file");
  };
  const inVaultDialog = e => !!(e.target && e.target.closest && e.target.closest("#os-web-vault"));
  let dropT = 0;
  function dropNotice(msg) {               // ui dropSay's banner (#dropmsg), for the explorer path ui never sees
    const b = document.getElementById("dropmsg");
    if (!b) { if (msg) console.warn("[web] drop:", msg); return; }
    b.textContent = msg; b.hidden = !msg;
    clearTimeout(dropT);
    if (msg) dropT = setTimeout(() => { b.hidden = true; }, 4000);
  }
  function dropFolder(x, y) {              // the explorer folder under the point, or null (not over #tree)
    const el = document.elementFromPoint(x, y);
    const tree = el && el.closest ? el.closest("#tree") : null;
    if (!tree) return null;
    const row = el.closest(".trow");
    if (!row) return "";
    if (row.classList.contains("folder")) return row.dataset.folder || "";
    const p = row.dataset.note || row.dataset.file || row.dataset.canvas || "";
    return p.includes("/") ? p.slice(0, p.lastIndexOf("/")) : "";
  }
  async function dropLand(list, x, y) {
    const m = await ready, budget = m.drop_budget();
    const names = [], sizes = [], dirs = [], datas = [];
    let total = 0;
    for (const { file, dir } of list) {
      const name = String((file && file.name) || ""), size = file ? file.size : 0, cap = m.drop_cap(name);
      let data = null;
      if (file && !dir && cap > 0 && size <= cap && total + size <= budget) {
        try { data = new Uint8Array(await file.arrayBuffer()); total += data.length; } catch (_) { data = null; }  // unreadable: refused
      }
      names.push(name); sizes.push(size); dirs.push(!!dir); datas.push(data);
    }
    const ticket = m.drop_stage(names, sizes, dirs, datas);
    const dir = dropFolder(x, y);
    if (dir === null) {                     // editor / canvas / anywhere else: the desktop's event, physical px
      const k = window.devicePixelRatio || 1;
      return emit("drop-files", [{ ticket, names }, x * k, y * k]);
    }
    const a = await invoke("drop_into", { dir, ticket });
    if (a.copied.length) emit("vault-changed", { added: a.notes || [], removed: [], modified: [], renamed: [] });
    document.documentElement.setAttribute("data-os-webdrop", a.copied.length + "/" + a.refused.length);
    dropNotice(a.refused.join("\n"));
  }
  function onDragOver(e) {
    if (!isFileDrag(e)) return;
    e.preventDefault();
    if (inVaultDialog(e)) return;
    e.stopImmediatePropagation();
    try { e.dataTransfer.dropEffect = "copy"; } catch (_) {}
  }
  function onDrop(e) {
    if (!isFileDrag(e)) return;
    e.preventDefault();                     // never navigate to the dropped file
    if (inVaultDialog(e)) return;
    e.stopImmediatePropagation();
    const dt = e.dataTransfer, list = [];
    // the DataTransfer is readable only during this dispatch: take the File objects now
    const items = [...(dt.items || [])].filter(i => i.kind === "file");
    if (items.length) for (const i of items) {
      const en = typeof i.webkitGetAsEntry === "function" ? i.webkitGetAsEntry() : null;
      list.push({ file: i.getAsFile(), dir: !!(en && en.isDirectory) });
    } else for (const f of dt.files || []) list.push({ file: f, dir: false });
    if (!list.length) return;
    dropLand(list, e.clientX, e.clientY).catch(err => dropNotice(String((err && err.message) || err)));
  }
  window.addEventListener("dragenter", onDragOver, true);
  window.addEventListener("dragover", onDragOver, true);
  window.addEventListener("drop", onDrop, true);

  /* ---- window ----------------------------------------------------------- */
  const win = {
    setTitle(t) { document.title = String(t); return Promise.resolve(); },
    close() { window.close(); return Promise.resolve(); },   // a script may close only a window it opened: else a no-op
  };

  window.__TAURI__ = Object.freeze({
    core: Object.freeze({ invoke }),
    event: Object.freeze({ listen, emit }),
    window: Object.freeze({ getCurrentWindow: () => win }),
  });
  /* web-only hooks (import/export UI, harness): not part of the tauri surface */
  window.__OS_WEB = Object.freeze({
    ready,
    externalChange(change) { const c = JSON.stringify(change || {}); if (bc) bc.postMessage(c); return external(c); },
    importZip, importFiles, exportZip, requestPersist, storageStatus,
    unsupported: cmd => unsupported.has(String(cmd)),   // ui: hide/disable a desktop-only feature (webOff)
    openVault, openExternal,
  });

  /* ---- ui scripts --------------------------------------------------------- */
  function loadUi() {
    for (const p of document.querySelectorAll('script[type="text/x-os-ui"]')) {
      const s = document.createElement("script");
      s.src = p.getAttribute("data-src");
      s.async = false;                        // dynamic scripts with async=false execute in insertion order
      p.replaceWith(s);
    }
  }
  function fail(e) {
    console.error("[web] backend failed to start:", e);
    const b = document.body || document.documentElement, d = document.createElement("pre");
    d.id = "web-boot-error";
    d.textContent = "Opensidian could not start: " + (e && e.message ? e.message : String(e)) +
      "\nThe web build needs a browser with WebAssembly and the Origin Private File System (OPFS), served over https or localhost.";
    b.appendChild(d);
  }
  const domReady = document.readyState === "loading" ? new Promise(r => document.addEventListener("DOMContentLoaded", r, { once: true })) : Promise.resolve();
  Promise.all([ready, domReady]).then(() => { watchImgs(); loadUi(); vaultPanel(); storageStatus(); }, fail);

  /* ---- PWA: service worker + update prompt --------------------------------
     sw.js precaches the versioned shell (offline start). A new build installs
     beside the running one and WAITS; instead of a silent skipWaiting the page
     shows "Update available - Reload" (#os-web-update). Reload posts
     SKIP_WAITING to the waiting worker; its activation (old caches deleted)
     fires controllerchange and the page reloads once onto the new shell.
     <html data-os-sw> = "off" (unsupported) | "registered" | "controlled" |
     "update" | "error" for black-box harness checks. */
  function swState(s) { document.documentElement.setAttribute("data-os-sw", s); }
  function updatePrompt(reg) {
    if (!reg.waiting || !navigator.serviceWorker.controller) return;   // first install: nothing to replace
    swState("update");
    domReady.then(() => {
      if (document.getElementById("os-web-update")) return;
      const bar = document.createElement("div"), msg = document.createElement("span"), btn = document.createElement("button"), later = document.createElement("button");
      bar.id = "os-web-update"; bar.setAttribute("role", "status");
      bar.style.cssText = "position:fixed;left:50%;bottom:16px;transform:translateX(-50%);z-index:2147483647;display:flex;gap:10px;align-items:center;padding:8px 12px;border-radius:8px;background:var(--background-secondary,#262626);color:var(--text-normal,#ddd);border:1px solid var(--background-modifier-border,#444);font:13px system-ui,sans-serif;box-shadow:0 4px 16px rgba(0,0,0,.4)";
      msg.textContent = "Update available";
      btn.id = "os-web-update-reload"; btn.textContent = "Reload";
      later.textContent = "Later";
      btn.onclick = () => { btn.disabled = true; if (reg.waiting) reg.waiting.postMessage({ type: "SKIP_WAITING" }); };
      later.onclick = () => bar.remove();      // the new build activates once every tab of the old one is closed
      bar.append(msg, btn, later);
      document.body.appendChild(bar);
    });
  }
  if ("serviceWorker" in navigator && window.isSecureContext) {
    let reloading = false;
    let controlled = !!navigator.serviceWorker.controller;
    navigator.serviceWorker.addEventListener("controllerchange", () => {
      if (!controlled) { controlled = true; swState("controlled"); return; }   // first claim: same build, no reload
      if (reloading) return;
      reloading = true; location.reload();
    });
    window.addEventListener("load", () => {
      navigator.serviceWorker.register("sw.js").then(reg => {
        swState(navigator.serviceWorker.controller ? "controlled" : "registered");
        updatePrompt(reg);
        reg.addEventListener("updatefound", () => {
          const w = reg.installing;
          if (w) w.addEventListener("statechange", () => { if (w.state === "installed") updatePrompt(reg); });
        });
      }, e => { swState("error"); console.warn("[web] service worker:", e); });
    });
  } else swState("off");
})();
