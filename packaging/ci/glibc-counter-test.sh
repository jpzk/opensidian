#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# glibc-counter-test.sh [logdir]   (#668; linux.yml job glibc-floor, dispatched runs only; needs podman, readelf)
# Counter-test with a file that is KNOWN to be bad: the published 1.0.1 deb (compiled on Fedora 44) must
#   1. install on Debian 13 and then NOT start, with "GLIBC_2.43' not found" (the error of #668), and
#   2. be rejected by glibc-floor.sh at 2.41.
# Both failures are EXPECTED and count as a pass. Anything else is red: the program starts, it fails for another
# reason, it does not install, or the check accepts it. Then the Debian 13 checks prove nothing.
# Input: the immutable release v1.0.1, pinned by sha256 per arch. Container = deb-build.sh's image and snapshot.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
LOG=${1:-.}; mkdir -p "$LOG"; LOG=$(readlink -f "$LOG")/glibc-counter-test.log
DEBIAN13=docker.io/library/debian@sha256:34cd9e9fd437c0a095ec39cb2e73422c9f30821b0d0848ed74fd0d43bae4d958 SNAP13=20260803T000000Z
say() { echo "[$(date -u +%H:%M:%S)] counter-test: $*"; }
die() { say "FAIL: $*"; exit 1; }
grep -qx "DIGEST=${DEBIAN13#*@}" "$HERE/deb-build.sh" && grep -qx "SNAP=$SNAP13" "$HERE/deb-build.sh" || die "Debian digest/snapshot != deb-build.sh"
ARCH=$(uname -m)
case "$ARCH" in
  x86_64)  SHA=8ac40df4c4c2e93dfac4477eb3f24785239bea25a5511c9387d4f31817fd1d68 ;;
  aarch64) SHA=84d723e402a12575cce3e3dc2d106a1ada0d1bd839a37aecc78b6f2b458d3ace ;;
  *) die "unsupported arch $ARCH" ;;
esac
URL=https://github.com/jpzk/opensidian/releases/download/v1.0.1/opensidian-1.0.1-$ARCH.deb
W=$(mktemp -d); trap 'rm -rf "$W"' EXIT
curl -fsSL --retry 3 -m 300 -o "$W/old.deb" "$URL"
echo "$SHA  $W/old.deb" | sha256sum -c - || die "sha256 of $URL"
podman run --rm --network=host -v "$W:/in" -e SNAP="$SNAP13" -e DEBIAN_FRONTEND=noninteractive "$DEBIAN13" sh -ec '
  rm -f /etc/apt/sources.list.d/*
  echo "deb [check-valid-until=no] http://snapshot.debian.org/archive/debian/$SNAP trixie main" > /etc/apt/sources.list
  { apt-get -q -o Acquire::Retries=3 update; apt-get -q -y -o Acquire::Retries=3 install --no-install-recommends /in/old.deb; } >/in/apt.log 2>&1 || { tail -n 20 /in/apt.log; exit 1; }
  cp /usr/bin/opensidian /in/old-binary
  grep PRETTY_NAME /etc/os-release; ldd --version | head -n 1
  echo "INSTALLED $(dpkg-query -W opensidian)"
  rc=0; timeout 20 /usr/bin/opensidian >/in/start.log 2>&1 || rc=$?
  head -n 5 /in/start.log; echo "START rc=$rc"' 2>&1 | tee "$LOG" || die "the 1.0.1 deb did not install on Debian 13 (that is not the known fault)"
grep -q '^INSTALLED opensidian' "$LOG" || die "not installed"
grep -q '^START rc=1$' "$LOG" || die "the 1.0.1 program did not stop with rc 1"
grep -qF "GLIBC_2.43' not found" "$LOG" || die "it failed, but not with the GLIBC_2.43 error"
say "expected failure 1 seen: the published 1.0.1 deb installs on Debian 13 and does not start (GLIBC_2.43 not found)"
rc=0; bash "$HERE/glibc-floor.sh" 2.41 "$W/old-binary" >"$W/floor.log" 2>&1 || rc=$?
tee -a "$LOG" <"$W/floor.log"
[ "$rc" = 1 ] && grep -q 'needs 2\.43$' "$W/floor.log" || die "glibc-floor.sh rc=$rc: it must reject the 1.0.1 binary (needs 2.43, limit 2.41)"
say "expected failure 2 seen: glibc-floor.sh rejects the 1.0.1 binary"
echo "RESULT: PASS (both failures were expected)" | tee -a "$LOG"
