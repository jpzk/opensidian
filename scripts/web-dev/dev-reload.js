/* SPDX-License-Identifier: GPL-3.0-or-later
   OPENSIDIAN_WEB_DEV_NOT_FOR_RELEASE — dev-only live-reload client. scripts/web-dev.sh
   adds it to the DEV dist's index.html (before tauri-shim.js); a release dist never
   has it (scripts/web-dev-guard.sh). It:
   - unregisters any service worker of this origin and drops the opensidian-shell-*
     caches (dev runs without a worker; a release build served here before would
     otherwise keep answering from its cache);
   - long-polls GET /__dev/reload?since=G on the dev server and calls
     location.reload() when the generation changes;
   - publishes the reload count r as <html data-os-dev-r> and the census token
     " [webdev:r=<r>]" (window title), like the desktop devui. */
(() => {
  "use strict";
  const KEY = "__osWebDevR";
  const r = +(sessionStorage.getItem(KEY) || "0");
  document.documentElement.setAttribute("data-os-dev-r", String(r));
  if ("serviceWorker" in navigator) {
    navigator.serviceWorker.getRegistrations().then(rs => rs.forEach(reg =>
      reg.unregister().then(ok => { if (ok) console.info("[web-dev] unregistered service worker", reg.scope); })), () => {});
  }
  if (self.caches) caches.keys().then(ks => ks.filter(k => k.startsWith("opensidian-shell-")).forEach(k => caches.delete(k)), () => {});
  // census.js loads later (the shim defers ui scripts until the wasm is ready)
  let tries = 0;
  const census = setInterval(() => {
    if (typeof CENSUS !== "undefined") { clearInterval(census); try { CENSUS.push(() => " [webdev:r=" + r + "]"); } catch (_) {} }
    else if (++tries > 150) clearInterval(census);
  }, 200);
  const sleep = ms => new Promise(f => setTimeout(f, ms));
  (async () => {
    let gen = null;
    for (;;) {
      try {
        const res = await fetch("/__dev/reload" + (gen === null ? "" : "?since=" + gen), { cache: "no-store" });
        if (!res.ok) throw new Error("HTTP " + res.status);
        const g = (await res.text()).trim();
        if (gen !== null && g !== gen) {
          console.info("[web-dev] reload: generation " + gen + " -> " + g);
          sessionStorage.setItem(KEY, String(r + 1));
          location.reload();
          return;
        }
        gen = g;
      } catch (_) { await sleep(1000); }   // server restarting: retry
    }
  })();
})();
