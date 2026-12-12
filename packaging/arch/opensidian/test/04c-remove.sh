#!/bin/bash
# item 6c: pacman -R in the pinned root, then prove no owned file is left behind
set -uo pipefail; . "$(dirname "$0")/common.sh"
L=$W/logs
asroot pacman -R --noconfirm opensidian; echo "pacman -R rc=$?"
asroot pacman -Q opensidian 2>&1; echo "pacman -Q rc=$? (1 = not installed)"
left=0; while read -r f; do case "$f" in */) continue;; esac; [ -e "$R$f" ] && { echo "LEFT: $f"; left=$((left+1)); }; done < "$L/04-files.txt"
echo "leftover owned files: $left"
asroot sh -c 'ls /usr/bin/opensidian /usr/share/applications/com.madewithtea.opensidian.desktop 2>&1; find /usr/share/icons/hicolor /usr/lib /usr/share -iname "*opensidian*" | wc -l'
echo "[$(date -u +%T)] REMOVE-END"
