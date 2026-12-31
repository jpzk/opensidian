#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
# ARCH STAGE — runs ON THE BOX. Wraps an already-built release binary into
# dist/opensidian-<ver>-x86_64.pkg.tar.zst (a pacman package, for Arch Linux / Omarchy).
# x86_64 only, and native: the package arch is the host arch, like the rpm stage. Never compiles
# opensidian.
#   arch-build.sh <opensidian-tree> <ver> <slim-AppImage|-> [outdir]
# Packages <tree>/src-tauri/target/release/opensidian — the file build-appimage.sh copied into
# the AppImages — and FAILS unless the sha256 of usr/bin/opensidian extracted from the package
# (bsdtar) equals the sha256 of usr/bin/opensidian inside <slim-AppImage>: one compile, one sha.
# `-` instead of a slim AppImage means: no reference (the .pkg.tar.zst is built for inspection,
# e.g. from the devfast binary in linux.yml); the sha256 equality gate is release-only.
#
# WRAP, DON'T REBUILD: the package is the tar layout libalpm expects — files + .PKGINFO
# (packaging/arch/PKGINFO.in) + .MTREE — written by hand instead of by makepkg, because the
# binary is already built (a PKGBUILD would rebuild it from the tag; the AUR package
# `opensidian` is exactly that and is the source-build path). No strip, no debuginfo split:
# the installed binary stays byte-identical (same rule as packaging/rpm/opensidian.spec).
#
# Container: archlinux:base-20261011.0.609700 (2026-10-12, > 6 weeks old), pinned by manifest
# digest of the multi-arch index. ONE arch only: the official image publishes an amd64 manifest,
# so there is no Arch environment in which an aarch64 package could be built AND checked
# (namcap, pacman -Qip) — Arch Linux ARM builds from the tag with the AUR PKGBUILD instead.
# DELTA, stated openly: the Arch repos are ROLLING, so the tools (libarchive/zstd/namcap) and
# the runtime packages namcap needs to map sonames to package names are synced at build time,
# not pinned to versions like the Fedora rpm set (packaging/ci/fedora-pkgset.lock.tsv). The
# package content stays the prebuilt binary + committed metadata; only the inspection tooling
# floats. packages >= 6 weeks old is therefore a statement about the .PKGINFO `depend` list,
# which comes from packaging/arch/PKGINFO.in and is reviewed, not from the build host.
#
# Reproducible metadata: every timestamp is the packaged commit's (SOURCE_DATE_EPOCH), the
# gzip inside .MTREE is written with -n, and the file list is sorted (LC_ALL=C) before tar.
# .BUILDINFO is deliberately absent: there was no build to describe (the binary came from the
# AppImage stage); provenance is the release attestation + SBOM, not a builddir path.
set -euo pipefail
T=$(readlink -f "${1:?tree}"); V=${2:?ver}; REF=${3:?slim AppImage or -}; OUTD=$(readlink -f "${4:-$T/dist}")
say(){ echo "[$(date +%H:%M:%S)] [arch] $*"; }
die(){ say "FAIL: $*"; exit 1; }
if [ "$REF" != - ]; then REF=$(readlink -f "$REF"); fi
DIGEST=sha256:3c64b538588416593f69a1aebd2f2ec0f2541b29159f32556fa7def2167147a0
IMG=docker.io/library/archlinux@$DIGEST   # base-20261011.0.609700
PKGREL=1
ARCH=$(uname -m)
case "$ARCH" in x86_64) ;;
  *) die "unsupported arch $ARCH: the pacman package is x86_64 only (no official arm64 Arch image; Arch Linux ARM builds from the tag with the AUR PKGBUILD)";;
esac
APPID=com.madewithtea.opensidian
BIN=$T/src-tauri/target/release/opensidian; PA=$T/packaging/arch
ICON=$T/packaging/linux/opensidian.svg; ICD=$T/packaging/linux/icons
DESK=$T/packaging/flatpak/$APPID.desktop; META=$T/packaging/flatpak/$APPID.metainfo.xml
for f in "$BIN" "$PA/PKGINFO.in" "$ICON" $ICD/{48,64,128,256,512}.png "$DESK" "$META" "$T/LICENSE"; do
  [ -s "$f" ] || die "missing $f"; done
