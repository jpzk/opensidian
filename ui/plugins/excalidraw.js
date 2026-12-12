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
  const baseName = p => { const n = String(p).split("/").pop(); return n.replace(/\.excalidraw(\.md)?$/i, ""); };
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

    class ExcalidrawView extends X.ItemView {
      constructor(leaf) {
        super(leaf);
        this.navigation = true; this.icon = "lucide-pen-tool";
        this.path = null; this.kind = null; this.kept = {};
        this.scene = null; this.meta = null; this.api = null; this.root = null;
        this.err = null; this.dirty = false; this.saves = 0; this.imgs = 0;
        this.contentEl.classList.add("os-excalidraw-view");
        this.hostEl = document.createElement("div");
        this.hostEl.className = "os-excalidraw-host";
        this.hostEl.style.cssText = "position:absolute;inset:0";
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
        const seq = this._seq = (this._seq || 0) + 1, kind = kindOf(p);
        if (!kind) { this.setError(tx("excal-err-type", "Not an Excalidraw file: " + p, { path: p })); return; }
        let text, codec, Ex, parsed;
        try { [text, codec, Ex] = await Promise.all([deps.read(p, kind), loadCodec(), loadBundle()]); }
        catch (e) { if (seq === this._seq) this.setError(tx("excal-err-open", "This drawing could not be opened: " + errText(e), { err: errText(e) })); return; }
        if (seq !== this._seq) return;
        try { parsed = codec.parseDrawing(text, kind); }
        catch (e) { this.path = p; this.kind = kind; this.setError(tx("excal-err-parse", "This drawing could not be read; the file was left unchanged: " + errText(e), { err: errText(e) })); return; }
        this.path = p; this.kind = kind; this.scene = parsed.scene; this.meta = parsed.meta; this.lastText = text;
        this.dirty = false; this.setError(null);
        this.mount(Ex);
        try { if (this.leaf && this.leaf.updateHeader) this.leaf.updateHeader(); } catch (_) {}
        changed();
      }
      mount(Ex) {
        const R = Ex.React, s = this.scene || { elements: [], appState: {}, files: {} };
        if (!this.root) this.root = Ex.createRoot(this.hostEl);
        const props = Object.assign(offlineProps(), {
          key: this.path,
          initialData: { elements: s.elements || [], appState: Object.assign({}, s.appState, { theme: deps.theme ? deps.theme() : "light" }), files: s.files || {} },
          theme: deps.theme ? deps.theme() : "light",
          langCode: deps.lang ? deps.lang() : "en",
          excalidrawAPI: api => { this.api = api; changed(); },
          onChange: () => this.onEdit(),
        });
        this.root.render(R.createElement(Ex.Excalidraw, props));
      }
      onEdit() { /* item 10: dirty tracking + autosave through deps.write (format.js serializeDrawing) */ }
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
        views.delete(this);
        try { if (this.root) this.root.unmount(); } catch (e) { console.error("[excalidraw] unmount:", e); }
        this.root = null; this.api = null;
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
    }
    function unregister() {
      const r = reg();
      if (!registered) return;
      registered = false;
      for (const e of EXTS) if (r.getTypeByExtension(e) === VIEW) r.unregisterExtensions([e]);
      if (r.viewByType[VIEW] === plugin.views[VIEW]) r.unregisterView(VIEW);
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
    return { plugin, ExcalidrawView, VIEW, isRegistered: () => registered, census: censusTok, kindOf, loadBundle, loadCodec, offlineProps };
  }

  Object.defineProperty(window, "__osExcalFactory", {
    configurable: true, enumerable: false, writable: false,
    value: excalFactory,
  });
})();
