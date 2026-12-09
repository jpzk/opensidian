#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# web-build.sh — build the browser/PWA version of opensidian into dist/ (docs/web.md).
# Plain bash + cargo + wasm-bindgen-cli. No npm/node/bundler/python.
#
#   scripts/web-build.sh [--debug] [--out DIR]
#
# Steps:
#   1. check rustc is the pinned 1.98.0 and the wasm32-unknown-unknown std is there:
#      WASM_SYSROOT=<dir> (verified rust-std overlay, docs/supply-chain.md
#      "No rustup at all"), else the toolchain's own target dir, else
#      `rustup target add wasm32-unknown-unknown --toolchain 1.98.0`
#   2. cargo build -p opensidian-web --target wasm32-unknown-unknown --locked
#   3. wasm-bindgen-cli at EXACTLY the wasm-bindgen version in src-tauri/Cargo.lock:
#      $WASM_BINDGEN, else <tools>/bin/wasm-bindgen, else
#      cargo install wasm-bindgen-cli --version =<locked> --locked --root <tools>
#   4. wasm-bindgen --target web -> dist/pkg/ (ES module glue + _bg.wasm)
#   5. dist/ = ui/ + web/ (web/ wins) + pkg/; index.html gets the tauri shim first
#   6. build hash (sha256 over the shell) + shell list stamped into sw.js,
#      dist/BUILD, dist/SHA256SUMS (every file in dist)
# Env: CARGO_TARGET_DIR (default src-tauri/target), WEB_TOOLS (default
#      <target>/web-tools), WASM_SYSROOT, WASM_BINDGEN, OUT.
set -euo pipefail
die(){ echo "web-build: $*" >&2; exit 1; }
say(){ echo "[web-build $(date -u +%T)] $*"; }

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
SRC=$ROOT/src-tauri
OUT=${OUT:-$ROOT/dist}
PROFILE=release
while [ $# -gt 0 ]; do
  case $1 in
    --debug) PROFILE=debug ;;
    --out) OUT=${2:?--out DIR}; shift ;;
    -h|--help) sed -n '2,22p' "$0"; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac; shift
