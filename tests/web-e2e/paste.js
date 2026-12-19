/* tests/web-e2e/paste.js — web build: paste an image into a note (gh-paste #19) on OPFS (goal wasm-gaps).
   Test-only: injected into a COPY of dist by the box harness (busybox httpd on 127.0.0.1 + WebKitGTK
   MiniBrowser, OPFS features on, fresh profile = empty OPFS). The paste is a SYNTHETIC ClipboardEvent
   carrying a real PNG File (canvas.toBlob) dispatched at the open editor: the same event shape the
   browser hands the page for a clipboard image, through the UNCHANGED UI path (ui/editor.js CM6 paste
   handler -> ui/main.js attachPaste -> invoke paste_image -> the embed at the cursor).
   Phase 1: seed app.json attachmentFolderPath "assets" + a note; open it; paste -> a file
   "assets/Pasted image <14 digits>.png" in OPFS, byte-equal to the clipboard PNG; ![[...]] inserted and
   saved; list_images knows it; the image RENDERS (reading view <img data-web-media> naturalWidth > 0);
   a fake PNG (wrong magic) is refused with the desktop sentence and writes nothing; reload.
   An SVG gets a data: URL (opaque origin), a PNG a blob:.
   Phase 2: the file, the link and the render survive the reload.
   Report lines k=v POSTed to /cgi-bin/r; the last line is VERDICT=PASS | FAIL <checks>. */
