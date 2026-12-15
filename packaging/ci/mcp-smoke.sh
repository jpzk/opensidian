#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mcp-smoke.sh [binary] — end-to-end smoke of agent access (MCP), design/mcp-design.md §14.
#
# SMOKE_DISPLAY=:N uses an already running X display instead of starting Xvfb.
# Run from the repo root after a build (needs Xvfb, xdotool, python3; on Fedora:
# `sudo dnf install -y xorg-x11-server-Xvfb xdotool`):
#   (cd src-tauri && cargo build --locked -j1) && packaging/ci/mcp-smoke.sh
# [binary] defaults to src-tauri/target/debug/opensidian.
#
# What it does, as a user would:
#   1. temp HOME with a sample vault; agent access switched on in ~/.opensidian.json
#      (master switch on and this vault's own switch on — no mode entry = Suggest, the default).
#   2. starts the app on that vault under Xvfb and waits for its agent socket.
#   3. runs `opensidian --mcp` and sends initialize; the app asks the first-connect
#      question in a native dialog, which this script answers by pressing Allow with
#      xdotool (a real key press on the real dialog — there is no bypass).
#   4. tools/list (Suggest => 20 tools), note_read of a vault note, note_propose_edit
#      (the note's sha256 on disk must be unchanged), and note_edit, which Suggest mode
#      refuses: the app asks in a native dialog, this script presses Deny, and the call
#      gets an isError result naming Edit mode.
# Output: timestamped log; last line "RESULT: PASS" | "RESULT: FAIL <why>" (rc 0 / 1).
set -uo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
APP=$(realpath "${1:-$ROOT/src-tauri/target/debug/opensidian}")
say() { echo "[$(date -u +%H:%M:%S)] mcp-smoke: $*"; }
fail() { say "app output tail:"; tail -n 30 "$W/app.log" 2>/dev/null; echo "RESULT: FAIL $*"; exit 1; }
for c in $([ -n "${SMOKE_DISPLAY:-}" ] || echo Xvfb) xdotool python3; do command -v "$c" >/dev/null || { echo "RESULT: FAIL $c not installed"; exit 1; }; done
[ -x "$APP" ] || { echo "RESULT: FAIL no app binary at $APP"; exit 1; }

# /tmp, not $TMPDIR: the vault picker refuses vaults under a dot directory
W=$(mktemp -d /tmp/opensidian-mcp-smoke.XXXXXX); XP=; AP=
cleanup() {
  [ -z "$AP" ] || { kill "$AP" 2>/dev/null; sleep 1; kill -9 "$AP" 2>/dev/null; }
  [ -z "$XP" ] || kill "$XP" 2>/dev/null
  rm -rf "$W"
}
trap cleanup EXIT
mkdir -m 700 "$W/run"; mkdir -p "$W/vault/.obsidian"
printf '# Smoke\n\nThe agent reads this line.\n' > "$W/vault/smoke.md"
# this vault's own switch on (vault id = first 16 bytes of sha256(canonical path), hex)
VID=$(printf '%s' "$(realpath "$W/vault")" | sha256sum | cut -c1-32)
printf '{"agentAccess":{"enabled":true,"vaults":{"%s":{"served":true}}}}\n' "$VID" > "$W/.opensidian.json"
export HOME="$W" XDG_RUNTIME_DIR="$W/run" XDG_CONFIG_HOME="$W/.config" XDG_DATA_HOME="$W/.local/share"
unset WAYLAND_DISPLAY FLATPAK_ID

if [ -n "${SMOKE_DISPLAY:-}" ]; then export DISPLAY="$SMOKE_DISPLAY"; else
for n in $(seq 90 130); do [ -e "/tmp/.X11-unix/X$n" ] || [ -e "/tmp/.X$n-lock" ] || break; done
export DISPLAY=":$n"
Xvfb "$DISPLAY" -screen 0 1280x800x24 -nolisten tcp >"$W/xvfb.log" 2>&1 & XP=$!
fi
for i in $(seq 20); do xdotool getdisplaygeometry >/dev/null 2>&1 && break; sleep 0.5; done
xdotool getdisplaygeometry >/dev/null 2>&1 || fail "Xvfb did not start on $DISPLAY"
say "Xvfb on $DISPLAY, HOME=$W"

env LIBGL_ALWAYS_SOFTWARE=1 WEBKIT_DISABLE_DMABUF_RENDERER=1 NO_AT_BRIDGE=1 \
  "$APP" "$W/vault" >"$W/app.log" 2>&1 & AP=$!
SOCK="$W/run/opensidian/mcp.sock"
for i in $(seq 120); do
  kill -0 "$AP" 2>/dev/null || { AP=; fail "app exited before its agent socket appeared"; }
  [ -S "$SOCK" ] && break; sleep 1
done
[ -S "$SOCK" ] || fail "no agent socket at $SOCK after 120s"
say "app pid $AP listening: $(stat -c '%a %n' "$W/run/opensidian" "$SOCK" | tr '\n' ' ')"

