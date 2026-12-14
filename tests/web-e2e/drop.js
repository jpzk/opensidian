/* tests/web-e2e/drop.js — web build: OS file drops into the RUNNING app (goal web-drop).
   Test-only: injected into a COPY of dist by the box harness (busybox httpd on 127.0.0.1 + WebKitGTK
   MiniBrowser with the OPFS features on, fresh profile = empty OPFS). It seeds a vault through
   __OS_WEB.importFiles, opens a note / the explorer / a canvas, and dispatches SYNTHETIC drags
   (new DataTransfer + File, the same shape an OS drop hands the page) at real element coordinates.
   Every check reads ground truth: the bytes in OPFS (vault/...), the saved note / board file, the DOM.
   Report lines k=v POSTed to /cgi-bin/r; the last line is VERDICT=PASS | VERDICT=FAIL <failed checks>.
   Cases: E editor (img+pdf+md at the drop point, attachment folder from .obsidian/app.json, saved,
   collision -> "img 1.png", seeded file untouched), X explorer folder row, C canvas (file nodes, board
   saved), S security (hidden / bidi / traversal names refused, over-cap refused with a notice, html
   refused, svg script never runs, nothing outside vault/, nothing into .obsidian), N navigation (every
   file dragover+drop default-prevented, href unchanged, no unload; a non-file drag is left alone). */
