#!/bin/bash
# namcap on PKGBUILD + built package in the pinned root; printsrcinfo of the box PKGBUILD
set -uo pipefail; . "$(dirname "$0")/common.sh"
L=$W/logs; B=$R/home/builder/opensidian; P=opensidian-0.9.8-1-x86_64.pkg.tar.zst
echo "[$(date -u +%T)] install namcap (ALA $ALA)"
asroot pacman -S --noconfirm --needed --disable-download-timeout namcap desktop-file-utils 2>&1 | tail -5
asroot pacman -Q namcap desktop-file-utils | tee "$L/03-tool-versions.txt"
cp "$W/pkg/PKGBUILD" "$B/PKGBUILD"
asuser bash -c 'cd opensidian && namcap PKGBUILD' > "$L/03-namcap-PKGBUILD.log" 2>&1; echo "namcap PKGBUILD rc=$?"
asuser bash -c "cd opensidian && namcap -i $P" > "$L/03-namcap-pkg.log" 2>&1; echo "namcap pkg rc=$?"
asuser bash -c 'cd opensidian && makepkg --printsrcinfo' > "$L/03-SRCINFO" 2>"$L/03-printsrcinfo.err"; echo "printsrcinfo rc=$?"
for f in 03-namcap-PKGBUILD.log 03-namcap-pkg.log; do echo "== $f"; cat "$L/$f"; echo "E-lines: $(grep -c ' E: ' "$L/$f")"; done
echo "[$(date -u +%T)] NAMCAP-END"
