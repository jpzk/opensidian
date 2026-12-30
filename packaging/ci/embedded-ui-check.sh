#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# packaging/ci/embedded-ui-check.sh BINARY [UI_DIR] — the binary really contains the UI (#732).
#
# Tauri embeds every file of build.frontendDist under its path as a plain string key ("/index.html",
# "/vendor/...", "/plugins/..."; the contents are compressed). The Windows 1.0 exe had none of them and
# opened a blank window. This check wants the key of EVERY file under UI_DIR (default ui) in the binary.
# Exit 0 = all there; anything else (a missing key, an implausible UI_DIR, no binary) = 1.
set -euo pipefail
export LC_ALL=C
B=${1:?usage: $0 BINARY [UI_DIR]} U=${2:-ui}
fail() { echo "embedded-ui-check: FAIL: $*" >&2; exit 1; }
[ -s "$B" ] || fail "no binary $B"
W=$(mktemp -d); trap 'rm -rf "$W"' EXIT
(cd "$U" && find . -type f | sed 's/^\.//' | sort) > "$W/keys"
# the list itself must be the UI: a wrong or empty UI_DIR must not pass
n=$(wc -l < "$W/keys"); [ "$n" -ge 100 ] || fail "only $n files under $U"
for k in '/index\.html' '/main\.js' '/vendor/.*' '/plugins/.*'; do
  grep -qx "$k" "$W/keys" || fail "no $k under $U"
done
grep -aoE '[[:print:]]{4,}' "$B" > "$W/strings" || fail "no strings in $B"
: > "$W/missing"
while IFS= read -r k; do
  grep -qF -e "$k" "$W/strings" || echo "$k" >> "$W/missing"
done < "$W/keys"
m=$(wc -l < "$W/missing")
echo "embedded-ui-check: $B ($(wc -c < "$B") bytes): $((n - m)) of $n UI asset keys found"
[ "$m" -eq 0 ] || { head -n 10 "$W/missing" | sed 's/^/  missing: /' >&2; fail "$m of $n UI files are not in $B"; }
echo "embedded-ui-check: OK"
