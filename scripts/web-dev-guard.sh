#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# web-dev-guard.sh DIST — release guard: fails (rc 1) if DIST carries anything of
# the dev hot-reload mode (scripts/web-dev.sh): the dev marker string, the
# marker file, the reload client or its endpoint. scripts/web-build.sh runs it
# on every dist it builds; run it on anything you are about to deploy.
set -euo pipefail
MARKER=OPENSIDIAN_WEB_DEV_NOT_FOR_RELEASE
d=${1:?usage: web-dev-guard.sh DIST}
[ -d "$d" ] || { echo "web-dev-guard: $d is not a directory" >&2; exit 2; }
bad=0
for f in .opensidian-dev dev-reload.js; do
  [ -e "$d/$f" ] && { echo "web-dev-guard: FAIL $d/$f exists (dev dist)"; bad=1; }
done
# -a: also look inside binary files (the wasm)
hits=$(grep -rlaF -e "$MARKER" -e dev-reload.js -e /__dev/reload "$d" || true)
[ -n "$hits" ] && { printf 'web-dev-guard: FAIL dev marker/reload client in: %s\n' $hits; bad=1; }
[ $bad = 0 ] && echo "web-dev-guard: ok, no dev mode in $d"
exit $bad
