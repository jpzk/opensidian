#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# packaging/ci/census-release-check.sh [TARGET_DIR] [BINARY] — a RELEASE build carries no window-title census.
#
# The census (title tokens like [nmw:] [buf:], ui/census.js, the init script that sets
# window.__OS_CENSUS) is a test/dev probe: src-tauri/src/census.rs compiles it only into debug
# builds or with the non-default `census` feature, and src-tauri/build.rs embeds a census-stripped
# copy of ui/ (OUT_DIR/ui-release, src-tauri/census_strip.rs) into a release build. This check
# reads what a release build actually embedded and fails on any census left in it:
#   1. the stripped bundle exists and census.js in it is the stub;
#   2. no census marker, registry, flag or token string in any first-party script of it;
#   3. the binary carries no census init script (the __OS_CENSUS literal of census.rs).
# Default TARGET_DIR src-tauri/target/release, BINARY TARGET_DIR/opensidian. Exit 0 = clean.
set -euo pipefail
T=${1:-src-tauri/target/release}
B=${2:-$T/opensidian}
fail() { echo "census-release-check: FAIL: $*" >&2; exit 1; }
U=""
for d in "$T"/build/opensidian-*/out/ui-release; do
  [ -d "$d" ] || continue
  if [ -z "$U" ] || [ "$d/census.js" -nt "$U/census.js" ]; then U=$d; fi
done
[ -n "$U" ] || fail "no $T/build/opensidian-*/out/ui-release: not a release build, or build.rs did not strip ui/"
grep -qx 'const CENSUS_ON = false;' "$U/census.js" || fail "$U/census.js is not the census-off stub"
n=$(find "$U" -path "$U/vendor" -prune -o -type f \( -name '*.js' -o -name '*.mjs' -o -name '*.html' \) -print | wc -l)
[ "$n" -gt 0 ] || fail "$U holds no scripts"
scan() { grep -rnE "$1" --include='*.js' --include='*.mjs' --include='*.html' --exclude-dir=vendor "$U" | cut -c1-200 || true; }
h=$(scan '/\*#/?census|CENSUS\.push\(|__OS_CENSUS|\[(buf|erx|nmw|cvw|gcv):')
[ -z "$h" ] || fail "census left in the release bundle:"$'\n'"$h"
h=$(scan "[\"'\`] ?\[[a-z][a-z0-9_-]*:([^]]|\$)")
[ -z "$h" ] || fail "census token strings left in the release bundle:"$'\n'"$h"
if [ -f "$B" ]; then
  ! grep -aq '__OS_CENSUS' "$B" || fail "$B carries the census init script (census.rs compiled in)"
  echo "census-release-check: binary $B: no census init script"
else
  echo "census-release-check: (no binary at $B, bundle checked only)"
fi
echo "census-release-check: OK — $U: $n first-party scripts, census.js stub, no census token"
