// SPDX-License-Identifier: GPL-3.0-or-later
/* goal ftree-fast (cold start, stock decides): stock maps its window ~270 ms after launch and
   fills it in; ours stayed unmapped until enterVault had the whole workspace in (#281), ~1 s,
   most of it parsing ~45 scripts and booting the vault, not the tree. This file is the FIRST
   script of the page (head, after the stylesheets): it asks the backend to map the window NOW
   (boot_reveal; a no-op for a window that was not created hidden: the picker, a switch-started
   window) and covers the page with one solid background (html.os-boot::after, style.css) until
   main.js has the workspace in (osUncover in enterVault / the picker / a switch). So the user sees
   an empty window at once and then the whole workspace in ONE step, never the parts arriving one
   by one (#281 keeps its single reveal). The cover colour is the last boot's real background
   (localStorage), else the boot theme's (data-theme, the backend's init script).
   Fail open like reveal.rs: no boot progress (osBeat, every bootStep) for 3 s, or 10 s in all,
   and the cover goes anyway; it is pointer-events: none, so it never eats a click. */
(function () {
  var de = document.documentElement, t0 = Date.now(), tk = 0, done = false;
  try { var b = localStorage.getItem("os.bootbg"); if (b && /^rgba?\([0-9., ]+\)$/.test(b)) de.style.setProperty("--os-bootbg", b); } catch (e) { /* no storage: the theme default */ }
  de.classList.add("os-boot");
  window.osUncover = function () {
    if (done) return; done = true; clearTimeout(tk); de.classList.remove("os-boot");
    try { var c = getComputedStyle(document.body).backgroundColor; if (/^rgb\(/.test(c)) localStorage.setItem("os.bootbg", c); } catch (e) { /* best effort */ }
  };
  window.osBeat = function () {
    if (done) return; clearTimeout(tk);
    tk = setTimeout(window.osUncover, Math.max(0, Math.min(3000, 10000 - (Date.now() - t0))));
  };
  window.osBeat();
  try { window.__TAURI__.core.invoke("boot_reveal").catch(function () {}); } catch (e) { /* main.js reveals at the end of enterVault */ }
})();
