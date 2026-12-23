// SPDX-License-Identifier: GPL-3.0-or-later
// Mermaid theme bridge for the app: resolve the app's CSS custom properties to
// sRGB colours Mermaid accepts (calc(), color-mix(), oklch() are resolved by
// the browser first) and derive gantt/pie colours from the current accent and
// theme palette instead of fixed literals. Used by ui/plugins/api-functions.js.
(function () {
  "use strict";
  const PIE_FALLBACK = ["#027aff", "#e9973f", "#44cf6e", "#fb464c", "#53dfdd", "#8a5cf5",
    "#a882ff", "#e0de71", "#fa99cd", "#b3b3b3", "#666666", "#dadada"];
  let probe = null, canvas = null;

  function cssColor(raw, dflt) {
    const val = String(raw || "").trim();
    if (!val) return dflt;
    try {
      if (!probe) {
        probe = document.createElement("span");
        probe.setAttribute("aria-hidden", "true");
        probe.style.cssText = "position:absolute;width:0;height:0;overflow:hidden;visibility:hidden;pointer-events:none";
      }
      const root = document.body || document.documentElement;
      if (!root) return dflt;
      root.appendChild(probe);
      try {
        probe.style.color = "";
        probe.style.color = val;
        if (!probe.style.color) return dflt;
        const c = getComputedStyle(probe).color.trim();
        if (/^(#|rgba?\()/i.test(c)) return c;
        if (!canvas) {
          canvas = document.createElement("canvas");
          canvas.width = canvas.height = 1;
        }
        const ctx = canvas.getContext("2d");
        if (ctx) {
          ctx.fillStyle = "#010203";
          ctx.fillStyle = c;
          const out = String(ctx.fillStyle || "");
          if (out !== "#010203" && /^(#|rgba?\()/i.test(out)) return out;
        }
      } finally {
        // never leave the colour probe in the document
        if (probe.parentNode) probe.parentNode.removeChild(probe);
      }
    } catch (_) {}
    return /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.test(val) ? val : dflt;
  }

  function themeVars() {
    const root = document.body || document.documentElement;
    const cs = getComputedStyle(root);
    const raw = (name, dflt) => (cs.getPropertyValue(name) || "").trim() || dflt;
    const color = (name, dflt) => cssColor(raw(name, ""), dflt);
    const dark = !!(document.body && document.body.classList.contains("theme-dark"));
    const bg = color("--background-primary", dark ? "#1e1e1e" : "#ffffff");
    const bg2 = color("--background-secondary", dark ? "#262626" : "#f6f6f6");
    const text = color("--text-normal", dark ? "#dadada" : "#222222");
    const border = color("--background-modifier-border", dark ? "#363636" : "#e0e0e0");
    const accent = color("--interactive-accent", "#8a5cf5");
    const onAccent = color("--text-on-accent", "#ffffff");
    const pie = [
      color("--color-blue", PIE_FALLBACK[0]),
      color("--color-orange", PIE_FALLBACK[1]),
      color("--color-green", PIE_FALLBACK[2]),
      color("--color-red", PIE_FALLBACK[3]),
      color("--color-cyan", PIE_FALLBACK[4]),
      accent,
      color("--color-purple", PIE_FALLBACK[6]),
      color("--color-yellow", PIE_FALLBACK[7]),
      color("--color-pink", PIE_FALLBACK[8]),
      color("--color-base-70", PIE_FALLBACK[9]),
      color("--color-base-50", PIE_FALLBACK[10]),
      color("--color-base-100", PIE_FALLBACK[11]),
    ];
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
      taskBkgColor: accent, taskBorderColor: accent, taskTextColor: onAccent,
      taskTextLightColor: onAccent, taskTextDarkColor: text, taskTextOutsideColor: text,
      activeTaskBkgColor: accent, activeTaskBorderColor: accent,
      doneTaskBkgColor: bg2, doneTaskBorderColor: border, critBkgColor: accent, critBorderColor: accent,
      gridColor: border, todayLineColor: border, excludeBkgColor: bg,
      pieStrokeColor: bg, pieOuterStrokeColor: bg, pieTitleTextColor: text,
      pieSectionTextColor: onAccent, pieLegendTextColor: text,
      attributeBackgroundColorOdd: bg2, attributeBackgroundColorEven: bg,
      fontFamily: raw("--font-text", "sans-serif"),
    };
    for (let i = 0; i < pie.length; i++) vars["pie" + (i + 1)] = pie[i];
    return { dark, vars };
  }

  window.MermaidTheme = Object.freeze({ cssColor, vars: themeVars });
})();
