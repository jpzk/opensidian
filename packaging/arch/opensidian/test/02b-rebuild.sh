#!/bin/bash
# depends-only PKGBUILD change: rebuild reusing srcdir (makepkg without -C keeps
# src/.../target, cargo fingerprints unchanged -> no recompile), then namcap again.
set -uo pipefail; . "$(dirname "$0")/common.sh"
L=$W/logs; B=$R/home/builder/opensidian
export BWRAP_EXTRA="--setenv MAKEFLAGS -j4 --setenv CARGO_BUILD_JOBS 4"
cp "$W/pkg/PKGBUILD" "$B/PKGBUILD"; sha256sum "$B/PKGBUILD"
asroot pacman -S --noconfirm --needed --asdeps --disable-download-timeout cairo dbus gdk-pixbuf2 glib2 glibc gtk3 hicolor-icon-theme libgcc libsoup3 webkit2gtk-4.1 2>&1 | tail -3
echo "[$(date -u +%T)] verifysource"
asuser bash -c 'cd opensidian && makepkg --verifysource -f' > "$L/02b-verifysource.log" 2>&1; vs=$?
cat "$L/02b-verifysource.log"; echo "verifysource rc=$vs"; [ "$vs" = 0 ] || exit 1
echo "[$(date -u +%T)] makepkg -s -f (srcdir reused)"
asuser bash -c 'cd opensidian && makepkg -s -f --noconfirm' > "$L/02b-makepkg.log" 2>&1; mk=$?
tail -25 "$L/02b-makepkg.log"; echo "makepkg rc=$mk"
sha256sum "$B"/*.pkg.tar.zst
asuser bash -c 'cd opensidian && pacman -Qip opensidian-0.9.8-1-x86_64.pkg.tar.zst' | tee "$L/02b-pkginfo.txt"
echo "[$(date -u +%T)] REBUILD-END rc=$mk"; [ "$mk" = 0 ] || exit $mk
bash "$(dirname "$0")/03-namcap.sh"
