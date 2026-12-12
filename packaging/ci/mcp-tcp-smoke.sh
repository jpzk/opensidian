#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mcp-tcp-smoke.sh [binary] — end-to-end smoke of per-vault agent access and its optional
# TCP transport (Streamable HTTP), design/mcp-design.md §2, §3, §9.
#
# SMOKE_DISPLAY=:N uses an already running X display instead of starting Xvfb.
# Run from the repo root after a build (needs Xvfb, xdotool, curl; on Fedora:
# `sudo dnf install -y xorg-x11-server-Xvfb xdotool`):
#   (cd src-tauri && cargo build --locked -j1) && packaging/ci/mcp-tcp-smoke.sh
# [binary] defaults to src-tauri/target/debug/opensidian.
#
# What it does, as a user would:
#   1. temp HOME with two vaults, A and B. ~/.opensidian.json: agent access on; vault A
#      served with its TCP port on (127.0.0.1, a fixed port from the auto range, a fresh
#      random test token); vault B has an entry with its own switch OFF but a TCP port
#      and token set, and its .obsidian/core-plugins.json says "agent-access": true —
#      neither may serve it.
#   2. starts the app on A and on B (one process each) under Xvfb.
#   3. vault A over TCP with curl:
#        initialize without a token           -> 401, no dialog
#        initialize with a wrong token        -> 401
#        initialize with a foreign Origin     -> 403 (token valid), no dialog
#        initialize with a foreign Host       -> 403
#        GET /mcp (no stream offered)         -> 405
#        initialize with the token: the native connect question comes up and this
#        script presses Allow with xdotool -> 200, an Mcp-Session-Id from the server
#        tools/list in that session           -> 200, lists note_read
#        DELETE the session                   -> 200; the session id is then unknown (404)
#   4. vault B: no agent socket of its own, its TCP port refuses connections, and
#      `opensidian --mcp --vault B` is refused. B's core-plugins.json is left as written.
# The token is passed to curl in a 0600 header file, never on a command line or in a URL.
# Output: timestamped log; last line "RESULT: PASS" | "RESULT: FAIL <why>" (rc 0 / 1).
set -uo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
APP=$(realpath "${1:-$ROOT/src-tauri/target/debug/opensidian}")
say() { echo "[$(date -u +%H:%M:%S)] mcp-tcp-smoke: $*"; }
fail() {
  say "app A output tail:"; tail -n 30 "$W/appA.log" 2>/dev/null
  say "app B output tail:"; tail -n 15 "$W/appB.log" 2>/dev/null
  echo "RESULT: FAIL $*"; exit 1
}
ok() { say "ok: $*"; }
for c in $([ -n "${SMOKE_DISPLAY:-}" ] || echo Xvfb) xdotool curl sha256sum od; do command -v "$c" >/dev/null || { echo "RESULT: FAIL $c not installed"; exit 1; }; done
[ -x "$APP" ] || { echo "RESULT: FAIL no app binary at $APP"; exit 1; }

# /tmp, not $TMPDIR: the vault picker refuses vaults under a dot directory
W=$(mktemp -d /tmp/opensidian-mcp-tcp.XXXXXX); XP=; AP=; BP=
cleanup() {
  for p in $AP $BP; do kill "$p" 2>/dev/null; done; sleep 1
  for p in $AP $BP; do kill -9 "$p" 2>/dev/null; done
  [ -z "$XP" ] || kill "$XP" 2>/dev/null
  rm -rf "$W"
}
trap cleanup EXIT
umask 077
mkdir -m 700 "$W/run"; mkdir -p "$W/A/.obsidian" "$W/B/.obsidian"
printf '# Smoke A\n\nThe agent reads this line.\n' > "$W/A/smoke.md"
printf '# Smoke B\n\nNo agent may read this.\n' > "$W/B/secret.md"
printf '{"agent-access":true,"file-recovery":true}\n' > "$W/B/.obsidian/core-plugins.json"
CP_SUM=$(sha256sum < "$W/B/.obsidian/core-plugins.json")

