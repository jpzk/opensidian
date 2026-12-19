/* tests/web-e2e/themes.js — web build: vault CSS themes + snippets on OPFS (goal wasm-gaps).
   Test-only: injected into a COPY of dist by the box harness (busybox httpd on 127.0.0.1 + WebKitGTK
   MiniBrowser, OPFS features on, fresh profile = empty OPFS). The harness replaces __LPORT__ with the
   port of a raw TCP listener on 127.0.0.1 (busybox tcpsvd) that logs EVERY connection: the remote
   @import / url() / @font-face / mask urls below all point at it, and the harness fails the test if
   the listener saw a single connection while the page ran (its own control connection before the
   browser starts proves the listener logs).
   Phases (sessionStorage carries the phase and the failures across location.reload()):
   S  seed: import a vault with theme "E2E Ink" (manifest + theme.css with a mask declaration),
      snippets e2e-red + e2e-remote, a broken theme dir; reload (boot scans .obsidian like a vault entry)
   P1 the scan lists exactly what the predicate allows; pick the theme through the settings route
      (chooseVaultTheme) -> #vault-theme painted, mask stripped by the shared sanitizer, computed style
      moves, appearance.json cssTheme in OPFS; toggle e2e-red on/off/on through the settings route
      (toggleSnippet) -> a real computed colour moves each time and enabledCssSnippets follows in OPFS;
      enable e2e-remote -> its local rules apply, its remote loads are CSP violations, no resource entry;
      reload
   P2 after reload: theme + both snippets painted from OPFS; toggle e2e-red OFF; reload
   P3 after reload: e2e-red stays off, theme + e2e-remote still on; zero listener hits (harness).
   Report lines k=v POSTed to /cgi-bin/r; the last line is VERDICT=PASS | FAIL <checks>. */
