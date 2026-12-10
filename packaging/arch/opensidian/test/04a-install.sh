#!/bin/bash
# item 6a: pacman -U the built package in the pinned clean root, then static checks
set -uo pipefail; . "$(dirname "$0")/common.sh"
L=$W/logs; P=opensidian-0.9.8-1-x86_64.pkg.tar.zst; IP=/home/builder/opensidian/$P
echo "[$(date -u +%T)] pkg sha256: $(sha256sum "$R$IP" | cut -c1-64)"
asroot pacman -U --noconfirm "$IP"; echo "pacman -U rc=$?"
asroot pacman -Qi opensidian | sed -n '1,4p;/^Depends/p;/^Installed Size/p'
asroot pacman -Qlq opensidian > "$L/04-files.txt"; echo "files owned: $(wc -l < "$L/04-files.txt")"
asroot test -x /usr/bin/opensidian && echo "OK /usr/bin/opensidian executable"
asroot sh -c 'ls -l /usr/bin/opensidian; for d in /usr/share/applications/*.desktop; do echo "desktop-file-validate $d"; desktop-file-validate "$d"; echo "dfv rc=$?"; done'
asroot sh -c 'ls -l /usr/share/icons/hicolor/*/apps/ | grep -i -B1 opensidian; find /usr/share/icons/hicolor -iname "*opensidian*"'
asroot pacman -Qkk opensidian 2>&1 | tail -2
echo "[$(date -u +%T)] INSTALL-END"
