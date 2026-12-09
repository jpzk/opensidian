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
  window.addEventListener("error", e => noteErr("error", (e.message || "?") + " @ " + (e.filename || "") + ":" + (e.lineno || 0)));
  window.addEventListener("unhandledrejection", e => noteErr("unhandledrejection", e.reason && e.reason.message ? e.reason.message : String(e.reason)));

  /* ---- backend ---------------------------------------------------------- */
  const ready = (async () => {
    const m = await import("./pkg/opensidian_web.js");
    await m.default();                        // fetch + instantiate opensidian_web_bg.wasm
    await m.init("vault");                    // OPFS:/vault, index built
    window.__OS_I18N = JSON.parse(m.i18n_boot(store.get(LANG_KEY) || "auto", JSON.stringify(navigator.languages || [navigator.language || "en"])));
    log("backend ready, core " + m.core_version());
    return m;
  })();

  /* invoke: args go over as JSON (the desktop IPC serialises them the same
     way); the wasm resolves with the value or rejects with the error string. */
  function invoke(cmd, args) {
    return ready.then(m => m.dispatch(String(cmd), JSON.stringify(args == null ? {} : args)).finally(() => share(m))).then(v => {
      if (cmd === "i18n_set" && args && typeof args.setting === "string") store.set(LANG_KEY, args.setting);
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
      return emit("vault-changed", { added: arr("added"), removed: arr("removed"), modified: arr("modified"), renamed: arr("renamed") });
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
    const s = subs.get(name);
    if (s) for (const [id, cb] of [...s]) queueMicrotask(() => cb({ event: name, id, payload }));
    return Promise.resolve();
  }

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
  Promise.all([ready, domReady]).then(loadUi, fail);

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
