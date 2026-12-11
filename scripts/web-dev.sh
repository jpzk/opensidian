#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# web-dev.sh — DEV-ONLY hot reload for the web build (docs/web.md "Development").
#
#   scripts/web-dev.sh [--port N] [--bind ADDR] [--state DIR]
#
# 1. compiles the std-only dev server (scripts/web-dev/server.rs) with plain rustc
#    into the state dir (no cargo, no crate, not in Cargo.lock, never released);
# 2. builds once: scripts/web-build.sh --debug --out <state>/stage (incremental,
#    same CARGO_TARGET_DIR), then assembles the DEV dist <state>/dist from it:
#    + dev-reload.js before tauri-shim.js in index.html, + marker meta and file,
#    service worker OFF (the shim's register block is switched off, sw.js = a
#    kill switch for a leftover worker), no BUILD/SHA256SUMS;
# 3. serves it on http://127.0.0.1:<port>/ (loopback only; .wasm = application/wasm;
#    the web CSP as header too; paths leaving the dist -> 403);
# 4. polls ui/ and web/ every 250 ms: a change stable for one tick is copied into
#    the dev dist (no cargo) and the reload generation is bumped -> the page reloads;
# 5. polls src-tauri/crates/web + crates/core: a change runs web-build.sh --debug
#    into the stage dir in the background; on success only pkg/ is copied into the
#    dev dist and the page reloads; a compile error is printed and the last good
#    pkg/ keeps being served.
# Ctrl-C stops everything. The dev dist must never be deployed: web-build.sh and
# scripts/web-dev-guard.sh fail on any dist that carries the dev marker.
# Env: CARGO_TARGET_DIR (as web-build.sh), WEB_DEV_STATE (default
#      <target>/web-dev), WEB_DEV_BUILD_LOCK=<file> (each cargo build runs
#      under flock <file>, for a shared build box), plus web-build.sh's env.
set -euo pipefail
die(){ echo "web-dev: $*" >&2; exit 1; }
say(){ echo "[web-dev $(date -u +%T.%3N)] $*"; }

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
SRC=$ROOT/src-tauri
MARKER=OPENSIDIAN_WEB_DEV_NOT_FOR_RELEASE
PORT=8080 BIND=127.0.0.1
TARGET_DIR=${CARGO_TARGET_DIR:-$SRC/target}
STATE=${WEB_DEV_STATE:-$TARGET_DIR/web-dev}
TICK=0.25
while [ $# -gt 0 ]; do
  case $1 in
    --port) PORT=${2:?--port N}; shift ;;
    --bind) BIND=${2:?--bind ADDR}; shift ;;
    --state) STATE=${2:?--state DIR}; shift ;;
    -h|--help) sed -n '2,27p' "$0"; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac; shift
