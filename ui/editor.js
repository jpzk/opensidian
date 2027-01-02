// SPDX-License-Identifier: GPL-3.0-or-later
/* EDITOR — CodeMirror 6 is the editor (CM6 EDITOR CORE, below the literal).
   This literal holds what CM6 does not own:

   TOKENIZER  Ed.row/Ed.block/Ed.inline render ONE source line into DOM with
              the source-mode class vocabulary (mk h bq hr tbl task li code wl
              lt url tag b i bi s hl fence — mirrors src-tauri/src/srcmode.rs
              marker for marker). Live Preview (Ed.lpExt) reads that DOM back
              as CM6 decorations; Ed.nodes maps a rendered row's text nodes to
              source columns (search marks), Ed.tok/tokAt the per-token map
              that drives the per-token marker reveal.
   EDIT OPS   list/task/indent/renumber helpers (Ed.enter, Ed.del, Ed.indent,
              Ed.toggleList, ...) mutate the Ed.lines(g) mirror; Ed.commit turns
              the difference into one CM6 transaction.
   EMBEDS     image / PDF embed elements and the resolve sets for wikilinks.
   CENSUS     [cm:] [sel:] [rv:] [crt:] ... producers for the gate probes.

   The former model/view engine (one contenteditable row per line, beforeinput
   -> model -> dirty-row patching, its own undo stack, lazy rows) is gone:
   CM6 owns input, selection, undo, IME, virtualisation and painting. */
const Ed = {
  cur: null,            // {g, l} row currently holding the caret (census/geometry)
  _tk: null,            // R17.6 token map under construction (Ed.row owns it)
  UNDO_IDLE_MS: 2000,   // R17.8: idle gap that CLOSES an undo group
  PLUGIN_JOIN_MS: 500,  // ED-3: a plugin edit this soon after its previous one joins that undo step

  /* ---------- inline renderer: one row per source line ---------- */
  el(tag, cls) { const e = document.createElement(tag); if (cls) e.className = cls; return e; },
  t(s) { return document.createTextNode(s); },
  mk(s, extra) { const e = Ed.el("span", extra ? "mk " + extra : "mk"); e.appendChild(Ed.t(s)); return e; },

  /* ---------- R17.6 per-line TOKEN MAP ----------
     "the per-line token map MUST carry, for each token, its raw range plus its
     rendered form, so that revealing a token is a per-token class flip on ONE
     line" (R17.6, consequence for the implementation).

     A token is declared by the renderer as the DOM nodes it SPANS (`els`, in
     document order) plus the subset that is hideable markup (`mks`) and a kind
     from the class vocabulary. The raw range is NOT threaded through the
     renderer as an offset: the markers of `**bold**` are siblings of the
     <strong>, not its ancestors, so there is no wrapper to measure — instead
     Ed.row resolves every declared node's raw range in ONE post-pass over the
     finished row (Ed.tokRanges). The map is built ONCE per row render and
     cached on the element, so a caret move is a class flip over the tokens of
     at most the touched lines, never a re-render (R18: this runs on EVERY
     caret move). */
  tok(els, mks, kind) { if (Ed._tk) Ed._tk.push({ els, mks, kind, s: 0, e: 0 }); },
  // raw column range of every element in the row, by walking its text in order
  tokRanges(row, list) {
    if (!list.length) return list;
    const off = new Map();
    const walk = (el, c) => {
      for (const n of el.childNodes) {
        if (n.nodeType === 3) { c += n.nodeValue.length; continue; }
        const s = c;
        c = walk(n, c);
        off.set(n, [s, c]);
      }
      return c;
    };
    walk(row, 0);
    for (const t of list) {
      let s = Infinity, e = -1;
      for (const el of t.els) { const r = off.get(el); if (!r) continue; if (r[0] < s) s = r[0]; if (r[1] > e) e = r[1]; }
      t.s = s === Infinity ? 0 : s; t.e = e < 0 ? t.s : e;
    }
    return list;
  },

  row(g, line, i, cx) {
    const row = Ed.el("div", "lprow");
    row.dataset.l = i;
    const tk = Ed._tk = [];
    Ed._cx = cx || null;   // #533: the line's block context (Ed.lpCx), read by Ed.block at depth 0
    try { Ed.block(g, row, line); } finally { Ed._tk = null; Ed._cx = null; }
    row._tok = Ed.tokRanges(row, tk);
    if (!row.firstChild) row.appendChild(document.createElement("br"));
    return row;
  },

  // block-level prefix (heading / quote / hr / table / list / task), then inline
  // nesting cap for "> > > ...": deeper markers render as plain text, so a
  // hostile 200k-">" line costs 32 frames, not 200k (audit #13)
  BQ_MAX: 32,
  // #533: a thematic break (CommonMark 4.1): 0-3 spaces, then 3+ of ONE of - * _, spaces/tabs between and after.
  // 4+ spaces or a tab in front is indented code; "- - -" / "* * *" are breaks, not list items.
  HR_RE: /^ {0,3}([-*_])(?:[ \t]*\1){2,}[ \t]*$/,
  // a setext underline (CommonMark 4.3): 0-3 spaces, a run of = or -, trailing spaces/tabs
  SX_RE: /^ {0,3}(=+|-+)[ \t]*$/,
  // #424: an ATX heading's text after "# ". A CLOSING sequence (CommonMark: spaces/tabs, then #s, then only
  // spaces/tabs to the end) is hideable markup, as in stock 1.13.7 live preview: "# trailing hashes ##" shows
  // "trailing hashes " with the "##" hidden off the caret line (harness 927-mdformat MF-06). The spaces before
  // it stay heading text (stock keeps them in the header span); a text of only #s ("# ##") is an empty heading.
  heading(g, box, s) {
    const c = /(^|[ \t])(#+[ \t]*)$/.exec(s);
    if (!c) { Ed.inline(g, box, s); return; }
    const at = c.index + c[1].length;
    Ed.inline(g, box, s.slice(0, at));
    const mc = Ed.mk(c[2]);
    box.appendChild(mc);
    Ed.tok([mc], [mc], "h");
  },
  block(g, row, s, d = 0) {
    // #533: what one line cannot tell (Ed.lpCx): "lit" = literal text (a fenced code body line, a frontmatter
    // line), "sxN" = a setext heading's text line, "sxuN" = its underline, shown as text (stock 1.13.7 classes)
    const cx = d === 0 ? Ed._cx : null;
    if (cx === "lit") { if (s) row.appendChild(Ed.t(s)); return; }
    if (cx && cx.startsWith("sxu")) { const n = cx[cx.length - 1]; row.classList.add("HyperMD-header-line", "HyperMD-header-line-" + n); if (s) row.appendChild(Ed.t(s)); return; }
    const ind = s.match(/^[ \t]*/)[0], t = s.slice(ind.length);
    // a setext text line ("sxN") takes the ATX heading path below at level N (one writer of the line classes, #319)
    const h = cx ? [cx, "#".repeat(+cx[cx.length - 1])] : /^(#{1,6}) /.exec(t);
    if (h && (cx || !ind)) {
      // #319: a top-level heading LINE carries stock 1.13.7's line classes (DOM: "cm-line HyperMD-header
      // HyperMD-header-N"), so theme rules keyed on them (Minimal .cm-s-obsidian .cm-line.HyperMD-header) reach it.
      // d > 0 (a heading inside a quote): `row` is the quote box, not the line -> no line class.
      if (d === 0) row.classList.add("HyperMD-header", "HyperMD-header-" + h[1].length);
      const box = Ed.el("span", "h h" + h[1].length);
      if (cx) { Ed.inline(g, box, s); row.appendChild(box); return; }   // #533 setext text: no "#" marker
      const m0 = Ed.mk(h[1]), m1 = Ed.mk(" ");
      box.appendChild(m0);
      box.appendChild(m1);
      Ed.tok([m0, m1], [m0, m1], "h");            // "## " is ONE token (R17.6)
      Ed.heading(g, box, t.slice(h[1].length + 1));
      row.appendChild(box);
      return;
    }
    if (Ed.HR_RE.test(s)) {                                     // hr (#533: CommonMark 4.1, see Ed.HR_RE)
      if (d === 0) row.classList.add("HyperMD-hr");             // style.css draws the rule off the caret token
      const box = Ed.el("span", "hr"), m = Ed.mk(s);
      box.appendChild(m); Ed.tok([m], [m], "hr"); row.appendChild(box); return;
    }
    if (t.startsWith(">")) {                                    // blockquote
      const box = Ed.el("span", "bq");
      if (ind) box.appendChild(Ed.t(ind));
      const m0 = Ed.mk(">"); box.appendChild(m0);
      const qm = [m0];
      let rest = t.slice(1);
      if (rest.startsWith(" ")) { const m1 = Ed.mk(" "); box.appendChild(m1); qm.push(m1); rest = rest.slice(1); }
      Ed.tok(qm, qm, "bq");
      if (d + 1 < Ed.BQ_MAX) Ed.block(g, box, rest, d + 1);     // "> - a": list inside the quote
      else Ed.inline(g, box, rest);                             // past the cap: the rest is text
      row.appendChild(box);
      return;
    }
    if (t.startsWith("|")) {                                    // table row (block render is on demand)
      const box = Ed.el("span", "tbl"); box.appendChild(Ed.t(s)); row.appendChild(box); return;
    }
    if (/^(```|~~~)/.test(t)) {                                 // fence delimiter line
      const box = Ed.el("span", "fence"), m = Ed.mk(s);
      box.appendChild(m); Ed.tok([m], [m], "fence"); row.appendChild(box); return;
    }
    const lm = /^([-*+]|\d+\.) /.exec(t);
    if (lm) {
      const rest = t.slice(lm[0].length);
      // #272: the item is TWO boxes, span.lpre (indent + marker [+ checkbox + "[ ] "]) and
      // span.lbody (the text). style.css lays a row holding both side by side (flex), so a
      // wrapped continuation line starts under the item TEXT (hanging indent), as stock does;
      // without the split every wrapped line restarted at the row's left edge. Wrapping
      // changes no textContent (token ranges, caret mapping and the census are per character).
      const pre = Ed.el("span", "lpre");
      if (ind) pre.appendChild(Ed.t(ind));
      // the marker glyphs and their trailing space are SEPARATE hidden spans:
      // R15.10 gives .lim a fixed marker advance as a box (bullet drawn
      // inside it), and the space must not sit in that box or a wide "10."
      // would push the text right by its width. textContent is unchanged.
      const li0 = Ed.mk(lm[1], "lim"), li1 = Ed.mk(" ", "lisp");
      pre.appendChild(li0);
      pre.appendChild(li1);
      row.appendChild(pre);
      // the body box; a body that renders no text (an embed-only item) stays unwrapped: a
      // text-less span would become a CM6 widget leaf (lpParse), so that row keeps today's flow
      const body = s => {
        const b = Ed.el("span", "lbody");
        Ed.inline(g, b, s);
        if (b.textContent.length) row.appendChild(b);
        else while (b.firstChild) row.appendChild(b.firstChild);
      };
      row.classList.add("li");
      if (/\d/.test(lm[1])) row.classList.add("ord");
      // deep-tasks: any one status character is a task (Obsidian Tasks "[/]" "[-]" ...); only a BULLET
      // "[x]"/"[X]" line is struck as done (tkx), as the reading view does (rvtask Q5)
      // FZ-E18.7: inside a quote (d > 0) "- [ ] " is a plain list item, as in stock Live Preview: no
      // checkbox, so no click can toggle (stock writes nothing there)
      const task = d === 0 ? /^\[([^\]\n])\] /.exec(rest) : null;
      if (task) {
        row.classList.add("tk");
        if (/[xX]/.test(task[1]) && !/\d/.test(lm[1])) row.classList.add("tkx");
        const cb = Ed.el("input", "tbox");
        cb.type = "checkbox"; cb.checked = task[1] !== " ";
        cb.contentEditable = "false";
        Ed.taskBox(cb);
        pre.appendChild(cb);
        const tm = Ed.mk("[" + task[1] + "] ", "task");
        pre.appendChild(tm);
        // R17.6 lists "- [ ] " as ONE token: the bullet marker and the
        // checkbox are the same widget, so they reveal together.
        Ed.tok([li0, li1, cb, tm], [li0, li1, tm], "task");
        // #45: the done strike is drawn on the TEXT (span.tkt), not the row: a row-level
        // text-decoration also struck the literal indent of a nested item, a dash left of
        // the box. Empty text gets no span (a text-less element would become a widget leaf).
        // gh #75: a BLANK task (no body) instead gets exactly such a leaf on purpose, span.tcar:
        // a zero-width inline-block caret anchor after the checkbox (lpParse -> widget at
        // ln.from + t.e, side 1). Without it the caret at the marker end (#46 keeps the box
        // there) only maps into the hidden "[ ] " marker, which has no box, and WebKit paints
        // it at the row start, LEFT of the checkbox.
        const tb = rest.slice(4);
        if (tb) {
          // #272: the strike span IS the body box (one element, not two marks over the
          // same range, whose nesting CM6 would be free to pick); text-less: plain tkt
          const tt = Ed.el("span", "tkt");
          // fixvars (themevars N2): stock 1.13.7 strikes the done task's LINE and the text sits in
          // an inner span whose own computed text-decoration-line is none (the strike is propagated
          // paint, issue-45 STOCK.md). Same here: tkt keeps the strike, the text gets span.tkb.
          // tkb is added after tkt, so CM6 nests the equal-range mark INSIDE tkt (addActive order).
          if (row.classList.contains("tkx")) { const tw = Ed.el("span", "tkb"); Ed.inline(g, tw, tb); if (tw.textContent.length) tt.appendChild(tw); }
          else Ed.inline(g, tt, tb);
          if (tt.textContent.length) tt.classList.add("lbody");
          row.appendChild(tt);
        }
        else row.appendChild(Ed.el("span", "tcar"));
      } else {
        Ed.tok([li0, li1], [li0, li1], "li");
        // #424: "- # text" is a heading INSIDE the item, as in stock 1.13.7 (live preview: the "# " is hidden
        // markup and the text is heading-sized, cm-header-N in a HyperMD-list-line; reading view ul>li>h1;
        // harness 927-mdformat MF-08). The row stays a list row: no HyperMD-header line class.
        const lh = /^(#{1,6}) /.exec(rest);
        if (lh) {
          const b = Ed.el("span", "lbody"), hb = Ed.el("span", "h h" + lh[1].length);
          const h0 = Ed.mk(lh[1]), h1 = Ed.mk(" ");
          hb.appendChild(h0); hb.appendChild(h1);
          Ed.tok([h0, h1], [h0, h1], "h");
          Ed.heading(g, hb, rest.slice(lh[0].length));
          b.appendChild(hb); row.appendChild(b);
        } else if (rest) body(rest);
        // gh #571: a BLANK item gets the #75 caret anchor too: with its marker kept (Ed.tokAt) the
        // caret at the marker end otherwise lives in the marker's text, and the first typed character
        // landed INSIDE the marker ("-z " instead of "- z")
        else row.appendChild(Ed.el("span", "tcar"));
      }
      return;
    }
    if (ind) row.appendChild(Ed.t(ind));
    Ed.inline(g, row, t);
  },

  // R17.7: "[text](dest)" at the START of s, CommonMark-compatible. Returns
  // [whole, text, dest] (exec-shaped) or null. The destination is SCANNED, not
  // regexed: CommonMark allows BALANCED parens in a link destination
  // (…/wiki/Foo_(bar)), so a ')' closes the destination only at depth 0. The old
  // /^\[([^\[\]]*)\]\(([^)\s]*)\)/ truncated such a URL at the first ')' and left
  // the rest as stray text — reading mode (pulldown-cmark) never did.
  // A backslash escapes the next character: it never counts as a paren and is
  // kept in the slice, so a row's textContent stays === its source line.
  // Unchanged from the regex: whitespace anywhere in the destination means "not
  // a link" (fall through to plain text), and an empty destination is a link.
  linkAt(s) {
    const m = /^\[([^\[\]]*)\]\(/.exec(s);
    if (!m) return null;
    let d = 0;
    for (let i = m[0].length; i < s.length; i++) {
      const c = s[i];
      if (c === "\\") { if (/\s/.test(s[i + 1] || " ")) return null; i++; continue; }
      if (/\s/.test(c)) return null;
      if (c === "(") d++;
      else if (c === ")") { if (d === 0) return [s.slice(0, i + 1), m[1], s.slice(m[0].length, i)]; d--; }
    }
    return null;                                                 // unterminated
  },

  // R17.7: bare http(s) URL at the START of s, with the same paren rule (GFM
  // autolink): a ')' that closes no '(' inside the URL belongs to the enclosing
  // prose — "(see https://x.example/a)" must not swallow the closing paren —
  // while "https://en.wikipedia.org/wiki/Foo_(bar)" keeps its own.
  urlAt(s) {
    const m = /^https?:\/\/\S+/.exec(s);
    if (!m) return null;
    let d = 0;
    for (let i = 0; i < m[0].length; i++) {
      const c = m[0][i];
      if (c === "(") d++;
      else if (c === ")") { if (d === 0) return [m[0].slice(0, i)]; d--; }
    }
    return m;
  },

  // inline markers, longest-opener-wins, unmatched markers fall through as text
  // a line past INLINE_MAX chars is decorated up to the cap and the rest is
  // plain text: one 575k-char line of 25k [[links]] built 25k anchors at open
  // (audit #10/#12), the same bound BQ_MAX puts on quote depth (#13)
  INLINE_MAX: 20000,
  inline(g, box, s) {
    if (s.length > Ed.INLINE_MAX) {
      Ed.inline(g, box, s.slice(0, Ed.INLINE_MAX));
      box.appendChild(Ed.t(s.slice(Ed.INLINE_MAX)));
      return;
    }
    let plain = "";
    const flush = () => { if (plain) { box.appendChild(Ed.t(plain)); plain = ""; } };
    // tagSpans is sorted and disjoint and i only moves forward, so one cursor
    // replaces a per-char tags.find (O(chars x tags): a 50k-tag line froze
    // live preview — audit #11). Spans skipped by another construct are passed.
    const tags = Ed.tagSpans(s);
    let ti = 0;
    let i = 0;
    while (i < s.length) {
      const rest = s.slice(i);
      while (ti < tags.length && tags[ti][0] < i) ti++;
      const tg = ti < tags.length && tags[ti][0] === i ? tags[ti] : null;
      // #424: a backslash escape (CommonMark: "\" + ASCII punctuation). Stock 1.13.7 live preview hides the
      // backslash off the caret and shows the character literally ("\# escaped hash" -> "# escaped hash",
      // harness 927-mdformat MF-07); the escaped character starts no construct (no tag, no emphasis).
      if (rest[0] === "\\" && /^[!-\/:-@\[-`{-~]$/.test(rest[1] || "")) {
        flush();
        const me = Ed.mk("\\", "esc");
        box.appendChild(me); Ed.tok([me], [me], "esc");
        plain += rest[1]; i += 2; continue;
      }
      if (tg) {                                                  // #tag pill
        flush();
        const a = Ed.el("a", "tag");
        a.href = "#"; a.dataset.tag = s.slice(tg[0] + 1, tg[1]);
        // stock live preview splits a tag into .cm-hashtag-begin ('#') + .cm-hashtag-end (name):
        // themes style those classes (Solarized squares them), so the pill box lives on them
        const hb = Ed.el("span", "cm-hashtag cm-hashtag-begin"), he = Ed.el("span", "cm-hashtag cm-hashtag-end");
        hb.appendChild(Ed.t(s.slice(tg[0], tg[0] + 1))); a.appendChild(hb);
        if (tg[1] > tg[0] + 1) { he.appendChild(Ed.t(s.slice(tg[0] + 1, tg[1]))); a.appendChild(he); }
        a.addEventListener("mousedown", e => {
          e.preventDefault(); e.stopPropagation();
          if (typeof tagSearch === "function") tagSearch(a.dataset.tag);
        });
        box.appendChild(a); i = tg[1]; continue;
      }
      if (rest[0] === "`") {                                     // code span
        const j = s.indexOf("`", i + 1);
        if (j > i) {
          flush();
          const c = Ed.el("code", "code");
          const m0 = Ed.mk("`"), m1 = Ed.mk("`");
          c.appendChild(m0);
          c.appendChild(Ed.t(s.slice(i + 1, j)));
          c.appendChild(m1);
          box.appendChild(c); Ed.tok([c], [m0, m1], "code"); i = j + 1; continue;
        }
      }
      const wl = /^(!?)\[\[([^\]]*)\]\]/.exec(rest);             // [[wikilink]] / ![[embed]]
      if (wl) {
        flush();
        const raw = wl[2], bar = raw.indexOf("|");
        const target = bar >= 0 ? raw.slice(0, bar) : raw;
        const label = bar >= 0 ? raw.slice(bar + 1) : raw;
        const hash = target.indexOf("#");
        // R29.1 `![[pic.png]]`: an IMAGE embed, not a link. Mirrors linkify()'s
        // guard exactly — bang present, NO anchor, and the target must have an
        // image extension, so a NOTE embed `![[Second Note]]` (requirements.md
        // :410) and `![[pic.png#x]]` both fall through to the link branch below.
        if (wl[1] === "!" && hash < 0 && Ed.isImg(target)) {
          const em = [], emk = [];
          const eadd = (el, isMk) => { em.push(el); if (isMk) emk.push(el); box.appendChild(el); };
          eadd(Ed.mk("![["), true);
          eadd(Ed.mk(raw, "img"), true);                          // the whole inner text, folded
          eadd(Ed.mk("]]"), true);
          // CodeAnt #262: image_html decides remote by url_scheme FIRST, so ![[https://h/x.svg]] is the
          // remote banner in reading view; pass the same flag, or live preview looked it up locally
          eadd(Ed.imgEl(target, bar >= 0 ? label : target, /^https?:/i.test(target)), false);  // alias is the alt (image_html)
          Ed.tok(em, emk, "img");
          i += wl[0].length; continue;
        }
        // pdfembed `![[f.pdf#page=3|a]]`: mirrors linkify()'s pdf branch — bang
        // present, pdf extension on the NOTE part; the anchor is page/height.
        if (wl[1] === "!" && Ed.isPdf(hash >= 0 ? target.slice(0, hash) : target)) {
          const em = [], emk = [];
          const eadd = (el, isMk) => { em.push(el); if (isMk) emk.push(el); box.appendChild(el); };
          eadd(Ed.mk("![["), true);
          eadd(Ed.mk(raw, "img"), true);
          eadd(Ed.mk("]]"), true);
          const note = hash >= 0 ? target.slice(0, hash) : target;
          eadd(Ed.pdfEl(note, hash >= 0 ? target.slice(hash) : "", bar >= 0 ? label : note), false);
          Ed.tok(em, emk, "img");
          i += wl[0].length; continue;
        }
        // #116 `![[Recording 20261115.webm]]`: an AUDIO embed -> an <audio> player (Ed.audioEl). Bang present,
        // no anchor, an audio extension (Ed.AUDIO_EXTS); the reading view's linkify takes the same branch (main.rs)
        if (wl[1] === "!" && hash < 0 && Ed.isAudio(target)) {
          const em = [], emk = [];
          const eadd = (el, isMk) => { em.push(el); if (isMk) emk.push(el); box.appendChild(el); };
          eadd(Ed.mk("![["), true);
          eadd(Ed.mk(raw, "img"), true);
          eadd(Ed.mk("]]"), true);
          eadd(Ed.audioEl(target, bar >= 0 ? label : target), false);
          Ed.tok(em, emk, "img");
          i += wl[0].length; continue;
        }
        // goal bases-p5 BASES-UI-34 `![[x.base]]` / `![[x.base#View]]`: a live base (bases.js embeds), mounted by the
        // Leaf widget (a clone would lose it); Bases off -> the link branch below, as before
        if (wl[1] === "!" && /\.base$/i.test(hash >= 0 ? target.slice(0, hash) : target) && Ed.basesEmbOn()) {
          const em = [], emk = [];
          const eadd = (el, isMk) => { em.push(el); if (isMk) emk.push(el); box.appendChild(el); };
          eadd(Ed.mk("![["), true);
          eadd(Ed.mk(raw, "img"), true);
          eadd(Ed.mk("]]"), true);
          const bs = Ed.el("span", "bases-embed-slot");
          bs.dataset.basesEmbed = hash >= 0 ? target.slice(0, hash) : target;
          if (hash >= 0) bs.dataset.view = target.slice(hash + 1);
          eadd(bs, false);
          Ed.tok(em, emk, "img");
          i += wl[0].length; continue;
        }
        // cvf-links CVR-A-095 `![[Board.canvas]]`: a canvas preview (shapes only, no text node), painted and
        // wired by main.js cvEmbedPaint; Canvas off / no painter -> the link branch below, as before
        if (wl[1] === "!" && hash < 0 && /\.canvas$/i.test(target) && typeof cvEmbedPaint === "function" &&
            typeof CANVAS !== "undefined" && CANVAS && CANVAS.isRegistered()) {
          const em = [], emk = [];
          const eadd = (el, isMk) => { em.push(el); if (isMk) emk.push(el); box.appendChild(el); };
          eadd(Ed.mk("![["), true);
          eadd(Ed.mk(raw, "img"), true);
          eadd(Ed.mk("]]"), true);
          const cs = Ed.el("span", "cv-embed");
          cs.dataset.canvas = target;
          eadd(cs, false);
          Ed.tok(em, emk, "img");
          cvEmbedPaint(cs, null);
          i += wl[0].length; continue;
        }
        const parts = [], mks = [];
        const add = (el, isMk) => { parts.push(el); if (isMk) mks.push(el); box.appendChild(el); };
        add(Ed.mk(wl[1] + "[["), true);
        if (bar >= 0) add(Ed.mk(target + "|", "wl"), true);
        const a = Ed.el("a", "wiki wl cm-hmd-internal-link");   // #339: stock LP link class (AnuPpuccin scopes --link-decoration: none to it)
        a.href = "#";
        const note = hash >= 0 ? target.slice(0, hash) : target;
        if (note) a.dataset.note = note;
        if (hash >= 0) a.dataset.anchor = target.slice(hash + 1);
        if (!Ed.resolves(note)) a.classList.add("wiki-unresolved");
        a.appendChild(Ed.t(label));
        a.addEventListener("mousedown", e => Ed.linkClick(e, a));
        add(a, false);
        add(Ed.mk("]]"), true);
        Ed.tok(parts, mks, wl[1] ? "embed" : "wl");
        i += wl[0].length; continue;
      }
      // R29.2 `![alt](pic.png)` — the markdown image form. Same destination
      // scanner as a link (balanced parens, whitespace = not a link), so
      // `![](my pic.png)` stays literal text exactly as pulldown-cmark leaves
      // it (R29.3). Scheme split mirrors the two Tag::Image arms in main.rs:
      // no scheme -> our vault image; http(s) -> R29.4's banner and NO <img>
      // at all (R29.10 — the renderer refuses to mint a remote src, the CSP is
      // only the backstop); any other scheme -> text, the fall-through below.
      if (rest[0] === "!") {
        const im = Ed.linkAt(rest.slice(1));
        const rem = im && /^https?:\/\//i.test(im[2]);   // R29.10: scheme, not spelling (url_scheme lowercases)
        if (im && (rem || !/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(im[2]))) {
          flush();
          const parts = [], mks = [];
          const add = (el, isMk) => { parts.push(el); if (isMk) mks.push(el); box.appendChild(el); };
          add(Ed.mk("![", "img"), true);
          if (im[1]) add(Ed.mk(im[1], "img"), true);
          add(Ed.mk("](" + im[2] + ")", "img"), true);
          const ph = im[2].indexOf("#"), pp = ph >= 0 ? im[2].slice(0, ph) : im[2];
          add(!rem && Ed.isPdf(pp) ? Ed.pdfEl(pp, ph >= 0 ? im[2].slice(ph) : "", im[1])   // image_html's pdf split
                                   : !rem && ph < 0 && Ed.isAudio(pp) ? Ed.audioEl(pp, im[1])   // #116 image_html's audio split
                                   : Ed.imgEl(im[2], im[1], rem), false);
          Ed.tok(parts, mks, "img");
          i += 1 + im[0].length; continue;
        }
      }
      const lt = Ed.linkAt(rest);                                // [text](url)
      if (lt) {
        flush();
        const parts = [], mks = [];
        const add = (el, isMk) => { parts.push(el); if (isMk) mks.push(el); box.appendChild(el); };
        add(Ed.mk("["), true);
        const ext = /^https?:\/\//.test(lt[2]);
        const a = Ed.el("a", ext ? "ext lt" : "lt");
        a.href = ext ? lt[2] : "#";       // S1: the capture-phase gate hands http(s) to open_external
        a.dataset.url = lt[2];
        a.appendChild(Ed.t(lt[1]));
        a.addEventListener("mousedown", e => Ed.extClick(e, a));
        add(a, false);
        add(Ed.mk("](", "url"), true);
        add(Ed.mk(lt[2], "url"), true);
        add(Ed.mk(")", "url"), true);
        Ed.tok(parts, mks, "lt");
        i += lt[0].length; continue;
      }
      const url = Ed.urlAt(rest);                                // bare url
      if (url) {
        flush();
        const a = Ed.el("a", "ext url");
        a.href = url[0]; a.dataset.url = url[0];
        a.appendChild(Ed.t(url[0]));
        a.addEventListener("mousedown", e => Ed.extClick(e, a));
        box.appendChild(a); i += url[0].length; continue;
      }
      let done = false;
      for (const [open, cls, tag] of [["***", "bi", "strong"], ["**", "b", "strong"],
                                      ["~~", "s", "span"], ["==", "hl", "span"],
                                      ["*", "i", "em"], ["_", "i", "em"]]) {
        if (!rest.startsWith(open)) continue;
        if (open === "_" && i > 0 && !/\s/.test(s[i - 1])) break;  // intraword _ is plain
        const a0 = i + open.length;
        if (!/\S/.test(s[a0] || "")) break;
        const j = s.indexOf(open, a0);
        if (j > a0 && /\S/.test(s[j - 1])) {
          flush();
          // #424: stock 1.13.7 gives a bold's own `**` marks the bold weight (cm-formatting-strong.cm-strong,
          // computed 600 when revealed: caret inside it in live preview, always in source mode; harness 927 MF-11)
          const mx = cls === "b" || cls === "bi" ? "mkb" : undefined;
          const m0 = Ed.mk(open, mx);
          box.appendChild(m0);
          const e = Ed.el(tag, cls);
          if (cls === "hl") e.classList.add("cm-highlight");   // #335: stock LP highlight is span.cm-highlight, so theme rules for it (Solarized .cm-s-obsidian span.cm-highlight, Gruvbox .cm-highlight) reach it
          Ed.inline(g, e, s.slice(a0, j));
          box.appendChild(e);
          const m1 = Ed.mk(open, mx);
          box.appendChild(m1);
          Ed.tok([m0, e, m1], [m0, m1], cls);
          i = j + open.length; done = true;
        }
        break;                                                   // longest opener decides
      }
      if (done) continue;
      plain += s[i]; i++;
    }
    flush();
  },

  // index.rs tag rules: whitespace-preceded '#', at least one non-digit
  tagSpans(s) {
    const out = [];
    let prevWs = true;
    for (let i = 0; i < s.length; i++) {
      const c = s[i];
      if (c === "#" && prevWs) {
        let j = i + 1;
        while (j < s.length && /[\w\/-]/.test(s[j])) j++;
        const body = s.slice(i + 1, j);
        if (body && /\D/.test(body)) { out.push([i, j]); i = j - 1; prevWs = false; continue; }
      }
      prevWs = /\s/.test(c);
    }
    return out;
  },
  resolves(n) {
    if (!n) return true;
    if (typeof notesCache === "undefined" || !notesCache.length) return true;
    return Ed.resSet().has(n);
  },
  /* perfhunt P8: resolves() used to scan every vault note per rendered
     wikilink (4 string tests x 50k names; an unresolved link always paid the
     full scan), so a note open on a big vault cost ms per link. The answer is
     a set lookup: n passes the old test iff n is some x, or x's tail after one
     of its '/', or the same of x minus a trailing ".md". Built once per
     notesCache array — refreshTree() is its only writer and always assigns a
     NEW array, so identity is the invalidation. */
  resSet() {
    if (Ed._resFor === notesCache) return Ed._res;
    const s = new Set();
    const tails = y => {
      s.add(y);
      for (let p = y.indexOf("/"); p >= 0; p = y.indexOf("/", p + 1)) s.add(y.slice(p + 1));
    };
    for (const x of notesCache) {
      tails(x);
      if (x.endsWith(".md")) tails(x.slice(0, -3));
    }
    Ed._res = s; Ed._resFor = notesCache;
    return s;
  },

  /* ---------- R29 IMAGE EMBEDS (live preview half) ----------
     R29.7: reading view (Rust/pulldown-cmark) and live preview are separate
     engines, so every decision below mirrors ONE named function in
     src-tauri/src/main.rs and nothing else:
       Ed.isImg     <- is_img_target        (index::IMG_EXTS, 6 extensions)
       Ed.pctDec    <- pct_decode           (strict: %XX or nothing)
       Ed.pctEnc    <- pct_encode           (unreserved + '/' survive)
       Ed.imgRel    <- index::resolve       (exact, else basename suffix)
       Ed.imgEl     <- image_html           (src from the INDEX, never the target)
     The src is built from the path the IMAGE LIST holds, never from the
     target in the note: the list only ever contains real, non-hidden,
     non-symlinked vault members, so a traversal target resolves to nothing
     and gets no URL at all (the byte server re-checks containment anyway).
     An unresolved target is R29.4's banner in both engines. */
  IMG_EXTS: ["png", "jpg", "jpeg", "gif", "webp", "svg"],
  IMG_SCHEME: "opensidian-img",
  isImg(t) {                                   // is this target an IMAGE embed, not a note embed?
    const i = t.lastIndexOf(".");
    return i >= 0 && Ed.IMG_EXTS.includes(t.slice(i + 1).toLowerCase());
  },
  pctDec(s) { try { return decodeURIComponent(s); } catch (_) { return null; } },
  pctEnc(s) {
    let out = "";
    for (const b of new TextEncoder().encode(s)) {
      const c = String.fromCharCode(b);
      out += /[A-Za-z0-9\-._~\/]/.test(c) ? c : "%" + b.toString(16).toUpperCase().padStart(2, "0");
    }
    return out;
  },
  imgRel(target) {                             // vault-relative path from the image list, or null
    const dec = Ed.pctDec(target) ?? target;   // image_html's unwrap_or_else(target)
    if (!dec || typeof imgsCache === "undefined") return null;
    return Ed.imgIdx().get(dec) ?? null;
  },
  // audit #10: imgRel used to scan the whole image list per embed (images x
  // embeds). Same answer, one Map: every path is keyed by itself and by each
  // suffix that starts after a '/', the value being the FIRST path in list order
  // that has that key — exactly what find(x => x === dec || x.endsWith("/" + dec))
  // returned. Rebuilt only when refreshTree swaps in a new list (identity check).
  _imgIdxOf: null, _imgIdx: null,
  _res: null, _resFor: null,     // perfhunt P8: resSet() cache, keyed by the notesCache array
  imgIdx() {
    if (Ed._imgIdxOf !== imgsCache) {
      const m = new Map();
      for (const x of imgsCache) {
        if (!m.has(x)) m.set(x, x);
        for (let j = x.indexOf("/"); j >= 0; j = x.indexOf("/", j + 1)) {
          const k = x.slice(j + 1);
          if (k && !m.has(k)) m.set(k, x);
        }
      }
      Ed._imgIdx = m; Ed._imgIdxOf = imgsCache;
    }
    return Ed._imgIdx;
  },
  imgSrc(target) {
    const rel = Ed.imgRel(target);
    return rel === null ? null : (typeof window.__osCustomSchemeUrl === "function"
      ? window.__osCustomSchemeUrl(Ed.IMG_SCHEME, Ed.pctEnc(rel))
      : Ed.IMG_SCHEME + "://localhost/" + Ed.pctEnc(rel));
  },
  // the ONE widget both syntaxes paint. Carries no TEXT node in either branch:
  // the row's textContent must stay === its source line (the token map walks
  // text nodes), so the R29.4 banner wording is painted by CSS from data-miss.
  // R29.10: `remote` (http(s)) never becomes an <img> — it takes the SAME
  // banner a missing local target takes, labelled with the constant
  // "remote image" (main.rs REMOTE_IMG_LABEL), never the URL. The renderer
  // refusing to mint the src is layer 1; the CSP's img-src is the backstop.
  // #144 toggle 1 (Load external resources) mirrors main.rs image_html / remote_html:
  // an https target mints its element ONLY while this page's CSP carries https:
  // (security_get pageRemote, ui/security.js); otherwise the banner, and data-why
  // names the setting that is the cause (CSS paints it after the R29.4 sentence).
  remoteOn() {
    const s = window.__osSecurity && window.__osSecurity.get();
    return !!(s && s.pageRemote === true);
  },
  // #144 toggle 4 (Render media) mirrors main.rs media_off_html: while THIS page's CSP lacks
  // opensidian-img: / blob: (security_get pageMedia === false, ui/security.js) a resolved vault
  // image / PDF / audio embed is ONE placeholder — no src, no data-pdf, no media_read. No text
  // node (the LP row's textContent stays its source line): CSS paints data-name + data-why.
  mediaOn() {
    const s = window.__osSecurity && window.__osSecurity.get();
    return !(s && s.pageMedia === false);
  },
  mediaWhy: () => I18N.t("media-why"),
  mediaOffEl(rel) {
    const s = Ed.el("span", "imgmiss secmedia");
    s.dataset.name = String(rel).split("/").pop();
    s.dataset.sec = "vaultMedia";
    s.dataset.why = Ed.mediaWhy();
    s.contentEditable = "false";
    return s;
  },
  remoteEl(url, alt) {
    const ext = (url.split(/[?#]/)[0].match(/\.([^./]+)$/) || ["", ""])[1].toLowerCase();
    const kind = ["mp4", "m4v", "mov", "ogv"].includes(ext) ? "video" : Ed.isAudio("x." + ext) ? "audio" : "img";
    const e = Ed.el(kind, kind === "img" ? "rimg" : "rmedia");
    if (kind === "img") {
      e.setAttribute("loading", "lazy");        // before src, as for vault images (audit #10)
      e.setAttribute("referrerpolicy", "no-referrer");
      e.setAttribute("alt", alt || "");
      e.draggable = false;
    } else {
      e.setAttribute("controls", ""); e.setAttribute("preload", "none");
      e.setAttribute("title", alt || "");
    }
    e.setAttribute("src", url);
    e.contentEditable = "false";
    return e;
  },
  imgEl(target, alt, remote) {
    if (remote) {
      const on = Ed.remoteOn();
      if (on && /^https:\/\//i.test(target)) return Ed.remoteEl(target, alt);
      const s = Ed.el("span", "imgmiss");
      s.dataset.miss = I18N.t("media-remote-image");
      s.dataset.sec = "remoteMedia";
      s.dataset.why = on ? I18N.t("media-why-https")
                         : I18N.t("media-why-extoff");
      s.contentEditable = "false";
      return s;
    }
    if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(target)) {   // image_html: any other url_scheme -> "remote image" could not be found
      const s = Ed.el("span", "imgmiss");
      s.dataset.miss = I18N.t("media-remote-image");
      s.contentEditable = "false";
      return s;
    }
    const src = Ed.imgSrc(target);
    if (src === null) {
      const s = Ed.el("span", "imgmiss");
      s.dataset.miss = target;  // CSS: “<label>” could not be found.
      s.contentEditable = "false";
      return s;
    }
    if (!Ed.mediaOn()) return Ed.mediaOffEl(Ed.imgRel(target));   // #144 toggle 4 off
    const im = Ed.el("img", "vimg");
    // audit #10: fetch on approach, not at render. Every opensidian-img request is
    // answered on the UI process's main loop, so 20k eager embeds queued 20k
    // round trips there and starved everything else for seconds after the note
    // had rendered (measured: note_open span 362 ms, title seen 3 s later).
    // ORDER MATTERS: setting src starts the fetch with whatever loading mode the
    // element has AT THAT MOMENT, so lazy must be set first (lazy-after-src left
    // all 20000 loaded at open, [xi:20000/20000/0]).
    im.setAttribute("loading", "lazy");
    im.setAttribute("src", src);               // attribute, not property: the
    im.setAttribute("alt", alt || "");         // agreement assertion compares raw attrs
    im.contentEditable = "false";
    im.draggable = false;
    return im;
  },

  /* ---------- pdfembed: PDF EMBEDS (both engines) ----------
     Mirrors of the Rust side, one function each (R29.7):
       Ed.isPdf    <- is_pdf_target   (extension "pdf", any case)
       Ed.pdfFrag  <- pdf_frag        (#page=N&height=N, strict decimal)
       Ed.pdfEl    <- pdf_html        (path from the INDEX list, never the target)
     The element is the SAME span both engines emit; Ed.pdfFill builds the
     frame inside it and is the ONE frame builder (reading view calls it on the
     rendered html, live preview on the element it just made). The frame holds
     NO text node: an LP row's textContent must stay === its source line, so the
     toolbar counter and the broken note are painted by CSS from attributes.
     Pages are PNGs rasterised by the Rust worker (opensidian-img ?page=&w=),
     requested only when they scroll near the frame's view — never PDF bytes,
     never a PDF viewer, so no PDF action can run here (README security design). */
  isPdf(t) {
    const i = t.lastIndexOf(".");
    return i >= 0 && t.slice(i + 1).toLowerCase() === "pdf";
  },
  pdfFrag(frag) {
    let page = 1, h = null, pg = false;
    for (const kv of frag.replace(/^#+/, "").split("&")) {
      const e = kv.indexOf("=");
      if (e < 0) continue;
      const k = kv.slice(0, e), v = kv.slice(e + 1);
      if (!/^[0-9]{1,6}$/.test(v)) continue;
      const n = parseInt(v, 10);
      if (k === "page" && n >= 1) { page = n; pg = true; }
      else if (k === "height" && n >= 1) h = n;
    }
    return { page, h, pg };
  },
  pdfEl(target, frag, alt) {
    const dec = Ed.pctDec(target) ?? target;
    const rel = Ed.imgRel(target);
    if (rel === null || !Ed.isPdf(rel)) {
      const s = Ed.el("span", "imgmiss pdfmiss");
      s.dataset.miss = dec;
      s.contentEditable = "false";
      return s;
    }
    if (!Ed.mediaOn()) return Ed.mediaOffEl(rel);   // #144 toggle 4 off: no frame, no pdf_info
    const f = Ed.pdfFrag(frag || "");
    const s = Ed.el("span", "internal-embed pdf-embed");
    s.dataset.pdf = Ed.pctEnc(rel);
    s.dataset.page = String(f.page);
    s.dataset.height = f.h === null ? "" : String(f.h);
    s.dataset.alt = alt || "";
    // live preview only (pdfEl is the LP builder; reading view never sets it):
    // stock LP sizes #page=N&height=H at H flat, no toolbar add (recon v-pagehgt:
    // LP 700x300, RV 700x338; #height=H alone is H + 38 in both)
    if (f.pg && f.h !== null) s.dataset.lpflat = "1";
    s.contentEditable = "false";
    s.tabIndex = -1;
    Ed.pdfFill(s);
    return s;
  },
  /* ---------- #116 AUDIO EMBEDS (both engines) ----------
     `![[x.webm]]` / `![](x.mp3)` -> span.internal-embed.media-embed.audio-embed holding ONE <audio controls>.
     The path is resolved against the vault's MEDIA list (main.js mediaCache = canvas_io "media": real,
     non-hidden, non-symlinked vault members, the list the explorer and canvas cards use), never the note's
     target, so a traversal target gets no player at all. The bytes come from media_read (vault-confined,
     MEDIA_TYPES whitelist, no-follow, 256 MiB cap) as a blob: URL — WebKitGTK's player reads no custom
     scheme — loaded once the embed is on screen (or on play) on a TRUSTED page; on a RESTRICTED page only after
     the user presses Play (#139 click-to-play; both pages CSP media-src 'self' blob:, main.rs csp_by_trust).
     No text node (the row's textContent stays its source line): messages are CSS from data-*.
     Reading view: main.rs audio_html emits the same span with data-target; Ed.audioFill resolves it. */
  AUDIO_EXTS: ["mp3", "webm", "wav", "m4a", "ogg", "3gp", "flac"],
  AUDIO_MIME: { mp3: "audio/mpeg", webm: "audio/webm", wav: "audio/wav", m4a: "audio/mp4", ogg: "audio/ogg", "3gp": "audio/3gpp", flac: "audio/flac" },
  AUDIO_MAX: 256 * 1024 * 1024,
  _aud: { live: new Map(), reads: 0, timer: 0, trust: null },
  isAudio(t) {
    const i = t.lastIndexOf(".");
    return i > 0 && Ed.AUDIO_EXTS.includes(t.slice(i + 1).toLowerCase());
  },
  audioRel(target) {                           // vault-relative path from the media list, or null (imgRel's rule)
    const dec = Ed.pctDec(target) ?? target;
    const L = typeof mediaCache !== "undefined" && Array.isArray(mediaCache) ? mediaCache : [];
    if (!dec) return null;
    return L.find(x => x === dec) || L.find(x => x.endsWith("/" + dec)) || null;
  },
  audioEl(target, alt) {
    // #144 toggle 4 off: the placeholder (the note's target name; nothing resolved, no media_read)
    if (!Ed.mediaOn()) return Ed.mediaOffEl(Ed.pctDec(target) ?? target);
    const s = Ed.el("span", "internal-embed media-embed audio-embed");
    s.dataset.target = target;
    s.dataset.alt = alt || "";
    s.contentEditable = "false";
    Ed.audioFill(s);
    return s;
  },
  // the trust of THIS page (its CSP is fixed at load): plugins_state.pageEval, asked once
  audioTrusted() {
    const A = Ed._aud;
    return A.trust || (A.trust = Promise.resolve().then(() => inv("plugins_state")).then(s => !!(s && s.pageEval), () => false));
  },
  async audioBlob(p) {
    const parts = []; let off = 0, size = 0;
    do {
      Ed._aud.reads++;
      const buf = await inv("media_read", { path: p, offset: off });
      size = Number(new DataView(buf, 0, 8).getBigUint64(0));
      if (size > Ed.AUDIO_MAX) throw new Error("too large");
      const c = buf.slice(8);
      if (!c.byteLength && off < size) throw new Error("short read");
      parts.push(c); off += c.byteLength;
    } while (off < size);
    const ext = p.slice(p.lastIndexOf(".") + 1).toLowerCase();
    return new Blob(parts, { type: Ed.AUDIO_MIME[ext] || "" });
  },
  /* #197: the player's spinner and "--:--". WebKit's native controls (public WebKit source,
     Modules/modern-media-controls/media/status-support.js) paint the activity indicator in place of the
     elapsed time, and NaN as the duration, while
       !media.played.length && media.readyState !== HAVE_ENOUGH_DATA && media.networkState === NETWORK_LOADING.
     WebKitGTK's GStreamer player turns its download buffering OFF for every blob: URL
     (MediaPlayerPrivateGStreamer::updateDownloadBufferingFlag, "Blob URI detected"), so a plain blob: player
     never learns its download finished: it rests at HAVE_FUTURE_DATA (3) with networkState LOADING, i.e.
     spinner + "--:--" until the first play, whatever Duration the file carries. A Media Source
     (W3C Media Source Extensions) holding the whole file is different: after endOfStream() every byte is
     buffered, the duration is the buffered end, and the element reaches HAVE_ENOUGH_DATA. So a WebM the engine's
     MSE accepts (the recorder writes audio/webm;codecs=opus) plays from a MediaSource; anything else, or any MSE
     refusal (no MediaSource, type unsupported, addSourceBuffer / appendBuffer / decode error), plays from the
     plain blob: URL exactly as before. Both are blob: URLs (media-src 'self' blob:, csp_by_trust); the bytes are
     the same media_read bytes, read at the same moment (after the press on a restricted page). */
  AUDIO_MSE: { webm: ['audio/webm; codecs="opus"', 'audio/webm; codecs="vorbis"'] },
  /* #809: a recording an earlier version saved can begin at the computer's uptime instead of 0 (src-tauri/src/webmdur.rs), and
     the player would wait at 0:00 for sound that starts minutes later. So: the seconds at which a WebM's first Cluster
     (0x1F43B675) says it begins, by its Timestamp (0xE7) in the file's TimestampScale (0x2AD7B1, else 1 ms); under 1 s is the file's own start. The file is not touched. */
  audioStart(v) {
    const num = p => { let t = 0; for (let k = 0; k < (v[p] & 15); k++) t = t * 256 + v[p + 1 + k]; return t; };
    let ns = 1e6;
    for (let i = 0, n = Math.min(v.length, 65536) - 24; i < n; i++) {
      if (v[i] === 0x2A && v[i + 1] === 0xD7 && v[i + 2] === 0xB1) ns = num(i + 3) || ns;
      if (v[i] !== 0x1F || v[i + 1] !== 0x43 || v[i + 2] !== 0xB6 || v[i + 3] !== 0x75) continue;
      const p = i + 4 + Math.clz32(v[i + 4]) - 23;   // after the Cluster's size
      const t = v[p] === 0xE7 ? num(p + 1) * ns / 1e9 : 0;
      return t < 1 ? 0 : t;
    }
    return 0;
  },
  audioUrl(b, rel, a, s, play) {
    const A = Ed._aud, MS = typeof window !== "undefined" ? window.MediaSource : undefined;
    const ext = rel.slice(rel.lastIndexOf(".") + 1).toLowerCase();
    const t = MS && typeof MS.isTypeSupported === "function" ? (Ed.AUDIO_MSE[ext] || []).find(x => MS.isTypeSupported(x)) : undefined;
    if (!t) return URL.createObjectURL(b);
    let keep = b, ms, u;                         // keep: the fallback's bytes, dropped once the Media Source holds them all
    try { ms = new MS(); u = URL.createObjectURL(ms); } catch (_) { return URL.createObjectURL(b); }
    const back = () => {
      if (!keep || !A.live.has(u) || a.getAttribute("src") !== u) return;
      const p = URL.createObjectURL(keep); keep = null;
      URL.revokeObjectURL(u); A.live.delete(u); A.live.set(p, s);
      a.src = p;
      if (play) { const r = a.play(); if (r && r.catch) r.catch(() => {}); }
      if (typeof updateTitle === "function") updateTitle();
    };
    a.addEventListener("error", back, { once: true });
    ms.addEventListener("sourceopen", () => {
      let sb;
      try { sb = ms.addSourceBuffer(t); } catch (_) { back(); return; }
      sb.addEventListener("error", back, { once: true });
      sb.addEventListener("updateend", () => {
        try { if (ms.readyState === "open") ms.endOfStream(); keep = null; } catch (_) { back(); }
      }, { once: true });
      keep.arrayBuffer().then(buf => { try { sb.timestampOffset = -Ed.audioStart(new Uint8Array(buf)); sb.appendBuffer(buf); } catch (_) { back(); } }, back);
    }, { once: true });
    return u;
  },
  // object URLs of embeds no longer in the document are revoked (a re-render, a closed tab); so are those of an
  // embed that has been OFF SCREEN (a view a mode left stays connected) and paused for AUDIO_IDLE — it reloads when
  // it is on screen again (codeant M2 on #124: no blob, up to 256 MiB, is held by a view nobody sees)
  AUDIO_IDLE: 60000,
  audioSweep() {
    const A = Ed._aud, now = Date.now();
    for (const [u, s] of A.live) {
      const a = s.querySelector("audio");
      if (!s.isConnected) {
        URL.revokeObjectURL(u); A.live.delete(u);
        if (s._io) { s._io.disconnect(); s._io = null; }
      } else if (s._io && !s._vis && s._hid && now - s._hid > Ed.AUDIO_IDLE && (!a || a.paused)) {
        URL.revokeObjectURL(u); A.live.delete(u);
        if (a) { a.removeAttribute("src"); a.load(); }
        s.dataset.st = "";
        if (s._c2p) { s.dataset.c2p = "1"; if (a) a.preload = "none"; }   // #139 restricted: back to click-to-play, never a reload on screen
      }
    }
    if (!A.live.size && A.timer) { clearInterval(A.timer); A.timer = 0; }
  },
  /* #139 (operator 2026-11-16): a RESTRICTED page plays audio too, but CLICK-TO-PLAY. The risk is GStreamer
     demuxing untrusted bytes, so nothing is parsed without a user act: preload="none", no load on visibility
     (the observer only feeds audioSweep's off-screen revoke), and media_read + the blob: URL happen only after
     the user presses the embed's Play button (or the player's own play). The restricted CSP names
     media-src 'self' blob: for this (main.rs csp_by_trust) and nothing else. A TRUSTED page is unchanged:
     preload="metadata", loaded ~150 ms after the embed is on screen (or on play). */
  audioFill(s) {
    if (s._af) return;
    s._af = true;
    const rel = Ed.audioRel(s.dataset.target || "");
    if (rel === null) {                        // unresolved: R29.4's banner, as an image / PDF
      s.className = "imgmiss audiomiss";
      s.dataset.miss = Ed.pctDec(s.dataset.target || "") ?? s.dataset.target;
      return;
    }
    s.dataset.audio = rel;
    let a = s.querySelector("audio");
    if (!a) { a = document.createElement("audio"); s.appendChild(a); }
    a.controls = true; a.preload = "metadata"; // as before #139; no src (so no load) until go(); restricted flips it to none below
    a.setAttribute("aria-label", s.dataset.alt || rel);
    // #140: the census ([aud:] / [audv:]) carries the player's readyState; nothing else republishes the window
    // title when a load lands or fails, a length changes (#809) or the sound ends (the audio view has no editor around it), so these do
    ["loadedmetadata", "durationchange", "play", "pause", "error", "emptied"].forEach(n => a.addEventListener(n, () => { if (typeof updateTitle === "function") updateTitle(); }));
    const go = play => {
      if (s.dataset.st) return;
      s.dataset.st = "loading";
      Ed.audioBlob(rel).then(b => {
        if (!s.isConnected) { s.dataset.st = ""; return; }
        const A = Ed._aud, u = Ed.audioUrl(b, rel, a, s, play);   // #197: a MediaSource for a WebM, else a plain blob: URL
        A.live.set(u, s);
        if (!A.timer) A.timer = setInterval(Ed.audioSweep, 2000);
        if (a.preload !== "metadata") a.preload = "metadata";   // restricted: only now, after the user pressed play
        a.src = u; s.dataset.st = "ready"; delete s.dataset.c2p;
        if (play) { const p = a.play(); if (p && p.catch) p.catch(() => {}); }   // the user pressed play: start it
        if (typeof updateTitle === "function") updateTitle();
      }, e => {
        const why = String(e && e.message || e);
        s.dataset.st = "error"; delete s.dataset.c2p;
        s.dataset.err = /too large/.test(why) ? I18N.t("media-too-large") : I18N.t("media-cannot-play");
        if (typeof updateTitle === "function") updateTitle();
      });
    };
    const observe = load => {
      if (typeof IntersectionObserver !== "function") { if (load) setTimeout(go, 0); return; }
      // kept for the embed's life: _vis/_hid feed audioSweep's off-screen revoke; trusted: back on screen -> go() reloads
      s._io = new IntersectionObserver(en => {
        const e = en[en.length - 1]; s._vis = e.isIntersecting;
        if (e.isIntersecting) { if (load) setTimeout(go, 150); } else s._hid = Date.now();
      });
      s._io.observe(s);
    };
    Ed.audioTrusted().then(ok => {
      if (ok) {
        a.addEventListener("play", () => go(false));
        observe(true);
        return;
      }
      s._c2p = true; s.dataset.c2p = "1"; a.preload = "none";   // click-to-play: nothing parsed before the press
      let b = s.querySelector("button.audio-c2p");
      if (!b) {
        b = document.createElement("button");
        b.type = "button"; b.className = "audio-c2p";
        b.title = I18N.t("media-c2p-title");
        b.setAttribute("aria-label", I18N.t("media-play-name", { name: s.dataset.alt || rel }));
        s.insertBefore(b, a);
      }
      b.addEventListener("mousedown", ev => ev.preventDefault());   // keep the editor's caret where it is
      b.addEventListener("click", ev => { ev.preventDefault(); ev.stopPropagation(); go(true); });
      a.addEventListener("play", () => { if (!s.dataset.st) { a.pause(); go(true); } });
      observe(false);
      if (typeof updateTitle === "function") updateTitle();
    });
  },
  // census [aud:<n>|<path>:<state>:<readyState>:<duration s>@x,y|...] the painted audio embeds (lp + reading view)
  /*#census-fn*/
  audTok() {
    // #139: [audrd:<media_read calls by audio embeds>|play=<embeds playing>|pre=<preload of each painted player>]
    const all = [...document.querySelectorAll("#main span.audio-embed audio")];
    const rd = !all.length && !Ed._aud.reads ? "" : " [audrd:" + Ed._aud.reads + "|play=" + all.filter(a => !a.paused).length + "|pre=" + (all.map(a => a.preload).join(",") || "-") + "]";
    const ss = [...document.querySelectorAll("#main span.audio-embed, #main span.audiomiss")].filter(e => e.getClientRects().length > 0);
    if (!ss.length) return rd;
    const esc = v => String(v).replace(/[[\]|@:\s]/g, "_");
    return " [aud:" + ss.length + "|" + ss.slice(0, 8).map(s => {
      let r = s.getBoundingClientRect();
      const a = s.querySelector("audio");
      const k = s.closest(".preview") ? "rv" : "lp";
      if (!a) return k + ":" + esc(s.dataset.miss || "") + ":miss:0:0@" + Math.round(r.x + r.width / 2) + "," + Math.round(r.y + r.height / 2);
      const d = isFinite(a.duration) ? a.duration.toFixed(2) : a.duration === Infinity ? "inf" : "0";
      // #139 restricted, not yet pressed: state c2p, the point is the Play button's centre
      const b = s.dataset.c2p && !s.dataset.st ? s.querySelector("button.audio-c2p") : null;
      if (b && b.getClientRects().length) r = b.getBoundingClientRect();
      const stt = s.dataset.st || (b ? "c2p" : "idle");
      return k + ":" + esc(s.dataset.audio) + ":" + stt + ":" + a.readyState + ":" + d + "@" + Math.round(r.x + r.width / 2) + "," + Math.round(r.y + r.height / 2);
    }).join("|") + "]" + rd;
  },
  PDF_TOOLBAR: 39, PDF_STOCK_AR: 792 / 612,
  // stock (recon README "Default frame size"): frame = w x aspect(page 1) + 20,
  // #height=N -> N + 38 (LP #page=&height=N -> N, stock quirk). Broken -> 800, like stock.
  pdfSize(s) {
    const w = s.clientWidth;
    if (!w || s.dataset.full) return;     // issue #44: the PDF view's frame fills its pane (CSS .pdf-view)
    const h = s.dataset.height ? +s.dataset.height + (s.dataset.lpflat ? 0 : 38)
      : s.classList.contains("mod-broken") ? 800
      : Math.round(w * (s._pdfAr || Ed.PDF_STOCK_AR) + 20);
    if (s.style.height !== h + "px") s.style.height = h + "px";
  },
  pdfFill(s) {
    if (s._pdfFilled) return;
    s._pdfFilled = true;
    const bar = Ed.el("div", "pdf-toolbar");
    const zo = Ed.el("button", "pdf-zoom-out"), zi = Ed.el("button", "pdf-zoom-in");
    zo.type = zi.type = "button";
    zo.setAttribute("aria-label", I18N.t("cmd-window-zoom-out")); zi.setAttribute("aria-label", I18N.t("cmd-window-zoom-in"));
    const cnt = Ed.el("span", "pdf-counter");
    bar.append(cnt, zo, zi);
    const box = Ed.el("div", "pdf-container");
    s.append(bar, box);
    // an LP row is contenteditable: clicks in the frame must not move the caret
    s.addEventListener("mousedown", e => { if (e.button === 0) e.stopPropagation(); });
    bar.addEventListener("mousedown", e => { e.preventDefault(); e.stopPropagation(); });
    let zoom = 1, pages = [];
    const setZoom = z => {
      zoom = Math.min(4, Math.max(0.25, z));
      s.dataset.zoom = String(zoom);
      for (const im of pages) im.style.width = (zoom * 100) + "%";
    };
    zo.onclick = () => setZoom(zoom / 1.25);
    zi.onclick = () => setZoom(zoom * 1.25);
    const setCounter = (cur, of) => {
      cnt.dataset.counter = I18N.t("pdf-counter", { cur: String(cur), of: String(of) });
      s.dataset.cur = String(cur); s.dataset.of = String(parseInt(of, 10) || 0);
      if (typeof xiAgain === "function") xiAgain();        // census [pf:] re-publishes (one rAF)
    };
    setCounter(of0(), 0);
    function of0() { return +s.dataset.page || 1; }
    // resize in the NEXT frame: setting the height inside the observer callback
    // is a resize the same delivery cannot report (the "ResizeObserver loop" error)
    new ResizeObserver(() => requestAnimationFrame(() => Ed.pdfSize(s))).observe(s);
    Ed.pdfSize(s);
    if (typeof inv !== "function") return;
    inv("pdf_info", { path: s.dataset.pdf }).then(info => {
      if (!info || !info.pages) {
        s.classList.add("mod-broken");
        setCounter(0, 0);
        Ed.pdfSize(s);
        return;
      }
      const sz = info.sizes || [];
      const ar = sz[0] && sz[0][0] > 0 ? sz[0][1] / sz[0][0] : Ed.PDF_STOCK_AR;
      s._pdfAr = Math.min(10, Math.max(0.1, ar));
      Ed.pdfSize(s);
      const n = sz.length || 0;           // pdf.rs caps the list (MAX_LISTED)
      const want = Math.min(of0(), n);
      const io = new IntersectionObserver(es => {
        for (const e of es) {
          if (!e.isIntersecting) continue;
          const im = e.target;
          io.unobserve(im);
          const px = Math.min(2048, Math.ceil(box.clientWidth * zoom * (window.devicePixelRatio || 1) / 64) * 64 || 640);
          im.onload = () => {
            if (+im.dataset.n !== want) return;
            s.classList.add("is-loaded");
            if (typeof xiAgain === "function") xiAgain();
          };
          im.setAttribute("src", (typeof window.__osCustomSchemeUrl === "function"
            ? window.__osCustomSchemeUrl(Ed.IMG_SCHEME, s.dataset.pdf + "?page=" + im.dataset.n + "&w=" + px)
            : Ed.IMG_SCHEME + "://localhost/" + s.dataset.pdf + "?page=" + im.dataset.n + "&w=" + px));
        }
      }, { root: box, rootMargin: "100% 0px" });
      for (let i = 0; i < n; i++) {
        const im = Ed.el("img", "pdf-page");
        const [pw, ph] = sz[i];
        im.dataset.n = String(i + 1);
        im.style.aspectRatio = (pw > 0 && ph > 0 ? pw + " / " + ph : "612 / 792");
        im.setAttribute("alt", "");
        im.draggable = false;
        box.appendChild(im);
        pages.push(im);
      }
      setZoom(zoom);
      const total = info.pages > n ? info.pages + " (first " + n + " shown)" : String(info.pages);
      setCounter(want, total);
      const go = () => { if (pages[want - 1]) box.scrollTop = pages[want - 1].offsetTop; };
      requestAnimationFrame(() => { go(); for (const im of pages) io.observe(im); });
      // the frame's height settles after attach (LP builds rows detached):
      // re-aim at #page on every resize until the USER moves the frame
      let user = false;
      for (const ev of ["wheel", "pointerdown", "keydown", "touchstart"])
        box.addEventListener(ev, () => { user = true; }, { passive: true });
      new ResizeObserver(() => { if (!user) go(); }).observe(box);
      box.addEventListener("scroll", () => {
        const top = box.scrollTop + box.clientHeight / 2;
        let cur = 1;
        for (const im of pages) { if (im.offsetTop <= top) cur = +im.dataset.n; else break; }
        if (String(cur) !== s.dataset.cur) setCounter(cur, total);
      }, { passive: true });
    });
  },

  /* ---------- token map: source col <-> DOM offset ---------- */
  // The row's text nodes in document order carry the whole source line, in
  // order, so the map is implicit. `hidden` = the node sits inside a span.mk
  // that CSS is not revealing — never a caret target while the token is folded.
  // A marker whose token IS revealed (.rv, R17.7) is ordinary visible text.
  nodes(row) {
    const out = [];
    const w = document.createTreeWalker(row, NodeFilter.SHOW_TEXT);
    let c = 0, n;
    while ((n = w.nextNode())) {
      const m = n.parentElement.closest(".mk");
      // #278: source mode (.lp.src) reveals every marker without the .rv class (Ed.lpMk)
      out.push({ n, c, len: n.nodeValue.length, hid: !!m && !m.classList.contains("rv") && !(m.closest && m.closest(".lp.src")) });
      c += n.nodeValue.length;
    }
    return out;
  },
  colOf(row, node, off) {                       // DOM position -> source col
    if (node === row) {                         // offset = child index
      let c = 0;
      for (let k = 0; k < off && k < row.childNodes.length; k++) c += (row.childNodes[k].textContent || "").length;
      return c;
    }
    for (const s of Ed.nodes(row)) if (s.n === node) return s.c + Math.min(off, s.len);
    // node is an element inside the row: count the text before it
    const map = Ed.nodes(row);
    for (const s of map) if (node.contains && node.contains(s.n)) return s.c;
    return map.length ? map[map.length - 1].c + map[map.length - 1].len : 0;
  },
  posOf(row, col, revealed) {                   // source col -> [node, offset]
    const map = Ed.nodes(row);
    if (!map.length) return [row, 0];
    let cand = null;
    for (const s of map) {
      if (col >= s.c && col <= s.c + s.len) {
        if (revealed || !s.hid) return [s.n, col - s.c];
        if (!cand) cand = s;
      }
    }
    if (cand) return [cand.n, col - cand.c];
    const last = map[map.length - 1];
    return [last.n, last.len];
  },
  // Home target for a line (R17.5 M64-M68): CONTENT start, i.e. after a list /
  // task / quote marker + its indent. A heading is NOT a marker line — its "# "
  // stays part of the text, so Home is col 0 there (M68).
  homeCol(g, l) {
    const t = Ed.lines(g)[l] || "";
    if (/^\s*#{1,6} /.test(t)) return 0;
    const m = /^(\s*(?:> )*(?:[-*+] \[[ xX]\] |[-*+] |\d+\. ))/.exec(t) || /^(\s*(?:> )+)/.exec(t);
    return m ? m[0].length : 0;
  },
  /* #274: the next USER-PERCEIVED character boundary in line text t from column c
     (a UTF-16 index), going back or forward. One step crosses a whole grapheme
     cluster — a ZWJ emoji sequence (🤦‍♂️ is 5 code units), a flag (two regional
     indicators), a skin-tone modifier, a base + combining marks — as stock 1.13.7
     does. Intl.Segmenter (UAX #29) when the engine has it; otherwise one CODE
     POINT, never half a surrogate pair. seg === null forces that fallback (selfTest).
     Returns c itself only at the text edge. Pure. */
  _gseg: undefined,
  gseg() {
    if (Ed._gseg === undefined) {
      try { Ed._gseg = typeof Intl !== "undefined" && Intl.Segmenter ? new Intl.Segmenter(undefined, { granularity: "grapheme" }) : null; }
      catch (_) { Ed._gseg = null; }
    }
    return Ed._gseg;
  },
  cluster(t, c, back, seg) {
    t = String(t || "");
    const n = t.length;
    c = Math.max(0, Math.min(c, n));
    if (back ? c === 0 : c === n) return c;
    const S = seg === undefined ? Ed.gseg() : seg;
    if (S) {
      try {
        // #274 review: ask for the LOW half when the index is the high half of a pair (same code
        // point, so the same segment by UAX #29). JSC's containing(i) for a high surrogate i
        // reports the PREVIOUS cluster's start (box census [edt:fail3:inside:2:7]): a caret just
        // after the high half then stepped back past the cluster and Backspace split it.
        let q = back ? c - 1 : c;
        const u0 = t.charCodeAt(q), u1 = t.charCodeAt(q + 1);
        if (u0 >= 0xd800 && u0 <= 0xdbff && u1 >= 0xdc00 && u1 <= 0xdfff) q++;
        const cur = S.segment(t).containing(q);
        if (cur) {
          const k = back ? cur.index : cur.index + cur.segment.length;
          if (back ? k < c : k > c) return k;
        }
      } catch (_) { /* fall through to code points */ }
    }
    const hi = u => u >= 0xd800 && u <= 0xdbff, lo = u => u >= 0xdc00 && u <= 0xdfff;
    if (back) return c >= 2 && lo(t.charCodeAt(c - 1)) && hi(t.charCodeAt(c - 2)) ? c - 2 : c - 1;
    return c + 1 < n && hi(t.charCodeAt(c)) && lo(t.charCodeAt(c + 1)) ? c + 2 : c + 1;
  },
  /* #274: where ONE Backspace at column c stops. Stock 1.13.7 (black-box, goal
     fix-274 evidence logs stock-1/4/5): the cluster goes whole (🤦‍♂️, family, flag,
     ❤️, 🏳️‍🌈, 😀) UNLESS it carries a "stop" extender after its first code point — a
     combining/enclosing mark (U+0301, keycap U+20E3) or a skin-tone modifier
     (U+1F3FB..1F3FF); then Backspace removes from the LAST such extender to c
     (é -> e, 👍🏽 -> 👍, 🤦🏽‍♂️ -> 🤦, 1️⃣ -> 1️). Variation selectors (U+FE00..FE0F)
     and the joiner are not stops. Delete / arrows / Shift+arrows still take the
     whole cluster (Ed.cluster). Never splits a surrogate pair. Pure. */
  _mark: undefined,
  isStop(u) {
    if (u >= 0x1f3fb && u <= 0x1f3ff) return true;            // skin-tone modifier
    if (u >= 0xfe00 && u <= 0xfe0f) return false;             // variation selector: never a stop
    if (Ed._mark === undefined) {
      try { Ed._mark = new RegExp("^\\p{M}$", "u"); } catch (_) { Ed._mark = null; }
    }
    if (Ed._mark) return Ed._mark.test(String.fromCodePoint(u));
    return (u >= 0x300 && u <= 0x36f) || (u >= 0x1ab0 && u <= 0x1aff) || (u >= 0x1dc0 && u <= 0x1dff) ||
           (u >= 0x20d0 && u <= 0x20ff) || (u >= 0xfe20 && u <= 0xfe2f);   // engines without \p{}: the common mark blocks
  },
  backDel(t, c, seg) {
    t = String(t || "");
    c = Math.max(0, Math.min(c, t.length));
    const k = Ed.cluster(t, c, true, seg);
    if (k >= c) return k;
    let stop = -1;
    for (let i = k, first = true; i < c; first = false) {
      const u = t.codePointAt(i), w = u > 0xffff ? 2 : 1;
      if (!first && Ed.isStop(u)) stop = i;
      i += w;
    }
    return stop > k ? stop : k;
  },
  /* #274 review (CodeAnt 4654882322): a caret the editor API placed INSIDE a
     cluster (setCursor accepts any UTF-16 ch). Returns [s, e] of the cluster that
     strictly contains c (s < c < e), else null. Backspace and Delete then remove
     that whole cluster instead of a part of it. Same segmenter / code-point
     fallback as Ed.cluster, so the fallback only reports a split surrogate pair. Pure. */
  inside(t, c, seg) {
    t = String(t || "");
    if (c <= 0 || c >= t.length) return null;
    const s = Ed.cluster(t, c, true, seg), e = Ed.cluster(t, s, false, seg);
    return s < c && e > c ? [s, e] : null;
  },
  // one CHARACTER left/right (a grapheme cluster, #274), crossing the line edge
  // (R17.5 M69-M71). Pure: covered by Ed.selfTest. null = the document edge,
  // leave it to the browser.
  step(g, l, c, back) {
    const L = Ed.lines(g), t = L[l] || "";
    if (back) {
      if (c > 0) return { l, c: Ed.cluster(t, c, true) };
      return l > 0 ? { l: l - 1, c: L[l - 1].length } : null;
    }
    if (c < t.length) return { l, c: Ed.cluster(t, c, false) };
    return l < L.length - 1 ? { l: l + 1, c: 0 } : null;
  },
  /* R17.6 / R17.7 REVEAL — PER TOKEN, not per row.
     "a marker is hidden iff the selection does NOT intersect that token's raw
     range — this is PER TOKEN, not per line" (R17.6). So: walk the tokens of
     the touched lines only, flip `.rv` on the marker spans of the ones the
     selection reaches, and drop `.rv` from last move's set. `.cur` still marks
     the caret ROW, but it no longer reveals anything — the row-wide rule
     survives for SOURCE MODE alone (`.lp.src .mk`, ui/style.css).

     a/b = the model selection ends (a <= b), null to reveal nothing. A
     COLLAPSED caret touches a token when its column is anywhere in the closed
     range [s, e] (M74: col 15 in `*ital*` 13..19 reveals it; M77: col 55 with
     `#tag` at 57..61 reveals nothing). A non-empty range needs real overlap, so
     selecting up to a token's first column does not open it.

     Cost: O(tokens on the touched lines). The map itself is built once per row
     in Ed.row and cached on the element, so nothing is re-rendered or re-parsed
     here — this is the code that runs on every caret move. */
  /* ---------- PERF: caret-move cost to first paint (R18, 100ms ceiling) ----------
     The per-token reveal (R17.6/R17.7) runs on EVERY caret move, which is the
     highest-frequency interaction in the product, so the caret move gets its own
     measurement instead of riding on key_to_paint (that span covers INPUT, and a
     caret move types nothing). t0 = the key, t1 = after the frame carrying the
     new reveal set is committed — the same rAF -> task pattern otel.paint uses,
     so the number is comparable with key_to_paint's wall_ms.
     Published as [cm:<last>/<max>/<n>] in the census; also emitted as a
     `caret_move` otel span when instrumentation is on. */
  cmT0: -1, cmMs: -1, cmMax: 0, cmN: 0, cmSum: 0,
  cmStart() { if (Ed.cmT0 < 0) Ed.cmT0 = performance.now(); },
  cmEnd(g) {
    if (Ed.cmT0 < 0) return;
    const t0 = Ed.cmT0; Ed.cmT0 = -1;
    requestAnimationFrame(() => setTimeout(() => {
      const ms = Math.round((performance.now() - t0) * 100) / 100;
      Ed.cmMs = ms; Ed.cmN++; Ed.cmSum += ms;
      if (ms > Ed.cmMax) Ed.cmMax = ms;
      if (typeof otel !== "undefined" && otel.span)
        otel.span("caret_move", { reveal: ((g && g.lp && g.lp._rvs) || []).length, note_lines: (g && g.lpLines) || 0 }, ms);
      Ed.census();
    }, 0));
  },
  // [cm:<last>/<max>/<avg>/<n>] — ms to first paint, over the run so far
  /*#census-fn*/
  cmTok() {
    if (Ed.cmMs < 0) return "";
    return " [cm:" + Ed.cmMs + "/" + Ed.cmMax + "/" +
           (Math.round(Ed.cmSum / Ed.cmN * 100) / 100) + "/" + Ed.cmN + "]";
  },
  // PURE: the tokens of ONE line that a selection [lo,hi] on that line touches.
  // A COLLAPSED caret (lo === hi) touches the CLOSED range [s,e] — M74: col 15
  // inside `*ital*` 13..19 opens it, M77: col 55 with `#tag` at 57..61 opens
  // nothing. A non-empty range needs real overlap, so selecting up to a token's
  // first column does not open it. Unit-asserted in Ed.selfTest.
  tokAt(toks, lo, hi) {
    // gh #46: a task marker "- [ ] " stays a checkbox with the caret at its END (the task text
    // start, stock 1.13.7); only a caret strictly inside it reveals the raw marker. gh #571, #784: a list
    // marker "- " or "1. " the same (stock 1.15.0). Opened at its end it got narrower and the text moved
    // left under the pointer, so a second click at the same spot hit a later character.
    const touch = lo === hi ? (t => lo >= t.s && (t.kind === "task" || t.kind === "li" ? lo < t.e : lo <= t.e)) : (t => lo < t.e && hi > t.s);
    return toks.filter(touch);
  },
  mark(g, l) {                                   // census + autocomplete state
    Ed.census();                                 // selection moved even if the LINE did not
    if (g.lpActive && l >= 0 && g.lpActive.l0 === l) return;   // nothing moved: no title churn
    Ed.cur = l >= 0 ? { g, l } : null;
    g.lpActive = l == null || l < 0 ? null : { l0: l };
    if (g.view) g.view.lpActive = g.lpActive;
    Ed.census();
  },
  /* The census carries the caret line, the model selection and the row
     geometry, and a plain Shift+Right moves none of the first — so it must be
     republished on every selection change, not only when the LINE changes.
     Deferred + coalesced (30ms): the title write must never land inside the
     key_to_paint span it would otherwise inflate. */
  census() {
    if (Ed._ct) return;
    Ed._ct = setTimeout(() => {
      Ed._ct = null;
      if (typeof updateTitle === "function") updateTitle();
    }, 30);
  },
  /* ---------- R17.1/R17.2: the structural prefix of a source line ----------
     ind  leading whitespace — the indent string, copied VERBATIM on continue
          (M11: a 2-space file keeps spaces, it never normalises to TAB)
     qt   blockquote prefix ("> ", "> > ", …), "" when none
     mk   list / task marker WITH its trailing space, "" when none
     num  the ordered number, or null
     pre  ind + qt + mk = everything before the item's content */
  info(line) {
    const m = /^([ \t]*)((?:> ?)*)((?:[-*+]|\d+\.) (?:\[[ xX]\] )?)?/.exec(line || "");
    const mk = m[3] || "", n = /^(\d+)\./.exec(mk);
    return {
      ind: m[1], qt: m[2], mk, num: n ? parseInt(n[1], 10) : null,
      task: /\[[ xX]\] $/.test(mk), pre: m[1] + m[2] + mk,
    };
  },
  // the prefix a NEW item after this one carries: same indent + quote, the
  // ordered number stepped (M4), a task always UNCHECKED (M8). #154: BOTH at
  // once for an ordered task ("1. [x] a" -> "2. [ ] ", stock 1.13.7) — the
  // task branch used to win and repeat the number.
  // the marker minus its "N. " head, by the digits actually typed: "01. [ ] "
  // must not slice by String(1).length and keep a stray space (codeant #235)
  mkTail(it) { return it.mk.replace(/^\d+\. /, ""); },
  contOf(it) {
    let mk = it.num !== null ? (it.num + 1) + ". " + Ed.mkTail(it) : it.mk;
    if (it.task) mk = mk.replace(/\[[xX]\]/, "[ ]");
    return it.ind + it.qt + mk;
  },
  // M24: Enter on an item's CONTINUATION line starts a new item of the item
  // that owns it (top level), not another continuation
  ownerCont(L, l, ind) {
    for (let k = l - 1; k >= 0; k--) {
      if (!String(L[k]).trim()) return "";                 // blank line ends the item
      const it = Ed.info(L[k]);
      if (it.mk) return it.ind.length < ind.length ? Ed.contOf(it) : "";
    }
    return "";
  },
  // M4/M5/M6/M12: the ordered run BELOW `from` renumbers on the spot. Deeper
  // lines (nested runs, continuation lines) are skipped, not renumbered — a
  // nested run numbers independently of its parent; anything at this level
  // that is not an ordered item ENDS the run.
  renumber(L, from, ref, next) {
    const pre = ref.ind + ref.qt;
    for (let l = from; l < L.length; l++) {
      const it = Ed.info(L[l]);
      if (it.num !== null && it.ind + it.qt === pre) {
        L[l] = pre + next + ". " + Ed.mkTail(it) + L[l].slice(it.pre.length);
        next++;
      } else if (it.ind.length > ref.ind.length) continue;  // nested / continuation
      else break;
    }
  },
  // one indent unit off the END of an indent string (Shift+Tab / M13 outdent)
  outdentStr(ind) { const m = /(\t| {1,4})$/.exec(ind); return m ? ind.slice(0, -m[0].length) : ind; },
  // the number an ordered item at line `l` takes at `ref`'s level: one past the
  // previous sibling of that level, or 1 when it opens the run (M32).
  startNum(L, l, ref) {
    const pre = ref.ind + ref.qt;
    for (let k = l - 1; k >= 0; k--) {
      if (!String(L[k]).trim()) break;                       // a blank line ends the run
      const it = Ed.info(L[k]);
      if (it.ind + it.qt === pre) return it.num !== null ? it.num + 1 : 1;
      if (it.ind.length < ref.ind.length) break;             // left the sub-list
    }
    return 1;
  },
  enter(g, s) {                                  // Enter: split + list continuation
    const L = Ed.lines(g), a = s.a, b = s.b, line = L[a.l] || "";
    const it = Ed.info(line);
    // --- an EMPTY item / quote line does not continue, it unwinds (M13-M19)
    if (s.empty && line === it.pre && a.c >= it.pre.length && (it.mk || it.qt)) {
      Ed.snap(g, "enter");
      if (it.mk && it.ind) {                      // M13: nested -> outdent one level
        L[a.l] = Ed.outdentStr(it.ind) + it.qt + it.mk;
        // #581: an ordered item continues the PARENT run it joins (3., not the
        // nested 5.), and the parent's following siblings step after it
        const up = Ed.info(L[a.l]);
        if (up.num !== null) {
          const n = Ed.startNum(L, a.l, up);
          L[a.l] = up.ind + up.qt + n + ". " + Ed.mkTail(up);
          Ed.renumber(L, a.l + 1, up, n + 1);
        }
      } else if (it.mk) {                         // M14/M16/M17: drop the marker, keep the line
        L[a.l] = it.ind + it.qt;
      } else {                                    // M19: a quote line drops '> ' AND opens a line
        L[a.l] = "";
        L.splice(a.l + 1, 0, "");
        return Ed.after(g, a.l + 1, 0, true);
      }
      return Ed.after(g, a.l, L[a.l].length, true);
    }
    // --- otherwise: split at the caret, the tail inherits the prefix
    let cont = "";
    if (a.c >= it.pre.length) {
      if (it.mk) cont = Ed.contOf(it);            // M1/M7/M10/M20
      else if (it.qt) cont = it.ind + it.qt;      // M18: the quote prefix continues
      else if (it.ind) cont = Ed.ownerCont(L, a.l, it.ind);   // M24
    }
    Ed.snap(g, "enter");
    const head = line.slice(0, a.c), tail = (L[b.l] || "").slice(b.c);
    L.splice(a.l, b.l - a.l + 1, head, cont + tail);
    const ci = Ed.info(cont);
    if (ci.num !== null) Ed.renumber(L, a.l + 2, ci, ci.num + 1);
    Ed.after(g, a.l + 1, cont.length, true);     // #536: the view follows the caret, as stock
  },
  // M26 Shift+Enter: a soft break INSIDE the item — the marker's width in
  // spaces, no marker (tabs in the indent survive as tabs)
  softBreak(g, s) {
    const it = Ed.info(Ed.lines(g)[s.a.l] || "");
    const pad = it.mk && s.a.c >= it.pre.length ? it.pre.replace(/[^\t]/g, " ") : "";
    Ed.replace(g, s, "\n" + pad, "enter");
  },
  del(g, s, forward, word) {                     // Backspace / Delete
    if (!s.empty) return Ed.replace(g, s, "", "del");
    const L = Ed.lines(g), { l, c } = s.a;
    const ins = word ? null : Ed.inside(L[l], c);       // #274 review: never leave part of a cluster
    if (ins) return Ed.replace(g, { a: { l, c: ins[0] }, b: { l, c: ins[1] }, empty: false }, "", "del");
    if (!forward) {
      if (c > 0) {
        let k = Ed.backDel(L[l], c);                      // #274: a whole character, not one code unit
        if (word) { k = c; while (k > 0 && /\s/.test(L[l][k - 1])) k--; while (k > 0 && !/\s/.test(L[l][k - 1])) k--; }
        return Ed.replace(g, { a: { l, c: k }, b: { l, c }, empty: false }, "", "del");
      }
      if (l === 0) return;
      return Ed.replace(g, { a: { l: l - 1, c: L[l - 1].length }, b: { l, c: 0 }, empty: false }, "", "del");
    }
    if (c < L[l].length) {
      let k = Ed.cluster(L[l], c, false);                 // #274
      if (word) { k = c; while (k < L[l].length && /\s/.test(L[l][k])) k++; while (k < L[l].length && !/\s/.test(L[l][k])) k++; }
      return Ed.replace(g, { a: { l, c }, b: { l, c: k }, empty: false }, "", "del");
    }
    if (l >= L.length - 1) return;
    Ed.replace(g, { a: { l, c }, b: { l: l + 1, c: 0 }, empty: false }, "", "del");
  },
  /* R17.2/R17.10: Tab / Shift+Tab move the LINE, never insert a tab at the
     caret (M33/M34). The unit is exactly one TAB (M27, not spaces); Shift+Tab
     strips one leading TAB or up to 4 spaces and is a NO-OP when the line has
     no indent — it never eats the marker (M31/M87).
     A plain caret on a LIST ITEM carries the item's nested children and
     continuation lines with it: indenting a parent past its own children would
     re-parent them to the wrong item. A real selection moves exactly the lines
     it covers (M88/M89), minus a trailing line it only touches at col 0. */
  indent(g, s, out) {
    const L = Ed.lines(g);
    let first = s.a.l, last = s.b.l;
    if (last > first && s.b.c === 0) last--;                 // M88
    const old = Ed.info(L[first] || "");
    if (s.empty && old.mk) {                                 // carry the sub-tree
      for (let l = first + 1; l < L.length; l++) {
        if (!String(L[l]).trim()) break;
        if (Ed.info(L[l]).ind.length <= old.ind.length) break;
        last = l;
      }
    }
    Ed.snap(g, "indent");
    let dc = 0, da = 0;                                      // column shift on the to / the from line
    for (let l = first; l <= last; l++) {
      if (out) {
        const m = /^(\t| {1,4})/.exec(L[l]);
        if (m) { L[l] = L[l].slice(m[0].length); if (l === s.b.l) dc = -m[0].length; if (l === s.a.l) da = -m[0].length; }
      } else { L[l] = "\t" + L[l]; if (l === s.b.l) dc = 1; if (l === s.a.l) da = 1; }
    }
    // M32: an ordered item that changes level RESTARTS the run it joins, and
    // the run it LEFT closes up over the hole ("3. c" -> "2. c").
    if (s.empty && old.num !== null && L[first] !== undefined) {
      const it = Ed.info(L[first]);
      if (it.num !== null) Ed.renumber(L, first, it, Ed.startNum(L, first, it));
      Ed.renumber(L, last + 1, old, Ed.startNum(L, last + 1, old));
    }
    if (s.empty) { Ed.after(g, s.b.l, Math.max(0, s.b.c + dc)); return; }
    // #161: a real selection stays selected, both ends shifted with their line's indent and the
    // direction kept (stock 1.13.7: 0:0-2:3 -> Tab 0:1-2:4 -> Tab 0:2-2:5), so the next Tab /
    // Shift+Tab moves the same lines again
    const cm = Ed.cm(g), back = !!cm && cm.state.selection.main.anchor > cm.state.selection.main.head;
    Ed.commit(g);
    const from = Ed.off(g, s.a.l, Math.max(0, s.a.c + da)), to = Ed.off(g, s.b.l, Math.max(0, s.b.c + dc));
    if (!cm) return;
    cm.dispatch({ selection: { anchor: back ? to : from, head: back ? from : to } });
    if (!cm.hasFocus) cm.focus();
    Ed.mark(g, Ed.focusPos(g).l);
  },
  /* R17.4 M46-M51 Ctrl+L "Toggle checkbox status" (in 1.13.7 this is the task
     toggle — Ctrl+Enter is NOT, see M45/M92): a task flips [ ] <-> [x] in
     place, a bullet/ordered item gains a "[ ] " after its marker, a plain
     paragraph gains a whole "- [ ] ". The caret keeps its offset in the TEXT,
     so it shifts by exactly the bytes inserted before it. */
  toggleCheck(g, s) {
    if (s.a.l !== s.b.l) return Ed.toggleCheckLines(g, s);   // #155
    const L = Ed.lines(g), l = s.b.l, line = L[l];
    if (line === undefined) return;
    const it = Ed.info(line);
    Ed.snap(g, "task");
    let dc = 0;
    // #153: ANY status char is a task ("- [/] a", "- [-] a", "- [>] a"): stock 1.13.7
    // resets it to "[ ]" in place (Ed.flipTask), it never wraps a second "[ ] " in front.
    // Ed.info only knows " xX", so the gate is the task shape itself: "[?]" + space or EOL
    // (a bullet that starts with a link, "- [a](u)", stays a bullet).
    if (it.task || Ed.taskRe.test(line)) L[l] = Ed.flipTask(line);
    else if (it.mk) { L[l] = it.pre + "[ ] " + line.slice(it.pre.length); dc = 4; }
    else { L[l] = it.ind + it.qt + "- [ ] " + line.slice(it.pre.length); dc = 6; }
    Ed.after(g, l, s.b.c >= it.pre.length ? s.b.c + dc : s.b.c);
  },
  /* #155: Ctrl+L over a SELECTION that spans lines acts on EVERY line it touches
     (stock 1.13.7: "alpha\nbravo\ncharlie" all selected -> each line "- [ ] ").
     Each line gets the single-line rule on its own (task flips, list item gains
     "[ ] ", paragraph gains "- [ ] "); blank lines are left alone (UNMEASURED,
     same call as listToggle [Q7]). ONE undo step; the selection keeps its text. */
  toggleCheckLines(g, s) {
    const L = Ed.lines(g), first = s.a.l, last = Math.min(s.b.l, L.length - 1);
    const ch = [], dc = [];                              // ch = [line, new text]; dc[l] = [col, bytes inserted there]
    for (let l = first; l <= last; l++) {
      const line = L[l];
      if (line === undefined || !String(line).trim()) continue;
      const it = Ed.info(line);
      if (it.task) { const f = Ed.flipTask(line); if (f !== null) ch.push([l, f]); dc[l] = [it.pre.length, 0]; }
      else if (it.mk) { ch.push([l, it.pre + "[ ] " + line.slice(it.pre.length)]); dc[l] = [it.pre.length, 4]; }
      else { ch.push([l, it.ind + it.qt + "- [ ] " + line.slice(it.pre.length)]); dc[l] = [it.pre.length, 6]; }
    }
    if (!dc.some(Boolean)) return;
    Ed.snap(g, "task");                                  // ONE undo step
    for (const [l, v] of ch) L[l] = v;                  // in place: no spread of the whole note into splice (arg limit on huge notes)
    const map = p => { const t = dc[p.l]; return t && p.c >= t[0] ? { l: p.l, c: p.c + t[1] } : p; };
    const a = map(s.a), b = map(s.b);
    Ed.after(g, a.l, a.c);
    Ed.extendTo(g, b.l, b.c);
  },
  /* listtoggle R1-R5: "Toggle bullet list" / "Toggle numbered list" over a
     SELECTION (Obsidian 1.13.7 measured, docs/recon-listtoggle/README.md; spec
     §4 frozen). Like toggleCheck over a selection (#155) this acts on EVERY line the selection
     touches — a selection ending at column 0 of line N still includes N [Q10].
     Ed.listToggle is PURE (lines + selection in -> lines + selection out, or
     null for a no-op) so the unit table (src-tauri/tests/listtoggle.{tsv,rs}, cargo test) can run
     it without a DOM; Ed.toggleList is the thin view wrapper (one undo step).
     Own marker parser, NOT Ed.info: Obsidian treats "N)" as numbered [Q4
     q04-offparen] and Ed.info does not, and widening Ed.info would change
     Enter/indent continuation, which nothing here measured. */
  ltParse(line) {
    const m = /^([ \t]*)((?:> ?)*)(?:([-*+]) (\[[ xX]\] )?|(\d+)[.)] (\[[ xX]\] )?)?/.exec(line || "");
    const kind = m[3] ? (m[4] ? "task" : "bullet") : m[5] !== undefined ? "numbered" : "";
    return { ind: m[1], qt: m[2], box: m[1].length + m[2].length, mk: m[0].length - m[1].length - m[2].length,
             kind, num: m[5] !== undefined ? parseInt(m[5], 10) : null };
  },
  /* Q13 scan: the number a numbered item at `l` (indent `ind`, quote `qt`)
     takes = previous numbered item at that level + 1, scanning UP past plain,
     blank and deeper lines; a bullet/task at that level or any shallower line
     (or a different quote container) ends the scan -> 1. */
  ltStart(L, l, ind, qt) {
    for (let k = l - 1; k >= 0; k--) {
      if (!String(L[k]).trim()) continue;
      const p = Ed.ltParse(L[k]);
      if (p.ind.length > ind.length) continue;             // deeper: skipped [q13-stopdeep]
      if (p.ind.length < ind.length || p.qt !== qt) return 1;
      if (p.kind === "numbered") return p.num + 1;
      if (p.kind) return 1;                                // bullet at this level [q13-bulletabove]
    }                                                      // plain at this level: skipped [q13-gap]
    return 1;
  },
  // following numbered items at a level, renumbered by the same scan
  // [q13-follow/offmid/stopb/stopdeep]
  ltFollow(L, from, ind, qt) {
    for (let l = from; l < L.length; l++) {
      if (!String(L[l]).trim()) continue;
      const p = Ed.ltParse(L[l]);
      if (p.ind.length > ind.length) continue;
      if (p.ind.length < ind.length || p.qt !== qt) return;
      if (p.kind === "numbered") {
        const n = Ed.ltStart(L, l, ind, qt), s0 = p.box;
        const old = L[l].slice(s0, s0 + p.mk), mk = n + old.slice(String(p.num).length);
        L[l] = L[l].slice(0, s0) + mk + L[l].slice(s0 + p.mk);
      } else if (p.kind) return;
    }
  },
  listToggle(lines, s, kind) {
    const L = lines.slice(), a = { l: s.a.l, c: s.a.c }, b = { l: s.b.l, c: s.b.c };
    const first = a.l, last = Math.min(b.l, L.length - 1);
    const P = [];
    for (let l = first; l <= last; l++) P[l] = String(L[l]).trim() ? Ed.ltParse(L[l]) : null;
    const live = P.filter(Boolean);
    if (!live.length) return null;                        // all blank: nothing to do (UNMEASURED)
    const off = live.every(p => p.kind === kind);         // [Q4 Q5 q07-offb]
    const shift = { };                                     // l -> [s0, oldLen, newLen]
    for (let l = first; l <= last; l++) {
      const p = P[l];
      if (!p) continue;                                   // blank: left alone [Q7]
      let mk = "";
      if (!off) mk = kind === "bullet" ? "- " : Ed.ltStart(L, l, p.ind, p.qt) + ". ";
      L[l] = L[l].slice(0, p.box) + mk + L[l].slice(p.box + p.mk);
      shift[l] = [p.box, p.mk, mk.length];
    }
    // the numbered runs after the selection, one per level it touched (R2 scopes
    // this to the NUMBERED command; bullet -> following run is UNMEASURED)
    const lv = new Set();
    if (kind === "numbered") for (let l = first; l <= last; l++) if (P[l]) lv.add(P[l].ind + "\u0000" + P[l].qt);
    for (const k of lv) { const [ind, qt] = k.split("\u0000"); Ed.ltFollow(L, last + 1, ind, qt); }
    // positions through the edit (CodeMirror range mapping, measured): the
    // caret and a range's START move right past a marker inserted AT them
    // [q11-*, q12-selb, q12b-caret0]; a non-empty range's END stays before it,
    // so the range never grows over the next line's marker [q12b-clipcol0,
    // q12b-clipmid0]. Inside a removed/replaced marker -> the edge of the new one.
    const empty = a.l === b.l && a.c === b.c;
    const map = (p, end) => {
      const t = shift[p.l];
      if (!t) return p;
      const [s0, o, n] = t;
      if (p.c < s0 || (end && p.c === s0 && o === 0)) return p;
      return { l: p.l, c: p.c >= s0 + o ? p.c - o + n : end ? s0 : s0 + n };
    };
    return { lines: L, a: map(a, false), b: map(b, !empty) };
  },
  toggleList(g, s, kind) {
    const r = Ed.listToggle(Ed.lines(g), s, kind);
    if (!r) return;
    Ed.snap(g, "list");                                   // ONE undo step [q12-undob/undon/undooff]
    const L = Ed.lines(g);
    L.splice(0, L.length, ...r.lines);
    Ed.after(g, r.a.l, r.a.c);
    if (r.a.l !== r.b.l || r.a.c !== r.b.c) Ed.extendTo(g, r.b.l, r.b.c);
  },
  taskRe: /^[ \t]*(?:> ?)*(?:[-*+]|\d+[.)])[ \t]+\[[^\]\n]\](?: |$)/,   // #153 a task item, any status char
  /* rvtask R3 — THE task-status byte op, shared by Ctrl+L (toggleCheck) and the
     reading-view click. Obsidian 1.13.7 (docs/recon-rvtask Q1/Q2): the status char
     of the item's "[?]" flips ' ' -> 'x' and ANYTHING else (x X / - > ?) -> ' '.
     One byte, this line only; indent, quote prefix, list marker and the text are
     returned untouched. null = not a task item (nothing to flip). */
  flipTask(line) {
    const m = /^([ \t]*(?:> ?)*(?:[-*+]|\d+[.)])[ \t]+\[)([^\]\n])\]/.exec(line || "");
    if (!m) return null;
    return m[1] + (m[2] === " " ? "x" : " ") + line.slice(m[1].length + 1);
  },
  /* rvtask R3: a reading-view checkbox click on SOURCE line l (the renderer's
     data-line). Goes through the note's editor model like any edit: one undo
     entry per reading-view SESSION (Obsidian Q6: one Ctrl+Z undoes every toggle
     made since entering reading view), the model -> bridge sync, and the normal
     debounced save (scheduleSave; saveBuf owns the watcher-echo guard). The
     session ends when the pane's mode is applied again (Ed.rvEnd from
     applyMode) — so read -> edit -> read starts a new step. */
  rvToggle(g, l) {
    const L0 = Ed.lines(g), nl = Ed.flipTask(L0[l]);
    if (nl == null) return false;
    const v = g.view, cm = Ed.cm(g);
    if (!cm) { Ed.snap(g, "rvtask"); L0[l] = nl; Ed.commit(g); Ed.sync(g); if (typeof scheduleSave === "function") scheduleSave(g); return true; }
    const T = L0.slice(); T[l] = nl;
    // one undo step per session: while the doc is still the one this session's last toggle
    // left, take that step back (CM6 history) and commit pre-session -> now as ONE change;
    // the new change drops the redo entry the take-back made
    const s = v.rvSess;
    if (s && s.doc === cm.state.doc && CMc.undoDepth(cm.state) > 0) CMc.undo(cm);
    const L = Ed.lines(g);
    L.length = 0; for (const x of T) L.push(x);
    Ed.snap(g, "rvtask");
    Ed.commit(g);
    v.rvSess = { doc: cm.state.doc };
    Ed.sync(g);
    if (typeof scheduleSave === "function") scheduleSave(g);
    return true;
  },
  rvEnd(g) { if (g && g.view) g.view.rvSess = null; },
  // [[ autocomplete: replace [start, caret) with [[name]] through the model
  acInsert(g, start, name) {
    const s = Ed.sel(g);
    if (!s) return;
    const L = Ed.lines(g), l = s.b.l, line = L[l];
    // #162: replace the [[ that was TYPED: the nearest [[ that ends at or before the caret, never
    // a [[ that starts AT the caret (an existing link right after it); stock replaces [start, caret)
    if (s.b.c < 2) return;
    const a = line.lastIndexOf("[[", s.b.c - 2);
    if (a < 0 || line.slice(a + 2, s.b.c).includes("]]")) return;
    // #211 review: a context that went stale (caret moved to another [[ while an async heading
    // read was in flight) must not replace the text between its old opener and the caret
    if (typeof start === "number" && start >= 0) {
      const p = Ed.lc(g, start);
      if (p.l !== l || p.c !== a) return;
    }
    Ed.replace(g, { a: { l, c: a }, b: { l, c: s.b.c }, empty: false }, "[[" + name + "]]", "ac");
  },
  linkClick(e, a) {
    if (e.button) return;                  // #37: a right/middle mousedown never follows or creates a link
    if (typeof wikiClick === "function") wikiClick(e, a);
  },
  extClick(e, a) {
    // #572: an internal [label](Note.md) link (a.lt without .ext) opens its note; everything else is swallowed (S1)
    if (a && a.classList.contains("lt") && !a.classList.contains("ext") && typeof ltClick === "function") return ltClick(e, a);
    if (typeof extClick === "function") extClick(e, a);
  },

  /* ---------- self test (census [edt:...]) ---------- */
  selfTest() {
    const cases = ["# Heading one", "- [ ] task **bold** here", "plain *it* and `co de` #tag",
                   "\t- nested [[Note|alias]] tail", "> quote with [text](http://x/y)", "", "| a | b |",
                   "1. numbered ~~s~~ ==hl== end", "```js", "text with https://x.example/z end",
                   // corpus inherited from the deleted scripts/edit-unit.js (it drove a pure
                   // API that no longer exists; the invariants it protected live on here)
                   "   ", "###### h6", "## **bold** head", "- [x] done", "- [ ] ", "\t- [x] ", "  - two spaces", "12) twelve",
                   "> > deep", "> - a", "---", "a **b _c_ d** e", "![[Welcome]]", "a#nottag and #tag/sub",
                   "snake_case_word stays", "`a**b`", "text with <b>&amp;", "unclosed **bold",
                   "- **bold item** with [[Link]]", "\t\t1. deep ordered",
                   // R17.7: destinations with parens, on both link forms
                   "[wiki](https://e.example/wiki/Foo_(bar)) tail", "(see https://e.example/a) end",
                   // R29 image embeds: the widget carries NO text node, so the
                   // row's textContent === its source line only if every one of
                   // these lands entirely in markers (and `![](my pic.png)`,
                   // R29.3, is not an image at all — it is plain text)
                   "![[pic.png]]", "![](pic.png)", "![alt text](sub/dir/pic.png)",
                   "![](my%20pic.png)", "![](my pic.png)", "![[Second Note]]",
                   "![[pic.png|300]]", "![](https://x.example/a.png)", "text ![](pic.png) tail",
                   "![](pic.png", "![]()", "![[pic.png#x]]"];
    let bad = 0;
    Ed.edtWhy = "";
    // the label rides in the window-title census, so keep it token-safe
    const fail = m => { bad++; if (!Ed.edtWhy) Ed.edtWhy = String(m).replace(/[^\w.:<>+-]/g, "_").slice(0, 40); };
    const g = { view: {}, lp: document.createElement("div") };
    for (const c of cases) {
      const row = Ed.row(g, c, 0);
      if (row.textContent !== c) { fail("text:" + c); continue; }
      for (let k = 0; k <= c.length; k++) {          // col -> DOM -> col round trip
        const [n, o] = Ed.posOf(row, k, true);
        if (n === row) continue;
        if (Ed.colOf(row, n, o) !== k) { fail("col" + k + ":" + c); break; }
      }
    }
    // R17.6 rendered form: the VISIBLE text of a row (markers live in .mk and
    // are display:none off the caret row) is the source minus those markers.
    // textContent === source above is the reveal-all/source-mode side of the
    // same invariant, and it is also the escaping proof: a row built only from
    // text nodes can never turn "<b>" into markup.
    const vis = s => Ed.nodes(Ed.row(g, s, 0)).filter(n => !n.hid).map(n => n.n.nodeValue).join("");
    const rf = [["**bold**", "bold"], ["*it*", "it"], ["`code`", "code"], ["~~s~~ ==h==", "s h"],
                ["[[Welcome]]", "Welcome"], ["[[Welcome|alias]]", "alias"], ["[ext](http://x.y/z)", "ext"],
                ["#tag", "#tag"], ["# Head", "Head"], ["- alpha", "alpha"], ["\t- nested", "\tnested"],
                ["- [ ] todo", "todo"], ["> quoted", "quoted"], ["1. one", "one"],
                // R29: an image embed paints a WIDGET, so its visible text is
                // empty in both forms — while a NOTE embed is still a link and
                // keeps its label, and a raw space is still literal text
                ["![[pic.png]]", ""], ["![](pic.png)", ""], ["![alt](sub/pic.png)", ""],
                ["![[Second Note]]", "Second Note"], ["![](my pic.png)", "![](my pic.png)"]];
    for (const [s, w] of rf) if (vis(s) !== w) fail("vis:" + s);
    /* R17.6 TOKEN MAP + R17.7 PER-TOKEN REVEAL, on the map itself (pure: no
       selection, no CSS). `tm` is the M73-M78 fixture line, raw length 61:
       **bold** 0..8, *ital* 13..19, `code` 24..30, [[Welcome|alias]] 35..52,
       #tag 57..61 (never a token — its '#' is part of the pill, R17.6).
       Each case is [caret col, expected reveal set] straight off M73-M77;
       the last two are M78 (whole line) and the negative "one column short". */
    const tm = "**bold** and *ital* and `code` and [[Welcome|alias]] and #tag";
    const tt = Ed.row(g, tm, 0)._tok;
    const setOf = (lo, hi) => Ed.tokAt(tt, lo, hi).map(t => t.s + "-" + t.e + ":" + t.kind).join(",") || "-";
    const tcs = [[10, 10, "-"],                       // M73 inside the plain word "and"
                 [15, 15, "13-19:i"],                 // M74 inside *ital*
                 [26, 26, "24-30:code"],              // M75 inside `code`
                 [40, 40, "35-52:wl"],                // M76 inside the wikilink target
                 [55, 55, "-"],                       // M77 two chars before "#tag"
                 [3, 3, "0-8:b"],                     // inside **bold**, nothing else
                 [0, 61, "0-8:b,13-19:i,24-30:code,35-52:wl"]];   // M78 select the whole line
    for (const [lo, hi, w] of tcs) if (setOf(lo, hi) !== w) fail("rv" + lo + "." + hi + ":" + setOf(lo, hi));
    // the block markers are tokens too, with the ranges R17.6 names
    const btk = [["## Head", "0-3:h"], ["- alpha", "0-2:li"], ["\t- alpha", "1-3:li"],
                 ["- [ ] todo", "0-6:task"], ["> quoted", "0-2:bq"],
                 ["[ext](http://x.y/z)", "0-19:lt"], ["1. one", "0-3:li"]];
    for (const [s, w] of btk) {
      const tk = Ed.row(g, s, 0)._tok.map(t => t.s + "-" + t.e + ":" + t.kind).join(",");
      if (tk !== w) fail("tok:" + s + ":" + tk);
    }
    // gh #75: a BLANK task "- [ ] " keeps its checkbox with the caret at the marker end (#46: a
    // collapsed caret at t.e reveals nothing)
    const bt = Ed.row(g, "- [ ] ", 0)._tok, bset = Ed.tokAt(bt, 6, 6).map(t => t.s + "-" + t.e + ":" + t.kind).join(",") || "-";
    if (bset !== "-") fail("rv75:" + bset);
    // gh #571, #784: same for a bullet or numbered item, blank or not; inside the marker it opens
    for (const [s, c, w] of [["- ", 2, "-"], ["\t1. ", 4, "-"], ["- a", 2, "-"], ["1. a", 3, "-"], ["- a", 1, "0-2:li"]]) {
      const v = Ed.tokAt(Ed.row(g, s, 0)._tok, c, c).map(t => t.s + "-" + t.e + ":" + t.kind).join(",") || "-";
      if (v !== w) fail("rv571:" + JSON.stringify(s) + ":" + v);
    }
    // and that caret has a RENDERED spot right of the checkbox: on a live CM6 view the DOM
    // selection at col 6 must have a client rect (not a display:none marker node, which WebKit
    // paints at the row start = LEFT of the box) whose left edge is >= the box's right edge.
    const c75 = Ed.caret75();
    if (c75) fail("dom75:" + c75);
    // theme DOM classes on a live CM6 view (#333 active line ...): "" = every case holds
    const thd = Ed.themeDom();
    if (thd) fail("thdom:" + thd);
    // R17.7 link destinations: balanced parens survive whole (CommonMark), a
    // backslash escape stays literal, whitespace is still not a link, an empty
    // destination still is, and a bare URL leaves the enclosing prose's ')' out.
    const dest = s => { const a = Ed.row(g, s, 0).querySelector("a.lt, a.ext"); return a ? a.dataset.url : null; };
    const dl = [["[w](https://e.example/wiki/Foo_(bar))", "https://e.example/wiki/Foo_(bar)"],
                ["[w](https://e.example/a)", "https://e.example/a"],
                ["[w]()", ""], ["[w](a\\)b)", "a\\)b"], ["[w](a b)", null], ["[w](a(b)", null],
                ["(see https://e.example/a) x", "https://e.example/a"],
                ["https://e.example/wiki/Foo_(bar) x", "https://e.example/wiki/Foo_(bar)"]];
    for (const [s, w] of dl) if (dest(s) !== w) fail("dest:" + s);
    // Home targets (M64-M68), checked on the model, not the DOM
    const hg = { view: { lines: ["- alpha", "\t- beta", "- [ ] alpha", "# Head", "plain", "> quoted", "1. one"] } };
    const hw = [2, 3, 6, 0, 0, 2, 3];
    for (let i = 0; i < hw.length; i++) if (Ed.homeCol(hg, i) !== hw[i]) fail("home:" + i);
    // horizontal steps walk RAW columns and cross line edges (M69-M71)
    const sg = { view: { lines: ["**b** x", "- y"] } };
    const sw = [[0, 2, true, "0.1"], [0, 0, true, "-"], [1, 0, true, "0.7"],
                [0, 7, false, "1.0"], [1, 3, false, "-"], [0, 0, false, "0.1"]];
    for (const [l, c, back, want] of sw) {
      const n = Ed.step(sg, l, c, back);
      if ((n ? n.l + "." + n.c : "-") !== want) fail("step:" + l + "." + c + (back ? "<" : ">"));
    }
    // #274: a step crosses a whole grapheme cluster. [text, col, back, want, seg]:
    // seg null = the code-point fallback (no Intl.Segmenter), which never splits a
    // surrogate pair; the cluster rows run only where the engine has a segmenter.
    const FP = "\u{1F926}‍♂️", FAM = "\u{1F468}‍\u{1F469}‍\u{1F467}";
    const gc = [["a\u{1F600}b", 3, true, 1, null], ["a\u{1F600}b", 1, false, 3, null],
                ["a\uD83Db", 2, true, 1, null], ["a\uDE00b", 1, false, 2, null],          // lone surrogates: one unit
                ["a" + FP + "b", 6, true, 5, null], ["ab", 0, true, 0, null], ["ab", 2, false, 2, null], ["", 0, false, 0, null]];
    if (Ed.gseg()) gc.push(
      ["a" + FP + "b", 6, true, 1], ["a" + FP + "b", 1, false, 6], ["a" + FP + "b", 3, true, 1], ["a" + FP + "b", 3, false, 6],
      ["x" + FAM, 9, true, 1], ["x" + FAM, 1, false, 9],
      ["\u{1F1E9}\u{1F1EA}\u{1F1EB}\u{1F1F7}", 8, true, 4], ["\u{1F1E9}\u{1F1EA}\u{1F1EB}\u{1F1F7}", 0, false, 4],
      ["\u{1F44D}\u{1F3FD}", 4, true, 0], ["éx", 0, false, 2], ["éx", 2, true, 0],
      ["ab", 0, true, 0], ["ab", 2, false, 2], ["ab", 1, false, 2],
      // #274 review: c - 1 is the HIGH half of a pair (a caret inside it): still that cluster's edge
      ["a\u{1F600}b", 2, true, 1], ["a" + FP + "b", 2, true, 1], ["x" + FAM, 8, true, 1]);
    for (const [t, c, back, want, seg] of gc)
      if (Ed.cluster(t, c, back, seg) !== want) fail("cluster:" + c + (back ? "<" : ">") + (seg === null ? "cp" : "") + ":" + t.length);
    // #274 Backspace stop [text, col, want, seg] (stock 1.13.7 oracle): a cluster goes whole unless it
    // carries a mark / skin-tone modifier, then from the last one; a surrogate pair whole on any engine
    const bd = [["a\u{1F600}b", 3, 1, null], ["a" + FP + "b", 6, 5, null], ["ab", 0, 0, null], ["", 0, 0, null], ["a\uDE00", 2, 1, null]];
    if (Ed.gseg()) bd.push(["a" + FP + "b", 6, 1], ["x" + FAM, 9, 1], ["a\u{1F1E9}\u{1F1EA}b", 5, 1],
      ["\u{1F1E9}\u{1F1EA}\u{1F1EB}\u{1F1F7}", 8, 4], ["a\u{1F44D}\u{1F3FD}b", 5, 3], ["a\u{1F44D}\u{1F3FD}b", 3, 1],
      ["a\u{1F600}b", 3, 1], ["ab", 1, 0],
      ["a\u2764\uFE0Fb", 3, 1], ["a\u{1F926}\u{1F3FD}\u200D\u2642\uFE0Fb", 8, 3], ["ae\u0301b", 3, 2],
      ["a1\uFE0F\u20E3b", 4, 3], ["a1\uFE0Fb", 3, 1], ["a\u{1F3F3}\uFE0F\u200D\u{1F308}b", 7, 1], ["ae\u0301\u0323b", 4, 3]);
    bd.push(["ae\u0301b", 3, 2, null], ["a\u{1F44D}\u{1F3FD}b", 5, 3, null]);   // fallback: one code point
    for (const [u, want] of [[0x1F3FB, true], [0x1F3FF, true], [0x0301, true], [0x20E3, true], [0xFE0F, false],
                             [0xFE00, false], [0x200D, false], [0x41, false], [0x1F44D, false]])
      if (Ed.isStop(u) !== want) fail("isStop:" + u.toString(16));
    // #274 review: Ed.inside [text, col, want "s,e" | "-", seg] — only a caret strictly inside a cluster
    const ia = [["a\u{1F600}b", 2, "1,3", null], ["a\u{1F600}b", 1, "-", null], ["a\u{1F600}b", 3, "-", null],
                ["a\u{1F600}b", 0, "-", null], ["a\u{1F600}b", 4, "-", null], ["", 0, "-", null], ["ab", 1, "-", null]];
    if (Ed.gseg()) ia.push(["a" + FP + "b", 3, "1,6"], ["a" + FP + "b", 2, "1,6"], ["a" + FP + "b", 5, "1,6"],
      ["a" + FP + "b", 1, "-"], ["a" + FP + "b", 6, "-"], ["x" + FAM, 4, "1,9"], ["aéb", 2, "1,3"], ["ab", 1, "-"]);
    for (const [t, c, want, seg] of ia) {
      const r = Ed.inside(t, c, seg);
      if ((r ? r.join(",") : "-") !== want) fail("inside:" + c + (seg === null ? "cp" : "") + ":" + t.length);
    }
    for (const [t, c, want, seg] of bd)
      if (Ed.backDel(t, c, seg) !== want) fail("backDel:" + c + (seg === null ? "cp" : "") + ":" + t.length);
    const eg2 = { view: { lines: ["a" + FP, "b"] } };
    const sw2 = Ed.gseg() ? [[1, 0, true, "0.6"], [0, 6, true, "0.1"], [0, 1, false, "0.6"], [0, 6, false, "1.0"], [0, 0, true, "-"], [1, 1, false, "-"]]
                          : [[1, 0, true, "0.6"], [0, 6, false, "1.0"], [0, 0, true, "-"], [1, 1, false, "-"]];
    for (const [l, c, back, want] of sw2) {
      const n = Ed.step(eg2, l, c, back);
      if ((n ? n.l + "." + n.c : "-") !== want) fail("step274:" + l + "." + c + (back ? "<" : ">"));
    }
    // R17.1 Enter / Shift+Enter, asserted on the MODEL (no DOM, no view): each
    // case is [before, caret l.c, op, after, caret l.c] straight off the MUST
    // list. `enter` is where list semantics live, so it is checked in-app on
    // every load — the smoke's byte assertions are the same claim end to end.
    const ec = [
      ["- alpha\n- beta", 0, 7, 0, "- alpha\n- \n- beta", 1, 2],                        // M1
      ["- alpha\n- beta", 0, 3, 0, "- a\n- lpha\n- beta", 1, 2],                        // M2
      ["- alpha", 0, 0, 0, "\n- alpha", 1, 0],                                          // M3
      ["1. one\n2. two\n3. three", 0, 6, 0, "1. one\n2. \n3. two\n4. three", 1, 3],     // M4 renumber
      ["1. one\n2. two", 1, 4, 0, "1. one\n2. t\n3. wo", 2, 3],                          // M6
      ["- [x] done", 0, 10, 0, "- [x] done\n- [ ] ", 1, 6],                              // M8 always unchecked
      ["1. [ ] a\n2. [ ] b", 0, 8, 0, "1. [ ] a\n2. [ ] \n3. [ ] b", 1, 7],          // #154 ordered task counts up
      ["01. [ ] a\n02. [ ] b", 0, 9, 0, "01. [ ] a\n2. [ ] \n3. [ ] b", 1, 7],        // #154 leading zero: no stray space
      ["- a\n  - b", 1, 5, 0, "- a\n  - b\n  - ", 2, 4],                                 // M11 indent verbatim
      ["1. a\n\t1. b\n2. c", 1, 5, 0, "1. a\n\t1. b\n\t2. \n2. c", 2, 4],                // M12 nested run
      ["- a\n\t- ", 1, 3, 0, "- a\n- ", 1, 2],                                           // M13 empty nested -> outdent
      ["1. a\n2. b\n\t1. x\n\t2. ", 3, 4, 0, "1. a\n2. b\n\t1. x\n3. ", 3, 3],         // #581 outdent continues parent
      ["1. a\n\t1. x\n\t2. \n2. c", 2, 4, 0, "1. a\n\t1. x\n2. \n3. c", 2, 3],         // #581 siblings step after it
      ["- a\n- ", 1, 2, 0, "- a\n", 1, 0],                                               // M14 empty -> drop marker
      ["- [ ] ", 0, 6, 0, "", 0, 0],                                                     // M16
      ["> quoted", 0, 8, 0, "> quoted\n> ", 1, 2],                                       // M18
      ["> ", 0, 2, 0, "\n", 1, 0],                                                       // M19 empty quote
      ["> - a", 0, 5, 0, "> - a\n> - ", 1, 4],                                           // M20 quote + list
      ["# Head", 0, 6, 0, "# Head\n", 1, 0],                                             // M21 headings never continue
      ["---", 0, 3, 0, "---\n", 1, 0],                                                   // M23
      ["- a\n  cont", 1, 6, 0, "- a\n  cont\n- ", 2, 2],                                 // M24 continuation line
      ["- alpha", 0, 7, 1, "- alpha\n  ", 1, 2],                                         // M26 soft break
    ];
    // rvtask R3: the shared status-byte op, Obsidian Q1/Q2/Q3 byte for byte
    const ft = [
      ["- [ ] a", "- [x] a"], ["- [x] a", "- [ ] a"], ["- [X] a", "- [ ] a"],
      ["- [/] a", "- [ ] a"], ["- [-] a", "- [ ] a"], ["- [>] a", "- [ ] a"], ["- [?] a", "- [ ] a"],
      ["- [ ] inner [ ] and  two  ", "- [x] inner [ ] and  two  "],
      ["    - [ ] n4", "    - [x] n4"], ["\t\t* [x] t", "\t\t* [ ] t"],
      ["> - [ ] q", "> - [x] q"], ["> > + [ ] qq", "> > + [x] qq"],
      ["1. [ ] one", "1. [x] one"], ["12) [x] t", "12) [ ] t"],
      ["[ ] bare", null], ["- plain [ ] x", null], ["text", null], ["- [] e", null],
    ];
    for (const [src, want] of ft) if (Ed.flipTask(src) !== want) fail("flip:" + src);
    const oa = Ed.after, on = Ed.snap;
    let cr = null;
    Ed.after = (gg, l, c) => { cr = { l, c }; };
    Ed.snap = () => {};
    try {
      for (const [src, l, c, op, want, wl, wc] of ec) {
        const eg = { view: { lines: src.split("\n") }, editor: {} };
        const cc = Math.min(c, eg.view.lines[l].length);
        cr = null;
        const es = { a: { l, c: cc }, b: { l, c: cc }, empty: true };
        if (op) Ed.softBreak(eg, es); else Ed.enter(eg, es);
        if (eg.view.lines.join("\n") !== want || !cr || cr.l !== wl || cr.c !== wc) fail("enter:" + src);
      }
      /* R17.2/R17.3/R17.4 on the MODEL: [before, l, c, op, after, l, c] straight
         off the MUST list. Where a MUST caret column exceeds the raw line length
         it is clamped (Obsidian counts a leading TAB as two columns; this engine
         counts raw characters — same caret, different unit). */
      const kc = [
        ["- a\n- b", 1, 3, "tab", "- a\n\t- b", 1, 4],                                   // M27
        ["- a\n- b", 0, 3, "tab", "\t- a\n- b", 0, 4],                                   // M28 first item too
        ["- a\n\t- b", 1, 4, "tab", "- a\n\t\t- b", 1, 5],                               // M29 unbounded
        ["- a\n\t- b", 1, 5, "stab", "- a\n- b", 1, 3],                                  // M30
        ["- a\n- b", 1, 3, "stab", "- a\n- b", 1, 3],                                    // M31 top level = no-op
        ["1. a\n2. b\n3. c", 1, 4, "tab", "1. a\n\t1. b\n2. c", 1, 5],                   // M32 restart + close up
        ["1. a\n\t1. b\n\t2. c", 1, 5, "stab", "1. a\n2. b\n\t1. c", 1, 4],              // M32 mirrored
        ["- alpha", 0, 2, "tab", "\t- alpha", 0, 3],                                     // M33 never a tab at the caret
        ["plain text", 0, 10, "tab", "\tplain text", 0, 11],                             // M34
        ["plain para", 0, 10, "stab", "plain para", 0, 10],                              // M87 no-op outside a list
        ["- a\n\t- b", 0, 3, "tab", "\t- a\n\t\t- b", 0, 4],                             // the sub-tree follows
        ["- a\n- b", 1, 0, "bs", "- a- b", 0, 3],                                        // M36 col0 JOINS
        ["- a\n\t- b", 1, 0, "bs", "- a\t- b", 0, 3],                                    // M37 nested joins too
        ["- a\n- b", 1, 2, "bs", "- a\n-b", 1, 1],                                       // M39 marker is text
        ["- a\n- ", 1, 2, "bs", "- a\n-", 1, 1],                                         // M40 empty item: no outdent
        ["- [ ] a", 0, 6, "bs", "- [ ]a", 0, 5],                                         // M41
        ["> a\n> b", 1, 0, "bs", "> a> b", 0, 3],                                        // M42
        ["1. one\n2. two", 1, 0, "bs", "1. one2. two", 0, 6],                            // M43 join wins
        ["- a\n- b", 0, 3, "del", "- a- b", 0, 3],                                       // M44 forward join
        ["- plain", 0, 7, "ctrl-l", "- [ ] plain", 0, 11],                               // M46
        ["- [ ] a", 0, 7, "ctrl-l", "- [x] a", 0, 7],                                    // M47
        ["- [x] a", 0, 7, "ctrl-l", "- [ ] a", 0, 7],                                    // M48
        ["para", 0, 4, "ctrl-l", "- [ ] para", 0, 10],                                   // M49
        ["- a\n\t- b", 1, 5, "ctrl-l", "- a\n\t- [ ] b", 1, 8],                          // M50
        ["1. a", 0, 4, "ctrl-l", "1. [ ] a", 0, 8],                                      // M51 ordered marker kept
        ["- [/] doing", 0, 11, "ctrl-l", "- [ ] doing", 0, 11],                          // #153 custom status resets
        ["- [>] a", 0, 7, "ctrl-l", "- [ ] a", 0, 7],                                    // #153
        // #274: Backspace / Delete remove a whole character, never one code unit of it
        ...(Ed.gseg() ? [
          ["a\u{1F926}‍♂️b", 0, 6, "bs", "ab", 0, 1],                     // ZWJ + VS16, 5 units
          ["a\u{1F926}‍♂️b", 0, 1, "del", "ab", 0, 1],
          ["\u{1F1E9}\u{1F1EA}\u{1F1EB}\u{1F1F7}", 0, 8, "bs", "\u{1F1E9}\u{1F1EA}", 0, 4], // one flag of two
          ["\u{1F44D}\u{1F3FD}!", 0, 0, "del", "!", 0, 0],                               // skin tone
          ["a\u{1F44D}\u{1F3FD}b", 0, 5, "bs", "a\u{1F44D}b", 0, 3],                     // Backspace: only the modifier (stock)
        ] : []),
        ["a\u{1F600}b", 0, 3, "bs", "ab", 0, 1],                                         // a surrogate pair, any engine
        ["a\u{1F600}b", 0, 1, "del", "ab", 0, 1],
        ["a\n\u{1F600}", 1, 0, "bs", "a\u{1F600}", 0, 1],                                // line join unchanged
        // #274 review (CodeAnt 4654882322): a caret INSIDE a cluster (editor API) removes the whole cluster
        ["a\u{1F600}b", 0, 2, "bs", "ab", 0, 1],                                         // inside a surrogate pair, any engine
        ["a\u{1F600}b", 0, 2, "del", "ab", 0, 1],
        ...(Ed.gseg() ? [
          ["a\u{1F926}‍♂️b", 0, 3, "bs", "ab", 0, 1],                     // inside the ZWJ sequence
          ["a\u{1F926}‍♂️b", 0, 3, "del", "ab", 0, 1],
          ["a\u{1F926}‍♂️b", 0, 5, "bs", "ab", 0, 1],                     // before the VS16
          ["x\u{1F468}‍\u{1F469}‍\u{1F467}y", 0, 4, "del", "xy", 0, 1],     // family
        ] : []),
      ];
      for (const [src, l, c, op, want, wl, wc] of kc) {
        const eg = { view: { lines: src.split("\n") }, editor: {} };
        const cc = Math.min(c, eg.view.lines[l].length);
        cr = null;
        const es = { a: { l, c: cc }, b: { l, c: cc }, empty: true };
        if (op === "tab") Ed.indent(eg, es, false);
        else if (op === "stab") Ed.indent(eg, es, true);
        else if (op === "bs") Ed.del(eg, es, false, false);
        else if (op === "del") Ed.del(eg, es, true, false);
        else Ed.toggleCheck(eg, es);
        if (eg.view.lines.join("\n") !== want || !cr || cr.l !== wl || cr.c !== wc) fail(op + ":" + src);
      }
      // M88/M89: a real SELECTION indents/outdents exactly the lines it covers,
      // and a trailing line touched only at col 0 is left alone.
      const sc = [
        ["- a\n- b\n- c", 0, 0, 2, 0, false, "\t- a\n\t- b\n- c"],                       // M88
        ["- a\n\t- b\n\t- c", 1, 0, 2, 4, true, "- a\n- b\n- c"],                        // M89
      ];
      for (const [src, al, ac, bl, bc, out, want] of sc) {
        const eg = { view: { lines: src.split("\n") }, editor: {} };
        cr = null;
        Ed.indent(eg, { a: { l: al, c: ac }, b: { l: bl, c: bc }, empty: false }, out);
        if (eg.view.lines.join("\n") !== want) fail("sel-tab:" + src);
      }
    } finally { Ed.after = oa; Ed.snap = on; }
    // #59 callouts: the Live Preview block scanner (which lines become ONE callout widget)
    // and the fold toggle. Ed.coScan missing = every case fails (develop has no callouts).
    const cs = [
      ["> [!note]\n> body", "0-1"], ["> [!NOTE] Title\n> a\n> b\nafter", "0-2"],
      ["> [!tip]+ open\n> x", "0-1"], ["> [!faq]- shut\n> x\n\n> [!bug]\n> y", "0-1,3-4"],
      ["> [!custom-type] t", "0-0"], ["> [!note] <img src=x onerror=alert(1)>", "0-0"],
      ["> plain quote\n> [!note] not a head", "-"], ["text [!note]", "-"], ["> [note]", "-"],
      ["```\n> [!note] in a fence\n```", "-"], ["> [!info]\n> > [!warning] nested\n> > deep", "0-2"],
      ["   > [!note] 3 spaces", "0-0"], ["    > [!note] 4 spaces = code", "-"]];
    for (const [s, w] of cs) {
      let got;
      try { got = Ed.coScan(s.split("\n")).map(([a, b]) => a + "-" + b).join(",") || "-"; } catch (_) { got = "throw"; }
      if (got !== w) fail("co:" + s);
    }
    try {
      const co = document.createElement("div");
      co.innerHTML = '<div class="callout is-collapsible is-collapsed" data-callout-fold="-"><div class="callout-title"><div class="callout-fold is-collapsed"></div></div><div class="callout-content"></div></div>';
      const c = co.firstChild, f = c.querySelector(".callout-fold");
      if (!Ed.coFold(c) || c.classList.contains("is-collapsed") || f.classList.contains("is-collapsed")) fail("co:fold-open");
      if (!Ed.coFold(c) || !c.classList.contains("is-collapsed") || !f.classList.contains("is-collapsed")) fail("co:fold-shut");
      c.classList.remove("is-collapsible");
      if (Ed.coFold(c)) fail("co:fold-nonfoldable");
    } catch (_) { fail("co:fold-throw"); }
    // pf-eddeco: Ed.blkAdvance == a fresh scan. 400 seeded edits (typing, block syntax, newlines,
    // deletes) on a note with callouts, tables, fences (list-indented, mermaid) and quotes; after each,
    // every cache it carried over must equal what the scanner computes from scratch on the new doc.
    const N = Ed.blkN, n0 = Object.assign({}, N), mm = window.Merm;
    try {
      if (!mm) window.Merm = {};   // Ed.cbMm scans only with the mermaid renderer loaded
      let doc = CMs.EditorState.create({ doc: ["# t", "plain text", "> [!note] head", "> body", "", "| a | b |", "|---|---|",
        "| 1 | 2 |", "", "- item", "  ```js", "  let x = 1;", "  ```", "", "```mermaid", "graph TD", "```", "> quote", "after",
        "~~~", "code ~ | >", "~~~", "1. one", "   text", "a `code` span ~x~", "end"].join("\n") }).doc;
      let s = 7;
      const rnd = k => { s = (s * 1103515245 + 12345) & 0x7fffffff; return s % k; };
      const ins = ["x", "y z", "|", ">", "`", "~", "-", "- ", "\n", "\n\n", "  ", "mermaid", "> [!tip] t", "---", "```", "``", "~~"];
      const J = x => JSON.stringify(x instanceof Set ? [...x].sort((p, q) => p - q) : x);
      const scans = [["co", "_coDoc", "_coOut", Ed.coBlocks], ["tb", "_tbDoc", "_tbOut", Ed.tblBlocks], ["cb", "_cbDoc", "_cbOut", Ed.cbFences],
                     ["mm", "_cbMmDoc", "_cbMmOut", Ed.cbMm], ["fr", "_frDoc", "_frOut", Ed.lpFenceRows]];
      let carried = 0;
      for (let i = 0; i < 400; i++) {
        for (const [, kd, , f] of scans) { Ed[kd] = null; f(doc); }
        const st = CMs.EditorState.create({ doc }), p = rnd(doc.length + 1), r = rnd(4);
        const ch = r === 0 ? { from: p, to: Math.min(doc.length, p + 1 + rnd(12)) } : { from: p, insert: ins[r === 1 ? rnd(ins.length) : rnd(3)] };
        const tr = st.update({ changes: ch });
        Ed.blkAdvance(tr);
        for (const [k, kd, ko, f] of scans) {
          if (Ed[kd] !== tr.state.doc) continue;
          carried++;
          const got = J(Ed[ko]); Ed[kd] = null;
          if (J(f(tr.state.doc)) !== got) { fail("blk:" + k + "@" + i); break; }
        }
        doc = tr.state.doc;
      }
      if (carried < 400) fail("blk:carried=" + carried);   // the neutral path must actually be taken
      // #474: a key on a blank line (flatkeys types on line 2 of "## h\n\n...") carries the fence cache;
      // one after a list item whose indented fence it would detach must not (and both = a fresh scan)
      for (const [lines, ln, want] of [[["## h", "", "p", "```js", "a", "```"], 2, true],
                                       [["- item", "", "  ```js", "  a", "  ```"], 2, false],
                                       [["- item", "", "  ```js", "  a", "  ```", "", "x"], 6, false],
                                       [["- item", "  ", "  ```js", "  a", "  ```"], 2, true]]) {
        const d0 = CMs.EditorState.create({ doc: lines.join("\n") }).doc;
        Ed._cbDoc = null; Ed.cbFences(d0);
        const tr = CMs.EditorState.create({ doc: d0 }).update({ changes: { from: d0.line(ln).to, insert: "x" } });
        Ed.blkAdvance(tr);
        if ((Ed._cbDoc === tr.state.doc) !== want) fail("blk:li474 " + lines[0] + "@" + ln + " carried=" + !want);
        if (Ed._cbDoc === tr.state.doc) { const got = J(Ed._cbOut); Ed._cbDoc = null; if (J(Ed.cbFences(tr.state.doc)) !== got) fail("blk:li474 " + ln + " differs"); }
      }
    } catch (e) { fail("blk:throw " + (e && e.message)); }
    finally { Object.assign(N, n0); if (!mm) delete window.Merm; }   // the test's own scans do not count in [blk:]
    return bad;
  },
  // gh #75 selfTest DOM case: a throwaway live-preview CM6 view holding one blank task, laid out
  // but invisible (opacity 0, no pointer events), caret put at the marker end (col 6). Reads the
  // DOM selection back the way the [crt:] census does. "" = the caret has a rect right of the box;
  // otherwise a short reason (nobox / nosel / hid = rect 0,0,0 / x<box right edge).
  caret75() {
    if (typeof CMv === "undefined" || typeof CMs === "undefined" || !document.body) return "nocm";
    const w = Ed.el("div", "lp");
    w.style.cssText = "position:fixed;left:0;top:0;width:480px;opacity:0;pointer-events:none;z-index:-1";
    const v = { lp: w }, g = { view: v, lp: w }, ae = document.activeElement;
    const cm = new CMv.EditorView({ state: CMs.EditorState.create({ doc: "- [ ] ", extensions: [Ed.lpExt(v, () => g)] }) });
    w.appendChild(cm.dom);
    document.body.appendChild(w);
    try {
      cm.focus();
      cm.dispatch({ selection: { anchor: 6 } });
      const box = cm.contentDOM.querySelector("input.tbox"), s = window.getSelection();
      if (!box) return "nobox";
      if (!s || !s.rangeCount || !s.focusNode || !cm.contentDOM.contains(s.focusNode)) return "nosel";
      const c = Ed.caretRect(s.focusNode, s.focusOffset);
      const R = Math.round, br = box.getBoundingClientRect().right;
      if (!c.left && !c.top && !c.height) return "hid";
      if (c.left < br - 0.5) return "x" + R(c.left) + "<" + R(br);
      return "";
    } catch (e) { return "err"; }
    finally {
      cm.destroy(); w.remove();
      if (ae && ae !== document.body && ae.isConnected && ae.focus) ae.focus(); else if (document.activeElement && document.activeElement.blur) document.activeElement.blur();
    }
  },
  // theme DOM selfTest case: a throwaway, invisible live-preview CM6 view; reads back the line classes stock 1.13.7's
  // DOM carries and theme selectors key on. "" = all hold, else a short token-safe reason.
  //   #333 the caret line, and ONLY it, is .cm-line.cm-active (stock: "cm-line cm-active"); it follows the caret
  //   #319 the editor root is .cm-s-obsidian; a top-level "# " line, and only it, is .HyperMD-header + .HyperMD-header-N
  //   #324 a live-preview callout widget's p/ul/ol/... carry --p-spacing block margins (a list item's p does not)
  themeDom() {
    if (typeof CMv === "undefined" || typeof CMs === "undefined" || !document.body) return "nocm";
    const w = Ed.el("div", "lp");
    w.style.cssText = "position:fixed;left:0;top:0;width:480px;opacity:0;pointer-events:none;z-index:-1";
    const v = { lp: w }, g = { view: v, lp: w };
    const doc = "alpha\nbeta\n# Head\ngamma";
    const cm = new CMv.EditorView({ state: CMs.EditorState.create({ doc, extensions: [Ed.lpExt(v, () => g)] }) });
    w.appendChild(cm.dom);
    document.body.appendChild(w);
    const lines = () => [...cm.contentDOM.querySelectorAll(":scope > .cm-line")];
    const act = () => lines().map((e, i) => e.classList.contains("cm-active") ? i : -1).filter(i => i >= 0).join(".") || "none";
    try {
      if (lines().length !== 4) return "rows" + lines().length;
      // #324: a live-preview callout widget (stock DOM div.cm-embed-block.markdown-rendered.cm-callout) spaces its
      // blocks by --p-spacing like the reading view; a list item's p, a plain LP row and the widget root stay 0
      const co = Ed.el("div", "cm-embed-block markdown-rendered cm-callout"), pr = Ed.el("div", "");
      co.innerHTML = '<div class="callout" data-callout="note"><div class="callout-title"><div class="callout-title-inner">N</div></div>' +
        '<div class="callout-content"><p>a</p><p>b</p><ul><li><p>c</p></li></ul></div></div>';
      pr.style.marginTop = "var(--p-spacing)";
      w.appendChild(co); w.appendChild(pr);
      const mt = e => getComputedStyle(e).marginTop, mb = e => getComputedStyle(e).marginBottom;
      const ps = mt(pr), cp = co.querySelectorAll("p");
      if (!ps || ps === "0px") return "cosp:" + ps;
      if (mt(cp[0]) !== ps || mb(cp[1]) !== ps) return "cop:" + mt(cp[0]) + "-" + ps;
      if (mt(co.querySelector("ul")) !== ps) return "coul";
      if (mt(cp[2]) !== "0px") return "colip";                       // negatives
      if (mt(co) !== "0px" || mt(lines()[0]) !== "0px") return "coneg";
      // #319: the editor root is .cm-s-obsidian; ONLY the heading line is .HyperMD-header + .HyperMD-header-1
      if (!cm.dom.classList.contains(Ed.EDITOR_ROOT)) return "root";
      const hd = lines().map((e, i) => e.classList.contains("HyperMD-header") ? i + ":" + [...e.classList].filter(c => /^HyperMD-header-\d$/.test(c)).join("") : "").filter(Boolean).join(".");
      if (hd !== "2:HyperMD-header-1") return "hdr:" + (hd || "none");
      for (const [s, n] of [["###### six", "6"]]) if (!Ed.row(g, s, 0).classList.contains("HyperMD-header-" + n)) return "hdr" + n;
      for (const s of ["> # quoted", "  # indented", "#nospace", "####### seven", "plain"])   // negatives: not a heading LINE
        if (/HyperMD-header/.test(Ed.row(g, s, 0).className)) return "hdrneg";
      cm.dispatch({ selection: { anchor: 8 } });                    // "be|ta" -> line 1
      if (act() !== "1") return "act1:" + act();
      if (!lines()[1].classList.contains("cur")) return "cur1";
      cm.dispatch({ selection: { anchor: doc.length } });           // end of "gamma" -> line 3; line 1 drops it
      if (act() !== "3") return "act3:" + act();
      cm.dispatch({ selection: { anchor: 1, head: 8 } });           // a range alpha..beta: the HEAD's line only
      if (act() !== "1") return "acth:" + act();
      return "";
    } catch (e) { return "err"; }
    finally { cm.destroy(); w.remove(); }
  },
};

/* ---------- fold-heading: pure section logic (RECON R3, DESIGN D1/D4) ----------
   Ed.hfLevels(lines) -> per line its ATX heading level 1..6, 0 = not a heading. Lines inside a
   ``` / ~~~ fence or the leading frontmatter block are never headings (a "# comment" in a code
   block must not open a section). Ed.hfRange(lines, i, lv?) -> [i, end] = the heading line and the
   last line it folds: everything after it up to (not including) the next heading of the SAME OR
   HIGHER level (#-count <= own), or EOF. null = line i is no heading or has nothing under it.
   Nested headings fall inside the range and keep their own fold state. Pure: no DOM, no CM6. */
Ed.HF_ATX = /^ {0,3}(#{1,6})(?:[ \t]|$)/;
Ed.HF_FENCE = /^ {0,3}(`{3,}|~{3,})/;
Ed.hfLevels = function (lines) {
  const n = lines.length, lv = new Array(n).fill(0);
  let i = 0;
  if (n && /^---[ \t]*$/.test(lines[0])) {          // frontmatter: only when it closes
    let j = 1;
    while (j < n && !/^(---|\.\.\.)[ \t]*$/.test(lines[j])) j++;
    if (j < n) i = j + 1;
  }
  let fence = null;                                  // the opening run: ch + length
  for (; i < n; i++) {
    const s = String(lines[i]);
    const f = Ed.HF_FENCE.exec(s);
    if (fence) {
      if (f && f[1][0] === fence[0] && f[1].length >= fence.length && /^[`~]+[ \t]*$/.test(s.trim())) fence = null;
      continue;
    }
    if (f && !(f[1][0] === "`" && s.slice(f.index + f[0].length).includes("`"))) { fence = f[1]; continue; }
    const h = Ed.HF_ATX.exec(s);
    if (h) lv[i] = h[1].length;
  }
  return lv;
};
Ed.hfRange = function (lines, i, lv) {
  lv = lv || Ed.hfLevels(lines);
  const k = lv[i];
  if (!k) return null;
  let j = i + 1;
  while (j < lv.length && !(lv[j] && lv[j] <= k)) j++;
  return j - 1 > i ? [i, j - 1] : null;
};
/* fold record (DESIGN D4): app-local, ls key "<vaultId>-fold-heading" = { "<vault path>": [heading
   line numbers, ascending] }. Ed.hfClean validates what ls_get returned (any JSON) -> a Map of only
   string paths with non-empty arrays of unique non-negative integers; anything else is dropped.
   Ed.hfRec is the inverse for ls_set: paths sorted, empty entries left out. */
Ed.HF_MAX = 5000;                                    // records kept (oldest-inserted dropped first)
Ed.hfClean = function (v) {
  const m = new Map();
  if (!v || typeof v !== "object" || Array.isArray(v)) return m;
  for (const p of Object.keys(v)) {
    const a = v[p];
    if (!p || !Array.isArray(a)) continue;
    const ok = [...new Set(a.filter(x => Number.isInteger(x) && x >= 0))].sort((x, y) => x - y);
    if (ok.length) m.set(p, ok);
  }
  return m;
};
Ed.hfRec = function (m) {
  const o = Object.create(null), keys = [...m.keys()];   // null proto: a note named __proto__ stays a plain key
  for (const p of keys.slice(Math.max(0, keys.length - Ed.HF_MAX)).sort()) {
    const a = m.get(p);
    if (Array.isArray(a) && a.length) o[p] = [...new Set(a)].sort((x, y) => x - y);
  }
  return o;
};

/* ---------- fold-heading: the CM6 wiring (RECON R1 R2 R4 R6 R8, DESIGN D2/D3/D7) ----------
   Live Preview and Source share this one view, so both get it. Everything lives in ONE per-view
   Compartment Ed.FH (made on the first mount, like Ed.CS_COMP): Ed.setFoldHeading(false) swaps it
   to [] on every mounted view, which drops the fold state field too, so no section stays hidden with
   no arrow to reveal it (R4); the app-local record is kept and re-applied when it is turned back on.
     - foldService: a heading line folds Ed.hfRange (R3); also what CM6's foldCode/foldAll use.
     - codeFolding: the fold state; its placeholder is our "…" button after a folded heading (R2),
       a click on it unfolds. A selection moved into a fold unfolds it (CM6's own rule, R8).
     - a ViewPlugin draws a <button class="hfold"> at the start of every heading line that has
       something to fold: aria-expanded + aria-label, tabindex 0, Enter/Space toggle; CSS hides it
       until the line is hovered, a folded one always shows (R1 R2). Built with createElement only:
       no note text ever reaches the DOM through it.
     - every change of the fold state is written back through Ed.hfIO.put (main.js hfPut: the
       per-note list of folded heading lines, app-local, R7). */
Ed.FH_ON = true;                          // app.json foldHeading (default true, R4); main.js sets it at vault load
Ed.FH = null;
Ed._hfExt = null;
Ed.hfIO = null;                           // main.js: { get(path) -> [lines], put(path, [lines]) }
Ed.HF_LV = new WeakMap();                 // CM6 Text -> Ed.hfLevels of it (a doc is immutable: one pass per doc)
Ed.hfLv = function (doc) {
  let lv = Ed.HF_LV.get(doc);
  if (!lv) {
    const L = [];
    for (const it = doc.iterLines(); !it.next().done;) L.push(it.value);
    lv = Ed.hfLevels(L);
    Ed.HF_LV.set(doc, lv);
  }
  return lv;
};
/* flat-keys (#474) budget: a keystroke must not rescan the note. One change whose old AND new lines carry
   no heading / fence / frontmatter marker cannot move any level: the new doc's levels are the old ones with
   the touched lines (all 0) spliced to the new line count. Anything else falls back to Ed.hfLv's full pass. */
Ed.HF_MARK = /^ {0,3}(#|`{3}|~{3})|^(---|\.\.\.)/;
Ed.hfLvStep = function (u) {
  const A = u.startState.doc, B = u.state.doc, old = Ed.HF_LV.get(A);
  if (!old || Ed.HF_LV.has(B)) return;
  let ch = null, n = 0;
  u.changes.iterChangedRanges((fa, ta, fb, tb) => { n++; ch = [fa, ta, fb, tb]; });
  if (n !== 1) return;
  const a0 = A.lineAt(ch[0]).number, a1 = A.lineAt(ch[1]).number, b0 = B.lineAt(ch[2]).number, b1 = B.lineAt(ch[3]).number;
  for (let l = a0; l <= a1; l++) if (Ed.HF_MARK.test(A.line(l).text)) return;
  for (let l = b0; l <= b1; l++) if (Ed.HF_MARK.test(B.line(l).text)) return;
  Ed.HF_LV.set(B, old.slice(0, a0 - 1).concat(new Array(b1 - b0 + 1).fill(0), old.slice(a1)));
};
Ed.hfHas = (lv, i) => !!lv[i] && i + 1 < lv.length && !(lv[i + 1] && lv[i + 1] <= lv[i]);   // == Ed.hfRange(.., i) != null, O(1)
Ed.hfSpan = function (state, i) {         // 0-based heading line -> the CM6 fold range {from, to}, or null
  const lv = Ed.hfLv(state.doc), r = Number.isInteger(i) && i >= 0 && i < lv.length ? Ed.hfRange(null, i, lv) : null;
  if (!r) return null;
  const d = state.doc;
  return { from: d.line(r[0] + 1).to, to: d.line(r[1] + 1).to };
};
Ed.hfFolded = function (state, from) {    // the fold that starts at `from` (a heading line's end), or null
  const CMl = CM6["@codemirror/language"];
  let hit = null;
  CMl.foldedRanges(state).between(from, from, (a, b) => { if (a === from) { hit = { from: a, to: b }; return false; } });
  return hit;
};
Ed.hfLines = function (state) {            // the folded heading lines (0-based, ascending)
  const CMl = CM6["@codemirror/language"], out = [], d = state.doc;
  if (state.field(CMl.foldState, false) === undefined) return out;
  CMl.foldedRanges(state).between(0, d.length, a => { out.push(d.lineAt(a).number - 1); });
  return [...new Set(out)].sort((x, y) => x - y);
};
Ed.hfToggle = function (view, i, want) {   // fold / unfold heading line i; want: true fold, false unfold, undefined flip
  const CMl = CM6["@codemirror/language"], st = view.state, sp = Ed.hfSpan(st, i);
  if (!sp || st.field(CMl.foldState, false) === undefined) return false;
  const f = Ed.hfFolded(st, sp.from);
  if (want === undefined) want = !f;
  if (!want) { if (!f) return false; view.dispatch({ effects: CMl.unfoldEffect.of(f) }); return true; }
  if (f) return false;
  const h = st.selection.main.head, tr = { effects: CMl.foldEffect.of(sp) };
  if (h > sp.from && h <= sp.to) tr.selection = { anchor: sp.from };   // the caret would be hidden: park it on the heading
  view.dispatch(tr);
  return true;
};
Ed.hfTx = (id, en) => window.I18N && I18N.tk ? I18N.tk(id, en) : en;
Ed.hfBuild = function () {
  const CMl = CM6["@codemirror/language"];
  class Arrow extends CMv.WidgetType {
    constructor(open) { super(); this.open = open; }
    eq(o) { return o.open === this.open; }
    toDOM(view) {
      const b = document.createElement("button"), lab = this.open ? Ed.hfTx("edfold-fold", "Fold heading") : Ed.hfTx("edfold-unfold", "Unfold heading");
      b.type = "button";
      b.className = this.open ? "hfold" : "hfold is-folded";
      b.tabIndex = 0;
      b.setAttribute("aria-expanded", this.open ? "true" : "false");
      b.setAttribute("aria-label", lab);
      b.title = lab;
      const go = e => {
        e.preventDefault(); e.stopPropagation();
        let p; try { p = view.posAtDOM(b); } catch (x) { return; }
        Ed.hfToggle(view, view.state.doc.lineAt(p).number - 1);
      };
      b.addEventListener("mousedown", e => e.preventDefault());   // the editor keeps focus + selection
      b.addEventListener("click", go);
      b.addEventListener("keydown", e => { if (e.key === "Enter" || e.key === " ") go(e); });
      return b;
    }
    ignoreEvent() { return true; }
  }
  const deco = view => {
    const st = view.state, d = st.doc, lv = Ed.hfLv(d), B = new CMs.RangeSetBuilder();
    let last = -1;
    for (const { from, to } of view.visibleRanges) {
      for (let p = from; p <= to;) {
        const ln = d.lineAt(p), i = ln.number - 1;
        if (i > last && ln.from >= from && Ed.hfHas(lv, i))
          B.add(ln.from, ln.from, CMv.Decoration.widget({ widget: new Arrow(!Ed.hfFolded(st, ln.to)), side: -1 }));
        last = Math.max(last, i);
        p = ln.to + 1;
      }
    }
    return B.finish();
  };
  const plug = CMv.ViewPlugin.fromClass(class {
    constructor(view) { this.decorations = deco(view); }
    update(u) {
      const fs = u.startState.field(CMl.foldState, false) !== u.state.field(CMl.foldState, false);
      if (u.docChanged) Ed.hfLvStep(u);
      if (u.docChanged || u.viewportChanged || fs) this.decorations = deco(u.view);
      if (fs) Ed.hfSave(u.view);
    }
  }, { decorations: p => p.decorations });
  return [
    CMl.codeFolding({
      placeholderDOM(view, onclick) {
        const b = document.createElement("button"), lab = Ed.hfTx("edfold-folded", "Folded section, click to unfold");
        b.type = "button"; b.className = "hfold-more"; b.textContent = "…";
        b.setAttribute("aria-expanded", "false");   // PR #610 review: same disclosure state as the folded heading arrow
        b.setAttribute("aria-label", lab); b.title = lab;
        b.addEventListener("mousedown", e => e.preventDefault());
        b.addEventListener("click", onclick);
        return b;
      },
    }),
    CMl.foldService.of((state, from) => Ed.hfSpan(state, state.doc.lineAt(from).number - 1)),
    plug,
  ];
};
Ed.hfExt = () => Ed.FH_ON ? (Ed._hfExt || (Ed._hfExt = Ed.hfBuild())) : [];
Ed.fhMountExt = function () {             // -> the compartment every Ed.mount view carries (and every fresh state)
  if (!Ed.FH) Ed.FH = new CMs.Compartment();
  return Ed.FH.of(Ed.hfExt());
};
Ed.hfSave = function (view) {             // fold state changed -> the app-local record of this view's note
  const v = view._osv;
  if (!v || !v.name || !Ed.hfIO || !Ed.FH_ON) return;
  Ed.hfIO.put(v.name, Ed.hfLines(view.state));
};
Ed.hfRestore = function (v) {              // note (re)loaded into v: fold its recorded headings (R7)
  const view = v && v.cm, CMl = CM6["@codemirror/language"];
  if (!view || !v.name || !Ed.hfIO || !Ed.FH_ON || view.state.field(CMl.foldState, false) === undefined) return;
  const sp = Ed.hfIO.get(v.name).map(i => Ed.hfSpan(view.state, i)).filter(Boolean);
  if (sp.length) view.dispatch({ effects: sp.map(s => CMl.foldEffect.of(s)) });
};
Ed.setFoldHeading = function (on) {       // the Settings toggle, live on every mounted view (split panes, background tabs)
  on = on !== false;
  if (on === Ed.FH_ON) return;
  Ed.FH_ON = on;
  if (Ed.onFoldHeading) try { Ed.onFoldHeading(on); } catch (e) { console.error("[fold-heading]", e); }   // main.js: Reading view arrows
  if (!Ed.FH) return;
  for (const view of Ed._csViews) {
    view.dispatch({ effects: Ed.FH.reconfigure(Ed.hfExt()) });
    if (on && view._osv) Ed.hfRestore(view._osv);
  }
};
/* census token (test/dev probe only, ui/census.js; gate phase foldhead):
   [hfold:on=<0|1>|ed=<line><E|C>@x,y;...|eh=<folded ranges>|rv=<line><E|C>@x,y;...|rh=<hidden blocks>]
   line = 0-based source line of the heading, E = expanded, C = collapsed, x,y = painted arrow centre
   (client px). Read off the DOM of the focused pane only; numbers only, never note text. */
/*#census-fn*/
Ed.hfTok = function () {
  const P = document.querySelector("#main .pane.focused") || document.querySelector("#main .pane");
  if (!P) return " [hfold:on=" + (Ed.FH_ON ? 1 : 0) + "]";
  const vis = e => e.getClientRects().length > 0, xy = e => { const r = e.getBoundingClientRect(); return Math.round(r.x + r.width / 2) + "," + Math.round(r.y + r.height / 2); };
  const ed = [], rv = [];
  let eh = 0;
  for (const c of P.querySelectorAll(".cm-editor")) {
    if (!vis(c)) continue;
    let view = null; try { view = CMv.EditorView.findFromDOM(c); } catch (e) { view = null; }
    if (!view) continue;
    const CMl = CM6["@codemirror/language"], fs = view.state.field(CMl.foldState, false);
    if (fs) fs.between(0, view.state.doc.length, () => { eh++; });
    for (const b of c.querySelectorAll("button.hfold")) {
      let ln = -1; try { ln = view.state.doc.lineAt(view.posAtDOM(b)).number - 1; } catch (e) { ln = -1; }
      ed.push(ln + (b.classList.contains("is-folded") ? "C" : "E") + "@" + xy(b));
    }
  }
  let rh = 0;
  for (const p of P.querySelectorAll(".preview")) {
    if (!vis(p)) continue;
    rh += p.querySelectorAll(":scope > .hf-hid").length;
    for (const b of p.querySelectorAll(":scope > * > button.hfold")) rv.push((b.dataset.hfl | 0) + (b.classList.contains("is-folded") ? "C" : "E") + "@" + xy(b));
  }
  return " [hfold:on=" + (Ed.FH_ON ? 1 : 0) + "|ed=" + ed.join(";") + "|eh=" + eh + "|rv=" + rv.join(";") + "|rh=" + rh + "]";
};
/* fold-heading commands (RECON R5): "Fold more" / "Fold less" act on the section that contains the text
   cursor, the innermost one still in the other state, so repeating "Fold more" climbs to the parent
   heading (the first fold parks the caret on its heading, which is inside the parent's section).
   Upward walk with m = the lowest level met between j and the caret line: heading j contains the caret
   iff j is the caret line or lv[j] < m. O(caret line), no hfRange rescans. */
Ed.hfStep = function (view, want) {
  const CMl = CM6["@codemirror/language"], st = view.state;
  if (!Ed.FH_ON || st.field(CMl.foldState, false) === undefined) return false;
  const lv = Ed.hfLv(st.doc), cur = st.doc.lineAt(st.selection.main.head).number - 1;
  let m = Infinity;
  for (let j = cur; j >= 0 && m > 1; j--) {
    const k = lv[j];
    if (!k) continue;
    if ((j === cur || k < m) && Ed.hfHas(lv, j)) {
      const sp = Ed.hfSpan(st, j);
      if (sp && !!Ed.hfFolded(st, sp.from) !== want) return Ed.hfToggle(view, j, want);
    }
    m = Math.min(m, k);
  }
  return false;
};
Ed.hfAllLines = lv => { const a = []; for (let i = 0; i < lv.length; i++) if (Ed.hfHas(lv, i)) a.push(i); return a; };
/* "Fold all headings and lists" / "Unfold all headings and lists" (R5; lists are not foldable here, so
   headings only). One transaction; a caret that fold-all would hide is parked on the OUTERMOST folded
   heading around it (the smallest `from` whose span holds it). */
Ed.hfAll = function (view, want) {
  const CMl = CM6["@codemirror/language"], st = view.state, d = st.doc;
  if (!Ed.FH_ON || st.field(CMl.foldState, false) === undefined) return false;
  const ef = [], tr = {};
  if (!want) {
    CMl.foldedRanges(st).between(0, d.length, (a, b) => { ef.push(CMl.unfoldEffect.of({ from: a, to: b })); });
  } else {
    const h = st.selection.main.head;
    let park = -1;
    for (const i of Ed.hfAllLines(Ed.hfLv(d))) {
      const sp = Ed.hfSpan(st, i);
      if (!sp) continue;
      if (park < 0 && h > sp.from && h <= sp.to) park = sp.from;
      if (!Ed.hfFolded(st, sp.from)) ef.push(CMl.foldEffect.of(sp));
    }
    if (park >= 0) tr.selection = { anchor: park };
  }
  if (!ef.length) return false;
  tr.effects = ef;
  view.dispatch(tr);
  return true;
};

/* ---------- textarea-shaped view of the model ----------
   The [[ autocomplete (acContext/acInsert) and the palette's format commands
   (edEdit: bold/italic/highlight...) were written against a <textarea>. They
   keep working through this shim: reads are model reads, writes go back
   through the model + a full patch, so nothing edits the DOM directly. */
/* pf-edsync: built per keystroke (showAc -> acContext), so nothing here is O(note) until a caller
   really reads .value: the selection comes straight from the CM6 offsets, the text is materialised lazily,
   and lineBefore() hands acContext the caret line's text up to the caret (an unclosed [[ never spans lines). */
Ed.field = function (g) {
  const cm = Ed.cm(g);
  let ss = 0, se = 0;
  if (cm) { const r = cm.state.selection.main; ss = r.from; se = r.to; }
  else {
    const L = Ed.lines(g), s = Ed.sel(g) || { a: { l: 0, c: 0 }, b: { l: 0, c: 0 } };
    const off = p => { let o = 0; for (let i = 0; i < p.l && i < L.length; i++) o += L[i].length + 1; return o + p.c; };
    ss = off(s.a); se = off(s.b);
  }
  const f = {
    _v: null,
    selectionStart: ss, selectionEnd: se,
    get value() { if (f._v == null) f._v = Ed.text(g); return f._v; },
    lineBefore() {
      if (!cm || f._v != null) return null;
      const ln = cm.state.doc.lineAt(f.selectionStart);
      return { from: ln.from, text: ln.text.slice(0, f.selectionStart - ln.from) };
    },
    set value(t) { f._v = t; Ed.setAll(g, t); },
    // #160: keep the END too, like a textarea — edEdit/edWrap hand back the wrapped text's range and
    // stock 1.13.7 leaves it selected (Toggle bold on 'word' -> '**word**', 'word' still selected),
    // so a second toggle unwraps instead of inserting new markers at a caret
    setSelectionRange(a, b) {
      const cm = Ed.cm(g);
      if (!cm || b == null || b === a) return Ed.placeOffset(g, a);
      const n = cm.state.doc.length, k = o => Math.max(0, Math.min(o, n));
      cm.dispatch({ selection: { anchor: k(a), head: k(b) } });
      if (!cm.hasFocus) cm.focus();
      Ed.mark(g, Ed.focusPos(g).l);
    },
    dispatchEvent() { if (typeof scheduleSave === "function") scheduleSave(g); },
    focus() { g.lp.focus({ preventScroll: true }); },
  };
  return f;
};
/* #241: re-add the DOM caret range after a user edit (see mount) so WebKitGTK
   repaints the native caret at its new rect and restarts the blink, as stock does
   after every edit. Only for a focused, non-composing view with an empty
   selection whose DOM selection already sits inside this editor. */
Ed.caretRepaint = function (u) {
  // a USER edit: CM6 input.* / delete.* and the editor's own keys (os.backspace, os.enter, ...)
  if (!u.docChanged || !u.transactions.some(t => t.annotation(CMs.Transaction.userEvent) != null)) return;
  const view = u.view;
  if (!view.hasFocus || view.composing || !view.state.selection.main.empty) return;
  const sel = view.root.getSelection ? view.root.getSelection() : document.getSelection();
  if (!sel || sel.rangeCount !== 1 || !sel.isCollapsed || !view.contentDOM.contains(sel.anchorNode)) return;
  let r = sel.getRangeAt(0).cloneRange();
  const t = Ed.flexCaret(r.startContainer, r.startOffset) || Ed.tcarCaret(r.startContainer);
  if (t) { r = document.createRange(); r.setStart(t.node, t.off); r.collapse(true); }
  sel.removeAllRanges(); sel.addRange(r);
  /* the #75 re-place has to win AFTER the update cycle too: a typed space comes through nbspFix (#424),
     whose own dispatch runs inside CM's DOM-change readout, and @codemirror/view 6.44 then leaves the
     DOM caret in the hidden mk once this listener has run (k5/k6 on a35fd3a: [crt:hid] 0.5 s later) */
  requestAnimationFrame(() => Ed.tcarFix(view)); setTimeout(() => Ed.tcarFix(view), 150);
};
/* #538: Appearance > Font "Cursor style" — the 7 DECSCUSR shapes. 0 Default = NOTHING here: no layer,
   the native WebKit caret this editor always painted (above), byte-identical behaviour. 1..6 = a
   cursor-ONLY CodeMirror layer (CMv.layer, like drawSelection's cursor layer but without replacing
   the native selection painting) in a per-view Compartment, swapped live on every open view
   (split panes included) by Ed.setCaretStyle; the native caret is hidden on that view only
   (.cm-editor.os-cst, style.css). The marker is computed in CM's own measure phase from two
   coordsAtPos reads at the main head (no layout pass of our own per keystroke):
     block     the grapheme under the head (findClusterBreak: a CJK glyph / surrogate pair / combining
               sequence is ONE cell of its real advance; RTL: min + |dx| of the two edges), line end
               or a zero-width (hidden-markup) cell = defaultCharacterWidth; translucent caret colour
               on top, so the glyph under it stays readable (theme colours, light + dark)
     underline the same width, 2px at the bottom of the caret's line fragment
     bar       2px wide, the caret's full height (the Default native caret is ~1px)
   Blinking = a CSS animation on the layer, restarted on every selection change (the animation-name
   flip CM uses); steady = none. Hidden while the editor has no focus, like the native caret.
   prefers-reduced-motion is NOT applied: the user picks blinking explicitly and a steady twin of
   every shape exists. Census [cst:] (Ed.cstTok, gate phase caretstyle). */
Ed.CS_KIND = ["native", "block", "block", "underline", "underline", "bar", "bar"];
Ed.CSTYLE = 0;
Ed.CS_COMP = null;                        // the Compartment + tracker are made on the first mount (CMs/CMv load later in this file)
Ed._csViews = new Set();
Ed._csExt = [];
Ed.csCell = function (view, head) {        // [left, right] x of the grapheme at head, or null (line end / no box)
  const line = view.state.doc.lineAt(head);
  if (head >= line.to) return null;
  const next = line.from + CMs.findClusterBreak(line.text, head - line.from);
  const a = view.coordsAtPos(head, 1), b = view.coordsAtPos(next, -1);
  if (!a || !b || Math.abs(a.top - b.top) > 1) return null;
  const l = Math.min(a.left, b.left), w = Math.abs(b.left - a.left);
  return w >= 1 ? [l, l + w] : null;
};
Ed.csExt = function (n) {
  if (!n) return [];
  if (Ed._csExt[n]) return Ed._csExt[n];
  const kind = Ed.CS_KIND[n], blink = n % 2 === 1, cls = "os-caret os-caret-" + kind;
  const layer = CMv.layer({
    above: true,
    class: "os-caret-layer",                // ONE token: CM does dom.classList.add(class), a space would throw
    mount(dom) { dom.classList.add(blink ? "os-caret-blink" : "os-caret-steady"); },
    markers(view) {
      const sel = view.state.selection.main, head = sel.head, as = sel.empty ? sel.assoc || 1 : (head > sel.anchor ? -1 : 1);
      const m = CMv.RectangleMarker.forRange(view, cls, CMs.EditorSelection.cursor(head, as))[0];
      if (!m) return [];
      if (kind === "bar") return [new CMv.RectangleMarker(cls, m.left, m.top, 2, m.height)];
      const p = view.coordsAtPos(head, as);
      if (!p) return [];
      const bx = p.left - m.left, by = p.top - m.top;     // the layer's origin in client coords
      const c = Ed.csCell(view, head);
      const left = c ? c[0] - bx : m.left, w = c ? c[1] - c[0] : view.defaultCharacterWidth;
      return kind === "block" ? [new CMv.RectangleMarker(cls, left, m.top, w, m.height)]
                              : [new CMv.RectangleMarker(cls, left, p.bottom - by - 2, w, 2)];
    },
    update(u, dom) {
      if (blink && u.transactions.some(t => t.selection))
        dom.style.animationName = dom.style.animationName === "os-cblink" ? "os-cblink2" : "os-cblink";
      return u.docChanged || u.selectionSet;
    },
  });
  return (Ed._csExt[n] = [layer, CMv.EditorView.editorAttributes.of({ class: "os-cst" })]);
};
// every editor view mounted here registers itself, so a pick reaches ALL of them (split panes, background tabs)
Ed.csMountExt = function () {               // -> the two extensions every Ed.mount view carries
  if (!Ed.CS_COMP) { Ed.CS_COMP = new CMs.Compartment(); Ed.csTrack = CMv.ViewPlugin.define(view => { Ed._csViews.add(view); return { destroy() { Ed._csViews.delete(view); } }; }); }
  return [Ed.csTrack, Ed.CS_COMP.of(Ed.csExt(Ed.CSTYLE))];
};
Ed.setCaretStyle = function (n) {
  n = Number.isInteger(n) && n >= 0 && n <= 6 ? n : 0;   // unknown -> Default (themefs::caret_style does the same)
  if (n === Ed.CSTYLE) return;
  Ed.CSTYLE = n;
  for (const view of Ed._csViews) view.dispatch({ effects: Ed.CS_COMP.reconfigure(Ed.csExt(n)) });
};
/* ---- #657 Vim key bindings: Settings > Editor > Advanced, the vault's app.json "vimMode" (default off,
   main.rs vim_mode; ui/main.js vimRead/vimCtl call Ed.setVim). Engine = @replit/codemirror-vim, vendored
   in cm6.js (window.__osModules). Every mounted view carries ONE compartment Ed.VIMC (empty while off);
   Ed.setVim swaps it on every view (split panes, background tabs) without a reload. Prec.highest: vim
   must see a keydown before our own keymap (Ed.onKey) and the plugin keymaps, so i / Esc / dd never
   reach them in normal mode. */
Ed.VIM_ON = false;
Ed.VIMC = null;
Ed.vimMod = () => (window.__osModules && window.__osModules["@replit/codemirror-vim"]) || null;
Ed.vimExt = function () {
  const m = Ed.vimMod();
  if (!Ed.VIM_ON || !m) return [];
  return Ed._vimExt || (Ed._vimExt = CMs.Prec.highest([Ed.vimGuard(), m.vim({ status: false })]));
};
/* ahead of vim (same precedence, earlier in the array = earlier keydown handler), per stock (RECON C4):
   - our [[ link suggester open: its keys (arrows / Enter / Tab / Escape) go to it, so the first Escape
     closes only the popup and the editor stays in insert mode (main.js Ed.vimPopupKey -> acKeydown);
   - an APP hotkey chord (Ctrl/Cmd/Alt + key bound in the app keymap: Ctrl+P palette, Ctrl+O switcher,
     Ctrl+E reading view, Ctrl+B bold...) wins over vim's own binding for it: returning true stops vim
     (and the lower editor keymaps) for this key; the document keymap handler (main.js) still runs the
     command on bubble. Unbound chords (Ctrl+R redo, Ctrl+[ escape, Ctrl+V block) stay vim's.
   A plugin EditorSuggest needs nothing here: its keydown sits in the plugin compartment, mounted before
   this one. */
Ed.vimGuard = () => CMv.EditorView.domEventHandlers({
  keydown(e) {
    // vim's mode switch (i / Esc / v) moves no doc or selection, so nothing else refreshes the title census:
    // after vim has handled this key, refresh it once when [vim:] changed
    setTimeout(() => { const t = Ed.vimTok(); if (t !== Ed._vimTokLast) { Ed._vimTokLast = t; if (typeof updateTitle === "function") updateTitle(); } }, 0);
    if (typeof Ed.vimPopupKey === "function" && Ed.vimPopupKey(e)) return true;
    if ((e.ctrlKey || e.metaKey || e.altKey) && typeof Ed.vimAppChord === "function" && Ed.vimAppChord(e)) return true;
    return false;
  },
});
Ed.vimMountExt = function () {               // -> the compartment every Ed.mount view carries (and every fresh state)
  if (!Ed.VIMC) Ed.VIMC = new CMs.Compartment();
  return Ed.VIMC.of(Ed.vimExt());
};
Ed.setVim = function (on) {
  on = on === true;
  if (on === Ed.VIM_ON) return;
  Ed.VIM_ON = on;
  document.body.classList.toggle("os-vim", on);
  if (!Ed.VIMC) return;
  for (const view of Ed._csViews) view.dispatch({ effects: Ed.VIMC.reconfigure(Ed.vimExt()) });
};
/* census [vim:<on>,<mode>,<views>] — on = the setting, mode = the FOCUSED editor's vim mode
   (normal / insert / visual / replace, "-" when no vim editor is focused), views = mounted views
   that carry the vim plugin. The harness vim phase reads it. */
/*#census-fn*/
Ed.vimTok = function () {
  const m = Ed.vimMod();
  let mode = "-", n = 0;
  for (const view of Ed._csViews) {
    const cm = m && m.getCM(view), st = cm && cm.state && cm.state.vim;
    if (!st) continue;
    n++;
    if (view.hasFocus) mode = st.insertMode ? "insert" : st.visualMode ? (st.visualLine ? "vline" : st.visualBlock ? "vblock" : "visual") : st.mode === "replace" ? "replace" : "normal";
  }
  return " [vim:" + (Ed.VIM_ON ? 1 : 0) + "," + mode + "," + n + "]" + (typeof Ed.vimConfTok === "function" ? Ed.vimConfTok() : "");
};
/* census [cst:<setting>,<kind>,<w>,<h>,<blink>,<cw>,<lh>,<nat>,<on>/<views>] for the FOCUSED editor (none
   focused = no token): kind/w/h/blink read off the drawn cursor element's COMPUTED style (native, 0,0,0 when
   none is drawn); cw/lh = a DOM Range over the grapheme at the head (independent of the layer's
   coordsAtPos maths; line end = a space cell); nat = the content's computed caret-color is not transparent;
   on/views = connected views drawing a cursor layer / all connected editor views. */
/*#census-fn*/
Ed.cstTok = function () {
  let views = 0, on = 0, f = null;
  for (const v of Ed._csViews) {
    if (!v.dom.isConnected) continue;
    views++;
    if (v.scrollDOM.querySelector(":scope > .os-caret-layer")) on++;
    if (v.hasFocus) f = v;
  }
  if (!f) return "";
  const el = f.scrollDOM.querySelector(":scope > .os-caret-layer > .os-caret");
  let kind = "native", w = 0, h = 0, bl = 0;
  if (el) {
    const cs = getComputedStyle(el), ls = getComputedStyle(el.parentNode);
    kind = (el.className.match(/os-caret-(block|underline|bar)/) || [, "?"])[1];
    w = Math.round(parseFloat(cs.width) || 0); h = Math.round(parseFloat(cs.height) || 0);
    bl = [cs.animationName, ls.animationName].some(a => a && a !== "none") ? 1 : 0;
  }
  const head = f.state.selection.main.head, line = f.state.doc.lineAt(head);
  let cw = f.defaultCharacterWidth, lh = f.defaultLineHeight;
  if (head < line.to) {
    const end = line.from + CMs.findClusterBreak(line.text, head - line.from);
    const a = f.domAtPos(head, 1), b = f.domAtPos(end, -1);
    try {
      const r = document.createRange(); r.setStart(a.node, a.offset); r.setEnd(b.node, b.offset);
      const rr = r.getBoundingClientRect();
      if (rr.width >= 1) { cw = rr.width; lh = rr.height; }
    } catch (_) { }
  } else { const p = f.coordsAtPos(head, -1); if (p) lh = p.bottom - p.top; }
  const cc = getComputedStyle(f.contentDOM).caretColor || "";
  const nat = cc === "transparent" || /rgba\([^)]*,\s*0\)$/.test(cc) ? 0 : 1;
  return " [cst:" + Ed.CSTYLE + "," + kind + "," + w + "," + h + "," + bl + "," + Math.round(cw) + "," + Math.round(lh) + "," + nat + "," + on + "/" + views + "]";
};
/* gh #75 / blankcaret H-typed (T2 099): "- [ ] " TYPED by hand leaves the native caret in the text node
   that took the last space, which is now inside the hidden "[ ] " mk (display:none, no box). Since
   @codemirror/view 6.44 (#448: "avoid re-reading entire lines from the DOM when changes happen at the
   start or end of a line") CM6 keeps that DOM selection, because it already maps to the marker end, so
   the caret never reaches the #75 anchor and WebKit paints it at the row start, LEFT of the checkbox
   (rect 0,0,0 + a stray bar). 6.43.10 re-placed it on the row in front of span.tcar - the spot a
   click / End / Down gets: that same spot here. -> { node, off } on the row, or null (caret rendered,
   or no blank-task anchor on its row: unchanged). */
Ed.tcarCaret = function (node) {
  const el = node && (node.nodeType === 3 ? node.parentElement : node);
  if (!el || !el.closest || el.getClientRects().length) return null;
  const row = el.closest(".cm-line"), car = row && row.querySelector("span.tcar");
  if (!car) return null;
  let top = car;
  while (top.parentNode && top.parentNode !== row) top = top.parentNode;
  if (top.parentNode !== row) return null;
  return { node: row, off: Array.prototype.indexOf.call(row.childNodes, top) };
};
/* the same re-place outside an update: focused view, empty selection, DOM caret collapsed in a node
   without a box on a row carrying span.tcar -> onto the row in front of the anchor. Else a no-op. */
Ed.tcarFix = function (view) {
  if (!view || !view.hasFocus || view.composing || !view.state.selection.main.empty) return;
  const sel = view.root.getSelection ? view.root.getSelection() : document.getSelection();
  if (!sel || sel.rangeCount !== 1 || !sel.isCollapsed || !view.contentDOM.contains(sel.anchorNode)) return;
  const t = Ed.tcarCaret(sel.anchorNode), m = view.state.selection.main;
  if (!t) return;
  /* k10..k13 traces (b72b337, 9d82774): CM6 draws a cursor at the blank task's line end on the side of its
     assoc: the typed cursor (assoc -1) resolves into the hidden "[ ] " mk text, a right-leaning one (0 / 1)
     onto the row in front of span.tcar. But CM6 skips its own DOM write while the DOM caret is an
     EQUIVALENT spot (the mk text end and "row before span.tcar" are the same boundary), so a cursor that
     already leans right never moves the caret out of the mk (k12/k13: assoc 0, [crt:hid]). Both halves:
     the right-leaning cursor in the state (so CM6's next selection write keeps the row spot) AND the DOM
     caret on the row. Only from the rAF / 150 ms re-run of a user edit: at most two re-places per edit. */
  if (m.assoc < 0) view.dispatch({ selection: CMs.EditorSelection.cursor(m.head, 1) });
  const s2 = view.root.getSelection ? view.root.getSelection() : document.getSelection();
  const t2 = s2 && s2.rangeCount === 1 && s2.isCollapsed ? Ed.tcarCaret(s2.anchorNode) : null;
  if (t2) { const r = document.createRange(); r.setStart(t2.node, t2.off); r.collapse(true); s2.removeAllRanges(); s2.addRange(r); }
};
/* #784: the same re-place for an item WITH text. A caret that comes from the left (Home, then Right over the
   open marker) folds the marker at its end, and CM6 leaves the DOM caret in the marker: painted at the text
   start, but WebKit typed at the bullet ("-Q a"). Put it into the text: the same document position, which CM6
   reads as equal. #815: a BLANK item has no text, but style.css shows the space of its marker on the caret row, ending where the first
   letter will stand: the end of that space. A blank task shows none, see tcarFix. */
Ed.LI_END = /^[ \t]*(?:>[ \t]*)*(?:[-*+]|\d+\.) (?:\[[^\]\n]\] )?/;
Ed.bodyCaret = function (view) {
  const m = view.state.selection.main;
  if (!m.empty || !view.hasFocus || view.composing) return;
  const ln = view.state.doc.lineAt(m.head), li = Ed.LI_END.exec(ln.text);
  if (!li || ln.from + li[0].length !== m.head) return;
  const sel = view.root.getSelection ? view.root.getSelection() : document.getSelection();
  if (!sel || sel.rangeCount !== 1 || !sel.isCollapsed || !view.contentDOM.contains(sel.anchorNode)) return;
  const n = sel.anchorNode, el = n.nodeType === 3 ? n.parentElement : n, row = el.closest(".cm-line"), pre = row && row.querySelector(".lpre");
  // source mode: the marker is text there; a caret in text behind the marker is right already
  if (!pre || el.closest(".lp.src") || (n.nodeType === 3 && !pre.contains(n))) return;
  const put = (x, o) => { const r = document.createRange(); r.setStart(x, o); r.collapse(true); sel.removeAllRanges(); sel.addRange(r); };
  if (m.head === ln.to) {
    const sp = pre.querySelector(".lisp"), x = sp && sp.getClientRects().length ? sp.lastChild : null;
    if (x && x.nodeType === 3 && !(n === x && sel.anchorOffset === x.length)) put(x, x.length);
    return;
  }
  const w = document.createTreeWalker(row, NodeFilter.SHOW_TEXT);
  for (let x = w.nextNode(); x; x = w.nextNode()) {
    if (!x.nodeValue.length || pre.contains(x) || !(pre.compareDocumentPosition(x) & Node.DOCUMENT_POSITION_FOLLOWING)) continue;
    if (!x.parentElement.isContentEditable || !x.parentElement.getClientRects().length) continue;
    if (view.posAtDOM(x, 0) === m.head) put(x, 0);
    return;
  }
};
/* fix/097-fixlist (#272 follow-up): a #272 split list row (span.lpre + span.lbody) is a FLEX row, and a
   DOM caret ON the row element itself, between or after its flex items (.cm-line, k), is no caret spot
   for WebKit: re-added as is (caretRepaint above), it canonicalises to the NEXT line's start. Typing a
   task's first text char ("- [ ] " + "t": the #75 anchor span.tcar holding the caret is replaced by
   span.lbody) left exactly such a caret, so the rest of the word went to the next line ("- [ ] t" /
   "asktail line": edit M54, lp R8.5). The same spot inside a text node is unambiguous: the end of
   the item before it, or the start of the body when the item before it is the marker box.
   -> { node, off } of that text spot, or null (not a flex row's own element position: unchanged). */
Ed.flexCaret = function (node, off) {
  if (!node || node.nodeType !== 1 || !node.classList || !node.classList.contains("cm-line")) return null;
  if (getComputedStyle(node).display !== "flex") return null;
  const texts = n => {
    if (!n) return [];
    if (n.nodeType === 3) return n.nodeValue.length ? [n] : [];
    if (n.nodeType !== 1 || n.contentEditable === "false") return [];
    const out = [], w = document.createTreeWalker(n, NodeFilter.SHOW_TEXT);
    for (let x = w.nextNode(); x; x = w.nextNode()) if (x.nodeValue.length) out.push(x);
    return out;
  };
  const before = node.childNodes[off - 1], after = node.childNodes[off];
  const marker = before && before.nodeType === 1 && before.classList.contains("lpre");
  const b = texts(before), a = texts(after);
  // #394: after the marker box with no body text (a BLANK task: lpre + the #75 span.tcar) the marker's
  // last text is the hidden "[ ] " mk (display:none, no box) - no caret spot: leave the caret as is (gh #75 anchor)
  if (marker && !a.length) return null;
  if (b.length && !marker) { const x = b[b.length - 1]; return { node: x, off: x.nodeValue.length }; }
  if (a.length) return { node: a[0], off: 0 };
  return null;
};
/* fix/097-fixlist (#272 follow-up): WebKit's NATIVE Up/Down walks line boxes in DOM order, and the
   flex items of a #272 split row are separate blocks, so from the marker box it steps into the body
   box of the SAME row (Shift+Down x2 over "1. a" / "2. b" / "3. c" stopped on line 2: listtoggle Q4).
   Next to such a row the vertical move is CM6's own measured one (stock 1.13.7's editor is CM6 and
   moves every row this way); a move between plain rows stays native (gh #46 / PR #62 unchanged). */
Ed.flexRow = function (cm, n) {
  if (n < 1 || n > cm.state.doc.lines) return false;
  let d = null;
  try { d = cm.domAtPos(cm.state.doc.line(n).from); } catch (_) { return false; }
  let el = d && d.node;
  if (el && el.nodeType !== 1) el = el.parentElement;
  el = el && el.closest ? el.closest(".cm-line") : null;
  return !!(el && cm.contentDOM.contains(el) && getComputedStyle(el).display === "flex");
};
Ed.flexNear = function (cm, down) {
  const n = cm.state.doc.lineAt(cm.state.selection.main.head).number;
  return Ed.flexRow(cm, n) || Ed.flexRow(cm, n + (down ? 1 : -1));
};
/* fix/097-fixlist: the vertical move next to a #272 split row, measured on the RENDERED rows like
   stock's CM6 (keep the caret's x, land on the visual line above / below), but by hit-testing the
   row boxes directly: CM6's own cursorLineUp/Down estimated across these flex rows and skipped rows
   (T2 lp R8.4: Up from line 5 landed on line 1). Visual lines inside the CURRENT row's body (a
   wrapped item) are still the browser's native move; only a move that leaves the row, or starts in
   the marker box, comes here. A hit that is not on the target line falls back to the same column
   there (fail closed: never another line than the one above / below). -> true when it moved. */
Ed.rowLines = function (row) {
  const r = document.createRange(); r.selectNodeContents(row);
  const ys = [];
  for (const b of r.getClientRects()) {
    if (!b.height) continue;
    if (!ys.some(y => Math.abs(y.top - b.top) < b.height / 2 || Math.abs(y.bottom - b.bottom) < b.height / 2)) ys.push({ top: b.top, bottom: b.bottom });
  }
  return ys.sort((a, b) => a.top - b.top);
};
Ed.rowOf = function (cm, n) {
  let d = null;
  try { d = cm.domAtPos(cm.state.doc.line(n).from); } catch (_) { return null; }
  let el = d && d.node;
  if (el && el.nodeType !== 1) el = el.parentElement;
  el = el && el.closest ? el.closest(".cm-line") : null;
  return el && cm.contentDOM.contains(el) ? el : null;
};
Ed.flexMove = function (cm, down, extend) {
  const st = cm.state, sel = st.selection.main, head = sel.head, ln = st.doc.lineAt(head);
  const c = cm.coordsAtPos(head, down ? -1 : 1);
  if (!c) return false;
  const G = Ed._flexGoal, x = G && G.cm === cm && G.head === head ? G.x : c.left;
  const row = Ed.rowOf(cm, ln.number);
  // still inside this row (a wrapped body line above / below the caret's): native
  if (row) {
    const L = Ed.rowLines(row), mid = (c.top + c.bottom) / 2;
    if (L.some(l => down ? l.top > mid : l.bottom < mid)) {
      const inPre = (() => { const d = cm.domAtPos(head); let e = d && d.node; if (e && e.nodeType !== 1) e = e.parentElement; return !!(e && e.closest && e.closest(".lpre")); })();
      if (!inPre) return false;
    }
  }
  const n = ln.number + (down ? 1 : -1);
  let to;
  if (n < 1) to = 0;
  else if (n > st.doc.lines) to = st.doc.length;
  else {
    const tl = st.doc.line(n), tr = Ed.rowOf(cm, n);
    let p = null;
    if (tr) {
      const L = Ed.rowLines(tr);
      const v = L.length ? (down ? L[0] : L[L.length - 1]) : null;
      if (v) p = cm.posAtCoords({ x, y: (v.top + v.bottom) / 2 }, false);
    }
    if (p == null || p < tl.from || p > tl.to) p = tl.from + Math.min(head - ln.from, tl.length);
    to = p;
  }
  cm.dispatch({ selection: extend ? CMs.EditorSelection.range(sel.anchor, to) : CMs.EditorSelection.cursor(to),
                scrollIntoView: true, userEvent: "select" });
  Ed._flexGoal = { cm, head: cm.state.selection.main.head, x };
  return true;
};
/* #672: Up / Down where the row above / below is no text line but a block of its own (a folded callout, a
   diagram, a table): the webview's own caret move finds no place there, leaves the caret and scrolls the page
   instead. The view ran away from a held arrow key and jumped back to the caret later. The same move is asked
   for here first; a caret that stays goes to the next place on the other side of the line end, by CM6's own
   step (which also skips blocks no caret may enter). -> true when the key is done. */
Ed.edgeMove = function (cm, down, extend) {
  const st = cm.state, sel = st.selection.main; if (st.selection.ranges.length > 1) return false;
  const ln = st.doc.lineAt(sel.head), d = cm.domAtPos(sel.head);
  let row = d.node === cm.contentDOM ? d.node.childNodes[d.offset] : d.node;   // a caret at a line start: CM6 answers with the place between two rows
  if (row && row.nodeType !== 1) row = row.parentElement;
  row = row && row.closest(".cm-line"); const by = row && (down ? row.nextElementSibling : row.previousElementSibling);
  if (!by || by.classList.contains("cm-line")) return false;
  const S = cm.root.getSelection(); if (!S || !S.modify || !S.focusNode) return false;
  S.modify(extend ? "extend" : "move", down ? "forward" : "backward", "line");
  const to = cm.moveByChar(CMs.EditorSelection.cursor(down ? ln.to : ln.from), down).head, no = p => st.doc.lineAt(p).number;
  let at = sel.head, f = S.focusNode; try { at = cm.posAtDOM(f, S.focusOffset); } catch (_) {}
  f = f && f.nodeType !== 1 ? f.parentElement : f;
  // moved into text of this line or next to the block: CM6 reads the selection of the page, as after the key itself. A place INSIDE the
  // block is none CM6 takes, and from a line start Up was seen going to the very top of the note
  if (at !== sel.head && f && f.closest(".cm-line") && (no(at) === ln.number || Math.abs(no(at) - no(to)) <= 2)) return true;
  if (at !== sel.head || (down ? to > sel.head : to < sel.head))
    cm.dispatch({ selection: extend ? CMs.EditorSelection.range(sel.anchor, to) : CMs.EditorSelection.cursor(to), scrollIntoView: true, userEvent: "select" });
  return true;
};
/* The FIRST client rect of selectNodeContents(row).getClientRects(), without
   asking for all the others. A range's rects come in document order — a
   top-level child element's border boxes, then the text rects inside it — so
   the first child that paints anything owns rect 0. The whole-row read built
   one rect per pill and per text run: on a 50000-#tag line that is ~100k
   rects on every census, i.e. on every keystroke (audit #11).
   Two children paint nothing of the row's TEXT and are skipped: the #610
   fold-heading arrow (button.hfold, positioned out of flow in the gutter
   left of a heading) and the zero-width img.cm-widgetBuffer CM6 pads such
   a widget with. Counting them put [erx:] of every heading row on the
   arrow, 22px left of the heading text. */
Ed.firstRect = function (row, r) {
  for (const n of row.childNodes) {
    if (n.nodeType === 1 && (n.classList.contains("hfold") || n.classList.contains("cm-widgetBuffer"))) continue;
    let rc = null;
    if (n.nodeType === 1) rc = n.getClientRects();
    if (!rc || !rc.length) { r.selectNodeContents(n); rc = r.getClientRects(); }   // text / display:contents
    if (rc.length) return rc[0];
  }
  return null;
};
// [sel:<l>.<c>-<l>.<c>] model range
/*#census-fn*/
Ed.selTok = function (g) {
  const s = Ed.sel(g);
  return s ? " [sel:" + s.a.l + "." + s.a.c + "-" + s.b.l + "." + s.b.c + "]" : "";
};
/* rvtask R3/R4: reading-view task checkbox click. ONE delegated listener: the
   renderer (src-tauri main.rs emit) gives each reading-view box data-line = its
   0-based FILE line, so duplicate / nested / quoted / numbered items map
   exactly (spec R2). The native toggle is cancelled — the MODEL decides the
   state (Ed.rvToggle), then the pane re-renders from it at once, with the
   scroll put back (R4, Obsidian Q5 keeps it). Keyboard (Obsidian Q9: Tab to the box,
   Space) arrives here too: Space on a focused checkbox IS a click event. */
document.addEventListener("click", e => {
  const cb = e.target;
  if (!cb || cb.tagName !== "INPUT" || cb.type !== "checkbox" || !cb.hasAttribute("data-line")) return;
  const pv = cb.closest(".preview");
  if (!pv) return;
  e.preventDefault();
  const pane = pv.closest(".pane"), g = pane ? pane._g : null;
  if (!g || g.preview !== pv || !Ed.rvToggle(g, parseInt(cb.dataset.line, 10))) return;
  const st = pv.scrollTop, had = document.activeElement === cb, idx = [...pv.querySelectorAll("input[type=checkbox][data-line]")].indexOf(cb);
  if (typeof preview !== "function") return;
  Promise.resolve(preview(g)).then(() => {
    if (g.preview !== pv) return;
    pv.scrollTop = st;
    const back = pv.querySelectorAll("input[type=checkbox][data-line]")[idx];
    if (back && had) back.focus({ preventScroll: true });
    if (typeof updateTitle === "function") updateTitle();
  });
});

/* rvtask R5 census -> [rvtask:<boxes>/<checked>] [rvtaskxy:<line>:<x>,<y>|...] [rvtaskst:<scrollTop>]
   for the FOCUSED group's reading view (both absent otherwise). rvtask counts
   every reading-view task box of the note; rvtaskxy is the painted CENTRE of
   each box that is inside the pane's viewport, keyed by its data-line (source
   line), in document order, first 40 — so a phase clicks published geometry
   for exactly the line it means (duplicates differ by line), never a literal.
   Viewport pixels, same frame as [rvlb:]. rvtaskst = the reading pane scrollTop, so
   a phase proves a toggle did not move the view (R4, +-2px). Registered by ONE ui/census.js line. */
/*#census-fn*/
Ed.rvTaskTok = () => {
  const g = typeof fg === "function" ? fg() : null;
  if (!g || typeof isReading !== "function") return "";
  if (!isReading(g)) {
    /* [rvtaskex:x,y] = a click point INSIDE the editor on the first visible
       row that has painted text and no task box (a click there moves the caret,
       never a byte). Ed.geom's [erx:]/[ery:] stop at 40 rows; the rvtask
       fixture is 230 lines, so the Q6 undo step needs its own point. */
    const rows = g.lp ? Ed.rows(g) : null;
    if (!rows) return "";
    const lb = g.lp.getBoundingClientRect(), r = document.createRange();
    for (let i = 0; i < rows.length && i < 400; i++) {
      const q = rows[i].getBoundingClientRect();
      // a row CM6 left half under the scroller's top edge (the scroll restored from
      // reading view lands mid-row) has its centre outside the editor — on the
      // view header — so the point must be wholly inside g.lp AND hit-test to the row
      if (q.top < lb.top) continue;
      if (q.bottom > lb.bottom) break;
      if (rows[i].querySelector("input")) continue;
      const r0 = Ed.firstRect(rows[i], r);
      if (!r0 || !r0.width) continue;
      const x = Math.round(r0.left + 2), y = Math.round(q.top + q.height / 2), hit = document.elementFromPoint(x, y);
      if (!hit || !rows[i].contains(hit)) continue;
      return " [rvtaskex:" + x + "," + y + "]";
    }
    return "";
  }
  if (!g.preview) return "";
  const bs = [...g.preview.querySelectorAll("input[type=checkbox][data-line]")];
  const pr = g.preview.getBoundingClientRect(), xy = [];
  for (const b of bs) {
    const r = b.getBoundingClientRect();
    if (!r.width || r.top < pr.top || r.bottom > pr.bottom) continue;
    xy.push(b.dataset.line + ":" + Math.round(r.left + r.width / 2) + "," + Math.round(r.top + r.height / 2));
    if (xy.length >= 40) break;
  }
  return " [rvtask:" + bs.length + "/" + bs.filter(b => b.checked).length + "] [rvtaskxy:" + (xy.join("|") || "-") + "] [rvtaskst:" + Math.round(g.preview.scrollTop) + "]";
};
/* #128 census -> [lptaskxy:<line>:<x>,<y>|...] [lpst:<scrollTop>] for the FOCUSED group's Live Preview:
   the painted centre of every LP task checkbox inside the editor viewport, keyed by its 0-based source
   line, first 40 (Ed.geom's [ecb:] stops at 40-row notes; the task_toggle phase clicks boxes of a
   5000-line note). lpst = scrollTop of the note scroller Ed.scOf(g.lp) = cm.scrollDOM since #148 (.lp.cmown is a
   layout box that never scrolls, so g.lp.scrollTop read 0 in every view) (a toggle must not move the view). Census only. */
/*#census-fn*/
Ed.lpTaskTok = () => {
  const g = typeof fg === "function" ? fg() : null, cm = Ed.cm(g);
  if (!cm || !g.lp || !g.lp.isConnected || (typeof isReading === "function" && isReading(g))) return "";
  const lb = g.lp.getBoundingClientRect(), xy = [];
  for (const b of g.lp.querySelectorAll("input.tbox")) {
    const r = b.getBoundingClientRect();
    if (!r.width || r.top < lb.top || r.bottom > lb.bottom) continue;
    let l; try { l = cm.state.doc.lineAt(cm.posAtDOM(b, 0)).number - 1; } catch (_) { continue; }
    xy.push(l + ":" + Math.round(r.left + r.width / 2) + "," + Math.round(r.top + r.height / 2));
    if (xy.length >= 40) break;
  }
  return " [lptaskxy:" + (xy.join("|") || "-") + "] [lpst:" + Math.round(Ed.scOf(g.lp).scrollTop) + "]";
};
/* rvtask R5: [rvtaskxy:]/[rvtaskst:] are geometry, so the census must follow a
   READING-VIEW scroll (nothing else refreshes the title on one — the same
   reason the context menu refreshes it on its own scroll). Debounced: one
   title write per settled scroll, not per wheel tick. */
let rvTaskScT = null;
if (CENSUS_ON) document.addEventListener("scroll", e => {   // census-gate: census-only listener, not registered when OFF
  const t = e.target;
  if (!t || !t.classList || !t.classList.contains("preview")) return;
  clearTimeout(rvTaskScT);
  rvTaskScT = setTimeout(() => { rvTaskScT = null; if (typeof updateTitle === "function") updateTitle(); }, 60);
}, true);

/* ======================================================================
   CM6 EDITOR CORE — CodeMirror 6 is the view and the model.
   One EditorView per tab view (mkView -> Ed.mount). Its state.doc is the
   source of truth; Ed.lines(g) is a lazily rebuilt string[] mirror so the
   model-level helpers above (enter/indent/toggles/renumber, replace-all,
   insdate) keep mutating an array: they call Ed.snap, mutate, then
   Ed.after/Ed.render, and Ed.commit turns the difference into ONE change
   dispatched as its own undo step. g.lp stays the pane scroller (div.lp: display,
   vkeep, scrollTop, the title band, every `.lp ...` selector) and view.dom is
   its only child: CM6 runs auto-height and virtualises against that scroller. The CM6 module objects are the vendored registry's
   (window.__osModules), the same instances plugins will require.
   ====================================================================== */
const CM6 = window.__osModules || {};
const CMs = CM6["@codemirror/state"], CMv = CM6["@codemirror/view"], CMc = CM6["@codemirror/commands"];
/* ED-3: a plugin Editor-API edit carries Ed.PLUGIN_EDIT; Ed.EDIT_KIND remembers the kind + time of the last
   doc change so the undo grouping below can join a plugin's follow-up edit to its own previous one */
Ed.PLUGIN_EDIT = CMs && CMs.Annotation.define();
Ed.HOME_SEL = CMs && CMs.Annotation.define();   // goal mt-fix: Ed.home selection (no raw row)
Ed.EDIT_KIND = CMs && CMs.StateField.define({
  create: () => ({ k: "", t: 0 }),
  update: (v, tr) => !tr.docChanged ? v : { k: tr.annotation(Ed.PLUGIN_EDIT) ? "plugin" : tr.isUserEvent("input.type") ? "type" : "other", t: tr.annotation(CMs.Transaction.time) || Date.now() },
});
/* flat-keys (#474): the status bar's word count (updateStatus, main.js) was g.editor.value.match(/\S+/g)
   over the whole note: one doc.toString() + one full regex pass per save of a typing burst, O(note).
   A word never spans a line break, so the count is the sum of the per-line counts and a change only moves
   the lines it touches: Ed.WC carries the count, subtracting the touched old lines and adding the new
   ones (O(changed lines)). Ed.WCN counts full counts (create) and incremental updates (harness). */
Ed.wcLine = t => { const m = t.match(/\S+/g); return m ? m.length : 0; };
Ed.WCN = { full: 0, step: 0 };
Ed.wcSpans = function (doc, R) {   // R: [[from, to]...] positions in doc -> words on the touched lines (each line once)
  let w = 0, last = 0;
  for (const [f, t] of R) {
    let l = Math.max(doc.lineAt(f).number, last + 1);
    const l1 = doc.lineAt(t).number;
    for (; l <= l1; l++) w += Ed.wcLine(doc.line(l).text);
    if (l1 > last) last = l1;
  }
  return w;
};
Ed.WC = CMs && CMs.StateField.define({
  create: st => { Ed.WCN.full++; let w = 0; for (const it = st.doc.iterLines(); !it.next().done;) w += Ed.wcLine(it.value); return w; },
  update(w, tr) {
    if (!tr.docChanged) return w;
    Ed.WCN.step++;
    const A = [], B = [];
    tr.changes.iterChanges((fa, ta, fb, tb) => { A.push([fa, ta]); B.push([fb, tb]); });
    return w - Ed.wcSpans(tr.startState.doc, A) + Ed.wcSpans(tr.state.doc, B);
  },
});
Object.assign(Ed, {
  cm(g) { return g && g.view && g.view.cm || null; },
  view(g) { return Ed.cm(g); },                        // the Obsidian Editor shim's accessor (ui/plugins/editor-api.js)
  /* editor-api: ONE Compartment per view holds every plugin editor extension; its content is
     Ed.pxExt(v) (editor-api.js replaces this [] once a plugin loads), read whenever a state is
     built (mount, setText) and pushed to open views by PX.reconfigure */
  PX: CMs && CMs.Compartment ? new CMs.Compartment() : null,
  pxExt() { return []; },
  HIST: CMs && CMs.Compartment ? new CMs.Compartment() : null,   // the undo history: taken out and put in again = empty (EdSync.fresh)
  histExt: () => CMc.history({ newGroupDelay: Ed.UNDO_IDLE_MS }),
  /* goal tpl-parity (PARITY 6.3): the Templater core plugin's <% %> highlighting (ui/templates.js TPL.hlExt) in its own
     compartment per view; TPL calls Ed.tplHlSync when the plugin or its "Syntax highlighting" settings change */
  TPLC: CMs && CMs.Compartment ? new CMs.Compartment() : null,
  tplHlExt() { try { return typeof TPL !== "undefined" && TPL && TPL.hlExt ? TPL.hlExt() : []; } catch (_) { return []; } },
  tplHlSync() {
    if (!Ed.TPLC || typeof groups !== "function") return;
    for (const g of groups()) { const v = g && g.view; if (v && v.cm && v._tplI != null) { try { v.cm.dispatch({ effects: Ed.TPLC.reconfigure(Ed.tplHlExt()) }); } catch (_) {} } }
  },
  /* ---------- model ---------- */
  lines(g) {
    const v = g.view, cm = v && v.cm;
    if (!cm) { if (!v.lines) v.lines = [""]; return v.lines; }
    const d = cm.state.doc;
    if (v._Ld !== d) { v.lines = d.toJSON(); v._Ld = d; }
    return v.lines;
  },
  text(g) { const cm = Ed.cm(g); return cm ? cm.state.doc.toString() : Ed.lines(g).join("\n"); },
  /* persistence bridge only. pf-edsync: the hidden textarea's value is LAZY (Ed.lazyValue): a change only marks
     it stale, the full string is built when someone reads g.editor.value (save, status counts, outline). Building
     doc.toString() + assigning a whole-note string to the textarea on every keystroke made typing O(note). */
  sync(g) { const v = g.view; if (v && v._edLazy) v._edStale = true; else g.editor.value = Ed.text(g); },
  lazyValue(v) {
    const ta = v.editor, P = ta && Object.getOwnPropertyDescriptor(Object.getPrototypeOf(ta), "value");
    if (!P || !P.get || !P.set) return;
    Object.defineProperty(ta, "value", { configurable: true,
      get() { if (v._edStale) { v._edStale = false; P.set.call(ta, v.cm ? v.cm.state.doc.toString() : (v.lines || [""]).join("\n")); } return P.get.call(ta); },
      set(t) { v._edStale = false; P.set.call(ta, t); } });
    v._edLazy = true;
  },
  off(g, l, c) {                                       // (line,col) -> doc offset, clamped
    if (!Ed.cm(g)) { const L = Ed.lines(g), n = Math.max(0, Math.min(l, L.length - 1)); let o = 0;   // a cm-less model (selfTest fixtures)
      for (let i = 0; i < n; i++) o += L[i].length + 1; return o + Math.max(0, Math.min(c, L[n].length)); }
    const d = g.view.cm.state.doc, n = Math.max(1, Math.min(l + 1, d.lines)), ln = d.line(n);
    return ln.from + Math.max(0, Math.min(c, ln.length));
  },
  lc(g, o) {
    if (!Ed.cm(g)) { const L = Ed.lines(g); let l = 0; while (l < L.length - 1 && o > L[l].length) { o -= L[l].length + 1; l++; } return { l, c: Math.min(o, L[l].length) }; }
    const ln = g.view.cm.state.doc.lineAt(o); return { l: ln.number - 1, c: o - ln.from }; },
  offOf(g, l, c) { return Ed.off(g, l, c); },
  offsetOf(g, p) { return Ed.off(g, p.l, p.c); },
  placeOffset(g, o, focus) { const p = Ed.lc(g, Math.max(0, Math.min(o, g.view.cm.state.doc.length))); Ed.place(g, p.l, p.c, focus); },
  /* a model-level caller mutated the Ed.lines array in place: dispatch the
     difference as ONE minimal change (common prefix/suffix), its own undo step */
  commit(g) {
    const v = g.view, cm = v.cm, L = v.lines;
    if (!cm || !L) return false;
    // the mirror must be OF the current doc: after setText (or typing since Ed.lines()) the doc moved
    // on, and diffing a stale mirror dispatched a revert (reloadInPlace -> lpRender undid the reload)
    if (v._Ld !== cm.state.doc) { v._snap = null; return false; }
    let t = performance.now();                         // #128: Ed._tt sub-timings (task_toggle)
    const oldT = cm.state.doc.toString(), newT = L.join("\n");
    if (oldT === newT) { v._Ld = cm.state.doc; return false; }
    const m = Math.min(oldT.length, newT.length);
    let p = 0, s = 0;
    while (p < m && oldT.charCodeAt(p) === newT.charCodeAt(p)) p++;
    while (s < m - p && oldT.charCodeAt(oldT.length - 1 - s) === newT.charCodeAt(newT.length - 1 - s)) s++;
    const kind = v._snap || "edit"; v._snap = null;
    if (Ed._tt) { Ed.ttAdd("diff_ms", t); t = performance.now(); }
    const tr = cm.state.update({ changes: { from: p, to: oldT.length - s, insert: newT.slice(p, newT.length - s) },
                  annotations: [CMc.isolateHistory.of("full"), CMs.Transaction.userEvent.of("os." + kind)] });
    if (Ed._tt) { void tr.state; Ed.ttAdd("fields_ms", t); t = performance.now(); }   // every StateField's update
    cm.dispatch(tr);
    if (Ed._tt) Ed.ttAdd("view_ms", t);                // view update: plugins, DOM, update listeners
    v.lines = L; v._Ld = cm.state.doc;                 // the caller's array IS the doc now
    return true;
  },
  setText(g, t, load) {                                // load / external replace: fresh history
    const v = g.view, s = String(t == null ? "" : t);
    if (!v.cm) { v.lines = s.split("\n"); Ed.sync(g); return; }
    // note_open: the fresh state's LP plugin builds its decorations in setState, so the full
    // render that follows a load would re-parse and redraw every visible row a second time.
    // A load busts the parse cache HERE (links/images re-resolve in that one build) and
    // marks the state; render(full) skips its bust while the doc is still that state.
    if (load) Ed.lpBust();
    if (v._pxI != null) v._ext[v._pxI] = Ed.PX.of(Ed.pxExt(v));   // editor-api: the fresh state carries the CURRENT plugin extensions
    if (v._csI != null) v._ext[v._csI] = Ed.csMountExt();          // #538: and the CURRENT cursor style
    if (v._fhI != null) v._ext[v._fhI] = Ed.fhMountExt();          // fold-heading: and the CURRENT Fold heading setting
    if (v._vimI != null) v._ext[v._vimI] = Ed.vimMountExt();       // #657: and the CURRENT Vim key bindings setting
    if (v._tplI != null) v._ext[v._tplI] = Ed.TPLC.of(Ed.tplHlExt());   // goal tpl-parity: and the CURRENT Templater highlighting
    const set = () => v.cm.setState(CMs.EditorState.create({ doc: s, extensions: v._ext }));
    if (load) set();
    else EdSync.keepPlace(v.cm, EdSync.diff(v.cm.state.doc.toString(), EdSync.lf(s)), set);   // #672: a merge with the disk keeps the place
    v._fresh = load ? v.cm.state : null;
    v._Ld = null; v._snap = null;
    Ed.sync(g);
  },
  setAll(g, text) { Ed.snap(g, "cmd"); const v = g.view; v.lines = String(text).split("\n"); if (v.cm) v._Ld = v.cm.state.doc; Ed.render(g, -1, 0); },
  snap(g, kind) { g.view._snap = kind; },              // the next commit is its own undo step
  after(g, l, c, scroll) {                             // model changed -> doc + caret (scroll: keep it in view, #536)
    Ed.commit(g);
    Ed.place(g, l, c, undefined, scroll);
  },
  render(g, caret, col, full) {
    const t0 = performance.now(), v = g.view;
    if (full && v._fresh !== v.cm.state) { Ed.lpBust(); if (v._lpFx) v.cm.dispatch({ effects: v._lpFx.of(null) }); }   // vault changed: links/images re-resolve
    const did = Ed.commit(g);
    g.lpLines = v.cm.state.doc.lines;
    v.note = typeof curOf === "function" ? curOf(g) : null;
    if (caret != null && caret >= 0) Ed.place(g, caret, col || 0);
    if (!did && typeof perf !== "undefined" && perf.mark)       // a change marks ed_patch in onUpdate
      perf.mark("ed_patch", t0, { lines: g.lpLines, patched: 0, full: false });
    return Promise.resolve();
  },
  patchRow() {},                                       // CM6 redraws what changed
  replace(g, s, text, kind) {                          // splice [a,b) with `text`
    if (!Ed.cm(g)) {                                   // a cm-less model (selfTest fixtures): splice the array
      const L = Ed.lines(g), A = s.a, B = s.b, ins = String(text == null ? "" : text).replace(/\r\n?/g, "\n").split("\n");
      const head = L[A.l].slice(0, A.c), tail = (L[B.l] || "").slice(B.c);
      L.splice(A.l, B.l - A.l + 1, ...(ins.length === 1 ? [head + ins[0] + tail] : [head + ins[0], ...ins.slice(1, -1), ins[ins.length - 1] + tail]));
      Ed.snap(g, kind || "type");
      return Ed.after(g, A.l + ins.length - 1, ins.length === 1 ? A.c + ins[0].length : ins[ins.length - 1].length);
    }
    const cm = g.view.cm, a = Ed.off(g, s.a.l, s.a.c), b = Ed.off(g, s.b.l, s.b.c);
    const ins = String(text == null ? "" : text).replace(/\r\n?/g, "\n");
    kind = kind || "type"; g.view._snap = null;
    cm.dispatch({ changes: { from: a, to: b, insert: ins }, selection: { anchor: a + ins.length },
                  scrollIntoView: true,
                  annotations: kind === "type" ? [CMs.Transaction.userEvent.of("input.type")]
                    : [CMc.isolateHistory.of("full"), CMs.Transaction.userEvent.of("os." + kind)] });
  },
  slice(g, s) { if (!Ed.cm(g)) return Ed.text(g).slice(Ed.off(g, s.a.l, s.a.c), Ed.off(g, s.b.l, s.b.c)); return g.view.cm.state.sliceDoc(Ed.off(g, s.a.l, s.a.c), Ed.off(g, s.b.l, s.b.c)); },
  /* ---------- selection, in model coords {l, c} ---------- */
  sel(g) {
    const cm = Ed.cm(g); if (!cm) return null;
    const r = cm.state.selection.main, a = Ed.lc(g, r.from), b = Ed.lc(g, r.to);
    return { a, b, empty: r.empty };
  },
  caret(g) { const s = Ed.sel(g); return s ? s.b : null; },
  caretLC(g) { const c = Ed.caret(g) || { l: 0, c: 0 }; return [c.l, c.c]; },
  focusPos(g) { const cm = Ed.cm(g); return cm ? Ed.lc(g, cm.state.selection.main.head) : null; },
  place(g, l, c, focus, scroll) {                      // caret to (line,col); never scrolls (R17) unless asked
    const cm = Ed.cm(g); if (!cm) return;
    const at = Ed.off(g, l, c);
    // #536: a keyboard edit (Enter) keeps the caret in view like stock: nearest edge, in the SAME
    // transaction (no extra dispatch or layout pass); a caret already in view does not scroll
    cm.dispatch(scroll ? { selection: { anchor: at }, effects: CMv.EditorView.scrollIntoView(at, { y: "nearest", yMargin: Ed.ENTER_YM }) }
                       : { selection: { anchor: at } });
    if (focus !== false && !cm.hasFocus) cm.focus();
    Ed.mark(g, Ed.focusPos(g).l);
  },
  /* goal mt-fix: the caret at (line,col) WITHOUT opening the raw row there — a freshly opened note (and reading ->
     edit) puts the caret at 0:0, focused, as in stock, so typing lands at the top and plugins see the selection
     change (dataview inline queries, templater cursor); the row only opens once the user moves or types. */
  home(g, l, c, focus) {
    const cm = Ed.cm(g); if (!cm) return;
    cm.dispatch({ selection: { anchor: Ed.off(g, l, c) }, annotations: Ed.HOME_SEL ? [Ed.HOME_SEL.of(true)] : [] });
    if (focus !== false && !cm.hasFocus) cm.focus();
    Ed.mark(g, -1);
  },
  extendTo(g, l, c) {
    const cm = Ed.cm(g); if (!cm) return;
    cm.dispatch({ selection: { anchor: cm.state.selection.main.anchor, head: Ed.off(g, l, c) } });
    Ed.mark(g, l);
  },
  selectAll(g) {
    const cm = Ed.cm(g); if (!cm) return;
    cm.dispatch({ selection: { anchor: 0, head: cm.state.doc.length } });
    Ed.census();
  },
  // R17 undo/redo re-rendered the caret into the note, which took the keyboard there
  // (find bar Ctrl+Z hands focus back to the text, R26.20) — CM6 history does not focus
  undo(g) { const cm = Ed.cm(g); if (cm) { CMc.undo(cm); if (!cm.hasFocus) cm.focus(); } },
  redo(g) { const cm = Ed.cm(g); if (cm) { CMc.redo(cm); if (!cm.hasFocus) cm.focus(); } },
  edited(g) { const cm = Ed.cm(g); return !!cm && CMc.undoDepth(cm.state) > 0; },   // changed since it was loaded; unlike bufDirty an autosave does not clear it
  focus(g) { const cm = Ed.cm(g); if (cm) cm.focus(); },
  pos(g, node, off) {                                  // DOM position -> {l, c}
    const cm = Ed.cm(g); if (!cm || !node || !cm.contentDOM.contains(node)) return null;
    try { return Ed.lc(g, cm.posAtDOM(node, off)); } catch (_) { return null; }
  },
  rowOf(node) {
    const e = node && (node.nodeType === 3 ? node.parentElement : node);
    return e && e.closest ? e.closest(".cm-line") : null;
  },
  rowAt(g, l) {                                        // the rendered line l (null off the viewport)
    const cm = Ed.cm(g); if (!cm) return null;
    const d = cm.state.doc; if (l < 0 || l >= d.lines) return null;
    const from = d.line(l + 1).from, vp = cm.viewport;
    if (from < vp.from || from > vp.to) return null;
    try { const { node } = cm.domAtPos(from); return Ed.rowOf(node); } catch (_) { return null; }
  },
  rows(g) { const cm = Ed.cm(g); return cm ? cm.contentDOM.querySelectorAll(".cm-line") : []; },
  wake(g, l) { return Ed.rowAt(g, l); },
  wakeView() {},                                       // CM6 renders its own viewport
  reveal() {},                                         // LP reveal = decorations (selection-driven)
  /* ---------- census readers on CM6 geometry ---------- */
  /*#census-fn*/
  rvTok(g) {
    if (!g.lp) return "";
    if (g.lp.classList.contains("src")) return " [rv:src]";
    return " [rv:" + ((g.lp._rvs && g.lp._rvs.length) ? g.lp._rvs.join(",") : "-") + "]";
  },
  /* ---------- wiring ---------- */
  G(v) { const p = v.cm && v.cm.dom.closest(".pane"); return p && p._g ? p._g : v.g; },
  /* perfslow (note_open ceiling 100 ms): the first note that shows a heading size, a
     fence or inline code paid WebKit's font setup for each new face/size inside its
     open — style recalc resolves a font per (family, weight, style, size) and the
     first use of each one builds it (box, perfslow fixture: an 81-line note with
     h2/h3 + a fence spent 40 ms in style for 58 elements; the same rows without those
     faces 2-3 ms). Done once after boot instead, in idle time, ONE face per idle
     callback, at most 50 ms apart (~13 ms each on the box: no step holds the main
     thread long, all 12 land well inside the first second after boot): an
     off-screen, hidden .lp row in the pane with that face, styled + laid out, removed
     in the same task (no frame and no other script sees it). A face it does not cover,
     or one an open reaches first, simply costs what it cost before. */
  FACES: ["h h1", "h h2", "h h3", "h h4", "h h5", "h h6", "b", "i", "bi", "code", "fence", "task"],
  fontWarm(g) {
    if (Ed._fw || !g || !g.lp) return;
    Ed._fw = { i: 0, ms: 0 };
    const idle = typeof requestIdleCallback === "function"
      ? f => requestIdleCallback(f, { timeout: 50 }) : f => setTimeout(f, 16);
    const step = () => {
      const c = Ed.FACES[Ed._fw.i++], host = g.lp && g.lp.parentNode;
      if (!c || !host || !host.isConnected) return;
      const t0 = performance.now(), w = Ed.el("div", "lp"), row = Ed.el("div", "cm-line lprow"), s = Ed.el("span", c);
      w.setAttribute("aria-hidden", "true");
      w.style.cssText = "position:absolute;left:-10000px;top:0;width:600px;visibility:hidden;pointer-events:none";
      s.textContent = "Warm up the quick fox 0123456789 *_-[]()";
      row.appendChild(s); w.appendChild(row); host.appendChild(w);
      void w.offsetHeight;
      w.remove();
      Ed._fw.ms += performance.now() - t0;
      idle(step);
    };
    idle(step);
  },
  /* perfslow (note_open ceiling 100 ms): CM6 mounts its style modules on EVERY new
     EditorView and EVERY setState (view.mountStyles -> style-mod 4.1.3 StyleSet.mount).
     With the document as root, style-mod keeps one <style> tag and rewrites its
     textContent on every mount, even when the module list is unchanged: the sheet is
     replaced and the whole document restyles (box, perfslow fixture: 13-17 ms per
     rewrite; a note open into a new view paid it twice, mkView + setText). A mount
     that would leave the set exactly as it is — style-mod's own walk: every module
     already present, in order — is skipped; a new or reordered module still takes
     style-mod's own path. Hence also ONE shared view theme (Ed.viewTheme): a theme
     built per mount is a NEW module each time and would always rewrite. */
  styleOnce() {
    if (Ed._smOnce) return;
    for (const s of Object.getOwnPropertySymbols(document)) {
      const set = document[s];
      if (!set || typeof set.mount !== "function" || !Array.isArray(set.modules) || !set.styleTag) continue;
      const mount = set.mount;
      set.mount = function (mods, root) {
        const m = this.modules; let j = 0, same = this.styleTag.parentNode === (root.head || root);
        for (let k = 0; same && k < mods.length; k++) { const i = m.indexOf(mods[k]); if (i < j) same = false; else j = i + 1; }
        return same ? undefined : mount.call(this, mods, root);
      };
      Ed._smOnce = true;
      return;
    }
  },
  /* #51: drop of rich text. Stock 1.13.7 turns a dropped text/html payload into
     Markdown (**bold**, _it_, [t](url), - li), exactly as its paste does; CM6 alone
     inserts only text/plain, so links and formatting were flattened. The converter is
     the plugin API's htmlToMarkdown (inert parse, every text node escaped, unsafe URLs
     dropped). true = handled; false leaves the drop to CM6 (files, a move inside the
     editor, no html, no converter, nothing converted). Placed and selected like CM6's
     own drop, one "input.drop" undo step. A browser LINK drag (<a href> + a remote
     text/uri-list) reaches here too since src-tauri/src/xdnd.rs stopped claiming remote
     uri-lists as file drops (#51 "094 still eats links"): it lands as [title](url). */
  htmlDrop(e, view) {
    const dt = e && e.dataTransfer;
    if (!dt || !view || e.defaultPrevented || view.state.readOnly) return false;
    if (view.inputState && view.inputState.draggedContent) return false;
    if (dt.files && dt.files.length) return false;
    // PR #65 review F1: NOT window.__osPluginHost at drop time — the loader's seal() narrows it to
    // {censusTok} before the first plugin runs; main.js hands the converter over at load (Ed.h2m)
    const h2m = typeof Ed.h2m === "function" ? Ed.h2m : null;
    let html = "";
    try { html = String(dt.getData("text/html") || ""); } catch (_) {}
    if (!h2m || !html.trim()) return false;
    let md = "";
    try { md = String(h2m(html) || ""); } catch (_) { return false; }
    if (!md) return false;
    const r = view.posAtCoords({ x: e.clientX, y: e.clientY }, false);
    e.preventDefault();
    view.focus();
    view.dispatch({ changes: { from: r, insert: md }, selection: { anchor: r, head: r + md.length }, userEvent: "input.drop" });
    return true;
  },
  /* #143: paste of rich text. Stock 1.13.7 pastes a clipboard carrying text/html as its
     Markdown ([t](url), **b**, *i*, # h, - li, code, > quote) — the SAME conversion as its
     drop (harness docs/issue-51/STOCK.md "paste of the same data: identical result"), so this
     reuses htmlDrop's converter and guards exactly: Ed.h2m = the plugin API's htmlToMarkdown
     (inert parse, every text node escaped, javascript:/data: URLs dropped; the html itself
     never reaches the DOM). Mounted Prec.low, after gh-paste's attachPaste (#19: an image on
     the clipboard is claimed first) and after the plugin "editor-paste" hooks (their
     preventDefault wins). true = handled; false leaves the paste to CM6 (plain-only clipboard,
     no converter, nothing converted). Replaces the selection like CM6's own paste, caret after
     the inserted text, one "input.paste" undo step (the transactionExtender in mount()). */
  htmlPaste(e, view) {
    const dt = e && e.clipboardData;
    if (!dt || !view || e.defaultPrevented || view.state.readOnly) return false;
    const h2m = typeof Ed.h2m === "function" ? Ed.h2m : null;
    let html = "";
    try { html = String(dt.getData("text/html") || ""); } catch (_) {}
    if (!h2m || !html.trim()) return false;
    let md = "";
    try { md = String(h2m(html) || ""); } catch (_) { return false; }
    if (!md) return false;
    e.preventDefault();
    // #415: the html's Markdown wins (a browser link copy pastes [t](url), stock H01); only when that
    // Markdown is itself a bare URL does it wrap the selection like a plain URL paste (stock H06)
    view.dispatch(Ed.linkPaste(view.state, md) || view.state.replaceSelection(md), { scrollIntoView: true, userEvent: "input.paste" });
    return true;
  },
  /* #415: a URL pasted over selected text makes that text a link, as stock 1.13.7 (harness phase
     pasteurl; black-box rows of the goal paste415 probes, live preview = source): every range of the
     selection non-empty and on ONE line, and the pasted text a URL (Ed.isLinkUrl) -> each range S
     becomes `[S](T)`, S and T byte for byte (no escaping, no trim), the whole `[S](T)` selected with
     the range's direction kept, one "input.paste" undo step. Anything else returns null = the normal
     paste ("When the pasted content is not a link, the default behavior is unchanged."). Mixed
     selections (an empty or multi-line range among them) are left to the normal paste. */
  linkPaste(st, text) {
    const t = String(text == null ? "" : text);
    if (!st || st.readOnly || !Ed.isLinkUrl(t)) return null;
    const rs = st.selection.ranges;
    if (!rs.length || rs.some(r => r.empty || st.doc.lineAt(r.from).number !== st.doc.lineAt(r.to).number)) return null;
    return st.changeByRange(r => {
      const ins = "[" + st.sliceDoc(r.from, r.to) + "](" + t + ")", end = r.from + ins.length;
      return { changes: { from: r.from, to: r.to, insert: ins },
               range: r.anchor <= r.head ? CMs.EditorSelection.range(r.from, end) : CMs.EditorSelection.range(end, r.from) };
    });
  },
  /* #415: "is this pasted text a URL" exactly as far as stock was observed (goal paste415 rows C*, R*):
     no space and no line feed anywhere (stock pastes `https://a b`, ` https://x`, `https://x\n` as text),
     then an absolute URL in the WHATWG sense, checked here without the platform URL parser (WebKitGTK
     and Chromium differ at the edges; this is pure and unit-tested in JavaScriptCore,
     src-tauri/tests/pasteurl.rs): leading/trailing C0 controls stripped and tab/CR removed as the URL
     parser does, a scheme = letter then letters/digits/+-. then ':' (so 1:2, a_b:c, git@host:x,
     www.example.com, //host are text); for the special schemes http(s)/ws(s)/ftp a non-empty host
     without forbidden host characters and a port <= 65535 (`https://`, `http://%%zz`, `:99999` are
     text); every other scheme (mailto:, obsidian://, file:, tel:, urn:, foo:) is a URL as is. */
  isLinkUrl(text) {
    const t = String(text == null ? "" : text);
    if (!t || /[ \n]/.test(t)) return false;
    const s = t.replace(/^[\u0000- ]+|[\u0000- ]+$/g, "").replace(/[\t\r]/g, "");
    const m = /^([A-Za-z][A-Za-z0-9+.\-]*):([\s\S]*)$/.exec(s);
    if (!m) return false;
    if (!/^(https?|wss?|ftp)$/i.test(m[1])) return true;
    const auth = m[2].replace(/^[\/\\]+/, "").split(/[\/\\?#]/)[0];
    const hp = auth.slice(auth.lastIndexOf("@") + 1);
    let host = hp, port = "";
    if (hp.startsWith("[")) {
      const close = hp.indexOf("]");
      if (close < 0 || !/^\[[0-9A-Fa-f:.]+\]$/.test(hp.slice(0, close + 1))) return false;
      host = hp.slice(0, close + 1); port = hp.slice(close + 1);
      if (port && !port.startsWith(":")) return false;
      port = port.slice(1);
    } else {
      const c = hp.indexOf(":");
      if (c >= 0) { host = hp.slice(0, c); port = hp.slice(c + 1); }
      if (/[\u0000-\u001f#%\/:<>?@\[\\\]^|\u007f]/.test(host)) return false;
    }
    if (!host) return false;
    return port === "" || (/^[0-9]+$/.test(port) && Number(port) <= 65535);
  },
  /* #415: Ctrl+V of a clipboard without text/html: the URL-over-selection link (Ed.linkPaste), else
     false = CM6's own paste. Prec.low after Ed.htmlPaste, like it after attachPaste + plugin hooks. */
  urlPaste(e, view) {
    const dt = e && e.clipboardData;
    if (!dt || !view || e.defaultPrevented) return false;
    let text = "";
    try { text = String(dt.getData("text/plain") || ""); } catch (_) { return false; }
    const spec = Ed.linkPaste(view.state, text);
    if (!spec) return false;
    e.preventDefault();
    view.dispatch(spec, { scrollIntoView: true, userEvent: "input.paste" });
    return true;
  },
  /* #143: Ctrl/Cmd+Shift+V pastes PLAIN text, as stock (Chromium's paste-as-plain-text). Not
     left to the webview: WebKitGTK's own binding is not a contract, so the key reads the
     clipboard's text through the same Rust path as the menu's "Paste as plain text"
     (ui/edmenu.js clipPaste -> clip_text) and inserts it as one "input.paste" step, caret after.
     clip_text is async (PR #146 review): the text goes where the selection was AT THE KEYPRESS
     while the document is unchanged (a caret moved in between does not redirect it); if the
     document was edited meanwhile the old ranges no longer name the same text, so it follows
     the current selection, as a keystroke would. */
  plainPaste(view) {
    if (!view || view.state.readOnly || typeof inv !== "function") return false;
    const doc0 = view.state.doc, sel0 = view.state.selection;
    Promise.resolve(inv("clip_text")).then(t => {
      if (!t || view.state.readOnly) return;
      const st = view.state.doc === doc0 ? view.state.update({ selection: sel0 }).state : view.state;
      // #415: a URL over selected text links it here too (stock Ctrl+Shift+V rows K01/H04)
      view.dispatch(Ed.linkPaste(st, String(t)) || st.replaceSelection(String(t)), { scrollIntoView: true, userEvent: "input.paste" });
    }, err => { console.warn("clip_text:", err); const m = String(err && err.message || err); if (/^EPERM: /.test(m) && typeof say === "function") say(m, "secclip"); });   // #144: the refusal names its toggle
    return true;
  },
  mount(v) {
    const G = () => Ed.G(v);
    Ed.lazyValue(v);
    v._ext = [
      Ed.HIST.of(Ed.histExt()),
      // R17.8: only an uninterrupted TYPING burst coalesces; every other edit
      // kind (CM6's own paste/drop/cut included) is its own undo step
      // ED-3: a plugin's Editor-API edit opens its own step, and its follow-up edit within
      // PLUGIN_JOIN_MS (Obsidian's CM6 newGroupDelay) joins it, as in stock: templater's
      // insert + cursor jump undo as ONE step; typing after a plugin edit starts a new one
      Ed.EDIT_KIND,
      Ed.WC,   // flat-keys: the status bar word count, carried per change
      CMs.EditorState.transactionExtender.of(tr => {
        if (!tr.docChanged || tr.isUserEvent("undo") || tr.isUserEvent("redo") || tr.annotation(CMc.isolateHistory) != null) return null;
        const last = tr.startState.field(Ed.EDIT_KIND, false), plug = !!tr.annotation(Ed.PLUGIN_EDIT);
        if (plug) return last && last.k === "plugin" && (tr.annotation(CMs.Transaction.time) || Date.now()) - last.t < Ed.PLUGIN_JOIN_MS
          ? null : { annotations: CMc.isolateHistory.of("before") };
        if (tr.isUserEvent("input.type")) return last && last.k === "plugin" ? { annotations: CMc.isolateHistory.of("before") } : null;
        return { annotations: CMc.isolateHistory.of("full") };
      }),
      // the editor's own keys (Ed.onKey) are a keymap `any` binding, not a keydown
      // handler: CM6 merges every keymap's commands for a key into one run list in
      // precedence order, so a plugin binding at a higher precedence
      // (registerEditorExtension(Prec.highest(keymap.of([{key:"Tab", run}])))) runs
      // first and, when its command returns false, ours still runs. A keydown
      // handler here ran ahead of the keymap handler and swallowed Tab/Enter/... for
      // every plugin keymap (Advanced Tables' Tab only indented).
      // #143: Ctrl/Cmd+Shift+V = paste as plain text (stock); ahead of Ed.onKey in the same keymap
      CMv.keymap.of([{ key: "Mod-Shift-v", run: view => Ed.plainPaste(view) },
                     { any: (view, e) => { Ed.spaceKey(e); Ed.onKey(G(), e); return e.defaultPrevented; } }]),
      // #424: WebKitGTK types the SPACE key as U+00A0 at a text-node boundary (after the "#" of a #dddd tag
      // pill); CM6 reads it back verbatim, "#\u00a0dddd" is no heading and the NBSP was saved. Stock 1.13.7
      // stores 0x20 (harness 927-mdformat MF-01). Ahead of wrapSel: same input, first claim wins.
      CMv.EditorView.inputHandler.of((view, from, to, text) => Ed.blankLiType(v, view, from, to, text) || Ed.nbspFix(view, from, to, text)),
      // gh #43: a pair char typed over a selection wraps it, as stock does (Settings > Editor
      // "Auto pair brackets" / "Auto pair Markdown syntax"): the selection stays on the inner
      // text, so [ then [ makes [[sel]] and * then * makes **sel** (harness docs/issue-43/STOCK.md)
      CMv.EditorView.inputHandler.of((view, from, to, text) => Ed.wrapSel(view, text)),
      CMv.EditorView.domEventHandlers({
        beforeinput: (e) => {
          const g = G();
          if (g && !v._sp && !e.isComposing && typeof otel !== "undefined" && otel.begin)
            v._sp = otel.begin("key_to_paint", { key: e.inputType, note_lines: g.lpLines || 0 });
          return false;
        },
        blur: () => { if (typeof hideAc === "function") setTimeout(hideAc, 100); return false; },
        // gh-paste (#19): a PNG on the clipboard (a screenshot) is saved into the vault and
        // embedded, like stock (ui/main.js attachPaste); true = claimed, CM6 does not paste text
        paste: (e) => typeof attachPaste === "function" ? attachPaste(G(), e) : false,
      }),
      // #51: a drop carrying text/html (a selection dragged from a browser) keeps its
      // formatting and links as Markdown, like stock 1.13.7 (harness docs/issue-51/STOCK.md);
      // files, an in-editor move and an html-less drop stay CM6's own drop. Prec.low (PR #65
      // review F2): after the plugin hooks (editor-api.js hooks(), default precedence), so a
      // plugin's "editor-drop" sees the drop first and its preventDefault wins, as in stock
      // #143: a paste carrying text/html pastes its Markdown, like stock (Ed.htmlPaste); same
      // Prec.low as the drop, so attachPaste (#19, image first) and plugin "editor-paste" go first
      CMs.Prec.low(CMv.EditorView.domEventHandlers({ drop: (e, view) => Ed.htmlDrop(e, view),
                                                    paste: (e, view) => Ed.htmlPaste(e, view) || Ed.urlPaste(e, view) })),
      CMv.EditorView.lineWrapping,
      CMv.EditorView.contentAttributes.of({ spellcheck: "false", autocorrect: "off", autocapitalize: "off" }),
      Ed.viewTheme || (Ed.viewTheme = CMv.EditorView.theme({ "&.cm-focused": { outline: "none" }, ".cm-scroller": { fontFamily: "inherit", lineHeight: "inherit" },
                             ".cm-content": { padding: "0" }, ".cm-line": { padding: "0" } })),
      CMv.EditorView.updateListener.of(u => Ed.onUpdate(G(), v, u)),
      // #241: this editor paints the NATIVE caret (no drawSelection). When an edit
      // changes the line's syntax tree (Backspace into `**strong**` / `[[link]]`, the
      // mark stops parsing), CM6 re-renders the line's inline DOM and re-collapses the
      // DOM selection into the NEW text node at the same logical offset. WebKitGTK
      // neither invalidates the old caret rect nor restarts the blink for that
      // programmatic move: the caret stays drawn at the old x, or invisible, for up
      // to a blink period. Re-adding the same range is a real selection change for
      // WebKit (repaint at the new rect + blink restart); CM6 reads it back as equal
      // to its state, so no transaction follows.
      CMv.EditorView.updateListener.of(u => Ed.caretRepaint(u)),
      CMv.EditorView.updateListener.of(u => Ed.bodyCaret(u.view)),   // #784
      Ed.lpExt ? Ed.lpExt(v, G) : [],
      // #572: the find/search marks are an OVERLAY. A mark decoration with HIGHER precedence is drawn INSIDE and
      // is split on the boundaries of lower-precedence ones; mounted after Ed.lpExt (= lower) the "sc"/"fd" span
      // was the OUTER node and CM6 cut the live-preview <a>/<strong>/<em>/<code> it crossed in two (a bare URL
      // became two links). Highest: the highlight nests inside every rendered element and splits only itself.
      CMs.Prec.highest(Ed.hlExt(v)),
      Ed.bidiExt(),   // app-i18n phase B: the text direction follows the note, not the UI language
    ];
    if (Ed.PX) { v._pxI = v._ext.length; v._ext.push(Ed.PX.of(Ed.pxExt(v))); }   // editor-api: plugin extensions (empty until a plugin loads)
    v._csI = v._ext.length; v._ext.push(Ed.csMountExt());   // #538 Cursor style: tracker + cursor-layer compartment, refreshed by every fresh state (Ed.setText)
    v._fhI = v._ext.length; v._ext.push(Ed.fhMountExt());   // fold-heading: arrows + fold state compartment (Ed.setFoldHeading swaps it live)
    v._vimI = v._ext.length; v._ext.push(Ed.vimMountExt());   // #657 Vim key bindings: compartment (Prec.highest inside), Ed.setVim swaps it live
    if (Ed.TPLC) { v._tplI = v._ext.length; v._ext.push(Ed.TPLC.of(Ed.tplHlExt())); }   // goal tpl-parity: <% %> highlighting (ui/templates.js), swapped live by Ed.tplHlSync
    const cm = new CMv.EditorView({ state: CMs.EditorState.create({ doc: (v.lines || [""]).join("\n"), extensions: v._ext }) });
    Ed.styleOnce();
    const lp = v.lp;
    v.cm = cm; v._Ld = null;
    cm._osv = v;                                     // fold-heading: view -> its note (v.name) for the fold record
    lp.textContent = ""; lp.appendChild(cm.dom); lp._cm = cm;
    // #125/#137: cm.scrollDOM is THE scroller (style.css .lp.cmown); .lp is a layout box
    lp.classList.add("cmown");
    if (lp.dataset.title) cm.scrollDOM.dataset.title = lp.dataset.title; else delete cm.scrollDOM.dataset.title;
    // g.lp.focus() (tab switch, palette close, title edit) = focus the editor
    lp.focus = () => { if (!cm.hasFocus) cm.focus(); };
    Ed.wheelOwn(cm.scrollDOM);
    Ed.scrollKeep(cm);   // #697: a CM6 redraw does not move the scroller
    return lp;
  },
  onUpdate(g, v, u) {
    Ed.kroMap(u);
    if (!g || g.view !== v) { if (u.docChanged && v.editor) { if (v._edLazy) v._edStale = true; else v.editor.value = u.state.doc.toString(); } return; }
    if (u.docChanged) {
      const t0 = performance.now(), d = u.state.doc;
      g.lpLines = u.state.doc.lines;
      // R25.13d: the search-jump offsets follow EVERY doc change (typed keys go through
      // CM6 input, not Ed.replace); last change first, so earlier offsets stay in A coords
      if (typeof scLive === "function" && scLive(g)) {
        const ch = [];
        u.changes.iterChanges((fa, ta, fb, tb, ins) => ch.push([fa, ta, ins.length]));
        for (let i = ch.length - 1; i >= 0; i--) scShift(g, ch[i][0], ch[i][1], ch[i][2]);
      }
      let tt = Ed._tt ? performance.now() : 0;         // #128 sub-timings (task_toggle)
      Ed.sync(g);
      if (tt) { Ed.ttAdd("sync_ms", tt); tt = performance.now(); }
      if (typeof scheduleSave === "function") scheduleSave(g);
      if (tt) { Ed.ttAdd("save_ms", tt); tt = performance.now(); }
      if (typeof showAc === "function") showAc(g);
      if (tt) Ed.ttAdd("ac_ms", tt);
      if (v._sp) { const sp = v._sp; v._sp = null; if (otel.paint) otel.paint(sp); }
      if (typeof perf !== "undefined" && perf.mark) {
        // R18 ed_patch = the JS work after ONE doc change (CM6 redraws only the
        // lines it touched); "patched" = lines the change spans in the new doc.
        let n = 0;
        u.changes.iterChangedRanges((fa, ta, fb, tb) => { n += d.lineAt(tb).number - d.lineAt(fb).number + 1; });
        // flat-keys (#474): the O(note) recomputes a key must not trigger, as running totals (harness phase
        // flatkeys diffs them across a typing burst): math full scans / carried changes, word count full / step;
        // wc = the carried word count itself (checked against the bytes on disk)
        const mn = typeof MathView !== "undefined" && MathView && MathView.n;
        perf.mark("ed_patch", t0, { lines: d.lines, patched: n, full: n >= d.lines && d.lines > 3,
          mv_scan: mn ? mn.scan : -1, mv_carry: mn ? mn.carry : -1, wc_full: Ed.WCN.full, wc_step: Ed.WCN.step,
          wc: Ed.WC ? (u.state.field(Ed.WC, false) ?? -1) : -1 });
      }
    }
    // goal mt-fix: the caret Ed.home placed (note open, reading -> edit) opens no raw row: [mode:lp] stays bare
    if (u.selectionSet || u.docChanged) {
      if (!u.docChanged && Ed.HOME_SEL && u.transactions.some(t => t.annotation(Ed.HOME_SEL))) Ed.census();
      else { const p = Ed.focusPos(g); Ed.mark(g, p ? p.l : -1); }
    }
  },
  /* keys CM6 does not own: Enter (list continuation), Backspace/Delete (model
     deletes), Tab, Home/End, raw-column arrows, undo/redo, select-all — the
     R17 semantics, now on the CM6 selection */
  WRAP: { "[": "]", "(": ")", "{": "}", "*": "*", "_": "_", "~": "~", "=": "=", "`": "`", "$": "$", "\"": "\"", "'": "'" },
  /* #424: the plain SPACE key (no AltGr/Ctrl/Alt/Meta: AltGr+Space is a deliberate NBSP on several layouts and
     stays one) arms a short window; an input in it that inserts U+00A0 is that space as WebKit rendered it and
     goes in as an ASCII space. Pastes and drops do not come through inputHandler, so an NBSP pasted stays. */
  _spAt: 0,
  SPACE_MS: 1000,
  spaceKey(e) {
    Ed._spAt = e && e.key === " " && !e.ctrlKey && !e.altKey && !e.metaKey && !e.isComposing
      && !(e.getModifierState && e.getModifierState("AltGraph")) ? Date.now() : 0;
  },
  /* gh #571: on a BLANK item in live preview ("- ", "1. ") the caret sits at the line end, after the
     marker, but its trailing space is a box-less .mk (display:none) and WebKit types at the nearest
     rendered spot, INSIDE the marker text ("-z " instead of "- z"). The state's caret is where the user
     sees it: the character goes there. A caret really inside the marker (raw "-" revealed) is untouched. */
  blankLiType(v, view, from, to, text) {
    if (!v || !v.lp || Ed.lpSrc(v) || view.composing || from !== to) return false;
    const m = view.state.selection.main;
    if (!m.empty || view.state.selection.ranges.length !== 1) return false;
    const ln = view.state.doc.lineAt(m.head), b = /^(\s*)(?:[-*+]|\d+[.)]) $/.exec(ln.text);
    if (!b || m.head !== ln.to || from <= ln.from + b[1].length || from >= ln.to) return false;
    let ins = text;
    if (Ed._spAt && ins.indexOf("\u00a0") >= 0) { ins = ins.replace(/\u00a0/g, " "); Ed._spAt = 0; }
    view.dispatch({ changes: { from: ln.to, insert: ins }, selection: { anchor: ln.to + ins.length },
                    userEvent: "input.type", scrollIntoView: true });
    return true;
  },
  nbspFix(view, from, to, text) {
    if (!Ed._spAt || view.composing || text.indexOf("\u00a0") < 0) return false;
    if (Date.now() - Ed._spAt > Ed.SPACE_MS) { Ed._spAt = 0; return false; }
    Ed._spAt = 0;
    const ins = text.replace(/\u00a0/g, " ");
    view.dispatch({ changes: { from, to, insert: ins }, selection: { anchor: from + ins.length },
                    userEvent: "input.type", scrollIntoView: true });
    return true;
  },
  wrapSel(view, text) {
    const st = view.state, close = Object.prototype.hasOwnProperty.call(Ed.WRAP, text) ? Ed.WRAP[text] : null;
    if (close == null || view.composing || st.selection.ranges.some(r => r.empty)) return false;
    const n = text.length;
    view.dispatch(st.changeByRange(r => ({
      changes: [{ from: r.from, insert: text }, { from: r.to, insert: close }],
      range: CMs.EditorSelection.range(r.anchor + n, r.head + n),
    })), { userEvent: "input.type", scrollIntoView: true });
    return true;
  },
  /* #291: document-navigation keys -> { to, extend } or null (null = not ours: the key goes on).
     to: "docStart" | "docEnd" | "lineUp" | "lineDown". Measured on stock 1.13.7 (Linux, black box,
     harness phase navkeysstock, 3200-line note, live preview + source):
       Ctrl+Home / Ctrl+End    document start / end, scrolled into view   (+Shift: extend)
       Ctrl+Up / Ctrl+Down     one SOURCE line up / down (not a wrapped row), same column
                               clamped to the line, scrolled only when it leaves the view
     macOS (platform convention, cannot run on the Linux box: unit-tested mapping only):
       Cmd+Up / Cmd+Down       document start / end (+Shift: extend); Cmd+Home/End as before
       Ctrl+Up / Ctrl+Down     not ours (the system's Mission Control / App windows)
     PageDown / PageUp       one page down / up, the view scrolls with the caret (stock src: L1 -> L11
                             -> L32, top L2 -> L13 -> L31), every platform (+Shift: extend); the
                             native page move walks the rendered DOM as well (ours: L1 -> L2 -> L9)
     Alt combinations and Ctrl+Shift+Up/Down are not ours (native/plugins, unchanged). */
  navKey(e, mac) {
    if (!e || e.altKey || e.isComposing) return null;
    const k = e.key, ext = !!e.shiftKey, cmd = !!e.metaKey, ctl = !!e.ctrlKey;
    if (k === "PageDown" || k === "PageUp") return ctl || cmd ? null : { to: k === "PageDown" ? "pageDown" : "pageUp", extend: ext };
    if (k === "Home" || k === "End") {
      // as before #291: either modifier is the document start / end, on every platform
      return ctl || cmd ? { to: k === "End" ? "docEnd" : "docStart", extend: ext } : null;
    }
    if (k !== "ArrowUp" && k !== "ArrowDown") return null;
    const down = k === "ArrowDown";
    if (mac) return cmd && !ctl ? { to: down ? "docEnd" : "docStart", extend: ext } : null;
    return ctl && !cmd && !ext ? { to: down ? "lineDown" : "lineUp", extend: false } : null;
  },
  isMac() { return typeof navigator !== "undefined" && /Mac/.test(navigator.platform || ""); },
  /* 0.9.7 T2 taskcaretmod: Super+Up / Super+Down (no other modifier) do NOT move the caret on Linux /
     Windows (stock 1.13.7 observed black box, harness probe tcmstock: from 1:0 under "- [ ] top task",
     Super+Up stays at 1:0). WebKitGTK reports the X Super modifier (Mod4) as NO modifier on the arrow
     key (metaKey false: GDK_SUPER_MASK is not GDK_META_MASK), so the webview ran it as a PLAIN Up:
     the caret moved onto the task row and gh #46's taskSnap put it behind "- [ ] " (0:6).
     held = the Super key itself is down (Ed.superHeld, tracked from its own keydown/keyup below),
     for the WebKitGTK case; metaKey / getModifierState cover engines that do report it.
     macOS: Cmd+Up/Down is Ed.navKey's (document start / end), never this. -> true = swallow the key. */
  superStay(e, mac, held) {
    if (!e || mac || e.isComposing || e.ctrlKey || e.altKey || e.shiftKey) return false;
    if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return false;
    const ms = typeof e.getModifierState === "function" && ["Meta", "OS", "Super"].some(m => { try { return e.getModifierState(m); } catch (_) { return false; } });
    return !!(e.metaKey || held || ms);
  },
  isSuperKey(e) { return !!e && (/^(Meta|OS|Super)$/.test(e.key || "") || /^(Meta|OS)(Left|Right)$/.test(e.code || "")); },
  superHeld: false,
  /* #291: the target of a navKey result in (line,col), from the caret's head f and the lines L.
     lo = the first line the caret may stand on (live preview: the line after the Properties block,
     stock lands Ctrl+Home there; 0 otherwise). goal = the column a run of Ctrl+Up/Down keeps
     (stock: the column survives a shorter or empty line in between), default f.c. */
  navTarget(nav, f, L, lo, goal) {
    const last = L.length - 1, top = Math.max(0, Math.min(last, lo | 0));
    if (nav.to === "docStart") return { l: top, c: 0 };
    if (nav.to === "docEnd") return { l: last, c: L[last].length };
    const l = Math.max(Math.min(top, f.l), Math.min(last, f.l + (nav.to === "lineDown" ? 1 : -1)));
    if (l === f.l) return { l: f.l, c: f.c };            // first / last line: the caret stays
    return { l, c: Math.min(goal == null ? f.c : goal, L[l].length) };
  },
  // #291: live preview's first caret line = the line after the atomic Properties block (0 = none)
  navBodyStart(g) {
    const cm = Ed.cm(g), F = g && g.view && g.view._propsF;
    if (!cm || !F) return 0;
    const d = cm.state.field(F, false); if (!d || !d.size) return 0;
    let end = -1; d.between(0, 0, (a, b) => { end = b; });
    return end < 0 || end >= cm.state.doc.length ? 0 : cm.state.doc.lineAt(end).number;   // 1-based line of the end = 0-based next line
  },
  navRun(g, nav) {
    const cm = Ed.cm(g); if (!cm) return;
    if (nav.to === "pageDown" || nav.to === "pageUp") {   // CM6's page commands measure the scroller and scroll it
      Ed._navGoal = null;
      const dn = nav.to === "pageDown";
      (nav.extend ? (dn ? CMc.selectPageDown : CMc.selectPageUp) : (dn ? CMc.cursorPageDown : CMc.cursorPageUp))(cm);
      return;
    }
    const f = Ed.focusPos(g), L = Ed.lines(g), head = cm.state.selection.main.head;
    const line = nav.to === "lineUp" || nav.to === "lineDown";
    const G = Ed._navGoal, goal = line && G && G.cm === cm && G.head === head ? G.col : f.c;
    const t = Ed.navTarget(nav, f, L, Ed.navBodyStart(g), goal);
    if (nav.extend) Ed.extendTo(g, t.l, t.c); else Ed.place(g, t.l, t.c);
    Ed._navGoal = line ? { cm, head: cm.state.selection.main.head, col: goal } : null;
    // the view follows the caret (stock): nearest edge, so a move inside the view does not scroll
    cm.dispatch({ effects: CMv.EditorView.scrollIntoView(cm.state.selection.main.head, { y: "nearest" }) });
  },
  onKey(g, e) {
    if (!g || e.isComposing) return;
    if (typeof acKeydown === "function") { acKeydown(g, e); if (e.defaultPrevented) return; }
    const s = Ed.sel(g); if (!s) return;
    const mod = e.ctrlKey || e.metaKey;
    if (e.key === "Enter" && !mod && !e.altKey) {
      e.preventDefault();
      if (e.shiftKey) Ed.softBreak(g, s); else Ed.enter(g, s);
      return;
    }
    if ((e.key === "Backspace" || e.key === "Delete") && !e.shiftKey && !e.altKey) {
      e.preventDefault();
      return Ed.del(g, s, e.key === "Delete", mod);
    }
    if (e.key === "Tab" || e.code === "Tab") { e.preventDefault(); return Ed.indent(g, s, e.shiftKey); }
    if (e.key === "Enter" && mod) { e.preventDefault(); return; }
    const k = e.key.length === 1 ? e.key.toLowerCase() : e.key;
    if (k === "a" && mod) { e.preventDefault(); return Ed.selectAll(g); }
    if (k === "z" && mod) { e.preventDefault(); return e.shiftKey ? Ed.redo(g) : Ed.undo(g); }
    if (k === "y" && mod) { e.preventDefault(); return Ed.redo(g); }
    // #291: the document-navigation keys run here, on the document (Ed.navKey), never as the
    // webview's native caret move: that one only walks the RENDERED DOM, and CM6 renders a
    // viewport, so on a note longer than it the caret stopped at the viewport edge
    // T2 taskcaretmod: Super+Up/Down stays put (stock), see Ed.superStay
    if (Ed.superStay(e, Ed.isMac(), Ed.superHeld)) { e.preventDefault(); Ed.cmT0 = -1; return; }
    const nav = Ed.navKey(e, Ed.isMac());
    if (nav) { e.preventDefault(); Ed.cmStart(); Ed.navRun(g, nav); return Ed.cmEnd(g); }
    // #672: the caret on the hidden Properties block (a note just opened): CM6 finds no row below a block taller than the view and
    // lets the webview scroll instead, past the caret, and the view jumped back to it later. Down = the first line of the text.
    if (e.key === "ArrowDown" && !mod && !e.altKey && !e.shiftKey) {
      const f = Ed.focusPos(g) || s.b, top = Ed.navBodyStart(g);
      if (f.l < top) { e.preventDefault(); Ed.cmStart(); Ed.place(g, top, 0, true, true); return Ed.cmEnd(g); }
    }
    // fix/097-fixlist: Up/Down (+Shift) leaving / entering a #272 split list row -> Ed.flexMove
    if ((e.key === "ArrowUp" || e.key === "ArrowDown") && !mod && !e.altKey) {
      const cm = Ed.cm(g), down = e.key === "ArrowDown";
      if (cm && Ed.flexNear(cm, down)) {
        if (!e.shiftKey && g.view) g.view._vmove = Date.now();   // gh #46 taskSnap: a plain vertical move
        Ed.cmStart();
        if (Ed.flexMove(cm, down, e.shiftKey)) { e.preventDefault(); return Ed.cmEnd(g); }
      }
      if (cm && Ed.edgeMove(cm, down, e.shiftKey)) { e.preventDefault(); return; }
    }
    if (e.key === "Home" || e.key === "End" || e.key === "ArrowLeft" || e.key === "ArrowRight") Ed.cmStart();
    if (e.key === "Home" || e.key === "End") {
      e.preventDefault();
      // bare Home/End: the line's (smart) home / end (Ctrl/Cmd+Home/End are Ed.navKey's)
      const f = Ed.focusPos(g) || s.b, L = Ed.lines(g), end = e.key === "End";
      const l = mod ? (end ? L.length - 1 : 0) : f.l;
      const c = mod ? (end ? L[l].length : 0) : end ? L[l].length : (f.c === Ed.homeCol(g, l) ? 0 : Ed.homeCol(g, l));
      if (e.shiftKey) Ed.extendTo(g, l, c); else Ed.place(g, l, c);
      return Ed.cmEnd(g);
    }
    if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
      if (mod || e.altKey) { Ed.cmT0 = -1; return; }
      const back = e.key === "ArrowLeft";
      if (!e.shiftKey && !s.empty) { e.preventDefault(); const p = back ? s.a : s.b; Ed.place(g, p.l, p.c); return Ed.cmEnd(g); }
      const f = (e.shiftKey && Ed.focusPos(g)) || (back ? s.a : s.b);
      const n = Ed.step(g, f.l, f.c, back);
      if (!n) { Ed.cmT0 = -1; return; }
      e.preventDefault();
      if (e.shiftKey) Ed.extendTo(g, n.l, n.c); else Ed.place(g, n.l, n.c);
      return Ed.cmEnd(g);
    }
    Ed.cmT0 = -1;
  },
});
/* ---------- census producers on CM6 geometry (same token grammar) ---------- */
// the client box of source line l: the rendered .cm-line, or the height map's
// block for a line outside the viewport
Ed.lineBox = function (g, l) {
  const cm = Ed.cm(g), row = Ed.rowAt(g, l);
  if (row) return row.getBoundingClientRect();
  const b = cm.lineBlockAt(cm.state.doc.line(l + 1).from), c = cm.contentDOM.getBoundingClientRect();
  const top = cm.documentTop + b.top;
  return { top, bottom: top + b.height, height: b.height, left: c.left, right: c.right, width: c.width };
};
/*#census-fn*/
Ed.geom = function (g) {
  const cm = Ed.cm(g);
  if (!cm || !g.lp || !g.lp.isConnected) return "";
  const n = cm.state.doc.lines;
  if (n > 40) return "";
  const b = cm.contentDOM.getBoundingClientRect();   // the text column
  let ys = "", xs = "", cb = "", cr = "";   // cr: [ecr:] checkbox RIGHT edge per row (gh #75 caret probes)
  const r = document.createRange();
  for (let i = 0; i < n; i++) {
    const q = Ed.lineBox(g, i), row = Ed.rowAt(g, i);
    ys += (i ? "," : "") + Math.round(q.top + q.height / 2);
    const box = row && row.querySelector("input.tbox");
    if (box) {
      const bb = box.getBoundingClientRect();
      if (bb.width) cb += (cb ? "," : "") + i + "@" + Math.round(bb.left + bb.width / 2);
      if (bb.width) cr += (cr ? "," : "") + i + "@" + Math.round(bb.right);
    }
    const r0 = row ? Ed.firstRect(row, r) : null;
    xs += (i ? "," : "") + Math.round(r0 ? r0.left : q.left);
  }
  return " [edx:" + Math.round(b.left) + "] [erx:" + xs + "] [ery:" + ys + "]"
    + (cb ? " [ecb:" + cb + "] [ecr:" + cr + "]" : "");
};
/* ---------- KEY BEFORE CLICK (live-preview caret, goal top10-func) ----------
   WebKitGTK hands key and mouse events to the page through separate queues: a
   key still waiting on a busy page is overtaken by a LATER click, so the click
   moves the caret first and the key (typed before it) lands at the click point
   ('**bold** XXand' + a stray space on the clicked line). event.timeStamp keeps
   the input's own time, so the inversion is visible here: a printable keydown
   stamped BEFORE the last mousedown arrived after it. It is typed where the
   caret was when that mousedown came (mapped through every change since),
   never at the click point; consecutive overtaken keys follow each other.
   The recorded position belongs to ONE document: a note load swaps the state
   (setState, no transaction, so onUpdate never sees it) and the position is
   then an offset into a different, maybe shorter doc. mapPos past a changeset's
   length throws a RangeError, and thrown from the top of onUpdate it skipped
   the model sync of EVERY later edit (srclick R25.13m: a search-hit click
   recorded ZC-Click's caret, the hit loaded ZC-Second, and 18 of 19
   BackSpaces were lost). So the record carries its doc and is dropped the
   moment the editor's doc is not that doc any more.
   Census [kro:<keys re-placed>/<ms the last keydown waited>/<stale records dropped>]. */
Ed.kro = { md: null, n: 0, lag: 0, st: 0 };
Ed.kroView = function () {
  const a = document.activeElement, h = a && a.closest ? a.closest(".cm-editor") : null;
  return h && CMv && CMv.EditorView.findFromDOM ? CMv.EditorView.findFromDOM(h) : null;
};
Ed.kroMap = function (u) {                  // keep the pre-click position on the text it pointed at
  const m = Ed.kro.md; if (!m || m.cm !== u.view || !u.docChanged) return;
  if (u.startState.doc !== m.doc || m.pos > u.startState.doc.length) { Ed.kro.md = null; Ed.kro.st++; return; }   // another doc: stale
  m.pos = u.changes.mapPos(m.pos, 1); m.doc = u.state.doc;
};
if (typeof window !== "undefined" && typeof window.addEventListener === "function") {   // a headless loader (tests/listtoggle.rs) has no event target
window.addEventListener("mousedown", e => {
  const cm = e.button === 0 ? Ed.kroView() : null, r = cm && cm.state.selection.main;
  Ed.kro.md = r && r.empty && typeof e.timeStamp === "number" && e.timeStamp > 0 ? { t: e.timeStamp, cm, pos: r.head, doc: cm.state.doc } : null;
}, true);
// T2 taskcaretmod: whether the Super key is down (WebKitGTK does not put it on the arrow key's event, Ed.superStay)
window.addEventListener("keydown", e => { if (Ed.isSuperKey(e)) Ed.superHeld = true; }, true);
window.addEventListener("keyup", e => { if (Ed.isSuperKey(e)) Ed.superHeld = false; }, true);
window.addEventListener("blur", () => { Ed.superHeld = false; });
window.addEventListener("keydown", e => {
  const now = performance.now(), m = Ed.kro.md;
  if (typeof e.timeStamp === "number" && e.timeStamp > 0 && e.timeStamp <= now + 1) Ed.kro.lag = Math.round(now - e.timeStamp);
  if (!m || !(e.timeStamp > 0 && e.timeStamp < m.t) || e.isComposing || e.ctrlKey || e.metaKey || e.altKey
      || typeof e.key !== "string" || [...e.key].length !== 1 || !m.cm.dom.isConnected) return;
  if (m.cm.state.doc !== m.doc) { Ed.kro.md = null; Ed.kro.st++; return; }   // the doc was swapped (a note load) since that mousedown
  e.preventDefault(); e.stopImmediatePropagation();
  const p = Math.min(m.pos, m.cm.state.doc.length);
  m.cm.dispatch({ changes: { from: p, insert: e.key }, annotations: [CMs.Transaction.userEvent.of("input.type")] });
  m.pos = p + e.key.length; m.doc = m.cm.state.doc; Ed.kro.n++;
}, true);
}
Ed.kroTok = function () { return /*#census*/" [kro:" + Ed.kro.n + "/" + Ed.kro.lag + "/" + Ed.kro.st + "]" + /*#/census*/""; };
Ed.caretXY = function (g) {               // caret rect relative to the pane box
  const cm = Ed.cm(g), pr = g.pane.getBoundingClientRect();
  const c = cm && cm.coordsAtPos(cm.state.selection.main.head);
  return c ? [c.left - pr.left, c.bottom - pr.top] : [16, 16];
};
/* the rect a collapsed DOM caret (node, offset) is painted at. In a text node: the collapsed
   Range's own rect (zero inside a display:none marker, which WebKit paints at the row start).
   At an ELEMENT boundary (CM6 parks the selection between child nodes next to a widget, e.g.
   (div.cm-line, k)) WebKit returns no client rects for the collapsed Range although it paints
   the caret against the neighbouring box: so take the first following child that has a box
   (its left edge), else the nearest preceding one (its right edge). Children without a box
   (display:none) are skipped, so a caret next to only hidden nodes still reads 0,0,0.
   Shared by the [crt:] census and the gh #75 selfTest DOM case. */
Ed.caretRect = function (n, o) {
  const Z = { left: 0, top: 0, height: 0, right: 0 }, r = document.createRange();
  try { r.setStart(n, o); r.collapse(true); } catch (_) { return Z; }   // a stale offset: no rect
  const q = r.getClientRects();
  if (q.length) return q[0];
  const b = r.getBoundingClientRect();
  if (b.left || b.top || b.height || n.nodeType !== 1) return b;
  const box = x => {
    if (!x) return null;
    if (x.nodeType === 3) { if (!x.nodeValue) return null; const g = document.createRange(); g.selectNodeContents(x); const t = g.getClientRects(); return t.length ? t[0] : null; }
    const t = x.getClientRects ? x.getClientRects() : [];
    return t.length ? t[0] : null;
  };
  const k = n.childNodes;
  for (let i = o; i < k.length; i++) { const c = box(k[i]); if (c) return { left: c.left, top: c.top, height: c.height, right: c.left }; }
  for (let i = o - 1; i >= 0; i--) { const c = box(k[i]); if (c) return { left: c.right, top: c.top, height: c.height, right: c.right }; }
  return b;
};
/*#census-fn*/
Ed.crtTok = function () {
  const g = typeof fg === "function" ? fg() : null, lp = g && g.lp, cm = Ed.cm(g), sc = cm && cm.scrollDOM;
  if (!lp || !cm || !lp.isConnected || !lp.getClientRects().length) return "";
  // lp= the content origin: the SCROLLER's padding box (cm.scrollDOM owns padding + scrollTop, #125)
  const R = Math.round, s = window.getSelection(), cs = getComputedStyle(sc), b = sc.getBoundingClientRect();
  const ox = R(b.left + sc.clientLeft + parseFloat(cs.paddingLeft)), oy = R(b.top + sc.clientTop + parseFloat(cs.paddingTop) - sc.scrollTop);
  let k = "none", x = 0, y = 0, h = 0, lc = "-";
  if (s && s.rangeCount && s.focusNode) {
    const n = s.focusNode;
    if (!lp.contains(n)) k = "out";
    else {
      k = n === lp || n === cm.contentDOM || n === cm.dom ? "lp"
        : n.nodeType === 3 ? (n.parentElement && n.parentElement.getClientRects().length ? "txt" : "hid")
        : n.nodeName === "BR" ? "br" : n.classList && n.classList.contains("cm-line") ? "row" : "el";
      const c = Ed.caretRect(n, s.focusOffset);
      x = R(c.left); y = R(c.top); h = R(c.height);
      const p = Ed.pos(g, n, s.focusOffset);
      if (p) lc = p.l + "." + p.c;
    }
  }
  const r0 = Ed.rowAt(g, 0), cb = r0 ? r0.getBoundingClientRect() : null;
  const t0 = r0 ? Ed.firstRect(r0, document.createRange()) : null;
  return " [crt:" + k + "|" + x + "," + y + "," + h + "|lp=" + ox + "," + oy
    + "|col=" + (cb ? R(cb.left) + "," + R(cb.right) : "-")
    + "|t0=" + (t0 ? R(t0.left) + "," + R(t0.top) : cb ? R(cb.left) + "," + R(cb.top) : "-")
    + "|ae=" + (cm.hasFocus ? 1 : 0) + "|" + lc + "]";
};
/* ---------- source line <-> scroller pixels, on CM6's height map ----------
   R17 walked g.lp.children (one row per line); CM6 renders only its viewport,
   so line geometry comes from lineBlockAt*, which covers unrendered lines too. */
Ed.lineAtY = function (g, y) {            // client y -> {l, f}: the line under y, f = fraction into it
  const cm = Ed.cm(g); if (!cm) return null;
  const b = cm.lineBlockAtHeight(y - cm.documentTop), d = cm.state.doc;
  const f = b.height > 0 ? Math.min(1, Math.max(0, (y - cm.documentTop - b.top) / b.height)) : 0;
  // #125: a block that replaces several source lines (lp widget) spreads f over them —
  // block start + its own fraction put "just above the next line" on the block's FIRST line
  const a = d.lineAt(b.from).number - 1, n = d.lineAt(b.to).number - a, v = a + Math.min(n - 1e-6, f * n);
  return { l: Math.floor(v), f: v - Math.floor(v) };
};
/* ---------- #125/#137 approach B: CM6 OWNS THE SCROLLER ----------
   cm.scrollDOM is the note scroller of both edit sub-modes (style.css .lp.cmown);
   g.lp is a layout box that never scrolls. CM6 then runs its scroll-anchor
   correction on EVERY measure (it skips it only when its scroll parent is not its
   own scrollDOM and the editor is unfocused with no wheel < 100 ms old — the
   whole bug class: an app px write to g.lp.scrollTop that the next measure of
   estimated lines either undid or never corrected). So nothing below writes a px
   scrollTop of a CM6 scroller: a position is captured as a LINE plus an offset
   and given back to CM6 as a scroll effect that it applies INSIDE its measure
   loop, after the viewport redraw, on its own height map. */
Ed.sc = g => { const cm = Ed.cm(g); return cm ? cm.scrollDOM : g && g.lp; };   // the element that scrolls the edit view
Ed.scOf = el => (el && el._cm ? el._cm.scrollDOM : el);                          // g.lp (or any .lp) -> its scroller
/* off = content-origin offset: documentTop (contentDOM top + padding) minus the
   scroller's inner top, at scrollTop 0 — the scroller padding + inline title
   ::before. Layout-stable across a scroll; re-read at every landing because a
   font change (qfs) re-sizes the title. */
Ed.scOff = function (cm) {
  const sc = cm.scrollDOM;
  return cm.documentTop - (sc.getBoundingClientRect().top + sc.clientTop) + sc.scrollTop;
};
/* CM6's own snapshot effect (EditorView.scrollSnapshot builds the same object):
   inside the measure loop it sets scrollDOM.scrollTop = lineBlockAt(pos).top - ym,
   on the heights measured that very frame. The constructor is taken from a live
   snapshot so no private symbol of the vendored bundle is named here. */
Ed.snapFx = function (cm, pos, ym, xm) {
  const s = cm.scrollSnapshot(), C = s.value.constructor;
  const p = Math.min(cm.state.doc.length, Math.max(0, pos));
  return s.type.of(new C(CMs.EditorSelection.cursor(p), "start", "start", ym, xm == null ? cm.scrollDOM.scrollLeft : xm, true));
};
Ed.scrollToTop = function (cm, top) {   // scroller px (plugin API / "top of note") as a CM6 effect
  if (!cm) return;
  const y = Math.max(0, top) - Ed.scOff(cm), b = cm.lineBlockAtHeight(Math.max(0, y));
  cm.dispatch({ effects: Ed.snapFx(cm, b.from, b.top - Math.max(0, top)) });   // scrollTop = blockTop - ym = top
};
/* the position of the view = the block at the scroller's top edge: its source line
   l (0-based), how far (px) its top sits from the edge (c <= 0 when it straddles
   it) and the fraction f of it scrolled off. Read on CM6's height map, which is
   in step with the drawn rows for any line inside the viewport. */
Ed.snapOf = function (cm) {
  if (!cm || !cm.dom.isConnected || !cm.scrollDOM.getClientRects().length) return null;
  const sc = cm.scrollDOM, off = Ed.scOff(cm), y = sc.scrollTop - off;
  if (sc.scrollTop <= 0) return { l: 0, c: off, f: 0, top: true };   // the title + padding in view: land there
  const b = cm.lineBlockAtHeight(Math.max(0, y)), d = cm.state.doc;
  // l/f spread over the source lines the block replaces (see Ed.landAt); c stays relative to the block top
  const fb = b.height > 0 ? Math.min(1, Math.max(0, (y - b.top) / b.height)) : 0;
  const a = d.lineAt(b.from).number - 1, n = d.lineAt(b.to).number - a, v = a + Math.min(n - 1e-6, fb * n);
  return { l: Math.floor(v), c: b.top - y, f: v - Math.floor(v) };
};
/* where a snapOf position lands: {pos, c} = the height-map block holding line l
   (pos = its start) and the px its top must sit from the scroller top.
   byFrac (a re-flowed view — mode switch): fraction f of line l scrolled off; a
   block that replaces several source lines (lp widget) shares its height among
   them, so line l inside it lands proportionally, not on the block start. */
Ed.landAt = function (v, s, byFrac) {
  const d = v.state.doc, ln = d.line(Math.min(d.lines, Math.max(1, s.l + 1)));
  if (!byFrac) return { pos: ln.from, c: s.c };
  const b = v.lineBlockAt(ln.from), a = d.lineAt(b.from).number, n = Math.max(1, d.lineAt(b.to).number - a + 1);
  return { pos: b.from, c: -((ln.number - a) + (s.f || 0)) / n * b.height };
};
Ed.land = function (cm, s, byFrac) {
  if (!cm || !s) return false;
  if (s.top) { cm.dispatch({ effects: Ed.snapFx(cm, 0, cm.lineBlockAt(0).top) }); return true; }   // scrollTop 0
  const t = Ed.landAt(cm, s, byFrac);
  // scrollTop = blockTop + off - c  ->  ym = blockTop - scrollTop = c - off
  cm.dispatch({ effects: Ed.snapFx(cm, t.pos, t.c - Ed.scOff(cm)) });
  Ed.holdLand(cm, s, byFrac);
  return true;
};
/* HOLD a landing until CM6's height map agrees with it. CM6 applies the snapshot in
   the first measure pass whose viewport is stable, on the heights drawn THAT frame;
   the scroll then draws rows it had only estimated (a .lp.src restyle, lazy rows,
   wrapped paragraphs) and its anchor correction holds the block that was at the
   OLD scroll position, not the landed line (box: mid lp->src off 7, end src->lp off 8).
   So for a few frames a CM6 measure request reads where line l really sits on the
   freshly measured map; when it is off by more than HOLD_PX the same landing is
   given back to CM6 once more (an effect, never a px write). Ends at the first
   user input on the scroller, at a newer landing, or after HOLD_FR frames. */
Ed.HOLD_PX = 3; Ed.HOLD_FR = 90;
Ed.holdLand = function (cm, s, byFrac) {
  if (!cm || !s || s.top) return;
  const seq = cm._landSeq = (cm._landSeq || 0) + 1, sc = cm.scrollDOM, evs = ["wheel", "keydown", "pointerdown", "touchstart"];
  let fr = 0, ok = 0, re = 0, done = false;
  const end = () => { if (done) return; done = true; for (const e of evs) sc.removeEventListener(e, quit, true); };
  const quit = () => { if (cm._landSeq === seq) { cm._landSeq++; cm._landUser = cm._landSeq; } end(); };   // _landUser: this bump was user input, not a newer landing
  for (const e of evs) sc.addEventListener(e, quit, true);
  const tick = () => {
    if (done || cm._landSeq !== seq || !cm.dom.isConnected || ++fr > Ed.HOLD_FR) { end(); return; }
    cm.requestMeasure({
      key: "ed-hold-land",
      read(v) {
        const t = Ed.landAt(v, s, byFrac), want = t.c, cur = v.lineBlockAt(t.pos).top + Ed.scOff(v) - sc.scrollTop;
        const max = sc.scrollHeight - sc.clientHeight;
        // clamped at either end of the scroller: the line cannot get any closer
        const stuck = (cur > want && sc.scrollTop >= max - 1) || (cur < want && sc.scrollTop <= 0);
        return Math.abs(cur - want) <= Ed.HOLD_PX || stuck;
      },
      write(good) {
        if (done || cm._landSeq !== seq) return;
        if (good) { if (++ok >= 3 && fr >= 10) { end(); return; } }
        else {
          ok = 0;
          if (++re > 8) { end(); return; }
          // a dispatch inside CM6's measure loop throws: give the landing back right after it
          queueMicrotask(() => {
            if (done || cm._landSeq !== seq) return;
            const t = Ed.landAt(cm, s, byFrac);
            cm.dispatch({ effects: Ed.snapFx(cm, t.pos, t.c - Ed.scOff(cm)) });
          });
        }
        requestAnimationFrame(tick);
      }
    });
  };
  requestAnimationFrame(tick);
};
/* the line at the scroller's top edge (+slack px), fractional. DOM FIRST: the
   drawn rows are the truth the user sees. The height map is only as fresh as
   CM6's last measure, which runs in a rAF — a Ctrl+E keydown handled after a
   wheel walk but before that frame read a stale map (gate: lp showed L137,
   reading landed on L150). The map answers only when y falls in a gap. */
Ed.topLine = function (g, slack) {
  const cm = Ed.cm(g); if (!g.lp || !cm) return null;
  const y = cm.scrollDOM.getBoundingClientRect().top + (slack == null ? 1 : slack), d = cm.state.doc;
  for (const el of cm.contentDOM.children) {
    const r = el.getBoundingClientRect();
    if (r.bottom <= y) continue;
    if (r.top > y + 0.5 || r.height <= 0 || el.classList.contains("cm-gap")) break;   // y sits in a gap
    let a, b;
    try {
      const p0 = cm.posAtDOM(el, 0);
      a = d.lineAt(p0).number - 1;
      // a block widget's DOM can map its end back to its start: the height-map block knows the lines it replaces
      b = Math.max(d.lineAt(cm.posAtDOM(el, el.childNodes.length)).number, d.lineAt(cm.lineBlockAt(p0).to).number) - 1;
    }
    catch (e) { break; }
    // one element can span several source lines (a block widget): spread y over them
    const f = Math.min(1, Math.max(0, (y - r.top) / r.height)) * (b - a + 1);
    return a + Math.min(b - a + 1 - 1e-6, f);
  }
  const p = Ed.lineAtY(g, y);
  return p ? p.l + p.f : null;
};
/* #125 scrollsync ss-src-mid-e2r (1/3, off 14 — develop has the same red): the
   capture (Ctrl+E) reads the drawn rows at the scroller top. A synchronous
   cm.measure() flush here (ef5ccd2) did NOT clear that red and cost an lp->src->lp
   end trip (off 2), so the capture reads the DOM as painted, untouched. Ed.tlDiag
   keeps line:scrollTop:scrollHeight for the [ssa:] census token (red-path diag). */
Ed.topLineNow = function (g, slack) {
  const cm = Ed.cm(g); if (!g.lp || !cm) return null;
  const l = Ed.topLine(g, slack), s = cm.scrollDOM, R = x => (x == null ? "-" : Math.round(x * 100) / 100);
  Ed.tlDiag = R(l) + ":" + Math.round(s.scrollTop) + ":" + Math.round(s.scrollHeight);
  return l;
};
/* put the fractional source line at the scroller's top: ONE CM6 snapshot effect.
   The old body wrote g.lp.scrollTop from the height map and re-landed in a
   requestMeasure write (ROOTCAUSE I1/I2) — the re-land itself raced CM6's next
   measure. CM6 now resolves lineBlockAt(line) after measuring the viewport it
   scrolls to, and its anchor correction holds the line through later measures. */
Ed.scrollToLine = function (g, line) {
  const cm = Ed.cm(g); if (!cm || line == null) return;
  const d = cm.state.doc, i = Math.min(d.lines - 1, Math.max(0, Math.floor(line))), f = Math.min(1, Math.max(0, line - i));
  if (i === 0 && f === 0) { Ed.land(cm, { top: true }); return; }   // line 0 = the top of the note (title in view)
  Ed.land(cm, { l: i, f }, true);
};
/* #697: CM6's own redraw must not move the scroller. When a scroll brings new lines
   in, CM6's measure loop rebuilds the drawn range (docView.update) and expects the
   scroller where it left it (its anchor correction runs after, against the height
   map). On WebKitGTK the rebuild itself was seen dropping scrollTop by 450-1050 px
   near the bottom with scrollHeight unchanged, the height map exact (estimate ==
   DOM height) and no script write or layout read in between (box scrollsync
   SSDIAG U-718h7854, L0 n0): every wheel burst lost most of its way down and edit
   mode never reached the end (clamp L272 vs read L293). Undo exactly that: inside
   measure, if docView.update moved scrollTop, put it back. #672: also when the redraw
   CHANGED scrollHeight, the usual case on the first way down a big note (estimated
   line heights become measured ones). CM6's correction cannot repair that jump: it is
   RELATIVE (scrollTop += how far the anchor line moved in the height map) and starts
   from the scrollTop the redraw left behind. A note that got shorter clamps the
   write itself. The live docView is re-wrapped when setState replaces it. */
Ed.scrollKeep = function (cm) {
  if (!cm || cm._osKeep || typeof cm.measure !== "function") return;
  const sc = cm.scrollDOM, ms = cm.measure;
  let inM = 0, anc = null;
  const hook = () => {
    const dv = cm.docView;
    if (!dv || dv._osKeep || typeof dv.update !== "function") return;
    const up = dv.update; dv._osKeep = 1;
    /* #672: CM6 takes its BASE line height from the first short line it has drawn: here a text line, there a heading,
       a code or a list line. Each time that value changes by more than 0.3 px it throws the whole height map away,
       measured lines too (viewState.measure: heightOracle.refresh -> an empty map), so in a note with uneven lines the
       height of the note swung by thousands of px while it was scrolled and the scroller was clamped far up. One plain
       line of our own gives the same answer wherever the view is. */
    dv.measureTextSize = function () {
      // alone in a box of its own: a theme that styles every n-th .cm-line must not see another n with other lines drawn
      const o = document.createElement("div"), d = document.createElement("div"); let h = 0, w = 0, t = 0;
      o.style.cssText = "position:absolute;visibility:hidden";
      d.className = "cm-line"; d.style.cssText = "width:99999px"; d.textContent = "abc def ghi jkl mno pqr stu"; o.appendChild(d);
      cm.observer.ignore(() => {
        cm.contentDOM.appendChild(o);
        const r = document.createRange(); r.selectNodeContents(d); const b = r.getBoundingClientRect();
        h = d.getBoundingClientRect().height; w = b.width / 27; t = b.height; o.remove();
      });
      /* The pane got another width (window, sidebar, split): CM6 notes the new line length but throws the old heights away only
         when the base line height is another one too (HeightOracle.refresh). That flip is gone, so the heights of the old width
         stayed, the note grew to three times its height while it was scrolled and the thumb ran back. Base 0 = measure anew. */
      const or = cm.viewState && cm.viewState.heightOracle;
      if (h && or && or.lineWrapping && Math.abs(Math.max(5, cm.contentDOM.getBoundingClientRect().width / (w || 7)) - or.lineLength) > 1) or.lineHeight = 0;
      return { lineHeight: h, charWidth: w || 7, textHeight: t || h };
    };
    /* #672: a page key can put the caret into text live preview does not show (the address of a link). That has no box, CM6 got the rectangle
       0/0/0/0 for it and scrolled the corner of the WINDOW to the caret's old height: PageDown took the view 130 px up. The next letter that
       is seen answers for it, else the line. */
    const co = dv.coordsAt;
    if (typeof co === "function") dv.coordsAt = function (pos, side) {
      const none = q => !q || !(q.top || q.bottom || q.left || q.right), r = co.apply(this, arguments);
      if (!r || !none(r)) return r;
      const ln = cm.state.doc.lineAt(pos);
      for (let d = 1; d <= 300 && (pos - d >= ln.from || pos + d <= ln.to); d++) for (const p of [pos + d, pos - d]) {
        const q = p >= ln.from && p <= ln.to ? co.call(this, p, p > pos ? 1 : -1) : null; if (!none(q)) return q;
      }
      return r;
    };
    dv.update = function () {
      if (!inM) return up.apply(this, arguments);
      const st = sc.scrollTop;
      const r = up.apply(this, arguments);
      if (Math.abs(sc.scrollTop - st) > 1) sc.scrollTop = st;
      return r;
    };
  };
  /* #672: CM6 corrects scrollTop when lines above the view turn out taller or shorter than estimated, but from its height
     map, and that map can be a pass behind the page. A long paragraph above the view that is drawn only in part got new
     spacers, the correction was made twice (200 px up under a wheel turning up) or with the wrong sign (330 px back under a
     thumb going down). And it is made at the end of the measure loop only: a pass that finds new heights AND moves the
     viewport goes round once more, and when that round finds nothing new the loop ends without it (a table of 6000 px drawn
     above the view took its place on the screen). So the page itself is asked: the drawn line on top of the view has the
     same place on the screen after the measure as before. In a line higher than the view it is the letter on top. */
  const lineY = pos => {                   // screen y of the letter at pos; null = not drawn
    try {
      const { node: n, offset: o } = cm.domAtPos(pos, 1); if (n.nodeType !== 3 || o >= n.length) return null;
      const r = document.createRange(); r.setStart(n, o); r.setEnd(n, o + 1);
      const q = r.getClientRects()[0]; return q ? q.top : null;
    } catch (_) { return null; }
  };
  /* What is drawn in the editor later (a callout's text, a picture, a diagram) makes the text under it move AFTER the last
     measure, and CM6 hears of it a frame later: one frame was painted 196 px off. So the place of each drawn line in the note is
     kept, and the line that should be on top tells how far it was pushed. */
  let rec = [], recW = 0, recT = 0, recEnd = false;
  /* A press on the scroller itself = on its bar (or the margin beside the text): the thumb is held until the pointer is let go */
  let held = false;
  if (typeof sc.addEventListener === "function") sc.addEventListener("pointerdown", e => {
    if (e.target !== sc || held) return;
    const ends = ["pointerup", "pointercancel", "blur"], off = x => { if (x.type === "blur" && x.target !== window) return; held = false; for (const t of ends) window.removeEventListener(t, off, true); };
    held = true; for (const t of ends) window.addEventListener(t, off, true);
  }, true);
  const note = () => {
    rec = []; recW = sc.clientWidth; recT = sc.scrollTop; recEnd = bottom(); if (!sc.clientHeight || !cm.contentDOM || !cm.contentDOM.children) return;
    const o = sc.scrollTop - sc.getBoundingClientRect().top;
    for (const k of cm.contentDOM.children) { const r = k.getBoundingClientRect(); if (r.height) rec.push([k, r.top + o, r.height]); }
  };
  const pushed = () => {                   // -> [line that should be on top, px it was pushed down since]; null = not known
    if (!rec.length || sc.clientWidth !== recW) return null;
    const st = sc.scrollTop, k = rec.find(k => k[1] + k[2] > st + 1);
    if (!k || k[1] > st + 1 || !k[0].isConnected || k[0].classList.contains("cm-gap")) return null;
    const r = k[0].getBoundingClientRect(); return r.height ? [k[0], r.top - sc.getBoundingClientRect().top + st - k[1]] : null;
  };
  /* The pane got another width (sidebar, split, window): every line wraps anew and CM6 throws its heights away. Near the end of a note the new
     estimate was 1300 px shorter, the redraw clamped the scroller and CM6 kept its anchor for THAT place: line 124 on top, then line 101. The
     place noted at the old width answers instead: the same part of the same line goes to the top again. Not at the very end, that is kept to. */
  const rewrapped = () => {                // -> as topNow
    const vs = cm.viewState, w = sc.clientWidth;
    if (!vs || !rec.length || !w || !recW || w === recW || recEnd || recT < 1 || vs.scrollTarget || vs.scrollParent !== sc) return null;
    const st = sc.scrollTop < 1 || bottom() ? Math.max(recT, sc.scrollTop) : sc.scrollTop, k = rec.find(k => k[1] + k[2] > st + 1);   // a clamp is no movement of the user
    if (!k || !k[0].isConnected || k[0].classList.contains("cm-gap")) return null;
    let p = -1; try { p = cm.posAtDOM(k[0], 0); } catch (_) { return null; }
    const part = (st - k[1]) / k[2];
    return () => {
      const y = sc.getBoundingClientRect().top, q = k[0].isConnected && k[0].getBoundingClientRect();
      if (q && q.height) return q.top + part * q.height - y;
      if (cm.viewState !== vs) return null;
      const b = vs.lineBlockAt(p); return cm.documentTop + (b.top + part * b.height) * (vs.scaleY || 1) - y;
    };
  };
  const topNow = () => {                   // -> how far (px) the text on top has moved since; null = the page cannot tell
    const vs = cm.viewState, c = cm.contentDOM;
    if (!vs || !c || !c.children || sc.scrollTop < 1 || vs.scrollTarget || vs.scrollParent !== sc || sc.scrollTop + sc.clientHeight >= sc.scrollHeight - 2) return null;
    // an edit: CM6 has noted the anchor of the text BEFORE it, the page shows the text after it. A find reveal scrolls inside the measure
    if (!(vs.scrollAnchorHeight < 0 || Math.abs(vs.getScrollOffset() - vs.scrollOffset) > 1)) return null;
    if ((cm.measureRequests || []).some(r => r.key === "osFindReveal")) return null;
    const b = sc.getBoundingClientRect(), y = b.top + 1, p = pushed(), late = p ? p[1] : 0; let el = p && p[0], r = el && el.getBoundingClientRect();
    if (!el) for (const k of c.children) { r = k.getBoundingClientRect(); if (r.height && r.bottom > y) { el = k; break; } }
    if (!el || el.classList.contains("cm-gap")) return null;
    let pos = -1, y0 = null, p0 = -1;
    try { p0 = cm.posAtDOM(el, 0); } catch (_) { return null; }
    /* a line higher than the view: the first letter that is really seen. CM6 leaves parts of such a line empty; the letter found in an
       empty part stands at its edge, screens away, and moves when the empty part gets another size: 2200 px back under a held thumb */
    if (r.height > b.height && r.top < b.top && document.caretRangeFromPoint) for (let d = 12; d < b.height; d += b.height / 4) {
      const q = document.caretRangeFromPoint(r.left + 8, b.top + d);
      if (!q || !el.contains(q.startContainer)) break;
      try { pos = cm.posAtDOM(q.startContainer, q.startOffset); y0 = lineY(pos); } catch (_) { y0 = null; }
      if (y0 !== null && Math.abs(y0 - b.top - d) < 80) break;
      y0 = null;
    }
    return () => {
      if (y0 !== null) { const q = lineY(pos); if (q !== null) return q - y0 + late; }
      let e = el;
      // no longer drawn (the view moved on in the same measure): domAtPos answers with the LAST line of the note, 42000 px away. Ask the height map
      if (!e.isConnected) { const w = cm.viewState.viewport; if (!w || p0 < w.from || p0 > w.to) return null;
        try { const d = cm.domAtPos(p0, 1); e = d.node === c ? c.childNodes[d.offset] : d.node; while (e && e.parentNode !== c) e = e.parentNode; } catch (_) { e = null; } }
      const q = e && e.getBoundingClientRect(); return q && q.height ? q.top - r.top + late : null;
    };
  };
  const bottom = () => sc.scrollTop + sc.clientHeight >= sc.scrollHeight - 2;
  const keepAnchor = run => {
    /* at the very end CM6 keeps to the end, by its height map, and its loop can stop before it does: a callout above the view was drawn,
       the note was 226 px longer and the text 11 lines further down for one frame. An edit at the end is left to CM6, as in topNow */
    const wide = inM === 1 ? rewrapped() : null;
    const v0 = cm.viewState, t0 = sc.scrollTop, end = !wide && inM === 1 && v0 && t0 >= 1 && bottom() && !v0.scrollTarget && (v0.scrollAnchorHeight < 0 || Math.abs(v0.getScrollOffset() - v0.scrollOffset) > 1)
      && !(cm.measureRequests || []).some(r => r.key === "osFindReveal");
    const at = wide || (inM === 1 ? topNow() : null);
    /* A held thumb was pulled further than a pane: nothing that was on the screen is still there, so there is no text to hold in place, and the
       place is the pointer's. A correction (lines between the old place and the new one turned out taller) took the view 1560 px further down and
       the next px of the pointer took it back: line 300, 306, 302 */
    const far = held && inM === 1 && !wide && !end && v0 && !v0.scrollTarget && t0 >= 1 && !bottom() && recW === sc.clientWidth && Math.abs(t0 - recT) >= sc.clientHeight;
    for (let i = 0; i < 4; i++) {
      const vs = cm.viewState; anc = null;
      if (vs && !vs._osKeep && typeof vs.scrollAnchorAt === "function") {
        const f = vs.scrollAnchorAt; vs._osKeep = 1;
        /* A line not drawn yet: CM6 finds it from a height and answers with a GUESS for its top, the height asked for less half the line
           (HeightMapGap.blockAt). After the measure lineBlockAt(from) tells the real one, and the difference was taken for a move of the text:
           a paragraph of 8800 px came in 3000 px too far up under a held thumb, and the next px of the thumb took the view 2100 px back */
        vs.scrollAnchorAt = function () {
          let b = f.apply(this, arguments); const q = this.lineBlockAt(b.from); if (Math.abs(q.top - b.top) > 1) b = { from: b.from, top: q.top };
          if (inM) anc = { from: b.from, top: b.top }; return b;
        };
      }
      run(i);
      /* CM6's loop gives up after five rounds when the drawn range changes in each of them (a theme that styles every n-th line), and a place it
         was to scroll to stays undone: after another process wrote the note the scroller stood at 0, the lines were drawn 9000 px further down and
         the pane was EMPTY until the next key. So the place is taken here */
      const to = inM === 1 && vs && cm.viewState === vs && vs.editorHeight && vs.scrollTarget;
      if (to && i < 3 && (to.isSnapshot || to.range.head >= vs.viewport.from && to.range.head <= vs.viewport.to)) { vs.scrollTarget = null; cm.docView.scrollIntoView(to); continue; }
      if (!vs || cm.viewState !== vs || vs.scrollTarget || vs.scrollParent !== sc) return;
      if (end) { const t = sc.scrollTop; if (bottom() || t < t0 - 1) return; sc.scrollTop = sc.scrollHeight; if (sc.scrollTop - t < 1) return; continue; }
      if (far) { const t = sc.scrollTop; if (Math.abs(t - t0) <= 1) return; sc.scrollTop = t0; if (Math.abs(sc.scrollTop - t) < 1) return; continue; }
      let k = at ? at() : null;
      if (k === null) {                    // nothing drawn on top before (a far jump): the anchor CM6 itself took last; at the very end CM6 keeps to the bottom
        if (!anc || sc.scrollTop + sc.clientHeight >= sc.scrollHeight - 2) return;
        k = vs.lineBlockAt(anc.from).top - anc.top;
      }
      if (Math.abs(k) <= 1) return;
      const st = sc.scrollTop; sc.scrollTop += k / (vs.scaleY || 1);
      if (Math.abs(sc.scrollTop - st) < 1) return;   // at an edge. Else once more round: the lines there may not be drawn yet
    }
  };
  cm._osKeep = hook;   // also called by fReveal: a docView that setState just made is not wrapped until the next measure
  // a pane squeezed to no width at all (both sidebars open in a small window): one letter per row, nothing to keep in place
  cm.measure = function () { hook(); inM++; try { if (sc.clientWidth === 0) ms.apply(this, arguments); else keepAnchor(i => i ? ms.call(this, false) : ms.apply(this, arguments)); } finally { if (!--inM) note(); } };
  hook();
  // after the layout, before the paint. Only scrollTop is written, no measure: a new layout in here would be a "ResizeObserver loop" error
  if (typeof ResizeObserver === "function" && cm.contentDOM) new ResizeObserver(() => {
    if (inM || !sc.clientHeight || sc.scrollTop < 1 || !cm.viewState || cm.viewState.scrollTarget) return;
    const p = pushed(); if (!p || Math.abs(p[1]) <= 1) return;
    sc.scrollTop += p[1]; note();
  }).observe(cm.contentDOM);
};
/* the editor scroller OWNS its plain vertical wheel. CM6 virtualises: lines it has
   not drawn carry ESTIMATED (or, after the .lp.src restyle, stale) heights, and when
   it measures the lines a scroll brings in it keeps the view still by correcting the
   scroller (`scrollTop += diff` in its measure loop). WebKitGTK runs a wheel burst as
   ONE smooth-scroll animation and a scrollTop write CANCELS it, so scrolling UP into
   unmeasured lines lost most of every burst (scrollsync: 80 notches up from L91 in
   source mode landed on L45, then L20; Chromium/Obsidian composes the two). Here the
   burst is accumulated and walked in RELATIVE steps per frame, so CM6's corrections
   add to it instead of killing it. This is USER input, relative to wherever CM6 left
   the scroller — not a position restore. `sc` is cm.scrollDOM (#125: the scroller).
   Left to the browser: Ctrl (fontwheel), Shift / horizontal intent, and any nested
   scroller (pdf frame, wide code/table) that can still move in the wheel's direction. */
Ed.wheelOwn = function (sc) {
  if (!sc || sc._osWheel) return;
  sc._osWheel = { pend: 0, raf: 0 };
  const W = sc._osWheel;
  const nestedTakes = (t, dy) => {
    for (let el = t && t.nodeType === 1 ? t : t && t.parentElement; el && el !== sc; el = el.parentElement) {
      if (el.scrollHeight <= el.clientHeight + 1) continue;
      const oy = getComputedStyle(el).overflowY;
      if (oy !== "auto" && oy !== "scroll") continue;
      if (dy < 0 ? el.scrollTop > 0 : el.scrollTop + el.clientHeight < el.scrollHeight - 1) return true;
    }
    return false;
  };
  const step = () => {
    W.raf = 0;
    const max = Math.max(0, sc.scrollHeight - sc.clientHeight), st = sc.scrollTop;
    // at an edge the rest of the burst has nowhere to go: drop it (no stored push)
    if ((W.pend < 0 && st <= 0) || (W.pend > 0 && st >= max)) { W.pend = 0; return; }
    let d = W.pend / 3;
    if (Math.abs(d) < 8) d = Math.abs(W.pend) < 8 ? W.pend : Math.sign(W.pend) * 8;
    W.pend -= d;
    sc.scrollTop = Math.min(max, Math.max(0, st + d));   // RELATIVE to wherever CM6 left it
    if (Math.abs(W.pend) >= 0.5) W.raf = requestAnimationFrame(step); else W.pend = 0;
  };
  sc.addEventListener("wheel", e => {
    if (e.ctrlKey || e.shiftKey || e.defaultPrevented) return;
    if (!sc.isConnected || Math.abs(e.deltaX) > Math.abs(e.deltaY) || !e.deltaY) return;
    if (nestedTakes(e.target, e.deltaY)) return;
    const px = e.deltaMode === 1 ? e.deltaY * (parseFloat(getComputedStyle(sc).lineHeight) || 24)
             : e.deltaMode === 2 ? e.deltaY * sc.clientHeight : e.deltaY;
    e.preventDefault();
    if (Math.sign(px) !== Math.sign(W.pend)) W.pend = 0;   // a reversal starts fresh
    W.pend += px;
    if (!W.raf) W.raf = requestAnimationFrame(step);
  }, { passive: false });
};
/* centre source position (l, c) in the scroller through CM6's own scrollIntoView
   effect: CM6 brings the line in, measures it and scrolls INSIDE its measure loop,
   after its redraw — a scrollTop written outside that loop was seen landing back at
   0 when the redraw of a bottom-clamped scroll ran (find reveal, [frv:..|t0]).
   No selection change, no focus. */
Ed.revealAt = function (g, l, c) {
  const cm = Ed.cm(g); if (!cm || l == null) return false;
  const d = cm.state.doc, i = Math.min(d.lines, Math.max(1, l + 1)), ln = d.line(i);
  cm.dispatch({ effects: CMv.EditorView.scrollIntoView(Math.min(ln.to, ln.from + Math.max(0, c || 0)), { y: "center" }) });
  return true;
};
/* bring source position pos into view the way CM6's own scrollIntoView does
   (y "nearest" or "center", margin 5, an empty selection's side) — but as CM6's
   SNAPSHOT effect. Under #148 (cm.scrollDOM is the scroller) a plain
   scrollIntoView effect was seen not scrolling cm.scrollDOM at all for a heading
   start (links [nvr:] scrollTop 0 for 13 frames) and for the caret after a block
   widget (osdrop: caret on the pdf row below the view, scrollTop 0), while the
   snapshot effect (Ed.land) lands. Geometry is the height-map block of pos, read
   in a measure READ so it is that frame's; the snapshot then sets
   scrollTop = blockTop - ym inside CM6's measure loop (never a px write). Held for
   a few frames while the block re-measures (a heading drawn from an estimate, a
   pdf frame that grows after its first draw); ends at user input on the
   scroller, at a newer landing, or after REV_FR frames. */
Ed.REV_FR = 40;
/* #536: the caret's margin to the scroller edge after Enter (px) — stock's, measured black-box */
Ed.ENTER_YM = 5;
Ed.revealPos = function (cm, pos, y) {
  if (!cm || pos == null) return false;
  const seq = cm._landSeq = (cm._landSeq || 0) + 1, sc = cm.scrollDOM, evs = ["wheel", "keydown", "pointerdown", "touchstart"];
  let fr = 0, ok = 0, done = false;
  const end = () => { if (done) return; done = true; for (const e of evs) sc.removeEventListener(e, quit, true); };
  const quit = () => { if (cm._landSeq === seq) { cm._landSeq++; cm._landUser = cm._landSeq; } end(); };   // _landUser: this bump was user input, not a newer landing
  for (const e of evs) sc.addEventListener(e, quit, true);
  const want = v => {
    const p = Math.min(v.state.doc.length, Math.max(0, pos)), b = v.lineBlockAt(p), M = 5;
    const st = sc.scrollTop, H = sc.clientHeight, max = Math.max(0, sc.scrollHeight - H);
    const top = b.top + Ed.scOff(v), bot = top + b.height;
    let T = st;
    if (y === "center") T = b.height <= H ? top + b.height / 2 - H / 2 : bot - H + M;
    else if (top < st + M) { T = top - M; if (bot > T + H) T = bot - H + M; }
    else if (bot > st + H - M) T = bot - H + M;
    T = Math.max(0, Math.min(max, T));
    return { from: b.from, ym: b.top - T, need: Math.abs(T - st) > 1 };
  };
  const tick = () => {
    if (done || cm._landSeq !== seq || !cm.dom.isConnected || ++fr > Ed.REV_FR) { end(); return; }
    cm.requestMeasure({
      key: "ed-reveal-pos",
      read: want,
      write(r) {
        if (done || cm._landSeq !== seq) return;
        if (!r.need) { if (++ok >= 3 && fr >= 10) { end(); return; } }
        else {
          ok = 0;
          // a dispatch inside CM6's measure loop throws: land right after it
          queueMicrotask(() => { if (!done && cm._landSeq === seq) cm.dispatch({ effects: Ed.snapFx(cm, r.from, r.ym) }); });
        }
        requestAnimationFrame(tick);
      }
    });
  };
  tick();
  return true;
};
/* put source line l at the scroller's top through CM6's own scrollIntoView effect
   (y=start): like revealAt, the scroll happens inside CM6's measure loop, so the
   redraw cannot put a bottom-clamped scrollTop back to 0 (tj [top:0|st:0]). */
Ed.revealTop = function (g, l) {
  const cm = Ed.cm(g); if (!cm || l == null) return false;
  const d = cm.state.doc, ln = d.line(Math.min(d.lines, Math.max(1, Math.floor(l) + 1)));
  cm.dispatch({ effects: CMv.EditorView.scrollIntoView(ln.from, { y: "start" }) });
  return true;
};
/* flash source line l: a LINE DECORATION, because CM6 owns every .cm-line's class
   attribute and wipes a class written on the element at its next redraw. */
Ed.flashLine = function (g, l) {
  const v = g && g.view; if (!v || !v.cm || !v._lpFx) return false;
  const me = g._fl = { l, fade: false }, bump = () => { if (Ed.cm(g) === v.cm) v.cm.dispatch({ effects: v._lpFx.of(null) }); };
  bump();
  setTimeout(() => { if (g._fl === me) { me.fade = true; bump(); } }, 400);
  setTimeout(() => { if (g._fl === me) { g._fl = null; bump(); } }, 2400);
  return true;
};
/* ---------- LIVE PREVIEW = CM6 decorations ----------
   The R17 per-line renderer (Ed.row -> Ed.block/Ed.inline) stays the ONE
   markdown->class-vocabulary tokenizer; its detached row is read back as
   ranges: every text-bearing element becomes a mark decoration (same tag,
   classes, data-*), every text-less leaf (checkbox, image, pdf frame) a
   widget, the row's own classes (lprow li ord tk) a line decoration. A line's
   textContent stays === its source line, so caret mapping and the census
   token grammar are unchanged. Markers (.mk) are hidden by the existing CSS
   unless their TOKEN is touched by the selection (.rv — R17.6 per token), or
   the pane is in source mode (.lp.src). Parsed lines are cached by text. */
Ed._lpc = new Map();
Ed.lpBust = function () { Ed._lpc.clear(); };
Ed.lpParse = function (g, text, cx) {   // cx: the line's block context (Ed.lpCx), part of the cache key
  const key = cx ? cx + "\u0000" + text : text;
  let P = Ed._lpc.get(key);
  if (P) return P;
  const row = Ed.row(g, text, 0, cx), els = [], wid = [], at = new Map();
  const walk = (el, c) => {
    for (const n of el.childNodes) {
      if (n.nodeType === 3) { c += n.nodeValue.length; continue; }
      if (n.nodeType !== 1) continue;
      if (!n.textContent.length) { if (n.nodeName !== "BR") wid.push({ pos: c, k: wid.length, el: n }); continue; }
      const x = { s: c, e: c, el: n }; at.set(n, els.length); els.push(x);
      c = walk(n, c); x.e = c;
    }
    return c;
  };
  walk(row, 0);
  const toks = (row._tok || []).map(t => ({ s: t.s, e: t.e, kind: t.kind,
    mk: t.mks.map(m => at.get(m)).filter(i => i != null) }));
  const spec = n => {
    const attributes = {};
    for (const a of n.attributes) if (a.name !== "class" && a.name !== "contenteditable") attributes[a.name] = a.value;
    return { tagName: n.nodeName.toLowerCase(), class: n.className, attributes };
  };
  // a row holding a BLOCK leaf (image, missing-image banner, pdf frame) is tagged .blk: CM6 puts an
  // inline caret buffer (img.cm-widgetBuffer, 1em) before an inline widget, and before a display:block
  // leaf that buffer alone opens an empty line box — 24 px above every embed that R17 never drew
  // (osdrop: six image rows pushed the pdf frame to y=737, below a 700 px window). style.css hides it.
  const BLK = ".vimg, .imgmiss, .pdf-embed";
  const blk = wid.some(w => w.el.matches && (w.el.matches(BLK) || !!w.el.querySelector(BLK)));
  const keys = [];
  P = { cls: row.className + (blk ? " blk" : ""), toks, wid, els: els.map(x => {
    const sp = spec(x.el), d = CMv.Decoration.mark(sp);
    const isMk = x.el.classList.contains("mk");
    keys.push({ s: x.s, e: x.e, pe: x.el.parentNode, k: JSON.stringify(sp) });
    return { s: x.s, e: x.e, d, rv: isMk ? CMv.Decoration.mark(Object.assign({}, sp, { class: sp.class + " rv" })) : d };
  }) };
  P.runs = Ed.lpRuns(keys);   // #278: source-mode span merge (Ed.lpRuns); keys (and their DOM refs) are not kept
  if (Ed._lpc.size > 4000) Ed._lpc.clear();
  Ed._lpc.set(key, P);
  return P;
};
Ed.lpLeaves = function (row) {            // the text-less leaves of a rendered row, in order
  const out = [];
  const walk = el => { for (const n of el.childNodes) if (n.nodeType === 1) { if (!n.textContent.length) { if (n.nodeName !== "BR") out.push(n); } else walk(n); } };
  walk(row);
  return out;
};
// a task row's marker prefix as Ed.block reads it: indent, any ">" quote levels (">  - [ ] x" is a
// quoted list row too), a bullet or "N.", then "[c] ". m[0].length = the task text start (gh #46/#75)
Ed.TASK_RE = /^[ \t]*(?:>[ \t]*)*(?:[-*+]|\d+\.) \[[^\]\n]\] /;
// #784: the column behind the marker of a task or of a BLANK list item ("- ", "1. ", nested too), else -1
Ed.snapCol = s => { const m = Ed.TASK_RE.exec(s) || /^[ \t]*(?:>[ \t]*)*(?:[-*+]|\d+\.) $/.exec(s); return m ? m[0].length : -1; };
/* #278 (selection lag in source mode): the mark decoration of one marker element x (Ed.lpParse els) on a
   build. Live preview hides a marker (.lp .mk) until the selection touches its token, and shows it through
   the .rv twin (.lp .mk.rv). In SOURCE mode every marker is already shown (.lp.src .mk, style.css: each
   .mk.rv rule has an identical .lp.src twin), so the swap paints nothing — but CM6 still tore down and
   re-created the span of every marker the selection entered or left: on the box (probe/278-sellag,
   20x Shift+Down on the realistic note) 4-60 span.mk childList mutations per step and a 11-23 ms render
   per key instead of 5-8 ms. Source mode keeps the plain decoration, so a selection-only rebuild leaves
   the marker DOM alone. */
Ed.lpSrc = v => !!(v && v.lp && v.lp.classList && v.lp.classList.contains("src"));
Ed.lpMk = (x, rev, src) => (rev && !src ? x.rv : x.d);
/* #724: the markers to show for a find match at columns [lo, hi) of a line: every marker of each token that has
   a marker UNDER the match. A match on text that is drawn anyway (a link's label) shows nothing, so the link
   keeps its rendered form while the search walks over it. */
Ed.hitMk = function (toks, els, lo, hi) {
  const out = [];
  for (const t of toks) if (t.mk.some(i => els[i].s < hi && els[i].e > lo)) out.push(...t.mk);
  return out;
};
Ed.isCurHit = cls => (" " + cls + " ").includes(" fcur ");   // main.js F_CUR
/* #278 (Ctrl+A in source mode): CM6 re-uses a mark span only for a range that CONTINUES across a line
   break, so two ADJACENT element ranges with equal specs (heading "#" + " ", quote ">" + " ") become two
   sibling spans with identical classes. In source mode nothing tells them apart (no .rv swap there, and
   style.css gives source-mode markers no ::before/::after content: .lp.src ... ::before { content: none }),
   so they are drawn as ONE span: fewer inline boxes for WebKit to resolve ::selection on (realistic note,
   box census: 242 -> 228 elements, 209 -> 195 text nodes; screenshots at rest and after Ctrl+A identical
   to the unmerged build). Live preview is untouched: there each marker keeps its own span (.rv per token).
   Ed.lpRuns(keys): keys = [{s, e, pe, k}] in lpParse order (pe = parent element, k = the spec as JSON);
   returns [{i, j, s, e}] (els i..j-1 drawn as one range s..e): consecutive keys merge only with the same
   parent, the same spec and touching offsets (keys[n].s === previous e); everything else is its own run. */
Ed.lpRuns = function (keys) {
  const out = [];
  for (let i = 0; i < keys.length;) {
    const a = keys[i]; let e = a.e, j = i + 1;
    while (j < keys.length && keys[j].pe === a.pe && keys[j].k === a.k && keys[j].s === e && keys[j].e > keys[j].s) { e = keys[j].e; j++; }
    out.push({ i, j, s: a.s, e });
    i = j;
  }
  return out;
};
/* #278: the lp decorations depend on source mode (Ed.lpMk), but applyMode flips .lp.src without a
   transaction. Rebuild once when the mode differs from the one the current decorations were built for
   (v._lpSrc, set by build) — and only then: a tab switch / re-apply in the same mode dispatches nothing. */
Ed.lpSrcSync = function (g) {
  const v = g && g.view, cm = v && v.cm;
  if (!cm || !v._lpFx || v._lpSrc === undefined || v._lpSrc === Ed.lpSrc(v)) return false;
  cm.dispatch({ effects: v._lpFx.of(null) });
  return true;
};
// the caret line's line-decoration classes: `cur` (ours: geometry/census) + `cm-active` (#333, stock's class)
Ed.ACTIVE_LINE = "cur cm-active";
// #319: the class stock carries on the editor root, the ancestor theme line selectors key on
Ed.EDITOR_ROOT = "cm-s-obsidian";
Ed.lpExt = function (v, G) {
  const { Decoration, ViewPlugin, WidgetType, EditorView } = CMv;
  const bust = CMs.StateEffect.define();
  v._lpFx = bust;
  class Leaf extends WidgetType {
    constructor(t, k, el) { super(); this.t = t; this.k = k; this.el = el; }
    eq(o) { return o.t === this.t && o.k === this.k && o.el === this.el; }
    // the parsed leaf itself (cloned): re-rendering the row here could disagree with the parse
    // except a pdf frame: its loader (Ed.pdfFill) is closures + observers on the ORIGINAL
    // element, so a clone never loads a page (osdrop [pf:1/0|..p1/0-]) — render it fresh
    toDOM(view) {
      // #116: an audio embed too (its blob loader is the ORIGINAL element's observer + play listener)
      if (this.el && this.el.dataset && (this.el.dataset.pdf != null || this.el.dataset.audio != null)) {
        const f = Ed.lpLeaves(Ed.row(G(), this.t, 0))[this.k];
        if (f) return f;
      }
      if (!this.el) return document.createElement("span");
      // goal bases-p5 BASES-UI-34: a base embed renders fresh (a live view with its own handle); destroy() disposes it
      if (this.el.dataset && this.el.dataset.basesEmbed != null && Ed.basesEmbOn()) {
        const s = Ed.el("span", "bases-embed");
        s.contentEditable = "false";
        try { s._cbOff = Ed.basesEmb.file(s, { target: this.el.dataset.basesEmbed, view: this.el.dataset.view == null ? null : this.el.dataset.view, cm: view }); } catch (e) { console.error("[bases] embed:", e); }
        return s;
      }
      // cloneNode drops listeners, and ignoreEvent() keeps CM6's domEventHandlers off
      // widget events — so the task checkbox clone gets its own toggle (R8.6)
      const c = this.el.cloneNode(true);
      // R1 end drift: a cloned <img> (loading=lazy, opensidian-img fetch) is 0 px until its
      // bytes land, then ~360 px. CM6's content ResizeObserver DROPS a resize within 75 ms of
      // its last update, so a late load above the top line pushed the drawn rows down while the
      // height map kept the old height (box: end src->lp L3118 -> L3116, lp-img-3 at L3111).
      // Ask CM6 to measure when the bytes land: its anchor correction holds the top line.
      const ims = c.tagName === "IMG" ? [c] : c.querySelectorAll ? [...c.querySelectorAll("img")] : [];
      for (const im of ims) if (!im.complete && view) {
        const m = () => view.requestMeasure();
        im.addEventListener("load", m, { once: true });
        im.addEventListener("error", m, { once: true });
      }
      for (const im of ims) Ed.late(im, "img\n" + im.getAttribute("src"), view, im.complete ? 0 : done => { im.addEventListener("load", done, { once: true }); im.addEventListener("error", done, { once: true }); });
      const cb = c.matches && c.matches("input.tbox") ? c : (c.querySelector ? c.querySelector("input.tbox") : null);
      if (cb) Ed.taskBox(cb);
      return c;
    }
    destroy(dom) { if (dom && dom._cbOff) try { dom._cbOff(); } catch (e) { console.error(e); } }   // goal bases-p5: a base embed
    ignoreEvent() { return true; }
  }
  const lineDeco = new Map();
  let tcrGen = 0, tcrRow = -1;   // gh #75: stale-caret repaint class tcr0/tcr1 parity + the blank task row the caret was on last build (see build)
  const ld = c => { let d = lineDeco.get(c); if (!d) { d = Decoration.line({ class: c }); lineDeco.set(c, d); } return d; };
  const build = view => {
    const g = G(), st = view.state, doc = st.doc, sel = st.selection.main, out = [], labels = [];
    const src = Ed.lpSrc(v); v._lpSrc = src;   // #278: source mode at this build (Ed.lpMk, Ed.lpSrcSync)
    const cur = doc.lineAt(sel.head).number;
    const tcrLeft = tcrRow !== cur ? tcrRow : -1, tp = " tcr" + (++tcrGen & 1);   // gh #75: see the tcr comment below
    let tcrNext = -1;
    // plugin overlay tokens (a Templater command) take no markdown decoration, as in Obsidian
    const opq = Ed.lpOpaque ? Ed.lpOpaque(view) : null;
    const frs = Ed.lpFenceRows(doc);   // #331: fence rows take the stock line class HyperMD-codeblock
    const hit = (rs, s, e) => { for (const r of rs) if (s < r[1] && e > r[0]) return true; return false; };
    const hf = !src && v._hlField ? st.field(v._hlField, false) : null, fd = hf && hf.fd;   // #724: the find bar's marks
    let last = -1;
    for (const { from, to } of view.visibleRanges) {
      let pos = from;
      while (pos <= to) {
        const ln = doc.lineAt(pos);
        pos = ln.to + 1;
        if (ln.number <= last) continue;
        last = ln.number;
        const P = Ed.lpParse(g, ln.text, Ed.lpCx(doc, ln, frs)), ors = opq && opq.get(ln.number);
        let rv = null;
        if (sel.from <= ln.to && sel.to >= ln.from) {
          const lo = Math.max(sel.from, ln.from) - ln.from, hi = Math.min(sel.to, ln.to) - ln.from;
          rv = new Set();
          for (const t of Ed.tokAt(P.toks, lo, hi)) {
            for (const i of t.mk) rv.add(i);
            labels.push((ln.number - 1) + "." + t.s + "-" + t.e + ":" + t.kind);
          }
        }
        // #724: the CURRENT find match may sit in markup live preview folds away (the address of a [text](url) link).
        // Display:none text has no box, so it was neither marked nor scrolled to: show that token's source, as a caret there does
        if (fd) fd.between(ln.from, ln.to, (a, b, d) => {
          if (!Ed.isCurHit(d.spec.class)) return;
          for (const i of Ed.hitMk(P.toks, P.els, a - ln.from, b - ln.from)) (rv || (rv = new Set())).add(i);
        });
        const fl = g && g._fl && g._fl.l === ln.number - 1 ? (g._fl.fade ? " navflash fade" : " navflash") : "";
        const whole = ors && ln.length > 0 && ors.some(r => r[0] <= 0 && r[1] >= ln.length);
        // gh #75 (PR #80, fix-75d): WebKitGTK leaves a STALE caret on a blank task row. Typing then deleting the
        // body ("Z", BackSpace) removes the text node the caret was painted in, and the row gets span.tcar back;
        // WebKit erases the OLD caret through that node's renderer, which is gone, so the 1px bar at the old x
        // (box right + one glyph) stays on screen next to the live caret. Flip a paint-only class (tcr0/tcr1,
        // style.css: a transparent background-image layer, invisible) on the caret's blank task row on
        // every rebuild: a style change that needs a repaint makes WebKit repaint the WHOLE line box, which wipes it.
        // The row the caret just LEFT gets one more flip: its last rebuild was the BackSpace that left the stale bar
        // (box shots B-click / E-click: bar on the row above), and dropping the class is not always a paint change.
        const car = ln.number === cur && P.wid.some(w => w.el && w.el.classList && w.el.classList.contains("tcar"));
        if (car) tcrNext = cur;
        const tcr = car || ln.number === tcrLeft ? tp : "";
        // #333: the caret line also carries `cm-active`, the class stock 1.13.7 puts on it (its DOM: "cm-line cm-active"),
        // so a theme's active-line rule (Gruvbox `.cm-active`, Solarized `body:not(.disable-…)
        // .cm-active`) has a target. Our own CSS paints nothing on it: with no theme rule the line looks as before.
        // gh #573: a line the selection covers WHOLE (an empty line inside it too) is painted as one full-width
        // band (style.css .selfull); the native ::selection alone paints only the glyph runs: ragged right
        // edge, nothing on an empty line or left of a list marker, and a gap between line boxes.
        const sf = !sel.empty && sel.from <= ln.from && sel.to >= ln.to && (ln.length > 0 || sel.to > ln.to) ? " selfull" : "";
        out.push(ld((whole ? Ed.lpParse(g, "x").cls : P.cls) + (frs.has(ln.number) ? " HyperMD-codeblock" : "") + (ln.number === cur ? " " + Ed.ACTIVE_LINE : "") + tcr + fl + sf).range(ln.from));
        const emit = i => {
          const x = P.els[i];
          if (x.e > x.s && !(ors && hit(ors, x.s, x.e))) out.push(Ed.lpMk(x, !!(rv && rv.has(i)), src).range(ln.from + x.s, ln.from + x.e));
        };
        // #278: source mode draws a merged run (Ed.lpRuns) as one span; a run an overlay touches falls back
        // to its elements one by one (exactly the unmerged result), live preview always does
        if (src && P.runs) for (const r of P.runs) {
          if (r.j - r.i > 1 && r.e > r.s && !(ors && hit(ors, r.s, r.e))) out.push(Ed.lpMk(P.els[r.i], false, true).range(ln.from + r.s, ln.from + r.e));
          else for (let i = r.i; i < r.j; i++) emit(i);
        }
        else for (let i = 0; i < P.els.length; i++) emit(i);
        // leaves: checkbox, image, pdf frame, and the #75 blank-task caret anchor span.tcar (at t.e, side 1:
        // right of the box, so the caret at the marker end maps to a rendered spot after the checkbox)
        for (const w of P.wid) if (!(ors && ors.some(r => r[0] < w.pos && w.pos < r[1]))) out.push(Decoration.widget({ widget: new Leaf(ln.text, w.k, w.el), side: 1 }).range(ln.from + w.pos));
      }
    }
    if (g && g.view === v && g.lp) {
      const sig = labels.join(",");
      if (g.lp._rvsig !== sig) { g.lp._rvs = labels; g.lp._rvsig = sig; }
    }
    tcrRow = tcrNext;
    return Decoration.set(out, true);
  };
  const plugin = ViewPlugin.fromClass(class {
    constructor(view) { this.decorations = build(view); }
    update(u) {
      if (u.docChanged || u.selectionSet || u.viewportChanged || u.transactions.some(t => t.reconfigured || t.effects.some(e => e.is(bust) || (v._hlFx && e.is(v._hlFx) && e.value.k === "fd")))) {
        const tt = Ed._tt ? performance.now() : 0;
        this.decorations = build(u.view);
        if (tt) Ed.ttAdd("lp_ms", tt);                  // #128 sub-timing: the LP row decorations
      }
    }
  }, { decorations: p => p.decorations });
  const clicks = EditorView.domEventHandlers({
    mousedown: (e) => {
      // #37: only the PRIMARY button follows a link/tag. A right-click (button 2) used to navigate to
      // [[Other]] and, on an unresolved link, CREATE the note; stock opens the context menu instead.
      if (e.button !== 0) return false;
      const a = e.target && e.target.closest ? e.target.closest("a.tag, a.wl, a.lt, a.url, a.ext") : null;
      if (!a) return false;
      if (a.classList.contains("tag")) {
        e.preventDefault(); e.stopPropagation();
        if (typeof tagSearch === "function") tagSearch(a.dataset.tag);
        return true;
      }
      if (a.classList.contains("wl")) Ed.linkClick(e, a); else Ed.extClick(e, a);
      return e.defaultPrevented;
    },
  });
  // gh #46: Up/Down (native caret moves, read back as userEvent "select") onto ANOTHER line
  // that lands inside a task marker ("- [ ] ", nested / quoted / [x] too) jumps to the task
  // text behind it. Home, Left/Right, clicks and plain rows stay stock (docs/issue-46/STOCK.md).
  const vkeys = EditorView.domEventHandlers({
    // only an UNMODIFIED key is a vertical move: Cmd+Up/Down (macOS document start/end), Ctrl+Up/Down
    // (WebKitGTK paragraph backward/forward), Alt+... and Shift (selection) keep their native target (PR #62)
    keydown: (e) => { v._vmove = /^(ArrowUp|ArrowDown|PageUp|PageDown)$/.test(e.key) && !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey ? Date.now() : 0; return false; },
    // gh #75: a plain click in the empty space RIGHT of a task's checkbox. On a nested blank task
    // ("\t- [ ] ") WebKit's caretRangeFromPoint skips the box + the zero-width anchor (no text) and
    // lands in the last visible TEXT node, the indent: col 1, LEFT of the box, so typing puts the
    // text before the marker. Remember the row here; pointerSnap below moves such a caret to the
    // marker end. Clicks ON the box never get here (its own mousedown stops propagation).
    // #784: a blank bullet or numbered item has no text to hit either: its click landed inside the marker.
    // A quick double click on a blank item (no word there) selects the space that ends the marker, as in stock 1.15.0.
    mousedown: (e, view) => {
      v._psnap = null;
      if (e.button !== 0 || e.detail > 2 || e.shiftKey || e.ctrlKey || e.metaKey || e.altKey) return false;
      const p = view.posAtCoords({ x: e.clientX, y: e.clientY }, false);
      if (p == null) return false;
      const ln = view.state.doc.lineAt(p);
      const c = Ed.snapCol(ln.text);
      if (Ed.lpSrc(v) || c < 0 || (e.detail > 1 && ln.length > c)) return false;
      const d = view.domAtPos(ln.from), el = d && d.node && (d.node.nodeType === 1 ? d.node : d.node.parentElement);
      const row = el && el.closest ? el.closest(".cm-line") : null, box = row && (row.querySelector("input.tbox") || row.querySelector(".mk.lim"));
      const br = box ? box.getBoundingClientRect() : null;
      if (br && br.width && e.clientX >= br.right) v._psnap = { l: ln.number, t: Date.now(), dbl: e.detail > 1 };
      return false;
    },
  });
  const pointerSnap = CMs.EditorState.transactionFilter.of(tr => {
    const ps = v._psnap;
    if (!ps || Date.now() - ps.t > 500 || tr.docChanged || !tr.selection || !tr.isUserEvent("select.pointer")) return tr;
    const s = tr.selection;
    if (s.ranges.length !== 1 || (!s.main.empty && !ps.dbl)) return tr;
    const ln = tr.newDoc.lineAt(s.main.head);
    if (ln.number !== ps.l || s.main.anchor < ln.from || s.main.anchor > ln.to) return tr;
    const c = Ed.snapCol(ln.text);
    if (ps.dbl) return [tr, { selection: CMs.EditorSelection.range(ln.from + c - 1, ln.from + c), sequential: true }];
    if (s.main.head - ln.from >= c) return tr;
    return [tr, { selection: CMs.EditorSelection.cursor(ln.from + c), sequential: true }];
  });
  const taskSnap = CMs.EditorState.transactionFilter.of(tr => {
    if (!v._vmove || Date.now() - v._vmove > 500 || tr.docChanged || !tr.selection || !tr.isUserEvent("select") || tr.isUserEvent("select.pointer")) return tr;
    if (v.lp && v.lp.classList.contains("src")) return tr;
    const s = tr.selection;
    if (s.ranges.length !== 1 || !s.main.empty) return tr;
    const doc = tr.newDoc, ln = doc.lineAt(s.main.head);
    if (ln.number === tr.startState.doc.lineAt(tr.startState.selection.main.head).number) return tr;
    const m = Ed.TASK_RE.exec(ln.text);
    if (!m || s.main.head - ln.from >= m[0].length) return tr;
    return [tr, { selection: CMs.EditorSelection.cursor(ln.from + m[0].length), sequential: true }];
  });
  // #319: the editor root is .cm-s-obsidian as in stock (an ancestor of every .cm-line), which theme line rules
  // (Minimal .cm-s-obsidian .cm-line.HyperMD-header) require; our CSS keys on it only for stock's heading-line spacing (ui/style.css #319)
  return [EditorView.editorAttributes.of({ class: Ed.EDITOR_ROOT }), plugin, clicks, vkeys, taskSnap, pointerSnap, Ed.cbField(v, G, bust), Ed.coField(v, G, bust), Ed.tblField(v, G, bust),
          Ed.propsField ? Ed.propsField(v, G, bust) : [],   // #119: the Properties block (ui/props.js)
          Ed.cbHl ? Ed.cbHl(v, G) : [],   // #186: fence bodies coloured by Prism (ui/codehl.js)
          Ed.mathField ? Ed.mathField(v, G, bust) : []];   // #185: $..$ / $$..$$ typeset (ui/mathview.js)
};
/* ---------- plugin CODE BLOCKS in Live Preview (plug-top5) ----------
   A fenced block whose language a plugin registered a code-block processor for
   (registerMarkdownCodeBlockProcessor: dataview, tasks, ...) shows in Live Preview
   as the processor's output, not as source: the whole fence (opening line ..
   closing line) is one block widget, div.block-language-L handed to the processor
   with (source, el, ctx) the way the reading view does it. A selection touching
   the fence reveals the source; source mode never renders. Ed.cbHook is set by
   ui/plugins/editor-api.js (null = no plugin loaded: nothing is scanned). Block
   decorations must come from a StateField (CM6 refuses them from a ViewPlugin). */
Ed.cbHook = null;
Ed.cbFx = null;
// pf-eddeco: full doc scans per scanner, block-field builds and keeps (census [blk:], see Ed.blkAdvance)
Ed.blkN = { co: 0, tb: 0, cb: 0, mm: 0, fr: 0, build: 0, keep: 0 };
Ed.CB_FENCE = /^ {0,3}(`{3,}|~{3,})[ \t]*([^\s`{]*)(.*)$/;
// every closed fence of doc -> [{from, to, lang, src}] (cached on the doc: a caret move re-scans nothing)
Ed.cbFences = function (doc) {
  if (Ed._cbDoc === doc) return Ed._cbOut;
  Ed.blkN.cb++;   // pf-eddeco: one full scan (census [blk:])
  const out = [];
  let open = null, li = -1;   // li: content column of the list item the following lines may belong to (-1: none)
  const LI = /^([ \t]*)([-*+]|\d{1,9}[.)])([ \t]+)\S/;
  for (let i = 1; i <= doc.lines; i++) {
    const ln = doc.line(i), t = ln.text;
    if (!open) {
      // deep-dataview FD14: a fence indented under a list item is that item's code block (stock Live Preview
      // renders it; one in a blockquote stays source, as stock). Indent stripped from the fence and its lines.
      const lm = LI.exec(t), ws = /^[ \t]*/.exec(t)[0].length;
      if (lm) { li = lm[1].length + lm[2].length + lm[3].length; continue; }
      if (t.trim() && li >= 0 && ws < li) li = -1;
      const ind = li >= 0 && ws >= li && ws < li + 4 ? li : 0, m = Ed.CB_FENCE.exec(ind ? t.slice(ind) : t);
      if (m && !(m[1][0] === "`" && m[3].includes("`"))) open = { ch: m[1][0], n: m[1].length, lang: m[2], from: ln.from, l0: i, ind };
      continue;
    }
    const m = Ed.CB_FENCE.exec(open.ind ? t.replace(new RegExp("^[ \\t]{0," + open.ind + "}"), "") : t);
    if (m && m[1][0] === open.ch && m[1].length >= open.n && !m[2] && !m[3].trim()) {
      let src = i - 1 > open.l0 ? doc.sliceString(doc.line(open.l0 + 1).from, doc.line(i - 1).to) : "";
      if (open.ind) src = src.split("\n").map(s => s.replace(new RegExp("^[ \\t]{0," + open.ind + "}"), "")).join("\n");
      if (open.lang) out.push({ from: open.from, to: ln.to, lang: open.lang, src, ind: open.ind });
      open = null;
    }
  }
  Ed._cbDoc = doc; Ed._cbOut = out;
  return out;
};
/* app-i18n phase B (RTL): the editor's text direction follows the NOTE, not the UI language
   (html[dir=rtl] in ar fa he ur). A Latin note in an Arabic UI edits LTR, an Arabic/Hebrew note
   in an English UI edits RTL:
   - .cm-editor gets dir = the first strong character of the note (front matter skipped); a note
     with no strong character yet keeps the inherited (UI) direction.
   - only when the note contains a right-to-left character: every visible line gets dir="auto"
     (each line takes the direction of its own text, so mixed notes work line by line), fence rows
     of a code block get dir="ltr", and CM6 reads the direction per line (perLineTextDirection)
     so cursor motion follows it. A note without any RTL character gets no line attribute and no
     per-line measuring: Latin/CJK/Thai/Devanagari notes render and edit exactly as before.
   Inline code is LTR-isolated by style.css (.cm-line[dir] .code). */
Ed.RTL_CH = /[\u0590-\u08FF\uFB1D-\uFDFF\uFE70-\uFEFC]/;
Ed.STRONG_CH = /([\u0590-\u08FF\uFB1D-\uFDFF\uFE70-\uFEFC])|[A-Za-z\u00AA\u00B5\u00BA\u00C0-\u00D6\u00D8-\u00F6\u00F8-\u02B8\u0370-\u03FF\u0400-\u058F\u0900-\u0DFF\u0E01-\u0E30\u0E32\u0E33\u0E40-\u0E46\u0E81-\u0EB0\u1000-\u1FFF\u3041-\u3096\u30A1-\u30FA\u3400-\u9FFF\uAC00-\uD7A3\uF900-\uFAFF\uFF21-\uFF3A\uFF41-\uFF5A]/;
Ed._rtlDocs = new WeakMap();
Ed.hasRtl = function (doc) {
  let r = Ed._rtlDocs.get(doc);
  if (r === undefined) {
    r = false;
    for (const it = doc.iter(); !it.next().done;) if (Ed.RTL_CH.test(it.value)) { r = true; break; }
    Ed._rtlDocs.set(doc, r);
  }
  return r;
};
// "rtl" | "ltr" | null (no strong character in the first 8 KB after the front matter)
Ed.noteDir = function (doc) {
  let s = doc.sliceString(0, Math.min(doc.length, 8192));
  if (/^---\r?\n/.test(s)) { const e = s.search(/\n---[ \t]*(\r?\n|$)/); if (e > 0) s = s.slice(e + 4); }
  const m = Ed.STRONG_CH.exec(s);
  return !m ? null : m[1] ? "rtl" : "ltr";
};
Ed.bidiExt = function () {
  if (Ed._bidiExt) return Ed._bidiExt;
  const { Decoration, ViewPlugin, EditorView } = CMv;
  const AUTO = Decoration.line({ attributes: { dir: "auto" } }), LTR = Decoration.line({ attributes: { dir: "ltr" } });
  const build = view => {
    const doc = view.state.doc;
    if (!Ed.hasRtl(doc)) return Decoration.none;
    const frs = Ed.lpFenceRows(doc), out = [];
    let last = -1;
    for (const { from, to } of view.visibleRanges) {
      for (let pos = from; pos <= to;) {
        const ln = doc.lineAt(pos);
        pos = ln.to + 1;
        if (ln.number <= last) continue;
        last = ln.number;
        out.push((frs.has(ln.number) ? LTR : AUTO).range(ln.from));
      }
    }
    return Decoration.set(out);
  };
  const lines = ViewPlugin.fromClass(class {
    constructor(view) { this.decorations = build(view); }
    update(u) { if (u.docChanged || u.viewportChanged) this.decorations = build(u.view); }
  }, { decorations: p => p.decorations });
  Ed._bidiExt = [
    EditorView.editorAttributes.compute(["doc"], s => { const d = Ed.noteDir(s.doc); return d ? { dir: d } : {}; }),
    EditorView.perLineTextDirection.compute(["doc"], s => Ed.hasRtl(s.doc)),
    lines,
  ];
  return Ed._bidiExt;
};
/* #533: the block context of ONE line, for what Ed.block cannot see from the line alone (CommonMark 0.31.2 +
   stock 1.13.7 black-box, jpzk/opensidian#533). Looked up per VISIBLE line at build time, no extra full-doc scan
   per key (pf-eddeco): fence rows come from the carried Ed.lpFenceRows, the frontmatter end from Ed.lpFm (one
   scan of the top block per doc, only when line 1 is "---"), a setext heading from a walk over its paragraph
   (bounded by Ed.SX_CAP lines up and down).
   -> "lit"  a fenced code body line (4.5: literal), or a line of the top "---" block (stock shows a top "---"
             and a block it does not read as properties as plain text; a valid one is the Properties widget)
      "sxN"  a text line of a setext heading (4.3), N = 1 ("===") or 2 ("---")
      "sxuN" its underline
      null   anything else: Ed.block decides from the line */
Ed.SX_CAP = 200;
Ed.lpFm = function (doc) {   // last line (1-based) of the top "---" block: 0 none, 1 an unclosed "---", else the closer
  if (Ed._fmDoc === doc) return Ed._fmOut;
  let e = 0;
  if (doc.lines > 0 && /^---[ \t]*$/.test(doc.line(1).text)) {
    e = 1;   // same opener/closer rule as ui/props-model.js parse
    for (let i = 2; i <= doc.lines; i++) if (/^(---|\.\.\.)[ \t]*$/.test(doc.line(i).text)) { e = i; break; }
  }
  Ed._fmDoc = doc; Ed._fmOut = e;
  return e;
};
// a line that can be paragraph text: not blank and no block start (heading, quote, list item, table row, fence, break)
Ed.lpParaText = t => !!t.trim() && !/^ {0,3}(#{1,6}([ \t]|$)|>|[-*+]([ \t]|$)|\d{1,9}[.)]([ \t]|$)|\||```|~~~)/.test(t) && !Ed.HR_RE.test(t);
Ed.lpCx = function (doc, ln, frs) {
  const n = ln.number, fm = Ed.lpFm(doc);
  if (n <= fm) return "lit";
  if (frs.has(n)) return frs.has(n - 1) && !Ed.CB_FENCE.test(ln.text) ? "lit" : null;
  // one walk answers for every text line of its paragraph: the next visible line of the same build reuses it
  const M = Ed._sxm;
  if (M && M.doc === doc && n >= M.a && n <= M.b) return M.r;
  const P = k => k > fm && k >= 1 && k <= doc.lines && !frs.has(k) && Ed.lpParaText(doc.line(k).text);
  let u = 0;
  if (Ed.SX_RE.test(ln.text)) { if (!P(n - 1)) return null; u = n; }
  else {
    if (!P(n)) return null;
    for (let k = n + 1; k <= doc.lines && k - n <= Ed.SX_CAP; k++) {
      if (!frs.has(k) && Ed.SX_RE.test(doc.line(k).text)) { u = k; break; }
      if (!P(k)) { Ed._sxm = { doc, a: n, b: k - 1, r: null }; return null; }
    }
    if (!u) return null;
  }
  let s0 = u - 1;
  while (s0 - 1 >= 1 && u - s0 <= Ed.SX_CAP && P(s0 - 1)) s0--;
  const lv = doc.line(u).text.trim()[0] === "=" ? "1" : "2";
  let ok = !/^( {4}| {0,3}\t)/.test(doc.line(s0).text);   // 4+ columns: indented code, no paragraph
  // the line above the paragraph is a list item / quote / table row: the text is its lazy continuation,
  // and a setext underline cannot be one (4.3) -> "---" there is a break
  if (ok && s0 - 1 > fm && s0 - 1 >= 1 && /^[ \t]*(>|[-*+]([ \t]|$)|\d{1,9}[.)]([ \t]|$)|\|)/.test(doc.line(s0 - 1).text)) ok = false;
  Ed._sxm = { doc, a: s0, b: u - 1, r: ok ? "sx" + lv : null };
  return ok ? (n === u ? "sxu" + lv : "sx" + lv) : null;
};
/* #331: the line numbers (1-based) of every row of every closed fence of doc, delimiters included
   (with or without a language). Live preview gives those rows the line class HyperMD-codeblock, which
   style.css paints with --code-background as stock does: Ed.block marks only the ``` delimiter rows
   (span.fence), the body rows were plain .lprow on the page background. Cached on the doc. */
Ed.lpFenceRows = function (doc) {
  if (Ed._frDoc === doc) return Ed._frOut;
  Ed.blkN.fr++;
  const out = new Set();
  let open = null;
  for (let i = 1; i <= doc.lines; i++) {
    const m = Ed.CB_FENCE.exec(doc.line(i).text);
    if (!open) { if (m && !(m[1][0] === "`" && m[3].includes("`"))) open = { ch: m[1][0], n: m[1].length, l0: i }; continue; }
    if (m && m[1][0] === open.ch && m[1].length >= open.n && !m[2] && !m[3].trim()) {
      for (let k = open.l0; k <= i; k++) out.add(k);
      open = null;
    }
  }
  Ed._frDoc = doc; Ed._frOut = out;
  return out;
};
// a processor was (un)registered: every editor rebuilds its code-block widgets
Ed.cbRefresh = function () {
  if (!Ed.cbFx || !CMv || !CMv.EditorView) return;
  for (const el of document.querySelectorAll(".cm-editor")) {
    const cm = CMv.EditorView.findFromDOM(el);
    if (cm) try { cm.dispatch({ effects: Ed.cbFx.of(null) }); } catch (e) { console.error(e); }
  }
};
// leaf.rebuildView on a note in Live Preview: that editor's code-block widgets render again from
// scratch (stock rebuilds the whole view, so a dataview TABLE re-runs its query with refresh off)
Ed.cbRebuild = function (v) {
  if (!v || !v.cm || !Ed.cbFx) return;
  v._cbRb = (v._cbRb || 0) + 1;
  try { v.cm.dispatch({ effects: Ed.cbFx.of(null) }); } catch (e) { console.error(e); }
};
// goal bases-p5: Bases embeds (main.js sets Ed.basesEmb while the Bases core plugin is on; off = fences stay code)
Ed.basesEmb = null;
Ed.basesEmbOn = () => { try { return !!(Ed.basesEmb && Ed.basesEmb.on()); } catch (_) { return false; } };
// a doc that can hold a mermaid fence, or a ```base fence while Bases is on (native substring search over the rope
// chunks; cached per doc and Bases state)
Ed.cbMm = doc => {
  const bs = Ed.basesEmbOn();
  if (!window.Merm && !bs) return false;
  if (Ed._cbMmDoc === doc && Ed._cbMmBs === bs) return Ed._cbMmOut;
  Ed.blkN.mm++;
  let hit = false;
  for (const it = doc.iter(); !it.next().done;) { const s = it.value; if ((window.Merm && s.indexOf("mermaid") >= 0) || (bs && s.indexOf("base") >= 0)) { hit = true; break; } }
  Ed._cbMmDoc = doc; Ed._cbMmBs = bs; Ed._cbMmOut = hit;
  return hit;
};
// #187: languages the app renders itself in Live Preview (a plugin processor for the same language wins);
// goal bases-p5 BASES-UI-32: "base" while Bases is on
Ed.cbOwn = lang => (lang === "mermaid" ? !!window.Merm : lang === "base" && Ed.basesEmbOn()) && !(Ed.cbHook && Ed.cbHook.has(lang));
// goal bases-p5 BASES-UI-33: "Edit this block" (</>) on a base fence in Live Preview: the caret goes to the start of
// the fence's first inner line, so the fence shows its source until the caret leaves it (cbField build)
Ed.cbEditBlock = function (view, w) {
  if (!view || !w || !w.isConnected) return;
  let pos; try { pos = view.posAtDOM(w); } catch (_) { return; }
  const doc = view.state.doc, ln = doc.lineAt(pos);
  const at = ln.number < doc.lines ? doc.line(ln.number + 1).from : ln.to;
  view.dispatch({ selection: { anchor: at }, scrollIntoView: true });
  view.focus();
};
Ed.cbField = function (v, G, bust) {
  const { Decoration, WidgetType, EditorView } = CMv;
  if (!Ed.cbFx) Ed.cbFx = CMs.StateEffect.define();
  class CB extends WidgetType {
    constructor(lang, src, path, gen, nth) { super(); this.lang = lang; this.src = src; this.path = path; this.gen = gen; this.nth = nth; }
    eq(o) { return o.lang === this.lang && o.src === this.src && o.path === this.path && o.gen === this.gen && o.nth === this.nth; }
    get estimatedHeight() { return Ed.lateH(this.lang + "\n" + this.src, v.cm) || -1; }
    toDOM(view) {
      const w = Ed.el("div", "cm-preview-code-block cm-embed-block markdown-rendered cm-lang-" + this.lang);
      // goal bases-p5 BASES-UI-32/33, FMT-43: a ```base fence = a live base (bases.js embeds); its edits write back
      // into this fence (the note's nth, as Rust counts them); "Edit this block" puts the caret into the fence
      if (this.lang === "base" && Ed.cbOwn("base")) {
        if (this.nth == null) { w.appendChild(Ed.el("div", "block-language-base")); return w; }   // a fence Rust does not count (cannot write back): nothing
        try {
          w._cbOff = Ed.basesEmb.fence(w, { host: this.path, nth: this.nth, scroller: view && view.scrollDOM, editBlock: () => Ed.cbEditBlock(view, w) });
        } catch (e) { console.error("[bases] embed:", e); }
        return w;
      }
      // #187: the app's own mermaid renderer (ui/mermaid.js) when no plugin processes the language:
      // the stock shape is div.cm-preview-code-block > div.mermaid-wrapper (guard or diagram)
      if (Ed.cbOwn(this.lang)) { try { w.appendChild(Merm.block(this.src)); } catch (e) { console.error("[mermaid]", e); } return Ed.late(w, this.lang + "\n" + this.src, view, 1); }
      const el = Ed.el("div", "block-language-" + this.lang);
      w.appendChild(el);
      // the widget ignores editor events (ignoreEvent): its wiki links follow here (dataview file links)
      w.addEventListener("click", e => {
        const a = e.target && e.target.closest && e.target.closest("a.wiki, a.internal-link");
        if (a && w.contains(a) && typeof wikiClick === "function") wikiClick(e, a);
      });
      const h = Ed.cbHook;
      if (h) try { w._cbOff = h.render(this.lang, this.src, el, this.path); } catch (e) { console.error("[plugin] code block " + this.lang + ":", e); }
      return Ed.late(w, this.lang + "\n" + this.src, view, 1);
    }
    destroy(dom) { if (dom && dom._cbOff) try { dom._cbOff(); } catch (e) { console.error(e); } }
    ignoreEvent() { return true; }
  }
  // everything build() reads besides the doc and the selection, as one key ("off": it renders none)
  const ctx = st => {
    const h = Ed.cbHook;
    if ((!h || !h.any()) && !Ed.cbMm(st.doc)) return "off";   // #187: no plugin processor: only a doc with a mermaid fence is scanned
    const g = G();
    const tb = g && g.view === v && g.active >= 0 ? g.tabs[g.active] : null;   // goal mt-fix: the lp a reading view keeps laid out renders none
    if (!g || (v.lp && v.lp.classList.contains("src")) || (tb && tb.mode === "reading")) return "off";
    const n = typeof curOf === "function" && g.view === v ? curOf(g) : v.note;
    return (n ? n + ".md" : "") + "\n" + (h ? h.gen() : 0) + "/" + (v._cbRb || 0) + "\n" + (window.Merm ? 1 : 0) + (Ed.basesEmbOn() ? "b" : "");
  };
  let last = null;   // pf-eddeco: {doc, ctx, blocks} of the last build/keep (Ed.blkKeep)
  const build = st => {
    Ed.blkN.build++;
    const c = ctx(st), blocks = c === "off" ? null : Ed.cbFences(st.doc);
    last = { doc: st.doc, ctx: c, blocks };
    if (!blocks || !blocks.length) return Decoration.none;
    const h = Ed.cbHook, [path, gen] = c.split("\n"), out = [];
    let bf = null;   // goal bases-p5: the ```base fences as Rust counts them (line -> nth), only when a base block is rendered
    for (const b of blocks) {
      if (!(h && h.has(b.lang)) && !Ed.cbOwn(b.lang)) continue;
      if (st.selection.ranges.some(r => r.from <= b.to && r.to >= b.from)) continue;   // caret in the fence: its source shows
      let nth = null;
      if (b.lang === "base" && !(h && h.has("base"))) {
        if (!bf) bf = new Map(Ed.basesEmb.fences(st.doc.toString()).map((f, i) => [f.line, i]));
        nth = bf.get(st.doc.lineAt(b.from).number - 1);
        if (nth == null || !path) continue;   // not a fence Rust can write back to (or no note): the source stays
      }
      out.push(Decoration.replace({ widget: new CB(b.lang, b.src, path, gen, nth), block: true }).range(b.from, b.to));
    }
    return Decoration.set(out, true);
  };
  const field = CMs.StateField.define({
    create: st => { try { return build(st); } catch (e) { console.error(e); return Decoration.none; } },
    update(d, tr) {
      const fx = tr.effects.some(e => e.is(bust) || e.is(Ed.cbFx));
      if (!tr.docChanged && !tr.selection && !fx) return d;
      const tt = Ed._tt ? performance.now() : 0;   // #128 sub-timing
      try {
        if (!fx) { const k = Ed.blkKeep(d, tr, last, ctx, Ed.cbFences); if (k) { last = k.last; return k.d; } }   // pf-eddeco
        if (tr.docChanged && !tr.selection) { const k = Ed.flipKeep(d, tr); if (k) return k; }   // #128: a task flip outside every block
        return build(tr.state);
      } catch (e) { console.error(e); return Decoration.none; } finally { if (tt) Ed.ttAdd("cb_ms", tt); }
    },
    provide: f => EditorView.decorations.from(f),
  });
  return field;
};
/* ---------- CALLOUTS in Live Preview (#59 slice 1) ----------
   A blockquote whose first line is "> [!type]" (fold "+"/"-", title optional) shows in
   Live Preview as the reading view's callout: the whole quote (its first line .. the last
   consecutive ">" line) is ONE block widget, div.cm-embed-block.cm-callout holding the
   Rust renderer's html for that source (src-tauri/src/callout.rs: the same DOM, the same
   escaping path as the reading view). A selection touching the block reveals its source,
   source mode and the reading view's laid-out lp render none — the Ed.cbField pattern.
   Ed.coScan is pure (lines in, [l0, l1] 0-based inclusive out) and unit-asserted in
   Ed.selfTest: fenced code is skipped, a ">" line inside a fence is never a callout. */
Ed.CO_HEAD = /^ {0,3}>[ \t]*\[![^\]\s]+\][+-]?(?:[ \t]|$)/;
Ed.CO_QUOTE = /^ {0,3}>/;
Ed.coScan = function (lines) {
  const out = [];
  let fence = null;
  for (let i = 0; i < lines.length; i++) {
    const t = lines[i], f = /^ {0,3}(`{3,}|~{3,})/.exec(t);
    if (fence) { if (f && f[1][0] === fence[0] && f[1].length >= fence.length && !t.slice(f[0].length).trim()) fence = null; continue; }
    if (f) { fence = f[1]; continue; }
    // a callout head is the FIRST line of a blockquote: "> plain\n> [!note] x" is one plain
    // quote (Obsidian/the reading view render it so), never a callout from its 2nd line on.
    if (i > 0 && Ed.CO_QUOTE.test(lines[i - 1])) continue;
    if (!Ed.CO_HEAD.test(t)) continue;
    let j = i;
    while (j + 1 < lines.length && Ed.CO_QUOTE.test(lines[j + 1])) j++;
    out.push([i, j]);
    i = j;
  }
  return out;
};
// every callout block of doc -> [{from, to, src}] (cached on the doc: a caret move re-scans nothing)
Ed.coBlocks = function (doc) {
  if (Ed._coDoc === doc) return Ed._coOut;
  Ed.blkN.co++;
  const lines = [];
  for (let i = 1; i <= doc.lines; i++) lines.push(doc.line(i).text);
  const out = Ed.coScan(lines).map(([a, b]) => {
    const la = doc.line(a + 1), lb = doc.line(b + 1);
    return { from: la.from, to: lb.to, src: doc.sliceString(la.from, lb.to) };
  });
  Ed._coDoc = doc; Ed._coOut = out;
  return out;
};
// fold: a click on the title of a foldable callout flips it (reading view, LP widget, embeds,
// canvas cards, plugin renders: ONE delegated listener). Pure on the element, unit-asserted.
Ed.coFold = function (co) {
  if (!co || !co.classList || !co.classList.contains("is-collapsible")) return false;
  const c = co.classList.toggle("is-collapsed");
  const f = co.querySelector(":scope > .callout-title > .callout-fold");
  if (f) f.classList.toggle("is-collapsed", c);
  return true;
};
Ed.coClick = function (e) {
  const t = e.target && e.target.closest && e.target.closest(".callout-title");
  if (!t || (e.target.closest("a") && t.contains(e.target.closest("a")))) return;
  const co = t.parentElement;
  if (co && co.classList.contains("callout") && Ed.coFold(co)) { e.preventDefault(); e.stopPropagation(); }
};
if (typeof document !== "undefined") document.addEventListener("click", Ed.coClick);
Ed.coField = function (v, G, bust) {
  const { Decoration, WidgetType, EditorView } = CMv;
  class CO extends WidgetType {
    constructor(src, gen) { super(); this.src = src; this.gen = gen; }
    eq(o) { return o.src === this.src && o.gen === this.gen; }
    get estimatedHeight() { return Ed.lateH("co\n" + this.src, v.cm) || Ed.coEst(this.src, v); }
    toDOM(view) {
      const w = Ed.el("div", "cm-embed-block markdown-rendered cm-callout");
      const src = this.src;
      // the widget ignores editor events: links follow here; a click outside the title and
      // any link puts the caret on the block's first line (its source shows, as in stock)
      w.addEventListener("click", e => {
        const a = e.target && e.target.closest && e.target.closest("a.wiki, a.internal-link");
        if (a && w.contains(a)) { if (typeof wikiClick === "function") wikiClick(e, a); return; }
        if (e.defaultPrevented || (e.target.closest && (e.target.closest(".callout-title") || e.target.closest("a")))) return;
        try { const p = view.posAtDOM(w, 0); view.dispatch({ selection: { anchor: p } }); view.focus(); } catch (_) {}
      });
      // #672: drawn before = the same html at once; the first time the box has about its height until the text comes
      const key = this.gen + "\n" + src, was = Ed._coHtml.get(key);
      if (was !== undefined) { w.innerHTML = was; return Ed.late(w, "co\n" + src, view, 0); }
      if (typeof inv !== "function") return w;
      return Ed.late(w, "co\n" + src, view, done => inv("render", { content: src }).then(html => {
        w.innerHTML = html; Ed.capSet(Ed._coHtml, key, html);
        done(); view.requestMeasure();
      }).catch(e => { done(); console.error("callout render:", e); }), this.estimatedHeight);
    }
    ignoreEvent() { return true; }
  }
  const ctx = () => {
    const g = G();
    const tb = g && g.view === v && g.active >= 0 ? g.tabs[g.active] : null;
    if (!g || (v.lp && v.lp.classList.contains("src")) || (tb && tb.mode === "reading")) return "off";
    return "" + (typeof notesCache !== "undefined" && notesCache ? notesCache.length : 0);
  };
  let last = null;   // pf-eddeco: {doc, ctx, blocks} of the last build/keep (Ed.blkKeep)
  const build = st => {
    Ed.blkN.build++;
    const c = ctx(), blocks = c === "off" ? null : Ed.coBlocks(st.doc);
    last = { doc: st.doc, ctx: c, blocks };
    if (!blocks || !blocks.length) return Decoration.none;
    const gen = +c, out = [];
    for (const b of blocks) {
      if (st.selection.ranges.some(r => r.from <= b.to && r.to >= b.from)) continue;   // caret in the callout: its source shows
      out.push(Decoration.replace({ widget: new CO(b.src, gen), block: true }).range(b.from, b.to));
    }
    return Decoration.set(out, true);
  };
  return CMs.StateField.define({
    create: st => { try { return build(st); } catch (e) { console.error(e); return Decoration.none; } },
    update(d, tr) {
      const fx = tr.effects.some(e => e.is(bust));
      if (!tr.docChanged && !tr.selection && !fx) return d;
      const tt = Ed._tt ? performance.now() : 0;   // #128 sub-timing
      try {
        if (!fx) { const k = Ed.blkKeep(d, tr, last, ctx, Ed.coBlocks); if (k) { last = k.last; return k.d; } }   // pf-eddeco
        if (tr.docChanged && !tr.selection) { const k = Ed.flipKeep(d, tr); if (k) return k; }   // #128: a task flip outside every block
        return build(tr.state);
      } catch (e) { console.error(e); return Decoration.none; } finally { if (tt) Ed.ttAdd("co_ms", tt); }
    },
    provide: f => EditorView.decorations.from(f),
  });
};
// census (#59, gate phase callouts): the focused pane's PAINTED callouts, off the live DOM, only while
// one exists. [co:n|type/fold/state/icon/nest/title,...] state c=collapsed o=open, icon 1 = an svg in
// .callout-icon, nest = callout ancestors; [coxss:n] elements under any callout carrying an on*
// attribute, or an img/script/iframe the source did not ask for (the phase's fixture asks for none);
// [cofold:type@rect] the first foldable callout's title (the phase clicks it);
// [corc:] / [bqrc:] the first visible callout's and plain blockquote's client rect + computed
// background composited to the first opaque ancestor (r.g.b) — the phase samples pixels inside them.
/*#census-fn*/
Ed.coTok = function () {
  const P = document.querySelector("#main .pane.focused") || document.querySelector("#main .pane");
  if (!P) return "";
  // a kept view (.vkeep, modeswitch opt6) stays laid out but is moved off the pane: not painted -> not counted
  const vis = e => !!e && !e.closest(".vkeep") && e.getClientRects().length > 0 && e.getBoundingClientRect().height > 0;
  const all = [...P.querySelectorAll(".callout")].filter(vis);
  if (!all.length) return "";
  const safe = s => String(s || "").replace(/[^\w -]/g, "_").replace(/\s+/g, " ").trim().slice(0, 24);
  // composited background: every layer from the first opaque ancestor up, painted on a 1x1 canvas (any CSS
  // colour syntax — color-mix() computes to oklch()/color() — and the element's own mix-blend-mode)
  const bg = e => { if (window.opensidianCanvasOff) return "-"; const L = [];   /* #144 toggle 6 */ for (let x = e; x && x.nodeType === 1; x = x.parentElement) { const cs = getComputedStyle(x), b = cs.backgroundColor || ""; if (!b || b === "transparent" || /^rgba\([^)]*,\s*0\)$/.test(b)) continue; L.push([b, cs.mixBlendMode]); const k = document.createElement("canvas").getContext("2d"); k.fillStyle = "#000"; k.fillStyle = b; k.fillRect(0, 0, 1, 1); if (k.getImageData(0, 0, 1, 1).data[3] === 255) break; } if (!L.length) return "-"; const cv = document.createElement("canvas"); cv.width = cv.height = 1; const k = cv.getContext("2d"); for (let i = L.length - 1; i >= 0; i--) { k.globalCompositeOperation = L[i][1] && L[i][1] !== "normal" ? L[i][1] : "source-over"; k.fillStyle = L[i][0]; k.fillRect(0, 0, 1, 1); } const d = k.getImageData(0, 0, 1, 1).data; return d[0] + "." + d[1] + "." + d[2]; };
  const rc = e => { const r = e.getBoundingClientRect(); return [r.x, r.y, r.width, r.height].map(Math.round).join(","); };
  const nest = e => { let n = 0; for (let x = e.parentElement; x && x !== P; x = x.parentElement) if (x.classList && x.classList.contains("callout")) n++; return n; };
  const row = c => {
    const ti = c.querySelector(":scope > .callout-title > .callout-title-inner");
    return [safe(c.dataset.callout), c.dataset.calloutFold || "", c.classList.contains("is-collapsed") ? "c" : "o",
            c.querySelector(":scope > .callout-title > .callout-icon svg") ? 1 : 0, nest(c), safe(ti && ti.textContent)].join("/");
  };
  let xss = 0;
  for (const c of all) for (const e of c.querySelectorAll("*")) {
    if (/^(img|script|iframe|object|embed)$/i.test(e.tagName)) { xss++; continue; }
    for (const a of e.attributes) if (/^on/i.test(a.name)) { xss++; break; }
  }
  const bq = [...P.querySelectorAll("blockquote")].find(b => vis(b) && !b.closest(".callout"));
  const fo = all.find(c => c.classList.contains("is-collapsible")), ft = fo && fo.querySelector(":scope > .callout-title");
  return " [co:" + all.length + "|" + all.slice(0, 12).map(row).join(",") + "] [coxss:" + xss + "] [corc:" + rc(all[0]) + ":" + bg(all[0]) + "]" +
         (bq ? " [bqrc:" + rc(bq) + ":" + bg(bq) + "]" : "") + (ft && vis(ft) ? " [cofold:" + safe(fo.dataset.callout) + "@" + rc(ft) + "]" : "");
};
// [lpcb:N] rendered plugin code blocks in live-preview editors (only once one exists)
/*#census-fn*/
Ed.cbCensus = function () {
  const n = document.querySelectorAll(".cm-editor .cm-preview-code-block").length;
  return n ? " [lpcb:" + n + "]" : "";
};
/* ---------- #37 (C3-6, T2): GFM TABLES in Live Preview ----------
   A pipe table (header row, delimiter row, body rows) shows in Live Preview as
   a rendered <table> — one block widget over its source lines, in stock's DOM:
   div.cm-embed-block.cm-table-widget.markdown-rendered > div.table-wrapper >
   table.table-editor, th/td carrying align= from the delimiter row, each cell a
   div.table-cell-wrapper (ui/tables.css styles it like the reading view).
   A selection touching the table reveals its pipe source (MVP "click -> raw
   source"; stock's inline cell editor, T4, is deferred): a primary click on a
   cell puts the caret at that cell's text. Source mode and the reading view
   never render it. A StateField, like the code blocks (CM6 refuses block
   decorations from a ViewPlugin). */
Ed.TBL_DELIM = /^ {0,3}\|?[ \t]*:?-+:?[ \t]*(\|[ \t]*:?-+:?[ \t]*)*\|?[ \t]*$/;
// one table row -> [{s, e}] cell text spans (trimmed, offsets into t); "\|" stays inside a cell
Ed.tblCells = function (t) {
  const out = [];
  let i = 0, n = t.length;
  while (i < n && (t[i] === " " || t[i] === "\t")) i++;
  if (t[i] === "|") i++;
  let a = i, code = false;
  const push = (s, e) => { while (s < e && /\s/.test(t[s])) s++; while (e > s && /\s/.test(t[e - 1])) e--; out.push({ s, e }); };
  for (; i < n; i++) {
    const c = t[i];
    if (c === "\\") { i++; continue; }
    if (c === "`") code = !code;
    else if (c === "|" && !code) { push(a, i); a = i + 1; }
  }
  if (t.slice(a).trim()) push(a, n);      // no closing pipe: the last cell runs to the line end
  return out;
};
// every table of doc -> [{from, to, l0, rows: [[{s, e}...]...], al: [left|center|right|""], hdr}] (cached on the doc)
Ed.tblBlocks = function (doc) {
  if (Ed._tbDoc === doc) return Ed._tbOut;
  Ed.blkN.tb++;
  const out = [];
  let fence = null;
  for (let i = 1; i <= doc.lines; i++) {
    const t = doc.line(i).text, fm = /^ {0,3}(`{3,}|~{3,})/.exec(t);
    if (fence) { if (fm && fm[1][0] === fence[0] && fm[1].length >= fence.length && !t.slice(fm[0].length).trim()) fence = null; continue; }
    if (fm) { fence = fm[1]; continue; }
    if (i >= doc.lines || !t.includes("|") || !/^ {0,3}\S/.test(t)) continue;
    const d = doc.line(i + 1).text;
    if (!d.includes("-") || !Ed.TBL_DELIM.test(d)) continue;
    const hc = Ed.tblCells(t), dc = Ed.tblCells(d);
    if (!hc.length || hc.length !== dc.length) continue;
    const al = dc.map(c => { const x = d.slice(c.s, c.e), l = x[0] === ":", r = x[x.length - 1] === ":"; return l && r ? "center" : r ? "right" : l ? "left" : ""; });
    const rows = [hc], lines = [i];
    let j = i + 2;
    for (; j <= doc.lines; j++) {
      const b = doc.line(j).text;
      if (!b.trim() || !b.includes("|") || /^ {0,3}(`{3,}|~{3,}|>|#)/.test(b)) break;
      rows.push(Ed.tblCells(b)); lines.push(j);
    }
    out.push({ from: doc.line(i).from, to: doc.line(j - 1).to, l0: i, rows, lines, al, cols: hc.length });
    i = j - 1;
  }
  Ed._tbDoc = doc; Ed._tbOut = out;
  return out;
};
/* #672: a part that gets its content AFTER it is drawn (a callout's text, a picture, a diagram, a plugin's block) is made anew
   each time it comes back into view: 0 px high, then its real height. Beside the view that is a jump of the text and of the
   note's height each time, 2600 px to and fro in a narrow pane with the thumb held. So the height it had last in a pane of this
   width is kept, and the new part has it from the start, until its content is in.
   Ed.late(el, key, view, wait, est): wait = 0 the content is in; a function(done); else 2.5 s. -> el */
Ed._lateH = new Map(); Ed._coHtml = new Map();
Ed.capSet = (m, k, x) => { m.delete(k); m.set(k, x); if (m.size > 400) m.delete(m.keys().next().value); };
// the width as CM6 measured it last: no layout is asked for while the editor is being built
Ed.lateH = (key, cm) => { const e = Ed._lateH.get(key), vs = cm && cm.viewState; return e && vs && Math.abs(e[1] - vs.contentDOMWidth) <= 1 ? e[0] : 0; };
Ed.late = function (el, key, cm, wait, est) {
  const h = Ed.lateH(key, cm) || est || 0;
  let held = !!wait && h > 0;
  const done = () => { if (held) { held = false; el.style.minHeight = el.style.boxSizing = ""; } };
  if (held) { el.style.boxSizing = "border-box"; el.style.minHeight = h + "px"; }
  if (typeof wait === "function") wait(done); else if (held) setTimeout(done, 2500);
  if (typeof ResizeObserver === "function") {
    Ed._lateRO = Ed._lateRO || new ResizeObserver(es => { for (const e of es) { const f = e.target._osLate; if (f) f(); } });
    el._osLate = () => { const n = el.offsetHeight, w = cm && cm.contentDOM ? cm.contentDOM.getBoundingClientRect().width : 0; if (n > 0 && w > 0 && !held && el.isConnected) Ed.capSet(Ed._lateH, key, [n, w]); };
    Ed._lateRO.observe(el);
  }
  return el;
};
/* #672: a block CM6 has not drawn yet counts with its widget's estimatedHeight, without one as ONE text line. A table of
   4000 px in a narrow pane counted as 36 px: the note grew by a fifth when it was drawn, the scroll bar thumb ran away from the
   pointer that held it and the next px of the drag took the view back. So: rows and wraps counted from the source. */
// the rows text `s` wraps to in a box of `w` letters, word by word; a longer word is broken
Ed.wrapRows = (s, w) => {
  let n = 1, x = 0;
  for (const t of s.split(/\s+/)) {
    if (!t) continue;
    const k = t.length;
    if (x && x + 1 + k <= w) { x += 1 + k; continue; }
    if (x) n++;
    const r = Math.ceil(k / w); n += r - 1; x = k - (r - 1) * w;
  }
  return n;
};
// the same with the real width of each word, `w` and len in px; a space is `sp` wide, a longer word sticks out (.cm-callout)
Ed.wrapPx = (s, w, len, sp) => {
  let n = 1, x = 0;
  for (const t of s.split(/\s+/)) {
    if (!t) continue;
    const k = len(t);
    if (x && x + sp + k <= w) { x += sp + k; continue; }
    if (x) n++;
    x = k;
  }
  return n;
};
/* #672: the width of a word in the font of this editor, from a canvas: no layout. CM6's own letter width is that of "abc def ghi ...",
   a callout in a narrow pane counted a third too high with it, and the text above the view got shorter as soon as it was drawn.
   -> { len(word), sp, h: heights counted so far }, null without a canvas. Made anew when the font changes */
Ed.txtPx = function (cm) {
  const o = cm && cm.viewState && cm.viewState.heightOracle; if (!o || !cm.contentDOM || typeof getComputedStyle !== "function") return null;
  const key = o.charWidth + "/" + o.lineHeight; if (cm._osTx && cm._osTx.key === key) return cm._osTx.t;
  let t = null;
  try {
    const c = Ed._txCv = Ed._txCv || document.createElement("canvas").getContext("2d"), s = getComputedStyle(cm.contentDOM), font = s.fontStyle + " " + s.fontWeight + " " + s.fontSize + " " + s.fontFamily, m = new Map();
    const len = w => { let x = m.get(w); if (x === undefined) { c.font = font; x = c.measureText(w).width; if (m.size > 20000) m.clear(); m.set(w, x); } return x; };
    if (len("mm") > 0) t = { len, sp: len("a a") - len("aa"), h: new Map() };
  } catch (_) {}
  cm._osTx = { key, t };
  return t;
};
// a callout: its title, and each source line wrapped in the box without its padding (16 px); closed ("[!note]-") = the title alone
Ed.coEst = function (src, v) {
  const o = v.cm && v.cm.viewState && v.cm.viewState.heightOracle, lh = o && o.lineHeight > 14 ? o.lineHeight : 24, cw = o && o.charWidth || 7, W = (o && o.lineLength || 80) * cw - 16, L = src.split("\n");
  if (/^[\s>]*\[![^\]]*\]-/.test(L[0])) return Math.round(24 + lh);
  const t = Ed.txtPx(v.cm), key = Math.round(W) + "\n" + src; let h = t && t.h.get(key);
  if (h) return h;
  h = Math.round(28 + lh * L.reduce((a, s, i) => { s = s.replace(/^[\s>]+/, ""); if (!i) s = s.replace(/^\[![^\]]*\]\+?\s*/, "");
    return a + (t ? Ed.wrapPx(s, Math.max(3 * cw, W), t.len, t.sp) : Ed.wrapRows(s, Math.max(5, Math.floor(W / cw)))); }, 0));
  if (t) Ed.capSet(t.h, key, h);
  return h;
};
Ed.tblEst = function (t, v) {
  const o = v.cm && v.cm.viewState && v.cm.viewState.heightOracle, cw = o && o.charWidth || 7, W = (o && o.lineLength || 80) * cw;
  if (t._estW === W) return t._estH;
  const tb = t.tb, L = t.src.split("\n"), n = tb.cols, PAD = 25, MIN = 3 * cw;   // ui/tables.css: 12 px left and right, 3ch at least
  const cells = tb.rows.map((r, i) => r.map(c => c ? L[i ? i + 1 : 0].slice(c.s, c.e) : ""));
  const nat = []; for (let c = 0; c < n; c++) nat.push(Math.max(MIN, ...cells.map(r => (r[c] || "").length * cw)));
  // the width of the columns: what they ask for, or their share of the pane, never under the minimum
  let room = W - n * PAD, ask = nat.reduce((a, b) => a + b, 0); const w = nat.slice();
  if (ask > room) for (const c of nat.map((x, i) => i).sort((a, b) => nat[a] - nat[b])) {
    w[c] = Math.max(MIN, Math.min(nat[c], room * nat[c] / ask)); room -= w[c]; ask -= nat[c];
  }
  let h = 8;
  for (const r of cells) h += 9 + 2.7 * cw * Math.max(1, ...w.map((x, c) => r[c] ? Ed.wrapRows(r[c], Math.max(1, Math.floor(x / cw + 0.01))) : 1));
  t._estW = W; return t._estH = Math.round(h);
};
Ed.tblField = function (v, G, bust) {
  const { Decoration, WidgetType, EditorView } = CMv;
  class TB extends WidgetType {
    constructor(src, tb) { super(); this.src = src; this.tb = tb; }
    eq(o) { return o.src === this.src; }
    get estimatedHeight() { return Ed.tblEst(this, v); }
    toDOM(view) {
      const g = G(), tb = this.tb, src = this.src, L = src.split("\n");
      const w = Ed.el("div", "cm-embed-block cm-table-widget markdown-rendered");
      const wr = Ed.el("div", "table-wrapper"), table = Ed.el("table", "table-editor");
      w.appendChild(wr); wr.appendChild(table);
      // line k of the table source (0 = header, 1 = delimiter, 2.. = body) -> its offset in src
      const off = []; { let o = 0; for (const s of L) { off.push(o); o += s.length + 1; } }
      const rowEl = (cells, li, tag) => {
        const tr = Ed.el("tr");
        for (let c = 0; c < tb.cols; c++) {
          const x = cells[c], td = Ed.el(tag), cw = Ed.el("div", "table-cell-wrapper");
          if (tb.al[c]) td.setAttribute("align", tb.al[c]);
          td.dataset.at = String(off[li] + (x ? x.s : L[li].length));   // the cell's text, relative to the table's start
          td.dataset.r = String(li ? li - 1 : 0); td.dataset.c = String(c);   // C3-7: the table menu acts on (row, col); row 0 = the header
          if (x && x.e > x.s) Ed.inline(g, cw, L[li].slice(x.s, x.e).replace(/\\\|/g, "|"));
          for (const m of cw.querySelectorAll(".mk")) m.remove();         // rendered: no markdown markers
          td.appendChild(cw); tr.appendChild(td);
        }
        return tr;
      };
      const th = Ed.el("thead"), bd = Ed.el("tbody");
      th.appendChild(rowEl(tb.rows[0], 0, "th"));
      for (let r = 1; r < tb.rows.length; r++) bd.appendChild(rowEl(tb.rows[r], r + 1, "td"));
      table.appendChild(th); if (tb.rows.length > 1) table.appendChild(bd);
      w.addEventListener("mousedown", e => {
        if (e.button !== 0) return;                       // #37: a right-click opens the table menu, it never edits
        const a = e.target && e.target.closest ? e.target.closest("a.wl, a.url, a.ext, a.tag") : null;
        if (a && w.contains(a)) {
          if (a.classList.contains("wl")) Ed.linkClick(e, a);
          else if (a.classList.contains("tag")) { e.preventDefault(); if (typeof tagSearch === "function") tagSearch(a.dataset.tag); }
          else Ed.extClick(e, a);
          if (e.defaultPrevented) return;
        }
        e.preventDefault();
        let p0;
        try { p0 = view.posAtDOM(w, 0); } catch (_) { return; }
        const cell = e.target && e.target.closest ? e.target.closest("th, td") : null;
        const at = cell && w.contains(cell) ? +cell.dataset.at || 0 : 0;
        view.dispatch({ selection: { anchor: Math.min(view.state.doc.length, p0 + at) }, scrollIntoView: false, userEvent: "select.pointer" });
        view.focus();
      });
      return w;
    }
    ignoreEvent() { return true; }
  }
  const ctx = () => {
    const g = G();
    const tb = g && g.view === v && g.active >= 0 ? g.tabs[g.active] : null;
    return !g || (v.lp && v.lp.classList.contains("src")) || (tb && tb.mode === "reading") ? "off" : "on";
  };
  let last = null;   // pf-eddeco: {doc, ctx, blocks} of the last build/keep (Ed.blkKeep)
  const build = st => {
    Ed.blkN.build++;
    const c = ctx(), blocks = c === "off" ? null : Ed.tblBlocks(st.doc);
    last = { doc: st.doc, ctx: c, blocks };
    if (!blocks) return Decoration.none;
    const out = [];
    for (const b of blocks) {
      if (st.selection.ranges.some(r => r.from <= b.to && r.to >= b.from)) continue;   // caret in the table: its source shows
      // the widget gets only what its source determines (rows/al/cols): a kept DecorationSet (Ed.blkKeep) maps the
      // range but keeps the widget, so absolute from/to/l0/lines in it would go stale after an edit above the table
      out.push(Decoration.replace({ widget: new TB(st.doc.sliceString(b.from, b.to), { rows: b.rows, al: b.al, cols: b.cols }), block: true }).range(b.from, b.to));
    }
    return Decoration.set(out, true);
  };
  return CMs.StateField.define({
    create: st => { try { return build(st); } catch (e) { console.error(e); return Decoration.none; } },
    update(d, tr) {
      const fx = tr.effects.some(e => e.is(bust));
      if (!tr.docChanged && !tr.selection && !fx) return d;
      const tt = Ed._tt ? performance.now() : 0;   // #128 sub-timing
      try {
        if (!fx) { const k = Ed.blkKeep(d, tr, last, ctx, Ed.tblBlocks); if (k) { last = k.last; return k.d; } }   // pf-eddeco
        if (tr.docChanged && !tr.selection) { const k = Ed.flipKeep(d, tr); if (k) return k; }   // #128: a task flip outside every block
        return build(tr.state);
      } catch (e) { console.error(e); return Decoration.none; } finally { if (tt) Ed.ttAdd("tbl_ms", tt); }
    },
    provide: f => EditorView.decorations.from(f),
  });
};
// [tbl:RxC|RxC...] the rendered Live Preview tables of the FOCUSED editor (rows incl. the header row x columns),
// each with its alignment string (l c r -), the header's first cell text and @x,y = the first body cell's
// centre; absent when none is rendered
/*#census-fn*/
Ed.tblCensus = function () {
  const g = typeof fg === "function" ? fg() : null, root = g && g.pane ? g.pane : document;
  // only LAID-OUT tables: a background tab in the same pane keeps its widget in the DOM at 0x0 (@0,0)
  const ws = [...root.querySelectorAll(".cm-editor .cm-table-widget table")].filter(t => t.getClientRects().length);
  if (!ws.length) return "";
  return " [tbl:" + [...ws].map(t => {
    const rs = t.querySelectorAll("tr"), h = rs[0] ? [...rs[0].children] : [];
    const c1 = t.querySelector("td") || t.querySelector("th"), r = c1 ? c1.getBoundingClientRect() : null;   // a driver clicks what it measured
    return rs.length + "x" + h.length + ":" + h.map(c => ({ left: "l", center: "c", right: "r" })[c.getAttribute("align")] || "-").join("") +
      ":" + (h[0] ? h[0].textContent.trim().replace(/[\]|\s]+/g, "_").slice(0, 20) : "") +
      (r ? "@" + Math.round(r.left + r.width / 2) + "," + Math.round(r.top + r.height / 2) : "");
  }).join("|") + "]";
};
/* #37 [rvth:<border px>,<padding-left px>@<x>,<y>] — the FIRST reading-view th of the focused
   pane: its COMPUTED top border width and left padding (ui/tables.css) and its centre. Stock
   themes border their tables; 0 here is the unstyled browser table (origin/develop). */
/*#census-fn*/
Ed.rvthCensus = function () {
  const g = typeof fg === "function" ? fg() : null;
  const th = g && g.preview ? g.preview.querySelector("table th") : null;
  if (!th || !th.getClientRects().length) return "";
  const s = getComputedStyle(th), r = th.getBoundingClientRect();
  return " [rvth:" + Math.round(parseFloat(s.borderTopWidth) || 0) + "," + Math.round(parseFloat(s.paddingLeft) || 0) +
    "@" + Math.round(r.left + r.width / 2) + "," + Math.round(r.top + r.height / 2) + "]";
};
/* ---------- MARKS painted by main.js (find bar "fd", search jump "sc") ----------
   A named DecorationSet per view, replaced whole by Ed.hl and mapped through
   every doc change in between. CM6 owns its contentDOM: wrapping its text nodes
   in spans (the R17 way) is a DOM mutation its observer reads back as an edit.
   Each range renders as <span class="cls" data-fh="i">, the census counts
   them in the live DOM as before (only lines CM6 has drawn carry one). */
Ed.HL_KEYS = ["fd", "sc"];
Ed.hlExt = function (v) {
  const fx = CMs.StateEffect.define();
  v._hlFx = fx;
  const field = CMs.StateField.define({
    create: () => ({}),
    update(m, tr) {
      let o = m;
      if (tr.docChanged) { o = {}; for (const k in m) o[k] = m[k].map(tr.changes); }
      for (const e of tr.effects) if (e.is(fx)) { o = Object.assign({}, o); o[e.value.k] = e.value.d; }
      return o;
    },
    provide: f => Ed.HL_KEYS.map(k => CMv.EditorView.decorations.from(f, m => m[k] || CMv.Decoration.none)),
  });
  v._hlField = field;
  return field;
};
// the data-fh ids of set k whose range lies OUTSIDE the lines CM6 has drawn (cm.viewport):
// those are in the set and paint when their line is drawn, but no DOM span exists yet
Ed.hlUndrawn = function (g, k) {
  const cm = Ed.cm(g), v = g && g.view, out = new Set();
  if (!cm || !v || !v._hlField) return out;
  const m = cm.state.field(v._hlField, false), d = m && m[k], vp = cm.viewport;
  if (!d) return out;
  d.between(0, cm.state.doc.length, (a, b, val) => {
    const fh = val.spec && val.spec.attributes && val.spec.attributes["data-fh"];
    if (fh != null && (b < vp.from || a > vp.to)) out.add(fh);
  });
  return out;
};
// replace mark set k with ranges [{from, to, cls, fh}] (absolute doc offsets, clamped)
Ed.hl = function (g, k, ranges) {
  const cm = Ed.cm(g), v = g && g.view; if (!cm || !v || !v._hlFx) return;
  const n = cm.state.doc.length, out = [];
  for (const r of ranges || []) {
    const a = Math.max(0, Math.min(n, r.from)), b = Math.max(0, Math.min(n, r.to));
    if (b <= a) continue;
    out.push(CMv.Decoration.mark({ class: r.cls, attributes: r.fh == null ? undefined : { "data-fh": String(r.fh) } }).range(a, b));
  }
  cm.dispatch({ effects: v._hlFx.of({ k, d: CMv.Decoration.set(out, true) }) });
};
// a task checkbox (an LP widget): mousedown keeps the caret off the line (the raw "[ ]" must not
// reveal under the pointer); the toggle runs on click, once the event has bubbled through the
// editor, so a plugin editor extension's own click handler (Obsidian Tasks: done date, recurrence)
// takes it with preventDefault as in stock; untaken, Ed.toggleTask flips the line itself
// #128: interaction span task_toggle = the click event -> the toggled doc's frame committed (otel.paint),
// with the click's sub-timings as attributes (Ed._tt is the open attribute bag while the toggle runs;
// the sites that cost per change add their own *_ms to it). A plugin that takes the click: no span.
Ed.ttMs = (t0) => Math.round((performance.now() - t0) * 100) / 100;
Ed.ttAdd = (k, t0) => { const T = Ed._tt; if (T) T[k] = Math.round(((T[k] || 0) + performance.now() - t0) * 100) / 100; };
Ed.taskBox = function (cb) {
  cb.addEventListener("mousedown", e => { e.preventDefault(); e.stopPropagation(); });
  cb.addEventListener("click", e => {
    const sp = typeof otel !== "undefined" && otel.begin ? otel.begin("task_toggle", {}) : null, tq = performance.now();
    // start at the input event itself (its queueing before this handler is part of what is felt)
    if (sp && e.timeStamp > 0 && e.timeStamp <= sp.t0 && sp.t0 - e.timeStamp < 1000) sp.t0 = e.timeStamp;
    if (sp) sp.attrs.queue_ms = Math.round((tq - sp.t0) * 100) / 100;
    setTimeout(() => {
      if (e.defaultPrevented) { if (sp) otel.cancel(sp); return; }
      if (sp) sp.attrs.defer_ms = Ed.ttMs(tq);
      Ed.toggleTask(e, sp);
    }, 0);
  });
};
/* toggle "[ ]" <-> "[x]" on the checkbox's line, one undo step.
   #128: O(1) in the note size. It used to go through the model mirror (Ed.lines:
   doc.toJSON of the whole note when stale) and Ed.commit (doc.toString + join +
   a prefix/suffix scan) to find a 1-char change it already knows. Now it reads
   ONE line, dispatches that char with the same annotations Ed.commit used (its
   own undo step, userEvent os.task; the selection maps exactly as before: same
   from/to/insert) and patches the mirror's one row when it was current. The
   change carries Ed.TT_FLIP so the block fields (callouts, tables, code fences)
   can map instead of rescanning the whole doc — see Ed.flipKeep. */
Ed.TT_FLIP = CMs && CMs.Annotation.define();
Ed.TT_RE = /^(\s*(?:[-*+]|\d+\.) )\[([^\]\n])\]/;
Ed.toggleTask = function (e, sp) {
  const box = e.target, pane = box && box.closest ? box.closest(".pane") : null, g = pane ? pane._g : null, cm = Ed.cm(g);
  const T = sp ? sp.attrs : null, drop = () => { if (sp) otel.cancel(sp); };
  if (!cm) return drop();
  let ln, t = performance.now();
  try { ln = cm.state.doc.lineAt(cm.posAtDOM(box, 0)); } catch (_) { return drop(); }
  if (T) { T.pos_ms = Ed.ttMs(t); t = performance.now(); T.stale = g.view._Ld !== cm.state.doc ? 1 : 0; }
  const d0 = cm.state.doc, v = g.view, m = Ed.TT_RE.exec(ln.text);
  if (T) { T.lines_ms = Ed.ttMs(t); t = performance.now(); }
  if (!m) return drop();
  const at = ln.from + m[1].length + 1, ch = m[2] === " " ? "x" : " ";
  // a box char that could be block syntax (table pipe, quote, fence) takes no shortcut in the fields
  const safe = !/[|>`~]/.test(m[2]);
  v._snap = null;
  if (T) { T.diff_ms = Ed.ttMs(t); t = performance.now(); }
  Ed._tt = T;
  try {
    const tr = cm.state.update({ changes: { from: at, to: at + 1, insert: ch },
      annotations: [CMc.isolateHistory.of("full"), CMs.Transaction.userEvent.of("os.task")]
        .concat(safe ? [Ed.TT_FLIP.of({ from: ln.from, to: ln.to })] : []) });
    if (T) { void tr.state; Ed.ttAdd("fields_ms", t); t = performance.now(); }   // every StateField's update
    const L = v._Ld === d0 ? v.lines : null;
    cm.dispatch(tr);
    if (T) Ed.ttAdd("view_ms", t);
    // the mirror was OF d0: its one changed row makes it OF the new doc (no toJSON on the next model call)
    if (L && v._Ld === d0) { L[ln.number - 1] = cm.state.doc.line(ln.number).text; v._Ld = cm.state.doc; }
  } finally { Ed._tt = null; }
  if (!sp) return;
  T.commit_ms = Ed.ttMs(t); T.note_lines = cm.state.doc.lines; T.changed = cm.state.doc !== d0 ? 1 : 0;
  if (!T.changed) return drop();
  otel.paint(sp);
};
/* #128: a block StateField's update for an Ed.TT_FLIP change. The flip replaces one
   box char of a list-task line with " "/"x": it cannot start, end or join a callout
   (">" lines), a table (pipe rows) or a fence, so the blocks are where they were —
   unless the line sits INSIDE a rendered block, whose widget shows the old text: then
   null (rebuild). Not a flip, or a selection/effect riding along: null as well. */
Ed.flipKeep = function (d, tr) {
  const f = tr.annotation(Ed.TT_FLIP);
  if (!f || tr.selection || tr.effects.length) return null;
  let hit = false;
  d.between(f.from, f.to, () => { hit = true; return false; });
  return hit ? null : d.map(tr.changes);
};
/* pf-eddeco: the block scans (Ed.coBlocks, Ed.tblBlocks, Ed.cbFences, Ed.cbMm, Ed.lpFenceRows) are
   cached per doc, so every typed key rescanned the whole note in each of them (O(lines) per key), and
   every caret move rebuilt the three block DecorationSets (a new widget per block). Ed.blkAdvance(tr)
   carries each cache from tr.startState.doc to tr.state.doc when every line a change touches, before
   and after, is NEUTRAL for that scanner: a line that can neither start, end, continue nor join one of
   its blocks, whatever else it says. Then the blocks are the old ones moved through the changes:
   O(changed lines + blocks). Anything else leaves the cache alone and the next call rescans, as
   before. Ed.blkKeep then keeps a field's DecorationSet (mapped) when a build would make the same. */
Ed.BLK_FENCE = /^ {0,3}(`{3,}|~{3,})/;
Ed.BLK_LI = /^([ \t]*)([-*+]|\d{1,9}[.)])([ \t]+)\S/;   // = the list-item test of Ed.cbFences
Ed.blkCo = t => !Ed.CO_QUOTE.test(t) && !Ed.BLK_FENCE.test(t);
Ed.blkTb = t => !t.includes("|") && !Ed.BLK_FENCE.test(t) && !(t.includes("-") && Ed.TBL_DELIM.test(t));
// a fence line (Ed.CB_FENCE) holds 3+ backticks or tildes in a row: inline `code` and a lone ~ are neutral
Ed.blkFe = t => !t.includes("```") && !t.includes("~~~");
// Ed.cbFences' list-item state (li) after a run of fence-free lines is a function of the li before it;
// equal signatures = equal functions: "l" + the li after the last list item, or "m" + the least indent
// of the non-blank lines (an li deeper than that resets to -1, any other passes unchanged)
Ed.blkLiSig = function (ts) {
  let li = null, m = Infinity;
  for (const t of ts) {
    const lm = Ed.BLK_LI.exec(t);
    if (lm) { li = lm[1].length + lm[2].length + lm[3].length; m = Infinity; continue; }
    if (t.trim()) m = Math.min(m, /^[ \t]*/.exec(t)[0].length);
  }
  return li === null ? "m" + m : "l" + (m < li ? -1 : li);
};
// #474: Ed.cbFences' li after the fence-free lines ts, entering with li (its exact per-line step)
Ed.blkLiRun = function (ts, li) {
  for (const t of ts) {
    const lm = Ed.BLK_LI.exec(t);
    if (lm) { li = lm[1].length + lm[2].length + lm[3].length; continue; }
    if (t.trim() && li >= 0 && /^[ \t]*/.exec(t)[0].length < li) li = -1;
  }
  return li;
};
/* #474: the li Ed.cbFences enters line n of doc with, read upwards over at most 64 lines: the nearest
   non-blank line above is a list item (its li: blank lines keep it) or a non-list line at column 0
   (li -1: it resets any li, all >= 2), the top of the note is -1. A fence-marker line, an indented
   line or a longer walk: undefined (unknown). Inside a fence body the answer is meaningless but
   harmless: there no fence-free line steps li, so carrying the cache is right whatever it says. */
Ed.blkLiIn = function (doc, n) {
  for (let i = n - 1, k = 0; k < 64; i--, k++) {
    if (i < 1) return -1;
    const t = doc.line(i).text;
    if (!Ed.blkFe(t)) return undefined;
    const lm = Ed.BLK_LI.exec(t);
    if (lm) return lm[1].length + lm[2].length + lm[3].length;
    if (!t.trim()) continue;
    return /^[ \t]*/.exec(t)[0].length === 0 ? -1 : undefined;
  }
  return undefined;
};
// blocks ending before the first change stay as they are; the others are copies moved through ch
// (fn: per-block fix-up). res._prev = the list it came from (one link: the older one is dropped).
Ed.blkMove = function (out, ch, fn) {
  let f0 = Infinity;
  ch.iterChangedRanges(fa => { if (fa < f0) f0 = fa; });
  const res = out.map(x => x.to < f0 ? x : fn(Object.assign({}, x, { from: ch.mapPos(x.from, 1), to: ch.mapPos(x.to, -1) })));
  delete out._prev;
  res._prev = out;
  return res;
};
// a code block's source after a change inside its body (the slice + indent strip of Ed.cbFences)
Ed.blkCbSrc = function (doc, x) {
  const l0 = doc.lineAt(x.from).number, l1 = doc.lineAt(x.to).number;
  let src = l1 - 1 > l0 ? doc.sliceString(doc.line(l0 + 1).from, doc.line(l1 - 1).to) : "";
  if (x.ind) src = src.split("\n").map(s => s.replace(new RegExp("^[ \\t]{0," + x.ind + "}"), "")).join("\n");
  x.src = src;
  return x;
};
Ed.blkAdvance = function (tr) {
  if (!tr.docChanged || Ed._blkTr === tr) return;
  Ed._blkTr = tr;
  const a = tr.startState.doc, b = tr.state.doc, ch = tr.changes;
  const co = Ed._coDoc === a, tb = Ed._tbDoc === a, cb = Ed._cbDoc === a, fr = Ed._frDoc === a;
  if (Ed._cbMmDoc === a) {   // "mermaid" can only appear or vanish where the text changed
    const has = (d, x, y) => d.sliceString(Math.max(0, x - 6), Math.min(d.length, y + 6)).includes("mermaid");
    let ok = true;
    ch.iterChanges((fa, ta, fb, tb2) => { if (ok && (Ed._cbMmOut ? has(a, fa, ta) : has(b, fb, tb2))) ok = false; });
    if (ok) Ed._cbMmDoc = b;
  }
  if (!co && !tb && !cb && !fr) return;
  const T = [];   // per change: the touched line numbers and texts, old (la..lb, o) and new (ma..mb, n)
  let big = false;
  ch.iterChanges((fa, ta, fb, tb2) => {
    if (big) return;
    const la = a.lineAt(fa).number, lb = a.lineAt(ta).number, ma = b.lineAt(fb).number, mb = b.lineAt(tb2).number;
    if (lb - la > 64 || mb - ma > 64) { big = true; return; }   // a paste / big replace: rescan
    const o = [], n = [];
    for (let i = la; i <= lb; i++) o.push(a.line(i).text);
    for (let i = ma; i <= mb; i++) n.push(b.line(i).text);
    T.push({ fb, tb: tb2, la, lb, ma, mb, o, n });
  });
  if (big) return;
  const all = f => T.every(c => c.o.every(f) && c.n.every(f));
  if (co && all(Ed.blkCo)) { Ed._coOut = Ed.blkMove(Ed._coOut, ch, x => x); Ed._coDoc = b; }
  if (tb && all(Ed.blkTb)) {
    Ed._tbOut = Ed.blkMove(Ed._tbOut, ch, x => { const d = b.lineAt(x.from).number - x.l0; if (d) { x.l0 += d; x.lines = x.lines.map(k => k + d); } return x; });
    Ed._tbDoc = b;
  }
  if (!all(Ed.blkFe)) return;
  // #474: equal signatures = the same li step for ANY entering li; else (a blank line typed into, the
  // flatkeys key on line 2) compare the step for the li actually entering the one change
  const liSame = c => {
    if (Ed.blkLiSig(c.o) === Ed.blkLiSig(c.n)) return true;
    if (T.length !== 1) return false;
    const li = Ed.blkLiIn(a, c.la);
    return li !== undefined && Ed.blkLiRun(c.o, li) === Ed.blkLiRun(c.n, li);
  };
  if (cb && T.every(liSame)) {
    Ed._cbOut = Ed.blkMove(Ed._cbOut, ch, x => T.some(c => c.fb <= x.to && c.tb >= x.from) ? Ed.blkCbSrc(b, x) : x);
    Ed._cbDoc = b;
  }
  if (fr) {
    if (T.every(c => c.lb - c.la === c.mb - c.ma)) Ed._frDoc = b;   // no line moved: the same rows
    else if (T.length === 1) {
      const c = T[0], d = (c.mb - c.ma) - (c.lb - c.la), S = Ed._frOut, N = new Set();
      for (const k of S) if (k < c.la) N.add(k); else if (k > c.lb) N.add(k + d);
      if (S.has(c.la)) for (let k = c.ma; k <= c.mb; k++) N.add(k);   // the change sits in a fence body
      Ed._frOut = N; Ed._frDoc = b;
    }
  }
};
/* a block field's update without a build: null, or {d, last}. The DecorationSet a build would make:
   same context key (ctx), the very same blocks (a caret move) or the ones Ed.blkAdvance moved from
   those of the last build, no block whose source changed, and no block that flipped between touched
   by the selection (its source shows) and untouched (its widget). */
Ed.blkKeep = function (d, tr, last, ctx, scan) {
  Ed.blkAdvance(tr);
  if (!last || last.doc !== tr.startState.doc) return null;
  const c = ctx(tr.state);
  if (c !== last.ctx) return null;
  const nl = { doc: tr.state.doc, ctx: c, blocks: null };
  if (c !== "off") {
    const B = scan(tr.state.doc), P = last.blocks;
    if (!P || (B !== P && B._prev !== P) || B.length !== P.length) return null;
    const s0 = tr.startState.selection.ranges, s1 = tr.state.selection.ranges;
    const hit = (s, x) => s.some(r => r.from <= x.to && r.to >= x.from);
    for (let i = 0; i < B.length; i++) {
      const x = P[i], y = B[i];
      if (x !== y && x.src !== y.src) return null;
      if (hit(s0, x) !== hit(s1, y)) return null;
    }
    nl.blocks = B;
  }
  Ed.blkN.keep++;
  return { d: tr.docChanged ? d.map(tr.changes) : d, last: nl };
};
// [blk:co,tb,cb,mm,fr|build,keep] full doc scans per scanner, block-field builds and keeps since start
Ed.blkTok = () => { /*#census*/const n = Ed.blkN; return " [blk:" + [n.co, n.tb, n.cb, n.mm, n.fr].join(",") + "|" + n.build + "," + n.keep + "]"; /*#/census*/return ""; };
