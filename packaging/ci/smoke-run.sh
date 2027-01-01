#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# smoke-run.sh <target> <portable.AppImage> <binary-sha256> [<pkg.deb|pkg.rpm> [<slim.AppImage>]]   (release.yml job smoke)
# Paths are relative to the repo root. Writes dist/smoke-portable.log (+ dist/smoke-installed.log, dist/smoke-slim.log).
# Nothing here comes from a floating repo except what the deb install itself is about:
#   X server  = Xvfb + xwininfo of the PINNED Fedora 44 env (fedora-env.sh: digest-pinned OCI +
#               fedora-pkgset.lock.tsv, sha256 + rpm -K), in a --network=host container: the X socket
#               (abstract namespace + the shared /tmp/.X11-unix) is reachable from the host and from
#               the target containers.
#   ubuntu-*  = the runner host itself; ubuntu-26.04 also `apt-get install ./<deb>`: that is the test
#               (do the deb's dependency names resolve on stock Ubuntu 26.04?), test-only, never shipped.
#               The portable launch runs after ubuntu-host-libs.sh install (pinned host GL/X/font libs,
#               release.yml); `restore` purges them before the deb install, so the deb sees the stock runner.
#   fedora-44 = the pinned env; `rpm -i <rpm>` WITHOUT dnf/--nodeps: every Requires of the rpm must be
#               satisfied by the pinned Fedora 44 set.
#   debian-13 = debian:trixie-20260803 by digest, apt from its frozen snapshot (= deb-build.sh): `apt-get install
#               ./<deb>`, then the installed binary (#668). Then the slim AppImage in a SECOND, fresh container that
#               has only libwebkit2gtk-4.1-0 (what the slim asks for), so nothing the deb installed can help it.
#               No portable launch: its bundled Fedora 44 libraries
#               need glibc 2.43, Debian 13 has 2.41.
#   debian-12 = debian:bookworm-20261005 (2026-10-06) by multi-arch index digest, portable only.
# rc 0 = every launch PASS (and installed binary sha256 == the AppImage binary).
set -euo pipefail
TGT=${1:?target} P=${2:?portable} B=${3:?binary sha256} PKG=${4:-} SLIM=${5:-}
ROOT=$(cd "$(dirname "$0")/../.." && pwd); cd "$ROOT"
DEBIAN12=docker.io/library/debian@sha256:2c037a04925515fdd6ea85ea14a682d0e79931f5e9f5d07b6dbfc6ba12f9e858
DEBIAN13=docker.io/library/debian@sha256:34cd9e9fd437c0a095ec39cb2e73422c9f30821b0d0848ed74fd0d43bae4d958 SNAP13=20260803T000000Z   # = deb-build.sh
say() { echo "[$(date -u +%H:%M:%S)] smoke-run[$TGT]: $*"; }
die() { say "FAIL: $*"; exit 1; }
if [ "$TGT" = debian-13 ]; then
  [ -n "$PKG" ] && [ -n "$SLIM" ] || die "debian-13 needs the deb and the slim AppImage"
  grep -qx "DIGEST=${DEBIAN13#*@}" packaging/ci/deb-build.sh && grep -qx "SNAP=$SNAP13" packaging/ci/deb-build.sh || die "Debian 13 digest/snapshot != deb-build.sh"
fi
apt13() { # <container>: apt reads only the frozen snapshot
  podman exec -e SNAP="$SNAP13" "$1" sh -ec 'rm -f /etc/apt/sources.list.d/*
    echo "deb [check-valid-until=no] http://snapshot.debian.org/archive/debian/$SNAP trixie main" > /etc/apt/sources.list
    apt-get -q -o Acquire::Retries=3 update'; }
F44=$(bash packaging/ci/fedora-env.sh image) || die "fedora image"
bash packaging/ci/fedora-env.sh fetch "$ROOT/dist/f44-rpms"
X11=/tmp/.X11-unix; [ -d "$X11" ] || sudo install -d -m 1777 "$X11"
XC=smoke-x-$$ TC= SC=
trap 'podman rm -f -t 1 "$XC" ${TC:+"$TC"} ${SC:+"$SC"} >/dev/null 2>&1 || true' EXIT
podman run -d --name "$XC" --network=host -v "$X11:$X11" -v "$ROOT:/w" -w /w "$F44" sleep infinity >/dev/null
podman exec "$XC" bash packaging/ci/fedora-env.sh install /w/dist/f44-rpms /tmp/pkgset.tsv
podman exec "$XC" rpm -q xorg-x11-server-Xvfb xwininfo
podman exec -d "$XC" Xvfb :99 -screen 0 1280x800x24 -nolisten tcp
export DISPLAY=:99 XWININFO="podman exec $XC xwininfo"
for _ in $(seq 50); do $XWININFO -display :99 -root >/dev/null 2>&1 && break; sleep 0.2; done
$XWININFO -display :99 -root >/dev/null 2>&1 || die "Xvfb did not start"
say "Xvfb :99 up in $XC ($F44)"
RUN=() APPDIR=$ROOT
case "$TGT" in
  ubuntu-*)  ;;
  fedora-44) RUN=(podman exec "$XC") APPDIR=/w ;;
  debian-12) TC=smoke-t-$$
             podman run -d --name "$TC" --network=host -v "$X11:$X11" -v "$ROOT:/w" -w /w "$DEBIAN12" sleep infinity >/dev/null
             RUN=(podman exec "$TC") APPDIR=/w ;;
  debian-13) TC=smoke-t-$$
             podman run -d --name "$TC" --network=host -v "$X11:$X11" -v "$ROOT:/w" -w /w "$DEBIAN13" sleep infinity >/dev/null
             RUN=(podman exec "$TC") APPDIR=/w ;;
  *) die "unknown target $TGT" ;;
