/* Core Excalidraw plugin: embedded vault images + theme helpers (goal excal-media).
   Pure ES module: no network, no innerHTML, no globals written. Everything the
   app provides comes in through createMedia(deps), so the tests drive it with fakes.

   Trust model. A drawing (.excalidraw / .excalidraw.md) is untrusted input (a
   cloned or synced vault). Its image refs and inline data: URLs are attacker
   text. This module therefore:
   - resolves a ref ONLY to a member of the backend image index (list_images:
     real, non-hidden, non-symlinked vault files with an image extension; the
     index never follows a symlink) and returns the INDEX's string, never the
     ref. Absolute paths, drive letters, any URL scheme, "..", hidden or empty
     segments, backslashes and control characters are refused before lookup.
   - loads a vault image through the EXISTING image scheme (opensidian-img:,
     confined server-side by contained_open + O_NOFOLLOW, 32 MiB cap, served
     with nosniff and, for SVG, a script-free sandbox CSP). No new IPC.
   - checks an inline data: URL (scene.files of a drawing) against the mime
     allow-list, a decoded-size cap and the format's magic bytes.
   - never turns image bytes into markup: an SVG is only ever an <img> source
     (scripts in an <img> SVG never run); this file contains no HTML sink. */

export const IMAGE_MIME = Object.freeze({
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  gif: "image/gif",
  webp: "image/webp",
  svg: "image/svg+xml",
});
const MIMES = new Set(Object.values(IMAGE_MIME));

export const LIMITS = Object.freeze({
  maxRef: 1024,                    // chars of one image ref
  maxBytes: 32 * 1024 * 1024,      // decoded bytes of one image (= the app's MAX_IMG_BYTES)
  maxPixels: 64 * 1024 * 1024,     // decoded width*height (decompression-bomb guard)
  maxSegments: 64,
});

/* Errors carry a code; the i18n key is "excal-err-" + code (locales block). */
export class MediaError extends Error {
  constructor(code, detail) {
    super(code + (detail ? ": " + detail : ""));
    this.name = "MediaError";
    this.code = code;
    this.key = "excal-err-" + code;
  }
}

const own = (o, k) => Object.prototype.hasOwnProperty.call(o, k);
export const extOf = p => {
  const b = String(p).slice(String(p).lastIndexOf("/") + 1), i = b.lastIndexOf(".");
  return i > 0 ? b.slice(i + 1).toLowerCase() : "";
};
export const mimeOf = p => { const e = extOf(p); return own(IMAGE_MIME, e) ? IMAGE_MIME[e] : null; };

/* the app's pct_encode (src-tauri main.rs): unreserved + "/" survive, every other UTF-8 byte is %XX */
export function pctEnc(s) {
  let out = "";
  for (const b of new TextEncoder().encode(s)) {
    const c = String.fromCharCode(b);
    out += /[A-Za-z0-9\-._~/]/.test(c) ? c : "%" + b.toString(16).toUpperCase().padStart(2, "0");
  }
  return out;
}

/* Normalise one image ref to a vault-relative path, or null (refused).
   Forms: "a/b.png", "![[b.png|alias]]", "[[b.png#x]]", "![alt](sub/b%20c.png)", "<sub/b c.png>".
   Returns { path, rel } where rel=true when the ref may be note-relative. */
export function normalizeRef(ref) {
  if (typeof ref !== "string" || ref.length === 0 || ref.length > LIMITS.maxRef) return null;
  let s = ref.trim(), md = false;
  let m;
  if ((m = /^!?\[\[([^\]]*)\]\]$/.exec(s))) s = m[1];                 // wikilink
  else if ((m = /^!?\[[^\]]*\]\((.*)\)$/.exec(s))) { s = m[1].trim(); md = true; }  // markdown
  if (md) {
    if (s.startsWith("<") && s.endsWith(">")) s = s.slice(1, -1);
    else s = s.split(/\s+"/)[0];                                       // drop a "title"
    const h = s.indexOf("#");
    if (h >= 0) s = s.slice(0, h);                                     // fragment BEFORE decoding: %23 is a name char
    try { s = decodeURIComponent(s); } catch (_) { return null; }
  } else {
    s = s.split("|")[0];                                               // wikilink alias
    const h = s.indexOf("#");
    if (h >= 0) s = s.slice(0, h);                                     // heading / block / size suffix
  }
  s = s.trim();
  if (!s || s.length > LIMITS.maxRef) return null;
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f\\]/.test(s)) return null;                // NUL/control, Windows separators
  if (/^[a-zA-Z][a-zA-Z0-9+.\-]*:/.test(s)) return null;             // any scheme incl. C: drive, file:, https:, data:, opensidian-img:
  if (s.startsWith("/") || s.startsWith("~")) return null;           // absolute / home
  const segs = [];
  for (const g of s.split("/")) {
    if (g === ".") continue;
    if (g === "" || g === ".." || g.startsWith(".")) return null;    // empty, parent, hidden (app safe_rel rule)
    segs.push(g);
  }
  if (!segs.length || segs.length > LIMITS.maxSegments) return null;
  const path = segs.join("/");
  if (!mimeOf(path)) return null;                                     // not an allowed image type
  return { path, rel: s.includes("/") };
}

