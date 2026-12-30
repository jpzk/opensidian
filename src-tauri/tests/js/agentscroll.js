// SPDX-License-Identifier: GPL-3.0-or-later
/* issue #716: the scroll rules of the agent chat log. Evaluated by tests/agentscroll.rs (JavaScriptCore)
   after logMoved / logWheel / logPlace, taken from ui/agentchat.js as they are. Its value is "ok" or the
   first step that failed. The fake log clamps scrollTop like a browser does. */
(function () {
  var L = { _t: 0, scrollHeight: 100, clientHeight: 300 };
  Object.defineProperty(L, "scrollTop", {
    get: function () { L._t = Math.max(0, Math.min(L._t, L.scrollHeight - L.clientHeight)); return L._t; },
    set: function (v) { L._t = v; void L.scrollTop; }
  });
  var bottom = function () { return L.scrollTop === Math.max(0, L.scrollHeight - L.clientHeight); };
  var grow = function (px) { L.scrollHeight += px; logPlace(L); };
  var user = function (dy) { L.scrollTop = L.scrollTop + dy; logMoved(L); };       // a scroll event the user caused
  var wheel = function (dy, pre) { logWheel(L, { deltaY: dy, target: { closest: function () { return pre || null; } } }); };
  var bad = "";
  var is = function (what, c) { if (!c && !bad) bad = what + " (top " + L.scrollTop + " of " + (L.scrollHeight - L.clientHeight) + ", follow " + follow + ")"; };

  wheel(-100); grow(50); is("a wheel over a log with nothing to scroll does not stop following", follow);
  for (var i = 0; i < 10; i++) grow(40);
  is("streamed text stays in view", bottom());
  grow(900); is("a block taller than the log (a table) stays in view", bottom());
  user(-10); grow(5); is("a nudge that stays at the end keeps following", follow && bottom());
  user(-200); var at = L.scrollTop; grow(400);
  is("scrolling up stops it", !follow && L.scrollTop === at);
  user(50); grow(100); is("scrolling down, not to the end, does not resume", !follow && L.scrollTop === at + 50);
  user(1e6); grow(300); is("back at the end resumes", follow && bottom());
  at = L.scrollTop; wheel(-100); grow(300); is("wheel up holds before its first step", !follow && L.scrollTop === at);
  user(1e6); wheel(-100, { scrollTop: 40 }); grow(80); is("wheel up inside a scrolled tool result keeps following", follow && bottom());
  L.scrollTop = L.scrollTop - 200; grow(120); is("a scroll whose event is still on its way counts", !follow);

  // a repaint while reading: the new log starts short (plain text) and grows as the markdown arrives
  at = L.scrollTop; var full = L.scrollHeight;
  L.scrollHeight = 500; L._t = 0; logTop = 0; logOwe = at; logPlace(L);
  is("a short repaint does not start following", !follow);
  L.scrollHeight = full; logPlace(L); is("the reading place comes back", !follow && L.scrollTop === at);

  // hidden and shown again; the engine may have reset the scroll
  L.clientHeight = 0; logPlace(L); L.clientHeight = 300; L._t = 0; logPlace(L);
  is("reading place kept while hidden", !follow && L.scrollTop === at);
  user(1e6); L.clientHeight = 0; logPlace(L); L.scrollHeight += 500; L.clientHeight = 300; L._t = 0; logPlace(L);
  is("still at the end after being hidden", follow && bottom());
  return bad || "ok";
})()
