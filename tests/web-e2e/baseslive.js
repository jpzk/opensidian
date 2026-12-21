/* tests/web-e2e/baseslive.js — Bases P6 (SPEC §5 P6 acceptance 3): the bases-live phase (harness 996-baseslive,
   SPEC §6.3 + D-5 + E2E-4) rerun on the WEB build, plus D-1 (0 requests before consent) and "bases_selftest is
   debug-only". Test-only: injected into a COPY of a RELEASE dist by the box harness (busybox httpd on 127.0.0.1 +
   WebKitGTK MiniBrowser, OPFS features on, fresh profile = empty OPFS). __LPORT__ = a raw TCP listener the harness
   starts and counts: any connection from the page after the control hit fails the run (D-1).
   On the web the vault's only other writers are this origin's other tabs. An "external" change here is exactly
   what another tab does: the bytes land in OPFS outside this page's backend (written below with the File System
   API), then the change JSON goes out on the BroadcastChannel "opensidian-vault" (the shim's share()); this page's
   shim reindexes and emits vault-changed -> bases.js re-queries, or re-applies the open .base itself (D-5).
   The in-app step edits a note in this page's editor; the base must follow, and this page must broadcast the
   write to the other tabs (captured on a second channel object).
   Fixture (= the desktop phase): L/a..e.md status todo + Home.md + live.base:
     view All = file.inFolder("L") AND (status == "todo" OR not a note), sorted by file name; view Second.
     e.md also has cover: http://127.0.0.1:__LPORT__/cover.png; formulas img = image(cover) and
     img2 = image("http://127.0.0.1:__LPORT__/f-img.png") are columns -> remote image cells, grant off.
   Steps (report BASESLIVE-<step>=ok <ms> <evidence>): in-app-edit, external-edit, external-create (note + non-md),
   external-delete, rename (no transient duplicate row, SEM-13), folder-move, external-base-write (filter / invalid
   YAML -> banner / restore, view kept, 3 re-applies), sort-vs-external, view-removed (UI-58), d1-remote
   (placeholders, 0 remote <img>), selftest-release (bases_selftest rejected in a release build).
   Budgets as the desktop phase: external <= 1500 ms, in-app <= 3000 ms. Report lines k=v POSTed to /cgi-bin/r;
   the last line is VERDICT=PASS | FAIL <checks>. */
