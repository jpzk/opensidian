// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* the "obsidian" module, part FNS (api-parity stage 0: split out of api.js,
   behaviour-neutral): the top-level functions — icons (setIcon getIcon
   addIcon removeIcon getIconIds), normalizePath, debounce, prepare*Search,
   renderMatches, parseFrontMatter*, requestUrl, htmlToMarkdown,
   sanitizeHTMLToDom, parseYaml / stringifyYaml, getAllTags, parseLinktext,
   getLinkpath; api-parity stage 1 (fns:links, exported through
   K.exportValues): getLanguage, base64/hex/ArrayBuffer helpers, setTooltip /
   displayTooltip, getFrontMatterInfo, parseFrontMatterStringArray,
   parsePropertyId, stripHeading*, resolveSubpath, iterate*Refs,
   sortSearchResults / renderResults, and the design-gated loaders.
   Segment contract: see api-core.js. */
(function () {
  "use strict";
  const parts = window.__osApiParts || (window.__osApiParts = Object.create(null));
  const reg = (id, fn) => { if (!(id in parts)) parts[id] = fn; };
  reg("fns:icons", function (K) {
    const { host, be } = K;
    /* ------------------------------------------------------------- icons
       The built-in set comes from the shared registry (ui/icons.js) + addIcon().
       An unknown name draws a neutral square so a button never renders empty. */
    const P = (d) => '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">' + d + "</svg>";
    /* The plugin icon ids. Since goal icon-registry this file draws NO geometry: every id resolves through the
       frozen Lucide 1.70.0 table in ui/icons.js (lucideBody; legacy names such as cross/gear/document/github are
       LUCIDE_ALIAS rows there). LEGACY_IDS is the exact id list getIconIds() reported before the move (same
       order); PLAIN_IDS are the ids that used to be drawn here, so they keep the unsized P() wrapper instead of
       the 16 px menu wrapper — same box as before, only the geometry now comes from the one registry. */
    const LEGACY_IDS = Object.freeze(["dice", "calendar", "calendar-days", "calendar-range", "plus", "plus-circle", "x", "cross", "check", "trash", "trash-2", "pencil", "settings", "gear", "search", "chevron-down", "chevron-up", "chevron-right", "chevron-left", "arrow-up", "arrow-down", "file", "file-text", "folder", "star", "info", "command", "terminal", "more-vertical", "more-horizontal", "grip-vertical", "eye", "eye-off", "zap", "link", "refresh-cw", "filter", "copy", "external-link", "image", "palette", "minus", "minus-circle", "arrow-up-circle", "upload", "download", "undo", "go-to-file", "save", "presentation", "maximize-2", "minimize-2", "circle-plus", "square-pen", "rotate-ccw", "monitor-play", "layout-dashboard", "file-code", "book-open-text", "swatch-book", "locate-fixed", "hash", "file-output", "copy-plus", "clipboard-copy", "book-open", "bookmark", "camera", "code-xml", "crop", "file-audio", "file-code-2", "file-code-corner", "file-input", "file-plus", "file-symlink", "ghost", "github", "glasses", "globe", "graduation-cap", "heart", "image-down", "layout-template", "maximize", "megaphone", "minimize", "monitor-cog", "pen-line", "scan", "sigma", "text-select", "twitter", "youtube", "arrow-up-right", "clipboard-paste", "clipboard-type", "diff", "file-x", "git-pull-request", "history", "scissors", "text-cursor", "circle-check", "document", "checkmark", "check-in-circle", "reset", "alert-circle", "git-branch", "git-commit", "pause-circle"]);
    const PLAIN_IDS = new Set(["dice", "calendar-days", "calendar-range", "plus", "cross", "gear", "chevron-down", "chevron-up", "chevron-left", "folder", "star", "info", "command", "terminal", "more-vertical", "more-horizontal", "grip-vertical", "eye", "eye-off", "zap", "refresh-cw", "filter", "palette", "minus-circle", "arrow-up-circle", "upload", "download", "undo", "go-to-file", "save", "presentation", "maximize-2", "minimize-2", "monitor-play", "file-code", "book-open-text", "swatch-book", "locate-fixed", "file-output", "copy-plus", "clipboard-copy", "camera", "crop", "file-audio", "file-code-2", "file-code-corner", "file-symlink", "ghost", "github", "glasses", "globe", "graduation-cap", "heart", "image-down", "layout-template", "maximize", "megaphone", "minimize", "monitor-cog", "text-select", "twitter", "youtube", "clipboard-paste", "diff", "file-x", "git-pull-request", "text-cursor", "circle-check", "document", "checkmark", "check-in-circle", "reset", "alert-circle", "git-branch", "git-commit", "pause-circle"]);
    const ICONS = Object.freeze(Object.fromEntries(LEGACY_IDS.map(n => [n, P(lucideBody(n))])));
    const custom = new Map();           // addIcon: name -> svg inner content (viewBox 0 0 100 100)
    /* BESPOKE glyph (not Lucide): the neutral fallback square for an unknown name, unchanged. */
    const DEFAULT_ICON = P('<rect x="4" y="4" width="16" height="16" rx="3"/>');
    /* ONE icon source: a name the shared registry knows (ui/icons.js — Lucide
       geometry, pinned) is drawn by the shared wrapper, so a plugin row's glyph
       is the same 16 px box at the same 1.75 stroke as every core menu row.
       A plugin's own addIcon name wins over a built-in, exactly as before
       (removeIcon restores it); a legacy plugin id keeps its unsized wrapper
       (PLAIN_IDS). */
    function iconSvg(name) {
      name = String(name || "").replace(/^lucide-/, "");
      if (custom.has(name)) return '<svg viewBox="0 0 100 100" width="100%" height="100%" fill="currentColor">' + custom.get(name) + "</svg>";
      if (PLAIN_IDS.has(name)) return ICONS[name];
      if (lucideBody(name)) return lucideIcon(name);
      return DEFAULT_ICON;
    }
    function setIcon(el, name) {
      if (!el) return;
      el.innerHTML = iconSvg(name);
      const s = el.firstElementChild; if (s) { s.classList.add("svg-icon"); s.dataset.icon = String(name || ""); }
    }
    function getIcon(name) { const d = document.createElement("div"); setIcon(d, name); return d.firstElementChild; }
    const addIcon = (name, svg) => { custom.set(String(name), String(svg)); };
    const removeIcon = name => { custom.delete(String(name)); };
    const getIconIds = () => [...Object.keys(ICONS), ...custom.keys()];

    Object.assign(K, { P, addIcon, getIcon, getIconIds, removeIcon, setIcon });
  });
  reg("fns:util", function (K) {
    const { host, be } = K;
    /* ----------------------------------------------------------- utility */
    const normalizePath = p => {
      let s = String(p == null ? "" : p).replace(/\\/g, "/").replace(/[  ]/g, " ").replace(/\/+/g, "/").replace(/^\/+|\/+$/g, "");
      s = s.normalize("NFC");
      return s === "" ? "/" : s;
    };
    const debounce = (cb, ms = 0, resetTimer = false) => {
      let t = null, last = null;
      const f = function (...a) {
        last = a;
        if (t && !resetTimer) return f;
        clearTimeout(t);
        t = setTimeout(() => { t = null; cb.apply(this, last); }, ms);
        return f;
      };
      f.cancel = () => { clearTimeout(t); t = null; return f; };
      f.run = () => { if (t) { clearTimeout(t); t = null; return cb.apply(null, last); } };
      return f;
    };
    Object.assign(K, { debounce, normalizePath });
  });
  reg("fns:search", function (K) {
    const { host, be } = K;
    // fuzzy subsequence match: score favours early + contiguous hits (same idea as the app's palette)
    function prepareFuzzySearch(q) {
      const ql = String(q).toLowerCase().replace(/\s+/g, "");
      return text => {
        if (!ql) return { score: 0, matches: [] };
        const t = String(text).toLowerCase(); let i = 0, score = 0, prev = -2; const m = [];
        for (let j = 0; j < t.length && i < ql.length; j++) if (t[j] === ql[i]) { score -= (j - prev - 1) * 0.1 + j * 0.001; if (j === prev + 1 && m.length) m[m.length - 1][1] = j + 1; else m.push([j, j + 1]); prev = j; i++; }
        return i === ql.length ? { score, matches: m } : null;
      };
    }
    function prepareSimpleSearch(q) {
      const words = String(q).toLowerCase().split(/\s+/).filter(Boolean);
      return text => { const t = String(text).toLowerCase(), m = []; for (const w of words) { const i = t.indexOf(w); if (i < 0) return null; m.push([i, i + w.length]); } return { score: 0, matches: m }; };
    }
    function renderMatches(el, text, matches, offset) {
      let at = 0;
      offset = +offset || 0;
      for (const [a0, b0] of matches || []) { const a = a0 + offset, b = b0 + offset; /* offset is ADDED to each range */ if (b <= 0 || a >= text.length) continue; if (a > at) el.appendText(text.slice(at, a)); el.createSpan({ cls: "suggestion-highlight", text: text.slice(Math.max(a, 0), b) }); at = b; }
      if (at < text.length) el.appendText(text.slice(at));
    }
    const parseFrontMatterEntry = (fm, key) => {
      if (!fm) return null;
      if (key instanceof RegExp) { for (const k of Object.keys(fm)) if (key.test(k)) return fm[k]; return null; }
      return Object.prototype.hasOwnProperty.call(fm, key) ? fm[key] : null;
    };
    const parseFrontMatterAliases = fm => { const v = parseFrontMatterEntry(fm, /^alias(es)?$/i); return v == null ? null : [].concat(v).map(String); };
    const parseFrontMatterTags = fm => { const v = parseFrontMatterEntry(fm, /^tags?$/i); return v == null ? null : [].concat(v).flatMap(x => String(x).split(/[,\s]+/)).filter(Boolean).map(t => t.startsWith("#") ? t : "#" + t); };
    const requestUrl = () => Promise.reject(new Error("requestUrl is not supported in opensidian yet (M1)"));
    /* HTML is parsed into a <template>: its content document has no browsing context, so
       nothing in it runs or loads. Markdown is built by walking that DOM; every text node is
       escaped, so no tag can come through from the input as markup (code spans/blocks keep
       their text verbatim: markdown renders code as text, never as HTML). */
    const inertParse = h => { const t = document.createElement("template"); t.innerHTML = String(h); return t.content; };
    const UNSAFE_URL = v => { const s = String(v).replace(/[\u0000- \u007f-\u009f]/g, "").toLowerCase();
      return /^(javascript|vbscript):/.test(s) || (/^data:/.test(s) && !/^data:image\/(png|gif|jpe?g|webp|bmp|avif)[;,]/.test(s)); };
    const MD_SKIP = new Set(["script", "style", "noscript", "template", "iframe", "frame", "frameset", "object", "embed", "applet", "head", "title", "meta", "link", "base"]);
    const MD_BLOCK = new Set(["p", "div", "section", "article", "header", "footer", "main", "nav", "aside", "figure", "figcaption", "address", "details", "summary", "table", "thead", "tbody", "tfoot", "dl", "dt", "dd", "form", "fieldset", "center"]);
    const mdEsc = s => s.replace(/\\/g, "\\\\").replace(/[*_`[\]]/g, c => "\\" + c).replace(/&(?=#?[A-Za-z0-9]+;)/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
    const mdWrap = (m, s) => { const t = s.trim(); if (!t) return s; return s.slice(0, s.length - s.trimStart().length) + m + t + m + s.slice(s.trimEnd().length); };
    const mdTicks = s => { let n = 0; for (const r of s.match(/`+/g) || []) n = Math.max(n, r.length); return n; };
    const mdTight = s => s.replace(/[ \t]+\n/g, "\n").replace(/\n{2,}/g, "\n").trim();
    const mdUrl = u => String(u).trim().replace(/[\s()<>]/g, c => "%" + c.charCodeAt(0).toString(16).toUpperCase().padStart(2, "0"));
    function mdNode(n) {
      if (n.nodeType === 3) return mdEsc(n.nodeValue.replace(/\s+/g, " "));
      if (n.nodeType !== 1 && n.nodeType !== 9 && n.nodeType !== 11) return "";
      const tag = n.nodeType === 1 ? n.localName.toLowerCase() : "";
      if (MD_SKIP.has(tag)) return "";
      const kids = () => Array.from(n.childNodes, mdNode).join("");
      const h = /^h([1-6])$/.exec(tag);
      if (h) return "\n\n" + "#".repeat(+h[1]) + " " + mdTight(kids()).replace(/\n/g, " ") + "\n\n";
      switch (tag) {
        case "br": return "\n";
        case "hr": return "\n\n---\n\n";
        case "strong": case "b": return mdWrap("**", kids());
        case "em": case "i": return mdWrap("*", kids());
        case "del": case "s": case "strike": return mdWrap("~~", kids());
        case "code": {
          const t = n.textContent; if (!t) return "";
          const f = "`".repeat(mdTicks(t) + 1), pad = /^`|`$/.test(t) ? " " : "";
          return f + pad + t.replace(/\n/g, " ") + pad + f;
        }
        case "pre": {
          const t = n.textContent.replace(/\n$/, ""), c = n.querySelector("code");
          const lang = c && /(?:^|\s)lang(?:uage)?-([\w+-]+)/.exec(c.className || "");
          const f = "`".repeat(Math.max(3, mdTicks(t) + 1));
          return "\n\n" + f + (lang ? lang[1] : "") + "\n" + t + "\n" + f + "\n\n";
        }
        case "a": {
          const text = kids(), href = n.getAttribute("href");
          if (!href || UNSAFE_URL(href) || !text.trim()) return text;
          return text.slice(0, text.length - text.trimStart().length) + "[" + text.trim() + "](" + mdUrl(href) + ")" + text.slice(text.trimEnd().length);
        }
        case "img": {
          const src = n.getAttribute("src");
          if (!src || UNSAFE_URL(src)) return "";
          return "![" + mdEsc((n.getAttribute("alt") || "").replace(/\s+/g, " ")) + "](" + mdUrl(src) + ")";
        }
        case "ul": case "ol": {
          let i = +(n.getAttribute("start") || 1) || 1;
          const items = [];
          for (const li of n.children) {
            if (li.localName !== "li") continue;
            const mark = tag === "ol" ? (i++) + ". " : "- ";
            const body = mdTight(Array.from(li.childNodes, mdNode).join(""));
            items.push(mark + body.replace(/\n/g, "\n" + " ".repeat(mark.length)));
          }
          return "\n\n" + items.join("\n") + "\n\n";
        }
        case "li": return "\n\n- " + mdTight(kids()) + "\n\n";
        case "blockquote": return "\n\n" + mdTight(kids()).split("\n").map(l => "> " + l).join("\n") + "\n\n";
        case "tr": return "\n" + kids().trim() + "\n";
        case "td": case "th": return " " + kids().trim() + " ";
      }
      if (MD_BLOCK.has(tag)) return "\n\n" + kids().trim() + "\n\n";
      return kids();
    }
    const htmlToMarkdown = h => {
      if (h == null || h === "") return "";
      const root = typeof Node !== "undefined" && h instanceof Node ? h : inertParse(h);
      return mdNode(root).split("\n").map(l => l.replace(/\s+$/, "")).join("\n").replace(/\n{3,}/g, "\n\n").trim();
    };
    /* sanitizeHTMLToDom: an inert fragment with no active content left in it. Dropped elements:
       script-like/embedding ones, base (re-points every relative URL), meta (refresh/http-equiv),
       link (stylesheet/preload fetches), form (credential phishing + submit-on-enter), nested
       template (its content is not walked), SVG animate/set (can rewrite href to javascript:),
       and style elements that fetch (@import / url()). Plain <style> is kept. On every element:
       on* handlers, srcdoc, and javascript:/vbscript:/non-image data: URLs in URL attributes go;
       inline style attributes that fetch (url( / @import / expression() go. */
    const SAN_DROP = "script,iframe,frame,frameset,object,embed,applet,base,meta,link,form,template,animate,set,animateMotion,animateTransform";
    const SAN_URL_ATTR = new Set(["href", "src", "action", "formaction", "data", "poster", "background", "lowsrc", "ping", "codebase", "cite", "longdesc", "dynsrc", "xlink:href"]);
    const sanitizeHTMLToDom = h => {
      const f = inertParse(h == null ? "" : h);
      for (const s of f.querySelectorAll(SAN_DROP)) s.remove();
      for (const s of f.querySelectorAll("style")) if (/@import|url\s*\(/i.test(s.textContent)) s.remove();
      for (const el of f.querySelectorAll("*")) {
        for (const a of Array.from(el.attributes)) {
          const n = a.name.toLowerCase();
          if (n.startsWith("on") || n === "srcdoc" || (n === "srcset" && /javascript:|vbscript:|data:/i.test(a.value))
            || ((SAN_URL_ATTR.has(n) || n.endsWith(":href")) && UNSAFE_URL(a.value))
            || (n === "style" && /url\s*\(|@import|expression\s*\(/i.test(a.value))) el.removeAttribute(a.name);
        }
      }
      return f;
    };

    Object.assign(K, { htmlToMarkdown, parseFrontMatterAliases, parseFrontMatterEntry, parseFrontMatterTags, prepareFuzzySearch, prepareSimpleSearch, renderMatches, requestUrl, sanitizeHTMLToDom });
  });
  reg("fns:yaml", function (K) {
    const { host, be } = K;
    /* YAML 1.2 core schema over block mappings / sequences (nested by indentation), flow [..] {..}, quoted keys and
       scalars, | > block scalars. Invalid documents throw YAMLParseError (duplicate key, unclosed flow or quote,
       bad indentation), so a note with broken frontmatter has none, as in stock. */
    function plainScalar(v) {
      if (v === "") return null;
      // every pattern below starts with one of these characters: other text skips nine regex tests (many short items)
      if (!"nNtTfF~0123456789+-.".includes(v[0])) return v;
      if (/^(null|Null|NULL|~)$/.test(v)) return null;
      if (/^(true|True|TRUE)$/.test(v)) return true;
      if (/^(false|False|FALSE)$/.test(v)) return false;
      if (/^[-+]?[0-9]+$/.test(v)) return Number(v);
      if (/^0x[0-9a-fA-F]+$/.test(v)) return parseInt(v.slice(2), 16);
      if (/^0o[0-7]+$/.test(v)) return parseInt(v.slice(2), 8);
      if (/^[-+]?(\.[0-9]+|[0-9]+(\.[0-9]*)?)([eE][-+]?[0-9]+)?$/.test(v)) return Number(v);
      if (/^[-+]?\.(inf|Inf|INF)$/.test(v)) return v[0] === "-" ? -Infinity : Infinity;
      if (/^\.(nan|NaN|NAN)$/.test(v)) return NaN;
      return v;
    }
    function parseYaml(src) {
      const lines = String(src).replace(/\r\n?/g, "\n").split("\n"), n = lines.length;
      // vl / vc: the line an inline "- " item continues on (sequence below) and the column its content starts at
      let i = 0, vl = -1, vc = 0;
      const err = (m, at = i) => { const e = new Error(m + " (line " + (at + 1) + ")"); e.name = "YAMLParseError"; return e; };
      const UNTERM = {}, anchors = Object.create(null);
      const indent = l => l.match(/^ */)[0].length;
      // the current line's indentation: an inline item ('- - x', '- k: v') reads its content as a line indented to its column
      const lead = () => i === vl ? vc : indent(lines[i]);
      const skip = () => { while (i < n && (/^\s*$/.test(lines[i]) || /^\s*#/.test(lines[i]))) i++; };
      const isSeq = t => /^-(\s|$)/.test(t);
      const noComment = s => { const m = s.match(/(^|\s)#/); return (m ? s.slice(0, m.index) : s).trim(); };
      /* A quoted or flow value may span lines. B = { s, more }: B.s is a window on the value folded so far and
         B.more(keep, esc) drops the first keep characters of the window (text the caller has consumed), then folds
         the next line onto it (false when the document ended; the caller then moves its index back by keep). The
         scanners below pull a line only when they run off the end of B.s and carry on from where they stopped, so a
         multi-line value is scanned once. The window holds about one line: growing one string by a line and then
         indexing it copies the whole string (V8 flattens the rope), so a window over the whole value made every
         fold cost the length folded so far (quadratic in the line count: a note of short lines froze the UI). */
      const X = { n: "\n", t: "\t", r: "\r", 0: "\0", a: "\x07", b: "\b", e: "\x1b", f: "\f", v: "\v", " ": " ", "/": "/", '"': '"', "\\": "\\", N: "\x85", _: "\xa0" };
      function quoted(B, p) {   // -> [value, index after the closing quote]; throws UNTERM
        const q = B.s[p]; let v = ""; p++;
        for (;;) {
          if (p >= B.s.length) { if (B.more && B.more(p)) { p = 0; continue; } throw UNTERM; }
          const s = B.s, c = s[p];
          if (q === "'") { if (c === "'") { if (s[p + 1] === "'") { v += "'"; p += 2; continue; } return [v, p + 1]; } v += c; p++; continue; }
          if (c === '"') return [v, p + 1];
          if (c !== "\\") { v += c; p++; continue; }
          const e = s[p + 1];
          // a backslash ending the line: fold, then read the window from that backslash again (an escaped break drops it)
          if (e === undefined) { if (B.more && B.more(p, true)) { p = 0; continue; } throw UNTERM; }
          if (e in X) { v += X[e]; p += 2; continue; }
          const w = { x: 2, u: 4, U: 8 }[e], h = w && s.slice(p + 2, p + 2 + w);
          if (!w || !/^[0-9a-fA-F]+$/.test(h) || h.length !== w) throw err("bad escape \\" + e);
          // a \U past U+10FFFF names no character: a parse error (String.fromCodePoint would throw a raw RangeError)
          const cp = parseInt(h, 16); if (cp > 0x10ffff) throw err("bad escape \\" + e + h);
          v += String.fromCodePoint(cp); p += 2 + w;
        }
      }
      function flow(B) {        // one flow collection starting at B.s[0]; throws UNTERM when it runs off the end
        let p = 0;
        // ws / the plain scalar test character codes (a regex per character was most of a long flow value's time);
        // non-ASCII still goes through /\s/, so the whitespace set is unchanged
        const isWs = (s, p) => { const c = s.charCodeAt(p); return c === 32 || (c >= 9 && c <= 13) || (c > 127 && /\s/.test(s[p])); };
        const ws = () => { const s = B.s; while (p < s.length && isWs(s, p)) p++; };
        const need = () => {    // skip whitespace, folding lines until there is a character to read; UNTERM at the end
          ws(); while (p >= B.s.length) { if (!(B.more && B.more(p))) throw UNTERM; p = 0; ws(); }
        };
        function item(inMap) {
          need();
          const c = B.s[p];
          if (c === "[") { p++; const a = []; need(); if (B.s[p] === "]") { p++; return a; }
            for (;;) { a.push(item(false)); need();
              if (B.s[p] === ",") { p++; need(); if (B.s[p] === "]") { p++; return a; } continue; }
              if (B.s[p] === "]") { p++; return a; } throw err("bad flow sequence"); } }
          if (c === "{") { p++; const o = {}; need(); if (B.s[p] === "}") { p++; return o; }
            for (;;) { const k = item(true); need();
              // a plain value that ends its line folds the next one in (it may go on there); a duplicate key is still
              // reported at the line the value started on, as before (the fold is not part of the error position)
              let v = null, at = i; if (B.s[p] === ":") { p++; need(); at = i; const c = B.s[p]; v = item(false); if (/[\[{"']/.test(c)) at = i; ws(); }
              const ks = String(k); if (Object.prototype.hasOwnProperty.call(o, ks)) throw err("duplicated mapping key " + ks, at); o[ks] = v;
              need();
              if (B.s[p] === ",") { p++; need(); if (B.s[p] === "}") { p++; return o; } continue; }
              if (B.s[p] === "}") { p++; return o; } throw err("bad flow mapping"); } }
          if (c === '"' || c === "'") { const [v, e] = quoted(B, p); p = e; return v; }
          let st = p, acc = "";
          for (;;) {   // a plain scalar that reaches the end of the line goes on with the folded next line
            const s = B.s;
            for (; p < s.length; p++) {   // stops at , [ ] { } and at a ":" before whitespace, , ] } or the end
              const c = s.charCodeAt(p);
              if (c === 44 || c === 91 || c === 93 || c === 123 || c === 125) break;
              if (c === 58 && (p + 1 >= s.length || ",]}".includes(s[p + 1]) || isWs(s, p + 1))) break;
            }
            if (p < s.length) break;
            const part = s.slice(st, p);   // the window drops what was read, so the scalar so far is kept here
            if (!(B.more && B.more(p))) break;
            acc += part; st = p = 0;
          }
          return plainScalar((acc + B.s.slice(st, p)).trim());
        }
        const v = item(false); ws();
        if (p < B.s.length && B.s[p] !== "#") throw err("content after flow collection");
        return v;
      }
      const KEY_HEAD = /^([^\s#\-?:,\[\]{}&*!|>'"%@`]|[-?:][^\s])/, KEY_COLON = /:(\s|$)/g;
      function keyOf(t) {        // "key: rest" -> [key, rest]; null when t is not a mapping entry
        let k, p;
        if (t[0] === '"' || t[0] === "'") { try { [k, p] = quoted({ s: t }, 0); } catch (e) { if (e === UNTERM) return null; throw e; } }
        else {
          // the key runs to the first ": " / ":" at the end of the line (whitespace before it trimmed) and holds no "#".
          // A linear scan: a lazy regex with a lookahead here backtracked quadratically over long runs of spaces.
          const h = KEY_HEAD.exec(t); if (!h) return null;
          KEY_COLON.lastIndex = h[0].length; const c = KEY_COLON.exec(t); if (!c) return null;
          if (t.lastIndexOf("#", c.index) >= h[0].length) return null;
          p = c.index; while (p > h[0].length && /\s/.test(t[p - 1])) p--;
          k = t.slice(0, p).trim();
        }
        const m = t.slice(p).match(/^\s*:(\s+|$)/);
        return m ? [k, t.slice(p + m[0].length)] : null;
      }
      function inline(s, ind) {  // a scalar or flow value that starts on the current (already consumed) line
        if (s[0] === '"' || s[0] === "'" || s[0] === "[" || s[0] === "{") {
          // pre: the folded character just before the window (what the window dropped ended with)
          const dq = s[0] === '"', B = { s, pre: "", more(keep, esc) {
            if (i >= n) return false;
            // line folding (stock): an empty line is "\n" with no space before the next text; a double-quoted line
            // ending in an unescaped backslash escapes the break (next line joins with no space: "b\" + "c" -> "bc").
            // esc: quoted() stopped on that backslash (it is B.s[keep], the window's last character); a backslash
            // the scanner reads at the end of a line is unescaped exactly when the run of them there is odd
            const t = lines[i].trim(), u = B.s, last = u.length ? u[u.length - 1] : B.pre;
            if (dq && esc) B.s = u.slice(keep, -1) + t;
            else B.s = u.slice(keep) + (t ? (last === "\n" ? t : " " + t) : "\n");
            if (keep > 0) B.pre = u[keep - 1];
            i++; return true;
          } };
          try {
            if (!dq && s[0] !== "'") return flow(B);
            const [v, e] = quoted(B, 0), rest = B.s.slice(e).trim();
            if (rest && rest[0] !== "#") throw err("content after quoted scalar");
            return v;
          } catch (e) {
            if (e !== UNTERM) throw e;
            throw err(s[0] === "[" || s[0] === "{" ? "unclosed flow collection" : "unclosed quoted scalar");
          }
        }
        // multi-line plain scalar: continuation lines indented past ind fold to one space, each empty line in between
        // is a "\n" (stock: "p: first\n  second\n\n  third" -> "first second\nthird"); trailing empty lines are not part of it
        let v = noComment(s), nl = 0;
        while (i < n) {
          const l = lines[i];
          if (!l.trim()) { nl++; i++; continue; }
          if (/^\s*#/.test(l) || indent(l) <= ind) break;
          const t = l.trim(); if (keyOf(t)) throw err("mapping values are not allowed here");
          v += (nl ? "\n".repeat(nl) : " ") + noComment(t); nl = 0; i++;
        }
        i -= nl;
        return plainScalar(v);
      }
      function block(head, ind) {   // | or > with chomping indicator; content = following lines indented past ind
        const lit = head[0] === "|", chomp = /-/.test(head) ? "-" : /\+/.test(head) ? "+" : "";
        // explicit indentation indicator (|2, >1-): content indent = ind + digit, extra spaces stay in the text
        // (stock: "i: |2" over "    four sp" -> "  four sp\n"); without it the first content line sets the indent
        const ii = head.match(/^[|>][-+]?([1-9])/), body = []; let bi = ii ? ind + Number(ii[1]) : -1;
        while (i < n) {
          const l = lines[i];
          if (l.trim()) { const d = indent(l); if (d <= ind) break; if (bi < 0) bi = d; if (d < bi) break; body.push(l.slice(bi)); }
          else body.push("");
          i++;
        }
        let tail = 0; while (body.length && body[body.length - 1] === "") { body.pop(); tail++; }
        let out = lit ? body.join("\n") : "";
        if (!lit) for (let k = 0; k < body.length; k++) {   // folded: breaks become spaces; blank / more-indented lines keep theirs
          const l = body[k], q = body[k - 1];
          out += k === 0 ? l : l === "" ? "\n" : q === "" ? l : /^\s/.test(l) || /^\s/.test(q) ? "\n" + l : " " + l;
        }
        if (!body.length) return chomp === "+" ? "\n".repeat(tail) : "";
        return chomp === "-" ? out : chomp === "+" ? out + "\n".repeat(tail + 1) : out + "\n";
      }
      function value(rest, ind, item) {   // the value after "key:" (or "- " when item) at indentation ind
        let t = rest.trim(), anc = null, tag = null, m;
        for (;;) {   // node properties: &anchor and !tag, in either order
          if ((m = t.match(/^&([^\s,\[\]{}]+)(\s+|$)/))) { anc = m[1]; t = t.slice(m[0].length); continue; }
          if ((m = t.match(/^(![^\s,\[\]{}]*)(\s+|$)/))) { tag = m[1]; t = t.slice(m[0].length); continue; }
          break;
        }
        if ((m = t.match(/^\*([^\s,\[\]{}]+)\s*(#.*)?$/))) {
          if (!Object.prototype.hasOwnProperty.call(anchors, m[1])) throw err("unidentified alias " + m[1]);
          return anchors[m[1]];
        }
        let v;
        if (!t || t[0] === "#") {
          skip(); v = null;
          if (i < n) {
            const d = lead(), s = lines[i].slice(d);
            if (d > ind) v = node(d);
            else if (d === ind && !item && isSeq(s)) v = sequence(d);
          }
        } else if (/^[|>][-+0-9]*(\s+#.*)?$/.test(t)) v = block(t, ind);
        else v = tag === "!!str" && !/^["'\[{]/.test(t) ? noComment(t) : inline(t, ind);
        if (tag === "!!str" && v !== null && typeof v !== "object") v = String(v);
        if (anc !== null) anchors[anc] = v;
        return v;
      }
      function mapping(ind) {
        const o = {};
        for (;;) {
          skip(); if (i >= n) return o;
          const d = lead(); if (d < ind) return o;
          if (d > ind) throw err("bad indentation of a mapping entry");
          const t = lines[i].slice(d); if (isSeq(t)) return o;
          const kv = keyOf(t); if (!kv) throw err("can not read a block mapping entry");
          if (Object.prototype.hasOwnProperty.call(o, kv[0])) throw err("duplicated mapping key " + kv[0]);
          i++; o[kv[0]] = value(kv[1], d);
        }
      }
      function sequence(ind) {
        const a = [];
        for (;;) {
          skip(); if (i >= n) return a;
          const d = lead(); if (d < ind) return a;
          if (d > ind) throw err("bad indentation of a sequence entry");
          const t = lines[i].slice(d); if (!isSeq(t)) return a;
          const sp = t.slice(1).match(/^\s*/)[0].length, col = d + 1 + sp, rest = t.slice(1 + sp);
          // the item's content is a node at col on this same line: lines[i].slice(col) is rest already, so only its
          // indentation is recorded (PR #33 review: rebuilding the line per level cost O(line) per level, quadratic
          // time and one line copy per level held for a single line of nested "- - - ...")
          if (rest && (isSeq(rest) || (rest[0] !== "#" && keyOf(rest)))) { vl = i; vc = col; a.push(node(col)); continue; }
          i++; a.push(value(rest, d, true));
        }
      }
      function node(ind) {
        const t = lines[i].slice(ind);
        if (isSeq(t)) return sequence(ind);
        if (keyOf(t)) return mapping(ind);
        i++; return inline(t.trim(), ind - 1);
      }
      skip(); if (i >= n) return null;
      // nesting past the JS stack (a line of "- - - ..." with no item limit) is a parse error, not a raw RangeError
      let v; try { v = node(indent(lines[i])); } catch (e) { if (e instanceof RangeError) throw err("nesting too deep"); throw e; }
      skip();
      if (i < n) throw err("end of the stream or a document separator is expected");
      return v;
    }
    /* block-style YAML like the frontmatter a vault keeps: lists as `key:` + `  - item` lines (excalidraw's
       converted-note `tags:`), nested maps indented two spaces, plain scalars unless quoting is needed */
    function yScal(v) {
      if (v === null || v === undefined) return "null";
      if (typeof v === "number") return Number.isFinite(v) ? String(v) : v !== v ? ".nan" : v > 0 ? ".inf" : "-.inf";
      if (typeof v === "boolean") return String(v);
      if (v instanceof Date) return v.toISOString();
      const s = String(v);
      // PR #33 review: plain only when parseYaml reads it back as this string (plainScalar is the one rule for
      // "1.", "1.e5", "0o17", "+.inf"); the regex keeps quoting the YAML 1.1 words and 1_000 other parsers read
      const plain = s !== "" && s === s.trim() && !/[\n\r\t]/.test(s) && !/^[-?:,\[\]{}#&*!|>'"%@`]/.test(s)
        && !/: |:$| #/.test(s) && typeof plainScalar(s) === "string" && !/^(true|false|yes|no|on|off|null|~|[-+]?(\d[\d_]*)?\.?\d+([eE][-+]?\d+)?|0x[0-9a-f]+|\.(inf|nan))$/i.test(s);
      return plain ? s : JSON.stringify(s);
    }
    const isMap = v => v !== null && typeof v === "object" && !Array.isArray(v) && !(v instanceof Date);
    function yBlock(o, ind) {
      let out = "";
      for (const k of Object.keys(o)) {
        const v = o[k], key = ind + (/^[\w][\w .\/-]*$/.test(k) && k === k.trim() ? k : JSON.stringify(k)) + ":";
        if (v === undefined || typeof v === "function") continue;
        if (Array.isArray(v)) {
          if (!v.length) { out += key + " []\n"; continue; }
          out += key + "\n";
          for (const x of v) out += ind + "  - " + yItem(x) + "\n";
        } else if (isMap(v)) out += Object.keys(v).length ? key + "\n" + yBlock(v, ind + "  ") : key + " {}\n";
        else out += key + " " + yScal(v) + "\n";
      }
      return out;
    }
    // PR #33 review: a top-level list renders its items as yBlock's lists do (a map or list item as flow JSON,
    // not "[object Object]" / "a,b") and an empty one as [], not an empty document
    const yItem = x => isMap(x) || Array.isArray(x) ? JSON.stringify(x) : yScal(x);
    const stringifyYaml = o => isMap(o) ? yBlock(o, "")
      : Array.isArray(o) ? (o.length ? o.map(x => "- " + yItem(x)).join("\n") + "\n" : "[]\n") : yScal(o) + "\n";
    Object.assign(K, { parseYaml, stringifyYaml });
  });
  reg("fns:links", function (K) {
    const { host, be } = K;
    const { parseFrontMatterTags } = K;
    function getAllTags(c) {
      if (!c) return null;
      const t = (c.tags || []).map(x => x.tag);
      const ft = c.frontmatter ? parseFrontMatterTags(c.frontmatter) : null;
      return (ft || []).concat(t);
    }
    const parseLinktext = lt => { const s = String(lt), i = s.indexOf("#"); return i < 0 ? { path: s, subpath: "" } : { path: s.slice(0, i), subpath: s.slice(i) }; };
    const getLinkpath = lt => parseLinktext(lt).path;
    Object.assign(K, { getAllTags, getLinkpath, parseLinktext });

    /* ------------------------------------------------- language + binary
       opensidian's UI ships one language, English; getLanguage() reports it. */
    const getLanguage = () => "en";
    const u8 = b => (ArrayBuffer.isView(b) ? new Uint8Array(b.buffer, b.byteOffset, b.byteLength) : new Uint8Array(b));
    function arrayBufferToBase64(buf) {
      const a = u8(buf); let s = "";
      for (let i = 0; i < a.length; i += 0x8000) s += String.fromCharCode.apply(null, a.subarray(i, i + 0x8000));
      return btoa(s);
    }
    function base64ToArrayBuffer(b64) {      // atob: forgiving base64 (whitespace, missing padding), InvalidCharacterError on junk
      const s = atob(String(b64)), a = new Uint8Array(s.length);
      for (let i = 0; i < s.length; i++) a[i] = s.charCodeAt(i);
      return a.buffer;
    }
    function arrayBufferToHex(buf) {
      const a = u8(buf), d = "0123456789abcdef"; let s = "";
      for (let i = 0; i < a.length; i++) s += d[a[i] >> 4] + d[a[i] & 15];
      return s;
    }
    function hexToArrayBuffer(hex) {         // one byte per complete pair; a non-hex pair reads 0
      const h = String(hex), a = new Uint8Array(h.length >> 1);
      for (let i = 0; i < a.length; i++) a[i] = parseInt(h.substr(i * 2, 2), 16) || 0;
      return a.buffer;
    }
    const getBlobArrayBuffer = blob => blob.arrayBuffer();

    /* ------------------------------------------------------------ tooltips
       setTooltip records the text + options on the element (aria-label,
       data-tooltip-*); hovering such an element shows it after its delay.
       displayTooltip shows one div.tooltip in <body> next to the target;
       only one is shown at a time and it goes when the pointer leaves the
       target, on pointerdown/wheel/keydown, or when the target is detached. */
    const tipped = new WeakSet();
    let tipEl = null, tipFor = null, tipOff = null, hoverT = null, hoverOn = false;
    function hideTooltip() {
      clearTimeout(hoverT); hoverT = null;
      if (tipOff) { tipOff(); tipOff = null; }
      if (tipEl) { tipEl.remove(); tipEl = null; }
      tipFor = null;
    }
    function displayTooltip(el, text, opts) {
      hideTooltip();
      opts = opts || {};
      const s = text == null ? "" : String(text);
      if (!el || !s) return;
      const doc = el.ownerDocument || document, win = doc.defaultView || window;
      const t = doc.createElement("div");
      t.className = "tooltip";
      const cls = opts.classes == null ? [] : [].concat(opts.classes);
      for (const c of cls) if (c) t.classList.add(String(c));
      t.textContent = s;
      const st = t.style;
      st.position = "fixed"; st.zIndex = "2147483000"; st.pointerEvents = "none"; st.maxWidth = "300px";
      st.padding = "4px 8px"; st.borderRadius = "4px"; st.fontSize = "12px"; st.lineHeight = "1.4"; st.whiteSpace = "pre-wrap";
      st.background = "var(--background-modifier-message, rgba(30,30,30,0.95))"; st.color = "var(--text-on-accent, #fff)";
      doc.body.appendChild(t);
      const r = el.getBoundingClientRect(), w = t.offsetWidth, h = t.offsetHeight;
      const gap = Number.isFinite(+opts.gap) ? +opts.gap : 8;
      const vw = win.innerWidth, vh = win.innerHeight, pl = opts.placement || "bottom";
      let x = r.left + (r.width - w) / 2, y = r.bottom + gap;
      if (pl === "top") y = r.top - h - gap;
      else if (pl === "left") { x = r.left - w - gap; y = r.top + (r.height - h) / 2; }
      else if (pl === "right") { x = r.right + gap; y = r.top + (r.height - h) / 2; }
      if (pl === "bottom" && y + h > vh) y = r.top - h - gap;
      if (pl === "top" && y < 0) y = r.bottom + gap;
      st.left = Math.round(Math.max(4, Math.min(x, vw - w - 4))) + "px";
      st.top = Math.round(Math.max(4, Math.min(y, vh - h - 4))) + "px";
      const off = () => hideTooltip();
      const gone = new MutationObserver(() => { if (!el.isConnected) hideTooltip(); });
      gone.observe(doc.body, { childList: true, subtree: true });
      el.addEventListener("mouseleave", off);
      doc.addEventListener("pointerdown", off, true); doc.addEventListener("wheel", off, true); doc.addEventListener("keydown", off, true);
      tipEl = t; tipFor = el;
      tipOff = () => { gone.disconnect(); el.removeEventListener("mouseleave", off);
        doc.removeEventListener("pointerdown", off, true); doc.removeEventListener("wheel", off, true); doc.removeEventListener("keydown", off, true); };
    }
    function tipOpts(el) {
      const d = el.dataset, o = {};
      if (d.tooltipPosition) o.placement = d.tooltipPosition;
      if (d.tooltipClasses) o.classes = d.tooltipClasses.split(" ");
      if (d.tooltipGap != null) o.gap = +d.tooltipGap;
      return o;
    }
    function hoverInstall() {
      if (hoverOn) return; hoverOn = true;
      document.addEventListener("mouseover", e => {
        let el = e.target && e.target.nodeType === 1 ? e.target : e.target && e.target.parentElement;
        while (el && !tipped.has(el)) el = el.parentElement;
        if (!el || el === tipFor) return;
        clearTimeout(hoverT);
        const d = Number.isFinite(+el.dataset.tooltipDelay) && el.dataset.tooltipDelay !== "" ? +el.dataset.tooltipDelay : 300;
        hoverT = setTimeout(() => { hoverT = null; if (el.isConnected && el.matches(":hover")) displayTooltip(el, el.getAttribute("aria-label"), tipOpts(el)); }, d);
      }, true);
    }
    function setTooltip(el, tooltip, opts) {
      if (!el) return;
      opts = opts || {};
      el.setAttribute("aria-label", tooltip == null ? "" : String(tooltip));
      if (opts.placement != null) el.setAttribute("data-tooltip-position", String(opts.placement));
      if (opts.delay != null) el.setAttribute("data-tooltip-delay", String(opts.delay));
      if (opts.classes != null) el.setAttribute("data-tooltip-classes", [].concat(opts.classes).join(" "));
      if (opts.gap != null) el.setAttribute("data-tooltip-gap", String(opts.gap));
      tipped.add(el); hoverInstall();
      if (tipFor === el) { if (tooltip) tipEl.textContent = String(tooltip); else hideTooltip(); }
    }

    /* ------------------------------------------- frontmatter / properties
       getFrontMatterInfo: a block opens with a first line that is exactly
       "---" and closes at the next line that is exactly "---" (LF or CRLF). */
    function getFrontMatterInfo(content) {
      const s = String(content == null ? "" : content);
      const none = { exists: false, frontmatter: "", from: 0, to: 0, contentStart: 0 };
      const first = /^---(\r?\n)/.exec(s);
      if (!first) return none;
      const from = first[0].length;
      for (let p = from; p <= s.length;) {
        const nl = s.indexOf("\n", p), eol = nl < 0 ? s.length : nl;
        const line = s.slice(p, eol).replace(/\r$/, "");
        if (line === "---") return { exists: true, frontmatter: s.slice(from, p), from, to: p, contentStart: nl < 0 ? s.length : nl + 1 };
        if (nl < 0) break;
        p = nl + 1;
      }
      return none;
    }
    function parseFrontMatterStringArray(fm, key, nospaces) {   // nospaces: accepted, values are not split (as stock)
      const v = K.parseFrontMatterEntry(fm, key);
      if (Array.isArray(v)) return v.filter(x => typeof x === "string");
      if (typeof v === "string" && v !== "") return [v];
      return null;
    }
    function parsePropertyId(id) {
      const s = String(id == null ? "" : id), i = s.indexOf(".");
      if (i > 0) { const t = s.slice(0, i); if (t === "note" || t === "file" || t === "formula") return { type: t, name: s.slice(i + 1) }; }
      return { type: "note", name: s };
    }
    const stripHeading = h => String(h == null ? "" : h).replace(/[\s:|#^[\]*%&\\/]+/g, " ").trim();
    const stripHeadingForLink = h => String(h == null ? "" : h).replace(/[\s:|#^[\]\\]+/g, " ").trim();

    /* --------------------------------------------------- subpaths / refs
       resolveSubpath: "#A#B" walks headings in order (case-insensitive,
       stripped), a heading's section ends at the next heading of the same or
       a higher level (end null at EOF); "#^id" is a block, with its list item. */
    function resolveSubpath(cache, subpath) {
      if (!cache) return null;
      const sp = String(subpath == null ? "" : subpath).replace(/^#/, "");
      if (!sp) return null;
      if (sp[0] === "^") {
        const id = sp.slice(1), bl = cache.blocks || {};
        const block = bl[id] || bl[id.toLowerCase()];
        if (!block || !block.position) return null;
        const ln = block.position.start.line;
        const list = (cache.listItems || []).find(li => li.position && li.position.start.line === ln);
        return { type: "block", block, list, start: block.position.start, end: block.position.end };
      }
      const want = sp.split("#").map(x => stripHeading(x).toLowerCase()).filter(Boolean);
      const hs = cache.headings || [];
      if (!want.length) return null;
      let k = 0, at = -1;
      for (let i = 0; i < hs.length && k < want.length; i++) {
        if (stripHeading(hs[i].heading).toLowerCase() === want[k]) { k++; if (k === want.length) at = i; }
      }
      if (at < 0) return null;
      const current = hs[at];
      let next = null;
      for (let i = at + 1; i < hs.length; i++) if (hs[i].level <= current.level) { next = hs[i]; break; }
      return { type: "heading", current, next, start: current.position.start, end: next ? next.position.start : null };
    }
    function iterateRefs(refs, cb) {
      for (const r of refs || []) if (cb(r)) return true;
      return false;
    }
    const iterateCacheRefs = (cache, cb) => !!cache && (iterateRefs(cache.links, cb) || iterateRefs(cache.embeds, cb));

    /* ----------------------------------------------------- search results */
    function sortSearchResults(results) { results.sort((a, b) => b.match.score - a.match.score); }
    function renderResults(el, text, result, offset) { K.renderMatches(el, text, result && result.matches, offset); }

    const NEW = { getLanguage, arrayBufferToBase64, base64ToArrayBuffer, arrayBufferToHex, hexToArrayBuffer, getBlobArrayBuffer,
      setTooltip, displayTooltip, getFrontMatterInfo, parseFrontMatterStringArray, parsePropertyId, stripHeading, stripHeadingForLink,
      resolveSubpath, iterateRefs, iterateCacheRefs, sortSearchResults, renderResults };
    Object.assign(K, NEW);
    Object.assign(K.exportValues, NEW);

    /* ------------------------------------------------------ lib loaders
       PDF.js, MathJax and Prism are vendored under ui/vendor/<lib>/ (exact pin,
       pin, sha256, license in ui/vendor/vendor.lock.json + SHA256SUMS) and loaded on first use
       from 'self' under the unchanged CSP: no network, no eval. Each loader
       resolves with the real library (also published on window like a plugin
       expects: pdfjsLib, MathJax, Prism) and rejects honestly when the bytes
       cannot be loaded; a failed load is retried by the next call. Mermaid
       (loadMermaid) is vendored the same way; its locked configuration is below. */
    const vendorUrl = p => new URL("vendor/" + p, document.baseURI).href;
    const once = {};
    function loadOnce(key, start) {
      if (!once[key]) once[key] = start().catch(e => { once[key] = null; throw e; });
      return once[key];
    }
    function loadScript(path, lib) {
      return new Promise((res, rej) => {
        const s = document.createElement("script");
        s.src = vendorUrl(path);
        s.onload = () => res();
        s.onerror = () => { s.remove(); rej(new Error(lib + " failed to load (ui/vendor/" + path + ")")); };
        document.head.appendChild(s);
      });
    }

    /* #144 toggle 11 (Settings › Security › MathJax / Prism / Mermaid): the boundary is the
       app scheme answering 403 for ui/vendor/<engine>/ while the switch is off (main.rs
       page_window, security::engine_refusal), whoever asks. This only names the toggle first,
       from the effective values security.js publishes, before window.<lib> is touched.
       Rejects (or answers null when on) — a refusal, never a throw out of the caller. */
    const ENGINE_NAMES = { mathjax: "MathJax", prism: "Prism", mermaid: "Mermaid" };
    function engineOff(f) {
      const s = window.opensidianSecurity;
      if (!s || s[f] !== false) return null;
      const n = ENGINE_NAMES[f];
      return Promise.reject(new Error("load" + (f === "mathjax" ? "MathJax" : n) + ": " + n + " is off (Settings › Security › " + n + ")"));
    }

    function loadPdfJs() {
      if (window.pdfjsLib && window.pdfjsLib.getDocument) return Promise.resolve(window.pdfjsLib);
      return loadOnce("pdfjs", () => import(vendorUrl("pdfjs/pdf.min.mjs")).then(mod => {
        if (!mod || typeof mod.getDocument !== "function") throw new Error("PDF.js loaded without getDocument");
        mod.GlobalWorkerOptions.workerSrc = vendorUrl("pdfjs/pdf.worker.min.mjs");
        const lib = Object.assign({}, mod);   // a plain object like a global build, not the frozen namespace
        window.pdfjsLib = lib;
        return lib;
      }, e => { throw new Error("PDF.js failed to load (ui/vendor/pdfjs/pdf.min.mjs): " + (e && e.message || e)); }));
    }

    const mathJaxReady = () => !!(window.MathJax && window.MathJax.startup && window.MathJax.startup.document &&
      typeof window.MathJax.tex2chtml === "function");
    function loadMathJax() {
      const off = engineOff("mathjax"); if (off) return off;
      if (mathJaxReady()) return Promise.resolve(window.MathJax);
      return loadOnce("mathjax", () => {
        // configuration MathJax reads at startup: never typeset the app on its own, no context menu;
        // #185: no TeX \require extension, so note text can never make MathJax load a script
        const cfg = window.MathJax = { startup: { typeset: false }, options: { enableMenu: false }, tex: { packages: { "[-]": ["require"] } } };
        return loadScript("mathjax/tex-chtml-full.js", "MathJax")
          .then(() => window.MathJax.startup.promise)
          .then(() => {
            if (!mathJaxReady()) throw new Error("MathJax loaded without tex2chtml");
            return window.MathJax;
          })
          // a refused / failed load leaves no half-made global behind (window.MathJax stays undefined)
          .catch(e => { if (window.MathJax === cfg) delete window.MathJax; throw e; });
      });
    }
    function renderMath(source, display) {
      const s = window.opensidianSecurity;
      if (s && s.mathjax === false) throw new Error("renderMath: MathJax is off (Settings › Security › MathJax)");
      if (!mathJaxReady()) throw new Error("renderMath: MathJax is not loaded yet (await loadMathJax() first)");
      return window.MathJax.tex2chtml(String(source), { display: !!display });
    }
    function finishRenderMath() {
      // write the CHTML styles the math rendered so far needs into the page
      return loadMathJax().then(MJ => { const d = MJ.startup.document; d.clear(); d.updateDocument(); });
    }

    function loadPrism() {
      const off = engineOff("prism"); if (off) return off;
      if (window.Prism && typeof window.Prism.highlight === "function") return Promise.resolve(window.Prism);
      return loadOnce("prism", () => {
        // read by Prism at startup: no highlightAll over the app, no worker message handler
        const cfg = window.Prism = { manual: true, disableWorkerMessageHandler: true };
        // #186: then every language component of the same pinned release (prism-components.js, recorded in
        // vendor.lock.json as a concatenation of the tarball's components), so the app and plugins get the
        // grammars Obsidian has (Prism.languages.rust, .python ...)
        return loadScript("prism/prism.js", "Prism").then(() => {
          if (!window.Prism || typeof window.Prism.highlight !== "function") throw new Error("Prism loaded without highlight");
          return loadScript("prism/prism-components.js", "Prism languages").then(() => window.Prism, e => {
            // the core loaded but its languages did not: drop the half-loaded engine so a retry starts clean
            try { delete window.Prism; } catch (_) { window.Prism = undefined; } throw e;
          });
        }, e => { if (window.Prism === cfg) delete window.Prism; throw e; });
      });
    }

    /* Mermaid: untrusted note text goes through a big parser + SVG generator, so the
       configuration is fixed here and cannot be loosened from a note.
       - securityLevel "strict": labels are sanitized by the bundled DOMPurify, click
         callbacks / javascript: links are dropped and nothing is bound (we never call
         bindFunctions). "sandbox" (iframe with a data: URL) was evaluated and not used:
         the CSP has no frame-src for data: and it would also break in-diagram links.
       - htmlLabels false: labels are SVG text, not foreignObject HTML.
       - every key that changes sanitizing, HTML, CSS, fonts or the caps is in `secure`,
         which Mermaid strips from %%{init}%% directives and frontmatter `config:`.
       - no icon packs are registered: nothing is fetched. Mermaid 12 bundles ELK and
         makes it the default layout; layout is pinned to "dagre" (the 11.x layout, and the
         upstream-documented way to keep it) and is in `secure`, so ELK only runs for an
         explicit `flowchart-elk` diagram, in-process (bundled FakeWorker, no fetch).
       - maxTextSize / maxEdges cap hostile input; errors are thrown to the caller
         (suppressErrorRendering) so the app shows them inline instead of Mermaid
         painting into document.body. */
    const MERMAID_SECURE = ["secure", "securityLevel", "startOnLoad", "maxTextSize", "maxEdges",
      "suppressErrorRendering", "dompurifyConfig", "htmlLabels", "flowchart", "theme", "themeVariables",
      "themeCSS", "darkMode", "fontFamily", "altFontFamily", "arrowMarkerAbsolute", "legacyMathML",
      "forceLegacyMathML", "deterministicIds", "deterministicIDSeed", "layout", "look", "elk"];
    const MERMAID_MAX_TEXT = 50000, MERMAID_MAX_EDGES = 500;
    let mermaidColorProbe = null, mermaidColorCanvas = null;
    /* Theme CSS variables can hold CSS Color 4 expressions (calc(), color-mix(),
       oklch(), ...). Mermaid's colour parser only accepts sRGB, so resolve the
       value through the browser first; an unparseable value falls back safely. */
    function mermaidCssColor(raw, dflt) {
      const val = String(raw || "").trim();
      if (!val) return dflt;
      try {
        if (!mermaidColorProbe) {
          mermaidColorProbe = document.createElement("span");
          mermaidColorProbe.setAttribute("aria-hidden", "true");
          mermaidColorProbe.style.cssText = "position:absolute;width:0;height:0;overflow:hidden;visibility:hidden;pointer-events:none";
        }
        const root = document.body || document.documentElement;
        if (root && mermaidColorProbe.parentNode !== root) root.appendChild(mermaidColorProbe);
        mermaidColorProbe.style.color = "";
        mermaidColorProbe.style.color = val;
        if (!mermaidColorProbe.style.color) return dflt;
        const c = getComputedStyle(mermaidColorProbe).color.trim();
        if (/^(#|rgba?\()/i.test(c)) return c;
        if (!mermaidColorCanvas) {
          mermaidColorCanvas = document.createElement("canvas");
          mermaidColorCanvas.width = mermaidColorCanvas.height = 1;
        }
        const ctx = mermaidColorCanvas.getContext("2d");
        if (ctx) {
          ctx.fillStyle = "#010203";
          ctx.fillStyle = c;
          const out = String(ctx.fillStyle || "");
          if (out !== "#010203" && /^(#|rgba?\()/i.test(out)) return out;
        }
      } catch (_) {}
      return /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.test(val) ? val : dflt;
    }
    function mermaidThemeVars() {
      const cs = getComputedStyle(document.body || document.documentElement);
      const raw = (name, dflt) => (cs.getPropertyValue(name) || "").trim() || dflt;
      const color = (name, dflt) => mermaidCssColor(raw(name, ""), dflt);
      const dark = !!(document.body && document.body.classList.contains("theme-dark"));
      const bg = color("--background-primary", dark ? "#1e1e1e" : "#ffffff");
      const bg2 = color("--background-secondary", dark ? "#262626" : "#f6f6f6");
      const text = color("--text-normal", dark ? "#dadada" : "#222222");
      const border = color("--background-modifier-border", dark ? "#363636" : "#e0e0e0");
      const pie = ["#6c99bb", "#d5763f", "#5f9e6e", "#9b7fc4", "#e0a458", "#5fb3b3", "#c65f6b", "#8c8c8c", "#7aa6c2", "#d38b5d", "#86b88f", "#b39bcf"];
      const vars = {
        darkMode: dark, background: bg, mainBkg: bg2, primaryColor: bg2, primaryTextColor: text,
        primaryBorderColor: border, secondaryColor: bg2, tertiaryColor: bg, lineColor: text,
        textColor: text, nodeTextColor: text, titleColor: text, edgeLabelBackground: bg,
        clusterBkg: bg2, clusterBorder: border, noteBkgColor: bg2, noteTextColor: text, noteBorderColor: border,
        actorBkg: bg2, actorBorder: border, actorTextColor: text, actorLineColor: border,
        signalColor: text, signalTextColor: text,
        labelBoxBkgColor: bg2, labelBoxBorderColor: border, labelTextColor: text, loopTextColor: text,
        activationBkgColor: bg2, activationBorderColor: border,
        stateBkg: bg2, stateBorder: border, compositeBackground: bg2, compositeTitleBackground: bg2,
        sectionBkgColor: bg2, altSectionBkgColor: bg2, sectionBkgColor2: bg2,
        taskBkgColor: "#ff1f1f", taskBorderColor: "#ff1f1f", taskTextColor: "#ffffff",
        taskTextLightColor: "#ffffff", taskTextDarkColor: text, taskTextOutsideColor: text,
        activeTaskBkgColor: "#ff1f1f", activeTaskBorderColor: "#ff1f1f",
        doneTaskBkgColor: bg2, doneTaskBorderColor: border, critBkgColor: "#ff1f1f", critBorderColor: "#ff1f1f",
        gridColor: border, todayLineColor: border, excludeBkgColor: bg,
        pieStrokeColor: bg, pieOuterStrokeColor: bg, pieTitleTextColor: text,
        pieSectionTextColor: "#ffffff", pieLegendTextColor: text,
        attributeBackgroundColorOdd: bg2, attributeBackgroundColorEven: bg,
        fontFamily: raw("--font-text", "sans-serif"),
      };
      for (let i = 0; i < pie.length; i++) vars["pie" + (i + 1)] = pie[i];
      return { dark, vars };
    }
    let mermaidThemeKey = "";
    function configureMermaid(M, force) {
      const t = mermaidThemeVars();
      const key = JSON.stringify(t.vars);
      if (!force && key === mermaidThemeKey) return M;
      M.initialize({
        startOnLoad: false, securityLevel: "strict", secure: MERMAID_SECURE.slice(),
        maxTextSize: MERMAID_MAX_TEXT, maxEdges: MERMAID_MAX_EDGES, suppressErrorRendering: true,
        htmlLabels: false, flowchart: { htmlLabels: false }, legacyMathML: false, forceLegacyMathML: false,
        theme: "base", darkMode: t.dark, look: "classic", themeVariables: t.vars,
        fontFamily: t.vars.fontFamily, layout: "dagre", dompurifyConfig: {},
      });
      mermaidThemeKey = key;
      return M;
    }
    const mermaidReady = () => !!(window.mermaid && typeof window.mermaid.render === "function" &&
      typeof window.mermaid.initialize === "function");
    function loadMermaid() {
      // #144 gate first: Settings › Security › Mermaid off refuses before any file is fetched
      const off = engineOff("mermaid"); if (off) return off;
      return loadOnce("mermaid", () => (mermaidReady() ? Promise.resolve() : loadScript("mermaid/mermaid.min.js", "Mermaid")).then(() => {
        if (!mermaidReady()) throw new Error("Mermaid loaded without render/initialize");
        return window.mermaid;
      })).then(M => configureMermaid(M));
    }
    // app renderer entry: render one diagram with the CURRENT theme (re-initializes on
    // light/dark or accent change); resolves { svg } or rejects with Mermaid's error.
    let mermaidSeq = 0;
    function renderMermaid(source) {
      // re-initialize every time: a plugin may have called mermaid.initialize() itself
      return loadMermaid().then(M => configureMermaid(M, true)).then(M => M.render("os-mermaid-" + (++mermaidSeq), String(source)))
        .then(r => ({ svg: r && r.svg || "" }));
    }

    const GATED = {
      loadMathJax, loadPdfJs, loadPrism, renderMath, finishRenderMath,
      loadMermaid,
    };
    Object.assign(K.exportValues, GATED);
    // first-party renderers (reading view, Live Preview: ui/mermaid.js, #186 ui/codehl.js) use the
    // plugin API's loaders, so app and plugins share ONE Mermaid/Prism instance and the vendor gate
    // covers both
    try { Object.defineProperty(window, "__osLibs", { value: Object.freeze({ loadPrism, loadMermaid, renderMermaid }), configurable: false, writable: false, enumerable: false }); } catch (_) {}
    // #185: the app's own math renderer (ui/mathview.js) loads MathJax through this same loader, so one
    // instance is shared with plugins and any gate on the loader covers the app's rendering too
    try { Object.defineProperty(window, "__osMath", { value: Object.freeze({ loadMathJax }), configurable: false, writable: false, enumerable: false }); } catch (_) {}
  });
})();