[ "$REF" = - ] || [ -s "$REF" ] || die "missing $REF"
command -v podman >/dev/null || die "no podman"
# builddate = the packaged commit's date: the same SHA gives the same .PKGINFO and .MTREE, so
# two runs of this stage over one commit produce one identical sha256
EPOCH=$(git -C "$T" log -1 --format=%ct 2>/dev/null || date +%s)
say "tree $T  ver $V  arch $ARCH  pkgrel $PKGREL  epoch $EPOCH  out $OUTD"
say "image $IMG  (archlinux:base-20261011, rolling tooling — see the header)"
W=$(mktemp -d ${TMPDIR:-/tmp}/arch-XXXXXX); trap 'rm -rf "$W"' EXIT
umask 022
R=$W/root; mkdir -p $W/out
install -Dm755 "$BIN" $R/usr/bin/opensidian
install -Dm644 "$DESK" $R/usr/share/applications/$APPID.desktop
install -Dm644 "$META" $R/usr/share/metainfo/$APPID.metainfo.xml
for s in 48 64 128 256 512; do install -Dm644 $ICD/$s.png $R/usr/share/icons/hicolor/${s}x${s}/apps/$APPID.png; done
install -Dm644 "$ICON" $R/usr/share/icons/hicolor/scalable/apps/$APPID.svg
install -Dm644 "$T/LICENSE" $R/usr/share/licenses/opensidian/LICENSE
# .PKGINFO: pkgver carries the pkgrel (pacman's "<ver>-<rel>"), size is the installed bytes
SZ=$(du -sb --apparent-size "$R" | cut -f1)
sed -e "s/@VERSION@/$V-$PKGREL/g" -e "s/@BUILDDATE@/$EPOCH/" -e "s/@SIZE@/$SZ/" -e "s/@ARCH@/$ARCH/" \
  "$PA/PKGINFO.in" > $R/.PKGINFO