done
case $BIND in 127.0.0.1|::1|localhost) ;; *) die "refusing --bind $BIND: the dev server binds loopback only (127.0.0.1, ::1, localhost)" ;; esac
case $PORT in ''|*[!0-9]*) die "--port: not a number" ;; esac
case $STATE in /*) ;; *) STATE=$PWD/$STATE ;; esac
mkdir -p "$STATE"
DIST=$STATE/dist STAGE=$STATE/stage GEN=$STATE/gen SRV=$STATE/web-dev-server
export CARGO_TARGET_DIR=$TARGET_DIR
. "$ROOT/scripts/web-index.sh"

build(){   # web-build.sh --debug into the stage dir; rc = its rc
  if [ -n "${WEB_DEV_BUILD_LOCK:-}" ]; then
    flock "$WEB_DEV_BUILD_LOCK" "$ROOT/scripts/web-build.sh" --debug --out "$STAGE"
  else
    "$ROOT/scripts/web-build.sh" --debug --out "$STAGE"
  fi
}

# --- dev-dist patching -------------------------------------------------------------
dev_index(){   # FILE: web index.html -> dev index.html
  local f=$1
  grep -q '<script src="tauri-shim.js"></script>' "$f" || die "index.html: no tauri-shim.js script tag to anchor dev-reload.js"
  sed -i "0,/<script src=\"tauri-shim.js\"><\/script>/s||<meta name=\"opensidian-dev\" content=\"$MARKER\"><script src=\"dev-reload.js\"></script>&|" "$f"
  grep -q '<script src="dev-reload.js"></script><script src="tauri-shim.js"></script>' "$f" || die "index.html: dev-reload.js not injected"
}
SW_IF='  if ("serviceWorker" in navigator && window.isSecureContext) {'
dev_shim(){    # FILE: switch off the shim's service-worker registration
  local f=$1
  [ "$(grep -cxF "$SW_IF" "$f")" = 1 ] || die "tauri-shim.js: service-worker block not found exactly once (update web-dev.sh)"
  awk -v l="$SW_IF" -v m="$MARKER" '$0==l{print "  if (false) {   /* " m ": service worker off in dev (scripts/web-dev.sh) */"; next}{print}' "$f" > "$f.dev"
  mv "$f.dev" "$f"
  grep -qF "if (false) {   /* $MARKER" "$f" || die "tauri-shim.js: dev patch failed"
}
dev_static(){
  printf '%s\n' "$MARKER" > "$DIST/.opensidian-dev"
  cp "$ROOT/scripts/web-dev/dev-reload.js" "$DIST/dev-reload.js"
  cp "$ROOT/scripts/web-dev/sw-kill.js" "$DIST/sw.js"
  rm -f "$DIST/BUILD" "$DIST/SHA256SUMS"
}
assemble(){    # stage -> fresh dev dist
  rm -rf "$DIST.new"; cp -a "$STAGE" "$DIST.new"
  local d=$DIST; DIST=$DIST.new
  dev_static; dev_index "$DIST/index.html"; dev_shim "$DIST/tauri-shim.js"
  DIST=$d; rm -rf "$DIST"; mv "$DIST.new" "$DIST"
}
put(){         # SRC DEST: atomic copy into the dev dist
  mkdir -p "$(dirname "$2")"
  cp "$1" "$2.tmp.$$" && mv "$2.tmp.$$" "$2"
}
bump(){ local g; g=$(( $(cat "$GEN") + 1 )); echo "$g" > "$GEN.tmp"; mv "$GEN.tmp" "$GEN"; say "reload -> generation $g ($*)"; }

# sync one ui/ or web/ relative path into the dev dist (web/ wins, like web-build.sh)
sync_one(){
  local rel=$1 s=
  if [ -f "$ROOT/web/$rel" ]; then s=$ROOT/web/$rel; elif [ -f "$ROOT/ui/$rel" ]; then s=$ROOT/ui/$rel; fi
  case $rel in
    sw.js) say "sw.js changed: ignored in dev (no service worker)"; return 1 ;;
    .opensidian-dev|dev-reload.js|pkg/*) say "refused to sync $rel (reserved dev-dist path)"; return 1 ;;
  esac
  if [ -z "$s" ]; then rm -f "$DIST/$rel"; say "removed $rel"; return 0; fi
  if [ "$rel" = index.html ]; then
    cp "$s" "$STATE/index.html.new"
    [ -f "$ROOT/web/index.html" ] || web_index_html "$STATE/index.html.new"
    dev_index "$STATE/index.html.new"; mv "$STATE/index.html.new" "$DIST/index.html"
  elif [ "$rel" = tauri-shim.js ]; then
    cp "$s" "$STATE/shim.new"; dev_shim "$STATE/shim.new"; mv "$STATE/shim.new" "$DIST/tauri-shim.js"
  else
    put "$s" "$DIST/$rel"
  fi
  say "synced $rel"
}

# --- watcher snapshots: path<TAB>mtime<TAB>size, regular files only (a symlink is not followed)
declare -A UI_OLD=() UI_PEND=() RS_OLD=() RS_PEND=()
UI_DIRS=("$ROOT/ui" "$ROOT/web")
RS_DIRS=("$SRC/crates/web" "$SRC/crates/core")
snap(){        # NAME DIR...: fill assoc array NAME
  local -n A=$1; shift; A=()
  local p m s
  find "$@" -path '*/target' -prune -o -type f -printf '%p\t%T@\t%s\n' > "$STATE/snap"
  while IFS=$'\t' read -r p m s; do A[$p]="$m $s"; done < "$STATE/snap"
}
# scan OLD PEND DIR...: echo the paths whose change was stable for one tick
scan(){
  local -n O=$1 P=$2; shift 2
  local -A N=() C=(); local k
  snap N "$@"
  for k in "${!N[@]}"; do [ "${O[$k]-}" = "${N[$k]}" ] || { P[$k]=${N[$k]}; C[$k]=1; }; done
  for k in "${!O[@]}"; do [ -n "${N[$k]+x}" ] || { P[$k]=gone; C[$k]=1; }; done
  O=(); for k in "${!N[@]}"; do O[$k]=${N[$k]}; done
  for k in "${!P[@]}"; do [ -n "${C[$k]+x}" ] || { READY+=("$k"); unset "P[$k]"; }; done
}

