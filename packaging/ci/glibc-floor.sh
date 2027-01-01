#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# glibc-floor.sh <max> <ELF file | directory>...   (#668)
# Fails when anything given needs a newer glibc than <max> (e.g. 2.41 = Debian 13). A program that
# needs GLIBC_2.43 does not start on an older system: glibc is never bundled, and the loader stops
# with "version `GLIBC_2.43' not found".
# Source of truth: the ELF version NEEDS (readelf -V, .gnu.version_r), i.e. exactly what the loader
# checks. Not `strings`: a version name inside a text or a symbol DEFINITION is not a need.
# GLIBC_ABI_* markers are versions too, without a number in the name:
#   GLIBC_ABI_DT_RELR   glibc 2.36
#   GLIBC_ABI_GNU2_TLS, GLIBC_ABI_DT_X86_64_PLT   2.41 (a backport: the libc6 2.41-12+deb13u3 of Debian 13 defines both)
#   any other marker, or GLIBC_PRIVATE: unknown -> fail, never guess
# Fails closed: no readelf, a missing path, no ELF found, or a FILE argument without any glibc need.
# rc 0 = floor <= max, 1 = above / unknown / unreadable, 2 = usage.
set -euo pipefail
export LC_ALL=C
usage() { echo "usage: glibc-floor.sh <max, e.g. 2.41> <ELF file | directory>..." >&2; exit 2; }
[ $# -ge 2 ] || usage
MAX=$1; shift
[[ $MAX =~ ^2\.[0-9]+$ ]] || usage
die() { echo "glibc-floor: FAIL: $*" >&2; exit 1; }
command -v readelf >/dev/null || die "no readelf (binutils)"
is_elf() { [ "$(head -c4 "$1" | od -An -tx1 | tr -d ' \n')" = 7f454c46 ]; }
above() { [ "$1" != "$MAX" ] && [ "$(printf '%s\n%s\n' "$1" "$MAX" | sort -V | tail -n1)" = "$1" ]; }
needs() { # <elf> -> one glibc version name per line, from the version NEEDS section only
  local o; o=$(readelf -VW "$1" 2>&1) || return 1
  awk '/^Version needs section/ {n=1; next} /^Version (symbols|definition) section/ {n=0}
       n { for (i = 1; i < NF; i++) if ($i == "Name:" && $(i+1) ~ /^GLIBC_/) print $(i+1) }' <<< "$o" | sort -u
}
list=$(mktemp); trap 'rm -f "$list"' EXIT
top=0 n=0 bad=0
one() { # <elf> <explicit file argument: 1|0>
  local f=$1 v x m=0 why=
  v=$(needs "$f") || die "readelf cannot read $f"
  if [ -z "$v" ]; then
    [ "$2" = 0 ] || die "$f needs no glibc version at all (static or not the expected binary?)"
    return 0
  fi
  for x in $v; do
    case $x in
      GLIBC_ABI_DT_RELR) x=2.36 ;;
      GLIBC_ABI_GNU2_TLS|GLIBC_ABI_DT_X86_64_PLT) x=2.41 ;;
      GLIBC_[0-9]*) x=${x#GLIBC_} ;;
      *) why="$why unknown:$x"; continue ;;
    esac
    [ "$(printf '%s\n%s\n' "$x" "$m" | sort -V | tail -n1)" = "$m" ] || m=$x
  done
  [ "$(printf '%s\n%s\n' "$m" "$top" | sort -V | tail -n1)" = "$top" ] || top=$m
  if above "$m"; then why=" needs $m$why"; fi
  n=$((n+1))
  if [ -n "$why" ]; then
    bad=$((bad+1)); echo "ABOVE $MAX  $f:$why"
    readelf -W --dyn-syms "$f" | grep -oE '[A-Za-z0-9_]+@GLIBC_2\.[0-9]+' | sort -u | while IFS= read -r x; do
      if above "${x##*@GLIBC_}"; then echo "            $x"; fi; done
  fi
}
for p in "$@"; do
  if [ -d "$p" ]; then
    find "$p" -type f -print0 | sort -z >"$list"
    while IFS= read -r -d '' f; do if is_elf "$f"; then one "$f" 0; fi; done < "$list"
  elif [ -f "$p" ]; then is_elf "$p" || die "$p is not an ELF file"; one "$p" 1
  else die "no such file or directory: $p"; fi
done
[ "$n" -gt 0 ] || die "no ELF file with a glibc need in: $*"
echo "glibc floor: GLIBC_$top, limit $MAX, $n ELF file(s) checked, $bad above the limit"
if [ "$bad" = 0 ]; then echo "RESULT: PASS"; else echo "RESULT: FAIL"; exit 1; fi
