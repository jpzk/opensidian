/* tests/web-e2e/basesselftest.js — Bases P6 (SPEC §5 P6 acceptance 2): the §6.1 corpus runner IN THE BROWSER.
   Test-only: injected into a COPY of a DEBUG dist (scripts/web-build.sh --debug: the bases_selftest dispatch
   command and the embedded corpus exist only with debug_assertions) by the box harness (busybox httpd on
   127.0.0.1 + WebKitGTK MiniBrowser, fresh profile). After the app boots it invokes bases_selftest {prefix:"0"}
   through the same window.__TAURI__.core.invoke the UI uses -> crates/web dispatch -> opensidian_core::bases::corpus
   (the desktop tests/bases_corpus.rs runner, not a copy) over the 124 fmt cases, all inside the wasm.
   PASS iff total = 124 and passed = 124 and no failure is listed. Report lines k=v POSTed to /cgi-bin/r;
   the last line is VERDICT=PASS | FAIL <checks>. */
(function () {
  "use strict";
  const R = [], bad = [];
  const rep = (k, v) => R.push(k + "=" + String(v).replace(/\n/g, " | ").slice(0, 1500));
  const ok = (name, cond, detail) => { rep(name, (cond ? "ok" : "FAIL") + (detail !== undefined ? " " + detail : "")); if (!cond) bad.push(name); return !!cond; };
  const send = () => fetch("/cgi-bin/r", { method: "POST", body: R.join("\n") }).catch(() => {});
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  (async () => {
    try {
      let booted = false;
      for (let i = 0; i < 120; i++) {
        if (document.querySelector("#tree") && window.__TAURI__ && document.documentElement.getAttribute("data-os-web-errors") !== null) { booted = true; break; }
        await sleep(1000);
      }
      ok("boot", booted);
      rep("ua", navigator.userAgent);
      rep("wasm", typeof WebAssembly);
      const t0 = performance.now();
      const r = await window.__TAURI__.core.invoke("bases_selftest", { prefix: "0" });
      rep("ms", Math.round(performance.now() - t0));
      rep("files-embedded", r.files);
      ok("total-124", r.total === 124, r.total);
      ok("passed-124", r.passed === 124, r.passed + "/" + r.total);
      ok("no-failures", Array.isArray(r.failed) && r.failed.length === 0, (r.failed || []).map(f => f.id).join(" "));
      for (const f of (r.failed || []).slice(0, 10)) rep("fail-" + f.id, f.diff);
      rep("SELFTEST", r.passed + "/" + r.total);
      ok("errors-zero", document.documentElement.getAttribute("data-os-web-errors") === "0", document.documentElement.getAttribute("data-os-web-errors"));
    } catch (e) { ok("invoke", false, (e && e.message) || e); }
    rep("VERDICT", bad.length ? "FAIL " + bad.join(" ") : "PASS");
    document.title = "E2E " + R[R.length - 1];
    await send();
  })();
})();
