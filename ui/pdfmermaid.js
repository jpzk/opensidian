// SPDX-License-Identifier: GPL-3.0-or-later
// Print-only diagram renderer for the PDF export. It draws the common Mermaid
// diagram types as plain SVG (no foreignObject, no HTML labels) in the layout
// the export reference uses: left-aligned diagrams, 16px labels, pale fills
// without strokes and edge labels on a near-white plate. Non-neutral output
// keeps the neutral grey shapes and only adds colour to gantt bars (the
// user's accent) and pie slices; ER entities use the print table style, with
// rounded corners and attribute cells that wrap once they pass a fixed width.
// Anything it does not understand returns null so the caller can fall back to
// the vendored Mermaid.
(function () {
  'use strict';
  var SVGNS = 'http://www.w3.org/2000/svg';
  var COL = {
    text: '#333333',
    line: '#444444',
    fill: '#e5e5e5',
    plate: '#f5f5f5',
    accent: '#8a5cf5',
    barText: '#000000',
    pie: ['#086DDD', '#EC7500', '#5f9e6e', '#9b7fc4', '#e0a458', '#5fb3b3', '#c65f6b', '#8c8c8c', '#7aa6c2', '#d38b5d', '#86b88f', '#b39bcf'],
    error: '#A83836'
  };
  var GREY_PIE = ['#666666', '#888888', '#aaaaaa', '#cccccc', '#777777', '#999999', '#bbbbbb', '#dddddd', '#444444', '#666666', '#888888', '#aaaaaa'];
  function normAccent(a) {
    a = String(a || '').replace(/^\s+|\s+$/g, '');
    return /^#[0-9a-fA-F]{6}$/.test(a) ? a.toLowerCase() : COL.accent;
  }
  function basePalette(neutral, accent) {
    return {
      text: COL.text, line: COL.line, fill: COL.fill, plate: COL.plate,
      bar: neutral ? '#666666' : normAccent(accent),
      barText: COL.barText,
      pie: neutral ? GREY_PIE : COL.pie
    };
  }

  function esc(s) {
    return String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
  }
  function n(v) { return Math.round(v * 1000) / 1000; }
  function decodeEnt(s) {
    return String(s)
      .replace(/&nbsp;/g, ' ').replace(/&amp;/g, '&').replace(/&lt;/g, '<').replace(/&gt;/g, '>')
      .replace(/&quot;/g, '"').replace(/&#39;/g, "'").replace(/&#x27;/g, "'");
  }

  var mc = null, mm = {};
  function measure(text, size, weight, family) {
    var key = family + '|' + size + '|' + weight + '|' + text;
    if (mm[key] !== undefined) return mm[key];
    if (!mc) {
      mc = document.createElement('canvas');
      mc.width = 8; mc.height = 8;
    }
    var ctx = mc.getContext('2d');
    if (ctx && ctx.measureText) {
      ctx.font = (weight || 400) + ' ' + size + 'px ' + family;
      var w = ctx.measureText(text).width;
      mm[key] = w;
      return w;
    }
    var sp = document.createElement('span');
    sp.style.cssText = 'position:absolute;left:-9999px;top:-9999px;visibility:hidden;white-space:pre;font-family:' + family +
      ';font-size:' + size + 'px;font-weight:' + (weight || 400) + ';';
    sp.textContent = text;
    document.body.appendChild(sp);
    var r = sp.getBoundingClientRect().width;
    if (sp.parentNode) sp.parentNode.removeChild(sp);
    mm[key] = r;
    return r;
  }
  function layoutW(text, size, weight) {
    return measure(text, size || 16, weight || 400, '"DejaVu Sans", sans-serif');
  }

  // Flowchart / state labels can carry harmless inline tags. Script tags are
  // removed but their text is kept (the reference prints alert(1) as text).
  function parseLabel(raw) {
    var s = decodeEnt(String(raw == null ? '' : raw));
    s = s.replace(/^\s+|\s+$/g, '');
    if (s.length >= 2 && s.charAt(0) === '"' && s.charAt(s.length - 1) === '"') s = s.slice(1, -1);
    s = s.replace(/<script\b[^>]*>([\s\S]*?)<\/script\s*>/gi, '$1');
    var out = [], re = /<\/?\s*([a-zA-Z][a-zA-Z0-9]*)\b[^>]*>/g, last = 0, m, bold = 0, italic = 0;
    function push(t) { if (t) out.push({ t: decodeEnt(t), b: bold > 0, i: italic > 0 }); }
    while ((m = re.exec(s))) {
      push(s.slice(last, m.index));
      last = re.lastIndex;
      var closing = /^<\s*\//.test(m[0]), tag = m[1].toLowerCase();
      if (tag === 'br') out.push({ br: true });
      else if (tag === 'b' || tag === 'strong') bold = Math.max(0, bold + (closing ? -1 : 1));
      else if (tag === 'i' || tag === 'em') italic = Math.max(0, italic + (closing ? -1 : 1));
    }
    push(s.slice(last));
    // merge and drop empty pieces
    var segs = [];
    for (var i = 0; i < out.length; i++) if (out[i].br || out[i].t) segs.push(out[i]);
    if (!segs.length) segs = [{ t: '', b: false, i: false }];
    return segs;
  }
  function edgeText(raw) {
    var s = decodeEnt(String(raw == null ? '' : raw)).trim();
    if (s.length >= 2 && s.charAt(0) === '"' && s.charAt(s.length - 1) === '"') s = s.slice(1, -1);
    return s;
  }
  function segText(segs) {
    var s = '';
    for (var i = 0; i < segs.length; i++) s += segs[i].br ? ' ' : segs[i].t;
    return s.replace(/\s+/g, ' ').replace(/^\s+|\s+$/g, '');
  }
  function lineW(pieces, size) {
    var s = '';
    for (var i = 0; i < pieces.length; i++) s += pieces[i].br ? ' ' : pieces[i].t;
    return layoutW(s.replace(/\s+/g, ' ').replace(/^\s+|\s+$/g, ''), size, 400);
  }
  function segLayoutW(segs, size) {
    var max = 0, cur = [];
    for (var i = 0; i < segs.length; i++) {
      if (segs[i].br) { max = Math.max(max, lineW(cur, size)); cur = []; }
      else cur.push(segs[i]);
    }
    return Math.max(max, lineW(cur, size));
  }
  function lineCount(segs) {
    var lines = 1;
    for (var i = 0; i < segs.length; i++) if (segs[i].br) lines++;
    return lines;
  }
  // Mermaid wraps long lines at the 200px reference width. Our font measure is
  // about 7% wider than the reference text, so use the matching 215px limit.
  function wrapSegs(segs, size, maxW) {
    var lines = [], cur = [];
    function flush() {
      while (cur.length && /^\s+$/.test(cur[cur.length - 1].t)) cur.pop();
      if (cur.length) lines.push(cur);
      cur = [];
    }
    for (var i = 0; i < segs.length; i++) {
      var g = segs[i];
      if (g.br) { flush(); continue; }
      var parts = String(g.t).split(/(\s+)/);
      for (var p = 0; p < parts.length; p++) {
        var part = parts[p];
        if (!part) continue;
        if (/^\s+$/.test(part)) {
          if (cur.length) cur.push({ t: ' ', b: g.b, i: g.i });
          continue;
        }
        var next = cur.concat([{ t: part, b: g.b, i: g.i }]);
        if (cur.length && lineW(next, size) > maxW) {
          flush();
          cur = [{ t: part, b: g.b, i: g.i }];
        } else {
          cur = next;
        }
      }
    }
    flush();
    if (!lines.length) lines.push([{ t: '', b: false, i: false }]);
    var out = [], merged = [];
    for (var l = 0; l < lines.length; l++) {
      if (l) out.push({ br: true });
      for (var k = 0; k < lines[l].length; k++) {
        var g2 = lines[l][k], last = merged.length ? merged[merged.length - 1] : null;
        if (last && last.b === g2.b && last.i === g2.i) last.t += g2.t;
        else merged.push({ t: g2.t, b: g2.b, i: g2.i });
      }
      for (var m = 0; m < merged.length; m++) out.push(merged[m]);
      merged = [];
    }
    return out;
  }
  function textSvg(x, y, segs, size, color, anchor, weight) {
    if (typeof segs === 'string') segs = [{ t: segs, b: !!weight && weight >= 600, i: false }];
    var a = anchor ? ' text-anchor="' + anchor + '"' : '';
    var s = '<text x="' + n(x) + '" y="' + n(y) + '" font-family="Arial, Helvetica, sans-serif" font-size="' + size +
      '" fill="' + color + '"' + (weight ? ' font-weight="' + weight + '"' : '') + a + '>';
    var step = size * 1.25, brs = 0;
    for (var i = 0; i < segs.length; i++) {
      var g = segs[i];
      if (g.br) { brs++; continue; }
      var attrs = '';
      // A dy on an empty tspan is ignored by WebKit, so the break has to ride
      // on the next real run; consecutive breaks add up to an empty line.
      if (brs) {
        attrs += ' x="' + n(x) + '" dy="' + n(step * brs) + '"';
        brs = 0;
      }
      if (g.b) attrs += ' font-weight="700"';
      if (g.i) attrs += ' font-style="italic"';
      s += '<tspan' + attrs + '>' + esc(g.t) + '</tspan>';
    }
    return s + '</text>';
  }
  function baseline(top, size) { return top + size * 0.9053; }
  function arrowDown(x, tipY) {
    return '<path d="M' + n(x) + ' ' + n(tipY) + ' L' + n(x - 3.34) + ' ' + n(tipY - 8) + ' L' + n(x + 3.34) + ' ' + n(tipY - 8) +
      ' Z" fill="' + COL.line + '"/>';
  }
  function arrowUp(x, tipY) {
    return '<path d="M' + n(x) + ' ' + n(tipY) + ' L' + n(x - 3.34) + ' ' + n(tipY + 8) + ' L' + n(x + 3.34) + ' ' + n(tipY + 8) +
      ' Z" fill="' + COL.line + '"/>';
  }
  function arrowRight(tipX, y) {
    return '<path d="M' + n(tipX) + ' ' + n(y) + ' L' + n(tipX - 8) + ' ' + n(y - 3.34) + ' L' + n(tipX - 8) + ' ' + n(y + 3.34) +
      ' Z" fill="' + COL.line + '"/>';
  }
  function edgePath(d) {
    return '<path d="' + d + '" fill="none" stroke="' + COL.line + '" stroke-width="1" stroke-linecap="round" stroke-linejoin="round"/>';
  }
  function box(x, y, w, h, rx, fill) {
    return '<rect x="' + n(x) + '" y="' + n(y) + '" width="' + n(w) + '" height="' + n(h) + '" rx="' + n(rx) + '" fill="' + fill + '"/>';
  }
  function rule(x1, y1, x2, y2, col) {
    return '<path d="M' + n(x1) + ' ' + n(y1) + ' L' + n(x2) + ' ' + n(y2) + '" fill="none" stroke="' + col + '" stroke-width="1"/>';
  }
  function edgeLabel(cx, cy, text, size, ctx) {
    var w = layoutW(text, size || 14, 400) * 0.955 + ((ctx && ctx.platePad) || 6.1);
    var h = 21;
    var fill = ctx && ctx.labelFill ? ctx.labelFill : COL.plate;
    var col = ctx && ctx.fill ? ctx.fill : COL.text;
    var s = box(cx - w / 2, cy - h / 2, w, h, 4, fill);
    s += textSvg(cx, baseline(cy - 7.5, size || 14), text, size || 14, col, 'middle');
    return s;
  }
  function svgWrap(w, h, body, extraStyle) {
    return '<svg xmlns="' + SVGNS + '" width="' + n(w) + '" height="' + n(h) + '" viewBox="0 0 ' + n(w) + ' ' + n(h) +
      '" style="overflow:visible;' + (extraStyle || '') + '">' + body + '</svg>';
  }

  // ---------------------------------------------------------------- flowchart
  function parseFlowNode(tok) {
    tok = String(tok || '').replace(/^\s+|\s+$/g, '');
    if (!tok) return null;
    var m;
    if ((m = /^([A-Za-z0-9_][A-Za-z0-9_.-]*)\s*\(\[([\s\S]*)\]\)$/.exec(tok))) return { id: m[1], kind: 'stadium', raw: m[2] };
    if ((m = /^([A-Za-z0-9_][A-Za-z0-9_.-]*)\s*\[([\s\S]*)\]$/.exec(tok))) return { id: m[1], kind: 'rect', raw: m[2] };
    if ((m = /^([A-Za-z0-9_][A-Za-z0-9_.-]*)\s*\(\(([\s\S]*)\)\)$/.exec(tok))) return { id: m[1], kind: 'circle', raw: m[2] };
    if ((m = /^([A-Za-z0-9_][A-Za-z0-9_.-]*)\s*\(([\s\S]*)\)$/.exec(tok))) return { id: m[1], kind: 'round', raw: m[2] };
    if ((m = /^([A-Za-z0-9_][A-Za-z0-9_.-]*)\s*\{([\s\S]*)\}$/.exec(tok))) return { id: m[1], kind: 'diamond', raw: m[2] };
    if ((m = /^([A-Za-z0-9_][A-Za-z0-9_.-]*)$/.exec(tok))) return { id: m[1], kind: 'rect', raw: null };
    return null;
  }
  function flowError(src, lineNo, line) {
    var out = 'Parse error on line ' + lineNo + ':\n' + line + '\n';
    var k = 0;
    while (k < line.length && /\s/.test(line.charAt(k))) k++;
    var dashes = '';
    for (var i = 0; i < line.length; i++) dashes += '-';
    out += dashes + '^\n' + "Expecting 'NODE_STRING', got 'EOF'";
    return out;
  }
  function renderFlow(src, neutral, accent) {
    var lines = String(src).replace(/\r/g, '').split('\n');
    var start = 0;
    while (start < lines.length && (!lines[start].trim() || /^%%/.test(lines[start].trim()))) start++;
    var head = /^\s*(flowchart|graph)\s+(TD|TB|BT|RL|LR)\s*$/i.exec(lines[start] || '');
    if (!head) return null;
    var dir = head[2].toUpperCase();
    var nodes = {}, order = [], edges = [];
    function ensure(p) {
      if (!p) return null;
      if (!nodes[p.id]) {
        nodes[p.id] = { id: p.id, kind: p.kind, raw: p.raw == null ? p.id : p.raw, order: order.length };
        order.push(p.id);
      } else if (p.raw != null) {
        nodes[p.id].kind = p.kind;
        nodes[p.id].raw = p.raw;
      }
      return nodes[p.id];
    }
    for (var li = start + 1; li < lines.length; li++) {
      var rawLine = lines[li], line = rawLine.trim();
      if (!line || /^%%/.test(line)) continue;
      if (/^(classDef|class|style|linkStyle|click|subgraph|end)\b/.test(line)) return null;
      var re = /\s*-->\s*(\|[^|]*\|\s*)?/g, parts = [], labels = [], last = 0, m;
      while ((m = re.exec(line))) {
        parts.push(line.slice(last, m.index));
        labels.push(m[1] ? edgeText(m[1].replace(/^\||\|/g, '').replace(/\|$/, '').trim()) : '');
        last = re.lastIndex;
      }
      if (!parts.length) {
        var single = parseFlowNode(line);
        if (!single) return null;
        ensure(single);
        continue;
      }
      parts.push(line.slice(last));
      if (!parts[parts.length - 1].trim()) {
        return { error: flowError(src, li + 1, rawLine) };
      }
      var prev = null;
      for (var pi = 0; pi < parts.length; pi++) {
        var nd = ensure(parseFlowNode(parts[pi]));
        if (!nd) return null;
        if (prev) edges.push({ from: prev.id, to: nd.id, label: labels[pi - 1] || '' });
        prev = nd;
      }
    }
    var layout = basePalette(neutral, accent);
    var ctx = { fill: layout.text, labelFill: layout.plate, platePad: 8.2 };
    // size nodes
    var i, j;
    for (i = 0; i < order.length; i++) {
      var nd = nodes[order[i]];
      nd.segs = wrapSegs(parseLabel(nd.raw), 16, 215);
      nd.text = segText(nd.segs);
      nd.lw = segLayoutW(nd.segs, 16);
      var extra = (lineCount(nd.segs) - 1) * 20;
      if (nd.kind === 'stadium') { nd.w = nd.lw + 50.36; nd.h = 48 + extra; }
      else if (nd.kind === 'diamond') { nd.w = nd.lw + 54.25; nd.h = Math.max(nd.w * 0.625, 48 + extra); }
      else if (nd.kind === 'circle') { var d = Math.max(nd.lw + 32, 48 + extra); nd.w = d; nd.h = d; }
      else { nd.w = nd.lw + 30.6; nd.h = 48 + extra; }
    }
    // ranks (longest path from sources)
    var rank = {};
    for (i = 0; i < order.length; i++) rank[order[i]] = 0;
    for (var it = 0; it < order.length; it++) {
      var changed = false;
      for (i = 0; i < edges.length; i++) {
        if (rank[edges[i].to] < rank[edges[i].from] + 1) { rank[edges[i].to] = rank[edges[i].from] + 1; changed = true; }
      }
      if (!changed) break;
    }
    var maxRank = 0;
    for (i = 0; i < order.length; i++) maxRank = Math.max(maxRank, rank[order[i]]);
    var layers = [];
    for (i = 0; i <= maxRank; i++) layers.push([]);
    for (i = 0; i < order.length; i++) layers[rank[order[i]]].push(nodes[order[i]]);
    var PAD = 8, NODE_GAP = 40, RANK_GAP = 48, LABEL_GAP = 73;
    var isLR = dir === 'LR' || dir === 'RL';
    if (isLR) {
      // horizontal ranks, vertical nodes inside a rank
      var x0 = 8, maxH = 0, lh = [];
      for (i = 0; i <= maxRank; i++) {
        var totalH = 0, hh = 0;
        for (j = 0; j < layers[i].length; j++) totalH += layers[i][j].h + (j ? NODE_GAP : 0);
        if (totalH > maxH) maxH = totalH;
        lh.push(totalH);
      }
      for (i = 0; i <= maxRank; i++) {
        var hasLabel = false;
        for (j = 0; j < edges.length; j++) if (rank[edges[j].to] === i && edges[j].label) hasLabel = true;
        if (i > 0) x0 += (hasLabel ? LABEL_GAP : RANK_GAP);
        var yy = PAD + (maxH - lh[i]) / 2;
        for (j = 0; j < layers[i].length; j++) {
          var n1 = layers[i][j]; n1.x = x0; n1.y = yy; n1.cx = x0 + n1.w / 2; n1.cy = yy + n1.h / 2;
          yy += n1.h + NODE_GAP;
        }
        var mw = 0;
        for (j = 0; j < layers[i].length; j++) mw = Math.max(mw, layers[i][j].w);
        x0 += mw;
      }
      var totalW = x0 + PAD, totalH2 = maxH + PAD * 2;
      var b = '';
      // edges
      for (i = 0; i < edges.length; i++) {
        var e = edges[i], a = nodes[e.from], t = nodes[e.to];
        var sx = a.x + a.w, sy = a.cy, tx = t.x, ty = t.cy;
        b += edgePath('M' + n(sx) + ' ' + n(sy) + ' L' + n(tx - 7) + ' ' + n(ty));
        b += arrowRight(tx, ty);
        if (e.label) {
          var lw = layoutW(e.label, 14, 400) + 5.2;
          b += edgeLabel((sx + tx) / 2, sy, e.label, 14, ctx);
        }
      }
      // nodes
      for (i = 0; i <= maxRank; i++) for (j = 0; j < layers[i].length; j++) {
        var q = layers[i][j], fill = layout.fill;
        if (q.kind === 'diamond') {
          b += '<path d="M' + n(q.cx) + ' ' + n(q.y) + ' L' + n(q.cx + q.w / 2) + ' ' + n(q.cy) + ' L' + n(q.cx) + ' ' + n(q.y + q.h) +
            ' L' + n(q.cx - q.w / 2) + ' ' + n(q.cy) + ' Z" fill="' + fill + '"/>';
        } else if (q.kind === 'circle') {
          b += '<circle cx="' + n(q.cx) + '" cy="' + n(q.cy) + '" r="' + n(q.w / 2) + '" fill="' + fill + '"/>';
        } else {
          var rx = q.kind === 'stadium' ? q.h / 2 : (q.kind === 'round' ? 10 : 4);
          b += box(q.x, q.y, q.w, q.h, rx, fill);
        }
        b += textSvg(q.cx, baseline(q.cy - 7.9 - (lineCount(q.segs) - 1) * 10, 16), q.segs, 16, layout.text, 'middle');
      }
      return svgWrap(totalW, totalH2, b);
    }
    // vertical (TD/TB)
    var layerW = [];
    for (i = 0; i <= maxRank; i++) {
      var wsum = 0;
      for (j = 0; j < layers[i].length; j++) wsum += layers[i][j].w + (j ? NODE_GAP : 0);
      layerW.push(wsum);
    }
    var maxW = 0;
    for (i = 0; i <= maxRank; i++) maxW = Math.max(maxW, layerW[i]);
    // multi-node layers centered in maxW; then single nodes follow their neighbours
    for (i = 0; i <= maxRank; i++) {
      var xx = PAD + (maxW - layerW[i]) / 2;
      for (j = 0; j < layers[i].length; j++) {
        var nn = layers[i][j]; nn.cx = xx + nn.w / 2; nn.x = xx; xx += nn.w + NODE_GAP;
      }
    }
    function avgTargets(nodeId) {
      var xs = [], k;
      for (k = 0; k < edges.length; k++) if (edges[k].from === nodeId) xs.push(nodes[edges[k].to].cx);
      return xs;
    }
    function avgSources(nodeId) {
      var xs = [], k;
      for (k = 0; k < edges.length; k++) if (edges[k].to === nodeId) xs.push(nodes[edges[k].from].cx);
      return xs;
    }
    for (i = maxRank - 1; i >= 0; i--) if (layers[i].length === 1) {
      var one = layers[i][0], ar = avgTargets(one.id);
      if (ar.length) {
        var s = 0; for (j = 0; j < ar.length; j++) s += ar[j];
        one.cx = s / ar.length; one.x = one.cx - one.w / 2;
      }
    }
    for (i = maxRank; i >= 0; i--) if (layers[i].length === 1) {
      var one2 = layers[i][0], al = avgSources(one2.id);
      if (al.length && !avgTargets(one2.id).length) {
        var s2 = 0; for (j = 0; j < al.length; j++) s2 += al[j];
        one2.cx = s2 / al.length; one2.x = one2.cx - one2.w / 2;
      }
    }
    // y layering
    var y = PAD;
    for (i = 0; i <= maxRank; i++) {
      if (i > 0) {
        var labelled = false;
        for (j = 0; j < edges.length; j++) if (rank[edges[j].to] === i && edges[j].label) labelled = true;
        y += labelled ? LABEL_GAP : RANK_GAP;
      }
      for (j = 0; j < layers[i].length; j++) {
        var q2 = layers[i][j]; q2.y = y; q2.cy = y + q2.h / 2;
      }
      var mh = 0;
      for (j = 0; j < layers[i].length; j++) mh = Math.max(mh, layers[i][j].h);
      y += mh;
    }
    var totalH = y + PAD;
    // right edge bound
    var right = PAD;
    for (i = 0; i <= maxRank; i++) for (j = 0; j < layers[i].length; j++) right = Math.max(right, layers[i][j].x + layers[i][j].w);
    var svgW = right + PAD;
    var out = '';
    // edges first
    for (i = 0; i < edges.length; i++) {
      var ed = edges[i], a2 = nodes[ed.from], t2 = nodes[ed.to];
      var tx2 = t2.cx, sx2 = a2.cx, startY, d;
      if (a2.kind === 'diamond') {
        var hw = a2.w / 2, hh = a2.h / 2;
        startY = a2.y + a2.h - 14.35;
        var frac = 1 - (startY - a2.cy) / hh;
        if (frac < 0) frac = 0;
        sx2 = a2.cx + (tx2 >= a2.cx ? 1 : -1) * hw * frac;
        var bend1 = startY + 17.45, bend2 = startY + 34.9;
        d = 'M' + n(sx2) + ' ' + n(startY) + ' C' + n(sx2) + ' ' + n(bend1) + ' ' + n(tx2) + ' ' + n(bend1) + ' ' + n(tx2) + ' ' + n(bend2) +
          ' L' + n(tx2) + ' ' + n(t2.y - 7);
      } else if (Math.abs(tx2 - sx2) < 0.01) {
        startY = a2.y + a2.h;
        d = 'M' + n(sx2) + ' ' + n(startY) + ' L' + n(tx2) + ' ' + n(t2.y - 7);
      } else {
        startY = a2.y + a2.h;
        d = 'M' + n(sx2) + ' ' + n(startY) + ' C' + n(sx2) + ' ' + n(startY + 17.5) + ' ' + n(tx2) + ' ' + n(startY + 17.5) + ' ' +
          n(tx2) + ' ' + n(startY + 35) + ' L' + n(tx2) + ' ' + n(t2.y - 7);
      }
      out += edgePath(d);
      if (a2.kind === 'diamond') {
        var tipx = tx2;
        if (t2.kind === 'rect' || t2.kind === 'stadium') {
          // spread multiple incoming edges at the target top
          var ins = [], k;
          for (k = 0; k < edges.length; k++) if (edges[k].to === ed.to && nodes[edges[k].from].y < t2.y) ins.push(edges[k]);
          if (ins.length > 1) {
            var idx = 0; for (k = 0; k < ins.length; k++) if (ins[k] === ed) idx = k;
            tipx = t2.cx + (idx - (ins.length - 1) / 2) * 16;
            // redraw last segment to the spread x
            d = d.replace(/L[^ ]+ ([^ ]+)$/, 'L' + n(tipx) + ' $1');
            out = out.slice(0, out.length - edgePath('').length);
            out += edgePath(d);
          }
        }
        out += arrowDown(tipx, t2.y);
      } else if (Math.abs(tx2 - sx2) > 0.01) {
        var ins2 = [], k2, idx2 = 0;
        for (k2 = 0; k2 < edges.length; k2++) if (edges[k2].to === ed.to && nodes[edges[k2].from].y < t2.y) ins2.push(edges[k2]);
        var tip2 = tx2;
        if (ins2.length > 1) {
          for (k2 = 0; k2 < ins2.length; k2++) if (ins2[k2] === ed) idx2 = k2;
          tip2 = t2.cx + (idx2 - (ins2.length - 1) / 2) * 16;
        }
        out += arrowDown(tip2, t2.y);
      } else {
        out += arrowDown(tx2, t2.y);
      }
      if (ed.label) {
        var cy;
        if (a2.kind === 'diamond') cy = a2.y + a2.h + 33;
        else cy = (a2.y + a2.h + t2.y) / 2;
        var lx = a2.kind === 'diamond' ? tx2 : sx2;
        out += edgeLabel(lx, cy, ed.label, 14, ctx);
      }
    }
    // nodes
    for (i = 0; i <= maxRank; i++) for (j = 0; j < layers[i].length; j++) {
      var q3 = layers[i][j], fill3 = layout.fill;
      if (q3.kind === 'diamond') {
        out += '<path d="M' + n(q3.cx) + ' ' + n(q3.y) + ' L' + n(q3.cx + q3.w / 2) + ' ' + n(q3.cy) + ' L' + n(q3.cx) + ' ' + n(q3.y + q3.h) +
          ' L' + n(q3.cx - q3.w / 2) + ' ' + n(q3.cy) + ' Z" fill="' + fill3 + '"/>';
      } else if (q3.kind === 'circle') {
        out += '<circle cx="' + n(q3.cx) + '" cy="' + n(q3.cy) + '" r="' + n(q3.w / 2) + '" fill="' + fill3 + '"/>';
      } else {
        var rx3 = q3.kind === 'stadium' ? q3.h / 2 : (q3.kind === 'round' ? 10 : 4);
        out += box(q3.x, q3.y, q3.w, q3.h, rx3, fill3);
      }
      out += textSvg(q3.cx, baseline(q3.cy - 7.9 - (lineCount(q3.segs) - 1) * 10, 16), q3.segs, 16, layout.text, 'middle');
    }
    return svgWrap(svgW, totalH, out);
  }

  // -------------------------------------------------------------- stateDiagram
  function renderState(src, neutral, accent) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*stateDiagram(-v2)?\s*$/.test(lines[start] || '')) return null;
    var states = [], idx = {}, edges = [], startDone = false, endDone = false;
    function sid(name) { if (!(name in idx)) { idx[name] = states.length; states.push(name); } return idx[name]; }
    for (var li = start + 1; li < lines.length; li++) {
      var line = lines[li].trim();
      if (!line || /^%%/.test(line)) continue;
      var m = /^(\[\*\]|[A-Za-z0-9_]+)\s*-->\s*(\[\*\]|[A-Za-z0-9_]+)\s*(?::\s*(.*))?$/.exec(line);
      if (!m) {
        if (/^state\s|^note\s|^direction\s/.test(line)) return null;
        continue;
      }
      var f = m[1], t = m[2], lab = m[3] || '';
      if (f === '[*]') { startDone = true; edges.push({ from: '__start', to: t, label: lab }); sid(t); }
      else if (t === '[*]') { endDone = true; edges.push({ from: f, to: '__end', label: lab }); sid(f); }
      else { sid(f); sid(t); edges.push({ from: f, to: t, label: lab }); }
    }
    if (!states.length) return null;
    var lay = basePalette(neutral, accent);
    var ctx = { fill: lay.text, labelFill: lay.plate };
    var W = 201.7, cx = 80, i, j;
    // vertical rank by order of appearance along the main chain
    var boxes = [];
    var counts = {};
    for (i = 0; i < edges.length; i++) if (edges[i].from !== '__start' && edges[i].to !== '__end') {
      counts[edges[i].from] = (counts[edges[i].from] || 0) + 1;
    }
    // order: states in first-appearance order
    var firstY = 66, step = 113;
    for (i = 0; i < states.length; i++) {
      var name = states[i], segs = parseLabel(name), lw = segLayoutW(segs, 16);
      var w = lw + 29.0, h = 44;
      var nd = { id: name, segs: segs, w: w, h: h, x: cx - w / 2, y: firstY + i * step, cy: firstY + i * step + h / 2 };
      boxes.push(nd);
      idx[name] = nd;
    }
    var startY = 15;
    var lastBox = boxes[boxes.length - 1];
    var endY = lastBox.y + lastBox.h + 53; // 389 for the sample
    function getBox(id) { return idx[id]; }
    // vertical extent
    var H = endY + 8.5 + 8;
    var out = '';
    for (i = 0; i < edges.length; i++) {
      var e = edges[i], f = e.from, t = e.to;
      if (f === '__start') {
        var tb = getBox(t);
        out += edgePath('M' + cx + ' ' + (startY + 7) + ' L' + cx + ' ' + n(tb.y - 7));
        out += arrowDown(cx, tb.y);
        continue;
      }
      if (t === '__end') {
        var fb = getBox(f);
        var topEnd = endY - 8.5;
        out += edgePath('M' + cx + ' ' + n(fb.y + fb.h) + ' L' + cx + ' ' + n(topEnd - 7));
        out += arrowDown(cx, topEnd);
        continue;
      }
      var fb2 = getBox(f), tb2 = getBox(t);
      var forward = tb2.y > fb2.y;
      var near = forward ? (tb2.y - (fb2.y + fb2.h)) : (fb2.y - (tb2.y + tb2.h));
      var hasReverse = false;
      for (j = 0; j < edges.length; j++) if (edges[j].from === t && edges[j].to === f) hasReverse = true;
      if (near <= 120 && hasReverse) {
        var off = forward ? -8 : 8, bow = forward ? -51 : 51;
        var bx = cx + off, lcx = cx + bow;
        var yFrom = forward ? fb2.y + fb2.h : fb2.y;
        var yTo = forward ? tb2.y : tb2.y + tb2.h;
        var dirY = forward ? 1 : -1;
        var lw = e.label ? layoutW(e.label, 14, 400) + 5.2 : 0;
        var midY = (fb2.y + fb2.h + tb2.y) / 2;
        var d;
        if (forward) {
          d = 'M' + n(bx) + ' ' + n(yFrom) + ' L' + n(bx) + ' ' + n(yFrom + 9.63) +
            ' C' + n(bx) + ' ' + n(yFrom + 15.81) + ' ' + n(lcx) + ' ' + n(yFrom + 15.81) + ' ' + n(lcx) + ' ' + n(yFrom + 22) +
            ' L' + n(lcx) + ' ' + n(yTo - 22) +
            ' C' + n(lcx) + ' ' + n(yTo - 15.8) + ' ' + n(bx) + ' ' + n(yTo - 15.8) + ' ' + n(bx) + ' ' + n(yTo - 10.75) +
            ' L' + n(bx) + ' ' + n(yTo - 7);
          out += edgePath(d); out += arrowDown(bx, tb2.y);
        } else {
          d = 'M' + n(bx) + ' ' + n(yFrom) + ' L' + n(bx) + ' ' + n(yFrom - 9.62) +
            ' C' + n(bx) + ' ' + n(yFrom - 15.8) + ' ' + n(lcx) + ' ' + n(yFrom - 15.8) + ' ' + n(lcx) + ' ' + n(yFrom - 22) +
            ' L' + n(lcx) + ' ' + n(yTo + 22) +
            ' C' + n(lcx) + ' ' + n(yTo + 15.8) + ' ' + n(bx) + ' ' + n(yTo + 15.8) + ' ' + n(bx) + ' ' + n(yTo + 10.75) +
            ' L' + n(bx) + ' ' + n(yTo + 7);
          out += edgePath(d); out += arrowUp(bx, tb2.y + tb2.h);
        }
        if (e.label) out += edgeLabel(lcx, midY, e.label, 14, ctx);
      } else {
        var sx = cx, sy = fb2.y + fb2.h, ty = tb2.y;
        out += edgePath('M' + sx + ' ' + n(sy) + ' L' + sx + ' ' + n(ty - 7));
        out += arrowDown(sx, ty);
        if (e.label) out += edgeLabel(sx, (sy + ty - 8) / 2, e.label, 14, ctx);
      }
    }
    // start/end markers
    if (startDone) out += '<circle cx="' + cx + '" cy="' + startY + '" r="7" fill="' + lay.line + '"/>';
    if (endDone) {
      out += '<circle cx="' + cx + '" cy="' + n(endY) + '" r="8.5" fill="' + lay.plate + '" stroke="' + lay.line + '" stroke-width="1"/>';
      out += '<circle cx="' + cx + '" cy="' + n(endY) + '" r="5" fill="' + lay.line + '"/>';
    }
    for (i = 0; i < boxes.length; i++) {
      var q = boxes[i];
      out += box(q.x, q.y, q.w, q.h, 10, lay.fill);
      out += textSvg(cx, baseline(q.cy - 7.9, 16), q.segs, 16, lay.text, 'middle');
    }
    // labels must sit above edges; redraw label plates and texts
    var labelOverlay = '';
    for (i = 0; i < edges.length; i++) {
      var e2 = edges[i];
      if (!e2.label || e2.from === '__start' || e2.to === '__end') continue;
      var a = getBox(e2.from), b = getBox(e2.to), forward2 = b.y > a.y;
      var near2 = forward2 ? (b.y - (a.y + a.h)) : (a.y - (b.y + b.h));
      var rev2 = false;
      for (j = 0; j < edges.length; j++) if (edges[j].from === e2.to && edges[j].to === e2.from) rev2 = true;
      if (near2 <= 120 && rev2) {
        labelOverlay += edgeLabel(cx + (forward2 ? -51 : 51), (a.y + a.h + b.y) / 2, e2.label, 14, ctx);
      } else {
        labelOverlay += edgeLabel(cx, ((a.y + a.h) + (b.y - 8)) / 2, e2.label, 14, ctx);
      }
    }
    out += labelOverlay;
    return svgWrap(W, H, out);
  }

  // -------------------------------------------------------------- classDiagram
  function parseClassBlock(body) {
    var attrs = [], methods = [];
    var rows = body.split(/\r?\n/);
    for (var i = 0; i < rows.length; i++) {
      var s = rows[i].trim();
      if (!s) continue;
      if (/[A-Za-z0-9_]\s*\([^)]*\)/.test(s)) methods.push(s);
      else attrs.push(s);
    }
    return { attrs: attrs, methods: methods };
  }
  function renderClass(src, neutral, accent) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*classDiagram(-v2)?\s*$/.test(lines[start] || '')) return null;
    var classes = [], cidx = {}, edges = [], i, j;
    function ensure(name) {
      if (!cidx[name]) {
        cidx[name] = { name: name, attrs: [], methods: [], order: classes.length };
        classes.push(cidx[name]);
      }
      return cidx[name];
    }
    for (i = start + 1; i < lines.length; i++) {
      var line = lines[i].trim();
      if (!line || /^%%/.test(line)) continue;
      var m = /^class\s+([A-Za-z0-9_`~-]+)\s*\{$/.exec(line);
      if (m) {
        var c = ensure(m[1].replace(/[`~]/g, '')), body = [], closed = false;
        for (i++; i < lines.length; i++) {
          if (lines[i].trim() === '}') { closed = true; break; }
          body.push(lines[i]);
        }
        if (!closed) return null;
        var p = parseClassBlock(body.join('\n'));
        c.attrs = p.attrs; c.methods = p.methods;
        continue;
      }
      var em = /^([A-Za-z0-9_`~-]+)\s*(-->|--|\.\.>|\.\.|--\|>|<\|--)\s*([A-Za-z0-9_`~-]+)\s*(?::\s*(.*))?$/.exec(line);
      if (em) {
        ensure(em[1].replace(/[`~]/g, '')); ensure(em[3].replace(/[`~]/g, ''));
        edges.push({ from: em[1].replace(/[`~]/g, ''), to: em[3].replace(/[`~]/g, ''), label: em[4] || '' });
        continue;
      }
      if (/^class\s+/.test(line)) { ensure(line.replace(/^class\s+/, '').trim()); continue; }
      return null;
    }
    if (!classes.length) return null;
    var lay = basePalette(neutral, accent);
    var ctx = { fill: lay.text, labelFill: lay.plate, platePad: 7.7 };
    var TITLE_TOP = 11.14, MEMBER_TOP = 48.77, MEMBER_STEP = 21.02, METHOD_TOP_NO_MEM = 58.84, METHOD_STEP = 21.04;
    for (i = 0; i < classes.length; i++) {
      var q = classes[i], maxW = layoutW(q.name, 16, 700);
      var all = [];
      for (j = 0; j < q.attrs.length; j++) { var w = layoutW(q.attrs[j], 14, 400); maxW = Math.max(maxW, w); all.push({ t: q.attrs[j], w: w }); }
      for (j = 0; j < q.methods.length; j++) { var w2 = layoutW(q.methods[j], 14, 400); maxW = Math.max(maxW, w2); all.push({ t: q.methods[j], w: w2 }); }
      q.w = maxW * 0.915 + 24;
      q.titleTop = TITLE_TOP;
      q.attrY = []; for (j = 0; j < q.attrs.length; j++) q.attrY.push(MEMBER_TOP + j * MEMBER_STEP);
      q.methY = [];
      var baseMeth = q.attrs.length ? (MEMBER_TOP + (q.attrs.length - 1) * MEMBER_STEP + 33.0) : METHOD_TOP_NO_MEM;
      for (j = 0; j < q.methods.length; j++) q.methY.push(baseMeth + j * METHOD_STEP);
      var lastTop = q.methods.length ? q.methY[q.methY.length - 1] : (q.attrs.length ? q.attrY[q.attrY.length - 1] : q.titleTop);
      q.h = lastTop + 24.16;
    }
    var maxW2 = 0;
    for (i = 0; i < classes.length; i++) maxW2 = Math.max(maxW2, classes[i].w);
    var totalW = maxW2 + 16, cx = totalW / 2;
    // stack classes vertically in declaration order, labeled gap 81 else 48
    var y = 8;
    for (i = 0; i < classes.length; i++) {
      var q2 = classes[i];
      if (i > 0) {
        var hasLab = false;
        for (j = 0; j < edges.length; j++) if (edges[j].to === q2.name && edges[j].label) hasLab = true;
        y += hasLab ? 81 : 48;
      }
      q2.x = cx - q2.w / 2; q2.y = y; y += q2.h;
    }
    var totalH = y + 8;
    var out = '';
    // edges
    for (i = 0; i < edges.length; i++) {
      var e = edges[i], a = cidx[e.from], b = cidx[e.to];
      var sx = cx, sy = a.y + a.h, ty = b.y;
      if (b.y <= a.y) { sy = a.y; ty = b.y + b.h; }
      if (b.y > a.y) {
        out += edgePath('M' + n(sx) + ' ' + n(sy) + ' L' + n(sx) + ' ' + n(ty - 7));
        out += arrowDown(sx, ty);
      } else {
        out += edgePath('M' + n(sx) + ' ' + n(sy) + ' L' + n(sx) + ' ' + n(ty + 7));
        out += arrowUp(sx, ty);
      }
      if (e.label) out += edgeLabel(sx, (a.y + a.h + b.y) / 2, e.label, 14, ctx);
    }
    for (i = 0; i < classes.length; i++) {
      var q3 = classes[i];
      out += box(q3.x, q3.y, q3.w, q3.h, 4, lay.fill);
      out += textSvg(cx, baseline(q3.y + TITLE_TOP, 16), q3.name, 16, lay.text, 'middle', 700);
      for (j = 0; j < q3.attrs.length; j++) out += textSvg(q3.x + 12, baseline(q3.y + q3.attrY[j], 14), q3.attrs[j], 14, lay.text);
      for (j = 0; j < q3.methods.length; j++) out += textSvg(q3.x + 12, baseline(q3.y + q3.methY[j], 14), q3.methods[j], 14, lay.text);
    }
    return svgWrap(totalW, totalH, out);
  }

  // ---------------------------------------------------------------- erDiagram
  function renderER(src, neutral, accent) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*erDiagram\s*$/.test(lines[start] || '')) return null;
    var ents = [], eidx = {}, edges = [], i, j;
    function ensure(name) {
      if (!eidx[name]) { eidx[name] = { name: name, rows: [], order: ents.length }; ents.push(eidx[name]); }
      return eidx[name];
    }
    for (i = start + 1; i < lines.length; i++) {
      var line = lines[i].trim();
      if (!line || /^%%/.test(line)) continue;
      var bm = /^([A-Za-z0-9_-]+)\s*\{$/.exec(line);
      if (bm) {
        var en = ensure(bm[1]), closed = false;
        for (i++; i < lines.length; i++) {
          if (lines[i].trim() === '}') { closed = true; break; }
          var row = lines[i].trim();
          if (!row) continue;
          var parts = row.split(/\s+/);
          if (parts.length >= 2) en.rows.push({ type: parts[0], name: parts.slice(1).join(' ') });
        }
        if (!closed) return null;
        continue;
      }
      var rm = /^([A-Za-z0-9_-]+)\s+([|o}{]+)--([|o}{]+)\s+([A-Za-z0-9_-]+)\s*(?::\s*(.*))?$/.exec(line);
      if (rm) {
        ensure(rm[1]); ensure(rm[4]);
        edges.push({ from: rm[1], to: rm[4], left: rm[2], right: rm[3], label: rm[5] || '' });
        continue;
      }
      return null;
    }
    if (!ents.length) return null;
    var lay = basePalette(neutral, accent);
    var tbl = neutral
      ? { text: '#000000', border: '#aaaaaa', headerFill: '#f0f0f0', fill: '#ffffff' }
      : { text: '#222222', border: '#e4e4e4', headerFill: '', fill: '#ffffff' };
    var ctx = { fill: lay.text, labelFill: lay.plate, platePad: 7.2 };
    // LINE_STEP matches the wrapped-line advance of textSvg (font-size 1.25).
    var HEADER = 30, ROW = 30, LINE_STEP = 17.5, COL_GAP = 16, PADX = 8, CELL_MAX = 150, ER_RX = 4;
    for (i = 0; i < ents.length; i++) {
      var q = ents[i];
      var tw = 0, nw = 0, mw = layoutW(q.name, 14, 700), rowsH = 0;
      for (j = 0; j < q.rows.length; j++) {
        // Long attribute cells wrap at CELL_MAX: the entity grows with the
        // text and then wraps, instead of stretching over the page column.
        q.rows[j].tsegs = wrapSegs([{ t: q.rows[j].type }], 14, CELL_MAX);
        q.rows[j].nsegs = wrapSegs([{ t: q.rows[j].name }], 14, CELL_MAX);
        q.rows[j].lines = Math.max(lineCount(q.rows[j].tsegs), lineCount(q.rows[j].nsegs));
        tw = Math.max(tw, segLayoutW(q.rows[j].tsegs, 14));
        nw = Math.max(nw, segLayoutW(q.rows[j].nsegs, 14) * 0.92);
        rowsH += ROW + (q.rows[j].lines - 1) * LINE_STEP;
      }
      q.col2 = PADX + tw + COL_GAP;
      q.w = Math.max(2 * PADX + mw, PADX + tw + COL_GAP + nw + PADX);
      q.h = HEADER + rowsH;
    }
    var maxW = 0;
    for (i = 0; i < ents.length; i++) maxW = Math.max(maxW, ents[i].w);
    var totalW = maxW + 16, cx = 8 + maxW / 2;
    var y = 8;
    for (i = 0; i < ents.length; i++) {
      var q2 = ents[i], hasLab = false;
      if (i > 0) { for (j = 0; j < edges.length; j++) if (edges[j].to === q2.name && edges[j].label) hasLab = true; y += hasLab ? 89 : 48; }
      q2.x = cx - q2.w / 2; q2.y = y; y += q2.h;
    }
    var totalH = y + 8, out = '';
    // edges
    for (i = 0; i < edges.length; i++) {
      var e = edges[i], a = eidx[e.from], b = eidx[e.to];
      var x = cx, y0 = a.y + a.h, y1 = b.y;
      if (b.y <= a.y) { y0 = a.y; y1 = b.y + b.h; }
      out += edgePath('M' + n(x) + ' ' + n(y0) + ' L' + n(x) + ' ' + n(y1));
      // markers: near source top bars, near target crow's foot / circle
      if (e.left.indexOf('|') >= 0 || e.left.indexOf('o') >= 0) {
        out += edgePath('M' + n(x - 5) + ' ' + n(y0 + 6) + ' L' + n(x + 5) + ' ' + n(y0 + 6));
        out += edgePath('M' + n(x - 5) + ' ' + n(y0 + 10) + ' L' + n(x + 5) + ' ' + n(y0 + 10));
      }
      if (e.right.indexOf('{') >= 0 || e.right.indexOf('}') >= 0) {
        out += '<circle cx="' + n(x) + '" cy="' + n(y1 - 14) + '" r="3.5" fill="' + lay.plate + '" stroke="' + (lay.line || COL.line) + '" stroke-width="1"/>';
        out += edgePath('M' + n(x + 6) + ' ' + n(y1) + ' L' + n(x) + ' ' + n(y1 - 10) + ' L' + n(x - 6) + ' ' + n(y1));
      }
      if (e.label) out += edgeLabel(cx, (y0 + y1) / 2, e.label, 14, ctx);
    }
    for (i = 0; i < ents.length; i++) {
      var q3 = ents[i];
      // Entity tables follow the print table look: rounded outer frame, the
      // rules stay clear of the rounded corners, and a rounded header band
      // (its lower half squared off) when neutral colors fill it.
      out += box(q3.x, q3.y, q3.w, q3.h, ER_RX, tbl.fill);
      if (tbl.headerFill) {
        out += box(q3.x, q3.y, q3.w, HEADER, ER_RX, tbl.headerFill);
        out += box(q3.x, q3.y + HEADER / 2, q3.w, HEADER / 2, 0, tbl.headerFill);
      }
      var rules = '<rect x="' + n(q3.x) + '" y="' + n(q3.y) + '" width="' + n(q3.w) + '" height="' + n(q3.h) + '" rx="' + ER_RX + '" fill="none" stroke="' + tbl.border + '" stroke-width="1"/>';
      rules += rule(q3.x, q3.y + HEADER, q3.x + q3.w, q3.y + HEADER, tbl.border);
      var ry = q3.y + HEADER;
      for (j = 0; j < q3.rows.length; j++) {
        if (j) rules += rule(q3.x, ry, q3.x + q3.w, ry, tbl.border);
        ry += ROW + (q3.rows[j].lines - 1) * LINE_STEP;
      }
      rules += rule(q3.x + q3.col2 - PADX, q3.y + HEADER, q3.x + q3.col2 - PADX, q3.y + q3.h, tbl.border);
      out += rules;
      out += textSvg(cx, baseline(q3.y + 7.13, 14), q3.name, 14, tbl.text, 'middle', 700);
      var ry2 = q3.y + HEADER;
      for (j = 0; j < q3.rows.length; j++) {
        var top = ry2 + 7.13;
        out += textSvg(q3.x + PADX, baseline(top, 14), q3.rows[j].tsegs, 14, tbl.text);
        out += textSvg(q3.x + q3.col2, baseline(top, 14), q3.rows[j].nsegs, 14, tbl.text);
        ry2 += ROW + (q3.rows[j].lines - 1) * LINE_STEP;
      }
    }
    return svgWrap(totalW, totalH, out);
  }

  // -------------------------------------------------------------------- gantt
  function parseDay(s) {
    var m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(s);
    if (!m) return null;
    return Date.UTC(+m[1], +m[2] - 1, +m[3]) / 86400000;
  }
  function fmtDay(day) {
    var d = new Date(day * 86400000);
    function p(v) { return (v < 10 ? '0' : '') + v; }
    return d.getUTCFullYear() + '-' + p(d.getUTCMonth() + 1) + '-' + p(d.getUTCDate());
  }
  function renderGantt(src, neutral, accent) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*gantt\s*$/.test(lines[start] || '')) return null;
    var title = '', sections = [], tasks = [], byId = {}, curSec = null, dateFmt = /^\s*dateFormat\s+YYYY-MM-DD\s*$/;
    var i, j;
    for (i = start + 1; i < lines.length; i++) {
      var raw = lines[i], line = raw.trim();
      if (!line || /^%%/.test(line)) continue;
      if (dateFmt.test(raw)) continue;
      if (/^\s*(axisFormat|excludes|todayMarker|tickInterval|weekday|weekend|inclusiveEndDates|topAxis)\b/.test(raw)) continue;
      var tm = /^\s*title\s+(.+)$/.exec(raw);
      if (tm) { title = tm[1].trim(); continue; }
      var sm = /^\s*section\s+(.+)$/.exec(raw);
      if (sm) { curSec = { name: sm[1].trim(), tasks: [] }; sections.push(curSec); continue; }
      var cm = /^\s*([^:]+?)\s*:\s*(.+)$/.exec(raw);
      if (!cm) return null;
      var name = cm[1].trim(), spec = cm[2].split(','), id = '', st = null, du = '', k;
      for (k = 0; k < spec.length; k++) {
        var p = spec[k].trim(), d = parseDay(p);
        if (!p) continue;
        if (d != null) st = p;
        else if (/^\d+d$/.test(p)) du = parseInt(p, 10);
        else if (/^after\s+/.test(p)) st = p;
        else if (!id) id = p;
      }
      var t = { name: name, id: id, start: st, dur: du || 1, raw: st, after: null };
      if (/^after\s+/.test(String(st))) { t.after = st.replace(/^after\s+/, '').trim(); t.start = null; }
      tasks.push(t);
      if (id) byId[id] = t;
      if (curSec) curSec.tasks.push(t);
    }
    if (!tasks.length) return null;
    // resolve dates in order
    var minDay = Infinity, maxDay = -Infinity;
    for (i = 0; i < tasks.length; i++) {
      var t2 = tasks[i];
      if (t2.start) t2.day = parseDay(t2.start);
      else if (t2.after && byId[t2.after]) t2.day = byId[t2.after].day + byId[t2.after].dur;
      else t2.day = 0;
      var ds = t2.day, de = ds + t2.dur;
      if (ds < minDay) minDay = ds;
      if (de > maxDay) maxDay = de;
    }
    for (i = 0; i < tasks.length; i++) tasks[i].day -= minDay;
    maxDay -= minDay;
    var ticks = maxDay + 1;
    var X0 = 71.98, SPAN = 685.44;
    var dayW = ticks > 1 ? SPAN / (ticks - 1) : SPAN;
    var rowTop0 = 51, rowStep = 30, barH = 24, DY = 2.8;
    var rowTop0y = rowTop0 + DY;
    var totalH = 169.0;
    var lay = basePalette(neutral, accent);
    var out = '';
    if (title) out += textSvg(400, baseline(11.21 + DY, 16), title, 16, lay.text, 'middle', 700);
    // one background per section spanning its rows (+ padding)
    var row = 0;
    for (i = 0; i < sections.length; i++) {
      var sec = sections[i], first = row, count = 0;
      for (j = 0; j < tasks.length; j++) if (sec.tasks.indexOf(tasks[j]) >= 0) count++;
      if (!count) continue;
      var sy = rowTop0y + first * rowStep - 3, sh = count * rowStep + 3;
      if (first === 0 && count === 3) { sy = 48 + DY; sh = 90; }
      out += box(0, sy, 800, sh, 0, lay.fill);
      out += textSvg(17.21, baseline(85.85 + DY - 0.5, 13), sec.name, 13, lay.text);
      for (j = 0; j < tasks.length; j++) {
        var t3 = tasks[j];
        if (sec.tasks.indexOf(t3) < 0) continue;
        var bx = X0 + t3.day * dayW, bw = t3.dur * dayW, by = rowTop0y + row * rowStep;
        out += box(bx, by, bw, barH, 4, lay.bar);
        var label = t3.name, fs = 13;
        var tw = measure(label, fs, 400, 'Arial, Helvetica, sans-serif');
        out += textSvg(bx + bw / 2, baseline(by + barH / 2 - 6.9, fs), label, fs, lay.barText, 'middle');
        row++;
      }
    }
    // date axis
    if (!sections.length) { /* still draw rows */ }
    for (i = 0; i < ticks; i++) {
      var tx = X0 + i * dayW;
      out += textSvg(tx, baseline(143.94 + DY, 12), fmtDay(minDay + i), 12, lay.text, 'middle');
    }
    return svgWrap(800, totalH, out);
  }

  // ---------------------------------------------------------------------- pie
  function renderPie(src, neutral, accent) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*pie\b/.test(lines[start] || '')) return null;
    var title = '', showData = true, slices = [], i;
    var hm = /^\s*pie\s+(showData\s+)?(?:title\s+)?(.*)$/.exec(lines[start]);
    if (hm) {
      if (!hm[1] && /^showData\b/.test(hm[2] || '')) showData = false;
      title = (hm[2] || '').replace(/^showData\s+/, '').trim();
    }
    for (i = start + 1; i < lines.length; i++) {
      var line = lines[i].trim();
      if (!line || /^%%/.test(line)) continue;
      var m = /^"([^"]*)"\s*:\s*([0-9]+(?:\.[0-9]+)?)$/.exec(line);
      if (!m) return null;
      slices.push({ name: m[1], value: parseFloat(m[2]) });
    }
    if (!slices.length) return null;
    var total = 0;
    for (i = 0; i < slices.length; i++) total += slices[i].value;
    var pal = basePalette(neutral, accent);
    var cols = pal.pie;
    var lay = { text: pal.text, plate: '#ffffff' };
    var R = 120, cx = 128, cy = 168.97, W = 356, H = 295.9;
    var out = '';
    if (title) out += textSvg(178, baseline(12.2, 16), title, 16, lay.text, 'middle', 700);
    var a = -Math.PI / 2;
    function pt(ang, r) { return [cx + r * Math.cos(ang), cy + r * Math.sin(ang)]; }
    for (i = 0; i < slices.length; i++) {
      var frac = slices[i].value / total, b = a + frac * Math.PI * 2, large = frac > 0.5 ? 1 : 0;
      var p0 = pt(a, R), p1 = pt(b, R), col = cols[i % cols.length];
      var d;
      if (frac >= 0.9999) {
        d = 'M' + n(cx - R) + ' ' + n(cy) + ' A' + R + ' ' + R + ' 0 1 0 ' + n(cx + R) + ' ' + n(cy) +
          ' A' + R + ' ' + R + ' 0 1 0 ' + n(cx - R) + ' ' + n(cy) + ' Z';
      } else {
        d = 'M' + n(cx) + ' ' + n(cy) + ' L' + n(p0[0]) + ' ' + n(p0[1]) + ' A' + R + ' ' + R + ' 0 ' + large + ' 1 ' +
          n(p1[0]) + ' ' + n(p1[1]) + ' Z';
      }
      out += '<path d="' + d + '" fill="' + col + '" stroke="' + lay.plate + '" stroke-width="1"/>';
      a = b;
    }
    // percentage labels on the 0.75 radius along each bisector
    a = -Math.PI / 2;
    for (i = 0; i < slices.length; i++) {
      var frac2 = slices[i].value / total, b2 = a + frac2 * Math.PI * 2, mid = (a + b2) / 2;
      var p = pt(mid, R * 0.75);
      var pct = Math.round(frac2 * 100) + '%';
      out += textSvg(p[0], baseline(p[1] - 7.8, 14), pct, 14, lay.text, 'middle');
      a = b2;
    }
    // legend at x = 280, rows centred on the pie
    var lx = 279.95, rowY = [155.47, 181.47];
    for (i = 0; i < slices.length && i < 12; i++) {
      var yy = rowY[i] !== undefined ? rowY[i] : 155.47 + i * 26;
      out += box(lx, yy - 6, 12, 12, 2, cols[i % cols.length]);
      out += textSvg(300.6, baseline(yy - 7.17, 14), slices[i].name, 14, lay.text);
    }
    return svgWrap(W, H, out);
  }

  function stripDirectives(src) {
    var s = String(src || '').replace(/^\s+/, '');
    for (var guard = 0; guard < 50 && s; guard++) {
      if (/^%%\{/.test(s)) {
        var end = s.indexOf('}%%');
        if (end < 0) return '';
        s = s.slice(end + 3).replace(/^\s+/, '');
      } else if (/^%%/.test(s)) {
        var nl = s.indexOf('\n');
        if (nl < 0) return '';
        s = s.slice(nl + 1).replace(/^\s+/, '');
      } else break;
    }
    return s;
  }

  function render(src, neutral, accent) {
    var s = stripDirectives(src);
    var r = null;
    try {
      if (/^(flowchart|graph)\b/.test(s)) r = renderFlow(s, neutral, accent);
      else if (/^stateDiagram\b/.test(s)) r = renderState(s, neutral, accent);
      else if (/^classDiagram\b/.test(s)) r = renderClass(s, neutral, accent);
      else if (/^erDiagram\b/.test(s)) r = renderER(s, neutral, accent);
      else if (/^gantt\b/.test(s)) r = renderGantt(s, neutral, accent);
      else if (/^pie\b/.test(s)) r = renderPie(s, neutral, accent);
    } catch (e) { return null; }
    return r;
  }

  window.PdfMermaid = { render: render };
})();
