// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* Excalidraw core plugin (goal excal-core). A thin view wrapper around upstream
   @excalidraw/excalidraw 0.18.1 (MIT, https://github.com/excalidraw/excalidraw),
   vendored as one esbuild bundle in ui/vendor/excalidraw/ (window.OpensidianExcalidraw).
   Clean room: written from upstream's public component API and our own core-plugin
   pattern (ui/plugins/canvas.js); no code of the community "obsidian-excalidraw-plugin".

   Load order (index.html): ... settings.js -> canvas.js -> excalidraw.js -> main.js.
   This file runs NO code at load beyond defining one factory,
   window.__osExcalFactory(deps), which main.js calls ONCE and then deletes. The
   editor bundle (MBs) is injected lazily, on the first drawing opened.

   OFF BY DEFAULT: enabled only by the Settings > Core plugins switch (persisted per
   vault in core-plugins.json "excalidraw"). While off, no view type, no extension,
   no bundle load.

   COEXISTENCE with the community Excalidraw plugin: our view type is
   "os-excalidraw" (never "excalidraw"). The community plugin registers view type
   "excalidraw" (then the "excalidraw" extension); the moment that view type is
   registered — by whatever plugin — we drop our extension so its registration
   succeeds, and report on-but-not-loaded ([cpc=excalidraw:x,y,1,0]). When that
   type goes away again we take the extension back. Restricted vault: community
   code never runs, ours serves.

   NETWORK: default = none. The editor is mounted with every networked feature
   unwired (no collaboration, no export-to-link backend, no embeddables, no
   library-browse return URL handling, no AI/TTD); fonts and assets come from
   EXCALIDRAW_ASSET_PATH = our own origin. "Allow network access" (per vault folder,
   app-side grant, native consent on enable; never read from a vault file) is the ONLY
   way a networked feature appears, and that feature is Browse libraries = a hand-off of
   https://libraries.excalidraw.com to the system browser. Anchors inside the editor never
   navigate; element links open only with network on. [xnet:] counts every attempt. */
(function () {
  "use strict";
  const VIEW = "os-excalidraw";       // ours; never the community plugin's "excalidraw"
  const COMMUNITY_VIEW = "excalidraw";
  const EXTS = ["excalidraw"];
  const ASSET_PATH = "vendor/excalidraw/";
  const coreTag = f => Object.defineProperty(f, Symbol.for("opensidian.coreView"), { value: true });
  /* the tab / header name: a .excalidraw.md drawing is a NOTE and shows as one ("Drawing.excalidraw": the stem keeps
     its inner suffix, issue #239); a plain drawing shows its stem ("Untitled") */
  const baseName = p => { const n = String(p).split("/").pop(); return /\.excalidraw\.md$/i.test(n) ? n.slice(0, -3) : n.replace(/\.excalidraw$/i, ""); };
  /* appState as it is PERSISTED: upstream's own export filter (serializeAsJSON "local" -> cleanAppStateForExport,
     the export:true keys of its APP_STATE_STORAGE_CONF; 0.18.1: gridSize, gridStep, gridModeEnabled,
     viewBackgroundColor). Used both ways: a save never writes runtime state (isLoading, collaborators, selection,
     size/offsets, dialogs), and a file that carries it (written by an earlier build of this plugin) is not fed back
     into the editor: upstream's restoreAppState keeps every supplied key, so isLoading:true or a plain-object
     collaborators from a file would reach the live editor. No hand-rolled key list: the filter is upstream's */
  function persistAppState(Ex, st) {
    if (!Ex || typeof Ex.serializeAsJSON !== "function") throw new Error("the Excalidraw bundle lacks serializeAsJSON");
    const o = JSON.parse(Ex.serializeAsJSON([], st && typeof st === "object" && !Array.isArray(st) ? st : {}, {}, "local")).appState;
    return o && typeof o === "object" ? o : {};
  }
  /* goal excal-export (#606): the Export image dialog's PNG / SVG land in the VAULT, next to the drawing.
     Upstream saves through browser-fs-access; this webview has no File System Access API, so it takes the legacy
     path (a detached <a download> on a blob: URL + click) and nothing handles that download: the click did nothing.
     The capture below (installExport) hands exactly that blob to the view instead, which writes it through
     excal_io export (Rust canvasfs::export: vault-confined, a .png / .svg leaf, create-new only, SVG without remote
     references). exportName / cleanSvg are pure (unit-tested, excal_export.test.mjs). */
  const EXPORT_TRIES = 200;
  /* the file name to write: the dialog's download name (upstream: "<name>.png|.svg", "<name>.excalidraw.png|.svg"
     with Embed scene) made safe for every platform and the vault (no folder part, no control / reserved
     characters, no leading or trailing dot or space, no hidden file, no reserved Windows device name, at most 120
     characters); empty -> the drawing's own name -> "Drawing". The extension follows the bytes' type. */
  const cleanStem = s => {
    let t = String(s || "").replace(/[\u0000-\u001f\u007f\/\\:*?"<>|%#^\[\]]/g, " ").replace(/\s+/g, " ").trim();
    t = t.replace(/^[.\s]+/, "").replace(/[.\s]+$/, "");
    if (t.length > 120) t = t.slice(0, 120).replace(/[.\s]+$/, "");
    if (/^(con|prn|aux|nul|com\d|lpt\d)(\.|$)/i.test(t)) t = "_" + t;
    return t;
  };
  function exportName(download, drawingPath, type) {
    const d = String(download || "");
    const svg = /\.svg$/i.test(d) || (!/\.png$/i.test(d) && /svg/i.test(String(type || "")));
    const ext = svg ? ".svg" : ".png";
    const stem = cleanStem(d.replace(/\.(png|svg)$/i, "")) || cleanStem(baseName(drawingPath || "").replace(/\.excalidraw$/i, "")) || "Drawing";
    return { stem, ext };
  }
  /* "<dir>/<stem><ext>", then "<stem> 1<ext>", ... (i = the attempt; Rust answers EEXIST when a name is taken) */
  const exportPath = (drawingPath, stem, ext, i) => {
    const p = String(drawingPath || ""), k = p.lastIndexOf("/");
    return (k > 0 ? p.slice(0, k + 1) : "") + stem + (i ? " " + i : "") + ext;
  };
  /* an exported SVG never points anywhere: a font that could not be inlined leaves an @font-face with a URL
     (upstream's fallback) -> that rule is dropped (the text falls back to the viewer's fonts); an element link
     (<a href="https://...">, or any href that is not a #fragment) loses its href (the shapes stay). Data URLs
     (fonts, images) and #fragments are kept. Rust checks the result again and refuses any remote reference left. */
  const localUrl = v => /^\s*["']?\s*(#|data:)/i.test(v);
  function cleanSvg(svg) {
    let s = String(svg);
    s = s.replace(/@font-face\s*\{[^}]*\}/gi, r => {
      const urls = r.match(/url\(([^)]*)\)/gi) || [];
      return urls.length && urls.every(u => localUrl(u.slice(4))) ? r : "";
    });
    s = s.replace(/<a\b([^>]*)>/gi, (m, attrs) => "<a" + attrs.replace(/\s(?:xlink:)?href\s*=\s*("[^"]*"|'[^']*')/gi, (h, v) => (/^["']\s*#/.test(v) ? h : "")) + ">");
    return s;
  }
  function b64Of(u8) {
    let s = "";
    for (let i = 0; i < u8.length; i += 0x8000) s += String.fromCharCode.apply(null, u8.subarray(i, i + 0x8000));
    return btoa(s);
  }
  const SAVE_MS = 400;               // autosave debounce after the last edit
  /* the edit fingerprint: ids + versions of every element (deleted included) + the file count. Cheap enough for
     every onChange; upstream bumps .version on each mutation */
  /* vault images loaded for display (skip) are not part of the drawing's own files: they never mark it dirty */
  const sigOf = (els, files, skip) => {
    let s = "", k = 0;
    for (const e of els || []) s += e.id + ":" + e.version + ",";
    for (const id of Object.keys(files || {})) if (!(skip && skip.has(id))) k++;
    return s + "|" + k;
  };
  const kindOf = p => /\.excalidraw\.md$/i.test(p) ? "excalidraw.md" : /\.excalidraw$/i.test(p) ? "excalidraw" : null;
  const errText = e => String(e && e.message || e);

  /* i18n: our strings live in locales/<lang>/main.ftl under "# --- excalidraw core plugin ---" (excal-*);
     until a key exists the English text below is shown, never the bare id */
  function tx(id, en, args) {
    const I = window.I18N;
    if (I && typeof I.t === "function") { const s = I.t(id, args); if (s && s !== id) return s; }
    return en;
  }

  /* the editor bundle + stylesheet, once. EXCALIDRAW_ASSET_PATH is set BEFORE the script runs, so upstream
     resolves its fonts from our own origin (font-src 'self'); the bundle's esm.sh fallback is patched out at
     build time (ui/vendor/excalidraw/build/build.sh). Rejects (and may be retried) if the script fails. */
  let bundleP = null;
  function loadBundle() {
    if (window.OpensidianExcalidraw) return Promise.resolve(window.OpensidianExcalidraw);
    if (bundleP) return bundleP;
    bundleP = new Promise((res, rej) => {
      /* ABSOLUTE, same origin: upstream's normalizeBaseUrl only absolutises "/x" or "./x", and
         new URL(font, "vendor/excalidraw/") throws "cannot be parsed as a URL" -> Fonts.registered
         never initialises -> getLineHeight throws in startTextEditing -> the text tool creates nothing. */
      window.EXCALIDRAW_ASSET_PATH = new URL(ASSET_PATH, document.baseURI).href;
      if (!document.querySelector('link[data-os-excal]')) {
        const l = document.createElement("link");
        l.rel = "stylesheet"; l.href = ASSET_PATH + "excalidraw.css"; l.dataset.osExcal = "1";
        document.head.appendChild(l);
        /* #578: OUR theme mapping right after upstream's sheet (equal specificity: ours wins), ui/plugins/excalidraw/theme.css */
        const t = document.createElement("link");
        t.rel = "stylesheet"; t.href = "plugins/excalidraw/theme.css"; t.dataset.osExcal = "theme";
        document.head.appendChild(t);
      }
      const s = document.createElement("script");
      s.src = ASSET_PATH + "excalidraw.js"; s.async = true; s.dataset.osExcal = "1";
      s.onload = () => window.OpensidianExcalidraw ? res(window.OpensidianExcalidraw) : rej(new Error("the Excalidraw bundle did not initialise"));
      s.onerror = () => rej(new Error("the Excalidraw bundle could not be loaded"));
      document.head.appendChild(s);
    }).catch(e => { bundleP = null; throw e; });
    return bundleP;
  }

  /* the codec (ui/plugins/excalidraw/format.js, contract in coord common-split.md):
     parseDrawing(text, kind) -> {scene, meta, kind}; serializeDrawing(scene, meta, kind) -> text */
  let codecP = null;
  function loadCodec() {
    if (!codecP) codecP = import(new URL("plugins/excalidraw/format.js", document.baseURI).href)
      .catch(e => { codecP = null; throw e; });
    return codecP;
  }
  /* embedded images + theme helpers (ui/plugins/excalidraw/media.js): vault-confined image refs, data: URL checks */
  let mediaModP = null;
  function loadMediaMod() {
    if (!mediaModP) mediaModP = import(new URL("plugins/excalidraw/media.js", document.baseURI).href)
      .catch(e => { mediaModP = null; throw e; });
    return mediaModP;
  }

  function excalFactory(deps) {
    const { X, app } = deps;
    const changed = () => { if (typeof deps.changed === "function") try { deps.changed(); } catch (_) {} };
    const views = new Set();
    /* input census [exin:] (diagnostic, harness reads it on a FAIL): where the last pointerdown / keydown landed
       (window capture = before anyone), which view's host it reached, what held focus, and whether the window
       bubble saw it (b) and saw it defaultPrevented (dp). Descriptors are tag.class, census-safe, short */
    const inp = { pd: 0, pdIn: 0, pdT: "-", kd: 0, kdIn: 0, kdT: "-", kdA: "-", kdK: "-", kdB: 0, kdDp: 0 };
    /* timeline census [xtl:] (diagnostic, harness reads it on a FAIL; excore step-4 flake): the last 48 input / tool
       events with ms offsets. K/k = keydown capture/bubble (key CLASS only, never the typed character: c = printable;
       a K without its k = stopped, e.g. a handled tool key), D/U = pointer down/up, T = tool change seen by onChange,
       M = mount, C = api commit poll, O = options applied, G = focus grab. State after ':' = tool + S selection box,
       N new element, L loading, w welcome screen. In memory only, never written or sent */
    const xtl = []; let xt0 = 0;
    const xtp = s => { const n = Date.now(); if (!xt0) xt0 = n; xtl.push(s + "@" + (n - xt0)); if (xtl.length > 48) xtl.shift(); };
    const xkc = e => String(e.key || "").length === 1 ? "c" : String(e.key || "-").slice(0, 3);
    const xst = v => { try { const s = v.api.getAppState(); return (s.activeTool ? String(s.activeTool.type).slice(0, 4) : "-") + (s.selectionElement ? "S" : "") + (s.newElement ? "N" : "") + (s.isLoading ? "L" : "") + (s.showWelcomeScreen ? "w" : ""); } catch (_) { return "?"; } };
    const desc = el => {
      if (!el || !el.tagName) return el === document ? "doc" : "-";
      const c = typeof el.className === "string" ? el.className.trim().split(/\s+/)[0] : "";
      return (el.tagName.toLowerCase() + (c ? "." + c : "")).replace(/[^A-Za-z0-9_.-]/g, "_").slice(0, 28);
    };
    const inView = el => { for (const v of views) if (v.hostEl && el && v.hostEl.contains(el)) return v; return null; };
    let inpOn = false;
    function inpInstall() {
      if (inpOn || typeof window === "undefined" || !window.addEventListener) return;
      inpOn = true;
      window.addEventListener("keydown", e => { const v = inView(e.target); xtp("K" + xkc(e) + ":" + (v ? xst(v) : "-")); }, true);
      window.addEventListener("keydown", e => { xtp("k" + xkc(e) + (e.defaultPrevented ? "P" : "")); }, false);
      window.addEventListener("pointerdown", e => { const v = inView(e.target); xtp("D" + (v ? xst(v) : "-")); }, true);
      window.addEventListener("pointerup", e => { const v = inView(e.target); xtp("U" + (v ? xst(v) : "-")); }, true);
      window.addEventListener("pointerdown", e => {
        inp.pd++; inp.pdT = desc(e.target);
        const v = inView(e.target); if (v) { inp.pdIn++; inp.pdT += "@" + (v.mid || 0); }
      }, true);
      window.addEventListener("keydown", e => {
        inp.kd++; inp.kdT = desc(e.target); inp.kdA = desc(document.activeElement);
        inp.kdK = String(e.key || "").length === 1 ? "c" : String(e.key || "-").slice(0, 8);
        if (inView(e.target)) inp.kdIn++;
      }, true);
      window.addEventListener("keydown", e => { inp.kdB++; if (e.defaultPrevented) inp.kdDp++; }, false);
      /* per-step input census [exis:] (diagnostic): the same capture view, counted only SINCE THE LAST DRAWING LOAD
         (each harness step opens a drawing), so the switcher typing before the open does not mislead; plus the
         events that tell X/GTK loss from page-level loss: mousedown without pointerdown, selectstart / dragstart
         (a native selection or drag eats the drag), and window blur/focus (the webview losing keyboard focus) */
      window.addEventListener("pointerdown", e => {
        stp.pd++; stp.pt = desc(e.target);
        const v = inView(e.target); if (v) { stp.pdIn++; stp.pdt = v.toolOf(); stp.pv = v; const s = stp; setTimeout(() => { s.pdS = v.stOf(); }, 0); }   // the tool Excalidraw had when this press arrived
      }, true);
      /* the release (excnet A: text-tool press, no editor): Excalidraw opens the text editor on pointerup when the
         press left a new text element (startTextEditing autoEdit=false). pu = releases, then tool/newElement
         type/editing at the release (capture, before Excalidraw); pa = the same one tick after Excalidraw ran */
      window.addEventListener("pointerup", e => {
        stp.pu++; const v = inView(e.target) || stp.pv; if (!v) return;
        const s = stp; s.puS = v.stOf(); setTimeout(() => { s.paS = v.stOf(); rep(); }, 0);
      }, true);
      /* text-editor census (excnet A: a text-tool press left no text): Excalidraw's wysiwyg textarea created / focused /
         blurred (wy=c/f/o) and what took the focus from it (wr = relatedTarget, "-" = nothing or the page itself) */
      const isWy = el => !!(el && el.tagName === "TEXTAREA" && el.classList && el.classList.contains("excalidraw-wysiwyg"));
      document.addEventListener("focusin", e => { if (isWy(e.target)) stp.wyf++; }, true);
      document.addEventListener("focusout", e => { if (isWy(e.target)) { stp.wyo++; stp.wyr = desc(e.relatedTarget); } }, true);
      try {
        new MutationObserver(ms => {
          for (const m of ms) for (const n of m.addedNodes) if (isWy(n) || (n.querySelector && n.querySelector("textarea.excalidraw-wysiwyg"))) { stp.wyc++; rep(); }
        }).observe(document.body || document.documentElement, { childList: true, subtree: true });
      } catch (_) {}
      window.addEventListener("mousedown", e => { stp.md++; if (!stp.pd) stp.mt = desc(e.target); }, true);
      window.addEventListener("keydown", e => {
        stp.kd++; stp.kt = desc(e.target); stp.ka = desc(document.activeElement);
        stp.kk = String(e.key || "").length === 1 ? "c" : String(e.key || "-").slice(0, 8);
        if (inView(e.target)) stp.kdIn++;
      }, true);
      document.addEventListener("selectstart", e => { stp.ss++; stp.st = desc(e.target && e.target.nodeType === 3 ? e.target.parentNode : e.target); }, true);
      document.addEventListener("dragstart", e => { stp.dg++; stp.dt = desc(e.target && e.target.nodeType === 3 ? e.target.parentNode : e.target); }, true);
      window.addEventListener("blur", () => { stp.wb++; }, true);
      window.addEventListener("focus", e => { if (e.target === window) stp.wf++; }, true);
      /* the title census is event-driven (changed() -> updateTitle); input that the editor ignores never calls it, so
         without this the [exis:]/[exin:] tokens are STALE (frozen at the last load/onChange). Republish, debounced */
      let repT = 0;
      const rep = () => { if (repT) return; repT = setTimeout(() => { repT = 0; changed(); }, 120); };
      for (const ty of ["pointerdown", "pointerup", "mousedown", "keydown", "keyup", "blur", "focus"]) window.addEventListener(ty, rep, true);
      for (const ty of ["selectstart", "dragstart", "selectionchange"]) document.addEventListener(ty, rep, true);
      /* #578: Excalidraw's tooltip appears on a React pointerenter (no onChange), so a hover alone never republished
         [xth:] tt. Census builds only (the shipped title has no tokens): republish on hover in/out, same debounce */
      if (/*#census*/window.__OS_CENSUS === true || /*#/census*/false) for (const ty of ["pointerover", "pointerout"]) window.addEventListener(ty, rep, true);
      document.addEventListener("selectionchange", () => { stp.sc++; }, true);
      /* per-step page errors (je=count:last message, 48 chars, [],| stripped): a throw inside an Excalidraw handler
         (e.g. the font registry) aborts the action silently; [jserr:] latches only the session's FIRST error */
      const jeNote = m => { stp.je++; stp.jm = String(m || "?").replace(/[\[\],|\s]+/g, "_").slice(0, 48); rep(); };
      window.addEventListener("error", e => jeNote(e && (e.message || (e.error && e.error.message))), true);
      window.addEventListener("unhandledrejection", e => jeNote("rej:" + (e && e.reason && (e.reason.message || e.reason))), true);
    }
    const stp0 = () => ({ pv: null, pdS: "-", pu: 0, puS: "-", paS: "-", pdt: "-", wyc: 0, wyf: 0, wyo: 0, wyr: "-", sc: 0,pd: 0, pdIn: 0, pt: "-", md: 0, mt: "-", kd: 0, kdIn: 0, kt: "-", ka: "-", kk: "-", ss: 0, st: "-", dg: 0, dt: "-", wb: 0, wf: 0, je: 0, jm: "-" });
    let stp = stp0();
    const stpTok = () => /*#census*/" [exis:pd=" + stp.pd + "/" + stp.pdIn + ",pt=" + stp.pt + ",md=" + stp.md + ",mt=" + stp.mt + ",kd=" + stp.kd + "/" + stp.kdIn +
      ",kt=" + stp.kt + ",ka=" + stp.ka + ",kk=" + stp.kk + ",ss=" + stp.ss + ",sc=" + stp.sc + ",st=" + stp.st + ",dg=" + stp.dg + ",dt=" + stp.dt + ",wb=" + stp.wb + ",wf=" + stp.wf + ",pdt=" + stp.pdt + ">" + stp.pdS + ",wy=" + stp.wyc + "/" + stp.wyf + "/" + stp.wyo + ",wr=" + stp.wyr + ",pu=" + stp.pu + ":" + stp.puS + ",pa=" + stp.paS + ",je=" + stp.je + ":" + stp.jm + "]" + /*#/census*/"";
    const inpTok = () => /*#census*/" [exin:pd=" + inp.pd + "/" + inp.pdIn + ",pt=" + inp.pdT + ",kd=" + inp.kd + "/" + inp.kdIn + ",kt=" + inp.kdT +
      ",ka=" + inp.kdA + ",kk=" + inp.kdK + ",kb=" + inp.kdB + ",kdp=" + inp.kdDp + "]" + /*#/census*/"";
    const loadLog = { n: 0, last: "-" };   // diagnostic: loads and the element count each one parsed from disk ([exld:] census)

    /* the props that keep the editor offline (see header). Network-on props are added in ONE place
       (netProps), and only while the per-vault toggle is on with the app-side consent grant. */
    function offlineProps() {
      return {
        isCollaborating: false,
        validateEmbeddable: false,            // no web embeds: nothing becomes an iframe
        renderEmbeddable: () => null,
        /* element links never navigate the page; with network access on, an http(s) link goes to the system
           browser through open_external (Rust re-checks the scheme); off: nothing happens */
        onLinkOpen: (el, ev) => {
          try { if (ev && ev.preventDefault) ev.preventDefault(); } catch (_) {}
          const u = el && typeof el.link === "string" ? el.link : "";
          if (netOn() && /^https?:\/\//i.test(u) && typeof deps.openExternal === "function") {
            hit("ext", u);
            Promise.resolve().then(() => deps.openExternal(u)).catch(e => console.error("[excalidraw] link:", e));
          }
        },
        UIOptions: { canvasActions: { export: { saveFileToDisk: false }, loadScene: false, saveToActiveFile: false }, tools: { image: true } },
      };
    }
    /* goal excal-settings: Settings > Core plugins > Excalidraw (deps.cfg = settings.js __osExcalCfg, the vault's
       .obsidian/excalidraw.json). Without deps.cfg (unit tests) every option reads its default. None of them can
       reach the network: they pick a theme, a mode, a zoom, export dialog presets and new-file naming. */
    const CFG_DEF = Object.freeze({ showSplashscreen: false, disableContextMenu: false, matchTheme: true, matchThemeAlways: true,
      matchThemeTrigger: true, defaultMode: "normal", zoomToFitOnOpen: true, zoomToFitOnResize: false, zoomToFitMaxLevel: 2,
      defaultPenMode: "never", exportEmbedScene: false, pngExportScale: 1, exportWithBackground: true, exportWithTheme: true });
    const opt = k => {
      let v; try { v = deps.cfg && typeof deps.cfg.get === "function" ? deps.cfg.get(k) : undefined; } catch (_) { v = undefined; }
      return v === undefined || v === null || typeof v !== typeof CFG_DEF[k] ? CFG_DEF[k] : v;
    };
    // the vault's options are read at boot: a drawing restored with the workspace waits for them (never longer than 2 s)
    const cfgReady = () => Promise.race([
      Promise.resolve().then(() => (deps.cfg && typeof deps.cfg.ready === "function" ? deps.cfg.ready() : null)).catch(() => null),
      new Promise(r => setTimeout(r, 2000)),
    ]);
    const mq = q => { try { return typeof matchMedia === "function" && matchMedia(q).matches; } catch (_) { return false; } };
    const isMobile = () => mq("(hover: none) and (pointer: coarse)");
    const isPhone = () => { try { return isMobile() && Math.min(screen.width, screen.height) < 600; } catch (_) { return false; } };
    /* Theme and styling: matchThemeAlways ON = the app theme; OFF = the theme the file was saved with (light if none) */
    const themeOf = (appTheme, fileAppState) => {
      if (opt("matchThemeAlways")) return appTheme === "dark" ? "dark" : "light";
      const t = fileAppState && typeof fileAppState === "object" ? fileAppState.theme : null;
      return t === "dark" ? "dark" : "light";
    };
    /* the welcome screen of a new drawing: logo + heading + the three hints, no centre menu (see the children prop).
       Built once per Excalidraw bundle so React sees the same component types on every render */
    const welcomeMemo = new WeakMap();
    const welcomeEl = Ex => {
      const W = Ex && Ex.WelcomeScreen, R = Ex && Ex.React;
      if (!W || !R || !W.Center || !W.Center.Logo || !W.Center.Heading) return undefined;
      if (welcomeMemo.has(Ex)) return welcomeMemo.get(Ex);
      const h = R.createElement, useT = typeof Ex.useI18n === "function" ? Ex.useI18n : null;
      const Heading = () => h(W.Center.Heading, null, useT ? useT().t("welcomeScreen.defaults.center_heading") : "");
      const hints = W.Hints || {};
      const el = h(W, null,
        h(W.Center, null, h(W.Center.Logo), h(Heading)),
        hints.MenuHint ? h(hints.MenuHint) : null,
        hints.ToolbarHint ? h(hints.ToolbarHint) : null,
        hints.HelpHint ? h(hints.HelpHint) : null);
      welcomeMemo.set(Ex, el);
      return el;
    };
    /* the options applied to a freshly mounted editor through updateScene (never in initialData: the editor gets
       only the file's persistent appState there), so the user can still switch mode / pen / export choices */
    const optAppState = theme => {
      const mode = opt("defaultMode"), pen = opt("defaultPenMode");
      const scale = Math.min(3, Math.max(1, Math.round(Number(opt("pngExportScale")) || 1)));   // the dialog offers 1x 2x 3x
      const o = {
        zenModeEnabled: mode === "zen",
        viewModeEnabled: mode === "view" || (mode === "view-mobile" && isPhone()),
        exportEmbedScene: !!opt("exportEmbedScene"), exportScale: scale, exportBackground: !!opt("exportWithBackground"),
        exportWithDarkMode: !!opt("exportWithTheme") && theme === "dark",
      };
      if (pen === "always" || (pen === "mobile" && isMobile())) { o.penMode = true; o.penDetected = true; }
      return o;
    };
    /* "Allow network access": the app-side grant (Rust excal_net_get / excal_net_set, bound to this vault
       folder; set ON only after the native consent). netCache is what this window last heard from Rust; it
       starts false and only a true from Rust makes it true. A vault file is never read for it. */
    let netCache = false;
    const netOn = () => netCache === true;
    const netApply = v => {
      const was = netCache; netCache = v === true;
      if (was !== netCache) { for (const v2 of views) v2.netSync(); changed(); }
      return netCache;
    };
    const netRefresh = () => {
      if (!deps.net || typeof deps.net.get !== "function") return Promise.resolve(netApply(false));
      return Promise.resolve().then(() => deps.net.get()).then(netApply, e => { console.error("[excalidraw] network state:", e); return netApply(false); });
    };
    const net = {
      allowed: () => netOn(),
      /* on = true: Rust asks the native question (Keep offline = stays off); on = false: never asks */
      request: async on => {
        if (!deps.net || typeof deps.net.set !== "function") return netApply(false);
        try { return netApply(await deps.net.set(on === true)); }
        catch (e) { console.error("[excalidraw] network switch:", e); return netRefresh(); }
      },
    };
    /* the in-page network probe (harness 999-excnet secondary signal, census [xnet:<n>|<kind>]): counts every
       attempt from this page to leave the app's origin — fetch, XMLHttpRequest, WebSocket, EventSource, <img> /
       <iframe> src, window.open — and every hand-off to the system browser from this plugin. It only COUNTS
       (the call proceeds unchanged into the CSP / Rust checks); enforcement is that nothing is wired. */
    const probe = { n: 0, kind: "-" };
    const external = u => {
      try {
        const x = new URL(String(u), (typeof document !== "undefined" && document.baseURI) || undefined);
        if (!/^(https?|wss?|ftp):$/.test(x.protocol)) return false;
        if (x.hostname === "ipc.localhost") return false;           // the app's own IPC transport
        return typeof location === "undefined" || x.origin !== location.origin;
      } catch (_) { return false; }
    };
    const hit = (kind, u) => { if (kind === "ext" || external(u)) { probe.n++; probe.kind = kind; changed(); } };
    let probed = false;
    function installProbe() {
      if (probed || typeof window === "undefined") return;
      probed = true;
      const w = window;
      try {
        if (typeof w.fetch === "function") {
          const f0 = w.fetch;
          w.fetch = function (input, init) { try { hit("fetch", input && typeof input === "object" && "url" in input ? input.url : input); } catch (_) {} return f0.apply(this, arguments); };
        }
      } catch (_) {}
      try {
        const XP = w.XMLHttpRequest && w.XMLHttpRequest.prototype;
        if (XP && typeof XP.open === "function") {
          const o0 = XP.open;
          XP.open = function (m, u) { try { hit("xhr", u); } catch (_) {} return o0.apply(this, arguments); };
        }
      } catch (_) {}
      for (const [name, kind] of [["WebSocket", "ws"], ["EventSource", "es"]]) {
        try {
          const C = w[name];
          if (typeof C === "function" && typeof Proxy === "function")
            w[name] = new Proxy(C, { construct(t, args, nt) { try { hit(kind, args[0]); } catch (_) {} return Reflect.construct(t, args, nt); } });
        } catch (_) {}
      }
      for (const [name, kind] of [["HTMLImageElement", "img"], ["HTMLIFrameElement", "iframe"]]) {
        try {
          const P = w[name] && w[name].prototype, d = P && Object.getOwnPropertyDescriptor(P, "src");
          if (d && d.set && d.configurable)
            Object.defineProperty(P, "src", Object.assign({}, d, { set(v) { try { hit(kind, v); } catch (_) {} return d.set.call(this, v); } }));
        } catch (_) {}
      }
      try {
        if (typeof w.open === "function") {
          const op0 = w.open;
          w.open = function (u) { try { hit("ext", u); } catch (_) {} return op0.apply(this, arguments); };
        }
      } catch (_) {}
    }
    /* goal excal-export (#606): see exportName above. Two global hooks, installed once with the probe and inert
       unless an Excalidraw view of ours has its Export image dialog open (appState.openDialog, see expOpen):
       - URL.createObjectURL remembers a Blob made while such a dialog is open (at most 8, dropped on revoke);
       - HTMLAnchorElement.click on a <a download> whose href is one of those blob: URLs goes to that view's
         exportImage instead of the (unhandled) browser download. Every other click / URL is untouched.
       - fetch of a bundled font (EXCALIDRAW_ASSET_PATH + "fonts/...") is answered from the app's own embedded
         asset through excal_font: the CSP (connect-src ipc: only) blocks the page's fetch of its own files, so
         upstream could not inline the fonts of an SVG export. Read-only, never a vault file, never the network. */
    const expBlobs = new Map();
    const exp = { n: 0, last: "-" };
    /* upstream renders its Modal through a portal into a <div class="excalidraw excalidraw-modal-container"> appended
       to document.body (no parentSelector), NOT inside the editor's host element -> "is the Export image dialog open"
       is the editor's own state (appState.openDialog.name === "imageExport"), per view */
    const expOpen = v => {
      try { const s = v && v.api ? v.api.getAppState() : null; return !!(s && s.openDialog && s.openDialog.name === "imageExport"); } catch (_) { return false; }
    };
    const exportView = () => {
      for (const v of views) { try { if (v.hostEl && v.hostEl.isConnected && expOpen(v)) return v; } catch (_) {} }
      return null;
    };
    let expHooked = false;
    function installExport() {
      if (expHooked || typeof window === "undefined") return;
      expHooked = true;
      const w = window, U = w.URL;
      try {
        const c0 = U.createObjectURL, r0 = U.revokeObjectURL;
        if (typeof c0 === "function" && typeof r0 === "function") {
          U.createObjectURL = function (o) {
            const u = c0.apply(this, arguments);
            try {
              if (typeof Blob === "function" && o instanceof Blob && exportView()) {
                expBlobs.set(u, o);
                while (expBlobs.size > 8) expBlobs.delete(expBlobs.keys().next().value);
              }
            } catch (_) {}
            return u;
          };
          U.revokeObjectURL = function (u) { expBlobs.delete(u); return r0.apply(this, arguments); };
        }
      } catch (_) {}
      try {
        const AP = w.HTMLAnchorElement && w.HTMLAnchorElement.prototype, k0 = AP && AP.click;
        if (typeof k0 === "function") {
          AP.click = function () {
            try {
              const href = this.getAttribute("href") || "", blob = this.hasAttribute("download") ? expBlobs.get(href) : null;
              const v = blob ? exportView() : null;
              if (v) {
                expBlobs.delete(href);
                try { U.revokeObjectURL(href); } catch (_) {}
                v.exportImage(blob, this.getAttribute("download"));
                return;
              }
            } catch (e) { console.error("[excalidraw] export:", e); }
            return k0.apply(this, arguments);
          };
        }
      } catch (_) {}
      try {
        if (typeof w.fetch === "function" && typeof deps.font === "function") {
          const f0 = w.fetch;
          w.fetch = function (input) {
            try {
              const pre = typeof w.EXCALIDRAW_ASSET_PATH === "string" ? w.EXCALIDRAW_ASSET_PATH + "fonts/" : "";
              const u = typeof input === "string" ? input : input && typeof input === "object" ? String(input.href || input.url || "") : "";
              if (pre && u.startsWith(pre)) {
                const rel = decodeURIComponent(u.slice(pre.length).split(/[?#]/)[0]);
                return Promise.resolve().then(() => deps.font(rel))
                  .then(b => new Response(b, { status: 200, headers: { "Content-Type": "font/woff2" } }));
              }
            } catch (_) {}
            return f0.apply(this, arguments);
          };
        }
      } catch (_) {}
    }
    /* Browse libraries (network ON only): the library site opens in the system browser through the app's one
       external-URL choke point (open_external, scheme re-checked in Rust). Nothing comes back into the app:
       no return URL, no token, no library fetch; a downloaded .excalidrawlib is imported from disk by the user. */
    const LIBRARY_URL = "https://libraries.excalidraw.com/";
    const browseLibraries = theme => {
      if (!netOn()) return false;
      const u = LIBRARY_URL + "?theme=" + (theme === "dark" ? "dark" : "light") + "&sort=default";
      hit("ext", u);
      if (typeof deps.openExternal === "function") Promise.resolve().then(() => deps.openExternal(u)).catch(e => console.error("[excalidraw] browse libraries:", e));
      return true;
    };
    /* one media binding per window: the backend image index (list_images, existing IPC) + the opensidian-img:
       scheme; nothing else is reachable from a drawing's image refs */
    let mediaP = null;
    const media = () => mediaP || (mediaP = loadMediaMod().then(M => ({
      M,
      api: M.createMedia({
        inv: () => (typeof deps.listImages === "function" ? deps.listImages() : []),
        schemeUrl: typeof window.__osCustomSchemeUrl === "function" ? (s, p) => window.__osCustomSchemeUrl(s, p) : undefined,
        mediaOn: typeof deps.mediaOn === "function" ? deps.mediaOn : undefined,
        decode: typeof deps.decode === "function" ? deps.decode : undefined,
      }),
    })).catch(e => { mediaP = null; throw e; }));

    class ExcalidrawView extends X.ItemView {
      constructor(leaf) {
        super(leaf);
        this.navigation = true; this.icon = "lucide-pen-tool";
        this.path = null; this.kind = null; this.kept = {};
        this.scene = null; this.meta = null; this.api = null; this.root = null;
        this.err = null; this.dirty = false; this.saves = 0; this.imgs = 0;
        this.file = null;                   // the vault TFile (rename hook views.js armRename, bookmarks / tab title pvNoteName)
        this.base = null; this.touched = false; this.tmr = null; this.saving = null; this.again = false; this.saveErr = false;
        this.rawFiles = {}; this.vaultIds = new Set(); this.apiWait = []; this.theme = null; this.unTheme = null; this.props = null;
        this.contentEl.classList.add("os-excalidraw-view");
        this.hostEl = document.createElement("div");
        this.hostEl.className = "os-excalidraw-host";
        this.hostEl.style.cssText = "position:absolute;inset:0";
        /* an edit is a version change AFTER user input in the editor. Upstream also mutates elements on its own
           (text re-measured when a font arrives, bumping .version); those are absorbed into the baseline, so an
           opened-and-closed drawing is never rewritten (harness excore steps 3/5/6: byte-identical) */
        for (const ev of ["pointerdown", "keydown", "paste", "drop"]) this.hostEl.addEventListener(ev, () => { this.touched = true; }, true);
        this.hostEl.addEventListener("pointerdown", () => this.grabFocus(), true);
        this.contentEl.style.position = "relative";
        this.contentEl.appendChild(this.hostEl);
        /* no anchor inside the editor navigates or opens anything (upstream's own "Browse libraries" link with an
           empty library URL would navigate the app page; help/publish links open a window): swallowed here, in
           every mode. The only way out is our Browse libraries control, network ON only */
        this.hostEl.addEventListener("click", e => {
          const a = e.target && e.target.closest && e.target.closest("a[href]");
          if (a && this.hostEl.contains(a)) e.preventDefault();
        }, true);
        /* goal excal-settings: Disable Excalidraw context menu. Captured on the view before it reaches the editor
           (upstream opens its menu from the canvas' contextmenu event, mouse right-click and touch long-press) */
        this.contentEl.addEventListener("contextmenu", e => {
          if (!opt("disableContextMenu")) return;
          try { e.preventDefault(); e.stopPropagation(); } catch (_) {}
          this.ctxBlocked = (this.ctxBlocked || 0) + 1; changed();
        }, true);
        /* goal excal-settings: Zoom to fit on view resize (debounced; a hidden tab's 0x0 is not a resize to fit) */
        if (typeof ResizeObserver === "function") {
          let rt = null, last = "";
          this.resizeObs = new ResizeObserver(() => {
            const r = this.hostEl.getBoundingClientRect(), k = Math.round(r.width) + "x" + Math.round(r.height);
            if (!r.width || !r.height || k === last) return;
            const first = !last; last = k;
            if (first || !opt("zoomToFitOnResize")) return;
            clearTimeout(rt); rt = setTimeout(() => this.fit(this.mid), 150);
          });
          try { this.resizeObs.observe(this.hostEl); } catch (_) {}
        }
        this.errEl = null; this.libEl = null;
        views.add(this);
        inpInstall();
        this.oc = 0; this.ocStale = 0;
        this.netSync();
      }
      /* the Browse libraries control exists only while network access is on ([exlib:x,y]) */
      netSync() {
        if (netOn() && !this.libEl) {
          const b = document.createElement("button");
          b.className = "os-excalidraw-browse mod-cta"; b.type = "button";
          b.textContent = tx("excal-browse", "Browse libraries");
          b.style.cssText = "position:absolute;right:64px;bottom:16px;z-index:5";
          b.addEventListener("click", e => { e.preventDefault(); e.stopPropagation(); browseLibraries(this.theme); });
          this.contentEl.appendChild(b); this.libEl = b;
        } else if (!netOn() && this.libEl) { this.libEl.remove(); this.libEl = null; }
      }
      getViewType() { return VIEW; }
      getDisplayText() { return this.path ? baseName(this.path) : "Excalidraw"; }
      getIcon() { return this.icon; }
      getState() { return this.path ? Object.assign({ file: this.path }, this.kept) : {}; }
      async setState(state) {
        const p = state && typeof state.file === "string" ? state.file : (state && state.file && state.file.path) || "";
        if (p && state && typeof state === "object") { const k = {}; for (const key of Object.keys(state)) if (key !== "file") k[key] = state[key]; this.kept = JSON.parse(JSON.stringify(k)); }
        if (!p || p === this.path) return;
        await this.loadPath(p);
      }
      setError(msg) {
        this.err = msg;
        if (this.errEl) { this.errEl.remove(); this.errEl = null; }
        if (msg) {
          const d = document.createElement("div");
          d.className = "os-excalidraw-error"; d.textContent = msg;
          d.style.cssText = "position:absolute;inset:auto 0 0 0;padding:8px 12px;color:var(--text-error, #c33)";
          this.contentEl.appendChild(d); this.errEl = d;
        }
        changed();
      }
      /* read + parse BEFORE letting go of what is shown; a drawing that does not parse is never written */
      async loadPath(p) {
        if (this.dirty || this.saving) await this.save();   // switching drawings in this tab: the edit lands first
        // a note routed here by its excalidraw-plugin frontmatter (wrapOpen) is a drawing note whatever its name
        const seq = this._seq = (this._seq || 0) + 1, kind = kindOf(p) || (/\.md$/i.test(p) ? "excalidraw.md" : null);
        if (!kind) { this.setError(tx("excal-err-type", "Not an Excalidraw file: " + p, { path: p })); return; }
        let text, codec, Ex, parsed;
        // the media helpers are optional for opening: without them the drawing shows, its images do not
        const md = media().catch(e => { console.error("[excalidraw] media:", e); return null; });
        try { [text, codec, Ex] = await Promise.all([deps.read(p, kind), loadCodec(), loadBundle(), cfgReady()]); }
        catch (e) { if (seq === this._seq) this.setError(tx("excal-err-open", "This drawing could not be opened: " + errText(e), { error: errText(e) })); return; }
        if (seq !== this._seq) return;
        try { parsed = codec.parseDrawing(text, kind); }
        catch (e) { this.path = p; this.kind = kind; this.setError(tx("excal-err-parse", "This drawing could not be read; the file was left unchanged: " + errText(e), { error: errText(e) })); return; }
        stp = stp0();   // [exis:] counts from this load on
        loadLog.n++; loadLog.last = String(p).split("/").pop() + "=" + ((parsed.scene && Array.isArray(parsed.scene.elements)) ? parsed.scene.elements.filter(e => e && !e.isDeleted).length : -1) + "/" + String(text).length;
        const m = await md;
        if (seq !== this._seq) return;
        /* the drawing's own inline images (scene.files, attacker text): only allow-listed, sniff-checked data: URLs
           reach the editor. The ORIGINAL entries are what gets saved back, dropped ones included: showing less
           never deletes data from the file */
        const raw = parsed.scene.files && typeof parsed.scene.files === "object" ? parsed.scene.files : {};
        const shown = m ? m.M.sanitizeFiles(raw).files : {};
        this.path = p; this.kind = kind; this.meta = parsed.meta; this.lastText = text;
        this.scene = Object.assign({}, parsed.scene, { files: shown });
        this.rawFiles = raw; this.vaultIds = new Set(); this.imgs = Object.keys(shown).length;
        this.file = deps.fileOf ? deps.fileOf(p) : null;
        this.dirty = false; this.base = null; this.touched = false; this.saveErr = false; this.setError(null);
        this.mount(Ex, m);
        try { if (this.leaf && this.leaf.updateHeader) this.leaf.updateHeader(); } catch (_) {}
        changed();
        // images arrive after the editor is up (setState does not wait for them); tests await view.imgP
        this.imgP = m ? this.loadVaultImages(seq, m, p).catch(e => console.error("[excalidraw] images:", e)) : Promise.resolve();
      }
      /* "## Embedded Files" (fileId: [[vault path]]) of a drawing note: each ref resolves ONLY to a member of the
         backend image index and loads through the opensidian-img: scheme (media.js). A refused or missing image is
         a notice, not an error: the drawing stays editable (err=0) and its section is written back unchanged.
         The loaded files are display-only: excluded from the edit fingerprint and from what is saved. */
      async loadVaultImages(seq, m, p) {
        const emb = this.meta && Array.isArray(this.meta.embedded) ? this.meta.embedded : [];
        const want = emb.filter(e => e && typeof e.fileId === "string" && !Object.prototype.hasOwnProperty.call(this.rawFiles, e.fileId));
        if (!want.length) return;
        try { m.api.invalidate(); } catch (_) {}
        const got = [], fails = [];
        for (const e of want) {
          const ref = typeof e.path === "string" && e.path ? e.path : String(e.link || "");
          try {
            const vp = await m.api.resolveEmbedded(p, ref);
            if (!vp) throw new m.M.MediaError(m.M.normalizeRef(ref) ? "not-found" : "path");
            const r = await m.api.loadEmbedded(vp);
            got.push({ id: e.fileId, mimeType: r.mime, dataURL: r.dataURL, created: 0 });
          } catch (err) { fails.push({ ref, err }); }
          if (seq !== this._seq) return;
        }
        if (got.length) {
          const api = await this.apiReady(seq);
          if (!api || seq !== this._seq) return;
          for (const f of got) this.vaultIds.add(f.id);
          try { api.addFiles(got); this.imgs += got.length; } catch (err) { console.error("[excalidraw] addFiles:", err); for (const f of got) this.vaultIds.delete(f.id); }
          changed();
        }
        if (fails.length && typeof deps.notify === "function") {
          const { ref, err } = fails[0], code = err && err.code || "not-found", name = String(ref).replace(/^!?\[\[|\]\]$/g, "").split("|")[0];
          const en = code === "media-off" ? "Images are not shown: Settings › Security › Render media is off."
            : code === "path" ? "Image “" + name + "” was not loaded: the path is outside the vault or not allowed."
            : "Image “" + name + "” could not be found in this vault.";
          try { deps.notify(tx("excal-img-" + code, en, { name })); } catch (_) {}
        }
      }
      /* the editor API of the CURRENT mount (a path switch remounts: key = path) */
      apiReady(seq) {
        if (this.api) return Promise.resolve(this.api);
        return new Promise(res => { this.apiWait.push(api => res(seq === this._seq ? api : null)); });
      }
      /* #578 D3: a drawing on upstream's DEFAULT white (#ffffff / #fff, also what an absent value restores to) is
         shown on a transparent view background, so the editor root (= the note background of the theme) shows
         through in light and dark. Runtime appState only: snapshot() writes the file's own value back, so no file
         changes. A colour the user picked is content and shows as is: the first background the user picks on this
         mount (bgShimOut, from onChange) drops the shim, so a later pick of "transparent" is saved as transparent */
      bgShimIn(ap) {
        this.bgShim = null;
        const v = ap.viewBackgroundColor == null ? "#ffffff" : String(ap.viewBackgroundColor);
        if (/^#fff(fff)?$/i.test(v)) { this.bgShim = v; ap.viewBackgroundColor = "transparent"; }
        return ap;
      }
      /* #589 follow-up: once the loaded editor of THIS mount shows any background other than the shimmed
         "transparent", the user changed it (load-time states are skipped: isLoading, or an api not yet committed),
         so the value on screen is the user's and is saved as is. A theme switch never touches viewBackgroundColor */
      bgShimOut(mid, st) {
        if (!this.bgShim || !st || st.isLoading || this.apiMid !== mid || mid !== this.mid) return;
        if (st.viewBackgroundColor !== "transparent") this.bgShim = null;
      }
      props0(theme) {
        const s = this.scene || { elements: [], appState: {}, files: {} };
        /* ONE live Excalidraw instance per view: every mount gets a fresh id (also the React key, so a reload of
           the same path is a real remount with its initialData), and only callbacks of the CURRENT mount reach the
           view: a late excalidrawAPI / onChange of an older instance can no longer replace the api or eat edits */
        const mid = this.mid = (this.mid || 0) + 1; this.mounts = (this.mounts || 0) + 1; xtp("M" + mid);
        this.ild = (s.elements || []).filter(e => e && !e.isDeleted).length; this.elC = undefined; this.ocC = undefined; this.cn = undefined;
        return Object.assign(offlineProps(), {
          key: this.path + "#" + mid,
          /* the file's appState through upstream's export filter first (persistAppState): runtime keys a file may
             carry (isLoading, collaborators, ...) must not reach the editor's restoreAppState */
          initialData: { elements: s.elements || [], appState: Object.assign(this.bgShimIn(persistAppState(this.Ex, s.appState)), { theme }), files: s.files || {} },
          theme,
          // goal excal-export: the Export image dialog proposes the drawing's own name (upstream: state.name || props.name; never saved: name is not an export key)
          name: baseName(this.path || "").replace(/\.excalidraw$/i, "") || undefined,
          langCode: deps.lang ? deps.lang() : "en",
          /* goal excal-settings: Show splash screen in new drawings = upstream's welcome screen (shown on an empty scene
             only), WITHOUT its centre menu: "Load scene" opens a file picker outside the vault (file access stays
             vault-confined, excal_io) and the clickable menu sits in the middle of the canvas, where a first click
             to start drawing landed on it. Logo, heading and the hints stay; Help remains on "?" and the main menu */
          children: opt("showSplashscreen") ? welcomeEl(this.Ex) : undefined,
          excalidrawAPI: api => {
            if (mid !== this.mid || !api) return;
            /* React's concurrent render may construct Excalidraw more than once and discard all but one instance:
               each construction hands out its own api, and a discarded one never mounts (its scene stays empty and
               isLoading stays true). Only commit the api of the instance that actually finished loading, so the
               scene check, saves and waiters never talk to a dead editor */
            this.apiCand = api; this.apiCands = (this.apiCands || 0) + 1;
            this.commitApi(mid, api, 0);
          },
          onChange: (els, st, files) => {
            if (mid !== this.mid) { this.ocStale++; return; }
            this.oc++;
            try { const ty = st && st.activeTool ? String(st.activeTool.type).slice(0, 4) : "-"; if (ty !== this.xtT) { this.xtT = ty; xtp("T" + ty + (st.showWelcomeScreen ? "w" : "")); } } catch (_) {}
            this.bgShimOut(mid, st);
            this.onEdit(els, files);
          },
        });
      }
      commitApi(mid, api, n) {
        xtp("C" + n);
        if (mid !== this.mid || this.apiCand !== api) return;
        let loading = false; try { const s = api.getAppState(); loading = !!(s && s.isLoading === true); } catch (_) { loading = true; }
        if (loading) { if (n < 2000 && this.hostEl && this.hostEl.isConnected !== false) setTimeout(() => this.commitApi(mid, api, n + 1), 25); return; }
        this.api = api; this.apiMid = mid;
        try { this.elC = api.getSceneElements().length; } catch (_) { this.elC = -2; } this.ocC = this.oc; this.cn = n;
        const w = this.apiWait; this.apiWait = []; for (const f of w) f(api);
        this.ensureScene(mid);
        this.applyOpts(mid, api);
        this.grabFocus();
        changed();
      }
      /* goal excal-settings: default mode, pen mode and the export dialog presets on the new editor (appState only:
         an untouched drawing is never written), then Zoom to fit on file open */
      applyOpts(mid, api) {
        xtp("O");
        if (typeof api.updateScene === "function") {
          try { api.updateScene({ appState: optAppState(this.theme) }); this.optsAt = mid; } catch (e) { console.error("[excalidraw] options:", e); }
        }
        if (opt("zoomToFitOnOpen")) { this.fit(mid); setTimeout(() => this.fit(mid), 300); }   // again after a late scene repair
      }
      /* Zoom to fit: the whole scene into the view, never above Zoom to fit max ZOOM level */
      fit(mid) {
        const api = this.api;
        if (!api || mid !== this.mid || this.apiMid !== mid || typeof api.scrollToContent !== "function") return;
        let els = []; try { els = api.getSceneElements(); } catch (_) { return; }
        if (!els.length) return;
        const max = Number(opt("zoomToFitMaxLevel")) || 2;
        try { api.scrollToContent(els, { fitToViewport: true, viewportZoomFactor: 0.9, maxZoom: max, minZoom: 0.1 }); this.fits = (this.fits || 0) + 1; changed(); }
        catch (e) { console.error("[excalidraw] zoom to fit:", e); }
      }
      /* the parsed scene must be what the CURRENT instance shows: if initialData did not land (el0 = live count at
         api arrival < parsed), apply it once through updateScene on this api. An untouched view absorbs the
         resulting onChange into its baseline (onEdit), so this is never a write */
      ensureScene(mid) {
        /* goal excal-new: count only what upstream's own load keeps (restoreElements drops selection boxes and
           invisibly small shapes, e.g. a 0x0 shape saved mid-drag). Counting the raw file made the safety net
           re-add a shape stock Excalidraw drops, and fire on a scene that had in fact landed in full */
        let els = this.scene && Array.isArray(this.scene.elements) ? this.scene.elements : [];
        try { if (this.Ex && typeof this.Ex.restoreElements === "function") els = this.Ex.restoreElements(els, null, { refreshDimensions: false, repairBindings: false }) || []; }
        catch (e) { console.error("[excalidraw] restoreElements:", e); }
        const want = els.filter(e => e && !e.isDeleted).length;
        const check = () => {
          if (mid !== this.mid || !this.api || this.apiMid !== mid || this.touched) return;
          let have = 0; try { have = this.api.getSceneElements().length; } catch (_) { return; }
          if (this.el0 === undefined) this.el0 = have;
          if (have >= want || !want) return;
          try { this.api.updateScene({ elements: els }); this.fixes = (this.fixes || 0) + 1; changed(); }
          catch (e) { console.error("[excalidraw] updateScene:", e); }
        };
        this.el0 = undefined;
        setTimeout(check, 0); setTimeout(check, 250);
      }
      /* keyboard input belongs to the editor once the user points into it: a focused editor outside this view (the
         note editor a drawing note replaced in place keeps focus while hidden) would otherwise take the tool keys */
      grabFocus() {
        xtp("G");
        try {
          const a = document.activeElement;
          if (a && a !== document.body && !this.hostEl.contains(a)) a.blur();
          const c = this.hostEl.querySelector(".excalidraw");
          if (c && c.focus && !this.hostEl.contains(document.activeElement)) c.focus({ preventScroll: true });
        } catch (_) {}
      }
      mount(Ex, m) {
        if (!this.root) this.root = Ex.createRoot(this.hostEl);
        this.Ex = Ex; this.api = null; this.apiCand = null;
        // goal excal-settings: Existing drawings to match the app theme (ON) or the theme the file was saved with (OFF)
        this.theme = themeOf(deps.theme ? deps.theme() : "light", this.scene && this.scene.appState);
        this.props = this.props0(this.theme);
        this.root.render(Ex.React.createElement(Ex.Excalidraw, this.props));
        /* follow the app's light/dark switch live (body.theme-dark / :root[data-theme]); the theme prop is
           controlled, so a re-render with the new value repaints the canvas. Theme is appState: never a write */
        if (!this.unTheme && m && typeof document !== "undefined") {
          try { this.unTheme = m.M.watchTheme(document, t => this.applyTheme(t)); } catch (_) { this.unTheme = null; }
        }
      }
      applyTheme(t) {
        if (!opt("matchThemeTrigger")) return;   // goal excal-settings: Excalidraw to follow when the app theme changes
        t = t === "dark" ? "dark" : "light";
        if (t === this.theme || !this.root || !this.Ex || !this.props) { this.theme = t; return; }
        this.theme = t;
        this.props = Object.assign({}, this.props, { theme: t });
        this.root.render(this.Ex.React.createElement(this.Ex.Excalidraw, this.props));
        // the export preset follows: "Export image with theme" = the drawing's theme
        try { if (this.api && typeof this.api.updateScene === "function") this.api.updateScene({ appState: { exportWithDarkMode: !!opt("exportWithTheme") && t === "dark" } }); } catch (_) {}
        changed();
      }
      /* onChange fires on every scene / appState update (pointer moves, scroll, selection). Only an element or
         file change after user input marks the drawing dirty and arms the debounced save; appState alone
         (zoom, scroll, selection, theme) never writes */
      onEdit(els, files) {
        if (!this.path || this.err && !this.saveErr) return;
        const s = sigOf(els, files, this.vaultIds);
        if (this.base === null || !this.touched) { this.base = s; return; }
        if (s === this.base) return;
        this.base = s;
        if (!this.dirty) { this.dirty = true; changed(); }
        this.schedule();
      }
      schedule() { clearTimeout(this.tmr); this.tmr = setTimeout(() => { this.tmr = null; this.save(); }, SAVE_MS); }
      /* the scene as upstream exports it: live elements, the saved appState subset (format.js sceneDoc), files */
      snapshot() {
        const a = this.api, live = a.getFiles() || {}, files = {};
        /* the file's own entries as read (sanitized-away ones included), then images added in the editor; vault
           images shown from "## Embedded Files" stay out of the JSON (the section keeps referencing them) */
        for (const id of Object.keys(this.rawFiles || {})) files[id] = this.rawFiles[id];
        for (const id of Object.keys(live)) if (!this.vaultIds.has(id) && !Object.prototype.hasOwnProperty.call(files, id)) files[id] = live[id];
        /* appState: stock parity, ONLY what upstream's serializeAsJSON exports from the live editor (persistAppState).
           The file's own runtime keys (an earlier build wrote them) are dropped as well, exactly as stock re-saves */
        const as = persistAppState(this.Ex, a.getAppState() || {});
        if (this.bgShim && as.viewBackgroundColor === "transparent") as.viewBackgroundColor = this.bgShim;   // #578 D3
        // goal excal-settings: with "Existing drawings to match the app theme" OFF a drawing reopens in the theme it was
        // saved with, so that theme is kept in the file (the default, ON, writes stock's appState unchanged)
        if (!opt("matchThemeAlways") && (this.theme === "dark" || this.theme === "light")) as.theme = this.theme;
        return { elements: a.getSceneElements(), appState: as, files };
      }
      /* serialize with the codec (same kind and block kind as the source, untouched parts byte-identical) and write
         through the vault: .excalidraw.md = write_note, .excalidraw = excal_io write. One write at a time; an edit
         during a write saves again after it. A failed write keeps dirty=1 and says so (err=1) */
      async save() {
        if (this.tmr) { clearTimeout(this.tmr); this.tmr = null; }
        if (this.saving) { this.again = true; return this.saving; }
        if (!this.dirty || !this.api || !this.path) return;
        const path = this.path, kind = this.kind;
        const run = (async () => {
          let text;
          try {
            const codec = await loadCodec();
            text = codec.serializeDrawing(this.snapshot(), this.meta, kind);
          } catch (e) { this.saveErr = true; this.setError(tx("excal-err-save", "This drawing could not be saved: " + errText(e), { error: errText(e) })); return; }
          this.dirty = false;
          if (text === this.lastText) { changed(); return; }
          try {
            await deps.write(path, kind, text);
            this.lastText = text; this.saves++;
            if (this.saveErr) { this.saveErr = false; this.setError(null); }
          } catch (e) {
            this.dirty = true; this.saveErr = true;
            this.setError(tx("excal-err-save", "This drawing could not be saved: " + errText(e), { error: errText(e) }));
          }
          changed();
        })();
        this.saving = run;
        try { await run; } finally {
          this.saving = null;
          if (this.again) { this.again = false; if (this.dirty) await this.save(); }
        }
      }
      onRename(f) {
        if (!f || !f.path) return;
        /* a renamed drawing note stays a note (Drawing.excalidraw.md -> Board.md keeps the excalidraw-plugin
           frontmatter); a plain drawing renamed to another type is no longer ours: no further writes */
        const p = String(f.path), k = kindOf(p) || (this.kind === "excalidraw.md" && /\.md$/i.test(p) ? "excalidraw.md" : null);
        this.path = p; this.file = f;
        if (k) this.kind = k;
        else { this.dirty = false; clearTimeout(this.tmr); this.tmr = null; this.setError(tx("excal-err-type", "Not an Excalidraw file: " + p, { path: p })); }
        try { if (this.leaf && this.leaf.updateHeader) this.leaf.updateHeader(); } catch (_) {}
        changed();
      }
      /* census: tool / newElement type / editingTextElement (0|1) of this view's Excalidraw ("-" without an api) */
      stOf() {
        try {
          const s = this.api && this.api.getAppState(); if (!s) return "-";
          return String(s.activeTool ? s.activeTool.type : "-").slice(0, 10) + "/" + (s.newElement ? String(s.newElement.type).slice(0, 10) : "-") + "/" + (s.editingTextElement ? 1 : 0);
        } catch (_) { return "?"; }
      }
      toolOf() { try { const s = this.api && this.api.getAppState(); return s && s.activeTool ? String(s.activeTool.type).slice(0, 10) : "-"; } catch (_) { return "?"; } }
      /* views whose editor is still mounted (root) and whose container is in the DOM: must be the open tabs */
      liveViews() { let n = 0; for (const v of views) if (v.root && v.containerEl && v.containerEl.isConnected) n++; return n; }
      liveCount() {
        const a = this.api; if (!a) return 0;
        try { return a.getSceneElements().length; } catch (_) { return 0; }
      }
      /* census [exc:<path>|fmt=|el=|img=|th=|dirty=|saves=|net=|err=|x,y,w,h] (harness 999-excore contract) */
      /*#census-fn*/
      census() {
        if (!this.path || this.containerEl.hidden) return "";
        const r = this.hostEl.getBoundingClientRect();
        if (!r.width || !r.height) return "";
        const fmt = this.kind === "excalidraw" ? "plain" : this.meta && this.meta.blockKind === "compressed-json" ? "cz" : "json";
        let th = "light"; try { th = this.api ? this.api.getAppState().theme : th; } catch (_) {}
        return "[exc:" + this.path + "|fmt=" + fmt + "|el=" + this.liveCount() + "|img=" + this.imgs + "|th=" + th +
          "|dirty=" + (this.dirty ? 1 : 0) + "|saves=" + this.saves + "|net=" + (netOn() ? 1 : 0) + "|err=" + (this.err ? 1 : 0) +
          "|" + Math.round(r.left) + "," + Math.round(r.top) + "," + Math.round(r.width) + "," + Math.round(r.height) + "]" +
          " [exdbg:api=" + (this.api ? 1 : 0) + ",sc=" + (this.scene && Array.isArray(this.scene.elements) ? this.scene.elements.length : -1) +
          ",v=" + views.size + ",root=" + (this.root ? 1 : 0) + ",host=" + (this.hostEl && this.hostEl.isConnected ? 1 : 0) +
          ",mounts=" + (this.mounts || 0) + ",mid=" + (this.mid || 0) + ",ac=" + (this.apiCands || 0) + ",aid=" + (this.apiMid || 0) + ",ild=" + (this.ild === undefined ? -1 : this.ild) + ",elC=" + (this.elC === undefined ? -1 : this.elC) + ",ocC=" + (this.ocC === undefined ? -1 : this.ocC) + ",cn=" + (this.cn === undefined ? -1 : this.cn) + ",el0=" + (this.el0 === undefined ? -1 : this.el0) + ",fix=" + (this.fixes || 0) + ",oc=" + this.oc + "/" + this.ocStale + ",t=" + (this.touched ? 1 : 0) +
          ",tool=" + this.toolOf() + ",live=" + this.liveViews() + "] [xtl:" + xtl.join(",") + "]" + inpTok() + stpTok() + this.libTok() + this.optTok() + this.expTok();
      }
      /* goal excal-settings census [exopt:zen=|view=|pen=|emb=|scale=|bg=|dark=|zoom=|fit=|ctx=|ws=] (harness excalset):
         the live editor's mode / pen / export presets, its zoom, zoom-to-fit and blocked context menus so far, and
         whether the welcome screen is shown */
      /*#census-fn*/
      optTok() {
        let s = null; try { s = this.api ? this.api.getAppState() : null; } catch (_) { s = null; }
        if (!s) return "";
        const b = v => (v ? 1 : 0);
        let ws = 0; try { ws = b(this.hostEl.querySelector && this.hostEl.querySelector(".welcome-screen-center")); } catch (_) {}
        let wsm = 0; try { wsm = this.hostEl.querySelectorAll ? this.hostEl.querySelectorAll(".welcome-screen-menu-item").length : 0; } catch (_) {}   // centre menu items (none: no outside-vault Load scene)
        let wsd = 0; try { wsd = this.hostEl.querySelectorAll ? this.hostEl.querySelectorAll(".welcome-screen-decor").length : 0; } catch (_) {}   // goal excal-on: the welcome hints (none while the splash is off)
        const z = s.zoom && typeof s.zoom.value === "number" ? Math.round(s.zoom.value * 100) / 100 : -1;
        return " [exopt:zen=" + b(s.zenModeEnabled) + "|view=" + b(s.viewModeEnabled) + "|pen=" + b(s.penMode) + "|emb=" + b(s.exportEmbedScene) +
          "|scale=" + (s.exportScale || 0) + "|bg=" + b(s.exportBackground) + "|dark=" + b(s.exportWithDarkMode) + "|zoom=" + z +
          "|fit=" + (this.fits || 0) + "|ctx=" + (this.ctxBlocked || 0) + "|ws=" + ws + "|wsm=" + wsm + "|wsd=" + wsd + "]";
      }
      /*#census-fn*/
      libTok() {
        if (!this.libEl || !this.libEl.isConnected) return "";
        const b = this.libEl.getBoundingClientRect();
        return b.width && b.height ? " [exlib:" + Math.round(b.left + b.width / 2) + "," + Math.round(b.top + b.height / 2) + "]" : "";
      }
      /* goal excal-export census [exdlg:png@x,y|svg@x,y|clip@x,y] while this view's Export image dialog is open: the
         centres of its buttons in upstream order (PNG, SVG, then Copy to clipboard when the webview offers it) */
      /*#census-fn*/
      expTok() {
        if (!expOpen(this)) return "";
        let m = null; try { m = document.querySelector(".excalidraw-modal-container .ImageExportModal"); } catch (_) { m = null; }
        if (!m) return " [exdlg:]";
        const names = ["png", "svg", "clip"], out = [];
        const bs = m.querySelectorAll(".ImageExportModal__settings__buttons__button");
        for (let i = 0; i < bs.length && i < names.length; i++) {
          const b = bs[i].getBoundingClientRect();
          if (b.width && b.height) out.push(names[i] + "@" + Math.round(b.left + b.width / 2) + "," + Math.round(b.top + b.height / 2));
        }
        return " [exdlg:" + out.join("|") + "]";
      }
      /* goal excal-export (#606): the Export image dialog's PNG / SVG bytes (installExport) -> a NEW file next to
         this drawing, named after the dialog's file name; a taken name moves on to "<name> 1.png", ... (Rust
         excal_io export is create-new only: nothing is ever overwritten). The dialog's own choices (scale,
         background, dark mode, embed scene) are already in the bytes. A notice says where it went or why not. */
      async exportImage(blob, download) {
        const say = m => { try { if (typeof deps.notify === "function") deps.notify(m); } catch (_) {} };
        const { stem, ext } = exportName(download, this.path, blob && blob.type);
        try {
          if (typeof deps.exportImage !== "function") throw new Error("export is not available");
          let bytes = new Uint8Array(await blob.arrayBuffer());
          if (ext === ".svg") bytes = new TextEncoder().encode(cleanSvg(new TextDecoder().decode(bytes)));
          const data = b64Of(bytes);
          let wrote = null;
          for (let i = 0; wrote === null; i++) {
            try { wrote = String(await deps.exportImage(exportPath(this.path, stem, ext, i), data)); }
            catch (e) { if (!/^EEXIST/.test(errText(e)) || i >= EXPORT_TRIES) throw e; }
          }
          exp.n++; exp.last = wrote;
          say(tx("excal-export-done", "Exported to " + wrote, { path: wrote }));
          changed();
          return wrote;
        } catch (e) {
          const m = errText(e);
          console.error("[excalidraw] export:", m);
          exp.last = "err:" + (m.match(/^[A-Z]+/) || ["?"])[0];
          say(tx("excal-export-failed", "Image not exported: " + m, { error: m }));
          changed();
          return null;
        }
      }
      async onClose() {
        // a pending edit is written before the editor goes (close inside the debounce window)
        if (this.dirty || this.saving) { try { await this.save(); } catch (e) { console.error("[excalidraw] save on close:", e); } }
        views.delete(this);
        try { if (this.root) this.root.unmount(); } catch (e) { console.error("[excalidraw] unmount:", e); }
        if (this.unTheme) { try { this.unTheme(); } catch (_) {} this.unTheme = null; }
        if (this.resizeObs) { try { this.resizeObs.disconnect(); } catch (_) {} this.resizeObs = null; }
        this._seq = (this._seq || 0) + 1;     // a pending image load for this view stops here
        const w = this.apiWait; this.apiWait = []; for (const f of w) f(null);
        if (this.libEl) { this.libEl.remove(); this.libEl = null; }
        this.root = null; this.api = null; this.apiCand = null; this.props = null;
      }
    }

    /* ------------------------------------------------------------ the core plugin
       app.internalPlugins.plugins.excalidraw. enabled (per vault, ON by default: goal excal-on) decides whether
       our view type and the .excalidraw extension are registered. _loaded = we actually serve
       (false while the community plugin's view type holds the field). */
    const reg = () => app.viewRegistry;
    let registered = false, stepped = false, hooked = false;
    const communityPresent = () => Object.prototype.hasOwnProperty.call(reg().viewByType, COMMUNITY_VIEW);
    function register() {
      if (registered) return;
      const r = reg();
      hook();
      if (communityPresent()) { stepped = true; return; }
      stepped = false;
      if (!Object.prototype.hasOwnProperty.call(r.viewByType, VIEW)) r.registerView(VIEW, plugin.views[VIEW]);
      for (const e of EXTS) if (!r.isExtensionRegistered(e)) r.registerExtensions([e], VIEW);
      registered = true;
      wrapOpen();
    }
    function unregister() {
      const r = reg();
      if (!registered) return;
      registered = false;
      unwrapOpen();
      for (const e of EXTS) if (r.getTypeByExtension(e) === VIEW) r.unregisterExtensions([e]);
      if (r.viewByType[VIEW] === plugin.views[VIEW]) r.unregisterView(VIEW);
    }
    /* a drawing NOTE opens in our view: every open (explorer, switcher, wikilink: views.js PV.openAs probes the
       wrapper chain; plugin leaf.openFile) reaches WorkspaceLeaf.prototype.setViewState as {type:"markdown",
       state:{file}}, the seam stock plugins use. Only while we are registered (on, not stepped aside); the
       wrapper is removed again on unregister unless something wrapped above it, in which case it stays inert. */
    let wrapped = null;
    function isDrawingNote(p) {
      if (/\.excalidraw\.md$/i.test(p)) return true;
      if (!/\.md$/i.test(p)) return false;
      try {
        const mc = app.metadataCache, f = app.vault.getAbstractFileByPath(p);
        const fm = f && mc && mc.getFileCache && (mc.getFileCache(f) || {}).frontmatter;
        return !!(fm && Object.prototype.hasOwnProperty.call(fm, "excalidraw-plugin"));
      } catch (_) { return false; }
    }
    function wrapOpen() {
      const WL = X.WorkspaceLeaf;
      if (wrapped || !WL || !WL.prototype || typeof WL.prototype.setViewState !== "function") return;
      const prev = WL.prototype.setViewState;
      const mine = function (vs, eState) {
        if (registered && vs && vs.type === "markdown" && vs.state && typeof vs.state.file === "string" && isDrawingNote(vs.state.file))
          vs = Object.assign({}, vs, { type: VIEW });
        return prev.call(this, vs, eState);
      };
      WL.prototype.setViewState = mine;
      wrapped = { WL, mine, prev };
    }
    function unwrapOpen() {
      if (wrapped && wrapped.WL.prototype.setViewState === wrapped.mine) { wrapped.WL.prototype.setViewState = wrapped.prev; wrapped = null; }
    }
    /* step aside: "view-registered" fires synchronously inside registerView, before the community plugin's
       registerExtensions(["excalidraw"]) — dropping ours there lets its registration succeed */
    function hook() {
      if (hooked) return;
      hooked = true;
      const r = reg();
      r.on("view-registered", type => {
        if (type !== COMMUNITY_VIEW || !plugin.enabled) return;
        stepped = true; unregister(); changed();
      });
      r.on("view-unregistered", type => {
        if (type !== COMMUNITY_VIEW || !plugin.enabled || !plugin._on) return;
        stepped = false; register(); changed();
      });
    }

    const pref = deps.pref || { get: () => null, set() {} };
    const plugin = {
      id: "excalidraw",
      enabled: pref.get() === true,           // off until the vault is known: settings.js boot read turns it on (no key = on)
      _on: false,
      get _loaded() { return this._on && registered; },
      instance: { id: "excalidraw", name: "Excalidraw", description: "Open, create and edit Excalidraw drawings (.excalidraw, .excalidraw.md).", defaultOn: true },
      views: { [VIEW]: coreTag(leaf => new ExcalidrawView(leaf)) },
      steppedAside: () => stepped,
      net,
      async load() { this._on = true; if (this.enabled) { installProbe(); installExport(); register(); netRefresh(); } },
      async unload() { unregister(); this._on = false; },
      async enable() { this.enabled = true; pref.set(true); sync(); await this.load(); changed(); },
      async disable() { this.enabled = false; pref.set(false); sync(); unregister(); changed(); },
      async toggle(on) { return on ? this.enable() : this.disable(); },
    };
    const sync = () => { if (deps.config) deps.config.excalidraw = plugin.enabled; };
    sync();
    /* [exc:..] per open view (+ [exlib:x,y]), and [xnet:<n>|<kind>] while the plugin is on (the probe) */
    /*#census-fn*/
    const censusTok = () => {
      let t = "";
      for (const v of views) { const c = v.census(); if (c) t += " " + c; }
      if (probed && plugin.enabled) t += " [xnet:" + probe.n + "|" + probe.kind + "]";
      // goal excal-export: [exexp:<exports written>|<last vault path or err:CODE>] after the first export attempt
      if (exp.n || exp.last !== "-") t += " [exexp:" + exp.n + "|" + String(exp.last).replace(/[\[\]|\s]+/g, "_").slice(-80) + "]";
      return t;
    };
    /* the bytes of a new, empty plain drawing (upstream JSON envelope, via the codec) */
    /* goal excal-settings: o.template = Settings' "Excalidraw template file" (a vault path). An existing .excalidraw /
       .excalidraw.md there seeds the new drawing (its elements, inline images and persistent appState, its theme);
       a missing or unreadable one = the empty scene, as before. Read through deps.read (excal_io / read_note: vault
       only). "New drawing to match the app theme" writes the app theme into a template-less new drawing, which
       only shows while existing drawings do not follow the app theme (they always open in it otherwise). */
    const newFileText = async o => {
      const codec = await loadCodec();
      const tp = o && typeof o.template === "string" ? o.template.replace(/^\/+/, "") : "";
      const tk = tp ? kindOf(tp) : null;
      let scene = { elements: [], appState: {}, files: {} };
      if (tk) {
        try {
          const t = codec.parseDrawing(await deps.read(tp, tk), tk).scene;
          const as = persistAppState(await loadBundle(), t.appState);
          if (t.appState && (t.appState.theme === "dark" || t.appState.theme === "light")) as.theme = t.appState.theme;
          scene = { elements: Array.isArray(t.elements) ? t.elements.filter(e => e && !e.isDeleted) : [], appState: as,
            files: t.files && typeof t.files === "object" ? t.files : {} };
        } catch (e) { if (!/not ?found|ENOENT|No such file/i.test(String(e && e.message || e))) console.error("[excalidraw] template " + tp + ":", e); }
      }
      if (!tk || !scene.elements.length && !Object.keys(scene.appState).length) {
        if (opt("matchTheme") && !opt("matchThemeAlways") && deps.theme && deps.theme() === "dark") scene.appState = { theme: "dark" };
      }
      return codec.serializeDrawing(scene, null, "excalidraw");
    };
    /* goal excal-new: write every open drawing's pending edit NOW (a debounce timer still armed, or a write in
       flight) — the app quit / vault switch flush (main.js leaveVault). -> the paths still dirty afterwards (the
       write failed; each view already shows its "could not be saved" error) */
    const flush = async () => {
      const left = [];
      for (const v of [...views]) {
        if (!(v.dirty || v.saving || v.tmr)) continue;
        try { await v.save(); } catch (e) { console.error("[excalidraw] flush:", e); }
        if (v.dirty) left.push(v.path || "?");
      }
      return left;
    };
    return { plugin, flush, ExcalidrawView, VIEW, isRegistered: () => registered, isDrawingNote, loadLog, census: censusTok, kindOf, loadBundle, loadCodec, offlineProps, newFileText, net, probe, browseLibraries, persistAppState, exp, installExport };
  }

  /* the appState filter, pure (no host): unit-tested against the REAL vendored bundle (excal_bundle.test.mjs) */
  excalFactory.persistAppState = persistAppState;
  excalFactory.exportName = exportName; excalFactory.exportPath = exportPath; excalFactory.cleanSvg = cleanSvg;   // goal excal-export
  Object.defineProperty(window, "__osExcalFactory", {
    configurable: true, enumerable: false, writable: false,
    value: excalFactory,
  });
})();
