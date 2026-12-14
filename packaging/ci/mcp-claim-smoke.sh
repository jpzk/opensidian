#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# mcp-claim-smoke.sh [binary] — end-to-end smoke of provenance claims for notes the agent
# edits on disk with its own tools (design/mcp-design.md §11.6, §11.9).
#
# SMOKE_DISPLAY=:N uses an already running X display instead of starting Xvfb.
# Run from the repo root after a build (needs Xvfb, xdotool, python3; on Fedora:
# `sudo dnf install -y xorg-x11-server-Xvfb xdotool`):
#   (cd src-tauri && cargo build --locked -j1) && packaging/ci/mcp-claim-smoke.sh
# [binary] defaults to src-tauri/target/debug/opensidian.
#
# What it does, as an agent harness with a post-edit hook would:
#   1. temp HOME with a vault of two notes; agent access on (Suggest, the default).
#   2. starts the app on that vault under Xvfb and waits for its agent socket.
#   3. with no agent connected, `opensidian claim` for the vault is refused (rc != 0, a
#      reason given) and nothing is spooled.
#   4. `opensidian --mcp` (the first-connect question is answered Allow with xdotool, as
#      in mcp-smoke.sh). Then, as the agent's hook (a process the agent started, as the
#      bridge is): hooked.md: appends a line on disk, then at once runs
#      `opensidian claim <path> --client test` (before the watcher's tick).
#      later.md: appends a line, waits for the watcher to see it, then claims it.
#   5. note_read provenance=true on
#      both notes: the appended text must be one agent_claimed segment (client "test"),
#      everything before it unknown, nothing external.
# Output: timestamped log; last line "RESULT: PASS" | "RESULT: FAIL <why>" (rc 0 / 1).
set -uo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
APP=$(realpath "${1:-$ROOT/src-tauri/target/debug/opensidian}")
say() { echo "[$(date -u +%H:%M:%S)] mcp-claim-smoke: $*"; }
fail() { say "app output tail:"; tail -n 30 "$W/app.log" 2>/dev/null; echo "RESULT: FAIL $*"; exit 1; }
for c in $([ -n "${SMOKE_DISPLAY:-}" ] || echo Xvfb) xdotool python3; do command -v "$c" >/dev/null || { echo "RESULT: FAIL $c not installed"; exit 1; }; done
[ -x "$APP" ] || { echo "RESULT: FAIL no app binary at $APP"; exit 1; }

# /tmp, not $TMPDIR: the vault picker refuses vaults under a dot directory
W=$(mktemp -d /tmp/opensidian-mcp-claim.XXXXXX); XP=; AP=
cleanup() {
  [ -z "$AP" ] || { kill "$AP" 2>/dev/null; sleep 1; kill -9 "$AP" 2>/dev/null; }
  [ -z "$XP" ] || kill "$XP" 2>/dev/null
  rm -rf "$W"
}
trap cleanup EXIT
mkdir -m 700 "$W/run"; mkdir -p "$W/vault/.obsidian"
# two notes no MCP tool will have touched before they are claimed
printf '# Hooked\n\nThis line was here before.\n' > "$W/vault/hooked.md"
printf '# Later\n\nThis line was here before.\n' > "$W/vault/later.md"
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

# let the watcher take its first (seeding) walk before anything changes
sleep 3
agent_lines() { say "app log, agent lines:"; grep '^\[agent\]' "$W/app.log" | sed 's/^/    /'; }
# no agent connected: the running app refuses a claim for its vault, and it is not kept
if "$APP" claim "$W/vault/hooked.md" --client test 2>"$W/claim0.err"; then fail "a claim without a connected agent was taken"; fi
grep -q 'connected agent' "$W/claim0.err" || fail "refused claim without the reason: $(cat "$W/claim0.err")"
[ -z "$(find "$W" -path '*provenance/spool/*' -type f)" ] || fail "a refused claim was spooled"
say "a claim without a connected agent: refused ($(head -c 120 "$W/claim0.err")), nothing spooled"

