/* tests/web-e2e/workspaces.js — web build: the Workspaces core plugin (#94 named layouts) on OPFS
   (goal wasm-wsm). Test-only: injected into a COPY of dist by the box harness (busybox httpd on
   127.0.0.1 + WebKitGTK MiniBrowser, OPFS features on, fresh profile = empty OPFS).
   Drives the app's own Workspaces UI (the Manage modal: name + Save, row name = Load, pencil =
   Rename, bin = Delete) and reads ground truth from the backend (wsm_list / wsm_get) AND the bytes
   in OPFS (vault/.obsidian/workspaces.json).
   Phase 1: seed 3 notes; layout A = one pane on Alpha -> save "w1"; layout B = Beta + a split down
   -> save "w2"; list shows both (backend + modal rows); load w1 restores A; rename w2 -> w3; delete
   w1; then location.reload().
   Phase 2 (sessionStorage marks it): after the reload the list is exactly [w3] from OPFS, w3 is
   byte-equal to what w2 held, workspaces.json in OPFS says the same, and loading w3 restores B.
   Report lines k=v POSTed to /cgi-bin/r (appended per POST); the last line is VERDICT=PASS | FAIL. */
(function () {
  "use strict";
  const KEY = "e2e-wsm";
  const R = [], bad = [];
  const rep = (k, v) => R.push(k + "=" + String(v).replace(/\n/g, " | ").slice(0, 800));
  const ok = (name, cond, detail) => { rep(name, (cond ? "ok" : "FAIL") + (detail !== undefined ? " " + detail : "")); if (!cond) bad.push(name); return !!cond; };
  const send = () => fetch("/cgi-bin/r", { method: "POST", body: R.join("\n") }).catch(() => {});
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const enc = s => new TextEncoder().encode(s);
  const inv = (c, a) => window.__TAURI__.core.invoke(c, a || {});
  async function until(fn, ms) { const t = Date.now() + (ms || 15000); for (;;) { let v; try { v = await fn(); } catch (_) {} if (v) return v; if (Date.now() > t) return null; await sleep(250); } }
  async function opfsText(path) {       // vault-relative; null if missing
    try {
      let d = await navigator.storage.getDirectory();
      const parts = ("vault/" + path).split("/"), leaf = parts.pop();
      for (const p of parts) d = await d.getDirectoryHandle(p);
      return await (await (await d.getFileHandle(leaf)).getFile()).text();
    } catch (_) { return null; }
  }
  /* the layout as the user sees it: split axes + every pane's tabs and its active tab (main.js state) */
  const shape = n => n.children ? { d: n.dir, c: n.children.map(shape) } : { t: n.tabs.map(t => t.name), a: curOf(n) };
  const fp = () => JSON.stringify(shape(state.root));
  const names = async () => (await inv("wsm_list")).names.slice().sort().join(",");
  const click = el => { if (!el) throw new Error("missing element"); el.click(); };
  async function modal() { wsmClose(); await wsmOpenModal(false); return until(() => !$("wsmbox").hidden, 5000); }
  async function saveAs(n) {
    await modal();
    $("wsmname").value = n; $("wsmname").dispatchEvent(new Event("input"));
    const s0 = wsmSaves; click($("wsmsave"));
    return until(() => wsmSaves > s0 && wsmNames.includes(n), 10000);
  }
  const row = n => document.querySelector('#wsmlist .wsmrow[data-name="' + n + '"]');
  async function booted() {
    const b = await until(() => document.querySelector("#tree") && window.__OS_WEB && window.__TAURI__ && typeof state !== "undefined" && state && document.querySelector("#main .pane, .cm-editor"), 90000);
    if (b) { await window.__OS_WEB.ready; await sleep(1500); }
    return b;
  }
  const errsZero = () => ok("errors-zero", document.documentElement.getAttribute("data-os-web-errors") === "0",
    document.documentElement.getAttribute("data-os-web-errors") + " " + ((document.getElementById("os-web-errors") || {}).textContent || ""));
  const finish = async () => {
    rep("VERDICT", bad.length ? "FAIL " + bad.join(",") : "PASS");
    document.title = "E2E " + R[R.length - 1].slice(0, 200);
    sessionStorage.removeItem(KEY);
    await send();
  };

  (async () => {
    const st = JSON.parse(sessionStorage.getItem(KEY) || "null");
    try {
      if (!ok(st ? "P2-boot" : "boot", await booted())) throw new Error("app did not boot");
      if (!st) {
        /* ---- phase 1 ---- */
        rep("errors-at-boot", document.documentElement.getAttribute("data-os-web-errors"));
        const ir = await window.__OS_WEB.importFiles([
          { path: "Alpha.md", bytes: enc("# Alpha\n") }, { path: "Beta.md", bytes: enc("# Beta\n") }, { path: "Gamma.md", bytes: enc("# Gamma\n") },
        ], false);
        rep("seed", JSON.stringify(ir).slice(0, 200));
        ok("seed-indexed", await until(async () => (await inv("list_notes")).includes("Gamma"), 10000));
        ok("empty-list", (await names()) === "", await names());
        // layout A: one pane on Alpha
        await openInTab("Alpha");
        const fpA = fp(); rep("fpA", fpA);
        ok("A-one-pane", groups().length === 1 && fpA.includes('"a":"Alpha"'), fpA);
        ok("save-w1", await saveAs("w1"));
        ok("w1-in-opfs", /"w1"/.test(await opfsText(".obsidian/workspaces.json") || ""));
        // layout B: Beta + a split down (2 panes)
        await openInTab("Beta");
        await splitGroup(state.focused || groups()[0], "col", (state.focused || groups()[0]).active);
        await openInTab("Gamma");
        const fpB = fp(); rep("fpB", fpB);
        ok("B-differs", groups().length === 2 && fpB !== fpA, fpB);
        ok("save-w2", await saveAs("w2"));
        // list shows both: backend, OPFS file and the modal rows
        ok("list-both", (await names()) === "w1,w2", await names());
        const f2 = JSON.parse(await opfsText(".obsidian/workspaces.json") || "{}");
        ok("opfs-both", f2.workspaces && Object.keys(f2.workspaces).sort().join(",") === "w1,w2" && f2.active === "w2", JSON.stringify(f2).slice(0, 200));
        await modal();
        ok("modal-rows", !!row("w1") && !!row("w2") && document.querySelectorAll("#wsmlist .wsmrow").length === 2);
        // load w1 (click its row name) -> layout A again
        const l0 = wsmLoadsN; click(row("w1").querySelector(".wsmname"));
        ok("load-w1", await until(() => wsmLoadsN > l0 && wsmActive === "w1", 10000));
        await sleep(500);
        ok("load-restores-A", fp() === fpA, fp());
        ok("active-w1", (await inv("wsm_list")).active === "w1");
        const w2 = JSON.stringify(await inv("wsm_get", { name: "w2" }));
        // rename w2 -> w3 (pencil, type, Enter)
        await modal();
        click(row("w2").querySelector(".wsmrn"));
        const inp = await until(() => document.querySelector("#wsmlist input.wsmren"), 5000);
        ok("rename-input", !!inp);
        if (inp) {
          inp.value = "w3";
          inp.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
        }
        ok("rename-w3", await until(async () => (await names()) === "w1,w3", 10000), await names());
        ok("rename-keeps-layout", JSON.stringify(await inv("wsm_get", { name: "w3" })) === w2);
        ok("rename-old-gone", (await inv("wsm_get", { name: "w2" })) === null);
        // delete w1 (bin)
        await modal();
        click(row("w1").querySelector(".wsmdel"));
        ok("delete-w1", await until(async () => (await names()) === "w3", 10000), await names());
        await until(() => !row("w1"), 3000);
        ok("delete-row-gone", !row("w1") && !!row("w3"));
        wsmClose();
        errsZero();
        sessionStorage.setItem(KEY, JSON.stringify({ fpB, w2 }));
        rep("phase1", "done, reloading");
        await send();
        location.reload();
        return;
      }
      /* ---- phase 2: after the reload, everything comes back from OPFS ---- */
      ok("P2-list", await until(async () => (await names()) === "w3", 10000), await names());
      ok("P2-ui-list", await until(() => wsmNames.join(",") === "w3", 10000), wsmNames.join(","));
      ok("P2-w3-bytes", JSON.stringify(await inv("wsm_get", { name: "w3" })) === st.w2);
      ok("P2-w1-gone", (await inv("wsm_get", { name: "w1" })) === null);
      const f = JSON.parse(await opfsText(".obsidian/workspaces.json") || "{}");
      ok("P2-opfs", f.workspaces && Object.keys(f.workspaces).join(",") === "w3", JSON.stringify(f).slice(0, 200));
      const l0 = wsmLoadsN;
      await wsmLoad("w3");
      ok("P2-load-w3", wsmLoadsN > l0 && wsmActive === "w3");
      await sleep(500);
      ok("P2-restores-B", fp() === st.fpB, fp() + " vs " + st.fpB);
      errsZero();
    } catch (e) { ok("exception", false, (e && e.stack) || e); }
    await finish();
  })();
})();