esac
rc=0
if [ "$TGT" = debian-13 ]; then say "portable: not launched, its bundled Fedora 44 libraries need glibc 2.43"
else bash packaging/ci/launch-smoke.sh "$TGT portable" 120 "$APPDIR/$P" "${RUN[@]}" | tee dist/smoke-portable.log || rc=1; fi
if [ -n "$PKG" ]; then
  case "$TGT" in
    ubuntu-26.04) if [ -f dist/host-dpkg-before.tsv ]; then bash packaging/ci/ubuntu-host-libs.sh restore; fi
                  # The runner IMAGE ships a third-party apt source for packages.microsoft.com (runner
                  # tooling, not Ubuntu). It is no part of "do the deb's dependency names resolve on stock
                  # Ubuntu", and its 403 / "no longer signed" InRelease fails apt-get update (run
                  # 49568907480). Exactly the sources.list.d files naming that host are renamed to
                  # *.disabled (apt ignores that suffix) and logged; apt-get update stays fatal on any
                  # other error, and a microsoft entry anywhere else still fails it.
                  for s in /etc/apt/sources.list.d/*; do
                    [ -f "$s" ] && grep -qE '^[^#]*packages\.microsoft\.com' "$s" || continue
                    say "disable runner-image apt source $s: $(grep -m1 -E '^[^#]*packages\.microsoft\.com' "$s")"
                    sudo mv "$s" "$s.disabled"
                  done
                  sudo apt-get update -q && sudo apt-get install -y --no-install-recommends "./$PKG" ;;
    fedora-44)    podman exec "$XC" rpm -i --test "/w/$PKG" && podman exec "$XC" rpm -i "/w/$PKG" ;;
    debian-13)    apt13 "$TC"
                  podman exec -e DEBIAN_FRONTEND=noninteractive "$TC" apt-get -q -y -o Acquire::Retries=3 install --no-install-recommends "./$PKG" ;;
    *) die "no package install for $TGT" ;;
  esac
  got=$("${RUN[@]}" sha256sum /usr/bin/opensidian | cut -d' ' -f1); say "installed /usr/bin/opensidian sha256 $got"
  [ "$got" = "$B" ] || { say "installed binary != AppImage binary ($B)"; rc=1; }
  bash packaging/ci/launch-smoke.sh "$TGT installed" 120 /usr/bin/opensidian "${RUN[@]}" | tee dist/smoke-installed.log || rc=1
fi
if [ "$TGT" = debian-13 ]; then
  # the first container goes, and its window with it: a leftover "Opensidian" window must not count for the slim
  podman rm -f -t 1 "$TC" >/dev/null; TC=
  shown() { $XWININFO -display :99 -root -tree | grep '"Opensidian"' >/dev/null; }   # not grep -q: with pipefail a SIGPIPE would read as "no window"
  for _ in $(seq 20); do shown || break; sleep 0.5; done
  if shown; then die "the window of the installed app is still there"; fi
  SC=smoke-s-$$
  podman run -d --name "$SC" --network=host -v "$X11:$X11" -v "$ROOT:/w" -w /w "$DEBIAN13" sleep infinity >/dev/null
  apt13 "$SC"
  podman exec -e DEBIAN_FRONTEND=noninteractive "$SC" apt-get -q -y -o Acquire::Retries=3 install --no-install-recommends "libwebkit2gtk-4.1-0=2.52.3-2~deb13u1"
  got=$(podman exec -w /tmp "$SC" sh -ec '"$0" --appimage-extract usr/bin/opensidian >/dev/null; sha256sum squashfs-root/usr/bin/opensidian' "/w/$SLIM" | cut -d' ' -f1)
  say "slim: usr/bin/opensidian sha256 $got"
  [ "$got" = "$B" ] || { say "slim binary != release binary ($B)"; rc=1; }
  bash packaging/ci/launch-smoke.sh "$TGT slim" 120 "/w/$SLIM" podman exec "$SC" | tee dist/smoke-slim.log || rc=1
fi
exit $rc