python3 - "$APP" "$W/vault" <<'PY' || { agent_lines; fail "provenance checks failed (see above)"; }
import json, subprocess, sys, threading, time, queue
app, vault = sys.argv[1], sys.argv[2]
def log(m): print(time.strftime("[%H:%M:%S]"), "mcp-claim-smoke:", m, flush=True)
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
    raise SystemExit(f"no reply to request {i} within {timeout}s")
def check(cond, what):
    if not cond: raise SystemExit("FAILED: " + what)
    log("ok: " + what)

answered = [False]
def press_allow():
    if answered[0]: return
    wins = subprocess.run(["xdotool", "search", "--name", "allow agent to connect"], capture_output=True, text=True).stdout.split()
    if not wins: return
    log(f"consent dialog up: window {wins[-1]} -> pressing Allow (alt+a)")
    subprocess.run(["xdotool", "windowfocus", "--sync", wins[-1]])
    subprocess.run(["xdotool", "key", "--window", wins[-1], "--clearmodifiers", "alt+a"])
    answered[0] = True

r = reply(send("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                              "clientInfo": {"name": "mcp-claim-smoke", "version": "1"}}), timeout=60, tick=press_allow)
check("result" in r, "initialize accepted after Allow")
send("notifications/initialized", notify=True)

# the agent's hook (a process the agent started, as the bridge is): claims need the agent's
# connection, so they come after the Allow
def claim(name):
    c = subprocess.run([app, "claim", f"{vault}/{name}", "--client", "test"], capture_output=True, text=True)
    if c.returncode != 0: raise SystemExit(f"FAILED: opensidian claim {name} rc={c.returncode}: {c.stderr.strip()}")
def append(name, line):
    with open(f"{vault}/{name}", "a", encoding="utf-8") as f: f.write(line)
append("hooked.md", "Added by the agent with its own tool.\n")
claim("hooked.md")
log("hooked.md: edited on disk and claimed at once (before the watcher's tick)")
append("later.md", "Added by the agent, claimed after the watcher saw it.\n")
time.sleep(3) # a few watcher ticks (1 s each): the outside edit of later.md is seen first
claim("later.md")
log("later.md: edited on disk, seen by the watcher, then claimed")
time.sleep(3)

old = "# {t}\n\nThis line was here before.\n"
for name, title in (("hooked.md", "Hooked"), ("later.md", "Later")):
    text = open(f"{vault}/{name}", encoding="utf-8").read()
    r = reply(send("tools/call", {"name": "note_read", "arguments": {"path": name, "provenance": True}}))
    res = r["result"]; sc = res.get("structuredContent", {})
    check(res.get("isError") is False, f"note_read {name} provenance=true")
    segs = sc.get("segments")
    log(f"{name} provenance: summary {json.dumps(sc.get('origins') or sc.get('summary'))}")
    log(f"{name} provenance: segments {json.dumps(segs)}")
    n0, n1 = len(old.format(t=title)), len(text)
    log(f"{name}: unchanged text = code points 0..{n0}, appended = {n0}..{n1} {text[n0:]!r}")
    check(isinstance(segs, list) and len(segs) == 2, f"{name}: two segments")
    a, b = segs
    check(a["origin"] == "unknown" and a["from"] == 0 and a["to"] == n0, f"{name}: text from before is unknown ({a})")
    check(b["origin"] == "agent_claimed" and b["from"] == n0 and b["to"] == n1, f"{name}: the appended text is agent_claimed ({b})")
    check("test" in b.get("client", ""), f"{name}: claimed by client test ({b.get('client')})")
    check("claimed (unverified)" in b.get("client", "") and b.get("verified") is False, f"{name}: the claim is shown unverified ({b})")
p.stdin.close(); p.wait(timeout=10)
PY
agent_lines
say "app still alive: $(kill -0 "$AP" 2>/dev/null && echo yes || echo no)"
echo "RESULT: PASS"
