#!/bin/bash
# build the package as the non-root builder in the pinned root
set -uo pipefail; . "$(dirname "$0")/common.sh"
L=$W/logs; mkdir -p "$L"
echo "[$(date -u +%T)] deps (makepkg -s cannot sudo in a single-uid ns -> preinstall as ns-root)"
asroot pacman -S --noconfirm --needed --asdeps --disable-download-timeout rust webkit2gtk-4.1 gtk3 || exit 1
asroot pacman -Q rust webkit2gtk-4.1 gtk3 | tee "$L/02-deps-versions.txt"
asroot rustc -vV | tee -a "$L/02-deps-versions.txt"
B=$R/home/builder/opensidian; rm -rf "$B"; mkdir -p "$B"; cp "$W/pkg/PKGBUILD" "$B/"
echo "[$(date -u +%T)] verifysource"
asuser bash -c 'cd opensidian && makepkg --verifysource' 2>&1 | tee "$L/02-verifysource.log"; vs=${PIPESTATUS[0]}
echo "verifysource rc=$vs"; [ "$vs" = 0 ] || exit 1
echo "[$(date -u +%T)] makepkg -s"
asuser bash -c 'cd opensidian && makepkg -s --noconfirm' > "$L/02-makepkg.log" 2>&1; mk=$?
tail -25 "$L/02-makepkg.log"; echo "makepkg rc=$mk"
asuser bash -c 'cd opensidian && makepkg --printsrcinfo' > "$L/02-SRCINFO" 2>"$L/02-printsrcinfo.err"
ls -la "$B"; sha256sum "$B"/*.pkg.tar.zst 2>/dev/null
echo "[$(date -u +%T)] BUILD-END rc=$mk"; exit $mk
