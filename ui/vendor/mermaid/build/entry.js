// entry.js — publishes upstream mermaid's default export as globalThis.mermaid, exactly what
// upstream's own dist/mermaid.min.js (IIFE) does (globalThis["mermaid"] = <module>.default).
import mermaid from "mermaid";
globalThis.mermaid = mermaid;