done
case $OUT in /*) ;; *) OUT=$PWD/$OUT ;; esac
TGT=wasm32-unknown-unknown
TARGET_DIR=${CARGO_TARGET_DIR:-$SRC/target}
TOOLS=${WEB_TOOLS:-$TARGET_DIR/web-tools}
RUST_PIN=$(sed -n 's/^channel = "\(.*\)"$/\1/p' "$ROOT/rust-toolchain.toml")
[ -n "$RUST_PIN" ] || die "no channel in rust-toolchain.toml"

# --- 1. toolchain + wasm32 std ------------------------------------------------
cd "$ROOT"   # rust-toolchain.toml applies to every rustup proxy call below
rv=$(rustc --version) || die "rustc not found"
case $rv in "rustc $RUST_PIN "*) ;; *) die "rustc is '$rv', want $RUST_PIN (rust-toolchain.toml)" ;; esac
WASM_RUSTFLAGS=""
has_std(){ compgen -G "$1/libcore-*.rlib" >/dev/null; }
if [ -n "${WASM_SYSROOT:-}" ]; then
  has_std "$WASM_SYSROOT/lib/rustlib/$TGT/lib" || die "WASM_SYSROOT=$WASM_SYSROOT has no $TGT std"
  WASM_RUSTFLAGS="--sysroot $WASM_SYSROOT"
  say "wasm std: sysroot overlay $WASM_SYSROOT"
elif has_std "$(rustc --print target-libdir --target $TGT 2>/dev/null)"; then
  say "wasm std: toolchain"
elif command -v rustup >/dev/null; then
  say "wasm std: rustup target add $TGT --toolchain $RUST_PIN"
  rustup target add $TGT --toolchain "$RUST_PIN"
else
  die "no $TGT std: set WASM_SYSROOT (docs/supply-chain.md) or install rustup"
fi

# --- 2. wasm build ---------------------------------------------------------------
# RUSTFLAGS is REPLACED (not appended): host-only link args from the environment
# (e.g. -Wl,-rpath-link) break the rust-lld wasm link. With --target, RUSTFLAGS
# reach target crates only; build scripts/proc-macros keep the host sysroot.
pflag=--release; [ $PROFILE = debug ] && pflag=
LOCK0=$(sha256sum "$SRC/Cargo.lock" | cut -d' ' -f1)
say "cargo build -p opensidian-web --target $TGT $pflag --locked"
(cd "$SRC" && env -u CARGO_ENCODED_RUSTFLAGS RUSTFLAGS="$WASM_RUSTFLAGS" CARGO_TARGET_DIR="$TARGET_DIR" \
  cargo build -p opensidian-web --target $TGT $pflag --locked)
[ "$(sha256sum "$SRC/Cargo.lock" | cut -d' ' -f1)" = "$LOCK0" ] || die "Cargo.lock changed during the build"
WASM=$TARGET_DIR/$TGT/$PROFILE/opensidian_web.wasm
[ -f "$WASM" ] || die "no $WASM"

# --- 3. wasm-bindgen-cli == locked wasm-bindgen ------------------------------------
WBV=$(awk '$0=="name = \"wasm-bindgen\""{getline; gsub(/^version = "|"$/,""); print; exit}' "$SRC/Cargo.lock")
[ -n "$WBV" ] || die "wasm-bindgen not found in Cargo.lock"
WB=${WASM_BINDGEN:-$TOOLS/bin/wasm-bindgen}
wbv(){ "$1" --version 2>/dev/null | awk '{print $2}'; }
if [ ! -x "$WB" ] || [ "$(wbv "$WB")" != "$WBV" ]; then
  [ -n "${WASM_BINDGEN:-}" ] && die "WASM_BINDGEN=$WASM_BINDGEN is '$(wbv "$WB")', want $WBV"
  say "cargo install wasm-bindgen-cli --version =$WBV --locked --root $TOOLS"
  # host build: the caller's RUSTFLAGS as-is; its own lockfile (--locked)
  CARGO_TARGET_DIR="$TOOLS/build" cargo install wasm-bindgen-cli --version "=$WBV" --locked --root "$TOOLS"
  rm -rf "$TOOLS/build"
fi
[ "$(wbv "$WB")" = "$WBV" ] || die "wasm-bindgen-cli is '$(wbv "$WB")', want $WBV"
say "wasm-bindgen-cli $WBV == locked wasm-bindgen $WBV"

# --- 4./5. assemble dist ---------------------------------------------------------
rm -rf "$OUT"; mkdir -p "$OUT/pkg"
"$WB" --target web --no-typescript --out-dir "$OUT/pkg" "$WASM"
cp -a "$ROOT/ui/." "$OUT/"
[ -d "$ROOT/web" ] && cp -a "$ROOT/web/." "$OUT/"
# ui/index.html is the desktop page, unchanged. Unless web/ ships its own
# index.html, the web page is that file with the shim loaded first, so
# window.__TAURI__ exists before any ui script captures it.
if [ ! -f "$ROOT/web/index.html" ] && [ -f "$OUT/tauri-shim.js" ]; then
  grep -q '<meta charset="utf-8">' "$OUT/index.html" || die "ui/index.html: no charset meta to anchor the shim"
  # Strict CSP (the desktop's tauri.conf.json policy minus the ipc/plugin schemes):
  # scripts only from the origin, wasm compile allowed, no eval, no remote anything.
  CSP="default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' blob:; font-src 'self'; connect-src 'self'; worker-src 'self'; manifest-src 'self'; object-src 'none'; base-uri 'self'; form-action 'none'"
  HEAD="<meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"$CSP\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta name=\"theme-color\" content=\"#1c1c1c\"><link rel=\"manifest\" href=\"manifest.webmanifest\"><link rel=\"icon\" href=\"icons/icon-192.png\"><link rel=\"apple-touch-icon\" href=\"icons/icon-192.png\"><script src=\"tauri-shim.js\"></script>"
  sed -i "0,/<meta charset=\"utf-8\">/s||$HEAD|" "$OUT/index.html"
  grep -q 'http-equiv="Content-Security-Policy"' "$OUT/index.html" || die "index.html: CSP meta not injected"
  grep -q 'rel="manifest"' "$OUT/index.html" || die "index.html: manifest link not injected"
  # The desktop injects its boot data (window.__OS_I18N) before any page script;
  # on web that data comes from the wasm, which loads asynchronously. So every
  # ui <script src> becomes an inert placeholder that the shim turns back into
  # an ordered (async=false) script once the backend is ready.
  n=$(grep -c '<script src="[^"]*"></script>' "$OUT/index.html")
  sed -i -E '/tauri-shim\.js/!s#<script src="([^"]*)"></script>#<script type="text/x-os-ui" data-src="\1"></script>#g' "$OUT/index.html"
  d=$(grep -c 'type="text/x-os-ui"' "$OUT/index.html")
  [ "$d" -eq $((n - 1)) ] || die "index.html: deferred $d of $((n - 1)) ui scripts"
  grep -q '<script>' "$OUT/index.html" && die "index.html: inline script (not deferrable, and the CSP forbids it)"
fi
for f in index.html sw.js pkg/opensidian_web.js pkg/opensidian_web_bg.wasm manifest.webmanifest icons/icon-192.png icons/icon-512.png icons/icon-maskable-512.png; do [ -s "$OUT/$f" ] || die "dist/$f missing"; done

# --- 6. build hash + shell list + SHA256SUMS ----------------------------------------
sums(){ (cd "$OUT" && find . -type f ! -name SHA256SUMS ! -name BUILD "$@" -printf '%P\n' | LC_ALL=C sort | while IFS= read -r f; do sha256sum "$f"; done); }
BH=$(sums ! -name sw.js | sha256sum | cut -c1-16)
if [ -f "$OUT/sw.js" ]; then
  # precache list = every dist file except sw.js itself and the build metadata
  SHELL=$(cd "$OUT" && find . -type f ! -name sw.js ! -name SHA256SUMS ! -name BUILD -printf '%P\n' | LC_ALL=C sort)
  printf '%s\n' "$SHELL" | grep -q '["\\]' && die "a shell file name contains a quote or backslash"
  JS="[$(printf '%s\n' "$SHELL" | awk '{printf "%s\"%s\"", (NR>1?",":""), $0}')]"
  grep -q '^const SHELL = __SHELL__;$' "$OUT/sw.js" || die "sw.js: no 'const SHELL = __SHELL__;' line"
  T=$(mktemp)
  awk -v js="$JS" -v bh="$BH" '
    $0=="const SHELL = __SHELL__;"{print "const SHELL = " js ";"; next}
    $0=="const BUILD = \"__BUILD_HASH__\";"{print "const BUILD = \"" bh "\";"; next}
    {print}' "$OUT/sw.js" > "$T"
  mv "$T" "$OUT/sw.js"; chmod 644 "$OUT/sw.js"
  grep -q "^const BUILD = \"$BH\";$" "$OUT/sw.js" || die "sw.js: build hash not stamped"
  grep -q '^const SHELL = \[".*"\];$' "$OUT/sw.js" || die "sw.js: shell list not stamped"
  for f in index.html tauri-shim.js pkg/opensidian_web.js pkg/opensidian_web_bg.wasm manifest.webmanifest icons/icon-192.png; do
    grep -q "\"$f\"" "$OUT/sw.js" || die "sw.js: $f not in the precache list"
  done
  say "sw.js: cache opensidian-shell-$BH, $(printf '%s\n' "$SHELL" | wc -l) shell files"
fi
echo "$BH" > "$OUT/BUILD"
T=$(mktemp); sums > "$T"; mv "$T" "$OUT/SHA256SUMS"; chmod 644 "$OUT/SHA256SUMS"
say "dist: $OUT build=$BH files=$(wc -l < "$OUT/SHA256SUMS") wasm=$(du -h "$OUT/pkg/opensidian_web_bg.wasm" | cut -f1)"
