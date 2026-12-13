// SPDX-License-Identifier: GPL-3.0-or-later
// stub-mermaid.js — replaces @excalidraw/mermaid-to-excalidraw (aliased by build.sh). Upstream only
// reaches it through a dynamic import (mermaid paste / text-to-diagram dialog). Stubbing it keeps
// mermaid and its dependency tree out of the bundle and removes that HTML/SVG parsing path.
export const parseMermaidToExcalidraw = async () => {
  throw new Error("mermaid-to-excalidraw is not available in Opensidian");
};
