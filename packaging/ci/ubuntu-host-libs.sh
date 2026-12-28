#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# ubuntu-host-libs.sh install|check <AppImage>|restore   (release.yml job smoke: the ubuntu-26.04 rows +
# the ubuntu-24.04 / debian-12 info rows; debian-12 runs it as root in the debian:12 target container)
# The portable AppImage leaves the GL/X/font class (libEGL/libGLX/libgbm/libdrm, wayland client/
# cursor/egl, X11/xcb, fontconfig/freetype/expat) + zlib, gpg-error, gssapi-krb5, libmount, sqlite3
# to the host BY POLICY (never bundled). The stock GitHub ubuntu-26.04 runner is headless (no
# libEGL), so before the PORTABLE launch the runner is made a desktop-like host:
#   install  every pin in $HOST_LIBS ("name=version" per line, recorded in release.yml) that is NOT
#            installed on the runner image is installed at exactly that version. A pin may carry ONE
#            image condition, "name=version if:dep=depver": it applies only when the image has dep
#            installed at exactly depver (the runner images move mesa under us; the mesa pins follow
#            the image's own mesa build). Every package named by a conditional pin must end up with
#            exactly one applying pin, else FAIL (no fallback, no unpinned install). Packages the image
#            already has are never touched (no upgrade, no downgrade, never `apt upgrade`). Before
#            installing, apt's simulation must show exactly the missing pins (no extra package, no
#            upgrade, no removal), else FAIL. apt reads ONLY the distro's snapshot archive at $HOST_SNAP
#            (one or more timestamps, release.yml) for this: snapshot.ubuntu.com for resolute and noble
#            (noble arm64 = ubuntu-ports), snapshot.debian.org for bookworm (plain http: the debian:12
#            image has no CA bundle; apt still checks every index against the Debian archive keyring,
#            no trusted=yes). Writes dist/host-libs-installed.txt. As root (the debian-12 container)
#            apt runs without sudo.
#            #725: the ubuntu-24.04 / debian-12 rows cannot pass (glibc 2.39 / 2.36 < the 2.43 floor).
#            They get the host libraries so that the launch fails for the real reason (the glibc floor,
#            see launch-smoke.sh), not on the first missing soname (rc 127).
#   check    extracts the AppImage and runs ldd on every bundled ELF (LD_LIBRARY_PATH = usr/lib, as
#            AppRun does): any "not found" = FAIL with the missing sonames, BEFORE the launch.
#   restore  purges exactly what `install` added and asserts the dpkg state equals the pre-install
#            snapshot, so the .deb install check that follows still runs on the STOCK runner.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd); cd "$ROOT"; mkdir -p dist
BEFORE=dist/host-dpkg-before.tsv ADDED=dist/host-libs-installed.txt DA=$(dpkg --print-architecture)
SUDO=sudo; [ "$(id -u)" != 0 ] || SUDO=
say() { echo "[$(date -u +%H:%M:%S)] host-libs: $*"; }
die() { say "FAIL: $*"; exit 1; }
# qa NAME -> NAME:<arch> as dpkg knows it: the native arch, or "all" for Architecture: all packages
# (fonts-dejavu-core, libdrm-common, ... on the noble/bookworm pin sets); "NAME:amd64" misses those.
qa() { if dpkg-query -W "$1:$DA" >/dev/null 2>&1; then echo "$1:$DA"; elif dpkg-query -W "$1:all" >/dev/null 2>&1; then echo "$1:all"; else echo "$1:$DA"; fi; }
state() { dpkg-query -W -f='${db:Status-Abbrev}\t${Package}:${Architecture}\t${Version}\n' | awk -F'\t' '$1 ~ /^ii/ {print $2"\t"$3}' | sort; }
case "${1:-}" in
install)
  [ -n "${HOST_LIBS:-}" ] || [ -z "${HOST_LIBS_FILE:-}" ] || HOST_LIBS=$(cat "$HOST_LIBS_FILE") || die "cannot read $HOST_LIBS_FILE"
  [ -n "${HOST_LIBS:-}" ] || die "HOST_LIBS (name=version pins) is empty"
  state > "$BEFORE"; MISS=() WANT=(); declare -A PINNED=() CONDNAME=()
  while read -r pin cond _; do
    case "$pin" in ''|'#'*) continue;; esac
    case "$pin" in ?*=?*) ;; *) die "unpinned entry '$pin' (need name=version)";; esac
    n=${pin%%=*} v=${pin#*=}
    if [[ $cond == if:* ]]; then
      c=${cond#if:}; [[ $c == ?*=?* ]] || die "bad image condition '$cond' on $pin (need if:name=version)"
      cn=${c%%=*} cv=${c#*=}; CONDNAME[$n]=$cn
      ch=absent
      if hc=$(dpkg-query -W -f='${db:Status-Abbrev}|${Version}' "$(qa "$cn")" 2>/dev/null) && [[ $hc == ii* ]]; then ch=${hc#*|}; fi
      [ "$ch" = "$cv" ] || { say "skip $n=$v (applies if $cn=$cv; image has $cn $ch)"; continue; }
    fi
    [ -z "${PINNED[$n]:-}" ] || die "two applying pins for $n (${PINNED[$n]} and $v): one exact version per package"
    PINNED[$n]=$v
    have=$(dpkg-query -W -f='${db:Status-Abbrev}|${Version}' "$(qa "$n")" 2>/dev/null || true)
    if [[ $have == ii* ]]; then say "image has $n ${have#*|} (pin $v) - untouched"
    else say "missing $n -> install $n=$v"; MISS+=("$n=$v"); WANT+=("$n $v"); fi
  done <<< "$HOST_LIBS"
  for n in "${!CONDNAME[@]}"; do [ -n "${PINNED[$n]:-}" ] || die "no HOST_LIBS pin of $n applies to this image (its ${CONDNAME[$n]} matches none of the if: conditions): add the pin set for this image's ${CONDNAME[$n]} version"; done
  : > "$ADDED"
  [ ${#MISS[@]} -gt 0 ] || { say "nothing to install"; exit 0; }
  # apt reads ONLY the snapshot archive at $HOST_SNAP for this step (private sources + lists dir; the
  # runner's own sources/lists are not read or changed). The Ubuntu archive keeps only the newest
  # -updates version, so an exact pin vanishes from it at the next SRU; the snapshot keeps it forever.
  # Signed by the distro archive keyring (no trusted=yes); arm64 is in the primary archive for resolute.
  # HOST_SNAP may list several timestamps (one stanza each): two -updates mesa builds never coexist in
  # one snapshot, and the conditional pins above may need either (exact name=version picks the file).
  read -r -a SNAPS <<< "${HOST_SNAP:-}"; [ ${#SNAPS[@]} -gt 0 ] || die "HOST_SNAP is empty"
  for s in "${SNAPS[@]}"; do [[ $s =~ ^[0-9]{8}T[0-9]{6}Z$ ]] || die "HOST_SNAP '$s' is not a snapshot timestamp (YYYYMMDDTHHMMSSZ)"; done
  # one archive per supported codename (#725 adds noble + bookworm for the info rows); anything else FAILs
  CN=$(. /etc/os-release; echo "$VERSION_CODENAME")
  case "$CN/$DA" in
    resolute/*)    KR=/usr/share/keyrings/ubuntu-archive-keyring.gpg
                   ST=("https://snapshot.ubuntu.com/ubuntu/%s/|resolute resolute-updates|main universe") ;;
    noble/amd64)   KR=/usr/share/keyrings/ubuntu-archive-keyring.gpg
                   ST=("https://snapshot.ubuntu.com/ubuntu/%s/|noble noble-updates noble-security|main universe") ;;
    noble/arm64)   KR=/usr/share/keyrings/ubuntu-archive-keyring.gpg
                   ST=("https://snapshot.ubuntu.com/ubuntu-ports/%s/|noble noble-updates noble-security|main universe") ;;
    bookworm/*)    KR=/usr/share/keyrings/debian-archive-keyring.gpg
                   ST=("http://snapshot.debian.org/archive/debian/%s/|bookworm bookworm-updates|main"
                       "http://snapshot.debian.org/archive/debian-security/%s/|bookworm-security|main") ;;
    *) die "no host-libs archive for $CN/$DA (supported: resolute, noble, bookworm)" ;;
  esac
  [ -s "$KR" ] || die "no $KR"
  AD=/var/lib/opensidian-host-apt
  $SUDO rm -rf "$AD"; $SUDO mkdir -p "$AD/sources.list.d" "$AD/lists/partial"; $SUDO chmod -R a+rX "$AD"
  for s in "${SNAPS[@]}"; do for st in "${ST[@]}"; do IFS='|' read -r u su co <<< "$st"
    printf "Types: deb\nURIs: $u\nSuites: %s\nComponents: %s\nArchitectures: %s\nSigned-By: %s\nCheck-Valid-Until: no\n\n" "$s" "$su" "$co" "$DA" "$KR"
  done; done | $SUDO tee "$AD/sources.list.d/snapshot.sources"
  # Upgrade-By-Source-Package=false: the x86_64 image ships the amd64v3 builds of libglvnd/mesa
  # (Architecture-Variant: amd64v3, same version strings), this source lists only the baseline amd64
  # builds, and apt 3.2 ranks "same version, other variant" as a different version. By default apt's
  # solver then moves every installed binary of the source of a pin (libglvnd0, libgl1, libglx0,
  # libglx-mesa0, libgl1-mesa-dri) onto the baseline build = "DOWNGRADED". With it off apt installs
  # exactly the pinned debs; the image's packages stay untouched (their deps are met by version).
  # No effect where there is no variant (aarch64). The exact-transaction check below still applies.
  APTO=(-o "Dir::Etc::SourceList=/dev/null" -o "Dir::Etc::SourceParts=$AD/sources.list.d" -o "Dir::State::Lists=$AD/lists"
        -o "APT::Get::Upgrade-By-Source-Package=false" -o "Acquire::Retries=5")  # snapshot.debian.org drops connections
  L=$(mktemp)
  $SUDO apt-get "${APTO[@]}" -q update > "$L" 2>&1 || { cat "$L"; die "apt update against snapshot $HOST_SNAP"; }
  cat "$L"
  ! grep -E "^(Err:|W:|E:|Error:|Warning:)" "$L" || die "apt update against snapshot $HOST_SNAP was not clean"
  # fetch exactly name=version (apt verifies each .deb against the signed index), then let apt
  # install those files: the simulation must be exactly these debs (nothing pulled from a repo)
  rm -rf dist/host-debs; mkdir -p dist/host-debs
  (cd dist/host-debs && for p in "${MISS[@]}"; do
    # snapshot.debian.org closes connections mid-file ("Remote end closed connection"), which
    # Acquire::Retries does not cover: retry the same exact name=version up to 4 times
    for t in 1 2 3 4; do apt-get "${APTO[@]}" download -q "$p" && break; [ $t -lt 4 ] || exit 1; sleep $((t*10)); done
  done) || die "cannot fetch the pins from snapshot $HOST_SNAP"
  sim=$(apt-get "${APTO[@]}" install -s --no-install-recommends ./dist/host-debs/*.deb) || { echo "$sim"; die "apt rejects the pinned transaction"; }
  echo "$sim" | grep -E '^(Inst|Remv|Conf) ' || true
  ! echo "$sim" | grep -qE '^Remv ' || die "the pins would REMOVE packages (above)"
  got=$(echo "$sim" | awk '$1=="Inst"{ if ($3 ~ /^\[/) {print "UPGRADE/DOWNGRADE "$2" "$3; next} v=$3; sub(/^\(/,"",v); print $2" "v}' | sort)
  exp=$(printf '%s\n' "${WANT[@]}" | sort)
  [ "$got" = "$exp" ] || { echo "$sim"; echo "expected:";echo "$exp"; echo "apt would do:"; echo "$got"
    die "the transaction is not exactly the missing pins: pin the extra package(s) in release.yml HOST_LIBS"; }
  $SUDO apt-get "${APTO[@]}" install -y --no-install-recommends ./dist/host-debs/*.deb
  for w in "${WANT[@]}"; do n=${w% *} v=${w#* }
    q=$(qa "$n"); [ "$(dpkg-query -W -f='${Version}' "$q")" = "$v" ] || die "$n not at $v after install"; echo "$q" >> "$ADDED"; done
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
  if [ -s "$ADDED" ]; then $SUDO apt-get purge -y $(cat "$ADDED"); fi  # name:arch as installed (arch-all included)
  diff <(cat "$BEFORE") <(state) || die "dpkg state differs from the stock runner snapshot after restore"
  say "runner back to its stock package set ($(wc -l < "$BEFORE") packages)" ;;
*) die "usage: $0 install|check <AppImage>|restore" ;;
esac