const dirOf = p => { const i = String(p).lastIndexOf("/"); return i < 0 ? "" : String(p).slice(0, i); };

/* Pure resolver: ref -> a member of `images` (the backend index), else null.
   Order: note-relative path, vault-root path, then (bare name) the note's folder,
   then the unique-or-shortest basename match. */
export function resolveIn(images, notePath, ref) {
  const n = normalizeRef(ref);
  if (!n || !images) return null;
  const set = images instanceof Set ? images : new Set(Array.from(images, String));
  const d = typeof notePath === "string" ? dirOf(notePath) : "";
  const tries = [];
  if (d) tries.push(d + "/" + n.path);
  tries.push(n.path);
  for (const t of tries) if (set.has(t)) return t;
  if (n.rel) {
    // "sub/x.png": also accept a unique suffix match ("…/sub/x.png"), like a wikilink path tail
    const hits = [...set].filter(p => p.endsWith("/" + n.path));
    return pick(hits, d);
  }
  const hits = [...set].filter(p => p === n.path || p.endsWith("/" + n.path));
  return pick(hits, d);
}
function pick(hits, d) {
  if (!hits.length) return null;
  const near = hits.filter(p => dirOf(p) === d);
  if (near.length) return near[0];
  return hits.sort((a, b) => a.split("/").length - b.split("/").length || (a < b ? -1 : a > b ? 1 : 0))[0];
}

/* ---- inline data: URLs (scene.files of a drawing) ---- */
const B64 = /^[A-Za-z0-9+/]*={0,2}$/;
function b64Bytes(b64, cap) {
  const s = b64.replace(/[\r\n ]/g, "");
  if (!B64.test(s) || s.length % 4 === 1) throw new MediaError("malformed");
  const n = Math.floor(s.length * 3 / 4) - (s.endsWith("==") ? 2 : s.endsWith("=") ? 1 : 0);
  if (n > cap) throw new MediaError("too-large");
  const head = atob(s.slice(0, 88));                                  // 66 bytes: only the head is sniffed
  const out = new Uint8Array(head.length);
  for (let i = 0; i < head.length; i++) out[i] = head.charCodeAt(i);
  return { size: n, head: out, b64: s };
}
/* does the content look like `mime`? (the declared type alone is attacker text) */
export function sniff(mime, head) {
  const u = head, at = (o, ...b) => b.every((x, i) => u[o + i] === x);
  switch (mime) {
    case "image/png": return at(0, 0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a);
    case "image/jpeg": return at(0, 0xff, 0xd8, 0xff);
    case "image/gif": return at(0, 0x47, 0x49, 0x46, 0x38);
    case "image/webp": return at(0, 0x52, 0x49, 0x46, 0x46) && at(8, 0x57, 0x45, 0x42, 0x50);
    case "image/svg+xml": {
      const t = new TextDecoder("utf-8", { fatal: false }).decode(u).replace(/^﻿/, "").trimStart();
      return /^<(\?xml|svg|!--|!DOCTYPE svg)/i.test(t);
    }
    default: return false;
  }
}
/* returns the canonical data URL ("data:<mime>;base64,<b64>") or throws MediaError */
export function checkDataURL(url, cap = LIMITS.maxBytes) {
  if (typeof url !== "string") throw new MediaError("malformed");
  if (url.length > Math.ceil(cap / 3) * 4 + 128) throw new MediaError("too-large");
  const m = /^data:([a-z0-9.+\-\/]+)((?:;[a-z0-9\-]+=[^;,]*)*);base64,/i.exec(url);
  if (!m) throw new MediaError("malformed");
  const mime = m[1].toLowerCase();
  if (!MIMES.has(mime)) throw new MediaError("type", mime);
  const { head, b64 } = b64Bytes(url.slice(m[0].length), cap);
  if (!sniff(mime, head)) throw new MediaError("type", mime + " content mismatch");
  return { mime, dataURL: "data:" + mime + ";base64," + b64 };
}
/* bytes -> data URL (for callers that already hold bytes, e.g. a pasted file) */
export function bytesToDataURL(bytes, ext, cap = LIMITS.maxBytes) {
  const mime = own(IMAGE_MIME, String(ext).toLowerCase()) ? IMAGE_MIME[String(ext).toLowerCase()] : null;
  if (!mime) throw new MediaError("type", String(ext));
  const u = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  if (u.byteLength > cap) throw new MediaError("too-large");
  if (!sniff(mime, u.subarray(0, 64))) throw new MediaError("type", mime + " content mismatch");
  let bin = "";
  for (let i = 0; i < u.length; i += 0x8000) bin += String.fromCharCode.apply(null, u.subarray(i, i + 0x8000));
  return { mime, dataURL: "data:" + mime + ";base64," + btoa(bin) };
}