# every entry carries one timestamp (SOURCE_DATE_EPOCH), never the copy time
find $R -print0 | xargs -0 touch -h -d "@$EPOCH"
say "binary sha256 $(sha256sum "$BIN" | cut -d' ' -f1)  (src-tauri/target/release/opensidian)"
say "logo svg sha256 $(sha256sum "$ICON" | cut -d' ' -f1)  (packaging/linux/opensidian.svg)"
say "installed size $SZ bytes, builddate $EPOCH, pkgver $V-$PKGREL"
podman run --rm --network=host -e ARCH="$ARCH" -e EPOCH="$EPOCH" -v $W:/w "$IMG" bash -euo pipefail -c '
  say(){ echo "[$(date +%H:%M:%S)] [arch/base] $*"; }
  say "$(cat /etc/os-release | sed -n "s/^PRETTY_NAME=\"\(.*\)\"/\1/p") $(uname -m)"
  # ONE transaction: full system upgrade (the image is a pinned 2026-10-11 snapshot, the repos
  # are rolling — a bare -Sy would install new libs against an old glibc) + the tools + the
  # runtime packages namcap maps the binary'"'"'s DT_NEEDED against
  pacman -Syu --noconfirm --needed --quiet libarchive zstd namcap \
    webkit2gtk-4.1 gtk3 libsoup3 cairo gdk-pixbuf2 glib2 dbus hicolor-icon-theme gst-plugins-good \
    > /w/out/pacman.log 2>&1 || { tail -20 /w/out/pacman.log; exit 1; }
  say "tools: $(pacman -Q libarchive zstd namcap | tr "\n" " ")"
  cd /w/root
  find usr -mindepth 1 | LC_ALL=C sort > /w/out/filelist.txt
  # .MTREE: the checksum/size/mode set `pacman -Qkk` verifies against (what makepkg writes)
  # (-T BEFORE any operand: bsdtar stops option parsing at the first non-option argument)
  bsdtar -c -f - --format=mtree --no-recursion \
    --options="!all,use-set,type,uid,gid,mode,time,size,md5,sha256,link" -T /w/out/filelist.txt .PKGINFO \
    | gzip -9n > .MTREE
  touch -d "@$EPOCH" .MTREE   # .MTREE is written now: its own mtime must be the commit time too
  # package = the files, then the metadata, as makepkg orders them. ustar, not the restricted-pax
  # default: pax writes a ctime= extended header per entry, which changes on every run (the inode
  # change time cannot be set), so one commit produced a different sha256 every time.
  P=opensidian-'"$V"'-'"$ARCH"'.pkg.tar.zst
  bsdtar -c -f - --format=ustar --no-recursion --uid 0 --gid 0 --uname root --gname root \
    -T /w/out/filelist.txt .PKGINFO .MTREE | zstd -19 -T1 -q -c > /w/out/$P
  cd /w/out
  say "package $(stat -c %s $P) bytes"
  pacman -Qip $P > info.txt; pacman -Qlp $P > files.txt
  say "namcap:"; namcap $P > namcap.log 2>&1 || true; sed "s/^/    /" namcap.log
  mkdir x && bsdtar -xf $P -C x .PKGINFO .MTREE usr
  sha256sum x/usr/bin/opensidian | sed "s| x/| /|" > bin.sha256
  (cd x && sha256sum usr/share/icons/hicolor/*/apps/'"$APPID"'.png usr/share/icons/hicolor/scalable/apps/'"$APPID"'.svg) > icons.sha256
  rm -rf x
'
P=$OUTD/opensidian-$V-$ARCH.pkg.tar.zst; mkdir -p "$OUTD"; cp $W/out/opensidian-$V-$ARCH.pkg.tar.zst "$P"
L=$OUTD/arch-$V-$ARCH; rm -rf "$L"; mkdir -p "$L"; cp $W/out/*.log $W/out/*.txt $W/out/*.sha256 "$L"/
say "package $P  $(stat -c %s "$P") bytes  sha256 $(sha256sum "$P" | cut -d' ' -f1)"
say "files:"; sed 's/^/    /' $L/files.txt
say "depends:"; sed -n 's/^Depends On *: *//p' $L/info.txt | tr -s ' ' '\n' | sed '/^$/d; s/^/    /'
say "icons (installed paths):"; sed 's/^/    /' $L/icons.sha256
# ONE COMPILE, ONE SHA: the package's binary vs the slim AppImage's, extracted from the files
# themselves. Same gate as rpm-build.sh / deb-build.sh (linux.yml passes `-`: no reference).
if [ "$REF" != - ]; then
  E=$W/slim; mkdir -p $E; (cd $E && "$REF" --appimage-extract usr/bin/opensidian >/dev/null)
  PS=$(cut -d' ' -f1 $L/bin.sha256); AS=$(sha256sum $E/squashfs-root/usr/bin/opensidian | cut -d' ' -f1)
  say "sha256 /usr/bin/opensidian from package (bsdtar): ${PS}"
  say "sha256 usr/bin/opensidian in ${REF##*/}: ${AS}"
  [ "$PS" = "$AS" ] || die "package binary != slim AppImage binary"
  say "binary identical: .pkg.tar.zst == slim AppImage"
else
  say "sha256 /usr/bin/opensidian from package (bsdtar): $(cut -d' ' -f1 $L/bin.sha256)  (no reference: release-only gate skipped)"
fi
# metadata gates: what a user's pacman reads before it installs anything
grep -q "^Name *: opensidian\$" $L/info.txt || die "pkgname is not opensidian"
grep -q "^Version *: $V-$PKGREL\$" $L/info.txt || die "pkgver is not $V-$PKGREL"
grep -q "^Architecture *: $ARCH\$" $L/info.txt || die "arch is not $ARCH"
grep -q "^Licenses *: GPL-3.0-or-later\$" $L/info.txt || die "license is not GPL-3.0-or-later"
grep -q '^Depends On *:.*\bwebkit2gtk-4\.1\b' $L/info.txt || die "Depends On lacks webkit2gtk-4.1"
grep -q '^Depends On *:.*\bgst-plugins-good\b' $L/info.txt || die "Depends On lacks gst-plugins-good (webm/opus playback)"
for f in /usr/bin/opensidian /usr/share/applications/$APPID.desktop /usr/share/metainfo/$APPID.metainfo.xml \
         /usr/share/licenses/opensidian/LICENSE \
         /usr/share/icons/hicolor/{48x48,64x64,128x128,256x256,512x512}/apps/$APPID.png \
         /usr/share/icons/hicolor/scalable/apps/$APPID.svg; do
  awk '{print $2}' $L/files.txt | grep -qx "$f" || die "package lacks $f"
done
# namcap must report no error-level finding (E:). W: (warnings) are printed, not gated — the
# Arch Rust packaging guideline's own noise (e.g. "no .BUILDINFO") is not a packaging defect.
NE=$(grep -c '^[A-Za-z0-9._+-]*[[:space:]]*E: ' $L/namcap.log || true)
grep -v '^[A-Za-z0-9._+-]*[[:space:]]*E: ' $L/namcap.log | sed 's/^/    namcap: /' || true
say "namcap: $NE error lines"
[ "$NE" = 0 ] || die "namcap reports $NE error-level findings ($L/namcap.log)"
say "ARCH STAGE OK $(sha256sum "$P" | cut -d' ' -f1)  ${P##*/}"
