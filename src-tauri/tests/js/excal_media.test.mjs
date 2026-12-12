// SPDX-License-Identifier: GPL-3.0-or-later
// Unit tests for ui/plugins/excalidraw/media.js. Plain ES module, no npm deps:
//   node src-tauri/tests/js/excal_media.test.mjs [repo-root]   (no npm deps; cargo ignores this dir)
// Prints one "ok"/"FAIL" line per case and "MEDIA-TESTS PASS n=<n>" or exits 1.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const root = path.resolve(process.argv[2] || path.join(path.dirname(fileURLToPath(import.meta.url)), "../../.."));
const M = await import(pathToFileURL(path.join(root, "ui/plugins/excalidraw/media.js")).href);
const { resolveIn, normalizeRef, createMedia, checkDataURL, sanitizeFiles, bytesToDataURL, themeFor, watchTheme, imageElement, pctEnc, MediaError, LIMITS } = M;

let n = 0, bad = 0;
const eq = (a, b) => JSON.stringify(a) === JSON.stringify(b);
function t(name, fn) {
  return Promise.resolve().then(fn).then(() => { n++; console.log("ok   " + name); },
    e => { n++; bad++; console.log("FAIL " + name + ": " + (e && e.stack || e)); });
}
function is(a, b, m) { if (!eq(a, b)) throw new Error((m || "") + " got " + JSON.stringify(a) + " want " + JSON.stringify(b)); }
async function throwsCode(fn, code) {
  try { await fn(); } catch (e) { if (e instanceof MediaError && e.code === code) return; throw new Error("want MediaError " + code + ", got " + e); }
  throw new Error("want MediaError " + code + ", nothing thrown");
}

/* ---- a REAL fixture vault on disk, with symlinks pointing out of it ---- */
const tmp = fs.mkdtempSync(path.join(process.env.EXCAL_MEDIA_TMP || os.tmpdir(), "excal-media-"));
const vault = path.join(tmp, "vault"), out = path.join(tmp, "outside");
const PNG = Buffer.from("89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d4944415478da63f8cfc0f01f0005000201a5f7b1c50000000049454e44ae426082", "hex");
const SVG_EVIL = Buffer.from('<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"><script>alert(2)</script><foreignObject><iframe src="https://evil.invalid"/></foreignObject></svg>');
for (const d of ["img", "sub/deep", ".hidden", "Excalidraw"]) fs.mkdirSync(path.join(vault, d), { recursive: true });
fs.mkdirSync(out, { recursive: true });
fs.writeFileSync(path.join(vault, "img/dot.png"), PNG);
fs.writeFileSync(path.join(vault, "sub/deep/dot.png"), PNG);
fs.writeFileSync(path.join(vault, "sub/pic one.png"), PNG);
fs.writeFileSync(path.join(vault, "sub/evil.svg"), SVG_EVIL);
fs.writeFileSync(path.join(vault, ".hidden/h.png"), PNG);
fs.writeFileSync(path.join(vault, "notes.txt"), "x");
fs.writeFileSync(path.join(out, "secret.png"), PNG);
fs.symlinkSync(path.join(out, "secret.png"), path.join(vault, "link.png"));        // file symlink out
fs.symlinkSync(out, path.join(vault, "linkdir"));                                  // dir symlink out
fs.symlinkSync("../../outside/secret.png", path.join(vault, "sub/rel-link.png"));  // relative symlink out
/* the backend index (list_images) as the app builds it: lstat walk, never follow a
   symlink, skip dot entries, keep image extensions (src-tauri/src/index.rs walk/IMG_EXTS) */
function listImages(dir, pre = "") {
  const r = [];
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    if (e.name.startsWith(".") || e.isSymbolicLink()) continue;
    const rel = pre ? pre + "/" + e.name : e.name;
    if (e.isDirectory()) r.push(...listImages(path.join(dir, e.name), rel));
    else if (e.isFile() && /\.(png|jpe?g|gif|webp|svg)$/i.test(e.name)) r.push(rel);
  }
  return r.sort();
}
const IMAGES = listImages(vault);
const inside = p => { const real = fs.realpathSync(path.join(vault, p)); return real.startsWith(fs.realpathSync(vault) + path.sep); };
let invCalls = [];
const media = createMedia({ inv: async (c, a) => { invCalls.push(c); if (c !== "list_images") throw new Error("unexpected IPC " + c); return IMAGES; } });

await t("index excludes symlinks + hidden", () => is(IMAGES, ["img/dot.png", "sub/deep/dot.png", "sub/evil.svg", "sub/pic one.png"]));