/* Sanitise a scene.files map from a drawing: keeps only well-formed entries with an
   allowed, sniff-checked data: URL; returns { files, dropped:[{id, code}] }. */
export function sanitizeFiles(files, cap = LIMITS.maxBytes) {
  const out = Object.create(null), dropped = [];
  if (!files || typeof files !== "object") return { files: out, dropped };
  for (const id of Object.keys(files)) {
    const f = files[id];
    if (!f || typeof f !== "object" || typeof id !== "string" || id === "__proto__" || id.length > 256) { dropped.push({ id, code: "malformed" }); continue; }
    try {
      const { mime, dataURL } = checkDataURL(f.dataURL, cap);
      out[id] = { id, mimeType: mime, dataURL, created: Number.isFinite(f.created) ? f.created : 0 };
      if (Number.isFinite(f.lastRetrieved)) out[id].lastRetrieved = f.lastRetrieved;
    } catch (e) { dropped.push({ id, code: e instanceof MediaError ? e.code : "malformed" }); }
  }
  return { files: out, dropped };
}

/* ---- theme ---- */
/* app theme -> Excalidraw theme ("light" | "dark"). Accepts "dark"/"light", the
   Obsidian config names ("obsidian" = dark, "moonstone" = light), a Document
   (reads body.theme-dark/.theme-light, then :root[data-theme]) or anything else -> light. */
export function themeFor(app) {
  if (app && typeof app === "object" && app.documentElement) {
    const b = app.body && app.body.classList;
    if (b && b.contains("theme-dark")) return "dark";
    if (b && b.contains("theme-light")) return "light";
    app = app.documentElement.getAttribute("data-theme");
  }
  const s = String(app || "").toLowerCase();
  return s === "dark" || s === "obsidian" ? "dark" : "light";
}
/* follow live theme changes; returns a disposer. cb(theme) fires only on a change. */
export function watchTheme(doc, cb) {
  let cur = themeFor(doc);
  const O = doc.defaultView && doc.defaultView.MutationObserver;
  if (typeof O !== "function") return () => {};
  const o = new O(() => { const t = themeFor(doc); if (t !== cur) { cur = t; cb(t); } });
  o.observe(doc.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
  if (doc.body) o.observe(doc.body, { attributes: true, attributeFilter: ["class"] });
  return () => o.disconnect();
}

/* an <img> for an image file: src only, never markup (SVG stays an image) */
export function imageElement(doc, file) {
  const img = doc.createElement("img");
  const u = String(file && file.dataURL || "");
  if (/^data:image\/(png|jpeg|gif|webp|svg\+xml);base64,/.test(u) || /^(opensidian-img:\/\/localhost\/|http:\/\/opensidian-img\.localhost\/)/.test(u)) img.setAttribute("src", u);
  img.setAttribute("alt", "");
  img.decoding = "async";
  return img;
}

/* ---- app binding ----
   deps: {
     inv(cmd, args)    existing IPC (list_images only),
     schemeUrl(s, p)   window.__osCustomSchemeUrl (optional; default "<s>://localhost/<p>"),
     mediaOn()         Settings > Security > Render media (optional; default on),
     decode(url)       optional: resolves {width,height} of the decoded image (pixel cap),
   } */
export function createMedia(deps = {}) {
  let idx = null;
  const images = async () => {
    if (!idx) idx = Promise.resolve(deps.inv("list_images", {})).then(l => new Set(Array.isArray(l) ? l.map(String) : []), e => { idx = null; throw e; });
    return idx;
  };
  const url = p => typeof deps.schemeUrl === "function" ? deps.schemeUrl("opensidian-img", pctEnc(p)) : "opensidian-img://localhost/" + pctEnc(p);
  return Object.freeze({
    invalidate() { idx = null; },                         // call on vault create/delete/rename events
    async resolveEmbedded(notePath, ref) { return resolveIn(await images(), notePath, ref); },
    async loadEmbedded(path) {
      if (typeof deps.mediaOn === "function" && !deps.mediaOn()) throw new MediaError("media-off");
      const n = normalizeRef(path);
      if (!n || n.path !== path) throw new MediaError("path");
      if (!(await images()).has(path)) throw new MediaError("not-found");
      const mime = mimeOf(path);
      const dataURL = url(path);
      if (typeof deps.decode === "function") {
        let d;
        try { d = await deps.decode(dataURL); } catch (_) { throw new MediaError("not-found"); }
        if (!d || !(d.width > 0) || !(d.height > 0)) throw new MediaError("not-found");
        if (d.width * d.height > LIMITS.maxPixels) throw new MediaError("too-large");
      }
      return { mime, dataURL, path };
    },
    checkDataURL, sanitizeFiles, themeFor, watchTheme,
  });
}
