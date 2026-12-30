#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# packaging/ci/glibc-floor.sh (#668) on real ELF fixtures: a stand-in libm.so.6 that defines chosen
# version names is linked against, so the test needs no newer glibc than the machine has.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); chk=$(cd "$here/../../.." && pwd)/packaging/ci/glibc-floor.sh
t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
fails=0
expect() { # <want rc> <text the output must have> <name> <args...>
  local want=$1 text=$2 name=$3; shift 3; local rc=0
  bash "$chk" "$@" >"$t/out" 2>&1 || rc=$?
  if [ "$rc" = "$want" ] && grep -qF -- "$text" "$t/out"; then echo "ok   $name (rc=$rc)"
  else echo "FAIL $name: rc=$rc want $want, text '$text'"; sed 's/^/     /' "$t/out"; fails=1; fi; }
mk() { # <version name> <out>: a shared object that needs fake_fn@<version name> from libm.so.6
  local d; d=$(mktemp -d "$t/mk.XXXXXX")
  echo 'int fake_fn(void){return 1;}' >"$d/m.c"; echo "$1 { global: fake_fn; };" >"$d/m.map"
  gcc -shared -fPIC -nostdlib -Wl,-soname,libm.so.6 -Wl,--version-script="$d/m.map" -o "$d/libm.so.6" "$d/m.c"
  echo 'int fake_fn(void); int use(void){return fake_fn();}' >"$d/u.c"
  gcc -shared -fPIC -nostdlib -o "$2" "$d/u.c" "$d/libm.so.6"; }
mkdir -p "$t/ok" "$t/mixed" "$t/empty"
mk GLIBC_2.41 "$t/ok/a.so"; mk GLIBC_2.9 "$t/ok/b.so"; echo "GLIBC_2.99 in a text file" >"$t/ok/note.txt"
mk GLIBC_2.43 "$t/new.so"; cp "$t/ok/a.so" "$t/new.so" "$t/mixed/"
mk GLIBC_ABI_DT_RELR "$t/relr.so"; mk GLIBC_ABI_GNU2_TLS "$t/tls.so"; mk GLIBC_ABI_FUTURE "$t/fut.so"; mk GLIBC_PRIVATE "$t/priv.so"
echo 'const char s[]="GLIBC_2.99"; int f(void){return 1;}' >"$t/s.c"; gcc -shared -fPIC -nostdlib -o "$t/static.so" "$t/s.c"
expect 0 "floor: GLIBC_2.41," "2.41 at limit 2.41" 2.41 "$t/ok/a.so"
expect 0 "floor: GLIBC_2.9,"  "2.9 is older than 2.41 (version order, not text order)" 2.41 "$t/ok/b.so"
expect 0 "2 ELF file(s)"      "directory, text files ignored" 2.41 "$t/ok"
expect 1 "fake_fn@GLIBC_2.43" "2.43 at limit 2.41 is red and names the symbol" 2.41 "$t/new.so"
expect 0 "RESULT: PASS"       "2.43 at limit 2.43" 2.43 "$t/new.so"
expect 1 "1 above the limit"  "one bad file in a directory is red" 2.41 "$t/mixed"
expect 1 "RESULT: FAIL"       "good file first, bad file second is red" 2.41 "$t/ok/a.so" "$t/new.so"
expect 0 "floor: GLIBC_2.36," "DT_RELR marker = 2.36" 2.41 "$t/relr.so"
expect 1 "needs 2.36"         "DT_RELR marker at limit 2.35" 2.35 "$t/relr.so"
expect 0 "floor: GLIBC_2.41," "GNU2_TLS marker = 2.41" 2.41 "$t/tls.so"
expect 1 "needs 2.41"         "GNU2_TLS marker at limit 2.39" 2.39 "$t/tls.so"
expect 1 "unknown:GLIBC_ABI_FUTURE" "unknown marker is red at any limit" 2.99 "$t/fut.so"
expect 1 "unknown:GLIBC_PRIVATE"    "GLIBC_PRIVATE is red" 2.99 "$t/priv.so"
expect 1 "needs no glibc version"   "file without a glibc need is red (a name in a string does not count)" 2.41 "$t/static.so"
expect 1 "is not an ELF file" "text file argument" 2.41 "$t/ok/note.txt"
expect 1 "no ELF file"        "empty directory" 2.41 "$t/empty"
expect 1 "no such file"       "missing path" 2.41 "$t/nope"
expect 2 "usage:"             "bad limit" 41 "$t/ok"
expect 2 "usage:"             "no file" 2.41
[ "$fails" = 0 ] && echo "glibc-floor.test: all ok" || { echo "glibc-floor.test: FAILED"; exit 1; }