/* ---- path confinement ---- */
const REFUSED = [
  "/etc/passwd.png", "/" + path.join(out, "secret.png"), "~/x.png", "C:\\x.png", "C:/x.png", "\\\\host\\share\\x.png",
  "../outside/secret.png", "img/../../outside/secret.png", "sub/../img/dot.png", "[[../x.png]]", "![](../x.png)", "![](%2e%2e/x.png)",
  "file:///etc/x.png", "https://evil.invalid/x.png", "http://127.0.0.1/x.png", "data:image/png;base64,AAAA", "opensidian-img://localhost/img/dot.png",
  "javascript:alert(1)//.png", "app://x.png", "![](https://evil.invalid/x.png)", "[[https://evil.invalid/x.png]]",
  "img/dot.png\u0000.png", "img//dot.png", ".hidden/h.png", "img/.dot.png", "", "   ", "x".repeat(2000) + ".png",
  "notes.txt", "img/dot.exe", "img/dot",
];
await t("normalizeRef refuses absolute, .., scheme, hidden, control, non-image", () => {
  for (const r of REFUSED) if (normalizeRef(r) !== null) throw new Error("not refused: " + JSON.stringify(r).slice(0, 80));
});
await t("resolveEmbedded refuses every bad ref", async () => {
  for (const r of REFUSED) { const v = await media.resolveEmbedded("sub/Drawing.excalidraw.md", r); if (v !== null) throw new Error(JSON.stringify(r).slice(0, 80) + " -> " + v); }
});
await t("symlink-out refused (file, dir, relative)", async () => {
  for (const r of ["link.png", "[[link.png]]", "linkdir/secret.png", "secret.png", "sub/rel-link.png", "rel-link.png"]) {
    is(await media.resolveEmbedded("Drawing.excalidraw.md", r), null, r);
    is(await media.resolveEmbedded("sub/Drawing.excalidraw.md", r), null, r);
  }
  for (const p of ["link.png", "linkdir/secret.png", "sub/rel-link.png"]) await throwsCode(() => media.loadEmbedded(p), "not-found");
  // the fixture really escapes: the symlinks resolve outside the vault
  if (inside("link.png") || inside("linkdir/secret.png") || inside("sub/rel-link.png")) throw new Error("fixture symlinks do not escape");
});
await t("resolve forms (wiki, alias, fragment, markdown, pct, note-relative, basename)", async () => {
  const R = (n, r) => media.resolveEmbedded(n, r);
  is(await R("sub/D.excalidraw.md", "[[dot.png]]"), "img/dot.png");                 // shortest path wins
  is(await R("sub/deep/D.excalidraw.md", "![[dot.png|200]]"), "sub/deep/dot.png");  // note's folder wins
  is(await R("D.excalidraw.md", "img/dot.png"), "img/dot.png");
  is(await R("sub/D.excalidraw.md", "deep/dot.png"), "sub/deep/dot.png");          // note-relative
  is(await R("sub/D.excalidraw.md", "./deep/dot.png"), "sub/deep/dot.png");
  is(await R("D.excalidraw.md", "![x](sub/pic%20one.png)"), "sub/pic one.png");
  is(await R("D.excalidraw.md", "![x](<sub/pic one.png>)"), "sub/pic one.png");
  is(await R("D.excalidraw.md", "[[pic one.png#frag]]"), "sub/pic one.png");
  is(await R("D.excalidraw.md", "[[missing.png]]"), null);
});
await t("every resolved path is a real in-vault file (realpath)", async () => {
  for (const r of ["[[dot.png]]", "deep/dot.png", "evil.svg", "pic one.png", ...REFUSED, "link.png", "linkdir/secret.png"]) {
    const v = await media.resolveEmbedded("sub/D.excalidraw.md", r);
    if (v !== null && (!IMAGES.includes(v) || !inside(v))) throw new Error(r + " -> " + v);
  }
});
await t("loadEmbedded: scheme URL, pct-encoded, mime from allow-list, only list_images IPC", async () => {
  is(await media.loadEmbedded("sub/pic one.png"), { mime: "image/png", dataURL: "opensidian-img://localhost/sub/pic%20one.png", path: "sub/pic one.png" });
  is((await media.loadEmbedded("sub/evil.svg")).mime, "image/svg+xml");
  await throwsCode(() => media.loadEmbedded("../outside/secret.png"), "path");
  await throwsCode(() => media.loadEmbedded("/abs/x.png"), "path");
  await throwsCode(() => media.loadEmbedded("img/../img/dot.png"), "path");
  await throwsCode(() => media.loadEmbedded("[[img/dot.png]]"), "path");     // a ref is not a path
  await throwsCode(() => media.loadEmbedded("img/none.png"), "not-found");
  is([...new Set(invCalls)], ["list_images"]);
});
await t("pctEnc matches the app's pct_encode", () => {
  is(pctEnc("a b#c?d%e/ü.png"), "a%20b%23c%3Fd%25e/%C3%BC.png");
});
await t("loadEmbedded honours Render media off", async () => {
  const m = createMedia({ inv: async () => IMAGES, mediaOn: () => false });
  await throwsCode(() => m.loadEmbedded("img/dot.png"), "media-off");
});
await t("pixel cap via decode", async () => {
  const big = createMedia({ inv: async () => IMAGES, decode: async () => ({ width: 20000, height: 20000 }) });
  await throwsCode(() => big.loadEmbedded("img/dot.png"), "too-large");
  const ok = createMedia({ inv: async () => IMAGES, decode: async () => ({ width: 1, height: 1 }) });
  is((await ok.loadEmbedded("img/dot.png")).mime, "image/png");
  const broken = createMedia({ inv: async () => IMAGES, decode: async () => { throw new Error("decode"); } });
  await throwsCode(() => broken.loadEmbedded("img/dot.png"), "not-found");
});