(function () {
  "use strict";
  if (window.top !== window) return;
  const R = [], bad = [];
  const rep = (k, v) => R.push(k + "=" + String(v).replace(/\n/g, " | ").slice(0, 1500));
  const ok = (name, cond, detail) => { rep(name, (cond ? "ok" : "FAIL") + (detail !== undefined ? " " + detail : "")); if (!cond) bad.push(name); return !!cond; };
  const send = () => fetch("/cgi-bin/r", { method: "POST", body: R.join("\n") }).catch(() => {});
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const enc = s => new TextEncoder().encode(s);
  const inv = (c, a) => window.__TAURI__.core.invoke(c, a || {});
  const now = () => performance.now();
  const U = "http://127.0.0.1:__LPORT__";
  const P = "live.base";
  async function until(fn, ms, step) { const t = Date.now() + (ms || 15000); for (;;) { let v; try { v = await fn(); } catch (_) {} if (v) return v; if (Date.now() > t) return null; await sleep(step || 50); } }

  /* ---- probe: the [bases:] / [bsx:] tokens of the open base (the census the desktop phase reads) */
  const census = () => { try { return (typeof BASES !== "undefined" && BASES && BASES.views.size) ? BASES.census() : ""; } catch (e) { return "err " + e.message; } };
  const tok = () => { const m = census().match(/\[bases:live\.base,([^\]]*)\]/); return m ? ["live.base"].concat(m[1].split(",")) : null; };
  const f = n => { const t = tok(); return t ? t[n - 1] : undefined; };              // 1-based like bs_f
  const xf = k => { const m = census().match(/\[bsx:live\.base\|([^\]]*)\]/); if (!m) return ""; for (const p of m[1].split("|")) if (p.startsWith(k + "=")) return p.slice(k.length + 1); return ""; };
  const count = n => f(3) === String(n);
  const errIs = () => f(7) === "err";
  const rowsStart = s => (xf("rows") + ";").startsWith(s + ";");
  async function wait(step, budget, cond, t0) {
    const r = await until(() => cond(), budget + 3000, 25);
    const ms = Math.round(now() - t0);
    if (!r) { ok("BASESLIVE-" + step, false, "not reached within " + (budget + 3000) + " ms; [bases:" + (tok() || []).join(",") + "] rows=" + xf("rows")); throw new Error(step); }
    if (ms > budget) { ok("BASESLIVE-" + step, false, "took " + ms + " ms (budget " + budget + ")"); throw new Error(step); }
    return ms;
  }

  /* ---- the other tab: OPFS bytes + its BroadcastChannel message */
  const other = typeof BroadcastChannel === "function" ? new BroadcastChannel("opensidian-vault") : null;
  const heard = [];
  if (other) other.onmessage = e => heard.push(String(e.data));      // what THIS page broadcasts to the other tabs
  const post = c => other.postMessage(JSON.stringify(Object.assign({ added: [], removed: [], modified: [], renamed: [] }, c)));
  async function dir(path, create) {
    let d = await (await navigator.storage.getDirectory()).getDirectoryHandle("vault");
    for (const p of path.split("/").filter(Boolean)) d = await d.getDirectoryHandle(p, { create: !!create });
    return d;
  }
  const split = p => { const i = p.lastIndexOf("/"); return [i < 0 ? "" : p.slice(0, i), p.slice(i + 1)]; };
  async function put(path, text) {
    const [d, n] = split(path), h = await (await dir(d, true)).getFileHandle(n, { create: true });
    const w = await h.createWritable(); await w.write(enc(text)); await w.close();
  }
  async function get(path) { try { const [d, n] = split(path); return await (await (await (await dir(d)).getFileHandle(n)).getFile()).text(); } catch (_) { return null; } }
  async function rm(path) { const [d, n] = split(path); await (await dir(d)).removeEntry(n, { recursive: true }); }
  async function cpTree(from, to) {     // a folder rename as the File System API can do it everywhere: copy + remove
    const src = await dir(from), dst = await dir(to, true);
    for await (const [n, h] of src.entries()) {
      if (h.kind === "directory") await cpTree(from + "/" + n, to + "/" + n);
      else { const w = await (await dst.getFileHandle(n, { create: true })).createWritable(); await w.write(await (await h.getFile()).arrayBuffer()); await w.close(); }
    }
  }
  const note = s => "---\nstatus: " + s + "\n---\n";
  function base(dirn, view, extra) {
    return "formulas:\n  img: 'image(cover)'\n  img2: 'image(\"" + U + "/f-img.png\")'\n" +
      "filters:\n  and:\n    - file.inFolder(\"L\")\n" + (extra ? "    - " + extra + "\n" : "") +
      "views:\n  - type: table\n    name: " + view + "\n    filters:\n      or:\n        - status == \"todo\"\n        - file.ext != \"md\"\n" +
      "    order:\n      - file.name\n      - status\n      - formula.img\n      - formula.img2\n    sort:\n      - property: file.name\n        direction: " + dirn + "\n" +
      "  - type: table\n    name: Second\n    order:\n      - file.name\n";
  }

  (async () => {
    try {
      const b = await until(() => document.querySelector("#tree") && window.__OS_WEB && window.__TAURI__ && typeof state !== "undefined" && state && typeof BASES !== "undefined" && BASES, 120000, 250);
      if (!ok("boot", b)) throw new Error("app did not boot");
      await window.__OS_WEB.ready; await sleep(1500);
      rep("ua", navigator.userAgent);
      rep("tz", Intl.DateTimeFormat().resolvedOptions().timeZone);
      ok("bc", !!other);
      /* Bases is OFF by default (common rules feature flag): turn it on as Settings > Core plugins "Bases" does
         (the desktop phase seeds core-plugins.json "os-bases": true) */
      if (!basesOn()) await BASES.plugin.enable();
      ok("bases-on", await until(() => basesOn(), 5000));

      /* selftest-release: the debug-only corpus command is not in a release build */
      let st = null; try { st = await inv("bases_selftest", { prefix: "0" }); } catch (e) { st = "rejected: " + ((e && e.message) || e); }
      ok("BASESLIVE-selftest-release", typeof st === "string" && /^rejected/.test(st), String(typeof st === "string" ? st : JSON.stringify(st)).slice(0, 160));

      /* seed (import = the shim's own external path) */
      const files = [{ path: "Home.md", bytes: enc("# Home\n") }, { path: P, bytes: enc(base("ASC", "All")) }];
      for (const n of ["a", "b", "c", "d", "e"]) files.push({ path: "L/" + n + ".md", bytes: enc(note("todo") + (n === "e" ? "" : "") + "# " + n + "\n\nbody " + n + "\n") });
      files[files.length - 1].bytes = enc("---\nstatus: todo\ncover: " + U + "/cover.png\n---\n# e\n\nbody e\n");
      rep("seed", JSON.stringify(await window.__OS_WEB.importFiles(files, false)).slice(0, 200));
      ok("seed-indexed", await until(async () => (await inv("list_notes")).includes("L/e"), 10000, 100));

      let lf = null; try { lf = await openBase(P, null, "here"); } catch (e) { rep("open-throw", e && e.message); }
      rep("open-diag", "on=" + basesOn() + " leaf=" + !!lf + " views=" + (BASES.views ? BASES.views.size : "?") + " census=" + census().slice(0, 300));
      if (!tok()) { try { rep("open-direct", JSON.stringify(await inv("bases_open", { path: P, tz: Intl.DateTimeFormat().resolvedOptions().timeZone })).slice(0, 600)); } catch (e) { rep("open-direct", "ERR " + (e && e.message || e)); } }
      ok("open", await until(() => tok() && +f(6) >= 0 && f(7) === "ok", 20000), "[bases:" + (tok() || []).join(",") + "]");
      if (!ok("open-5", count(5) && rowsStart("a;b;c;d;e"), "count " + f(3) + " rows " + xf("rows"))) throw new Error("open");
      const baseTab = fg();

      /* d1-remote: grant off by default; remote image() cells are placeholders, no <img> with a remote src */
      const net = await inv("bases_net_get");
      const ph = xf("ph").split("/"), img = xf("img").split("/");
      ok("BASESLIVE-d1-remote", net && !net.granted && !net.allowed && +ph[0] >= 2 && img[0] === "0",
        "net " + JSON.stringify(net) + " ph=" + xf("ph") + " img=" + xf("img") + " (the listener counts the requests)");

      /* in-app-edit: this page's editor writes c's frontmatter; the open base (background tab) follows */
      heard.length = 0;
      await openInTab("L/c");
      const g = fg();
      await until(() => Ed.cm(g) || (g.editor && g.editor.value.includes("status: todo")), 10000);
      let t0 = now();
      const cm = Ed.cm(g);
      if (cm) { const l = cm.state.doc.line(2); cm.dispatch({ changes: { from: l.to, insert: "x" }, userEvent: "input.type" }); }
      else { const v = g.editor.value, i = v.indexOf("status: todo") + "status: todo".length; g.editor.value = v.slice(0, i) + "x" + v.slice(i); g.editor.dispatchEvent(new Event("input", { bubbles: true })); }
      let ms = await wait("in-app-edit", 3000, () => count(4), t0);
      const onDisk = await until(async () => /^status: todox$/m.test(await get("L/c.md") || ""), 5000);
      const told = await until(() => heard.some(h => /"modified":\[[^\]]*"L\/c"/.test(h)), 5000);
      ok("BASESLIVE-in-app-edit", onDisk && told, ms + " ms: c status todox -> count 4; c.md in OPFS " + !!onDisk + "; broadcast to other tabs " + (heard[0] || "-").slice(0, 160));
      await closeTab(g, g.active);
      ok("base-tab-back", await until(() => tok(), 5000), "[bases:" + (tok() || []).join(",") + "]");

      /* external-edit */
      t0 = now(); await put("L/d.md", note("done") + "# d\n\nbody d\n"); post({ modified: ["L/d"] });
      ms = await wait("external-edit", 1500, () => count(3), t0);
      ok("BASESLIVE-external-edit", true, ms + " ms: d status done -> count 3, rows " + xf("rows"));

      /* external-create: a note, then a non-md file */
      t0 = now(); await put("L/f.md", note("todo") + "# f\n"); post({ added: ["L/f"] });
      const m1 = await wait("external-create", 1500, () => count(4), t0);
      t0 = now(); await put("L/g.txt", "plain\n"); post({ files: { added: ["L/g.txt"], removed: [], modified: [], renamed: [] } });
      ms = await wait("external-create", 1500, () => count(5), t0);
      ok("BASESLIVE-external-create", (";" + xf("rows") + ";").includes(";g.txt;"), "f.md " + m1 + " ms, g.txt (non-md) " + ms + " ms -> count 5, rows " + xf("rows"));

      /* external-delete */
      t0 = now(); await rm("L/f.md"); post({ removed: ["L/f"] });
      ms = await wait("external-delete", 1500, () => count(4), t0);
      ok("BASESLIVE-external-delete", true, ms + " ms: f.md removed -> count 4");

      /* rename a -> z: moves to the end; the count never exceeds 4 meanwhile (SEM-13) */
      let max = 0; t0 = now();
      await put("L/z.md", await get("L/a.md")); await rm("L/a.md"); post({ renamed: [["L/a", "L/z"]] });
      const rr = await until(() => { const c = +f(3); if (c > max) max = c; return /^b;.*;z$/.test(xf("rows")); }, 4500, 10);
      ms = Math.round(now() - t0);
      ok("BASESLIVE-rename", rr && ms <= 1500 && max <= 4, ms + " ms: a -> z, rows " + xf("rows") + ", max count seen " + max);

      /* folder-move L -> L2 empties the view; back fills it */
      t0 = now(); await cpTree("L", "L2"); await rm("L"); post({ renamed: [["L/b", "L2/b"], ["L/c", "L2/c"], ["L/d", "L2/d"], ["L/e", "L2/e"], ["L/z", "L2/z"]] });
      const fm1 = await wait("folder-move", 1500, () => count(0), t0);
      t0 = now(); await cpTree("L2", "L"); await rm("L2"); post({ renamed: [["L2/b", "L/b"], ["L2/c", "L/c"], ["L2/d", "L/d"], ["L2/e", "L/e"], ["L2/z", "L/z"]] });
      ms = await wait("folder-move", 1500, () => count(4), t0);
      ok("BASESLIVE-folder-move", true, "L -> L2 " + fm1 + " ms (0 rows), back " + ms + " ms (4 rows)");

      /* external-base-write (D-5): + filter, invalid YAML -> banner, restore; same view, 3 re-applies */
      const re0 = +f(8);
      const bw = { files: { added: [], removed: [], modified: [P], renamed: [] } };
      t0 = now(); await put(P, base("ASC", "All", 'file.name != "b"')); post(bw);
      const b1 = await wait("external-base-write", 1500, () => count(3), t0);
      const kept = f(2) === "All";
      t0 = now(); await put(P, "filters:\n  and: [\nviews: {{{\n"); post(bw);
      const b2 = await wait("external-base-write", 1500, () => errIs(), t0);
      t0 = now(); await put(P, base("ASC", "All")); post(bw);
      ms = await wait("external-base-write", 1500, () => count(4) && f(7) === "ok", t0);
      const re1 = +f(8);
      ok("BASESLIVE-external-base-write", kept && re1 >= re0 + 3, "+filter " + b1 + " ms (3 rows), invalid " + b2 + " ms (banner), restore " + ms + " ms (4 rows), view All kept " + kept + ", reapplied " + re0 + " -> " + re1);

      /* sort-vs-external */
      t0 = now(); await put(P, base("DESC", "All")); post(bw);
      ms = await wait("sort-vs-external", 1500, () => rowsStart("z;g.txt;e"), t0);
      ok("BASESLIVE-sort-vs-external", true, ms + " ms: sort DESC in OPFS -> rows " + xf("rows"));

      /* view-removed (UI-58) */
      t0 = now(); await put(P, base("ASC", "Renamed")); post(bw);
      ms = await wait("view-removed", 1500, () => f(2) === "Renamed" && f(9) === "miss", t0);
      ok("BASESLIVE-view-removed", true, ms + " ms: All renamed away -> first view Renamed + notice [bases:" + tok().join(",") + "]");

      /* D-1 after all the re-queries: still placeholders, still no remote <img> */
      ok("d1-end", xf("img").split("/")[0] === "0" && +xf("ph").split("/")[0] >= 1, "ph=" + xf("ph") + " img=" + xf("img"));
      void baseTab;
    } catch (e) { if (!bad.length) ok("run", false, (e && e.stack) || e); rep("census", census().slice(0, 600)); }
    ok("errors-zero", document.documentElement.getAttribute("data-os-web-errors") === "0",
      document.documentElement.getAttribute("data-os-web-errors") + " " + ((document.getElementById("os-web-errors") || {}).textContent || "").slice(0, 300));
    rep("VERDICT", bad.length ? "FAIL " + bad.join(",") : "PASS");
    document.title = "E2E " + R[R.length - 1].slice(0, 200);
    await send();
  })();
})();
