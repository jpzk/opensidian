#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# deb-depends-check.sh <file with the Depends field> <binary>   (#668, called by deb-build.sh)
# The deb is wrapped in Debian 13 and installed on newer systems too, so its Depends must be MINIMUM versions:
#   - every version relation is (>= x). An exact pin (=) or an upper bound (<<, <=) would block the install
#     on the next Debian or Ubuntu, or after a normal WebKitGTK security update. No relation at all is fine.
#   - libc6 has a minimum, and it is not lower than the glibc the binary needs (glibc-floor.sh reads that from
#     the ELF). Too low = 1.0.1 on Debian 13: apt installs it, the program does not start.
# rc 0 = ok, 1 = a rule is broken, 2 = usage.
set -euo pipefail
export LC_ALL=C
[ $# = 2 ] && [ -s "$1" ] && [ -f "$2" ] || { echo "usage: deb-depends-check.sh <file with the Depends field> <binary>" >&2; exit 2; }
here=$(cd "$(dirname "$0")" && pwd)
fail() { echo "deb-depends-check: FAIL: $*" >&2; exit 1; }
[ "$(wc -l < "$1")" -le 1 ] || fail "$1 has more than one line"
dep=$(cat "$1") libc=
re='^([a-z0-9][a-z0-9+.-]+)(:any)?( \(([<>=]+) ([^ ()]+)\))?$'
while IFS= read -r e; do
  e=$(sed -E 's/^ +//; s/ +$//' <<< "$e")
  [[ $e =~ $re ]] || fail "cannot read the entry '$e'"
  name=${BASH_REMATCH[1]} op=${BASH_REMATCH[4]} ver=${BASH_REMATCH[5]}
  case $op in ''|'>=') ;; *) fail "'$e': only minimum versions (>=) are allowed" ;; esac
  if [ "$name" = libc6 ]; then
    [ -z "$libc" ] || fail "libc6 is listed twice"
    libc=${ver:-none}
  fi
done <<< "$(tr ',|' '\n\n' <<< "$dep")"
[ -n "$libc" ] || fail "no libc6 in: $dep"
[ "$libc" != none ] || fail "libc6 has no minimum version"
# only the number is read here; the limit itself (2.41) is checked where the binary is built
out=$(bash "$here/glibc-floor.sh" 2.99 "$2") || fail "glibc-floor.sh cannot read $2: $out"
need=$(sed -n 's/^glibc floor: GLIBC_\(2\.[0-9]*\),.*/\1/p' <<< "$out")
[ -n "$need" ] || fail "no glibc need found in $2"
[ "$(printf '%s\n%s\n' "$need" "${libc%%-*}" | sort -V | head -n1)" = "$need" ] || fail "Depends asks for libc6 >= $libc, but the binary needs glibc $need"
echo "deb-depends-check: OK, minimum versions only; libc6 >= $libc, the binary needs glibc $need"
