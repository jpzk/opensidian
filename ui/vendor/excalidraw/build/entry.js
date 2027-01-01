// SPDX-License-Identifier: GPL-3.0-or-later
// entry.js — esbuild entry of ui/vendor/excalidraw/excalidraw.js. Exposes React, react-dom's
// createRoot/flushSync and the upstream @excalidraw/excalidraw namespace as ONE frozen global, so
// the core plugin wrapper (plain ui/ JS, no JSX) can mount the editor without a module loader.
import * as React from "react";
import * as ReactDOM from "react-dom";
import { createRoot } from "react-dom/client";
import * as Excalidraw from "@excalidraw/excalidraw";

window.OpensidianExcalidraw = Object.freeze({
  ...Excalidraw,
  React,
  createRoot,
  flushSync: ReactDOM.flushSync,
});
