#!/bin/bash
# extract the verified archlinux-bootstrap-2026.10.01 into $R and pin pacman to the ALA snapshot
set -euo pipefail; . "$(dirname "$0")/common.sh"
echo "[$(date -u +%T)] extract"; mkdir -p "$R"
[ -e "$R/usr/bin/pacman" ] || unshare -r tar -xzf "$W/bootstrap.tar.gz" -C "$R" --strip-components=1 --no-same-owner --numeric-owner
echo "Server = https://archive.archlinux.org/repos/$ALA/\$repo/os/\$arch" > "$R/etc/pacman.d/mirrorlist"
c=$R/etc/pacman.conf
sed -i -e 's/^DownloadUser/#DownloadUser/' -e 's/^CheckSpace/#CheckSpace/' "$c"
grep -q '^DisableSandbox' "$c" || sed -i '/^\[options\]/a DisableSandbox' "$c"
grep -nE '^(SigLevel|LocalFileSigLevel|DisableSandbox|#DownloadUser|#CheckSpace)' "$c"
cat "$R/etc/pacman.d/mirrorlist"
grep -q '^builder:' "$R/etc/passwd" || { echo 'builder:x:1000:1000:builder:/home/builder:/bin/bash' >> "$R/etc/passwd"; echo 'builder:x:1000:' >> "$R/etc/group"; }
mkdir -p "$R/home/builder"
echo "[$(date -u +%T)] keyring"
asroot pacman-key --init
asroot pacman-key --populate archlinux
echo "[$(date -u +%T)] sync+upgrade to ALA $ALA"
asroot pacman -Syyuu --noconfirm --disable-download-timeout
echo "[$(date -u +%T)] install toolchain"
asroot pacman -S --noconfirm --needed --disable-download-timeout base-devel namcap git desktop-file-utils || asroot pacman -S --noconfirm --needed --disable-download-timeout base-devel namcap git desktop-file-utils
asroot pacman -Q | tee "$W/root-pkgs-base.txt" | wc -l
asroot pacman -Q pacman rust cargo gcc namcap 2>&1 || true
echo BOOTSTRAP-OK
