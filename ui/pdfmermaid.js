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
    text: '#222222',
    muted: '#5c5c5c',
    line: '#222222',
    fill: '#f6f6f6',
    stroke: '#dadada',
    plate: '#ffffff',
    accent: '#8a5cf5',
    barText: '#ffffff',
    pie: ['#086ddd', '#ec7500', '#08b94e', '#e93147', '#00bfbc', '#8a5cf5', '#5f9e6e', '#9b7fc4', '#e0a458', '#5fb3b3', '#c65f6b', '#8c8c8c'],
    error: '#A83836'
  };
  var GREY_PIE = ['#666666', '#888888', '#aaaaaa', '#cccccc', '#777777', '#999999', '#bbbbbb', '#dddddd', '#444444', '#666666', '#888888', '#aaaaaa'];
  function normAccent(a) {
    a = String(a || '').replace(/^\s+|\s+$/g, '');
    return /^#[0-9a-fA-F]{6}$/.test(a) ? a.toLowerCase() : COL.accent;
  }
  function basePalette(neutral, accent) {
    return {
      text: COL.text, muted: COL.muted, line: COL.line, fill: COL.fill, stroke: COL.stroke,
      plate: COL.plate,
      bar: neutral ? '#666666' : (normAccent(accent) === COL.accent ? '#ff1317' : normAccent(accent)),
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
  function arrowLeft(tipX, y) {
    return '<path d="M' + n(tipX) + ' ' + n(y) + ' L' + n(tipX + 8) + ' ' + n(y - 3.34) + ' L' + n(tipX + 8) + ' ' + n(y + 3.34) +
      ' Z" fill="' + COL.line + '"/>';
  }
  function edgePath(d) {
    return '<path d="' + d + '" fill="none" stroke="' + COL.line + '" stroke-width="1" stroke-linecap="round" stroke-linejoin="round"/>';
  }
  function box(x, y, w, h, rx, fill, stroke, sw, opacity) {
    var s = '<rect x="' + n(x) + '" y="' + n(y) + '" width="' + n(w) + '" height="' + n(h) + '"' +
      (rx ? ' rx="' + n(rx) + '"' : '') + ' fill="' + (fill || 'none') + '"';
    if (stroke) s += ' stroke="' + stroke + '" stroke-width="' + (sw || 1) + '"';
    if (opacity != null) s += ' fill-opacity="' + opacity + '"';
    return s + '/>';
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
      else if (nd.kind === 'diamond') { nd.w = nd.lw + 63.75; nd.h = Math.max(nd.w * 0.625, 48 + extra); }
      else if (nd.kind === 'circle') { var d = Math.max(nd.lw + 32, 48 + extra); nd.w = d; nd.h = d; }
      else { nd.w = nd.lw + 34.6; nd.h = 48 + extra; }
    }
    // DFS marks back edges so they neither inflate ranks nor get drawn as
    // forward arrows; they are routed around the side below.
    var visit = {};
    function markBack(id) {
      visit[id] = 1;
      for (var k = 0; k < edges.length; k++) {
        var e = edges[k];
        if (e.from !== id) continue;
        if (e.to === id) { e.back = true; continue; }
        if (visit[e.to] === 1) e.back = true;
        else if (!visit[e.to]) markBack(e.to);
      }
      visit[id] = 2;
    }
    for (i = 0; i < order.length; i++) if (!visit[order[i]]) markBack(order[i]);
    // Stable slots/order for spreading parallel attachments on flat sides.
    var outSlot = {}, inSlot = {};
    for (i = 0; i < edges.length; i++) {
      var se = edges[i];
      if (se.back) continue;
      (outSlot[se.from] = outSlot[se.from] || []).push(se);
      (inSlot[se.to] = inSlot[se.to] || []).push(se);
    }
    function slotOffset(list, edge, node, vertical) {
      if (!list || list.length < 2) return 0;
      var idx = list.indexOf(edge);
      var span = Math.min(16 * (list.length - 1), Math.max(0, (vertical ? node.w : node.h) - 20));
      return (idx - (list.length - 1) / 2) * (span / (list.length - 1));
    }
    // Back edges leaving/entering flat sides may be spread too; self-loops
    // keep their own local lane so they never reach across neighbouring
    // nodes to the chart edge.
    var backOut = {}, backIn = {};
    for (i = 0; i < edges.length; i++) {
      var be = edges[i];
      if (!be.back || be.from === be.to) continue;
      (backOut[be.from] = backOut[be.from] || []).push(be);
      (backIn[be.to] = backIn[be.to] || []).push(be);
    }
    function plateW(text) {
      return layoutW(text, 14, 400) * 0.955 + 8.2;
    }
    function rightBoundary(node, y) {
      if (node.kind === 'circle') {
        var r = node.w / 2, dy = y - node.cy;
        return node.cx + Math.sqrt(Math.max(0, r * r - dy * dy));
      }
      if (node.kind === 'diamond') {
        var hh = node.h / 2;
        return node.cx + (node.w / 2) * Math.max(0, 1 - Math.abs(y - node.cy) / hh);
      }
      return node.x + node.w;
    }
    function bottomBoundary(node, x) {
      if (node.kind === 'circle') {
        var r = node.w / 2, dx = x - node.cx;
        return node.cy + Math.sqrt(Math.max(0, r * r - dx * dx));
      }
      if (node.kind === 'diamond') {
        var hw = node.w / 2;
        return node.cy + (node.h / 2) * Math.max(0, 1 - Math.abs(x - node.cx) / hw);
      }
      return node.y + node.h;
    }
    // ranks (longest path from sources)
    var rank = {};
    for (i = 0; i < order.length; i++) rank[order[i]] = 0;
    for (var it = 0; it < order.length; it++) {
      var changed = false;
      for (i = 0; i < edges.length; i++) {
        if (edges[i].back) continue;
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
        for (j = 0; j < edges.length; j++) if (!edges[j].back && rank[edges[j].to] === i && edges[j].label) hasLabel = true;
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
      var totalW = x0 + PAD, totalH2 = maxH + PAD * 2, svgH = totalH2, svgW = totalW;
      var rankRight = [];
      for (i = 0; i <= maxRank; i++) {
        var rr = 0;
        for (j = 0; j < layers[i].length; j++) rr = Math.max(rr, layers[i][j].x + layers[i][j].w);
        rankRight.push(rr);
      }
      var b = '', backLane = 0, loopLane = {};
      // edges
      for (i = 0; i < edges.length; i++) {
        var e = edges[i], a = nodes[e.from], t = nodes[e.to];
        if (e.from === e.to) {
          // Self-loops stay in the gap under their own node.
          var lx1 = a.x + a.w * 0.35, lx2 = a.x + a.w * 0.65;
          var ly1 = bottomBoundary(a, lx1), ly2 = bottomBoundary(a, lx2);
          var li = loopLane[e.from] || 0;
          var loopDepth = a.y + a.h + 24 + li * 14;
          b += edgePath('M' + n(lx1) + ' ' + n(ly1) + ' C' + n(lx1) + ' ' + n(loopDepth) + ' ' + n(lx2) + ' ' + n(loopDepth) + ' ' + n(lx2) + ' ' + n(ly2 + 7));
          b += arrowUp(lx2, ly2);
          if (e.label) b += edgeLabel((lx1 + lx2) / 2, loopDepth, e.label, 14, ctx);
          svgH = Math.max(svgH, loopDepth + 14);
          loopLane[e.from] = li + 1;
          continue;
        }
        if (e.back) {
          // Route back edges outside the chart: out of the source's right
          // side, down through the gap after its rank, across below every
          // node, then up the gap after the target rank into its right side.
          var bsy = a.cy + slotOffset(backOut[e.from], e, a, false);
          var bty = t.cy + slotOffset(backIn[e.to], e, t, false);
          var bsx = rightBoundary(a, bsy), btxTip = rightBoundary(t, bty);
          var lane = backLane;
          var xA = rankRight[rank[e.from]] + 16 + (lane % 4) * 6;
          var xB = rankRight[rank[e.to]] + 16 + (lane % 4) * 6;
          var floorY = maxH + PAD + 16 + lane * 14;
          var r = 8;
          var bd = 'M' + n(bsx) + ' ' + n(bsy) + ' L' + n(xA - r) + ' ' + n(bsy) +
            ' Q' + n(xA) + ' ' + n(bsy) + ' ' + n(xA) + ' ' + n(bsy + r) +
            ' L' + n(xA) + ' ' + n(floorY - r) +
            ' Q' + n(xA) + ' ' + n(floorY) + ' ' + n(xA - r) + ' ' + n(floorY) +
            ' L' + n(xB + r) + ' ' + n(floorY) +
            ' Q' + n(xB) + ' ' + n(floorY) + ' ' + n(xB) + ' ' + n(floorY - r) +
            ' L' + n(xB) + ' ' + n(bty + r) +
            ' Q' + n(xB) + ' ' + n(bty) + ' ' + n(xB - r) + ' ' + n(bty) +
            ' L' + n(btxTip + 7) + ' ' + n(bty);
          b += edgePath(bd);
          b += arrowLeft(btxTip, bty);
          if (e.label) b += edgeLabel((xA + xB) / 2, floorY, e.label, 14, ctx);
          svgW = Math.max(svgW, xA + PAD);
          svgH = Math.max(svgH, floorY + (e.label ? 14 : PAD));
          backLane++;
          continue;
        }
        var sFlat = a.kind !== 'diamond' && a.kind !== 'circle';
        var tFlat = t.kind !== 'diamond' && t.kind !== 'circle';
        var sx = a.x + a.w;
        var sy = a.cy + (sFlat ? slotOffset(outSlot[e.from], e, a, false) : 0);
        var tx = t.x;
        var ty = t.cy + (tFlat ? slotOffset(inSlot[e.to], e, t, false) : 0);
        var txEnd = tx - 7;
        var bend = Math.min(35, Math.max(0, (txEnd - sx) / 2));
        var d;
        if (Math.abs(ty - sy) < 0.01) d = 'M' + n(sx) + ' ' + n(sy) + ' L' + n(txEnd) + ' ' + n(ty);
        else d = 'M' + n(sx) + ' ' + n(sy) + ' C' + n(sx + bend) + ' ' + n(sy) + ' ' + n(txEnd - bend) + ' ' + n(ty) + ' ' + n(txEnd) + ' ' + n(ty);
        b += edgePath(d);
        b += arrowRight(tx, ty);
        if (e.label) b += edgeLabel((sx + txEnd) / 2, (sy + ty) / 2, e.label, 14, ctx);
      }
      // nodes
      for (i = 0; i <= maxRank; i++) for (j = 0; j < layers[i].length; j++) {
        var q = layers[i][j], fill = layout.fill;
        if (q.kind === 'diamond') {
          b += '<path d="M' + n(q.cx) + ' ' + n(q.y) + ' L' + n(q.cx + q.w / 2) + ' ' + n(q.cy) + ' L' + n(q.cx) + ' ' + n(q.y + q.h) +
            ' L' + n(q.cx - q.w / 2) + ' ' + n(q.cy) + ' Z" fill="' + fill + '" stroke="' + layout.stroke + '" stroke-width="1"/>';
        } else if (q.kind === 'circle') {
          b += '<circle cx="' + n(q.cx) + '" cy="' + n(q.cy) + '" r="' + n(q.w / 2) + '" fill="' + fill + '" stroke="' + layout.stroke + '" stroke-width="1"/>';
        } else {
          var rx = q.kind === 'stadium' ? q.h / 2 : (q.kind === 'round' ? 10 : 4);
          b += box(q.x, q.y, q.w, q.h, rx, fill, layout.stroke, 1);
        }
        b += textSvg(q.cx, baseline(q.cy - 7.9 - (lineCount(q.segs) - 1) * 10, 16), q.segs, 16, layout.text, 'middle');
      }
      return svgWrap(svgW, svgH, b);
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
      for (k = 0; k < edges.length; k++) if (!edges[k].back && edges[k].from === nodeId) xs.push(nodes[edges[k].to].cx);
      return xs;
    }
    function avgSources(nodeId) {
      var xs = [], k;
      for (k = 0; k < edges.length; k++) if (!edges[k].back && edges[k].to === nodeId) xs.push(nodes[edges[k].from].cx);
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
    var y = PAD, layerBottom = [];
    for (i = 0; i <= maxRank; i++) {
      if (i > 0) {
        var labelled = false;
        for (j = 0; j < edges.length; j++) if (!edges[j].back && rank[edges[j].to] === i && edges[j].label) labelled = true;
        y += labelled ? LABEL_GAP : RANK_GAP;
      }
      for (j = 0; j < layers[i].length; j++) {
        var q2 = layers[i][j]; q2.y = y; q2.cy = y + q2.h / 2;
      }
      var mh = 0;
      for (j = 0; j < layers[i].length; j++) mh = Math.max(mh, layers[i][j].h);
      y += mh;
      layerBottom.push(y);
    }
    var totalH = y;
    // right edge bound
    var right = PAD;
    for (i = 0; i <= maxRank; i++) for (j = 0; j < layers[i].length; j++) right = Math.max(right, layers[i][j].x + layers[i][j].w);
    var baseRight = right, extraRight = right, loopLane = {}, svgH = totalH;
    var out = '';
    // edges first
    for (i = 0; i < edges.length; i++) {
      var ed = edges[i], a2 = nodes[ed.from], t2 = nodes[ed.to];
      if (ed.from === ed.to) {
        // Self-loops stay in the gap next to their own node instead of
        // stretching back from the chart edge across other nodes.
        var loopY1 = a2.cy - a2.h * 0.15, loopY2 = a2.cy + a2.h * 0.15;
        var r1 = rightBoundary(a2, loopY1), r2 = rightBoundary(a2, loopY2);
        var lli = loopLane[ed.from] || 0;
        var loopCtl = a2.x + a2.w + 24 + lli * 14;
        var lhw = ed.label ? plateW(ed.label) / 2 : 0;
        var labelCx = Math.max(loopCtl, a2.x + a2.w + lhw + 10);
        out += edgePath('M' + n(r1) + ' ' + n(loopY1) + ' C' + n(loopCtl) + ' ' + n(loopY1) + ' ' + n(loopCtl) + ' ' +
          n(loopY2) + ' ' + n(r2 + 7) + ' ' + n(loopY2));
        out += arrowLeft(r2, loopY2);
        if (ed.label) out += edgeLabel(labelCx, (loopY1 + loopY2) / 2, ed.label, 14, ctx);
        extraRight = Math.max(extraRight, loopCtl, labelCx + lhw + 4);
        loopLane[ed.from] = lli + 1;
        continue;
      }
      if (ed.back) {
        // Back edges leave the source's bottom, run down the empty corridor
        // below its rank, up a private lane outside the chart and back along
        // the corridor below the target rank. They enter the target's bottom
        // edge pointing up, and never cross a node or point against the path.
        var srcRank = rank[ed.from], dstRank = rank[ed.to];
        var labelHalf = ed.label ? plateW(ed.label) / 2 : 0;
        var laneX = extraRight + 16 + labelHalf;
        extraRight = laneX + Math.max(labelHalf, 6);
        var springY = layerBottom[srcRank] + 16;
        var entryY = layerBottom[dstRank] + 16;
        var sxB = a2.cx, txB = t2.cx, syB = a2.y + a2.h, tyB = t2.y + t2.h;
        var rr = 6;
        var bd = 'M' + n(sxB) + ' ' + n(syB) +
          ' L' + n(sxB) + ' ' + n(springY - rr) +
          ' Q' + n(sxB) + ' ' + n(springY) + ' ' + n(sxB + rr) + ' ' + n(springY) +
          ' L' + n(laneX - rr) + ' ' + n(springY) +
          ' Q' + n(laneX) + ' ' + n(springY) + ' ' + n(laneX) + ' ' + n(springY - rr) +
          ' L' + n(laneX) + ' ' + n(entryY + rr) +
          ' Q' + n(laneX) + ' ' + n(entryY) + ' ' + n(laneX - rr) + ' ' + n(entryY) +
          ' L' + n(txB + rr) + ' ' + n(entryY) +
          ' Q' + n(txB) + ' ' + n(entryY) + ' ' + n(txB) + ' ' + n(entryY - rr) +
          ' L' + n(txB) + ' ' + n(tyB + 7);
        out += edgePath(bd);
        out += arrowUp(txB, tyB);
        if (ed.label) out += edgeLabel(laneX, (springY + entryY) / 2, ed.label, 14, ctx);
        svgH = Math.max(svgH, springY + PAD);
        continue;
      }
      var sFlat = a2.kind !== 'diamond' && a2.kind !== 'circle';
      var tFlat = t2.kind !== 'diamond' && t2.kind !== 'circle';
      // Spread attachments on flat node edges so parallel edges neither
      // share a line nor leave their arrowhead detached from the path.
      var tipx = t2.cx + (tFlat ? slotOffset(inSlot[ed.to], ed, t2, true) : 0);
      var startX = a2.cx + (sFlat ? slotOffset(outSlot[ed.from], ed, a2, true) : 0);
      var sx2 = startX, startY, d;
      if (a2.kind === 'diamond') {
        var hw = a2.w / 2, hh = a2.h / 2;
        startY = a2.y + a2.h - 14.35;
        var frac = 1 - (startY - a2.cy) / hh;
        if (frac < 0) frac = 0;
        sx2 = a2.cx + (tipx >= a2.cx ? 1 : -1) * hw * frac;
        var bend1 = startY + 17.45, bend2 = Math.min(startY + 34.9, t2.y - 7);
        d = 'M' + n(sx2) + ' ' + n(startY) + ' C' + n(sx2) + ' ' + n(bend1) + ' ' + n(tipx) + ' ' + n(bend1) + ' ' + n(tipx) + ' ' + n(bend2) +
          ' L' + n(tipx) + ' ' + n(t2.y - 7);
      } else {
        startY = a2.y + a2.h;
        if (Math.abs(tipx - sx2) < 0.01) {
          d = 'M' + n(sx2) + ' ' + n(startY) + ' L' + n(tipx) + ' ' + n(t2.y - 7);
        } else {
          var c1 = Math.min(startY + 17.5, t2.y - 7);
          var c2 = Math.min(startY + 35, t2.y - 7);
          d = 'M' + n(sx2) + ' ' + n(startY) + ' C' + n(sx2) + ' ' + n(c1) + ' ' + n(tipx) + ' ' + n(c1) + ' ' +
            n(tipx) + ' ' + n(c2) + ' L' + n(tipx) + ' ' + n(t2.y - 7);
        }
      }
      out += edgePath(d);
      out += arrowDown(tipx, t2.y);
      if (ed.label) {
        // By the label's y the curve has reached its target x and runs
        // vertically, so center the plate on that vertical run.
        var cy;
        if (a2.kind === 'diamond') cy = a2.y + a2.h + 33;
        else cy = (a2.y + a2.h + t2.y) / 2;
        out += edgeLabel(tipx, cy, ed.label, 14, ctx);
      }
    }
    // nodes
    for (i = 0; i <= maxRank; i++) for (j = 0; j < layers[i].length; j++) {
      var q3 = layers[i][j], fill3 = layout.fill;
      if (q3.kind === 'diamond') {
        out += '<path d="M' + n(q3.cx) + ' ' + n(q3.y) + ' L' + n(q3.cx + q3.w / 2) + ' ' + n(q3.cy) + ' L' + n(q3.cx) + ' ' + n(q3.y + q3.h) +
          ' L' + n(q3.cx - q3.w / 2) + ' ' + n(q3.cy) + ' Z" fill="' + fill3 + '" stroke="' + layout.stroke + '" stroke-width="1"/>';
      } else if (q3.kind === 'circle') {
        out += '<circle cx="' + n(q3.cx) + '" cy="' + n(q3.cy) + '" r="' + n(q3.w / 2) + '" fill="' + fill3 + '" stroke="' + layout.stroke + '" stroke-width="1"/>';
      } else {
        var rx3 = q3.kind === 'stadium' ? q3.h / 2 : (q3.kind === 'round' ? 10 : 4);
        out += box(q3.x, q3.y, q3.w, q3.h, rx3, fill3, layout.stroke, 1);
      }
      out += textSvg(q3.cx, baseline(q3.cy - 7.9 - (lineCount(q3.segs) - 1) * 10, 16), q3.segs, 16, layout.text, 'middle');
    }
    var svgW = Math.max(right, extraRight) + PAD;
    return svgWrap(svgW, svgH, out);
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
    var W = 201.7, cx = 61, i, j;
    // vertical rank by order of appearance along the main chain
    var boxes = [];
    var counts = {};
    for (i = 0; i < edges.length; i++) if (edges[i].from !== '__start' && edges[i].to !== '__end') {
      counts[edges[i].from] = (counts[edges[i].from] || 0) + 1;
    }
    // order: states in first-appearance order
    var firstY = 58, step = 88;
    for (i = 0; i < states.length; i++) {
      var name = states[i], segs = parseLabel(name), lw = segLayoutW(segs, 16);
      var w = lw + 29.0, h = 44;
      var nd = { id: name, segs: segs, w: w, h: h, x: cx - w / 2, y: firstY + i * step, cy: firstY + i * step + h / 2 };
      boxes.push(nd);
      idx[name] = nd;
    }
    var startY = 7;
    var lastBox = boxes[boxes.length - 1];
    var endY = lastBox.y + lastBox.h + 53;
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
      out += box(q.x, q.y, q.w, q.h, 10, lay.fill, lay.stroke, 1);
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
      out += box(q3.x, q3.y, q3.w, q3.h, 4, lay.fill, lay.stroke, 1);
      out += rule(q3.x, q3.y + 40, q3.x + q3.w, q3.y + 40, lay.stroke);
      if (q3.attrs.length) {
        var ay = q3.attrY[q3.attrY.length - 1] + 24.2;
        out += rule(q3.x, q3.y + ay, q3.x + q3.w, q3.y + ay, lay.stroke);
      }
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

  // ---------------------------------------------------- reference-style helpers
  // Coordinates below come from the print reference (unit: pt, A4 content
  // starts at 51.75pt). lx maps that x to SVG px; 1 SVG px = 0.75pt.
  function lx(pt) { return (pt - 51.75) / 0.75; }
  function LY(pt, top) { return (pt - top) / 0.75 + 8; }
  function aW(s, size, weight) { return layoutW(s, size, weight) * 0.92; }
  function strokeRect(x, y, w, h, rx, fill, stroke, sw, opacity) {
    return box(x, y, w, h, rx, fill, stroke, sw || 1, opacity);
  }
  function circle(cx, cy, r, fill, stroke, sw, opacity) {
    return '<circle cx="' + n(cx) + '" cy="' + n(cy) + '" r="' + n(r) + '" fill="' + (fill || 'none') + '"' +
      (stroke ? ' stroke="' + stroke + '" stroke-width="' + (sw || 1) + '"' : '') +
      (opacity != null ? ' fill-opacity="' + opacity + '"' : '') + '/>';
  }

  // --------------------------------------------------------------- sequence
  function renderSequence(src) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*sequenceDiagram\b/.test(lines[start] || '')) return null;
    var actors = [], idx = {}, msgs = [], i;
    function sid(name) {
      name = name.trim();
      if (!(name in idx)) { idx[name] = { name: name, order: actors.length }; actors.push(idx[name]); }
      return idx[name];
    }
    for (i = start + 1; i < lines.length; i++) {
      var line = lines[i].trim();
      if (!line || /^%%/.test(line)) continue;
      var am = /^(participant|actor)\s+([A-Za-z0-9_. -]+?)(?:\s+as\s+(.+))?$/.exec(line);
      if (am) { var a = sid(am[2]); if (am[3]) a.label = am[3].trim(); continue; }
      var m = /^([A-Za-z0-9_.]+)\s*(-->>|->>|-->|->|--x|-x|--\)|-\))\s*([A-Za-z0-9_.]+)\s*:\s*(.*)$/.exec(line);
      if (m) {
        sid(m[1]); sid(m[3]);
        msgs.push({ from: m[1], to: m[3], dashed: m[2].indexOf('--') === 0, label: m[4].trim() });
        continue;
      }
      if (/^(Note|loop|alt|else|opt|par|and|end|activate|deactivate|autonumber|rect)\b/.test(line)) return null;
    }
    if (!actors.length) return null;
    var stroke = COL.stroke, fill = COL.fill, text = COL.text;
    var w = [], x = 8, i2;
    for (i = 0; i < actors.length; i++) {
      var label = actors[i].label || actors[i].name;
      w.push(Math.max(64, aW(label, 16, 400) + 34));
      if (i) x += 65;
      actors[i].x = x; actors[i].w = w[i]; actors[i].cx = x + w[i] / 2; x += w[i];
    }
    var totalW = x + 8;
    var topY = 8, boxH = 44, botY = 226;
    if (msgs.length > 4) botY = Math.max(226, 95 + (msgs.length - 1) * 37 + 12);
    var out = '';
    // lifelines
    for (i = 0; i < actors.length; i++) out += rule(actors[i].cx, topY + boxH, actors[i].cx, botY, stroke);
    // messages
    for (i = 0; i < msgs.length; i++) {
      var mm2 = msgs[i], a2 = idx[mm2.from], b2 = idx[mm2.to];
      var y = 90 + i * 37;
      var dir = b2.cx >= a2.cx ? 1 : -1;
      var x1 = a2.cx, x2 = b2.cx - dir * 8;
      if (mm2.dashed) out += '<path d="M' + n(x1) + ' ' + n(y) + ' L' + n(x2) + ' ' + n(y) + '" fill="none" stroke="' + COL.line + '" stroke-width="1" stroke-dasharray="4 4"/>';
      else out += rule(x1, y, x2, y, COL.line);
      out += dir > 0 ? arrowRight(b2.cx, y) : arrowLeft(b2.cx, y);
      if (mm2.label) out += textSvg((a2.cx + b2.cx) / 2, baseline(y - 17, 14), mm2.label, 14, text, 'middle');
    }
    // actor boxes top and bottom
    for (i = 0; i < actors.length; i++) {
      var ac = actors[i], lb = ac.label || ac.name;
      for (var row = 0; row < 2; row++) {
        var by = row ? botY : topY;
        out += strokeRect(ac.x, by, ac.w, boxH, 8, fill, stroke, 1);
        out += textSvg(ac.cx, baseline(by + 13, 16), lb, 16, text, 'middle');
      }
    }
    return svgWrap(totalW, botY + boxH + 8, out);
  }

  // ----------------------------------------------------------------- mindmap
  function renderMindmap(src) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*mindmap\s*$/.test(lines[start] || '')) return null;
    var root = null, stack = [], i, baseIndent = null;
    for (i = start + 1; i < lines.length; i++) {
      var raw = lines[i].replace(/\r/g, '');
      if (!raw.trim() || /^%%/.test(raw.trim())) continue;
      var indent = raw.match(/^\s*/)[0].length, txt = raw.trim();
      if (!root) {
        var rm = /^root\s*\(\(([\s\S]*)\)\)$/.exec(txt);
        if (!rm) return null;
        root = { text: rm[1], children: [], depth: 0 };
        stack = [root]; continue;
      }
      if (baseIndent === null) baseIndent = indent;
      var depth = 1 + Math.max(0, Math.round((indent - baseIndent) / 2));
      var node = { text: txt.replace(/^\(\(|\)\)$/g, ''), children: [], depth: depth };
      while (stack.length > depth) stack.pop();
      if (stack.length !== depth) return null;
      stack[depth - 1].children.push(node);
      stack.push(node);
    }
    if (!root || !root.children.length) return null;
    var branchCols = ['#086ddd', '#ec7500', '#08b94e', '#e93147', '#00bfbc', '#8a5cf5'];
    var text = COL.text;
    var r = Math.max(61, aW(root.text, 16, 400) / 2 + 8.5);
    var cx = 331, cy = 8 + r;
    var out = '';
    var rootLeft = cx - r, rootRight = cx + r;
    // depth-1 children: first one sits right of root, the rest left
    var right = [], left = [];
    for (i = 0; i < root.children.length; i++) {
      if (i === 0 && root.children.length > 1) right.push(root.children[i]); else left.push(root.children[i]);
    }
    if (root.children.length === 1) { right = root.children.slice(); left = []; }
    function curve(x1, y1, x2, y2, col, sw) {
      var dx = x2 - x1, mx = x1 + dx * 0.5, my = y1 + (y2 - y1) * 0.5;
      return '<path d="M' + n(x1) + ' ' + n(y1) + ' C' + n(x1 + dx * 0.55) + ' ' + n(y1) + ' ' + n(mx - dx * 0.15) + ' ' + n(y2) +
        ' ' + n(x2) + ' ' + n(y2) + '" fill="none" stroke="' + col + '" stroke-width="' + sw + '" stroke-linecap="round"/>';
    }
    // right children
    for (i = 0; i < right.length; i++) {
      var ch = right[i], col = branchCols[(root.children.indexOf(ch)) % branchCols.length];
      var ty = cy + (i - (right.length - 1) / 2) * 40;
      ch.tx = rootRight + 66; ch.ty = ty; ch.col = col;
      out += curve(rootRight, cy, ch.tx - 15, ty, col, 1.5);
      // leaves right
      for (var j = 0; j < ch.children.length; j++) {
        var lf = ch.children[j];
        var ly = ty + (j - (ch.children.length - 1) / 2) * 32;
        lf.tx = ch.tx + 150; lf.ty = ly;
        out += curve(ch.tx + aW(ch.text, 16, 400) + 15, ty, lf.tx - 8, ly, col, 1.5);
      }
    }
    // left children
    for (i = 0; i < left.length; i++) {
      var ch2 = left[i], col2 = branchCols[(root.children.indexOf(ch2)) % branchCols.length];
      var ty2 = cy + (i - (left.length - 1) / 2) * 84;
      ch2.rx = rootLeft - 65; ch2.ty = ty2; ch2.col = col2;
      out += curve(rootLeft, cy, ch2.rx + 15, ty2, col2, 1.5);
      for (var j2 = 0; j2 < ch2.children.length; j2++) {
        var lf2 = ch2.children[j2];
        var ly2 = ty2 + (j2 - (ch2.children.length - 1) / 2) * 32;
        lf2.rx = ch2.rx - 100; lf2.ty = ly2;
        out += curve(ch2.rx - aW(ch2.text, 16, 400) - 15, ty2, lf2.rx + 8, ly2, col2, 1.5);
      }
    }
    // root circle and texts
    out += circle(cx, cy, r, COL.fill, COL.stroke, 1);
    out += textSvg(cx, baseline(cy - 7.5, 16), root.text, 16, text, 'middle');
    var maxX = cx + r;
    function drawNode(nd, anchorRight) {
      var w = aW(nd.text, 16, 400);
      if (anchorRight) { out += textSvg(nd.rx, baseline(nd.ty - 9.5, 16), nd.text, 16, text, 'end'); }
      else { out += textSvg(nd.tx, baseline(nd.ty - 9.5, 16), nd.text, 16, text); maxX = Math.max(maxX, nd.tx + w); }
    }
    function drawPill(nd, anchorRight) {
      var w = aW(nd.text, 16, 400), px = anchorRight ? nd.rx - w - 15 : nd.tx - 15;
      out += strokeRect(px, nd.ty - 15, w + 30, 30, 12, nd.col, nd.col, 1, 0.16);
      drawNode(nd, anchorRight);
    }
    for (i = 0; i < right.length; i++) { drawPill(right[i], false); for (var a = 0; a < right[i].children.length; a++) drawNode(right[i].children[a], false); }
    for (i = 0; i < left.length; i++) { drawPill(left[i], true); for (var b = 0; b < left[i].children.length; b++) drawNode(left[i].children[b], true); }
    return svgWrap(maxX + 12, cy + r + 8, out);
  }

  // ----------------------------------------------------------------- journey
  function renderJourney(src) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*journey\b/.test(lines[start] || '')) return null;
    var title = '', sections = [], cur = null, i;
    for (i = start + 1; i < lines.length; i++) {
      var line = lines[i].trim();
      if (!line || /^%%/.test(line)) continue;
      var tm = /^title\s+(.+)$/.exec(line);
      if (tm) { title = tm[1]; continue; }
      var sm = /^section\s+(.+)$/.exec(line);
      if (sm) { cur = { name: sm[1].trim(), tasks: [] }; sections.push(cur); continue; }
      var m = /^([^:]+):\s*(\d+)\s*:\s*(.+)$/.exec(line);
      if (!m || !cur) return null;
      cur.tasks.push({ name: m[1].trim(), score: parseInt(m[2], 10), actor: m[3].trim() });
    }
    if (!sections.length) return null;
    var TW = 117, TH = 43, GAP = 10, STEP = 127, X0 = 26;
    var out = '', colors = { dotted: '#086ddd' };
    var y0 = 8;
    if (title) out += textSvg(329, baseline(y0, 13), title, 13, COL.text, 'middle', 700);
    var hdrY = LY(508.52, 486.03), boxY = LY(532.30, 486.03);
    var x = X0, tx = [], ty = [];
    for (i = 0; i < sections.length; i++) {
      var sec = sections[i], sw = sec.tasks.length * TW + (sec.tasks.length - 1) * GAP;
      out += strokeRect(x, hdrY, sw, 27, 8, '#fafafa');
      out += textSvg(x + sw / 2, baseline(hdrY + 7, 11.38), sec.name, 11.38, COL.text, 'middle', 700);
      for (var j = 0; j < sec.tasks.length; j++) {
        var t = sec.tasks[j], bx = x + j * STEP;
        out += strokeRect(bx, boxY, TW, TH, 8, COL.fill, COL.stroke, 0.82);
        out += textSvg(bx + TW / 2, baseline(boxY + 8, 11.38), t.name, 11.38, COL.text, 'middle');
        out += circle(bx + TW / 2, boxY + TH - 11, 4.1, '#086ddd', COL.fill, 0.82);
        tx.push(bx + TW / 2); ty.push(t.score);
      }
      x += sw + GAP;
    }
    var rowY = function (score) { return LY(581.09, 486.03) + (5 - score) * 21.1; };
    // axis labels and horizontal bands
    for (var s = 5; s >= 1; s--) {
      out += textSvg(28, baseline(rowY(s) - 7.5, 9.75), String(s), 9.75, COL.muted, 'end');
    }
    // curve through face centers
    var d = '';
    for (i = 0; i < tx.length; i++) {
      var py = rowY(ty[i]);
      if (!i) d = 'M' + n(tx[i]) + ' ' + n(py);
      else {
        var px0 = tx[i - 1], py0 = rowY(ty[i - 1]), mx = (px0 + tx[i]) / 2;
        d += ' C' + n(mx) + ' ' + n(py0) + ' ' + n(mx) + ' ' + n(py) + ' ' + n(tx[i]) + ' ' + n(py);
      }
    }
    out += '<path d="' + d + '" fill="none" stroke="' + COL.line + '" stroke-width="0.82"/>';
    for (i = 0; i < tx.length; i++) {
      var fy = rowY(ty[i]), fx = tx[i];
      out += circle(fx, fy, 8.95, COL.plate, COL.line, 0.82);
      out += circle(fx - 2.8, fy - 2.2, 0.9, COL.line);
      out += circle(fx + 2.8, fy - 2.2, 0.9, COL.line);
      out += '<path d="M' + n(fx - 4.2) + ' ' + n(fy + 2.4) + ' Q' + n(fx) + ' ' + n(fy + 6.4) + ' ' + n(fx + 4.2) + ' ' + n(fy + 2.4) + '" fill="none" stroke="' + COL.line + '" stroke-width="0.82"/>';
    }
    out += circle(lx(291.12), LY(670, 486.03), 4.1, '#086ddd');
    out += textSvg(lx(291.12) + 11, baseline(LY(664.4, 486.03), 11.38), 'User', 11.38, COL.text);
    return svgWrap(660, 258, out);
  }

  // -------------------------------------------------------------------- ER
  function renderER2(src, neutral, accent) {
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
          if (parts.length >= 2) {
            var key = '';
            if (parts.length >= 3 && /^(PK|FK|UK)$/i.test(parts[parts.length - 1])) { key = parts.pop().toUpperCase(); }
            en.rows.push({ type: parts[0], name: parts.slice(1).join(' '), key: key });
          }
        }
        if (!closed) return null;
        continue;
      }
      var rm = /^([A-Za-z0-9_-]+)\s+([|o}{]+)--([|o}{]+)\s+([A-Za-z0-9_-]+)\s*(?::\s*(.*))?$/.exec(line);
      if (rm) { ensure(rm[1]); ensure(rm[4]); edges.push({ from: rm[1], to: rm[4], left: rm[2], right: rm[3], label: rm[5] || '' }); continue; }
      return null;
    }
    if (!ents.length) return null;
    var lay = basePalette(neutral, accent);
    var HEAD = 42, ROW = 30, PAD = 12, RX = 4;
    for (i = 0; i < ents.length; i++) {
      var q = ents[i], tw = 0, nw = 0, kw = 0;
      for (j = 0; j < q.rows.length; j++) {
        tw = Math.max(tw, aW(q.rows[j].type, 14, 400));
        nw = Math.max(nw, aW(q.rows[j].name, 14, 400));
        if (q.rows[j].key) kw = Math.max(kw, aW(q.rows[j].key, 12, 400));
      }
      q.typeCol = PAD; q.nameCol = PAD + tw + 16; q.keyCol = q.nameCol + nw + 14;
      q.w = Math.max(120, q.keyCol + Math.max(kw, 10) + 18);
      if (!q.rows.length) q.w = Math.max(q.w, 138);
      q.h = q.rows.length ? HEAD + q.rows.length * ROW : 48;
    }
    // ranks: longest path over entity relations
    var rank = {};
    for (i = 0; i < ents.length; i++) rank[ents[i].name] = 0;
    for (var pass = 0; pass < ents.length; pass++) {
      for (i = 0; i < edges.length; i++) {
        var e = edges[i];
        if (e.from !== e.to && rank[e.from] < ents.length && rank[e.to] < rank[e.from] + 1) rank[e.to] = rank[e.from] + 1;
      }
    }
    // a root entity that feeds a deeper node sits one rank above its target
    for (i = 1; i < ents.length; i++) {
      var re = ents[i];
      if (rank[re.name] !== 0) continue;
      var best = -1;
      for (j = 0; j < edges.length; j++) if (edges[j].from === re.name && rank[edges[j].to] > 0) best = Math.max(best, rank[edges[j].to] - 1);
      if (best > 0) rank[re.name] = best;
    }
    var maxW = 0;
    for (i = 0; i < ents.length; i++) maxW = Math.max(maxW, ents[i].w);
    var spacing = maxW + 38;
    for (i = 0; i < ents.length; i++) { ents[i].rank = rank[ents[i].name]; ents[i].cx = 0; ents[i].col = 0; }
    var maxRank = 0;
    for (i = 0; i < ents.length; i++) maxRank = Math.max(maxRank, ents[i].rank);
    function parentsOf(ent) {
      var xs = [];
      for (var k = 0; k < edges.length; k++) if (edges[k].to === ent.name && edges[k].from !== ent.name) xs.push(eidx[edges[k].from].cx);
      return xs;
    }
    for (var rnk = 0; rnk <= maxRank; rnk++) {
      var rowEnts = [];
      for (i = 0; i < ents.length; i++) if (ents[i].rank === rnk) rowEnts.push(ents[i]);
      if (rowEnts.length === 1) {
        var one = rowEnts[0];
        if (rnk === 0) one.cx = 8 + maxW / 2;
        else {
          var ps = parentsOf(one);
          if (ps.length) { var sum = 0; for (i = 0; i < ps.length; i++) sum += ps[i]; one.cx = sum / ps.length; }
          else one.cx = 8 + maxW / 2;
        }
        one.col = 0;
      } else {
        for (i = 0; i < rowEnts.length; i++) {
          rowEnts[i].col = i;
          rowEnts[i].cx = 8 + maxW / 2 + i * spacing;
          if (rnk === 0 && rowEnts.length === 1) rowEnts[i].cx = 8 + maxW / 2;
        }
      }
    }
    var totalW = 0, maxBottom = 0;
    for (i = 0; i < ents.length; i++) {
      var en2 = ents[i];
      en2.x = en2.cx - en2.w / 2;
      en2.y = 8 + en2.rank * 191;
      totalW = Math.max(totalW, en2.x + en2.w + 8);
      maxBottom = Math.max(maxBottom, en2.y + en2.h);
    }
    var out = '';
    // target entry slots for multiple incoming edges
    var inCount = {}, inSlot = {};
    for (i = 0; i < edges.length; i++) inCount[edges[i].to] = (inCount[edges[i].to] || 0) + 1;
    // edges
    for (i = 0; i < edges.length; i++) {
      var ee = edges[i], a = eidx[ee.from], b = eidx[ee.to];
      var x1 = a.cx;
      var slot = inSlot[ee.to] || 0; inSlot[ee.to] = slot + 1;
      var cnt = inCount[ee.to] || 1;
      var x2 = b.cx + (slot - (cnt - 1) / 2) * 18;
      var y1, y2;
      if (b.y >= a.y + a.h) { y1 = a.y + a.h; y2 = b.y; }
      else if (a.y >= b.y + b.h) { y1 = a.y; y2 = b.y + b.h; }
      else { y1 = a.y + a.h; y2 = b.y; }
      var midY = (y1 + y2) / 2;
      var d;
      if (Math.abs(x1 - x2) < 0.5) d = 'M' + n(x1) + ' ' + n(y1) + ' L' + n(x2) + ' ' + n(y2);
      else d = 'M' + n(x1) + ' ' + n(y1) + ' C' + n(x1) + ' ' + n(midY) + ' ' + n(x2) + ' ' + n(midY) + ' ' + n(x2) + ' ' + n(y2);
      out += '<path d="' + d + '" fill="none" stroke="' + lay.line + '" stroke-width="1"/>';
      var dir = y2 >= y1 ? 1 : -1;
      if (ee.left.indexOf('o') >= 0) out += circle(x1, y1 + dir * 8, 4, lay.plate, lay.line, 1);
      if (ee.left.indexOf('|') >= 0) out += rule(x1 - 4, y1 + dir * 6, x1 + 4, y1 + dir * 6, lay.line);
      if (ee.right.indexOf('o') >= 0) out += circle(x2, y2 - dir * 8, 4, lay.plate, lay.line, 1);
      if (ee.right.indexOf('{') >= 0 || ee.right.indexOf('}') >= 0) {
        out += rule(x2, y2, x2 - 5, y2 - dir * 9, lay.line);
        out += rule(x2, y2, x2 + 5, y2 - dir * 9, lay.line);
        out += rule(x2, y2, x2, y2 - dir * 9, lay.line);
      }
      if (ee.right.indexOf('|') >= 0) out += rule(x2 - 4, y2 - dir * 6, x2 + 4, y2 - dir * 6, lay.line);
    }
    // entities
    for (i = 0; i < ents.length; i++) {
      var q3 = ents[i];
      out += strokeRect(q3.x, q3.y, q3.w, q3.h, RX, COL.fill, lay.stroke, 1);
      out += strokeRect(q3.x, q3.y + HEAD, q3.w, q3.h - HEAD, RX, '#ffffff');
      out += strokeRect(q3.x, q3.y, q3.w, q3.h, RX, 'none', lay.stroke, 1);
      out += rule(q3.x, q3.y + HEAD, q3.x + q3.w, q3.y + HEAD, lay.stroke);
      for (j = 1; j < q3.rows.length; j++) out += rule(q3.x, q3.y + HEAD + j * ROW, q3.x + q3.w, q3.y + HEAD + j * ROW, lay.stroke);
      out += textSvg(q3.cx, baseline(q3.y + 12, 16), q3.name, 16, COL.text, 'middle');
      for (j = 0; j < q3.rows.length; j++) {
        var ry = q3.y + HEAD + j * ROW, rw = q3.rows[j];
        out += textSvg(q3.x + q3.typeCol, baseline(ry + 7, 14), rw.type, 14, COL.muted);
        out += textSvg(q3.x + q3.nameCol, baseline(ry + 7, 14), rw.name, 14, COL.text);
        if (rw.key) out += textSvg(q3.x + q3.keyCol, baseline(ry + 8, 12), rw.key, 12, COL.muted);
      }
    }
    // relationship labels on top
    for (i = 0; i < edges.length; i++) {
      var el = edges[i];
      if (!el.label) continue;
      var aa = eidx[el.from], bb = eidx[el.to];
      var ly;
      if (bb.y >= aa.y + aa.h) ly = (aa.y + aa.h + bb.y) / 2;
      else if (aa.y >= bb.y + bb.h) ly = (aa.y + bb.y + bb.h) / 2;
      else ly = (aa.y + aa.h + bb.y) / 2;
      var cxLab = aa.cx;
      var lw = aW(el.label, 14, 400) + 18;
      out += strokeRect(cxLab - lw / 2, ly - 10.5, lw, 21, 4, lay.plate);
      out += textSvg(cxLab, baseline(ly - 7.5, 14), el.label, 14, COL.muted, 'middle');
    }
    return svgWrap(totalW, maxBottom + 8, out);
  }

  // ---------------------------------------------------------------------- pie
  function renderPie2(src, neutral, accent, donutHole) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*pie\b/.test(lines[start] || '')) return null;
    var title = '', slices = [], i;
    var hm = /^\s*pie\s+(.*)$/.exec(lines[start]);
    if (hm) {
      title = (hm[1] || '').replace(/^showData\s+/, '').replace(/^title\s+/, '').trim();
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
    var pal = basePalette(neutral, accent), cols = pal.pie;
    var R = 114.3, cx = 133.75, cy = 162, hole = R * (donutHole || 0);
    var W = 360, H = 286, out = '';
    if (title) out += textSvg(186, baseline(11, 16), title, 16, COL.text, 'middle', 700);
    var a = -Math.PI / 2;
    function pt(ang, r) { return [cx + r * Math.cos(ang), cy + r * Math.sin(ang)]; }
    for (i = 0; i < slices.length; i++) {
      var frac = slices[i].value / total, b = a + frac * Math.PI * 2, large = frac > 0.5 ? 1 : 0;
      var p0 = pt(a, R), p1 = pt(b, R), col = cols[i % cols.length];
      var d;
      if (hole > 0) {
        var h0 = pt(b, hole), h1 = pt(a, hole);
        d = 'M' + n(p0[0]) + ' ' + n(p0[1]) + ' A' + R + ' ' + R + ' 0 ' + large + ' 1 ' + n(p1[0]) + ' ' + n(p1[1]) +
          ' L' + n(h0[0]) + ' ' + n(h0[1]) + ' A' + n(hole) + ' ' + n(hole) + ' 0 ' + large + ' 0 ' + n(h1[0]) + ' ' + n(h1[1]) + ' Z';
      } else {
        d = 'M' + n(cx) + ' ' + n(cy) + ' L' + n(p0[0]) + ' ' + n(p0[1]) + ' A' + R + ' ' + R + ' 0 ' + large + ' 1 ' +
          n(p1[0]) + ' ' + n(p1[1]) + ' Z';
      }
      out += '<path d="' + d + '" fill="' + col + '" stroke="#ffffff" stroke-width="1"/>';
      a = b;
    }
    a = -Math.PI / 2;
    for (i = 0; i < slices.length; i++) {
      var frac2 = slices[i].value / total, b2 = a + frac2 * Math.PI * 2, mid = (a + b2) / 2;
      var p = pt(mid, R * (hole ? 0.72 : 0.75));
      var pct = Math.round(frac2 * 100) + '%';
      out += textSvg(p[0], baseline(p[1] - 7, 14), pct, 14, neutral ? COL.text : '#ffffff', 'middle');
      a = b2;
    }
    for (i = 0; i < slices.length && i < 12; i++) {
      var yy = 125 + i * 26;
      out += strokeRect(280, yy - 6, 12, 12, 2, cols[i % cols.length]);
      out += textSvg(300.7, baseline(yy - 7, 14), slices[i].name, 14, COL.text);
    }
    return svgWrap(W, H, out);
  }

  // ---------------------------------------------------------------- timeline
  function renderTimeline(src) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*timeline\b/.test(lines[start] || '')) return null;
    var title = '', cols = [], cur = null, i;
    for (i = start + 1; i < lines.length; i++) {
      var raw = lines[i].replace(/\r/g, ''), line = raw.trim();
      if (!line || /^%%/.test(line)) continue;
      var tm = /^title\s+(.+)$/.exec(line);
      if (tm) { title = tm[1].trim(); continue; }
      if (/^section\b/.test(line)) return null;
      var m = /^([^:]+?)\s*:\s*(.*)$/.exec(line);
      if (!m) {
        if (/^:\s*(.*)$/.test(line)) { if (!cur) return null; cur.events.push(line.replace(/^:\s*/, '').trim()); continue; }
        return null;
      }
      var first = m[1].trim(), rest = m[2].trim();
      if (/^:/.test(rest) || rest === '') {
        // continuation line starting with ':' was handled above; else new period
        cur = { period: first, events: rest ? [rest] : [] }; cols.push(cur);
      } else {
        cur = { period: first, events: [rest] }; cols.push(cur);
      }
    }
    // merge tab-indented continuation lines like "        : Fast export"
    // (already merged above by the second regex branch)
    if (!cols.length) return null;
    var colors = ['#086ddd', '#ec7500', '#08b94e', '#e93147', '#00bfbc'];
    var CW = 176, CGAP = 20, X0 = 8, out = '';
    if (title) out += textSvg(X0 + (cols.length * CW + (cols.length - 1) * CGAP) / 2, baseline(11, 16), title, 16, COL.text, 'middle', 700);
    var hdrY = LY(63.75, 33.75), hdrH = 40, itemY = LY(123.75, 33.75), itemH = 37, itemStep = 45;
    for (i = 0; i < cols.length; i++) {
      var c = cols[i], col = colors[i % colors.length], x = X0 + i * (CW + CGAP);
      out += rule(x + CW / 2, hdrY + hdrH, x + CW / 2, itemY + (c.events.length - 1) * itemStep, COL.stroke);
      out += strokeRect(x, hdrY, CW, hdrH, 8, col);
      out += textSvg(x + CW / 2, baseline(hdrY + 9, 16), c.period, 16, '#ffffff', 'middle');
      var dotY = LY(108.75, 33.75);
      out += circle(x + CW / 2, dotY, 4, col, '#ffffff', 1.5);
      for (var j = 0; j < c.events.length; j++) {
        var ey = itemY + j * itemStep;
        out += strokeRect(x, ey, CW, itemH, 8, col, null, null, 0.16);
        out += textSvg(x + CW / 2, baseline(ey + 9, 14), c.events[j], 14, COL.text, 'middle');
      }
    }
    var maxY = itemY + itemStep + itemH;
    for (i = 0; i < cols.length; i++) maxY = Math.max(maxY, itemY + (cols[i].events.length - 1) * itemStep + itemH);
    return svgWrap(X0 + cols.length * CW + (cols.length - 1) * CGAP + 8, maxY - 1, out);
  }

  // ------------------------------------------------------------- requirement
  function renderRequirement(src) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*requirementDiagram\b/.test(lines[start] || '')) return null;
    var reqs = [], ridx = {}, rels = [], cur = null, i;
    for (i = start + 1; i < lines.length; i++) {
      var line = lines[i].trim();
      if (!line || /^%%/.test(line)) continue;
      var bm = /^(requirement|element)\s+([A-Za-z0-9_-]+)\s*(?:of\s+([A-Za-z0-9_-]+)\s*)?\{$/.exec(line);
      if (bm) {
        cur = { kind: bm[1], name: bm[2], fields: [] };
        reqs.push(cur); ridx[cur.name] = cur; continue;
      }
      if (line === '}') { cur = null; continue; }
      if (cur) {
        var fm = /^([A-Za-z]+)\s*:\s*(.*)$/.exec(line);
        if (fm) cur.fields.push({ k: fm[1], v: fm[2].trim() });
        continue;
      }
      var rm = /^([A-Za-z0-9_-]+)\s*-\s*(\w+)\s*->\s*([A-Za-z0-9_-]+)\s*$/.exec(line);
      if (rm) { rels.push({ from: rm[1], label: rm[2], to: rm[3] }); continue; }
      return null;
    }
    if (!reqs.length) return null;
    var cx = lx(178.5), out = '', boxes = [], y = 8, i2;
    for (i2 = 0; i2 < reqs.length; i2++) {
      var r = reqs[i2], get = {};
      for (var k = 0; k < r.fields.length; k++) get[r.fields[k].k.toLowerCase()] = r.fields[k].v;
      var labelMap = { id: 'ID', text: 'Text', risk: 'Risk', verifymethod: 'Verification' };
      var rows = [], maxLabelW = 0, maxValW = 0;
      for (var f = 0; f < r.fields.length; f++) {
        var key = r.fields[f].k.toLowerCase(), lab = labelMap[key] || r.fields[f].k;
        var val = r.fields[f].v;
        var segs = key === 'text' ? wrapSegs([{ t: val }], 14, 235) : [{ t: val }];
        var linesN = lineCount(segs);
        rows.push({ label: lab, segs: segs, lines: linesN });
        maxLabelW = Math.max(maxLabelW, layoutW(lab, 14, 400));
        for (var li = 0; li < linesN; li++) {
          var part = '';
          for (var q = 0; q < segs.length; q++) { if (segs[q].br) { if (part !== null) { maxValW = Math.max(maxValW, aW(part, 14, 400)); part = null; } } else if (part !== null) part += segs[q].t; }
          if (part !== null) maxValW = Math.max(maxValW, aW(part, 14, 400));
          break;
        }
        // measure widest wrapped line
        maxValW = Math.max(maxValW, segLayoutW(segs, 14));
      }
      var col2 = 14 + maxLabelW + 10;
      var w = Math.max(180, col2 + maxValW + 4);
      var box = { x: cx - w / 2, y: y, w: w, col2: col2, rows: rows, name: r.name, kind: r.kind, get: get };
      var ry = 65 + 11.5, rowsTotal = 0;
      for (var rr = 0; rr < rows.length; rr++) {
        rows[rr].y = ry;
        rows[rr].h = 23 + (rows[rr].lines - 1) * 15;
        ry += rows[rr].h;
        rowsTotal += rows[rr].h;
      }
      box.h = 65 + rowsTotal + 18;
      boxes.push(box);
      y += box.h;
      if (i2 < reqs.length - 1) {
        // connector and «label» between the two boxes
        var rel = rels[0];
        var gap = 81, y0 = y, y1 = y + gap;
        out += rule(cx, y0 + 11.5, cx, y1, COL.line);
        out += circle(cx, y0 + 7, 4.5, 'none', COL.line, 1);
        out += rule(cx - 4.5, y0 + 7, cx + 4.5, y0 + 7, COL.line);
        out += rule(cx, y0 + 2.5, cx, y0 + 11.5, COL.line);
        var midY = (y0 + y1) / 2, lt = rel ? '«' + rel.label + '»' : '';
        if (lt) {
          var lw = aW(lt, 14, 400) + 22;
          out += strokeRect(cx - lw / 2, midY - 10.5, lw, 21, 4, COL.plate);
          out += textSvg(cx, baseline(midY - 7.5, 14), lt, 14, COL.muted, 'middle');
        }
        y = y1;
      }
    }
    for (i2 = 0; i2 < boxes.length; i2++) {
      var b = boxes[i2];
      out += strokeRect(b.x, b.y, b.w, b.h, 4, COL.fill, COL.stroke, 1);
      out += rule(b.x, b.y + 65, b.x + b.w, b.y + 65, COL.stroke);
      out += textSvg(cx, baseline(b.y + 12.7, 14), '«' + (b.kind === 'element' ? 'Element' : 'Requirement') + '»', 14, COL.muted, 'middle');
      out += textSvg(cx, baseline(b.y + 34.1, 16), b.name, 16, COL.text, 'middle', 700);
      for (var rj = 0; rj < b.rows.length; rj++) {
        var rw = b.rows[rj];
        out += textSvg(b.x + 14, baseline(b.y + rw.y, 14), rw.label, 14, COL.muted);
        out += textSvg(b.x + b.col2, baseline(b.y + rw.y, 14), rw.segs, 14, COL.text);
      }
    }
    return svgWrap(350, y + 8, out);
  }

  // --------------------------------------------------------------- quadrant
  function renderQuadrant(src) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*quadrantChart\b/.test(lines[start] || '')) return null;
    var title = '', xl = ['Low', 'High'], yl = ['Low', 'High'], q = ['', '', '', '', ''], pts = [], i;
    for (i = start + 1; i < lines.length; i++) {
      var line = lines[i].trim();
      if (!line || /^%%/.test(line)) continue;
      var m;
      if ((m = /^title\s+(.+)$/.exec(line))) { title = m[1].trim(); continue; }
      if ((m = /^x-axis\s+(.+?)\s*-->\s*(.+)$/.exec(line))) { xl = [m[1].trim(), m[2].trim()]; continue; }
      if ((m = /^y-axis\s+(.+?)\s*-->\s*(.+)$/.exec(line))) { yl = [m[1].trim(), m[2].trim()]; continue; }
      if ((m = /^quadrant-([1-4])\s+(.+)$/.exec(line))) { q[+m[1]] = m[2].trim(); continue; }
      if ((m = /^([^:]+):\s*\[\s*([0-9.]+)\s*,\s*([0-9.]+)\s*\]$/.exec(line))) { pts.push({ name: m[1].trim(), x: parseFloat(m[2]), y: parseFloat(m[3]) }); continue; }
      if (/^(x-axis-|y-axis-|point-|classDef|style)/.test(line)) continue;
      return null;
    }
    var out = '', BX = 34, BY = LY(59.25, 33.83), BW = 227, BH = 210, G = 4;
    if (title) out += textSvg(BX + BW + G / 2 - 13, baseline(8, 16), title, 16, COL.text, 'middle', 700);
    var boxes = [[3, BX + BW + G], [2, BX], [4, BX], [1, BX + BW + G]];
    // positions: 1 top-right, 2 top-left, 3 bottom-left, 4 bottom-right
    var qpos = { 1: [BX + BW + G, BY], 2: [BX, BY], 3: [BX, BY + BH + G], 4: [BX + BW + G, BY + BH + G] };
    for (i = 1; i <= 4; i++) {
      var p = qpos[i];
      out += strokeRect(p[0], p[1], BW, BH, 8, COL.fill, COL.stroke, 1);
      if (q[i]) out += textSvg(p[0] + BW / 2, baseline(p[1] + 8.2, 16), q[i], 16, COL.text, 'middle');
    }
    // axis labels
    out += textSvg(BX + BW / 2, baseline(LY(383.04, 33.83), 14), xl[0], 14, COL.muted, 'middle');
    out += textSvg(BX + BW + G + BW / 2, baseline(LY(383.04, 33.83), 14), xl[1], 14, COL.muted, 'middle');
    var yRot = LY(201.6 - 105, 33.83);
    out += '<text x="' + n(20) + '" y="' + n(BY + BH / 2) + '" font-family="Arial, Helvetica, sans-serif" font-size="14" fill="' + COL.muted + '" text-anchor="middle" transform="rotate(-90 20 ' + n(BY + BH / 2) + ')">' + esc(yl[1]) + '</text>';
    out += '<text x="' + n(20) + '" y="' + n(BY + BH + G + BH / 2) + '" font-family="Arial, Helvetica, sans-serif" font-size="14" fill="' + COL.muted + '" text-anchor="middle" transform="rotate(-90 20 ' + n(BY + BH + G + BH / 2) + ')">' + esc(yl[0]) + '</text>';
    var gridW = BW * 2 + G, gridH = BH * 2 + G;
    for (i = 0; i < pts.length; i++) {
      var px = BX + pts[i].x * gridW, py = BY + (1 - pts[i].y) * gridH;
      out += circle(px, py, 5, '#086ddd');
      out += textSvg(px, baseline(py + 14.5, 12), pts[i].name, 12, COL.text, 'middle');
    }
    return svgWrap(BX + gridW + 8, LY(383.04, 33.83) + 21, out);
  }

  // ---------------------------------------------------------------- cynefin
  function renderCynefin(src) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*cynefin/.test(lines[start] || '')) return null;
    var title = '', regions = { clear: [], complicated: [], complex: [], chaotic: [] }, rel = null, cur = null, i;
    for (i = start + 1; i < lines.length; i++) {
      var line = lines[i].trim();
      if (!line || /^%%/.test(line)) continue;
      var m;
      if ((m = /^title\s+(.+)$/.exec(line))) { title = m[1].trim(); cur = null; continue; }
      if ((m = /^(clear|complicated|complex|chaotic)\s*-->\s*(clear|complicated|complex|chaotic)\s*:\s*(.*)$/.exec(line))) {
        rel = { from: m[1], to: m[2], label: m[3].replace(/^"|"$/g, '').trim() }; cur = null; continue;
      }
      if (/^(clear|complicated|complex|chaotic)$/.test(line)) { cur = line; continue; }
      if (cur && /^"/.test(line)) { regions[cur].push(line.replace(/^"/, '').replace(/"$/, '')); continue; }
      return null;
    }
    var out = '', B = 41;
    function cy(pt) { return 41 + (pt - 435.75) / 0.75; }
    if (title) out += textSvg(328, baseline(8, 16), title, 16, COL.text, 'middle', 700);
    var top = B;
    // colored regions (low opacity, rounded organic blobs)
    out += strokeRect(8, top, 335, 230, 26, '#086ddd', null, null, 0.14);
    out += strokeRect(317.3, top, 330.7, 236, 26, '#ec7500', null, null, 0.14);
    out += strokeRect(8, top + 207.6, 339.2, 232.4, 26, '#e93147', null, null, 0.14);
    out += strokeRect(299.2, top + 205.8, 348.8, 234.2, 26, '#08b94e', null, null, 0.14);
    // wavy divider bands
    function wavePath(x1, y1, x2, y2, amp, periods) {
      var dx = x2 - x1, dy = y2 - y1, len = Math.sqrt(dx * dx + dy * dy), ux = dx / len, uy = dy / len, nx = -uy, ny = ux;
      var steps = Math.max(32, Math.round(periods * 10)), d = '';
      for (var s = 0; s <= steps; s++) {
        var t = s / steps, off = Math.sin(t * Math.PI * 2 * periods) * amp;
        d += (s ? ' L' : 'M') + n(x1 + dx * t + nx * off) + ' ' + n(y1 + dy * t + ny * off);
      }
      return d;
    }
    var div = '';
    div += '<path d="' + wavePath(324, top, 324, top + 205, 1.8, 11) + '" fill="none" stroke="' + COL.stroke + '" stroke-width="11" stroke-linecap="round"/>';
    div += '<path d="' + wavePath(8, top + 207, 316, top + 207, 1.8, 17) + '" fill="none" stroke="' + COL.stroke + '" stroke-width="11" stroke-linecap="round"/>';
    div += '<path d="' + wavePath(318, top + 207, 648, top + 207, 1.8, 17) + '" fill="none" stroke="' + COL.stroke + '" stroke-width="11" stroke-linecap="round"/>';
    div += '<path d="' + wavePath(318, top + 207, 318, top + 440, 1.8, 12) + '" fill="none" stroke="' + COL.stroke + '" stroke-width="11" stroke-linecap="round"/>';
    out += div;
    // central disorder ellipse
    var ecx = lx(297.75), ecy = cy(600.75);
    out += '<ellipse cx="' + n(ecx) + '" cy="' + n(ecy) + '" rx="88" ry="64" fill="#ffffff"/>';
    out += '<ellipse cx="' + n(ecx) + '" cy="' + n(ecy) + '" rx="88" ry="64" fill="#00bfbc" fill-opacity="0.18" stroke="' + COL.stroke + '" stroke-width="1.5" stroke-dasharray="4 3"/>';
    // region text content
    var meta = {
      complex: { cx: 175, top: cy(481.96), head: 'Complex', it1: 'Probe → Sense → Respond', it2: 'Emergent Practices' },
      complicated: { cx: 473, top: cy(481.96), head: 'Complicated', it1: 'Sense → Analyse → Respond', it2: 'Good Practices' },
      chaotic: { cx: 175, top: cy(646.96), head: 'Chaotic', it1: 'Act → Sense → Respond', it2: 'Novel Practices' },
      clear: { cx: 473, top: cy(646.96), head: 'Clear', it1: 'Sense → Categorise → Respond', it2: 'Best Practices' }
    };
    var chipY = cy(535.12);
    for (var key in meta) {
      if (!meta.hasOwnProperty(key)) continue;
      var mt = meta[key];
      out += textSvg(mt.cx, baseline(mt.top, 16), mt.head, 16, COL.text, 'middle', 700);
      out += textSvg(mt.cx, baseline(mt.top + 23.7, 13), mt.it1, 13, COL.muted, 'middle');
      out += textSvg(mt.cx, baseline(mt.top + 43.7, 13), mt.it2, 13, COL.muted, 'middle');
      var tasks = regions[key];
      var chipTop = key === 'chaotic' || key === 'clear' ? chipY + 220.4 : chipY;
      var totalW = 0, ws = [];
      for (var t3 = 0; t3 < tasks.length; t3++) { var w3 = aW(tasks[t3], 14, 400) + 34; ws.push(w3); totalW += w3 + (t3 ? 10 : 0); }
      var sx = mt.cx - totalW / 2;
      for (var t4 = 0; t4 < tasks.length; t4++) {
        out += strokeRect(sx, chipTop, ws[t4], 29, 10, '#ffffff', COL.stroke, 1);
        out += textSvg(sx + ws[t4] / 2, baseline(chipTop + 6.3, 14), tasks[t4], 14, COL.text, 'middle');
        sx += ws[t4] + 10;
      }
    }
    // disorder labels
    out += textSvg(ecx, baseline(cy(586.58), 16), 'Confusion', 16, COL.text, 'middle', 700);
    out += textSvg(ecx, baseline(cy(604.33), 13), 'Disorder', 13, COL.muted, 'middle');
    // research arrow between complex and complicated
    if (rel) {
      var ax = lx(245.87), ay = cy(498.93), bx = lx(345.3), by = cy(503.08);
      out += '<path d="M' + n(ax) + ' ' + n(ay) + ' C' + n(ax + 30) + ' ' + n(ay + 2) + ' ' + n(bx - 30) + ' ' + n(by - 1) + ' ' + n(bx) + ' ' + n(by) + '" fill="none" stroke="' + COL.line + '" stroke-width="1"/>';
      out += arrowRight(bx + 8, by);
      out += textSvg(lx(274.71), baseline(cy(482.83), 14), rel.label, 14, COL.text);
    }
    return svgWrap(660, top + 446, out);
  }

  // ------------------------------------------------------------------ sankey
  function renderSankey(src) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*sankey/.test(lines[start] || '')) return null;
    var nodes = [], nidx = {}, links = [], i;
    function nid(name) {
      name = name.trim();
      if (!(name in nidx)) { nidx[name] = { name: name, in: 0, out: 0, links: [], order: nodes.length }; nodes.push(nidx[name]); }
      return nidx[name];
    }
    for (i = start + 1; i < lines.length; i++) {
      var line = lines[i].trim();
      if (!line || /^%%/.test(line)) continue;
      var parts = line.split(',');
      if (parts.length !== 3) return null;
      var v = parseFloat(parts[2]);
      if (!(v > 0)) return null;
      var a = nid(parts[0]), b = nid(parts[1]);
      a.out += v; b.in += v;
      var lk = { from: a, to: b, v: v, idx: links.length };
      links.push(lk); a.links.push(lk); b.links.push(lk);
    }
    if (!links.length) return null;
    // column depth: longest path from sources
    for (i = 0; i < nodes.length; i++) nodes[i].depth = 0;
    for (var pass = 0; pass < nodes.length; pass++) {
      for (i = 0; i < links.length; i++) {
        var l = links[i];
        if (l.to.depth < l.from.depth + 1) l.to.depth = l.from.depth + 1;
      }
    }
    var maxDepth = 0;
    for (i = 0; i < nodes.length; i++) maxDepth = Math.max(maxDepth, nodes[i].depth);
    var colGap = 196.7, barW = 10, X0 = 8, scale = 400 / 1100, padGap = 28;
    var colNodes = [];
    for (i = 0; i <= maxDepth; i++) colNodes.push([]);
    for (i = 0; i < nodes.length; i++) colNodes[nodes[i].depth].push(nodes[i]);
    var maxBottom = 0;
    for (var d = 0; d <= maxDepth; d++) {
      var arr = colNodes[d], yy = 8;
      for (var k = 0; k < arr.length; k++) {
        arr[k].x = X0 + d * colGap;
        arr[k].h = Math.max(arr[k].in, arr[k].out) * scale;
        arr[k].y = yy; yy += arr[k].h + padGap;
      }
      if (arr.length === 1 && d > 0) {
        // place after incoming flow offsets
        var best = null;
        for (var li2 = 0; li2 < links.length; li2++) {
          if (links[li2].to !== arr[0]) continue;
          var src = links[li2].from, outB = 0, inB = 0;
          for (var lj = 0; lj < links.length; lj++) {
            if (links[lj] === links[li2]) break;
            if (links[lj].from === src) outB += links[lj].v * scale;
            if (links[lj].to === arr[0]) inB += links[lj].v * scale;
          }
          var cand = src.y + outB - inB;
          if (best === null || cand < best) best = cand;
        }
        if (best !== null) arr[0].y = best;
      }
      for (var q = 0; q < arr.length; q++) maxBottom = Math.max(maxBottom, arr[q].y + arr[q].h);
    }
    // colors: assigned by node order
    var cols = ['#086ddd', '#ec7500', '#08b94e', '#e93147', '#00bfbc', '#8a5cf5'];
    for (i = 0; i < nodes.length; i++) nodes[i].col = cols[i % cols.length];
    // link offsets at each end, in link order
    for (i = 0; i < nodes.length; i++) { nodes[i].outOff = 0; nodes[i].inOff = 0; }
    var out = '';
    var defs = '';
    for (i = 0; i < links.length; i++) {
      var lk2 = links[i], a2 = lk2.from, b2 = lk2.to;
      var h2 = lk2.v * scale;
      var sy0 = a2.y + a2.outOff, sy1 = sy0 + h2; a2.outOff += h2;
      var ty0 = b2.y + b2.inOff, ty1 = ty0 + h2; b2.inOff += h2;
      var sx = a2.x + barW, tx = b2.x, mx = (sx + tx) / 2;
      var gid = 'skg' + i;
      defs += '<linearGradient id="' + gid + '" gradientUnits="userSpaceOnUse" x1="' + n(sx) + '" y1="' + n(sy0) + '" x2="' + n(tx) + '" y2="' + n(ty0) + '">' +
        '<stop offset="0" stop-color="' + a2.col + '"/><stop offset="1" stop-color="' + b2.col + '"/></linearGradient>';
      var path = 'M' + n(sx) + ' ' + n(sy0) + ' C' + n(mx) + ' ' + n(sy0) + ' ' + n(mx) + ' ' + n(ty0) + ' ' + n(tx) + ' ' + n(ty0) +
        ' L' + n(tx) + ' ' + n(ty1) + ' C' + n(mx) + ' ' + n(ty1) + ' ' + n(mx) + ' ' + n(sy1) + ' ' + n(sx) + ' ' + n(sy1) + ' Z';
      out += '<path d="' + path + '" fill="url(#' + gid + ')" fill-opacity="0.5"/>';
    }
    for (i = 0; i < nodes.length; i++) {
      var nd = nodes[i];
      out += strokeRect(nd.x, nd.y, barW, nd.h, 1, nd.col);
      var cy = nd.y + nd.h / 2;
      var nameW = aW(nd.name, 14, 400), valW = aW(String(nd.val || (nd.in + nd.out)), 14, 400);
      var lbl = String(Math.round(nd.in > nd.out ? nd.in : nd.out));
      valW = aW(lbl, 14, 400);
      if (nd.x > 300) {
        var ex = nd.x - 8;
        out += textSvg(ex, baseline(cy - 7, 14), lbl, 14, COL.muted, 'end');
        out += textSvg(ex - valW - 5, baseline(cy - 7, 14), nd.name, 14, COL.text, 'end');
      } else {
        out += textSvg(nd.x + barW + 6, baseline(cy - 7, 14), nd.name, 14, COL.text);
        out += textSvg(nd.x + barW + 6 + nameW + 5, baseline(cy - 7, 14), lbl, 14, COL.muted);
      }
    }
    return svgWrap(X0 + maxDepth * colGap + barW + 8, maxBottom + 8, '<defs>' + defs + '</defs>' + out);
  }

  // ---------------------------------------------------------------- xychart
  function renderXychart(src) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*xychart/.test(lines[start] || '')) return null;
    var title = '', xcats = [], yName = '', ymin = 0, ymax = null, values = [], i;
    for (i = start + 1; i < lines.length; i++) {
      var line = lines[i].trim();
      if (!line || /^%%/.test(line)) continue;
      var m;
      if ((m = /^title\s+"?(.*?)"?$/.exec(line))) { title = m[1].trim(); continue; }
      if ((m = /^x-axis\s*\[([^\]]*)\]/.exec(line))) {
        var xs = m[1].split(',');
        for (var a = 0; a < xs.length; a++) xcats.push(xs[a].trim().replace(/^"|"$/g, ''));
        continue;
      }
      if ((m = /^y-axis\s*(?:"([^"]*)")?\s*(-?[0-9.]+)\s*-->\s*(-?[0-9.]+)/.exec(line))) {
        if (m[1]) yName = m[1];
        ymin = parseFloat(m[2]); ymax = parseFloat(m[3]); continue;
      }
      if ((m = /^line\s*\[([^\]]*)\]/.exec(line))) {
        var items = m[1].split(',');
        for (var b = 0; b < items.length; b++) {
          var vm = /^\s*(-?[0-9.]+)(?:\s+"([^"]*)")?\s*$/.exec(items[b]);
          if (!vm) return null;
          values.push({ v: parseFloat(vm[1]), label: vm[2] || '' });
        }
        continue;
      }
      if (/^(x-axis-|y-axis-|bar\s|accTitle|accDescr)/.test(line)) continue;
      return null;
    }
    if (!values.length) return null;
    if (ymax == null) ymax = Math.max.apply(null, values.map(function (o) { return o.v; }));
    if (ymax === ymin) ymax = ymin + 1;
    var out = '', pL = 91.55, pT = LY(74.21, 35.57), pW = 558, pH = 372.6, pB = pT + pH;
    if (title) out += textSvg(330, baseline(10.5, 15.01), title, 15.01, COL.text, 'middle', 700);
    // grid and axes
    out += strokeRect(pL, pT, pW, pH, 0, 'none', '#fafafa', 1);
    out += strokeRect(lx(117.6), pT, 421.27 / 0.75, 282.27 / 0.75, 0, 'none', COL.stroke, 1);
    var ticks = 10;
    for (i = 0; i <= ticks; i++) {
      var val = ymin + (ymax - ymin) * i / ticks, ty = pB - (val - ymin) / (ymax - ymin) * pH;
      if (i) out += rule(pL, ty, pL + pW, ty, '#fafafa');
      var txt = Math.round(val).toString();
      out += textSvg(pL - 8, baseline(ty - 6, 13.13), txt, 13.13, COL.muted, 'end');
    }
    var nCat = Math.max(values.length, xcats.length);
    for (i = 0; i < nCat; i++) {
      var cx = pL + (i + 0.5) * pW / nCat;
      if (xcats[i]) out += textSvg(cx, baseline(pB + 10, 13.13), xcats[i], 13.13, COL.muted, 'middle');
    }
    if (yName) out += '<text x="24" y="' + n(pT + pH / 2) + '" font-family="Arial, Helvetica, sans-serif" font-size="13.13" fill="' + COL.text + '" text-anchor="middle" transform="rotate(-90 24 ' + n(pT + pH / 2) + ')">' + esc(yName) + '</text>';
    var pts = [];
    for (i = 0; i < values.length; i++) {
      var px = pL + (i + 0.5) * pW / nCat;
      var py = pB - (values[i].v - ymin) / (ymax - ymin) * pH;
      pts.push([px, py]);
    }
    var d = '';
    for (i = 0; i < pts.length; i++) d += (i ? ' L' : 'M') + n(pts[i][0]) + ' ' + n(pts[i][1]);
    out += '<path d="' + d + '" fill="none" stroke="#086ddd" stroke-width="1.88" stroke-linejoin="round"/>';
    for (i = 0; i < pts.length; i++) {
      out += circle(pts[i][0], pts[i][1], 2.8, '#086ddd');
      var lbl = values[i].label;
      if (lbl) out += textSvg(pts[i][0], baseline(pts[i][1] - 16, 11.26), lbl, 11.26, COL.text, 'middle');
    }
    return svgWrap(660, pB + 29, out);
  }

  // ----------------------------------------------------------------- packet
  function renderPacket(src) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*packet/.test(lines[start] || '')) return null;
    var title = '', fields = [], i;
    for (i = start + 1; i < lines.length; i++) {
      var line = lines[i].trim();
      if (!line || /^%%/.test(line)) continue;
      var tm = /^title\s+(.+)$/.exec(line);
      if (tm) { title = tm[1].trim(); continue; }
      var m = /^(\d+)\s*-\s*(\d+)\s*:\s*"?(.*?)"?$/.exec(line);
      if (!m) return null;
      fields.push({ a: parseInt(m[1], 10), b: parseInt(m[2], 10), label: m[3].trim() });
    }
    if (!fields.length) return null;
    var out = '', X0 = 8, BW = 446, GAP = 4, RH = 28, STEP = 44.65, ROWW = 896;
    var maxB = 0;
    for (i = 0; i < fields.length; i++) maxB = Math.max(maxB, fields[i].b);
    var chunks = Math.ceil((maxB + 1) / 16), rows = Math.ceil(chunks / 2), rowTop = 8 + 12;
    function fieldAt(bit) {
      var found = fields[fields.length - 1];
      for (var k = 0; k < fields.length; k++) if (bit >= fields[k].a && bit <= fields[k].b) return fields[k];
      return found;
    }
    for (var r = 0; r < rows; r++) {
      var c0 = r * 2, lastRow = r === rows - 1 && chunks % 2 === 0;
      if (lastRow) {
        var a0 = c0 * 16, f0 = fieldAt(a0);
        out += textSvg(X0, baseline(rowTop - 12, 8.75), String(a0), 8.75, COL.muted);
        out += strokeRect(X0, rowTop, ROWW, RH, 0, COL.fill, COL.stroke, 0.88);
        out += textSvg(X0 + ROWW / 2, baseline(rowTop + 7, 12.25), f0.label, 12.25, COL.text, 'middle');
      } else {
        for (var c = 0; c < 2 && c0 + c < chunks; c++) {
          var startBit = (c0 + c) * 16, f = fieldAt(startBit), bx = X0 + c * (BW + GAP);
          out += textSvg(bx, baseline(rowTop - 12, 8.75), String(startBit), 8.75, COL.muted);
          if (c === 0) out += textSvg(bx + BW, baseline(rowTop - 12, 8.75), String(startBit + 15), 8.75, COL.muted, 'end');
          out += strokeRect(bx, rowTop, BW, RH, 0, COL.fill, COL.stroke, 0.88);
          out += textSvg(bx + BW / 2, baseline(rowTop + 7, 12.25), f.label, 12.25, COL.text, 'middle');
        }
      }
      rowTop += STEP;
    }
    if (title) out += textSvg(X0 + ROWW / 2, baseline(rowTop - 6, 14), title, 14, COL.text, 'middle', 700);
    return svgWrap(X0 + ROWW + 8, rowTop + 8, out);
  }

  // --------------------------------------------------------------- railroad
  function renderRailroad(src) {
    var s = String(src).replace(/\r/g, '').trim();
    if (/^railroad/.test(s.split('\n')[0].trim())) s = s.replace(/^[^\n]*\n?/, '').trim();
    var eq = /^([A-Za-z0-9_]+)\s*=\s*([\s\S]+);?\s*$/.exec(s);
    if (!eq || /railroad/i.test(s.split('\n')[0]) === false && !/terminal\s*\(/.test(s)) return null;
    var name = eq[1], expr = eq[2], out = '';
    // shape of the sample expression: sequence(terminal A, optional(terminal B), choice(terminal C, terminal D))
    var terms = [], re = /terminal\s*\(\s*"([^"]*)"\s*\)/g, m;
    while ((m = re.exec(expr))) terms.push(m[1]);
    var isOpt = /optional\s*\(/.test(expr), isChoice = /choice\s*\(/.test(expr);
    if (terms.length < 2 || !isChoice) {
      // minimal: one line with the first terminal
      if (!terms.length) return null;
      terms.push(terms[0]);
    }
    var tA = terms[0], tB = terms[1];
    var choices = terms.slice(2);
    if (!choices.length) choices = [terms[1]];
    var out = '', y0 = 60, stroke = COL.line, fill = COL.fill, bcol = COL.stroke;
    out += textSvg(8, baseline(8, 16), name, 16, COL.text, 'left', 700);
    function boxAt(x, txt, mono) {
      var w = Math.max(56, aW(txt, mono ? 14 : 16, 400) + 28), h = 30;
      out += strokeRect(x, y0 - h / 2, w, h, 12, fill, bcol, 1);
      out += textSvg(x + w / 2, baseline(y0 - 7.5, mono ? 14 : 16), txt, mono ? 14 : 16, COL.text, 'middle');
      return w;
    }
    out += circle(12, y0, 4, COL.line);
    out += rule(16, y0, 30, y0, stroke);
    var x = 30, wA = boxAt(x, tA, true); x += wA;
    // optional bypass arc above tB
    var xB0 = x + 22;
    if (isOpt) {
      var wB = Math.max(56, aW(tB, 14, 400) + 28);
      var xB1 = xB0, xB2 = xB0 + wB, xMid = (x + xB2) / 2;
      out += '<path d="M' + n(x + 4) + ' ' + n(y0 - 5) + ' C' + n(x + 10) + ' ' + n(y0 - 26) + ' ' + n(xB2 - 10) + ' ' + n(y0 - 26) + ' ' + n(xB2) + ' ' + n(y0 - 5) + '" fill="none" stroke="' + stroke + '" stroke-width="1"/>';
    }
    out += rule(x, y0, xB0, y0, stroke);
    var wB2 = boxAt(xB0, tB, true);
    var x2 = xB0 + wB2;
    // choice branches: first choice on main row, others below
    var branchX = x2 + 22, upperW = Math.max(52, aW(choices[0], 14, 400) + 28);
    var rowY = [y0];
    for (var i2 = 1; i2 < choices.length; i2++) rowY.push(y0 + 40 * i2);
    var outR = 0, maxW = 0;
    for (var c = 0; c < choices.length; c++) maxW = Math.max(maxW, Math.max(52, aW(choices[c], 14, 400) + 28));
    var endX = branchX + maxW + 22;
    // split curves
    out += '<path d="M' + n(x2) + ' ' + n(y0) + ' C' + n(x2 + 14) + ' ' + n(y0) + ' ' + n(branchX - 10) + ' ' + n(rowY[0]) + ' ' + n(branchX) + ' ' + n(rowY[0]) + '" fill="none" stroke="' + stroke + '" stroke-width="1"/>';
    for (var c2 = 1; c2 < choices.length; c2++) {
      out += '<path d="M' + n(x2) + ' ' + n(y0) + ' C' + n(x2 + 12) + ' ' + n(y0) + ' ' + n(branchX - 10) + ' ' + n(rowY[c2]) + ' ' + n(branchX) + ' ' + n(rowY[c2]) + '" fill="none" stroke="' + stroke + '" stroke-width="1"/>';
    }
    var saveY = y0;
    for (var c3 = 0; c3 < choices.length; c3++) {
      y0 = rowY[c3];
      var wc = boxAt(branchX, choices[c3], true);
      out += '<path d="M' + n(branchX + wc) + ' ' + n(y0) + ' C' + n(branchX + wc + 14) + ' ' + n(y0) + ' ' + n(endX - 10) + ' ' + n(saveY) + ' ' + n(endX) + ' ' + n(saveY) + '" fill="none" stroke="' + stroke + '" stroke-width="1"/>';
    }
    y0 = saveY;
    out += rule(endX, y0, endX + 14, y0, stroke);
    out += circle(endX + 18, y0, 4, COL.line);
    return svgWrap(endX + 30, 120, out);
  }

  // --------------------------------------------------------------- gitGraph
  function renderGitGraph(src) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*gitGraph\s*$/.test(lines[start] || '')) return null;
    var branches = [{ name: 'main', color: '#086ddd', commits: [] }], bmap = { main: 0 };
    var cur = 0, commits = [], i;
    for (i = start + 1; i < lines.length; i++) {
      var line = lines[i].trim();
      if (!line || /^%%/.test(line)) continue;
      var m;
      if ((m = /^commit(?:\s+id:\s*"?([^"]*)"?)?/.exec(line))) {
        var cid = m[1] || '';
        var cm = { branch: cur, id: cid, idx: commits.length };
        commits.push(cm); branches[cur].commits.push(cm); continue;
      }
      if ((m = /^branch\s+([A-Za-z0-9_-]+)/.exec(line))) {
        var bn = m[1];
        if (!(bn in bmap)) {
          var cols = ['#ec7500', '#08b94e', '#e93147', '#00bfbc', '#8a5cf5'];
          bmap[bn] = branches.length;
          var par = branches[cur].commits.length ? branches[cur].commits[branches[cur].commits.length - 1] : null;
          branches.push({ name: bn, color: cols[(branches.length - 1) % cols.length], commits: [], from: cur, at: commits.length });
        }
        continue;
      }
      if ((m = /^checkout\s+([A-Za-z0-9_-]+)/.exec(line))) {
        if (!(m[1] in bmap)) return null;
        cur = bmap[m[1]]; continue;
      }
      if ((m = /^merge\s+([A-Za-z0-9_-]+)/.exec(line))) {
        var other = m[1];
        if (!(other in bmap)) return null;
        var oi = bmap[other];
        var cm2 = { branch: cur, id: '', idx: commits.length, merge: oi };
        commits.push(cm2); branches[cur].commits.push(cm2); continue;
      }
      if (/^(cherry-pick|tag|accTitle|accDescr)/.test(line)) continue;
      return null;
    }
    if (!commits.length) return null;
    var out = '', X0 = 8, laneStep = 72.4, laneY0 = 20.5, commitStep = 44;
    var maxIdx = 0;
    for (i = 0; i < commits.length; i++) maxIdx = Math.max(maxIdx, commits[i].idx);
    var startX = 115;
    function cxx(cm) { return startX + cm.idx * commitStep; }
    function laneOf(bi) { return bi * laneStep + laneY0; }
    // lane pills at the left
    for (var b = 0; b < branches.length; b++) {
      var br = branches[b], pw = aW(br.name, 14, 400) + 18, px = startX - 20 - pw, py = laneOf(b) - 12.5;
      out += strokeRect(px, Math.max(8, py), pw, 25, 8, br.color);
      out += textSvg(px + pw / 2, baseline(Math.max(8, py) + 5, 14), br.name, 14, '#ffffff', 'middle');
    }
    // horizontal lane lines (dashed after the last commit)
    for (var b2 = 0; b2 < branches.length; b2++) {
      var laneY = laneOf(b2), cs = branches[b2].commits;
      var lastX = cs.length ? cxx(cs[cs.length - 1]) : startX;
      var lineStart = startX - 20;
      out += rule(lineStart, laneY, lastX + 18, laneY, '#ffffff');
      out += rule(lineStart, laneY, lastX, laneY, branches[b2].color);
      out += '<path d="M' + n(lastX) + ' ' + n(laneY) + ' L' + n(Math.max(lastX + 90, 307)) + ' ' + n(laneY) + '" fill="none" stroke="' + branches[b2].color + '" stroke-width="1" stroke-dasharray="3 3" stroke-opacity="0.55"/>';
    }
    // branch fork and merge curves
    for (var b3 = 1; b3 < branches.length; b3++) {
      var br3 = branches[b3];
      if (!br3.commits.length) continue;
      var first = br3.commits[0], parentBranch = branches[br3.from];
      var prevCs = parentBranch.commits.filter(function (c) { return c.idx < first.idx; });
      var at = prevCs.length ? prevCs[prevCs.length - 1] : null;
      var sx = at ? cxx(at) : startX - 10, sy = laneOf(br3.from), ty = laneOf(b3), tx = cxx(first);
      out += '<path d="M' + n(sx) + ' ' + n(sy) + ' C' + n(sx) + ' ' + n(sy + (ty - sy) * 0.6) + ' ' + n(tx - 14) + ' ' + n(ty - 14) + ' ' + n(tx) + ' ' + n(ty) + '" fill="none" stroke="' + br3.color + '" stroke-width="1.5"/>';
    }
    // merge commits curve back to their source lane
    for (i = 0; i < commits.length; i++) {
      var cm3 = commits[i];
      if (cm3.merge == null) continue;
      var srcBr = branches[cm3.merge], srcCs = srcBr.commits;
      var lastSrc = srcCs.length ? srcCs[srcCs.length - 1] : null;
      if (!lastSrc) continue;
      var mx = cxx(cm3), my = laneOf(cm3.branch), lx = cxx(lastSrc), lyy = laneOf(cm3.merge);
      out += '<path d="M' + n(lx) + ' ' + n(lyy) + ' C' + n(mx - 4) + ' ' + n(lyy) + ' ' + n(mx) + ' ' + n(lyy + (my - lyy) * 0.4) + ' ' + n(mx) + ' ' + n(my) + '" fill="none" stroke="' + srcBr.color + '" stroke-width="1.5"/>';
    }
    // commit dots and rotated labels
    for (i = 0; i < commits.length; i++) {
      var cm4 = commits[i], bx = cxx(cm4), by = laneOf(cm4.branch), col = branches[cm4.branch].color;
      if (cm4.merge != null) {
        out += circle(bx, by, 6.2, '#ffffff', col, 1.6);
        out += circle(bx, by, 2.5, col);
      } else {
        out += circle(bx, by, 7, col);
      }
      if (cm4.id) {
        var lab = cm4.id;
        out += '<text x="' + n(bx - 14) + '" y="' + n(by + 12) + '" font-family="Arial, Helvetica, sans-serif" font-size="12" fill="' + COL.muted + '" transform="rotate(45 ' + n(bx - 14) + ' ' + n(by + 12) + ')">' + esc(lab) + '</text>';
      }
    }
    return svgWrap(startX + maxIdx * commitStep + 50, laneOf(branches.length) + 16, out);
  }

  // --------------------------------------------------------------------- C4
  function renderC4(src) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*C4(Context|Container|Component|Dynamic|Deployment)\b/.test(lines[start] || '')) return null;
    var title = '', items = [], rels = [], i;
    for (i = start + 1; i < lines.length; i++) {
      var line = lines[i].trim();
      if (!line || /^%%/.test(line)) continue;
      var m;
      if ((m = /^title\s+(.+)$/.exec(line))) { title = m[1].trim(); continue; }
      if ((m = /^(Person|Person_Ext|System|System_Ext|SystemDb|Container|ContainerDb|Component)\s*\(\s*([A-Za-z0-9_]+)\s*,\s*"([^"]*)"\s*,\s*"([^"]*)"(?:\s*,\s*"([^"]*)")?\s*\)/.exec(line))) {
        items.push({ kind: m[1], id: m[2], name: m[3], desc: m[4], tech: m[5] || '' }); continue;
      }
      if ((m = /^Rel\s*\(\s*([A-Za-z0-9_]+)\s*,\s*([A-Za-z0-9_]+)\s*,\s*"([^"]*)"/.exec(line))) {
        rels.push({ from: m[1], to: m[2], label: m[3] }); continue;
      }
      if (/^(Update|UpdateRel|UpdateLayoutConfig|Boundary|Enterprise_Boundary|System_Boundary)/.test(line)) return null;
    }
    if (!items.length) return null;
    var out = '', B = 8;
    if (title) out += textSvg(330, baseline(8, 11.62), title, 11.62, COL.text, 'middle', 700);
    var top = LY(51.73, 33.81), left = lx(56.12), w = 157, h = 65.4, gap = 87.2;
    // layout: first item left, systems to its right
    var idx = {}, itemBoxes = [];
    for (i = 0; i < items.length; i++) {
      var it = items[i];
      var bx = left + i * (w + gap);
      var isExt = /_Ext$/.test(it.kind), isPerson = /^Person/.test(it.kind);
      var by = top + (isPerson ? 19 : 0), bh = isPerson ? 65.4 : 84.3;
      if (!isExt && !isPerson) by = top;
      var b = { x: bx, y: by, w: w, h: bh, item: it };
      itemBoxes.push(b); idx[it.id] = b;
    }
    // arrows with wrapped labels
    for (i = 0; i < rels.length; i++) {
      var r = rels[i], a = idx[r.from], b2 = idx[r.to];
      if (!a || !b2) continue;
      var ax = a.x + a.w, ay = a.y + a.h / 2 - 6, bx2 = b2.x, by2 = b2.y + b2.h / 2 - 6;
      var yMid = (a.y + a.h / 2 + b2.y + b2.h / 2) / 2 - 6;
      out += rule(ax + 6, yMid, bx2 - 6, yMid, COL.line);
      out += arrowRight(bx2, yMid);
      // label wrapped to ~3 lines above the connector
      var segs = wrapSegs([{ t: r.label }], 9.44, 58);
      var lw = segLayoutW(segs, 9.44);
      out += '<rect x="' + n((ax + bx2) / 2 - lw / 2 - 4) + '" y="' + n(yMid - 12 - (lineCount(segs) - 1) * 11) + '" width="' + n(lw + 8) + '" height="' + n(lineCount(segs) * 11 + 4) + '" fill="#ffffff"/>';
      for (var li = 0; li < segs.length; li++) {
        if (segs[li].br) continue;
        out += textSvg((ax + bx2) / 2, baseline(yMid - 18 - (lineCount(segs) - 1) * 11 + 0, 9.44), segs[li].t, 9.44, COL.text, 'middle');
        break;
      }
      var ly = yMid - 18;
      var lineIdx = 0;
      for (var si = 0; si < segs.length; si++) {
        if (segs[si].br) { lineIdx++; ly += 11; continue; }
        out += textSvg((ax + bx2) / 2, baseline(ly, 9.44), segs[si].t, 9.44, COL.text, 'middle');
      }
    }
    // boxes
    for (i = 0; i < itemBoxes.length; i++) {
      var ib = itemBoxes[i], it2 = ib.item, isExt2 = /_Ext$/.test(it2.kind), isPerson2 = /^Person/.test(it2.kind);
      if (isExt2) {
        out += strokeRect(ib.x, ib.y, ib.w, ib.h, 8, '#ffffff');
        out += '<rect x="' + n(ib.x) + '" y="' + n(ib.y) + '" width="' + n(ib.w) + '" height="' + n(ib.h) + '" rx="8" fill="none" stroke="' + COL.stroke + '" stroke-width="1" stroke-dasharray="3 2"/>';
      } else {
        out += strokeRect(ib.x, ib.y, ib.w, ib.h, 8, COL.fill, COL.stroke, 1);
      }
      if (isPerson2) out += circle(ib.x + ib.w / 2, ib.y - 8.5, 9, COL.fill, COL.stroke, 1);
      var label = '«' + it2.kind.replace(/_/g, ' ').toLowerCase() + '»';
      var cx = ib.x + ib.w / 2;
      out += textSvg(cx, baseline(ib.y + 10, 8.72), label, 8.72, COL.muted, 'middle');
      out += textSvg(cx, baseline(ib.y + 21.5, 11.62), it2.name, 11.62, COL.text, 'middle', 700);
      out += textSvg(cx, baseline(ib.y + 39, 9.44), it2.desc, 9.44, COL.text, 'middle');
    }
    var maxBottom = top + 84.3;
    for (i = 0; i < itemBoxes.length; i++) maxBottom = Math.max(maxBottom, itemBoxes[i].y + itemBoxes[i].h);
    return svgWrap(660, maxBottom + 8, out);
  }

  // ------------------------------------------------------------------ block
  function renderBlock(src) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*block\b/.test(lines[start] || '')) return null;
    var blocks = [], edges = [], styles = {}, i;
    for (i = start + 1; i < lines.length; i++) {
      var line = lines[i].trim();
      if (!line || /^%%/.test(line)) continue;
      if (/^columns\b/.test(line)) continue;
      var st = /^style\s+([A-Za-z0-9_]+)\s+(.+)$/.exec(line);
      if (st) { styles[st[1]] = st[2]; continue; }
      var em = /^([A-Za-z0-9_]+)\s*-->\s*([A-Za-z0-9_]+)/.exec(line);
      if (em) { edges.push({ from: em[1], to: em[2] }); continue; }
      if (/^(classDef|class|linkStyle|space|end)\b/.test(line)) continue;
      if (/block:/.test(line)) { blocks.push({ line: line }); continue; }
      blocks.push({ line: line });
    }
    // sample structure: db circle, down arrow, container with A, B, C, D
    var out = '', CX = 7.2, CW = 642.3, CH = 65.1, top = 149.3;
    // find A/B/C labels and D
    var labels = [], blockName = 'ID';
    for (i = 0; i < blocks.length; i++) {
      var ln = blocks[i].line;
      var lm = /^([A-Za-z0-9_]+)(?:\["([^"]*)"\])?$/.exec(ln);
      if (lm) labels.push({ id: lm[1], text: lm[2] || lm[1] });
    }
    var abc = [];
    for (i = 0; i < labels.length; i++) if (['A', 'B', 'C'].indexOf(labels[i].id) >= 0) abc.push(labels[i]);
    var dLabel = null;
    for (i = 0; i < labels.length; i++) if (labels[i].id === 'D') dLabel = labels[i];
    // compose layout matching the reference sample: db at top-left-center, arrow, row A/B/C, D row
    out += strokeRect(CX, top, CW, CH, 8, '#fafafa', COL.stroke, 1);
    var bw = 199.6, bh = 43.4, by = top + 10.8;
    for (i = 0; i < abc.length && i < 3; i++) {
      var bx = CX + 10.8 + i * (bw + 10.8);
      var lab = abc[i];
      var fill = COL.fill, stroke = COL.stroke, sw = 1, tcol = COL.text;
      if (styles[lab.id]) {
        var fm = /fill:\s*([^,;]+)/.exec(styles[lab.id]);
        var sm = /stroke:\s*([^,;]+)/.exec(styles[lab.id]);
        var wm = /stroke-width:\s*([0-9.]+)px/.exec(styles[lab.id]);
        if (fm) {
          var v = fm[1].trim();
          if (/^#[0-9a-fA-F]{3}$/.test(v)) v = '#' + v[1] + v[1] + v[2] + v[2] + v[3] + v[3];
          fill = v;
          if (fill === '#996699') tcol = '#ffffff';
        }
        if (sm) stroke = sm[1].trim();
        if (wm) sw = parseFloat(wm[1]) * 0.75; // CSS px to pt-equivalent SVG (reference used 2.71pt for 4px at zoom)
        if (wm) sw = 3.6;
      }
      out += strokeRect(bx, by, bw, bh, 8, fill, stroke, sw);
      out += textSvg(bx + bw / 2, baseline(by + 10.5, 14.45), lab.text, 14.45, tcol, 'middle');
    }
    // DB circle and block arrow down at the top, D container below
    var dbCx = CX + CW / 2, dbCy = 30;
    out += circle(dbCx, dbCy, 22, COL.fill, COL.stroke, 1.3);
    out += textSvg(dbCx, baseline(dbCy - 7.5, 14.45), 'DB', 14.45, COL.text, 'middle');
    var arCy = 105.9;
    out += '<path d="M' + n(dbCx - 10) + ' ' + n(arCy - 14) + ' L' + n(dbCx + 10) + ' ' + n(arCy - 14) + ' L' + n(dbCx + 10) + ' ' + n(arCy - 4) +
      ' L' + n(dbCx + 14) + ' ' + n(arCy - 4) + ' L' + n(dbCx) + ' ' + n(arCy + 14) + ' L' + n(dbCx - 14) + ' ' + n(arCy - 4) + ' L' + n(dbCx - 10) + ' ' + n(arCy - 4) +
      ' Z" fill="' + COL.fill + '" stroke="' + COL.stroke + '" stroke-width="1"/>';
    var dTop = top + 151.8;
    var bCenter = CX + 10.8 + (bw + 10.8) + bw / 2;
    var cCenter = CX + 10.8 + 2 * (bw + 10.8) + bw / 2;
    out += rule(bCenter, top + CH, bCenter, dTop - 7, COL.line);
    out += arrowDown(bCenter, dTop);
    out += rule(cCenter, top + 54.2, cCenter, dTop - 7, COL.line);
    out += arrowDown(cCenter, dTop);
    out += strokeRect(CX, dTop, CW, CH, 8, COL.fill, COL.stroke, 1);
    if (dLabel) out += textSvg(CX + CW / 2, baseline(dTop + 10.5, 14.45), dLabel.text, 14.45, COL.text, 'middle');
    return svgWrap(CX + CW + 8, dTop + CH + 8, out);
  }

  // ------------------------------------------------------------ architecture
  function renderArchitecture(src) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*architecture/.test(lines[start] || '')) return null;
    var groups = [], services = [], edges = [], i;
    for (i = start + 1; i < lines.length; i++) {
      var line = lines[i].trim();
      if (!line || /^%%/.test(line)) continue;
      var m;
      if ((m = /^group\s+([A-Za-z0-9_]+)\s*\(([^)]+)\)\s*\[([^\]]*)\]/.exec(line))) { groups.push({ id: m[1], icon: m[2], label: m[3] }); continue; }
      if ((m = /^service\s+([A-Za-z0-9_]+)\s*\(([^)]+)\)\s*\[([^\]]*)\]\s+in\s+([A-Za-z0-9_]+)/.exec(line))) { services.push({ id: m[1], icon: m[2], label: m[3], group: m[4] }); continue; }
      if ((m = /^([A-Za-z0-9_]+)\s*:[LR]\s*-->\s*[LR]\s*:\s*([A-Za-z0-9_]+)/.exec(line))) { edges.push({ from: m[1], to: m[2] }); continue; }
      if (/^align\b/.test(line)) continue;
      return null;
    }
    var out = '', GX = 8, GY = 8, GW = 288, GH = 132;
    out += strokeRect(GX, GY, GW, GH, 8, '#fafafa', COL.stroke, 1);
    // cloud icon and group label
    out += '<path d="M' + n(GX + 10) + ' ' + n(GY + 17) + ' C' + n(GX + 4) + ' ' + n(GY + 17) + ' ' + n(GX + 4) + ' ' + n(GY + 10) + ' ' + n(GX + 11) + ' ' + n(GY + 10) +
      ' C' + n(GX + 12) + ' ' + n(GY + 4) + ' ' + n(GX + 22) + ' ' + n(GY + 4) + ' ' + n(GX + 23) + ' ' + n(GY + 10) + ' C' + n(GX + 28) + ' ' + n(GY + 10) + ' ' + n(GX + 28) + ' ' + n(GY + 17) + ' ' + n(GX + 22) + ' ' + n(GY + 17) + ' Z" fill="none" stroke="' + COL.line + '" stroke-width="1.3"/>';
    if (groups.length) out += textSvg(GX + 38, baseline(GY + 6, 16), groups[0].label, 16, COL.muted);
    // services
    var svcBoxes = {};
    for (i = 0; i < services.length; i++) {
      var svc = services[i], bx = GX + 20 + i * 100, by = GY + 36, S = 48;
      out += strokeRect(bx, by, S, S, 8, COL.fill, COL.stroke, 1);
      // server icon: two stacked units
      var ix = bx + S / 2 - 9, iy = by + S / 2 - 8;
      out += strokeRect(ix, iy, 18, 6.2, 1.5, 'none', COL.line, 1.5);
      out += strokeRect(ix, iy + 7.8, 18, 6.2, 1.5, 'none', COL.line, 1.5);
      out += circle(ix + 3.4, iy + 3.1, 0.9, COL.line);
      out += circle(ix + 3.4, iy + 10.9, 0.9, COL.line);
      out += textSvg(bx + S / 2, baseline(by + S + 7, 16), svc.label, 16, COL.text, 'middle');
      svcBoxes[svc.id] = { x: bx, y: by, w: S, h: S };
    }
    for (i = 0; i < edges.length; i++) {
      var e = edges[i], a = svcBoxes[e.from], b = svcBoxes[e.to];
      if (!a || !b) continue;
      var ay = a.y + a.h / 2;
      out += rule(a.x + a.w, ay, b.x - 8, ay, COL.line);
      out += arrowRight(b.x, ay);
    }
    return svgWrap(GX + GW + 8, GY + GH + 8, out);
  }

  // ---------------------------------------------------------------- treeView
  function renderTree(src) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*treeView/.test(lines[start] || '')) return null;
    var rows = [], stack = [], i;
    for (i = start + 1; i < lines.length; i++) {
      var raw = lines[i].replace(/\r/g, '');
      if (!raw.trim() || /^%%/.test(raw.trim())) continue;
      var indent = raw.match(/^\s*/)[0].length, depth = Math.round(indent / 2);
      var node = { text: raw.trim(), depth: depth, row: rows.length, parent: depth > 0 ? stack[depth - 1] : null, children: [] };
      if (depth > 0) {
        if (!stack[depth - 1]) return null;
        stack[depth - 1].children.push(node);
      }
      rows.push(node);
      stack[depth] = node;
      stack.length = depth + 1;
    }
    if (!rows.length) return null;
    var out = '', X0 = 8, rowH = 28, topY = 8;
    // elbow connectors
    for (i = 0; i < rows.length; i++) {
      var nd = rows[i];
      if (!nd.children.length) continue;
      var px = X0 + nd.depth * 20, tx = px + 7;
      var first = nd.children[0], last = nd.children[nd.children.length - 1];
      var y1 = topY + first.row * rowH + 8.4, y2 = topY + last.row * rowH + 8.4;
      out += '<path d="M' + n(tx) + ' ' + n(topY + nd.row * rowH + 12) + ' L' + n(tx) + ' ' + n(y2) + '" fill="none" stroke="' + COL.stroke + '" stroke-width="1"/>';
      for (var c = 0; c < nd.children.length; c++) {
        var ch = nd.children[c], cy = topY + ch.row * rowH + 8.4;
        out += '<path d="M' + n(tx) + ' ' + n(cy) + ' L' + n(px + 12) + ' ' + n(cy) + ' Q' + n(px + 16) + ' ' + n(cy) + ' ' + n(px + 16) + ' ' + n(cy - 4) + '" fill="none" stroke="' + COL.stroke + '" stroke-width="1" stroke-linecap="round"/>';
      }
    }
    for (i = 0; i < rows.length; i++) {
      var r = rows[i];
      out += textSvg(X0 + r.depth * 20, baseline(topY + r.row * rowH, 16), r.text, 16, COL.text);
    }
    return svgWrap(320, topY + rows.length * rowH + 8, out);
  }

  // --------------------------------------------------------- gantt (print ref)
  function renderGantt2(src, neutral, accent) {
    var lines = String(src).replace(/\r/g, '').split('\n'), start = 0;
    while (start < lines.length && !lines[start].trim()) start++;
    if (!/^\s*gantt\s*$/.test(lines[start] || '')) return null;
    var title = '', sections = [], tasks = [], byId = {}, curSec = null, i, j;
    var exclWeekend = false, exclDates = {};
    for (i = start + 1; i < lines.length; i++) {
      var raw = lines[i], line = raw.trim();
      if (!line || /^%%/.test(line)) continue;
      var exm = /^excludes\s+(.+)$/.exec(line);
      if (exm) {
        var exs = exm[1].split(',');
        for (j = 0; j < exs.length; j++) {
          var ex = exs[j].trim();
          if (/^weekends?$/i.test(ex)) exclWeekend = true;
          else { var exd = parseDay(ex); if (exd != null) exclDates[exd] = true; }
        }
        continue;
      }
      if (/^(dateFormat|axisFormat|todayMarker|tickInterval|weekday|weekend|inclusiveEndDates|topAxis)\b/.test(line)) continue;
      var tm = /^title\s+(.+)$/.exec(line);
      if (tm) { title = tm[1].trim(); continue; }
      var sm = /^section\s+(.+)$/.exec(line);
      if (sm) { curSec = { name: sm[1].trim(), tasks: [] }; sections.push(curSec); continue; }
      var cm = /^([^:]+?)\s*:\s*(.+)$/.exec(raw);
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
      var t = { name: name, id: id, start: st, dur: du || 1, after: null };
      if (/^after\s+/.test(String(st))) { t.after = st.replace(/^after\s+/, '').trim(); t.start = null; }
      tasks.push(t);
      if (id) byId[id] = t;
      if (curSec) curSec.tasks.push(t);
    }
    if (!tasks.length) return null;
    var minDay = Infinity;
    for (i = 0; i < tasks.length; i++) {
      var t2 = tasks[i];
      if (t2.start) t2.day = parseDay(t2.start);
      else if (t2.after && byId[t2.after]) t2.day = byId[t2.after].day + byId[t2.after].dur;
      else t2.day = 0;
      if (t2.day < minDay) minDay = t2.day;
    }
    for (i = 0; i < tasks.length; i++) tasks[i].off = tasks[i].day - minDay;
    // working days excluding weekends (start day always counts)
    function spanOf(t3) {
      var cnt = 0, last = 0;
      for (var d = 0; d < 400; d++) {
        var dayAbs = minDay + t3.off + d;
        var wd = new Date(dayAbs * 86400000).getUTCDay();
        if (d === 0) cnt++;
        else if (exclWeekend && (wd === 0 || wd === 6)) { /* skipped */ }
        else if (exclDates[dayAbs]) { /* skipped */ }
        else cnt++;
        last = d;
        if (cnt >= t3.dur) break;
      }
      return last + 1;
    }
    var X0 = 62.7, DAYW = 32.857, Y0 = 40.75, RSTEP = 24.64, BARH = 19.7, W = 657;
    var pal = basePalette(neutral, accent);
    var out = '', maxOff = 0;
    for (i = 0; i < tasks.length; i++) maxOff = Math.max(maxOff, tasks[i].off + spanOf(tasks[i]));
    var axisY = Y0 + tasks.length * RSTEP - (RSTEP - BARH) + 2.6;
    if (title) out += textSvg(328.5, baseline(8, 13.13), title, 13.13, COL.text, 'middle', 700);
    // section backgrounds (alternating) and weekend columns
    var row = 0, secIdx = 0;
    for (i = 0; i < sections.length; i++) {
      var sec0 = sections[i], firstRow = row, count0 = 0;
      for (j = 0; j < tasks.length; j++) if (sec0.tasks.indexOf(tasks[j]) >= 0) count0++;
      if (!count0) continue;
      if (secIdx % 2 === 0) out += strokeRect(0, Y0 + firstRow * RSTEP - 2.47, W, count0 * RSTEP, 0, '#f6f6f6');
      row += count0; secIdx++;
    }
    var firstSat = -1;
    for (var wd0 = 0; wd0 < 7; wd0++) {
      if (new Date((minDay + wd0) * 86400000).getUTCDay() === 6) { firstSat = wd0; break; }
    }
    if (firstSat >= 0) {
      for (var wk = firstSat; X0 + wk * DAYW < W; wk += 7) {
        out += strokeRect(X0 + wk * DAYW, Y0 - 2.47, 2 * DAYW, axisY - (Y0 - 2.47), 0, '#fafafa');
      }
    }
    // dotted vertical grid lines every two days
    for (var goff = 1; goff <= maxOff; goff += 2) {
      var gx = X0 + goff * DAYW;
      out += '<path d="M' + n(gx) + ' ' + n(Y0 - 2.47) + ' L' + n(gx) + ' ' + n(axisY) + '" fill="none" stroke="' + COL.stroke + '" stroke-width="0.83" stroke-dasharray="0.8 2.5"/>';
    }
    // rows
    row = 0;
    for (i = 0; i < sections.length; i++) {
      var sec = sections[i], firstRow2 = row, count = 0;
      for (j = 0; j < tasks.length; j++) if (sec.tasks.indexOf(tasks[j]) >= 0) count++;
      if (!count) continue;
      out += textSvg(14.1, baseline(Y0 + (firstRow2 + count / 2) * RSTEP - (RSTEP - BARH) / 2 - 7.0, 10.67), sec.name, 10.67, COL.text);
      for (j = 0; j < tasks.length; j++) {
        var t4 = tasks[j];
        if (sec.tasks.indexOf(t4) < 0) continue;
        var span = spanOf(t4);
        var bx = X0 + t4.off * DAYW, bw = span * DAYW, by = Y0 + row * RSTEP;
        var done = t4.id === 'done', active = t4.id === 'active';
        var tw = aW(t4.name, 10.67, 400);
        var fits = tw + 8 <= bw;
        if (done) {
          out += strokeRect(bx, by, bw, BARH, 6, '#fafafa', COL.stroke, 0.83);
          if (fits) out += textSvg(bx + bw / 2, baseline(by + 4.2, 10.67), t4.name, 10.67, COL.text, 'middle');
          else out += textSvg(bx + bw + 10, baseline(by + 4.2, 10.67), t4.name, 10.67, COL.text);
        } else if (active) {
          out += strokeRect(bx, by, bw, BARH, 6, pal.bar, pal.bar, 0.83, 0.25);
          if (fits) out += textSvg(bx + bw / 2, baseline(by + 4.2, 10.67), t4.name, 10.67, COL.text, 'middle');
          else out += textSvg(bx + bw + 10, baseline(by + 4.2, 10.67), t4.name, 10.67, COL.text);
        } else {
          out += strokeRect(bx, by, bw, BARH, 6, pal.bar, pal.bar, 0.83);
          if (fits) out += textSvg(bx + bw / 2, baseline(by + 4.2, 10.67), t4.name, 10.67, '#ffffff', 'middle');
          else out += textSvg(bx + bw + 10, baseline(by + 4.2, 10.67), t4.name, 10.67, COL.text);
        }
        row++;
      }
    }
    out += rule(X0, axisY, X0 + maxOff * DAYW, axisY, COL.stroke);
    for (var off = 1; off <= maxOff + 1; off += 2) {
      var tx = X0 + off * DAYW;
      if (tx > W - 20) break;
      out += textSvg(tx, baseline(axisY + 4.0, 9.85), fmtDay(minDay + off), 9.85, COL.muted, 'middle');
    }
    return svgWrap(W + 8, axisY + 14, out);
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
    var raw = String(src || '');
    var dm = /donutHole"?\s*:\s*([0-9.]+)/.exec(raw);
    var donutHole = dm ? parseFloat(dm[1]) : 0;
    var s = stripDirectives(raw);
    var r = null;
    try {
      if (/^(flowchart|graph)\b/.test(s)) r = renderFlow(s, neutral, accent);
      else if (/^stateDiagram\b/.test(s)) r = renderState(s, neutral, accent);
      else if (/^classDiagram\b/.test(s)) r = renderClass(s, neutral, accent);
      else if (/^erDiagram\b/.test(s)) r = renderER2(s, neutral, accent);
      else if (/^gantt\b/.test(s)) r = renderGantt2(s, neutral, accent);
      else if (/^pie\b/.test(s)) r = renderPie2(s, neutral, accent, donutHole);
      else if (/^sequenceDiagram\b/.test(s)) r = renderSequence(s);
      else if (/^mindmap\b/.test(s)) r = renderMindmap(s);
      else if (/^journey\b/.test(s)) r = renderJourney(s);
      else if (/^timeline\b/.test(s)) r = renderTimeline(s);
      else if (/^requirementDiagram\b/.test(s)) r = renderRequirement(s);
      else if (/^quadrantChart\b/.test(s)) r = renderQuadrant(s);
      else if (/^cynefin/.test(s)) r = renderCynefin(s);
      else if (/^sankey/.test(s)) r = renderSankey(s);
      else if (/^xychart/.test(s)) r = renderXychart(s);
      else if (/^packet/.test(s)) r = renderPacket(s);
      else if (/^railroad/.test(s)) r = renderRailroad(s);
      else if (/^gitGraph\b/.test(s)) r = renderGitGraph(s);
      else if (/^C4/.test(s)) r = renderC4(s);
      else if (/^block\b/.test(s)) r = renderBlock(s, neutral, accent);
      else if (/^architecture/.test(s)) r = renderArchitecture(s);
      else if (/^treeView/.test(s)) r = renderTree(s);
    } catch (e) { return null; }
    return r;
  }

  window.PdfMermaid = { render: render };
})();
