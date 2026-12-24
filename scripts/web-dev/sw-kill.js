/* SPDX-License-Identifier: GPL-3.0-or-later
   OPENSIDIAN_WEB_DEV_NOT_FOR_RELEASE — the DEV dist's sw.js (scripts/web-dev.sh).
   The dev page never registers a worker. This file only exists so that a worker
   left over from a release build on the same origin, when the browser re-checks
   sw.js, is replaced by one that deletes the shell caches, unregisters itself and
   reloads its pages from the network. */
self.addEventListener("install", () => self.skipWaiting());
self.addEventListener("activate", e => e.waitUntil((async () => {
  for (const k of await caches.keys()) if (k.startsWith("opensidian-shell-")) await caches.delete(k);
  await self.registration.unregister();
  for (const c of await self.clients.matchAll({ type: "window" })) c.navigate(c.url);
})()));
