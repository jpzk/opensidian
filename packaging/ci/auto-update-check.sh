#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# packaging/ci/auto-update-check.sh on|off BINARY — was BINARY built with that AUTO_UPDATE_FEATURE (#793)?
#   on   what we ship ourselves (GitHub, website): the update check must be compiled in
#   off  a distribution build (AUTO_UPDATE_FEATURE=false): nothing of it may be in the binary
# Each needle is a string only src-tauri/src/updates.rs puts into the binary. linux-test.sh runs both
# directions, so a needle that went stale fails there. Exit 0 = as wanted, else 1.
set -euo pipefail
export LC_ALL=C
want=${1:-} B=${2:-}
case "$want" in on|off) ;; *) echo "usage: $0 on|off BINARY" >&2; exit 1;; esac
[ -s "$B" ] || { echo "auto-update-check: FAIL: no binary $B" >&2; exit 1; }
rc=0
for n in \
  'repos/jpzk/opensidian/releases?per_page=' \
  'BEGIN PGP PUBLIC KEY BLOCK' \
  'A6E69ED6BC4779F3281721484CC1AFDE15B64EA3' \
  '.opensidian-updates.json'; do
  if grep -qaF -- "$n" "$B"; then is=on; else is=off; fi
  if [ "$is" = "$want" ]; then echo "ok   $is: $n"; else echo "FAIL $is, want $want: $n"; rc=1; fi
done
if [ "$rc" = 0 ]; then echo "auto-update-check: PASS: update check $want in $B"; else echo "auto-update-check: FAIL: $B is not an update check $want build" >&2; fi
exit "$rc"
