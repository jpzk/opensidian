// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* sw.js — the web build's service worker (hand-written, no tooling).
   scripts/web-build.sh stamps two things into the dist copy:
     __BUILD_HASH__  sha256 (16 hex) over every shell file  -> the cache name
     __SHELL__       JSON list of the shell files (dist minus sw.js/BUILD/SHA256SUMS)
   Rules:
   - precache ONLY the versioned app shell (index.html, shim, ui/*, pkg/*.wasm +
     glue, fonts, icons, manifest) into "opensidian-shell-<hash>";
   - cache-first for those paths; a navigation inside the scope gets index.html;
   - never caches anything cross-origin, non-GET, or outside the shell list (the
     vault lives in OPFS and never goes over fetch);
   - activate deletes every other "opensidian-shell-*" cache;
   - NO silent skipWaiting: a new worker waits until the page's "update
     available - reload" prompt (tauri-shim.js) posts {type:"SKIP_WAITING"}.
   A service worker is an origin-wide persistent proxy: see docs/web.md
   ("Updating, forcing an update, unregistering"). */
"use strict";
const BUILD = "__BUILD_HASH__";
const PREFIX = "opensidian-shell-";
const CACHE = PREFIX + BUILD;
const SHELL = __SHELL__;
const BASE = new URL("./", self.registration.scope).href;
const SHELL_SET = new Set(SHELL);

/* shell key for a same-origin URL inside the scope, else null */
function shellKey(url) {
  if (url.origin !== self.location.origin || !url.href.startsWith(BASE)) return null;
  let p = decodeURIComponent(url.pathname.slice(new URL(BASE).pathname.length));
  if (p === "") p = "index.html";
  return SHELL_SET.has(p) ? p : null;
}

self.addEventListener("install", e => {
  e.waitUntil(caches.open(CACHE).then(c => c.addAll(SHELL.map(p => new Request(BASE + p, { cache: "reload" })))));
});

self.addEventListener("activate", e => {
  e.waitUntil(caches.keys()
    .then(ks => Promise.all(ks.filter(k => k.startsWith(PREFIX) && k !== CACHE).map(k => caches.delete(k))))
    .then(() => self.clients.claim()));
});

self.addEventListener("message", e => {
  const d = e.data || {};
  if (d.type === "SKIP_WAITING") self.skipWaiting();
  else if (d.type === "BUILD" && e.source) e.source.postMessage({ type: "BUILD", build: BUILD, cache: CACHE });
});

self.addEventListener("fetch", e => {
  const r = e.request;
  if (r.method !== "GET") return;
  const url = new URL(r.url);
  let key = shellKey(url);
  if (!key && r.mode === "navigate" && url.origin === self.location.origin && url.href.startsWith(BASE)) key = "index.html";
  if (!key) return;                           // network as usual, nothing cached
  e.respondWith(caches.open(CACHE).then(c => c.match(BASE + key).then(hit => hit || fetch(r))));
});
