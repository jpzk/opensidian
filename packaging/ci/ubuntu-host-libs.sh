#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# ubuntu-host-libs.sh install|check <AppImage>|restore   (release.yml job smoke, ubuntu-26.04 rows only)
# The portable AppImage leaves the GL/X/font class (libEGL/libGLX/libgbm/libdrm, wayland client/
# cursor/egl, X11/xcb, fontconfig/freetype/expat) + zlib, gpg-error, gssapi-krb5, libmount, sqlite3
# to the host BY POLICY (never bundled). The stock GitHub ubuntu-26.04 runner is headless (no
# libEGL), so before the PORTABLE launch the runner is made a desktop-like host:
#   install  every pin in $HOST_LIBS ("name=version" per line, recorded in release.yml) that is NOT
#            installed on the runner image is installed at exactly that version. Packages the image
#            already has are never touched (no upgrade, no downgrade, never `apt upgrade`). Before
#            installing, apt's simulation must show exactly the missing pins (no extra package, no
#            upgrade, no removal), else FAIL. Writes dist/host-libs-installed.txt.
#   check    extracts the AppImage and runs ldd on every bundled ELF (LD_LIBRARY_PATH = usr/lib, as
#            AppRun does): any "not found" = FAIL with the missing sonames, BEFORE the launch.
#   restore  purges exactly what `install` added and asserts the dpkg state equals the pre-install
#            snapshot, so the .deb install check that follows still runs on the STOCK runner.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd); cd "$ROOT"; mkdir -p dist
BEFORE=dist/host-dpkg-before.tsv ADDED=dist/host-libs-installed.txt DA=$(dpkg --print-architecture)
say() { echo "[$(date -u +%H:%M:%S)] host-libs: $*"; }
die() { say "FAIL: $*"; exit 1; }
state() { dpkg-query -W -f='${db:Status-Abbrev}\t${Package}:${Architecture}\t${Version}\n' | awk -F'\t' '$1 ~ /^ii/ {print $2"\t"$3}' | sort; }
case "${1:-}" in
install)
  [ -n "${HOST_LIBS:-}" ] || die "HOST_LIBS (name=version pins) is empty"
  state > "$BEFORE"; MISS=() WANT=()
  while read -r pin _; do
    case "$pin" in ''|'#'*) continue;; esac
    case "$pin" in *=*) ;; *) die "unpinned entry '$pin' (need name=version)";; esac
    n=${pin%%=*} v=${pin#*=}
    have=$(dpkg-query -W -f='${db:Status-Abbrev}|${Version}' "$n:$DA" 2>/dev/null || true)
    if [[ $have == ii* ]]; then say "image has $n ${have#*|} (pin $v) - untouched"
    else say "missing $n -> install $n=$v"; MISS+=("$n=$v"); WANT+=("$n $v"); fi
  done <<< "$HOST_LIBS"
  : > "$ADDED"
  [ ${#MISS[@]} -gt 0 ] || { say "nothing to install"; exit 0; }
  sudo apt-get update -q
  # fetch exactly name=version (apt verifies each .deb against the signed index), then let apt
  # install those files: the simulation must be exactly these debs (nothing pulled from a repo)
  rm -rf dist/host-debs; mkdir -p dist/host-debs
  (cd dist/host-debs && for p in "${MISS[@]}"; do apt-get download -q "$p" || exit 1; done) || die "cannot fetch the pins"
  sim=$(apt-get install -s --no-install-recommends ./dist/host-debs/*.deb) || { echo "$sim"; die "apt rejects the pinned transaction"; }
  echo "$sim" | grep -E '^(Inst|Remv|Conf) ' || true
  ! echo "$sim" | grep -qE '^Remv ' || die "the pins would REMOVE packages (above)"
  got=$(echo "$sim" | awk '$1=="Inst"{ if ($3 ~ /^\[/) {print "UPGRADE/DOWNGRADE "$2" "$3; next} v=$3; sub(/^\(/,"",v); print $2" "v}' | sort)
  exp=$(printf '%s\n' "${WANT[@]}" | sort)
  [ "$got" = "$exp" ] || { echo "expected:"; echo "$exp"; echo "apt would do:"; echo "$got"
    die "the transaction is not exactly the missing pins: pin the extra package(s) in release.yml HOST_LIBS"; }
  sudo apt-get install -y --no-install-recommends ./dist/host-debs/*.deb
  for w in "${WANT[@]}"; do n=${w% *} v=${w#* }
    [ "$(dpkg-query -W -f='${Version}' "$n:$DA")" = "$v" ] || die "$n not at $v after install"; echo "$n" >> "$ADDED"; done
  say "installed $(wc -l < "$ADDED") pinned package(s): $(tr '\n' ' ' < "$ADDED")" ;;
check)
  P=$(readlink -f "${2:?AppImage}"); T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
  (cd "$T" && "$P" --appimage-extract >/dev/null) || die "cannot extract $P"
  R=$T/squashfs-root; n=0; bad=$T/notfound
  while IFS= read -r -d '' f; do
    [ "$(head -c4 "$f" | od -An -tx1 | tr -d ' ')" = 7f454c46 ] || continue; n=$((n+1))
    LD_LIBRARY_PATH=$R/usr/lib ldd "$f" 2>&1 | awk -v f="${f#$R/}" '/not found/ {print f": "$1}' >> "$bad" || true
  done < <(find "$R/usr" -type f -print0)
  say "ldd of usr/bin/opensidian (host-resolved sonames, i.e. not from the AppImage):"
  LD_LIBRARY_PATH=$R/usr/lib ldd "$R/usr/bin/opensidian" | grep -v "$R/" | sed 's/ (0x[0-9a-f]*)//' | sort
  [ ! -s "$bad" ] || { sort -u "$bad"; die "$(awk '{print $2}' "$bad" | sort -u | tr '\n' ' ')not found on this host (ldd of $n bundled ELFs)"; }
  say "ldd OK: $n bundled ELFs, no 'not found'" ;;
restore)
  [ -f "$BEFORE" ] || die "no pre-install snapshot ($BEFORE)"
  if [ -s "$ADDED" ]; then sudo apt-get purge -y $(sed "s/\$/:$DA/" "$ADDED"); fi
  diff <(cat "$BEFORE") <(state) || die "dpkg state differs from the stock runner snapshot after restore"
  say "runner back to its stock package set ($(wc -l < "$BEFORE") packages)" ;;
*) die "usage: $0 install|check <AppImage>|restore" ;;
esac
