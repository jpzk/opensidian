#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# #793: proves on real binaries that AUTO_UPDATE_FEATURE=false leaves the update check out.
# usage: auto-update-off-check.sh <default binary> <AUTO_UPDATE_FEATURE=false binary>
# Each needle is a string only src-tauri/src/updates.rs (or its command table entry) puts into the
# binary: the default build must carry it (else the check proves nothing), the other one must not.
set -euo pipefail
on=$1 off=$2 rc=0
for n in \
  'repos/jpzk/opensidian/releases?per_page=' \
  'BEGIN PGP PUBLIC KEY BLOCK' \
  'A6E69ED6BC4779F3281721484CC1AFDE15B64EA3' \
  '.opensidian-updates.json'; do
  grep -qaF -- "$n" "$on" || { echo "FAIL: the default build lacks '$n' (stale needle)"; rc=1; }
  if grep -qaF -- "$n" "$off"; then echo "FAIL: '$n' is in the AUTO_UPDATE_FEATURE=false build"; rc=1; else echo "ok   absent: $n"; fi
done
[ "$rc" = 0 ] && echo "PASS: no update check in $off"
exit "$rc"