(function () {
  "use strict";
  const KEY = "e2e-paste";
  const st0 = JSON.parse(sessionStorage.getItem(KEY) || "null") || { phase: "P1", bad: [] };
  const R = [], bad = st0.bad.slice();
  const rep = (k, v) => R.push(st0.phase + "-" + k + "=" + String(v).replace(/\n/g, " | ").slice(0, 800));
  const ok = (name, cond, detail) => { rep(name, (cond ? "ok" : "FAIL") + (detail !== undefined ? " " + detail : "")); if (!cond) bad.push(st0.phase + "-" + name); return !!cond; };
  const send = () => fetch("/cgi-bin/r", { method: "POST", body: R.join("\n") }).catch(() => {});
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const enc = s => new TextEncoder().encode(s);
  const inv = (c, a) => window.__TAURI__.core.invoke(c, a || {});
  const NOTE = "line one\nline two\n";
  const SVG = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"5\" height=\"3\"><rect width=\"5\" height=\"3\" fill=\"red\"/><script>try{parent.__e2eSvgRan=1}catch(e){}</script></svg>";
  async function until(fn, ms) { const t = Date.now() + (ms || 15000); for (;;) { let v; try { v = await fn(); } catch (_) {} if (v) return v; if (Date.now() > t) return null; await sleep(250); } }
  async function opfsDir(path) {
    let d = await navigator.storage.getDirectory();
    for (const p of ("vault/" + path).split("/").filter(Boolean)) d = await d.getDirectoryHandle(p);
    return d;
  }
  async function opfsBytes(path) {
    try {
      const parts = path.split("/"), leaf = parts.pop();
      return new Uint8Array(await (await (await (await opfsDir(parts.join("/"))).getFileHandle(leaf)).getFile()).arrayBuffer());
    } catch (_) { return null; }
  }
  async function opfsList(dir) { try { const o = []; for await (const [n] of (await opfsDir(dir)).entries()) o.push(n); return o.sort(); } catch (_) { return null; } }
  const opfsText = async p => { const b = await opfsBytes(p); return b ? new TextDecoder().decode(b) : null; };
  const same = (a, b) => !!a && !!b && a.length === b.length && a.every((x, i) => x === b[i]);
  const noteRow = n => [...document.querySelectorAll("#tree .trow.note")].find(r => r.dataset.note === n || r.dataset.note === n + ".md");
  const cmLine = txt => [...document.querySelectorAll(".cm-line")].find(l => l.textContent === txt && l.getClientRects().length);
  async function booted() {
    const b = await until(() => document.querySelector("#tree") && window.__OS_WEB && window.__TAURI__ && typeof state !== "undefined" && state && document.querySelector("#main .pane, .cm-editor"), 90000);
    if (b) { await window.__OS_WEB.ready; await sleep(1500); }
    return b;
  }
  const errsZero = () => ok("errors-zero", document.documentElement.getAttribute("data-os-web-errors") === "0",
    document.documentElement.getAttribute("data-os-web-errors") + " " + ((document.getElementById("os-web-errors") || {}).textContent || ""));
  async function pngBytes() {
    const c = document.createElement("canvas"); c.width = 6; c.height = 4;
    const x = c.getContext("2d"); x.fillStyle = "rgb(0, 128, 255)"; x.fillRect(0, 0, 6, 4);
    const b = await new Promise(r => c.toBlob(r, "image/png"));
    return new Uint8Array(await b.arrayBuffer());
  }
  function paste(target, bytes, type) {
    const dt = new DataTransfer();
    dt.items.add(new File([bytes], "image.png", { type }));
    let ev;
    try { ev = new ClipboardEvent("paste", { clipboardData: dt, bubbles: true, cancelable: true }); } catch (_) { ev = new Event("paste", { bubbles: true, cancelable: true }); }
    if (!ev.clipboardData) Object.defineProperty(ev, "clipboardData", { value: dt });
    target.dispatchEvent(ev);
    return ev.defaultPrevented;
  }
  async function openNote() {
    const row = await until(() => noteRow("Paste here"), 20000);
    if (!ok("tree-row", row)) throw new Error("no tree row");
    row.click();
    return ok("editor-open", await until(() => cmLine("line two"), 20000));
  }
  async function rendered(rel) {
    const g = fg();
    await setMode(g, "reading");
    const img = await until(() => {
      const i = [...document.querySelectorAll("img.vimg")].find(e => e.getAttribute("data-web-media") === rel && e.getClientRects().length);
      return i && i.complete && i.naturalWidth > 0 ? i : null;
    }, 15000);
    const any = [...document.querySelectorAll("img.vimg")].map(e => e.getAttribute("data-web-media") + ":" + e.naturalWidth).join(",");
    return [img, any];
  }

  (async () => {
    try {
      if (!ok("boot", await booted())) throw new Error("app did not boot");
      if (st0.phase === "P1") {
        rep("errors-at-boot", document.documentElement.getAttribute("data-os-web-errors"));
        const ir = await window.__OS_WEB.importFiles([
          { path: ".obsidian/app.json", bytes: enc('{"attachmentFolderPath":"assets"}') },
          { path: "Paste here.md", bytes: enc(NOTE) },
          { path: "pic.svg", bytes: enc(SVG) },
        ], false);
        rep("seed", JSON.stringify(ir).slice(0, 200));
        await openNote();
        await sleep(800);
        const g = fg(), cm = Ed.cm(g);
        if (!ok("cm", !!cm)) throw new Error("no editor view");
        cm.focus();
        cm.dispatch({ selection: { anchor: cm.state.doc.length } });
        const png = await pngBytes();
        rep("png-bytes", png.length);
        const n0 = pasteN;
        ok("paste-claimed", paste(cm.contentDOM, png, "image/png"));
        ok("paste-counted", await until(() => pasteN > n0, 15000), "pasteN=" + pasteN + " pasteR=" + pasteR + " tok=" + pasteTok);
        const files = await until(async () => { const l = await opfsList("assets"); return l && l.length ? l : null; }, 10000);
        ok("one-file", files && files.length === 1 && /^Pasted image \d{14}\.png$/.test(files[0]), JSON.stringify(files));
        const name = files && files[0], rel = "assets/" + name;
        ok("bytes-equal", same([...(await opfsBytes(rel) || [])], [...png]));
        ok("link-inserted", cm.state.doc.toString() === NOTE + "![[" + name + "]]", JSON.stringify(cm.state.doc.toString()));
        ok("link-saved", await until(async () => (await opfsText("Paste here.md")) === NOTE + "![[" + name + "]]", 15000), JSON.stringify(await opfsText("Paste here.md")));
        ok("indexed", (await inv("list_images")).includes(rel));
        await sleep(800);
        const lp = [...document.querySelectorAll(".cm-editor img")].map(e => (e.getAttribute("data-web-media") || e.getAttribute("src") || "").slice(0, 60) + ":" + e.naturalWidth);
        rep("lp-images", lp.join(",") || "none");
        const [img, any] = await rendered(rel);
        ok("renders", !!img, any);
        ok("png-is-blob", !!img && (img.getAttribute("src") || "").startsWith("blob:"), img && (img.getAttribute("src") || "").slice(0, 20));
        // an SVG (the one document format served) gets an opaque-origin data: URL, never a same-origin blob:
        const sv = document.createElement("img"); sv.setAttribute("data-web-media", "pic.svg"); document.body.appendChild(sv);
        const svOk = await until(() => sv.complete && sv.naturalWidth > 0 && sv, 10000);
        const svSrc = sv.getAttribute("src") || "";
        ok("svg-renders-as-data-url", !!svOk && svSrc.startsWith("data:image/svg+xml"), svSrc.slice(0, 30) + " w=" + sv.naturalWidth);
        ok("svg-script-inert", window.__e2eSvgRan === undefined);
        sv.remove();
        // a fake PNG (text bytes labelled image/png): refused with the desktop sentence, nothing written
        await setMode(g, "livepreview").catch(() => {});
        await sleep(300);
        const cm2 = Ed.cm(fg()) || cm;
        cm2.focus();
        const r0 = pasteR;
        paste(cm2.contentDOM, enc("<svg onload=alert(1)>"), "image/png");
        ok("fake-refused", await until(() => pasteR > r0, 10000), "pasteR=" + pasteR);
        ok("fake-wrote-nothing", JSON.stringify(await opfsList("assets")) === JSON.stringify([name]), JSON.stringify(await opfsList("assets")));
        const notice = [...document.querySelectorAll("body *")].some(e => e.children.length === 0 && /not a PNG \(its content does not match its type\)/.test(e.textContent || ""));
        rep("fake-notice-visible", notice);
        errsZero();
        sessionStorage.setItem(KEY, JSON.stringify({ phase: "P2", bad, name, png: Array.from(png) }));
        rep("next", "P2, reloading");
        await send();
        location.reload();
        return;
      }
      /* ---- P2: after the reload ---- */
      const rel = "assets/" + st0.name;
      ok("file-persisted", same([...(await opfsBytes(rel) || [])], st0.png));
      ok("link-persisted", (await inv("read_note", { name: "Paste here" })) === NOTE + "![[" + st0.name + "]]");
      ok("indexed-after-reload", (await inv("list_images")).includes(rel));
      await openNote().catch(() => {});
      await sleep(800);
      const [img, any] = await rendered(rel);
      ok("renders-after-reload", !!img, any);
      errsZero();
    } catch (e) { ok("exception", false, (e && e.stack) || e); }
    R.push("VERDICT=" + (bad.length ? "FAIL " + bad.join(",") : "PASS"));
    document.title = "E2E " + R[R.length - 1].slice(0, 200);
    sessionStorage.removeItem(KEY);
    await send();
  })();
})();
