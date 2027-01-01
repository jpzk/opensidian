#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
# #275 DOM check, run on a macOS runner in WebKit (Safari via safaridriver = the engine of the
# app's WKWebView): the REAL ui/style.css + the REAL #wframe markup from ui/index.html are put in
# a page, then the computed styles are read with and without html.os-mac (the class main.js sets
# when navigator.platform says Mac; Linux and Windows never get it).
#   os-mac : #wframe display none (no gray block at the top right), no row reserves anything
#            for it (.tabbar padding-right 0px; #rtabs keeps its own base padding - the same
#            computed padding-right as on Linux - and a probe block in it gets the full content
#            width: reserve 0px, no ::before float), the left traffic-light inset (30px) stays
#   linux / windows (no class): #wframe shown at the top right, 140x32, its 3 buttons shown,
#            the row reserves 140px - byte-for-byte the pre-#275 behaviour. #580: the right sidebar
#            tab row (#rtabs) wraps, so it reserves the corner with a 134x26 float (::before) beside
#            its first row only (none on macOS); the pane tab bar keeps its 140px padding
#   Two layouts are built: right sidebar OPEN (#rtabs.wfinset carries the reservation, the pane .tabbar has no
#            .wfinset; #wframe at the window corner 0,0,140,32) and right sidebar CLOSED (#641 6210d663: the pane's
#            .tabbar.wfinset carries it; #wframe sits in the card's tab strip -gap,gap,140,header on Linux/Windows,
#            hidden on macOS)
# Needs: safaridriver (macOS), curl, jq. Prints one line per platform + PASS/FAIL; rc 0 = PASS.
set -euo pipefail
R=$(cd "$(dirname "$(readlink -f "$0")")/../.." && pwd)
P=${PORT:-4445}; say(){ echo "[chrome-dom] $*"; }
FRAME=$(sed -n '/^<div id="wframe">/,/^<\/div>/p' "$R/ui/index.html")
[ -n "$FRAME" ] || { say "FAIL: no #wframe markup in ui/index.html"; exit 1; }
safaridriver -p "$P" & SD=$!
trap 'curl -s -X DELETE "http://127.0.0.1:$P/session/${SID:-x}" >/dev/null 2>&1 || true; kill $SD 2>/dev/null || true' EXIT
for i in $(seq 1 30); do curl -sf "http://127.0.0.1:$P/status" >/dev/null && break; sleep 1; done
SID=$(curl -sf -X POST "http://127.0.0.1:$P/session" -H 'Content-Type: application/json' \
      -d '{"capabilities":{"alwaysMatch":{"browserName":"safari"}}}' | jq -r '.value.sessionId')
[ -n "$SID" ] && [ "$SID" != null ] || { say "FAIL: no safaridriver session"; exit 1; }
say "safaridriver session $SID"
curl -sf -X POST "http://127.0.0.1:$P/session/$SID/url" -H 'Content-Type: application/json' -d '{"url":"about:blank"}' >/dev/null
JS='const [css, frame, mac] = arguments;
document.head.innerHTML = ""; const st = document.createElement("style"); st.textContent = css; document.head.appendChild(st);
document.documentElement.classList.toggle("os-mac", mac);
const cs = s => getComputedStyle(document.querySelector(s));
const lay = closed => { document.body.innerHTML = "<div class=\"app-container\">" + frame +
  "<div id=\"ribbon\"></div><div id=\"stabs\"></div>" +
  (closed ? "" : "<div id=\"rtabs\" class=\"wfinset\" style=\"width:400px\"><div id=\"rprobe\" style=\"overflow:hidden;height:1px\"></div></div>") +
  "<div class=\"tabbar" + (closed ? " wfinset" : "") + "\" style=\"width:400px\"></div></div>"; };
const rect = () => (r => [Math.round(r.right - window.innerWidth), r.top, r.width, r.height].join(","))(document.getElementById("wframe").getBoundingClientRect());
const shown = () => [...document.getElementById("wframe").querySelectorAll("button")].filter(b => getComputedStyle(b).display !== "none" && b.getBoundingClientRect().width > 0).length;
lay(false);
const o = { cls: document.documentElement.className || "-", wframe: cs("#wframe").display, wframe_rect: rect(),
  wframe_bg: cs("#wframe").backgroundColor, buttons_shown: shown(),
  rtabs_pr: cs("#rtabs").paddingRight, rtabs_pl: cs("#rtabs").paddingLeft,
  rtabs_reserve: Math.round((t => (t.clientWidth - parseFloat(cs("#rtabs").paddingLeft) - parseFloat(cs("#rtabs").paddingRight)) - document.getElementById("rprobe").getBoundingClientRect().width)(document.getElementById("rtabs"))) + "px",
  rtabs_res: (b => b.display === "none" ? "none" : [b.cssFloat, b.width, b.height].join(","))(getComputedStyle(document.querySelector("#rtabs"), "::before")),
  ribbon_pt: cs("#ribbon").paddingTop, stabs_pt: cs("#stabs").paddingTop };