# --- 1. dev server binary -----------------------------------------------------------------
cd "$ROOT"
if [ ! -x "$SRV" ] || [ "$ROOT/scripts/web-dev/server.rs" -nt "$SRV" ]; then
  say "rustc scripts/web-dev/server.rs -> $SRV"
  rustc --edition 2021 -O --crate-name web_dev_server -o "$SRV" "$ROOT/scripts/web-dev/server.rs" || die "dev server did not compile"
fi

# --- 2. first build + dev dist ------------------------------------------------------------
snap UI_OLD "${UI_DIRS[@]}"; snap RS_OLD "${RS_DIRS[@]}"   # edits during the build are caught
t0=$(date +%s.%N)
build || die "first build failed (fix it and rerun)"
assemble
echo 0 > "$GEN"
say "dev dist $DIST ready in $(awk -v a="$t0" -v b="$(date +%s.%N)" 'BEGIN{printf "%.1f", b-a}')s"

# --- 3. server ----------------------------------------------------------------------------
CSP=$WEB_CSP
"$SRV" --dir "$DIST" --port "$PORT" --bind "$BIND" --gen "$GEN" --csp "$CSP" &
SRV_PID=$!
BPID=
cleanup(){ kill "$SRV_PID" 2>/dev/null || true; [ -n "$BPID" ] && kill "$BPID" 2>/dev/null; wait 2>/dev/null; say "stopped"; }
trap cleanup EXIT
trap 'exit 130' INT TERM
sleep 0.3; kill -0 "$SRV_PID" 2>/dev/null || die "dev server did not start"
say "watching ui/ web/ (sync) and crates/web crates/core (rebuild); Ctrl-C to stop"

# --- 4./5. watch loop ---------------------------------------------------------------------
RS_DIRTY=0 BT0=
while :; do
  sleep "$TICK"
  kill -0 "$SRV_PID" 2>/dev/null || die "dev server exited"
  READY=(); scan UI_OLD UI_PEND "${UI_DIRS[@]}"
  if [ ${#READY[@]} -gt 0 ]; then
    n=0
    for p in "${READY[@]}"; do
      case $p in "$ROOT/ui/"*) rel=${p#"$ROOT/ui/"} ;; "$ROOT/web/"*) rel=${p#"$ROOT/web/"} ;; *) continue ;; esac
      sync_one "$rel" && n=$((n + 1)) || true
    done
    [ $n -gt 0 ] && bump "$n ui file(s)"
  fi
  READY=(); scan RS_OLD RS_PEND "${RS_DIRS[@]}"
  if [ ${#READY[@]} -gt 0 ]; then
    for p in "${READY[@]}"; do say "rust change: ${p#"$SRC/"}"; done
    RS_DIRTY=1
  fi
  if [ -n "$BPID" ] && ! kill -0 "$BPID" 2>/dev/null; then
    rc=0; wait "$BPID" || rc=$?; BPID=
    dt=$(awk -v a="$BT0" -v b="$(date +%s.%N)" 'BEGIN{printf "%.1f", b-a}')
    if [ $rc = 0 ]; then
      for f in "$STAGE"/pkg/*; do put "$f" "$DIST/pkg/${f##*/}"; done
      say "rebuild ok in ${dt}s: pkg/ updated"
      bump "rust rebuild"
    else
      e=$(grep -E '^error|^ *--> ' "$STATE/build.log" | head -40 || true)
      if [ -n "$e" ]; then printf '%s\n' "$e"; else tail -n 10 "$STATE/build.log"; fi
      say "BUILD FAILED (rc=$rc, ${dt}s; full log $STATE/build.log): still serving the last good pkg/"
    fi
  fi
  if [ $RS_DIRTY = 1 ] && [ -z "$BPID" ]; then
    RS_DIRTY=0; BT0=$(date +%s.%N)
    say "rebuilding (cargo build + wasm-bindgen) ..."
    build > "$STATE/build.log" 2>&1 & BPID=$!
  fi
done
