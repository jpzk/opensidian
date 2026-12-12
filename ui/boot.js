// SPDX-License-Identifier: GPL-3.0-or-later
/* goal ftree-fast (cold start, stock decides): stock maps its window ~270 ms after launch and
   fills it in; ours stayed unmapped until enterVault had the whole workspace in (#281), ~1 s,
   most of it parsing ~45 scripts and booting the vault, not the tree. This file is the FIRST
   thing in the page head, before the stylesheets (style.css alone is ~240 KB to parse): it asks
   the backend to map the window NOW (boot_reveal; a no-op for a window that was not created
   hidden: the picker, a switch-started window) and covers the page with one solid background
   until main.js has the workspace in (osUncover in enterVault / the picker / a switch). The
   colour is set inline on <html> right here, so the frames before the stylesheets are in are
   already the cover colour; html.os-boot::after (style.css) then covers the body as it builds.
   So the user sees an empty window at once and then the whole workspace in ONE step, never the
   parts arriving one by one (#281 keeps its single reveal). The cover colour is the last boot's
   real background (localStorage), else the boot theme's (data-theme, the backend's init script).
   Fail open like reveal.rs: no boot progress (osBeat, every bootStep) for 3 s, or 10 s in all,
   and the cover goes anyway; it is pointer-events: none, so it never eats a click. */
(function () {
  try { window.__TAURI__.core.invoke("boot_reveal").catch(function () {}); } catch (e) { /* main.js reveals at the end of enterVault */ }
  var de = document.documentElement, t0 = Date.now(), tk = 0, done = false;
  var bg = de.getAttribute("data-theme") === "light" ? "#ffffff" : "#1e1e1e";
  try { var b = localStorage.getItem("os.bootbg"); if (b && /^rgba?\([0-9., ]+\)$/.test(b)) { bg = b; de.style.setProperty("--os-bootbg", b); } } catch (e) { /* no storage: the theme default */ }
  /* Linux (#439): the window is created TRANSPARENT and may end up Round, which is only known once
     main.js has asked the backend (wcApply: compositor, maximized, the vault's setting). The cover
     must therefore never paint the 4 corners: on a non-compositing screen a transparent pixel
     keeps whatever was drawn there before (wincorner c1: an opaque square cover left its corners
     behind under the round frame). So on Linux the cover is rounded (the default radius) and
     html / body stay clear outside it until the cover goes; a window that ends up square then
     paints its corners with the workspace, in the same single step. Elsewhere the window is
     opaque and rounds natively: the inline colour on <html> as before. */
  var lx = /Linux|X11|BSD/.test(navigator.platform) && !/Mac|Win/.test(navigator.platform);
  if (lx) {
    var st = document.createElement("style");
    st.id = "os-bootcss";
    st.textContent = "html.os-boot{background:transparent!important}" +
      "html.os-boot body{clip-path:inset(0 round var(--os-win-radius,8px))!important}" +
      "html.os-boot::after{content:\"\";position:fixed;inset:0;z-index:2147483647;pointer-events:none;" +
      "background:" + bg + ";border-radius:var(--os-win-radius,8px)!important}";
    (document.head || de).appendChild(st);
  } else {
    de.style.backgroundColor = bg;
  }
  de.classList.add("os-boot");
  window.osUncover = function () {
    if (done) return; done = true; clearTimeout(tk); de.classList.remove("os-boot"); de.style.backgroundColor = "";
    var s = document.getElementById("os-bootcss"); if (s) s.remove();
    try { var c = getComputedStyle(document.body).backgroundColor; if (/^rgb\(/.test(c)) localStorage.setItem("os.bootbg", c); } catch (e) { /* best effort */ }
  };
  window.osBeat = function () {
    if (done) return; clearTimeout(tk);
    tk = setTimeout(window.osUncover, Math.max(0, Math.min(3000, 10000 - (Date.now() - t0))));
  };
  window.osBeat();
})();