lay(true);
return Object.assign(o, { tabbar_pr: cs(".tabbar.wfinset").paddingRight, wframe_closed: cs("#wframe").display, wframe_rect_closed: rect(),
  buttons_shown_closed: shown(), deco_gap: parseFloat(cs("#wframe").getPropertyValue("--os-deco-gap")),
  header_h: parseFloat(cs("#wframe").getPropertyValue("--header-height")) });'
run(){ jq -n --arg s "$JS" --rawfile css "$R/ui/style.css" --arg fr "$FRAME" --argjson m "$1" '{script:$s,args:[$css,$fr,$m]}' \
  | curl -sf -X POST "http://127.0.0.1:$P/session/$SID/execute/sync" -H 'Content-Type: application/json' -d @- | jq -c '.value'; }
MAC=$(run true); LIN=$(run false)
say "macos         $MAC"; say "linux/windows $LIN"
ok=1; chk(){ local j=$1 k=$2 want=$3 got; got=$(jq -r ".$k" <<<"$j"); if [ "$got" = "$want" ]; then say "  ok   $4 $k=$got"; else say "  FAIL $4 $k=$got want $want"; ok=0; fi; }
# padding-right <= padding-left (numeric px): the row keeps its own small padding, never a padding-sized
# reserve for the window controls - a shared padding-right of e.g. 140px fails here on BOTH platforms
chk_pad(){ local j=$1 pr pl; pr=$(jq -r .rtabs_pr <<<"$j"); pl=$(jq -r .rtabs_pl <<<"$j")
  if awk -v r="${pr%px}" -v l="${pl%px}" 'BEGIN{exit !(r ~ /^[0-9.]+$/ && l ~ /^[0-9.]+$/ && r+0 <= l+0)}'
  then say "  ok   $2 rtabs_pr=$pr <= rtabs_pl=$pl"; else say "  FAIL $2 rtabs_pr=$pr > rtabs_pl=$pl (padding reserve)"; ok=0; fi; }
chk "$MAC" wframe none macos; chk "$MAC" tabbar_pr 0px macos
# bot review #587: #rtabs keeps its base padding (6px) on macOS too, so the reservation is proven gone by
# what it takes away from the row, not by a zero padding: the right padding is the SAME as on Linux and
# no larger than the left one (no padding-based reserve on either, review of #600), and a BFC probe block
# in the row gets its whole content width
chk "$MAC" rtabs_pr "$(jq -r .rtabs_pr <<<"$LIN")" macos; chk "$MAC" rtabs_reserve 0px macos
chk_pad "$MAC" macos; chk_pad "$LIN" linux/windows
chk "$MAC" ribbon_pt 30px macos; chk "$MAC" stabs_pt 30px macos; chk "$MAC" buttons_shown 0 macos
chk "$LIN" cls - linux/windows; chk "$LIN" wframe block linux/windows; chk "$LIN" wframe_rect 0,0,140,32 linux/windows
chk "$MAC" rtabs_res none macos
chk "$LIN" buttons_shown 3 linux/windows; chk "$LIN" rtabs_res right,134px,26px linux/windows; chk "$LIN" tabbar_pr 140px linux/windows
chk "$LIN" rtabs_reserve 134px linux/windows
# #641 (6210d663) RIGHT SIDEBAR CLOSED (second layout of the JS: the reservation is on the pane's .tabbar.wfinset, no
# #rtabs): the window controls sit in the top-right card's tab strip - #wframe moves in by --os-deco-gap from the top
# and the right and takes the strip height (--header-height). The open layout above keeps the window corner: 0,0,140,32.
G=$(jq -r .deco_gap <<<"$LIN"); HH=$(jq -r .header_h <<<"$LIN")
if awk -v g="$G" -v h="$HH" 'BEGIN{exit !(g ~ /^[0-9.]+$/ && h ~ /^[0-9.]+$/ && g+0 > 0 && h+0 > 0)}'
then say "  ok   linux/windows deco_gap=$G header_h=$HH"; else say "  FAIL linux/windows deco_gap=$G header_h=$HH (want both > 0)"; ok=0; fi
chk "$LIN" wframe_closed block linux/windows; chk "$LIN" wframe_rect_closed "-$G,$G,140,$HH" linux/windows
chk "$LIN" buttons_shown_closed 3 linux/windows; chk "$MAC" wframe_closed none macos
[ $ok = 1 ] && { say PASS; exit 0; } || { say FAIL; exit 1; }
