// SPDX-License-Identifier: GPL-3.0-or-later
// The vendored Mermaid bundle must not expand a YAML sequence key through aliases (js-yaml GHSA-2xrw-5p2q-h55j /
// CVE-2026-162278, backport ui/vendor/mermaid/build/js-yaml-seq-key.patch). Runs the REAL bundle in a node:vm context
// without a DOM; mermaid parses a diagram's frontmatter before anything else, so no diagram has to be drawn:
//   node src-tauri/tests/js/mermaid_yaml.test.mjs [mermaid.min.js]   (no npm deps; cargo ignores this dir)
// The measure is the longest string an Array is joined to, not time. The input is small on purpose: without the
// backport it makes one string of about 1 million characters, with it none longer than the input itself. Prints "MERMAID-YAML PASS n=".
import fs from "node:fs";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

const file = process.argv[2] || fileURLToPath(new URL("../../../ui/vendor/mermaid/mermaid.min.js", import.meta.url));
const ctx = vm.createContext({ console: { log() {}, info() {}, warn() {}, error() {}, debug() {} }, setTimeout, clearTimeout, queueMicrotask, URL, TextEncoder, TextDecoder, structuredClone });
ctx.window = ctx.self = ctx;
vm.runInContext(fs.readFileSync(file, "utf8"), ctx, { filename: "mermaid.min.js" });
// String(array) goes through Array.prototype.join of the bundle's realm
vm.runInContext(`var longest = 0; { const join = Array.prototype.join;
  Array.prototype.join = function (s) { const r = join.call(this, s); if (r.length > longest) longest = r.length; return r; }; }`, ctx);

let n = 0, bad = 0;
const t = async (name, fn) => { n++; try { await fn(); console.log("ok   " + name); } catch (e) { bad++; console.log("FAIL " + name + ": " + String(e && e.message || e).slice(0, 300)); } };
const ok = (c, m) => { if (!c) throw new Error(m); };
const diagram = "info\n";
async function parse(yaml) { ctx.longest = 0; return ctx.mermaid.parse("---\n" + yaml + "\n---\n" + diagram); }

await t("ordinary frontmatter still reaches the config", async () => {
  const r = await parse("title: T\nconfig:\n  theme: forest\n  flowchart:\n    curve: linear");
  ok(r.diagramType === "info", "diagramType " + r.diagramType);
  ok(r.config.theme === "forest" && r.config.flowchart.curve === "linear", "config " + JSON.stringify(r.config));
});
await t("a sequence key with alias fan-out is not expanded", async () => {
  const aliases = Array(1000).fill("*s").join(", ");
  const r = await parse(`x: &s ${"x".repeat(1000)}\n? [${aliases}]\n: v`);
  ok(r.diagramType === "info", "diagramType " + r.diagramType);
  ok(ctx.longest < aliases.length, "a key of " + ctx.longest + " characters was built from " + aliases.length + " characters of aliases");
});
await t("a nested sequence in a key is refused", async () => {
  const e = await parse("? [[a]]\n: v").then(() => null, e => e);
  ok(e && /nested arrays are not supported inside keys/.test(e.message), "got " + (e && e.message));
});
console.log(bad ? `MERMAID-YAML FAIL ${bad}/${n}` : `MERMAID-YAML PASS n=${n}`);
process.exit(bad ? 1 : 0);