/* ---- size cap + mime allow-list on inline data: URLs ---- */
const b64 = b => Buffer.from(b).toString("base64");
await t("checkDataURL accepts allowed + sniffed images", () => {
  is(checkDataURL("data:image/png;base64," + b64(PNG)).mime, "image/png");
  is(checkDataURL("data:IMAGE/PNG;base64," + b64(PNG)).dataURL, "data:image/png;base64," + b64(PNG));
  is(checkDataURL("data:image/svg+xml;base64," + b64(SVG_EVIL)).mime, "image/svg+xml");
  is(checkDataURL("data:image/jpeg;base64," + b64(Buffer.from([0xff, 0xd8, 0xff, 0xe0, 0, 0x10]))).mime, "image/jpeg");
  is(checkDataURL("data:image/gif;base64," + b64("GIF89a....")).mime, "image/gif");
  is(checkDataURL("data:image/webp;base64," + b64(Buffer.from("RIFF\0\0\0\0WEBPVP8 "))).mime, "image/webp");
});
await t("mime allow-list: other types refused", async () => {
  for (const m of ["text/html", "image/svg", "application/xhtml+xml", "text/javascript", "application/pdf", "image/x-icon", "image/bmp", "image/tiff", "text/xml"])
    await throwsCode(() => checkDataURL("data:" + m + ";base64," + b64(PNG)), "type");
  await throwsCode(() => checkDataURL("data:image/png;base64," + b64("<html><script>x</script>")), "type");  // declared png, content html
  await throwsCode(() => checkDataURL("data:image/svg+xml;base64," + b64("<html><script>x</script>")), "type");
  await throwsCode(() => bytesToDataURL(PNG, "html"), "type");
  await throwsCode(() => bytesToDataURL(Buffer.from("<html>"), "png"), "type");
});
await t("malformed data URLs refused", async () => {
  for (const u of ["data:image/png,%89PNG", "data:image/png;base64,@@@@", "image/png;base64,AAAA", "", null, 42, "data:;base64,AAAA"])
    await throwsCode(() => checkDataURL(u), "malformed");
});
await t("size cap", async () => {
  const cap = 1024, body = Buffer.concat([PNG, Buffer.alloc(2000)]);
  await throwsCode(() => checkDataURL("data:image/png;base64," + b64(body), cap), "too-large");
  await throwsCode(() => bytesToDataURL(body, "png", cap), "too-large");
  is(checkDataURL("data:image/png;base64," + b64(Buffer.concat([PNG, Buffer.alloc(1024 - PNG.length)])), cap).mime, "image/png");  // exactly at cap
  is(LIMITS.maxBytes, 32 * 1024 * 1024);
  const huge = "data:image/png;base64," + "A".repeat(Math.ceil(LIMITS.maxBytes / 3) * 4 + 4096);
  await throwsCode(() => checkDataURL(huge), "too-large");
});
await t("sanitizeFiles keeps good entries, drops bad, no prototype pollution", () => {
  const src = JSON.parse('{"a":{"id":"a","mimeType":"image/png","dataURL":"data:image/png;base64,' + b64(PNG) + '","created":5},' +
    '"b":{"mimeType":"text/html","dataURL":"data:text/html;base64,PHNjcmlwdD4="},"__proto__":{"polluted":1},"c":7}');
  const r = sanitizeFiles(src);
  is(Object.keys(r.files), ["a"]);
  is(r.files.a.mimeType, "image/png");
  is(r.dropped.map(d => d.id).sort(), ["__proto__", "b", "c"]);
  if (({}).polluted !== undefined || Object.getPrototypeOf(r.files) !== null) throw new Error("prototype touched");
});