(function () {
  "use strict";
  const R = [], bad = [];
  const rep = (k, v) => R.push(k + "=" + String(v).replace(/\n/g, " | ").slice(0, 800));
  const ok = (name, cond, detail) => { rep(name, (cond ? "ok" : "FAIL") + (detail !== undefined ? " " + detail : "")); if (!cond) bad.push(name); return !!cond; };
  const send = () => fetch("/cgi-bin/r", { method: "POST", body: R.join("\n") }).catch(() => {});
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const enc = s => new TextEncoder().encode(s);
  const b64 = s => Uint8Array.from(atob(s), c => c.charCodeAt(0));
  let unloads = 0; window.addEventListener("beforeunload", () => { unloads++; });
  window.addEventListener("pagehide", () => { unloads++; });
  const href0 = location.href;

  const PNG = b64("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==");
  const PNG_OLD = enc("seeded, not a png: must stay byte-identical");
  const PDF = enc("%PDF-1.4\n1 0 obj<</Type/Catalog>>endobj\ntrailer<</Root 1 0 R>>\n%%EOF\n");
  const MD = enc("# Ref\n\ndropped markdown body\n");
  const SVG = enc('<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4" onload="window.__webdropPwn=1"><script>window.__webdropPwn=2</script><rect width="4" height="4"/></svg>');
  const HTML = enc("<html><body><script>window.__webdropPwn=3</script></body></html>");
  const NOTE = "line one\nline two\nline three\n";

  /* ---- OPFS ground truth ---- */
  async function opfsDir(parts, root) {
    let d = root || await navigator.storage.getDirectory();
    for (const p of parts) d = await d.getDirectoryHandle(p);
    return d;
  }
  async function opfsBytes(path) {      // vault-relative; null if missing
    try {
      const parts = ("vault/" + path).split("/"), leaf = parts.pop();
      const f = await (await (await opfsDir(parts)).getFileHandle(leaf)).getFile();
      return new Uint8Array(await f.arrayBuffer());
    } catch (_) { return null; }
  }
  const opfsText = async p => { const b = await opfsBytes(p); return b ? new TextDecoder().decode(b) : null; };
  async function opfsAll() {            // every file path under the OPFS ROOT (not only vault/)
    const out = [], walk = async (d, pre) => {
      for await (const [n, h] of d.entries()) {
        if (h.kind === "directory") { out.push(pre + n + "/"); await walk(h, pre + n + "/"); } else out.push(pre + n);
      }
    };
    await walk(await navigator.storage.getDirectory(), "");
    return out.sort();
  }
  const same = (a, b) => !!a && !!b && a.length === b.length && a.every((x, i) => x === b[i]);
  async function until(fn, ms) { const t = Date.now() + (ms || 15000); for (;;) { let v; try { v = await fn(); } catch (_) {} if (v) return v; if (Date.now() > t) return null; await sleep(250); } }

  /* ---- synthetic OS drag at a point ---- */
  const files = list => { const dt = new DataTransfer(); for (const [n, b, ty] of list) dt.items.add(new File([b], n, { type: ty || "" })); return dt; };
  function dragAt(x, y, dt) {
    const el = document.elementFromPoint(x, y) || document.body, o = { bubbles: true, cancelable: true, composed: true, clientX: x, clientY: y, dataTransfer: dt };
    const en = new DragEvent("dragenter", o), ov = new DragEvent("dragover", o), dr = new DragEvent("drop", o);
    el.dispatchEvent(en); el.dispatchEvent(ov); el.dispatchEvent(dr);
    return { el, over: ov.defaultPrevented, drop: dr.defaultPrevented };
  }
  const center = el => { const r = el.getBoundingClientRect(); return [r.left + r.width / 2, r.top + r.height / 2]; };
  const navOk = (tag, d) => ok("N-" + tag, d.over && d.drop, "dragover.prevented=" + d.over + " drop.prevented=" + d.drop + " el=" + (d.el.id || d.el.className || d.el.tagName));
  const noteRow = n => [...document.querySelectorAll("#tree .trow.note")].find(r => r.dataset.note === n || r.dataset.note === n + ".md");
  const cmLine = txt => [...document.querySelectorAll(".cm-line")].find(l => l.textContent === txt && l.getClientRects().length);

  (async () => {
    try {
      /* ---- boot ---- */
      const booted = await until(() => document.querySelector("#tree") && window.__OS_WEB && window.__TAURI__ && document.querySelector("#main .pane, .cm-editor"), 90000);
      if (!ok("boot", booted)) throw new Error("app did not boot");
      await window.__OS_WEB.ready; await sleep(1500);
      const errs0 = document.documentElement.getAttribute("data-os-web-errors");
      rep("errors-at-boot", errs0);

      /* ---- seed ---- */
      const seed = [
        { path: ".obsidian/app.json", bytes: enc('{"attachmentFolderPath":"attachments"}') },
        { path: "Drop target.md", bytes: enc(NOTE) },
        { path: "Board.canvas", bytes: enc('{"nodes":[],"edges":[]}') },
        { path: "attachments/img.png", bytes: PNG_OLD },
        { path: "Inbox", file: null },
        { path: "Inbox/keep.md", bytes: enc("inbox note\n") },
      ];
      const ir = await window.__OS_WEB.importFiles(seed, false);
      rep("seed", JSON.stringify(ir).slice(0, 300));
      ok("seed-note", (await opfsText("Drop target.md")) === NOTE);
      const root0 = (await opfsAll()).filter(p => !p.startsWith("vault/"));
      rep("opfs-root-nonvault", root0.join(","));

      /* ---- N0: a NON-file drag is not the shim's (ui DnD / text drags keep their own handling) ---- */
      {
        const dt = new DataTransfer(); dt.setData("text/plain", "hello");
        const ov = new DragEvent("dragover", { bubbles: true, cancelable: true, dataTransfer: dt, clientX: 2, clientY: 2 });
        document.body.dispatchEvent(ov);
        ok("N0-textdrag-untouched", !ov.defaultPrevented, "prevented=" + ov.defaultPrevented);
      }

      /* ---- E: editor drop at "line two" ---- */
      const row = await until(() => noteRow("Drop target"), 20000);
      if (!ok("E-tree-row", row)) throw new Error("no tree row for the seeded note");
      row.click();
      const l2 = await until(() => cmLine("line two"), 20000);
      if (!ok("E-editor-open", l2)) throw new Error("note did not open in the editor");
      await sleep(800);
      {
        const r = l2.getBoundingClientRect(), x = r.right - 4, y = r.top + r.height / 2;
        const d = dragAt(x, y, files([["img.png", PNG, "image/png"], ["doc.pdf", PDF, "application/pdf"], ["ref.md", MD, "text/markdown"]]));
        navOk("editor", d);
      }
      const img1 = await until(() => opfsBytes("attachments/img 1.png"), 15000);
      ok("E-img-unique-name", img1 && same([...img1], [...PNG]), "attachments/img 1.png " + (img1 ? img1.length + "B" : "missing"));
      ok("E-collision-seed-untouched", same([...(await opfsBytes("attachments/img.png") || [])], [...PNG_OLD]));
      const pdf = await opfsBytes("attachments/doc.pdf"), md = await opfsBytes("attachments/ref.md");
      ok("E-pdf-in-attachments", pdf && same([...pdf], [...PDF]), pdf ? pdf.length + "B" : "missing");
      ok("E-md-in-attachments", md && same([...md], [...MD]), md ? md.length + "B" : "missing");
      const saved = await until(async () => { const t = await opfsText("Drop target.md"); return t && t.includes("![[img 1.png]]") && t.includes("[[ref]]") ? t : null; }, 15000);
      const t = saved || await opfsText("Drop target.md") || "";
      rep("E-saved-note", JSON.stringify(t));
      ok("E-note-saved-with-links", !!saved);
      {
        const a = t.indexOf("line two"), b = t.indexOf("![[img 1.png]]"), c = t.indexOf("![[doc.pdf]]"), e = t.indexOf("[[ref]]"), f = t.indexOf("line three");
        ok("E-links-at-drop-point", a >= 0 && a < b && b < c && c < e && e < f, [a, b, c, e, f].join(","));
        ok("E-no-raw-file-text", !t.includes("dropped markdown body") && !t.includes("%PDF"));
      }

      /* ---- S: security, dropped on the same editor line ---- */
      {
        const l3 = cmLine("line three") || l2, r = l3.getBoundingClientRect();
        const big = new Uint8Array(33 * 1024 * 1024); big.set(PNG);
        const d = dragAt(r.right - 4, r.top + r.height / 2, files([
          [".hidden.png", PNG, "image/png"], ["evil\u202Egnp.png", PNG, "image/png"], ["../up.png", PNG, "image/png"],
          ["big.png", big, "image/png"], ["page.html", HTML, "text/html"], ["evil.svg", SVG, "image/svg+xml"]]));
        navOk("security-drop", d);
      }
      const svg = await until(() => opfsBytes("attachments/evil.svg"), 15000);
      ok("S-svg-attached", !!svg);
      // the banner hides after 4 s (dropSay): read it as soon as the drop has been applied
      const notice = await until(() => { const m = document.getElementById("dropmsg"); return m && /big\.png/.test(m.textContent) ? m.textContent : null; }, 5000)
        || ((document.getElementById("dropmsg") || {}).textContent || "");
      await sleep(2500);                                   // let the embed render (if it ever ran script, it ran by now)
      const all = await opfsAll();
      rep("opfs-all", all.join(","));
      ok("S-hidden-refused", !all.some(p => p.endsWith("/.hidden.png") || p === ".hidden.png"));
      ok("S-bidi-refused", !all.some(p => p.includes("\u202E")));
      ok("S-traversal-refused", !all.some(p => /(^|\/)up\.png$/.test(p)));
      ok("S-overcap-refused", !all.some(p => /(^|\/)big( \d+)?\.png$/.test(p)));
      ok("S-html-refused", !all.some(p => /\.html$/.test(p)));
      {
        // Outside vault/ the only legitimate writers are the app's own state stores (OPFS app/history/ = file
        // recovery snapshots of the NOTE written on save, app/opensidian.json = settings; see crates/web
        // filehist.rs / backend.rs cfg_store). Any other new path outside vault/ fails, and no file outside
        // vault/ may carry the bytes or names of a dropped file.
        const outside = all.filter(p => !p.startsWith("vault/"));
        const appState = p => p === "app/" || p.startsWith("app/history/") || p === "app/opensidian.json";
        const stray = outside.filter(p => !root0.includes(p) && !appState(p));
        const names = /(up|\.hidden|big|page|evil|img|doc|ref)[^/]*\.(png|pdf|md|svg|html)$/;
        const marks = ["\x89PNG", "%PDF-", "dropped markdown body", "<svg", "__webdropPwn"];
        const carry = [];
        for (const p of outside) {
          if (p.endsWith("/")) continue;
          if (names.test(p)) { carry.push(p + "(name)"); continue; }
          const parts = p.split("/"), leaf = parts.pop();
          const f = await (await (await opfsDir(parts)).getFileHandle(leaf)).getFile();
          const s = new TextDecoder("latin1").decode(new Uint8Array(await f.arrayBuffer()));
          for (const m of marks) if (s.includes(m)) carry.push(p + "(" + m.replace(/[^ -~]/g, "?") + ")");
        }
        ok("S-nothing-outside-vault", stray.length === 0 && carry.length === 0, "stray=" + stray.join(",") + " carry=" + carry.join(","));
      }
      ok("S-nothing-into-config", !all.some(p => p.startsWith("vault/.obsidian/") && /\.(png|pdf|md|svg|html|canvas)$/.test(p)));
      ok("S-no-script-ran", window.__webdropPwn === undefined, "pwn=" + window.__webdropPwn);
      {
        const txt = notice;
        rep("S-notice", JSON.stringify(txt));
        ok("S-refusal-notice", /big\.png/.test(txt) && /limit|MB/i.test(txt) && /page\.html/.test(txt));
      }

      /* ---- X: explorer folder row ---- */
      const inbox = await until(() => [...document.querySelectorAll("#tree .trow.folder")].find(r => r.dataset.folder === "Inbox" && r.getClientRects().length), 10000);
      if (ok("X-folder-row", inbox)) {
        const before = await opfsText("Drop target.md");
        const [x, y] = center(inbox);
        navOk("explorer", dragAt(x, y, files([["shot.png", PNG, "image/png"], ["manual.pdf", PDF, "application/pdf"]])));
        const s = await until(() => opfsBytes("Inbox/shot.png"), 15000), p = await until(() => opfsBytes("Inbox/manual.pdf"), 5000);
        ok("X-files-in-folder", s && p && same([...s], [...PNG]) && same([...p], [...PDF]));
        const all2 = await opfsAll();
        ok("X-not-in-attachments", !all2.includes("vault/attachments/shot.png") && !all2.includes("vault/attachments/manual.pdf"));
        await sleep(1500);
        ok("X-note-unchanged", (await opfsText("Drop target.md")) === before);
      }

      /* ---- C: canvas ---- */
      const cvRow = await until(() => [...document.querySelectorAll("#tree .trow.cvfile")].find(r => r.dataset.canvas === "Board.canvas"), 10000);
      if (ok("C-board-row", cvRow)) {
        cvRow.click();
        const wrap = await until(() => [...document.querySelectorAll(".canvas-wrapper")].find(w => w.getClientRects().length && w.getBoundingClientRect().width > 50), 20000);
        if (ok("C-board-open", wrap)) {
          await sleep(1000);
          const n0 = document.querySelectorAll(".canvas-node").length;
          const [x, y] = center(wrap);
          navOk("canvas", dragAt(x, y, files([["board.png", PNG, "image/png"], ["spec.pdf", PDF, "application/pdf"]])));
          const bf = await until(async () => {
            const j = JSON.parse(await opfsText("Board.canvas") || "{}"), ns = (j.nodes || []).filter(n => n.type === "file");
            return ns.some(n => /board\.png$/.test(n.file)) && ns.some(n => /spec\.pdf$/.test(n.file)) ? ns : null;
          }, 20000);
          rep("C-board-json", (await opfsText("Board.canvas") || "").slice(0, 400));
          ok("C-file-nodes-saved", !!bf);
          ok("C-files-in-vault", !!(await opfsBytes("attachments/board.png")) && !!(await opfsBytes("attachments/spec.pdf")));
          ok("C-nodes-in-dom", document.querySelectorAll(".canvas-node").length >= n0 + 2, n0 + "->" + document.querySelectorAll(".canvas-node").length);
        }
      }

      /* ---- N: never navigated ---- */
      await sleep(1000);
      ok("N-href-unchanged", location.href === href0, location.href);
      ok("N-no-unload", unloads === 0, "unloads=" + unloads);
      ok("errors-zero", document.documentElement.getAttribute("data-os-web-errors") === "0", document.documentElement.getAttribute("data-os-web-errors") + " " + ((document.getElementById("os-web-errors") || {}).textContent || ""));
    } catch (e) { ok("exception", false, (e && e.stack) || e); }
    rep("VERDICT", bad.length ? "FAIL " + bad.join(",") : "PASS");
    document.title = "E2E " + R[R.length - 1].slice(0, 200);
    await send();
  })();
})();
