// SPDX-License-Identifier: GPL-3.0-or-later
// Shared SVG scrubber for Mermaid output (reading view, Live Preview and the
// PDF print page). Parsing is inert; the imported tree may contain only SVG
// elements, no scripts/foreignObject/on* handlers, no external href/url() and
// no non-fragment references. Gantt duplicate date ticks are removed here so
// the app and the PDF show the same axis.
(function () {
  'use strict';
  var SVGNS = 'http://www.w3.org/2000/svg';
  var BAD_EL={script:1,foreignobject:1,iframe:1,object:1,embed:1,link:1,meta:1,image:1,animate:1,set:1,animatemotion:1,animatetransform:1,handler:1,listener:1};
  var EXT_URL=/url\s*\(\s*(?!['"]?\s*#)[^)]*\)/gi;
  function cleanStyle(t){ return String(t).replace(/@import[^;]*;?/gi,'').replace(EXT_URL,'none').replace(/expression\s*\(|javascript:/gi,''); }
  function scrub(n){
    var kids=Array.prototype.slice.call(n.children);
    for(var i=0;i<kids.length;i++){
      var c=kids[i];
      if(BAD_EL[c.localName.toLowerCase()]||(c.namespaceURI!==SVGNS&&c.localName.toLowerCase()!=='style')){ c.remove(); continue; }
      var attrs=Array.prototype.slice.call(c.attributes);
      for(var j=0;j<attrs.length;j++){
        var a=attrs[j],k=a.name.toLowerCase(),v=a.value;
        if(k.indexOf('on')===0) c.removeAttribute(a.name);
        else if((k==='href'||k==='xlink:href'||k.slice(-5)===':href'||k==='src'||k==='action'||k==='formaction')&&!/^#/.test(v.trim())) c.removeAttribute(a.name);
        else if(k==='style'||/url\s*\(/i.test(v)) c.setAttribute(a.name,cleanStyle(v));
      }
      if(c.localName.toLowerCase()==='style') c.textContent=cleanStyle(c.textContent);
      else scrub(c);
    }
    return n;
  }
  /* Mermaid 12 labels both the day and the half-day tick with the same date in a
     gantt header, so every date prints twice on top of itself. Keep one tick per
     distinct date; a day-based axis then spaces its labels like the reference. */
  function dedupeGantt(r){
    if(!r||r.getAttribute('aria-roledescription')!=='gantt') return r;
    var grids=r.querySelectorAll('g.grid');
    for(var g=0;g<grids.length;g++){
      var ticks=Array.prototype.slice.call(grids[g].querySelectorAll('g.tick'));
      var last=null;
      for(var i=0;i<ticks.length;i++){
        var tx=ticks[i].querySelector('text');
        var lb=tx?String(tx.textContent||'').trim():'';
        if(lb&&lb===last){ if(ticks[i].parentNode) ticks[i].parentNode.removeChild(ticks[i]); continue; }
        last=lb;
      }
    }
    return r;
  }
  function toSvg(text){
    var doc=new DOMParser().parseFromString(String(text||''),'image/svg+xml');
    var r=doc.documentElement;
    if(!r||r.localName!=='svg'||r.namespaceURI!==SVGNS||doc.querySelector('parsererror')) throw new Error('Mermaid produced no SVG');
    var attrs=Array.prototype.slice.call(r.attributes);
    for(var i=0;i<attrs.length;i++){
      var a=attrs[i],k=a.name.toLowerCase();
      if(k.indexOf('on')===0||k.slice(-5)===':href'||k==='href') r.removeAttribute(a.name);
      else if(k==='style') r.setAttribute(a.name,cleanStyle(a.value));
    }
    return document.importNode(dedupeGantt(scrub(r)),true);
  }
  window.MermaidScrub = Object.freeze({ cleanStyle: cleanStyle, scrub: scrub, dedupeGantt: dedupeGantt, toSvg: toSvg });
})();
