#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# packaging/ci/deb-depends-check.sh (#668): red on exact pins, upper bounds and a libc6 minimum that is too low.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); chk=$(cd "$here/../../.." && pwd)/packaging/ci/deb-depends-check.sh
t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
fails=0
# a shared object that needs fake_fn@GLIBC_2.39 from a stand-in libm.so.6 (as in glibc-floor.test.sh)
echo 'int fake_fn(void){return 1;}' >"$t/m.c"; echo 'GLIBC_2.39 { global: fake_fn; };' >"$t/m.map"
gcc -shared -fPIC -nostdlib -Wl,-soname,libm.so.6 -Wl,--version-script="$t/m.map" -o "$t/libm.so.6" "$t/m.c"
echo 'int fake_fn(void); int use(void){return fake_fn();}' >"$t/u.c"
gcc -shared -fPIC -nostdlib -o "$t/bin" "$t/u.c" "$t/libm.so.6"
expect() { # <want rc> <text the output must have> <name> <Depends>
  local rc=0; printf '%s\n' "$4" >"$t/dep"
  bash "$chk" "$t/dep" "$t/bin" >"$t/out" 2>&1 || rc=$?
  if [ "$rc" = "$1" ] && grep -qF -- "$2" "$t/out"; then echo "ok   $3 (rc=$rc)"
  else echo "FAIL $3: rc=$rc want $1, text '$2'"; sed 's/^/     /' "$t/out"; fails=1; fi; }
W='libwebkit2gtk-4.1-0 (>= 2.41.90)'
expect 0 "needs glibc 2.39"      "equal minimum, one entry without a version" "libc6 (>= 2.39), $W, gstreamer1.0-plugins-good"
expect 0 "libc6 >= 2.41-12"      "higher minimum with a Debian revision" "$W, libc6 (>= 2.41-12+deb13u3)"
expect 0 "OK"                    "alternatives and epochs" "libc6 (>= 2.39), libgtk-3-0t64 (>= 3.24) | libgtk-3-0 (>= 1:3.24)"
expect 1 "binary needs glibc 2.39" "minimum below the need" "libc6 (>= 2.38), $W"
expect 1 "binary needs glibc 2.39" "2.4 is older than 2.39 (version order, not text order)" "libc6 (>= 2.4), $W"
expect 1 "only minimum versions" "exact pin" "libc6 (>= 2.39), libwebkit2gtk-4.1-0 (= 2.52.3-2~deb13u1)"
expect 1 "only minimum versions" "exact pin behind an alternative" "libc6 (>= 2.39), $W | libfoo (= 1)"
expect 1 "only minimum versions" "upper bound" "libc6 (>= 2.39), libwebkit2gtk-4.1-0 (<< 2.55)"
expect 1 "only minimum versions" "exact libc6" "libc6 (= 2.41-12), $W"
expect 1 "no libc6"              "libc6 missing (libc6-dev does not count)" "libc6-dev (>= 2.41), $W"
expect 1 "no minimum version"    "libc6 without a version" "libc6, $W"
expect 1 "cannot read"           "unreadable entry" "libc6 (>= 2.39), Lib Foo"
[ "$fails" = 0 ] && echo "deb-depends-check.test: all ok" || { echo "deb-depends-check.test: FAILED"; exit 1; }