# a vault's id: the first 16 bytes of sha256(canonical path), hex (filehist::vault_id)
vid() { printf '%s' "$(realpath "$1")" | sha256sum | cut -c1-32; }
IDA=$(vid "$W/A"); IDB=$(vid "$W/B")
closed() { curl -s -o /dev/null --max-time 3 "http://127.0.0.1:$1/mcp"; [ $? -eq 7 ]; }
PA=; PB=
for p in $(seq 47250 47259); do
  closed "$p" || continue
  if [ -z "$PA" ]; then PA=$p; elif [ -z "$PB" ]; then PB=$p; break; fi
done
[ -n "$PA" ] && [ -n "$PB" ] || fail "no two free ports in 47250-47259"
tok() { od -An -tx1 -N32 /dev/urandom | tr -d ' \n'; }
TA=$(tok); TB=$(tok)
[ ${#TA} -eq 64 ] && [ ${#TB} -eq 64 ] || fail "could not make test tokens"
# A: served, TCP on. B: an entry with its own switch off (an entry without "served" and
# without "folder" is one from before per-vault access and would follow the master switch)
printf '{"agentAccess":{"enabled":true,"vaults":{"%s":{"served":true,"tcp":{"on":true,"port":%s,"token":"%s"}},"%s":{"served":false,"tcp":{"on":true,"port":%s,"token":"%s"}}}}}\n' \
  "$IDA" "$PA" "$TA" "$IDB" "$PB" "$TB" > "$W/.opensidian.json"
H="$W/hdr"; mkdir -m 700 "$H"
printf 'Authorization: Bearer %s\n' "$TA" > "$H/good"
printf 'Authorization: Bearer %s\n' "$TB" > "$H/wrong"   # B's token is not A's
printf 'Content-Type: application/json\nAccept: application/json, text/event-stream\n' > "$H/json"
unset TA TB
export HOME="$W" XDG_RUNTIME_DIR="$W/run" XDG_CONFIG_HOME="$W/.config" XDG_DATA_HOME="$W/.local/share"
unset WAYLAND_DISPLAY FLATPAK_ID
say "vault A $IDA port $PA; vault B $IDB port $PB"

if [ -n "${SMOKE_DISPLAY:-}" ]; then export DISPLAY="$SMOKE_DISPLAY"; else
for n in $(seq 90 130); do [ -e "/tmp/.X11-unix/X$n" ] || [ -e "/tmp/.X$n-lock" ] || break; done
export DISPLAY=":$n"
Xvfb "$DISPLAY" -screen 0 1280x800x24 -nolisten tcp >"$W/xvfb.log" 2>&1 & XP=$!
fi
for i in $(seq 20); do xdotool getdisplaygeometry >/dev/null 2>&1 && break; sleep 0.5; done
xdotool getdisplaygeometry >/dev/null 2>&1 || fail "Xvfb did not start on $DISPLAY"
say "Xvfb on $DISPLAY, HOME=$W"

run_app() { env LIBGL_ALWAYS_SOFTWARE=1 WEBKIT_DISABLE_DMABUF_RENDERER=1 NO_AT_BRIDGE=1 "$APP" "$1" >"$2" 2>&1 & }
run_app "$W/A" "$W/appA.log"; AP=$!
SOCKA="$W/run/opensidian/mcp-${IDA:0:12}.sock"; SOCKB="$W/run/opensidian/mcp-${IDB:0:12}.sock"
for i in $(seq 120); do
  kill -0 "$AP" 2>/dev/null || { AP=; fail "app A exited before its agent socket appeared"; }
  [ -S "$SOCKA" ] && ! closed "$PA" && break; sleep 1
done
[ -S "$SOCKA" ] || fail "no agent socket for vault A at $SOCKA after 120s"
closed "$PA" && fail "vault A's TCP port $PA is not listening"
ok "vault A served: socket $(stat -c '%a' "$SOCKA") $SOCKA, TCP 127.0.0.1:$PA"
grep -q "TCP listening on 127.0.0.1:$PA" "$W/appA.log" && ok "app log: TCP listening on 127.0.0.1:$PA"

run_app "$W/B" "$W/appB.log"; BP=$!
for i in $(seq 120); do
  kill -0 "$BP" 2>/dev/null || { BP=; fail "app B exited"; }
  [ -n "$(xdotool search --onlyvisible --pid "$BP" 2>/dev/null)" ] && break; sleep 1
done
[ -n "$(xdotool search --onlyvisible --pid "$BP" 2>/dev/null)" ] || fail "app B shows no window after 120s"
sleep 8   # B's boot: the agent setup runs once its vault is open
say "app B pid $BP up"

INIT='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"mcp-tcp-smoke","version":"1"}}}'
URL="http://127.0.0.1:$PA/mcp"
# post <out-prefix> <curl args...>: prints the status code; headers in <prefix>.h, body in <prefix>.b
post() { local o=$1; shift; curl -s --max-time 90 -D "$o.h" -o "$o.b" -w '%{http_code}' "$@"; }
dialog() { xdotool search --name "allow agent to connect" 2>/dev/null; }

c=$(post "$W/r1" -H @"$H/json" --data-binary "$INIT" "$URL"); [ "$c" = 401 ] || fail "no token: got $c, want 401"
grep -qi '^WWW-Authenticate: Bearer' "$W/r1.h" || fail "401 without WWW-Authenticate"
[ -z "$(dialog)" ] || fail "a dialog came up for a request without a token"
ok "initialize without a token refused: 401, no dialog"
c=$(post "$W/r2" -H @"$H/json" -H @"$H/wrong" --data-binary "$INIT" "$URL"); [ "$c" = 401 ] || fail "wrong token: got $c, want 401"
ok "initialize with a wrong token refused: 401"
c=$(post "$W/r3" -H @"$H/json" -H @"$H/good" -H 'Origin: http://evil.example' --data-binary "$INIT" "$URL"); [ "$c" = 403 ] || fail "foreign Origin: got $c, want 403"
[ -z "$(dialog)" ] || fail "a dialog came up for a request with a foreign Origin"
ok "initialize with the token and a foreign Origin refused: 403, no dialog"
c=$(post "$W/r4" -H @"$H/json" -H @"$H/good" -H 'Host: evil.example' --data-binary "$INIT" "$URL"); [ "$c" = 403 ] || fail "foreign Host: got $c, want 403"
ok "initialize with the token and a foreign Host refused: 403"
grep -qi '^Access-Control-' "$W"/r[1-4].h && fail "a response carries a CORS header"
ok "no Access-Control-* header on any answer"
c=$(post "$W/r5" -H @"$H/good" "$URL"); [ "$c" = 405 ] || fail "GET: got $c, want 405"
ok "GET /mcp: 405 (no server stream)"

post "$W/r6" -H @"$H/json" -H @"$H/good" --data-binary "$INIT" "$URL" > "$W/r6.code" & CP=$!
pressed=
for i in $(seq 120); do
  kill -0 "$CP" 2>/dev/null || break
  w=$(dialog | tail -n 1)
  if [ -n "$w" ] && [ -z "$pressed" ]; then
    say "consent dialog up: window $w '$(xdotool getwindowname "$w")' -> pressing Allow (alt+a)"
    xdotool windowfocus --sync "$w"; xdotool key --window "$w" --clearmodifiers alt+a; pressed=1
  fi
  sleep 0.5
done
wait "$CP"; c=$(cat "$W/r6.code")
[ -n "$pressed" ] || fail "the connection with a valid token did not ask the user"
[ "$c" = 200 ] || fail "initialize with token after Allow: got $c, want 200: $(head -c 300 "$W/r6.b")"
grep -q '"result"' "$W/r6.b" && grep -q '"protocolVersion"' "$W/r6.b" || fail "initialize result missing: $(head -c 300 "$W/r6.b")"
SID=$(grep -i '^Mcp-Session-Id:' "$W/r6.h" | head -n 1 | cut -d: -f2- | tr -d ' \r')
[ ${#SID} -ge 16 ] || fail "no Mcp-Session-Id from the server"
ok "initialize with the token: native question answered Allow -> 200, server session id (${#SID} chars)"
grep -q "TCP connection of \"mcp-tcp-smoke\" (self-reported) from 127.0.0.1 allowed" "$W/appA.log" && ok "app log names the client and its address"
grep -qF "$SID" "$W/appA.log" && fail "the session id appears in the app log"

S=(-H @"$H/json" -H @"$H/good" -H "Mcp-Session-Id: $SID" -H 'MCP-Protocol-Version: 2025-06-18')
c=$(post "$W/r7" "${S[@]}" --data-binary '{"jsonrpc":"2.0","method":"notifications/initialized"}' "$URL"); [ "$c" = 202 ] || fail "initialized: got $c, want 202"
c=$(post "$W/r8" "${S[@]}" --data-binary '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' "$URL"); [ "$c" = 200 ] || fail "tools/list: got $c"
grep -q '"note_read"' "$W/r8.b" || fail "tools/list lacks note_read: $(head -c 300 "$W/r8.b")"
ok "tools/list in the session: 200, $(grep -o '"name":"[a-z_]*"' "$W/r8.b" | wc -l) names, note_read among them"
c=$(post "$W/r9" "${S[@]}" --data-binary '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"note_read","arguments":{"path":"smoke.md"}}}' "$URL")
[ "$c" = 200 ] && grep -q 'The agent reads this line.' "$W/r9.b" || fail "note_read over TCP: $c $(head -c 300 "$W/r9.b")"
ok "note_read over TCP returns vault A's note"
c=$(post "$W/r10" -X DELETE "${S[@]}" "$URL"); [ "$c" = 200 ] || fail "DELETE: got $c, want 200"
c=$(post "$W/r11" "${S[@]}" --data-binary '{"jsonrpc":"2.0","id":4,"method":"tools/list"}' "$URL"); [ "$c" = 404 ] || fail "after DELETE: got $c, want 404"
ok "DELETE ends the session; its id is then unknown (404)"

# vault B: its own switch is off, whatever its TCP entry and core-plugins.json say
kill -0 "$BP" 2>/dev/null || fail "app B is not running"
[ -e "$SOCKB" ] && fail "vault B has an agent socket at $SOCKB"
ok "vault B: no agent socket ($SOCKB absent)"
closed "$PB" || fail "vault B's TCP port $PB accepts connections"
ok "vault B: TCP port $PB refuses connections"
out=$(printf '%s\n' "$INIT" | timeout 20 "$APP" --mcp --vault "$W/B" 2>&1); rc=$?
say "opensidian --mcp --vault B: rc=$rc: $(printf '%s' "$out" | head -c 200)"
[ $rc -ne 0 ] && ! printf '%s' "$out" | grep -q '"result"' || fail "the bridge connected to vault B"
ok "opensidian --mcp --vault B refused"
grep -q '\[agent\] serving\|TCP listening' "$W/appB.log" && fail "app B logs serving agent access"
[ "$(sha256sum < "$W/B/.obsidian/core-plugins.json")" = "$CP_SUM" ] || fail "vault B's core-plugins.json was changed"
ok "vault B's core-plugins.json (agent-access: true) untouched and not honoured"
grep -qiF -e "Authorization:" -e "$(cut -d" " -f3 "$H/good")" "$W/appA.log" && fail "app log shows a token or a Bearer header"
ok "no token or Authorization header in the app log"
kill -0 "$AP" 2>/dev/null || fail "app A died"
say "app A still alive: yes"
echo "RESULT: PASS"