(function () {
  "use strict";
  const KEY = "e2e-themes", LP = "__LPORT__";
  const st0 = JSON.parse(sessionStorage.getItem(KEY) || "null") || { phase: "S", bad: [] };
  const R = [], bad = st0.bad.slice();
  const rep = (k, v) => R.push(st0.phase + "-" + k + "=" + String(v).replace(/\n/g, " | ").slice(0, 800));
  const ok = (name, cond, detail) => { rep(name, (cond ? "ok" : "FAIL") + (detail !== undefined ? " " + detail : "")); if (!cond) bad.push(st0.phase + "-" + name); return !!cond; };
  const send = () => fetch("/cgi-bin/r", { method: "POST", body: R.join("\n") }).catch(() => {});
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const enc = s => new TextEncoder().encode(s);
  const inv = (c, a) => window.__TAURI__.core.invoke(c, a || {});
  // CSP violations for the listener's origin: registered before any app script runs
  const viol = [];
  document.addEventListener("securitypolicyviolation", e => { if (String(e.blockedURI || "").includes(":" + LP)) viol.push((e.violatedDirective || e.effectiveDirective) + " " + e.blockedURI); });
  async function until(fn, ms) { const t = Date.now() + (ms || 15000); for (;;) { let v; try { v = await fn(); } catch (_) {} if (v) return v; if (Date.now() > t) return null; await sleep(250); } }
  async function opfsText(path) {
    try {
      let d = await navigator.storage.getDirectory();
      const parts = ("vault/" + path).split("/"), leaf = parts.pop();
      for (const p of parts) d = await d.getDirectoryHandle(p);
      return await (await (await d.getFileHandle(leaf)).getFile()).text();
    } catch (_) { return null; }
  }
  const appearance = async () => { try { return JSON.parse(await opfsText(".obsidian/appearance.json") || "{}"); } catch (_) { return { unparsable: true }; } };
  const cssVar = n => getComputedStyle(document.body).getPropertyValue(n).trim();
  function probe(cls) {
    let el = document.querySelector("." + cls);
    if (!el) { el = document.createElement("div"); el.className = cls; el.textContent = "e2e"; document.body.appendChild(el); }
    return el;
  }
  const redOn = () => getComputedStyle(probe("e2e-red-probe")).color === "rgb(200, 0, 0)";
  const snipEl = l => document.querySelector('style[data-snip="' + l + '"]');
  const remoteEntries = () => performance.getEntriesByType("resource").filter(e => e.name.includes(":" + LP)).map(e => e.name);
  async function booted() {
    const b = await until(() => document.querySelector("#tree") && window.__OS_WEB && window.__TAURI__ && typeof state !== "undefined" && state && document.querySelector("#main .pane, .cm-editor"), 90000);
    if (b) { await window.__OS_WEB.ready; await sleep(2000); }
    return b;
  }
  const errsZero = () => ok("errors-zero", document.documentElement.getAttribute("data-os-web-errors") === "0",
    document.documentElement.getAttribute("data-os-web-errors") + " " + ((document.getElementById("os-web-errors") || {}).textContent || ""));
  async function next(phase, extra) {
    sessionStorage.setItem(KEY, JSON.stringify(Object.assign({ phase, bad }, extra || {})));
    rep("next", phase + ", reloading");
    await send();
    location.reload();
  }
  async function finish() {
    R.push("VERDICT=" + (bad.length ? "FAIL " + bad.join(",") : "PASS"));
    document.title = "E2E " + R[R.length - 1].slice(0, 200);
    sessionStorage.removeItem(KEY);
    await send();
  }
  const R_URL = p => "http://127.0.0.1:" + LP + "/" + p;
  const THEME_CSS = "body.theme-dark, body.theme-light { --background-primary: rgb(12, 34, 56); }\n"
    + "body { --e2e-theme: ink; }\n"
    + ".e2e-mk-probe { -webkit-mask-image: url(\"" + R_URL("e2e-mk.svg") + "\"); mask: url(\"" + R_URL("e2e-mk2.svg") + "\"); }\n";
  const RED_CSS = "body { --e2e-snip-a: on; }\n.e2e-red-probe { color: rgb(200, 0, 0); }\n";
  const REMOTE_CSS = "@import url(\"" + R_URL("e2e-import.css") + "\");\n"
    + "@import url(\"https://127.0.0.1:" + LP + "/e2e-import-tls.css\");\n"
    + "@font-face { font-family: \"E2E Remote\"; src: url(\"" + R_URL("e2e-font.woff2") + "\"); }\n"
    + "body { --e2e-snip-b: on; }\n"
    + ".e2e-remote-probe { width: 20px; height: 20px; font-family: \"E2E Remote\", sans-serif; background-image: url(\"" + R_URL("e2e-bg.png") + "\"); }\n";

  (async () => {
    try {
      if (!ok("boot", await booted())) throw new Error("app did not boot");
      probe("e2e-remote-probe"); probe("e2e-mk-probe");
      if (st0.phase === "S") {
        rep("errors-at-boot", document.documentElement.getAttribute("data-os-web-errors"));
        const ir = await window.__OS_WEB.importFiles([
          { path: "Note.md", bytes: enc("# Note\n\nthemed text\n") },
          { path: ".obsidian/themes/E2E Ink/manifest.json", bytes: enc('{"name":"E2E Ink","version":"1.0.0","minAppVersion":"1.0.0","author":"e2e"}') },
          { path: ".obsidian/themes/E2E Ink/theme.css", bytes: enc(THEME_CSS) },
          { path: ".obsidian/themes/Broken/manifest.json", bytes: enc('{"name":"NotBroken"}') },
          { path: ".obsidian/themes/Broken/theme.css", bytes: enc("body{--e2e-broken:1}") },
          { path: ".obsidian/snippets/e2e-red.css", bytes: enc(RED_CSS) },
          { path: ".obsidian/snippets/e2e-remote.css", bytes: enc(REMOTE_CSS) },
        ], false);
        rep("seed", JSON.stringify(ir).slice(0, 300));
        ok("seed-opfs", (await opfsText(".obsidian/snippets/e2e-remote.css")) === REMOTE_CSS);
        return next("P1");
      }
      if (st0.phase === "P1") {
        const scan = await inv("themes_scan");
        ok("scan-listed", JSON.stringify(scan.listed) === '["E2E Ink"]', JSON.stringify(scan));
        ok("scan-excluded", scan.excluded.length === 1 && scan.excluded[0].message === 'theme Broken: name "NotBroken" != directory "Broken"', JSON.stringify(scan.excluded));
        ok("snippets-scan", JSON.stringify(await inv("snippets_scan")) === '["e2e-red","e2e-remote"]');
        ok("theme-off-before", cssVar("--e2e-theme") === "" && !document.getElementById("vault-theme"), cssVar("--e2e-theme"));
        // pick the theme: the settings control's route
        await chooseVaultTheme("E2E Ink");
        const vt = await until(() => document.getElementById("vault-theme"), 5000);
        ok("theme-element", !!vt);
        ok("theme-computed", await until(() => cssVar("--e2e-theme") === "ink", 5000), cssVar("--e2e-theme"));
        ok("theme-sanitized-mask", vt && !/mask/i.test(vt.textContent) && /--e2e-theme/.test(vt.textContent), vt && vt.textContent.length + "B");
        ok("theme-mask-probe-clean", getComputedStyle(probe("e2e-mk-probe")).webkitMaskImage in { none: 1, "": 1, undefined: 1 }, String(getComputedStyle(probe("e2e-mk-probe")).webkitMaskImage));
        ok("theme-bridge", !!document.getElementById("vault-bridge") && /--background-primary/.test(document.getElementById("vault-bridge").textContent));
        rep("body-bg", getComputedStyle(document.body).backgroundColor);
        ok("theme-opfs", (await appearance()).cssTheme === "E2E Ink", JSON.stringify(await appearance()));
        ok("get-css-theme", (await inv("get_css_theme")) === "E2E Ink");
        // snippet e2e-red: on / off / on, a real computed colour each time + the OPFS record
        ok("red-off-before", !redOn() && cssVar("--e2e-snip-a") === "");
        await toggleSnippet("e2e-red");
        ok("red-on", await until(() => redOn() && cssVar("--e2e-snip-a") === "on" && snipEl("e2e-red"), 5000), getComputedStyle(probe("e2e-red-probe")).color);
        ok("red-on-opfs", JSON.stringify((await appearance()).enabledCssSnippets) === '["e2e-red"]', JSON.stringify(await appearance()));
        await toggleSnippet("e2e-red");
        ok("red-off", await until(() => !redOn() && cssVar("--e2e-snip-a") === "" && !snipEl("e2e-red"), 5000), getComputedStyle(probe("e2e-red-probe")).color);
        ok("red-off-opfs", JSON.stringify((await appearance()).enabledCssSnippets) === "[]", JSON.stringify(await appearance()));
        await toggleSnippet("e2e-red");
        ok("red-on-again", await until(() => redOn() && snipEl("e2e-red"), 5000));
        // snippet e2e-remote: local rules apply, remote urls never load (CSP), no resource entry
        await toggleSnippet("e2e-remote");
        ok("remote-local-rules", await until(() => cssVar("--e2e-snip-b") === "on", 5000), cssVar("--e2e-snip-b"));
        const re = snipEl("e2e-remote");
        rep("remote-element-css", re ? re.textContent.replace(/\s+/g, " ").slice(0, 300) : "missing");
        ok("remote-same-bytes-as-desktop", re && re.textContent === (await inv("snippet_css", { label: "e2e-remote" })).css);
        probe("e2e-remote-probe").style.outline = "1px solid"; // force style + font resolution
        await sleep(3000);
        ok("remote-csp-violations", viol.length >= 1, viol.length + " " + viol.slice(0, 6).join(" ; "));
        ok("remote-no-resource-entry", remoteEntries().length === 0, remoteEntries().join(","));
        ok("both-opfs", JSON.stringify((await appearance()).enabledCssSnippets) === '["e2e-red","e2e-remote"]', JSON.stringify(await appearance()));
        errsZero();
        return next("P2");
      }
      if (st0.phase === "P2") {
        ok("theme-persisted", await until(() => cssVar("--e2e-theme") === "ink" && document.getElementById("vault-theme"), 10000), cssVar("--e2e-theme"));
        ok("vault-theme-var", typeof vaultTheme !== "undefined" && vaultTheme === "E2E Ink");
        ok("red-persisted", await until(() => redOn() && snipEl("e2e-red"), 10000));
        ok("remote-persisted", await until(() => cssVar("--e2e-snip-b") === "on", 10000));
        await toggleSnippet("e2e-red");
        ok("red-off-p2", await until(() => !redOn() && !snipEl("e2e-red"), 5000));
        ok("red-off-p2-opfs", JSON.stringify((await appearance()).enabledCssSnippets) === '["e2e-remote"]', JSON.stringify(await appearance()));
        await sleep(2000);
        ok("p2-no-resource-entry", remoteEntries().length === 0, remoteEntries().join(","));
        rep("p2-csp-violations", viol.length);
        errsZero();
        return next("P3");
      }
      if (st0.phase === "P3") {
        ok("theme-still", await until(() => cssVar("--e2e-theme") === "ink", 10000));
        ok("remote-still", await until(() => cssVar("--e2e-snip-b") === "on", 10000));
        await sleep(1500);
        ok("red-off-persisted", !redOn() && !snipEl("e2e-red") && cssVar("--e2e-snip-a") === "", getComputedStyle(probe("e2e-red-probe")).color);
        ok("p3-snippets-enabled", JSON.stringify(await inv("snippets_enabled")) === '["e2e-remote"]');
        await sleep(2000);
        ok("p3-no-resource-entry", remoteEntries().length === 0, remoteEntries().join(","));
        rep("p3-csp-violations", viol.length);
        errsZero();
      }
    } catch (e) { ok("exception", false, (e && e.stack) || e); }
    await finish();
  })();
})();
