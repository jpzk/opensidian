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
     main.js has asked the backend (wcApply: compositor, maximized, the vault's setting). No boot
     frame may therefore paint the 4 corners: on a non-compositing screen a transparent pixel keeps
     whatever was drawn there before (wincorner c1). html.os-bootclr keeps html AND body clear (a
     clear html alone hands body's background to the canvas, the CSS root/body rule, and the canvas
     is clipped by nothing: (28 28 28) in the corners) and the cover is rounded; main.js wcPaint drops
     the class once the corners are known (a square window then paints them, a Round one never did).
     Elsewhere the window is opaque and rounds natively: the inline colour on <html> as before. */
  /* ...but only a COMPOSITED screen can ever be Round (main.js wcPaint: round needs wcSt.comp). main.rs
     page_window puts gdk_screen_is_composited on <html data-oscomp> before any script; on a screen without a
     compositing manager ("0") the corners are always painted, so the boot is opaque like elsewhere. There the
     clear html/body + clip-path start left the editor pane see-through after the class went: old frames
     stayed in it (quick switcher, the previous note), so Live Preview's alias 'Nick' never read on the box
     (T2 0910-dev links; J12 Lc: this branch off -> alias green). No attribute (an older backend): as before. */
  var lx = /Linux|X11|BSD/.test(navigator.platform) && !/Mac|Win/.test(navigator.platform) && de.getAttribute("data-oscomp") !== "0";
  if (lx) {
    var st = document.createElement("style");
    st.id = "os-bootcss";
    st.textContent = "html.os-bootclr,html.os-bootclr body{background:transparent!important}" +
      "html.os-bootclr body{clip-path:inset(0 round var(--os-win-radius,8px))!important}" +
      "html.os-boot::after{content:\"\";position:fixed;inset:0;z-index:2147483647;pointer-events:none;" +
      "background:" + bg + ";border-radius:var(--os-win-radius,8px)!important}";
    (document.head || de).appendChild(st);
    de.classList.add("os-bootclr");
  } else {
    de.style.backgroundColor = bg;
  }
  de.classList.add("os-boot");
  window.osUncover = function () {
    if (done) return; done = true; clearTimeout(tk); de.classList.remove("os-boot"); de.style.backgroundColor = "";
    try { var c = getComputedStyle(document.body).backgroundColor; if (/^rgb\(/.test(c)) localStorage.setItem("os.bootbg", c); } catch (e) { /* best effort */ }
  };
  window.osBeat = function () {
    if (done) return; clearTimeout(tk);
    tk = setTimeout(window.osUncover, Math.max(0, Math.min(3000, 10000 - (Date.now() - t0))));
  };
  window.osBeat();
})();
