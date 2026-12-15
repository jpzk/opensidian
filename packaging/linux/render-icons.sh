#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Renders every committed launcher/window icon PNG from ONE file, the official logo
# packaging/linux/opensidian.svg. Run from anywhere; writes into the repo:
#   src-tauri/icons/icon.png            128x128 RGBA (window/taskbar icon tauri
#                                        compiles into the binary; icons/icon.png is
#                                        tauri-codegen's default_window_icon on Linux)
#   packaging/linux/icons/{48,64,128,256,512}.png   hicolor launcher icons
#   src-tauri/icons/macos-1024.png      1024x1024 RGBA macOS app icon (Dock/Finder), from
#                                        packaging/macos/opensidian-macos.svg = the same logo on
#                                        the gray Apple-grid tile; .github/workflows/macos.yml
#                                        builds icon.icns from it (#275). Linux/Windows never use it.
# Swapping the logo = replace opensidian.svg, re-run this, commit the outputs.
#
# PINNED RENDERER: rsvg-convert from librsvg2-tools-2.62.0-1.fc44, installed from the
# frozen Fedora 44 GA repo (dnf --repo=fedora) inside the Fedora 44 GA base image,
# pinned by digest (released 2026-04-22):
#   fedora:44@sha256:f1e66cdd6eff2c9ccad192f8865af9be6d69b46b3f13329d2975a2d61a1296c5 (x86_64)
#   from Fedora-Container-Base-Generic-44-1.7.<arch>.oci.tar.xz (x86_64 or aarch64 = host;
#   per-arch digest + file sha256 below)
#   (x86_64 file sha256 75200f5752a74a21a616ca9a75e25beb594e2e117a0195c54f87c0b3e3974d1b)
# Same svg + same renderer = same bytes; a re-run must leave `git status` clean.
# Needs podman. The image is loaded from the checksummed OCI archive if absent.
set -euo pipefail
R=$(cd "$(dirname "$(readlink -f "$0")")/../.." && pwd)
SVG_SHA=a09ac826e7354805cfa8c02d50718a5366bffccd5edd1c86fb6e9005ca779736
RSVG=librsvg2-tools-2.62.0-1.fc44
# the image of the HOST arch (same per-arch pins as packaging/ci/rpm-build.sh). The
# committed PNGs were rendered on x86_64; re-run there to check `git status` stays clean.
ARCH=$(uname -m)
case "$ARCH" in
  x86_64)  OCI_SHA=75200f5752a74a21a616ca9a75e25beb594e2e117a0195c54f87c0b3e3974d1b
           DIGEST=sha256:f1e66cdd6eff2c9ccad192f8865af9be6d69b46b3f13329d2975a2d61a1296c5 ;;
  aarch64) OCI_SHA=eca19542a48a8e39b84e869713a1fa2408cbcc578de26c25ae72e3334ef968c1
           DIGEST=sha256:bebe5bd9e882469b64cc950da834288bdebca8921ec4bb50646378d672da0ff5 ;;
  *) echo "[render-icons] FAIL: unsupported arch $ARCH (x86_64|aarch64)"; exit 1 ;;
esac
IMG=localhost/fedora@$DIGEST
OCI_URL=https://dl.fedoraproject.org/pub/fedora/linux/releases/44/Container/$ARCH/images/Fedora-Container-Base-Generic-44-1.7.$ARCH.oci.tar.xz
say(){ echo "[render-icons] $*"; }
S=$R/packaging/linux/opensidian.svg
got=$(sha256sum "$S" | cut -d' ' -f1)
say "svg $got"
[ "$got" = "$SVG_SHA" ] || say "NOTE: svg is not the v0.4 official logo ($SVG_SHA) — update SVG_SHA when swapping on purpose"
command -v podman >/dev/null || { say "FAIL: needs podman"; exit 1; }
if ! podman image exists "$IMG"; then
  C=${XDG_CACHE_HOME:-$HOME/.cache}/opensidian-fedora44; mkdir -p "$C"; A=$C/${OCI_URL##*/}
  [ -s "$A" ] || curl -4 -fsSL -o "$A" "$OCI_URL"
  echo "$OCI_SHA  $A" | sha256sum -c - >/dev/null || { say "FAIL: OCI archive sha256 mismatch"; exit 1; }
  rm -rf "$C/oci" && mkdir "$C/oci" && tar xJf "$A" -C "$C/oci"
  podman tag "$(podman pull -q "oci:$C/oci")" localhost/fedora:44
  podman image exists "$IMG" || { say "FAIL: loaded image does not carry $DIGEST"; exit 1; }
fi
mkdir -p "$R/packaging/linux/icons"
podman run --rm --network=host -v "$R:/r:z" "$IMG" bash -euo pipefail -c '
  dnf -y -q --repo=fedora --setopt=install_weak_deps=False install '"$RSVG"' >/tmp/dnf.log 2>&1 || { tail -20 /tmp/dnf.log; exit 1; }
  echo "[render-icons] renderer $(rpm -q librsvg2-tools) ($(rsvg-convert --version))"
  r(){ rsvg-convert -w $1 -h $1 -f png -o "$2" /r/packaging/linux/opensidian.svg; }
  for s in 48 64 128 256 512; do r $s /r/packaging/linux/icons/$s.png; done
  r 128 /r/src-tauri/icons/icon.png
  rsvg-convert -w 1024 -h 1024 -f png -o /r/src-tauri/icons/macos-1024.png /r/packaging/macos/opensidian-macos.svg
'
cd "$R"
for f in packaging/linux/icons/{48,64,128,256,512}.png src-tauri/icons/icon.png src-tauri/icons/macos-1024.png; do
  say "$(sha256sum "$f" | cut -c1-64)  $f  $(file -b "$f" | cut -d, -f2,3,4 | tr -d ' ' )"
done
