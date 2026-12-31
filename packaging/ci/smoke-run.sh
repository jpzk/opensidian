#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# smoke-run.sh <target> <portable.AppImage> <binary-sha256> [<pkg.deb|pkg.rpm>]   (release.yml job smoke)
# Paths are relative to the repo root. Writes dist/smoke-portable.log (+ dist/smoke-installed.log).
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
#   archlinux = archlinux:base-20261011.0.609700 by index digest, x86_64 only (the official image
#               has no arm64 manifest). The base image is bare, so before the PORTABLE launch the
#               container gets the X/GL/font host class the portable leaves out by installing the
#               .pkg.tar.zst's own Depends (ubuntu-host-libs.sh does that job on the ubuntu rows).
#               `pacman -Syu` runs first: Arch is rolling, so the row's point is "do those Depends
#               resolve against TODAY's Arch repos". Then `pacman -U <pkg>` (a local file is never
#               signature-checked; that is what plain `pacman -U` does for every local package).
#   debian-12 = debian:bookworm-20261005 (2026-10-06) by multi-arch index digest, portable only.
# rc 0 = every launch PASS (and installed binary sha256 == the AppImage binary).
set -euo pipefail
TGT=${1:?target} P=${2:?portable} B=${3:?binary sha256} PKG=${4:-}
ROOT=$(cd "$(dirname "$0")/../.." && pwd); cd "$ROOT"
DEBIAN12=docker.io/library/debian@sha256:2c037a04925515fdd6ea85ea14a682d0e79931f5e9f5d07b6dbfc6ba12f9e858
ARCHX86=docker.io/library/archlinux@sha256:3c64b538588416593f69a1aebd2f2ec0f2541b29159f32556fa7def2167147a0
say() { echo "[$(date -u +%H:%M:%S)] smoke-run[$TGT]: $*"; }
die() { say "FAIL: $*"; exit 1; }
F44=$(bash packaging/ci/fedora-env.sh image) || die "fedora image"
bash packaging/ci/fedora-env.sh fetch "$ROOT/dist/f44-rpms"
X11=/tmp/.X11-unix; [ -d "$X11" ] || sudo install -d -m 1777 "$X11"
XC=smoke-x-$$ TC=
trap 'podman rm -f -t 1 "$XC" ${TC:+"$TC"} >/dev/null 2>&1 || true' EXIT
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
  archlinux) [ -n "$PKG" ] || die "archlinux needs the .pkg.tar.zst (its Depends are the host class)"
             TC=smoke-t-$$
             podman run -d --name "$TC" --network=host -v "$X11:$X11" -v "$ROOT:/w" -w /w "$ARCHX86" sleep infinity >/dev/null
             RUN=(podman exec "$TC") APPDIR=/w
             # the base image is bare (no X/GL/font): give the portable the host class it leaves out
             # by policy, from the package's own Depends (= what `pacman -U` will pull below).
             # Refresh the (mirror-lagged) keyring first, then upgrade the whole base image in ONE
             # -Syu transaction: a bare -Sy before installing would mix new libs with its old glibc.
             podman exec "$TC" pacman -Sy --noconfirm archlinux-keyring >/dev/null || die "pacman -Sy keyring"
             podman exec "$TC" pacman -Syu --noconfirm >/dev/null || die "pacman -Syu"
             podman exec "$TC" pacman -S --noconfirm --needed \
               $(podman exec "$TC" pacman -Qip "/w/$PKG" | sed -n 's/^Depends On *: *//p') || die "install Depends"
             ;;
  *) die "unknown target $TGT" ;;
esac
rc=0
bash packaging/ci/launch-smoke.sh "$TGT portable" 120 "$APPDIR/$P" "${RUN[@]}" | tee dist/smoke-portable.log || rc=1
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
    archlinux)    podman exec "$TC" pacman -U --noconfirm "/w/$PKG" ;;
    *) die "no package install for $TGT" ;;
  esac
  got=$("${RUN[@]}" sha256sum /usr/bin/opensidian | cut -d' ' -f1); say "installed /usr/bin/opensidian sha256 $got"
  [ "$got" = "$B" ] || { say "installed binary != AppImage binary ($B)"; rc=1; }
  bash packaging/ci/launch-smoke.sh "$TGT installed" 120 /usr/bin/opensidian "${RUN[@]}" | tee dist/smoke-installed.log || rc=1
fi
exit $rc