/* ---- SVG is never injected as HTML ---- */
await t("imageElement: an <img> with src only, no HTML sink", () => {
  const made = [];
  const doc = { createElement(tag) {
    const el = { tagName: tag.toUpperCase(), attrs: {}, setAttribute(k, v) { this.attrs[k] = String(v); } };
    for (const k of ["innerHTML", "outerHTML", "srcdoc"]) Object.defineProperty(el, k, { set() { throw new Error(k + " written"); } });
    el.insertAdjacentHTML = () => { throw new Error("insertAdjacentHTML"); };
    made.push(el); return el;
  } };
  const svg = checkDataURL("data:image/svg+xml;base64," + b64(SVG_EVIL));
  const img = imageElement(doc, svg);
  is(made.map(e => e.tagName), ["IMG"]);
  is(img.attrs.src, svg.dataURL);
  is(imageElement(doc, { dataURL: "javascript:alert(1)" }).attrs.src, undefined);
  is(imageElement(doc, { dataURL: "data:text/html;base64,PHA+" }).attrs.src, undefined);
  is(imageElement(doc, { dataURL: "https://evil.invalid/x.png" }).attrs.src, undefined);
});
await t("media.js has no HTML/network/eval sink", () => {
  const src = fs.readFileSync(path.join(root, "ui/plugins/excalidraw/media.js"), "utf8").replace(/\/\*[\s\S]*?\*\//g, "").replace(/\/\/.*$/gm, "");
  for (const s of ["innerHTML", "outerHTML", "insertAdjacentHTML", "DOMParser", "createContextualFragment", "srcdoc", "document.write", "eval(", "Function(", "fetch(", "XMLHttpRequest", "WebSocket", "EventSource", "import(", "setTimeout(\"", "sendBeacon"])
    if (src.includes(s)) throw new Error("sink found: " + s);
});

/* ---- theme ---- */
await t("themeFor", () => {
  is(["dark", "light", "obsidian", "moonstone", "system", "", null, undefined, "DARK"].map(themeFor), ["dark", "light", "dark", "light", "light", "light", "light", "light", "dark"]);
  const doc = (cls, dt) => ({ documentElement: { getAttribute: () => dt }, body: { classList: { contains: c => cls.includes(c) } } });
  is(themeFor(doc(["theme-dark"], "light")), "dark");
  is(themeFor(doc(["theme-light"], "dark")), "light");
  is(themeFor(doc([], "dark")), "dark");
  is(themeFor(doc([], null)), "light");
});
await t("watchTheme fires on change only, disposer disconnects", () => {
  let cls = ["theme-light"], obs = null, disc = 0;
  class MO { constructor(f) { this.f = f; obs = this; } observe() {} disconnect() { disc++; } }
  const d = { defaultView: { MutationObserver: MO }, documentElement: { getAttribute: () => null }, body: { classList: { contains: c => cls.includes(c) } } };
  const seen = [];
  const off = watchTheme(d, x => seen.push(x));
  obs.f(); cls = ["theme-dark"]; obs.f(); obs.f(); cls = ["theme-light"]; obs.f();
  is(seen, ["dark", "light"]);
  off(); is(disc, 1);
});

/* ---- locales: the excalidraw block exists in all 6 with identical key sets ---- */
await t("locales: excalidraw block, identical key sets in 6 locales", () => {
  const langs = ["en", "es", "ja", "ko", "ru", "zh-CN"], MARK = "# --- excalidraw core plugin ---";
  const keys = s => s.split("\n").map(l => /^([a-zA-Z][a-zA-Z0-9_-]*)\s*=/.exec(l)).filter(Boolean).map(m => m[1]).sort();
  let ref = null, refAll = null;
  for (const l of langs) {
    const s = fs.readFileSync(path.join(root, "locales", l, "main.ftl"), "utf8");
    const i = s.indexOf(MARK);
    if (i < 0) throw new Error(l + ": no block");
    const k = keys(s.slice(i)), all = keys(s);
    if (!k.length || k.some(x => !x.startsWith("excal-"))) throw new Error(l + ": block keys " + k);
    if (new Set(all).size !== all.length) throw new Error(l + ": duplicate key");
    if (ref && !eq(k, ref)) throw new Error(l + " block differs from en");
    if (refAll && !eq(all, refAll)) throw new Error(l + " key set differs from en");
    ref = ref || k; refAll = refAll || all;
  }
  for (const c of ["path", "not-found", "too-large", "type", "malformed", "media-off"]) if (!ref.includes("excal-img-" + c)) throw new Error("no excal-img-" + c);
  console.log("     " + ref.length + " excalidraw keys x " + langs.length + " locales");
});

fs.rmSync(tmp, { recursive: true, force: true });
console.log(bad ? "MEDIA-TESTS FAIL " + bad + "/" + n : "MEDIA-TESTS PASS n=" + n);
process.exit(bad ? 1 : 0);
