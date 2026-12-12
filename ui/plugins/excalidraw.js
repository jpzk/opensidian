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
   EXCALIDRAW_ASSET_PATH = our own origin. "Allow network access" (per vault,
   native consent on enable) is the ONLY way any networked feature appears. */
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
  const SAVE_MS = 400;                // autosave debounce after the last edit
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
      window.EXCALIDRAW_ASSET_PATH = ASSET_PATH;
      if (!document.querySelector('link[data-os-excal]')) {
        const l = document.createElement("link");
        l.rel = "stylesheet"; l.href = ASSET_PATH + "excalidraw.css"; l.dataset.osExcal = "1";
        document.head.appendChild(l);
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

    /* the props that keep the editor offline (see header). Network-on props are added in ONE place
       (netProps), and only while the per-vault toggle is on with the app-side consent grant. */
    function offlineProps() {
      return {
        isCollaborating: false,
        validateEmbeddable: false,            // no web embeds: nothing becomes an iframe
        renderEmbeddable: () => null,
        UIOptions: { canvasActions: { export: { saveFileToDisk: false }, loadScene: false, saveToActiveFile: false }, tools: { image: true } },
      };
    }
    const netOn = () => !!(deps.net && deps.net.get && deps.net.get() === true);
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
        this.contentEl.style.position = "relative";
        this.contentEl.appendChild(this.hostEl);
        this.errEl = null;
        views.add(this);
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
        try { [text, codec, Ex] = await Promise.all([deps.read(p, kind), loadCodec(), loadBundle()]); }
        catch (e) { if (seq === this._seq) this.setError(tx("excal-err-open", "This drawing could not be opened: " + errText(e), { error: errText(e) })); return; }
        if (seq !== this._seq) return;
        try { parsed = codec.parseDrawing(text, kind); }
        catch (e) { this.path = p; this.kind = kind; this.setError(tx("excal-err-parse", "This drawing could not be read; the file was left unchanged: " + errText(e), { error: errText(e) })); return; }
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
      props0(theme) {
        const s = this.scene || { elements: [], appState: {}, files: {} };
        return Object.assign(offlineProps(), {
          key: this.path,
          initialData: { elements: s.elements || [], appState: Object.assign({}, s.appState, { theme }), files: s.files || {} },
          theme,
          langCode: deps.lang ? deps.lang() : "en",
          excalidrawAPI: api => { this.api = api; const w = this.apiWait; this.apiWait = []; for (const f of w) f(api); changed(); },
          onChange: (els, st, files) => this.onEdit(els, files),
        });
      }
      mount(Ex, m) {
        if (!this.root) this.root = Ex.createRoot(this.hostEl);
        this.Ex = Ex; this.api = null;
        this.theme = deps.theme ? deps.theme() : "light";
        this.props = this.props0(this.theme);
        this.root.render(Ex.React.createElement(Ex.Excalidraw, this.props));
        /* follow the app's light/dark switch live (body.theme-dark / :root[data-theme]); the theme prop is
           controlled, so a re-render with the new value repaints the canvas. Theme is appState: never a write */
        if (!this.unTheme && m && typeof document !== "undefined") {
          try { this.unTheme = m.M.watchTheme(document, t => this.applyTheme(t)); } catch (_) { this.unTheme = null; }
        }
      }
      applyTheme(t) {
        t = t === "dark" ? "dark" : "light";
        if (t === this.theme || !this.root || !this.Ex || !this.props) { this.theme = t; return; }
        this.theme = t;
        this.props = Object.assign({}, this.props, { theme: t });
        this.root.render(this.Ex.React.createElement(this.Ex.Excalidraw, this.props));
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
        return { elements: a.getSceneElements(), appState: a.getAppState(), files };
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
      liveCount() {
        const a = this.api; if (!a) return 0;
        try { return a.getSceneElements().length; } catch (_) { return 0; }
      }
      /* census [exc:<path>|fmt=|el=|img=|th=|dirty=|saves=|net=|err=|x,y,w,h] (harness 999-excore contract) */
      census() {
        if (!this.path || this.containerEl.hidden) return "";
        const r = this.hostEl.getBoundingClientRect();
        if (!r.width || !r.height) return "";
        const fmt = this.kind === "excalidraw" ? "plain" : this.meta && this.meta.blockKind === "compressed-json" ? "cz" : "json";
        let th = "light"; try { th = this.api ? this.api.getAppState().theme : th; } catch (_) {}
        return "[exc:" + this.path + "|fmt=" + fmt + "|el=" + this.liveCount() + "|img=" + this.imgs + "|th=" + th +
          "|dirty=" + (this.dirty ? 1 : 0) + "|saves=" + this.saves + "|net=" + (netOn() ? 1 : 0) + "|err=" + (this.err ? 1 : 0) +
          "|" + Math.round(r.left) + "," + Math.round(r.top) + "," + Math.round(r.width) + "," + Math.round(r.height) + "]";
      }
      async onClose() {
        // a pending edit is written before the editor goes (close inside the debounce window)
        if (this.dirty || this.saving) { try { await this.save(); } catch (e) { console.error("[excalidraw] save on close:", e); } }
        views.delete(this);
        try { if (this.root) this.root.unmount(); } catch (e) { console.error("[excalidraw] unmount:", e); }
        if (this.unTheme) { try { this.unTheme(); } catch (_) {} this.unTheme = null; }
        this._seq = (this._seq || 0) + 1;     // a pending image load for this view stops here
        const w = this.apiWait; this.apiWait = []; for (const f of w) f(null);
        this.root = null; this.api = null; this.props = null;
      }
    }

    /* ------------------------------------------------------------ the core plugin
       app.internalPlugins.plugins.excalidraw. enabled (per vault, off by default) decides whether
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
      enabled: pref.get() === true,           // OFF unless switched on
      _on: false,
      get _loaded() { return this._on && registered; },
      instance: { id: "excalidraw", name: "Excalidraw", description: "Open, create and edit Excalidraw drawings (.excalidraw, .excalidraw.md).", defaultOn: false },
      views: { [VIEW]: coreTag(leaf => new ExcalidrawView(leaf)) },
      steppedAside: () => stepped,
      async load() { this._on = true; if (this.enabled) register(); },
      async unload() { unregister(); this._on = false; },
      async enable() { this.enabled = true; pref.set(true); sync(); await this.load(); changed(); },
      async disable() { this.enabled = false; pref.set(false); sync(); unregister(); changed(); },
      async toggle(on) { return on ? this.enable() : this.disable(); },
    };
    const sync = () => { if (deps.config) deps.config.excalidraw = plugin.enabled; };
    sync();
    const censusTok = () => { let t = ""; for (const v of views) { const c = v.census(); if (c) t += " " + c; } return t; };
    /* the bytes of a new, empty plain drawing (upstream JSON envelope, via the codec) */
    const newFileText = async () => (await loadCodec()).serializeDrawing({ elements: [], appState: {}, files: {} }, null, "excalidraw");
    return { plugin, ExcalidrawView, VIEW, isRegistered: () => registered, census: censusTok, kindOf, loadBundle, loadCodec, offlineProps, newFileText };
  }

  Object.defineProperty(window, "__osExcalFactory", {
    configurable: true, enumerable: false, writable: false,
    value: excalFactory,
  });
})();