python3 - "$APP" "$W/vault/smoke.md" <<'PY' || fail "JSON-RPC checks failed (see above)"
import hashlib, json, subprocess, sys, threading, time, queue
app, note = sys.argv[1], sys.argv[2]
def log(m): print(time.strftime("[%H:%M:%S]"), "mcp-smoke:", m, flush=True)
def sha(): return hashlib.sha256(open(note, "rb").read()).hexdigest()
p = subprocess.Popen([app, "--mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
q = queue.Queue()
threading.Thread(target=lambda: [q.put(l) for l in p.stdout], daemon=True).start()
nid = [0]
def send(method, params=None, notify=False):
    msg = {"jsonrpc": "2.0", "method": method}
    if params is not None: msg["params"] = params
    if not notify: nid[0] += 1; msg["id"] = nid[0]
    p.stdin.write(json.dumps(msg) + "\n"); p.stdin.flush()
    return None if notify else nid[0]
def reply(i, timeout=30, tick=None):
    end = time.time() + timeout
    while time.time() < end:
        if tick: tick()
        try: m = json.loads(q.get(timeout=0.5))
        except queue.Empty:
            if p.poll() is not None: raise SystemExit(f"bridge exited rc={p.returncode}: {p.stderr.read().strip()}")
            continue
        if m.get("id") == i: return m
        log(f"(notification) {json.dumps(m)[:160]}")
    raise SystemExit(f"no reply to request {i} within {timeout}s")
def check(cond, what):
    if not cond: raise SystemExit("FAILED: " + what)
    log("ok: " + what)

answered = [False]
def press_allow():
    if answered[0]: return
    r = subprocess.run(["xdotool", "search", "--name", "allow agent to connect"], capture_output=True, text=True)
    wins = r.stdout.split()
    if not wins: return
    w = wins[-1]
    title = subprocess.run(["xdotool", "getwindowname", w], capture_output=True, text=True).stdout.strip()
    log(f"consent dialog up: window {w} '{title}' -> pressing Allow (alt+a)")
    subprocess.run(["xdotool", "windowfocus", "--sync", w])
    subprocess.run(["xdotool", "key", "--window", w, "--clearmodifiers", "alt+a"])
    answered[0] = True

i = send("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                        "clientInfo": {"name": "mcp-smoke", "version": "1"}})
r = reply(i, timeout=60, tick=press_allow)
check(answered[0], "the first connect asked the user (native dialog shown)")
check("result" in r, f"initialize accepted after Allow: {json.dumps(r)[:200]}")
log(f"server: {r['result'].get('serverInfo')} protocol {r['result'].get('protocolVersion')}")
send("notifications/initialized", notify=True)

r = reply(send("tools/list"))
names = [t["name"] for t in r["result"]["tools"]]
log(f"tools/list: {len(names)} tools: {' '.join(names)}")
check(len(names) == 20, "tools/list in Suggest mode lists 20 tools")

r = reply(send("tools/call", {"name": "note_read", "arguments": {"path": "smoke.md"}}))
res = r["result"]; sc = res.get("structuredContent", {})
log(f"note_read: {json.dumps(sc)[:300]}")
check(res.get("isError") is False and "The agent reads this line." in json.dumps(res), "note_read returns the note")
base = sc.get("content_hash")

before = sha()
r = reply(send("tools/call", {"name": "note_propose_edit", "arguments": {
    "path": "smoke.md", "base_hash": base, "rationale": "smoke test",
    "hunks": [{"mode": "replace", "old_text": "reads this line", "new_text": "proposed a change"}]}}))
res = r["result"]
log(f"note_propose_edit: {json.dumps(res.get('structuredContent', res))[:300]}")
after = sha()
log(f"sha256 on disk before {before}")
log(f"sha256 on disk after  {after}")
check(res.get("isError") is False, "note_propose_edit accepted as a proposal")
check(before == after, "the note's bytes on disk are unchanged by the proposal")

# The refused call is put to the user in a native dialog ("opensidian: agent was refused");
# the call waits for the answer. This script is the user and presses Deny (alt+d, the default).
denied = [False]
def press_deny():
    if denied[0]: return
    wins = subprocess.run(["xdotool", "search", "--name", "agent was refused"], capture_output=True, text=True).stdout.split()
    if not wins: return
    w = wins[-1]
    title = subprocess.run(["xdotool", "getwindowname", w], capture_output=True, text=True).stdout.strip()
    log(f"refused-call dialog up: window {w} '{title}' -> pressing Deny (alt+d)")
    subprocess.run(["xdotool", "windowfocus", "--sync", w])
    subprocess.run(["xdotool", "key", "--window", w, "--clearmodifiers", "alt+d"])
    denied[0] = True

r = reply(send("tools/call", {"name": "note_edit", "arguments": {
    "path": "smoke.md", "base_hash": base,
    "hunks": [{"mode": "append", "new_text": "x"}]}}), timeout=60, tick=press_deny)
res = r["result"]; text = json.dumps(res)
log(f"note_edit: {text[:300]}")
check(denied[0], "the refused note_edit asked the user (native dialog shown)")
check(res.get("isError") is True and "Edit mode" in text, "note_edit refused with isError naming Edit mode")
check(sha() == before, "the note is still unchanged")

# While a session is open, Rust marks every app window's native title.
def marked():
    r = subprocess.run(["xdotool", "search", "--name", "Agent connected"], capture_output=True, text=True)
    return [w for w in r.stdout.split() if w]
for _ in range(20):
    if marked(): break
    time.sleep(0.25)
ws = marked()
if ws:
    log("window title: " + subprocess.run(["xdotool", "getwindowname", ws[0]], capture_output=True, text=True).stdout.strip())
check(bool(ws), "the window title carries the agent mark while connected")
p.stdin.close(); p.wait(timeout=10)
PY
say "app still alive: $(kill -0 "$AP" 2>/dev/null && echo yes || echo no)"
echo "RESULT: PASS"
