#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# appimage-excl-check.sh (#298) on fixtures: the REAL recipe passes on a clean AppDir/SBOM, and the
# gate turns red when an excluded library reappears in an AppDir (file or symlink, any depth), in a
# bundle SBOM's opensidian:bundled-libs, or when a guarded soname is dropped from EXCL.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
chk=$here/appimage-excl-check.sh
recipe=$(cd "$here/../.." && pwd)/packaging/ci/build-appimage.sh
t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
fails=0
ok()  { echo "ok   $*"; }
bad() { echo "FAIL $*"; fails=1; }
expect() { # <want rc> <name> <args...>
  local want=$1 name=$2; shift 2; local rc=0
  "$chk" "$@" >"$t/out" 2>&1 || rc=$?
  if [ "$rc" = "$want" ]; then ok "$name (rc=$rc)"; else bad "$name: rc=$rc want $want"; sed 's/^/     /' "$t/out"; fi; }

# ---- clean fixture = what the slimmed portable AppDir bundles ----
A=$t/AppDir; mkdir -p "$A/usr/lib/webkit2gtk-4.1/injected-bundle"
for l in libwebkit2gtk-4.1.so.0 libjavascriptcoregtk-4.1.so.0 libsoup-3.0.so.0 libgio-2.0.so.0 \
         libglib-2.0.so.0 libsystemd.so.0 libxml2.so.16 libharfbuzz.so.0 libbrotlidec.so.1 \
         libwayland-server.so.0 libdbus-1.so.3; do : >"$A/usr/lib/$l"; done
: >"$A/usr/lib/webkit2gtk-4.1/injected-bundle/libwebkit2gtkinjectedbundle.so"
sbom() { # <out> <comma-separated bundled libs...>
  local o=$1; shift
  jq -n --args '{bomFormat: "CycloneDX", components: [ $ARGS.positional[] | {name: ., properties: [{name: "opensidian:bundled-libs", value: .}]} ]}' "$@" >"$o"; }
sbom "$t/clean.json" "libwebkit2gtk-4.1.so.0" "libsoup-3.0.so.0" "libgio-2.0.so.0,libglib-2.0.so.0" "libsystemd.so.0,libudev.so.1"

expect 0 "real recipe: guard list all in EXCL" --recipe "$recipe"
expect 0 "clean AppDir" --appdir "$A"
expect 0 "clean SBOM" --sbom "$t/clean.json"
expect 0 "clean AppDir + SBOM together" --appdir "$A" --sbom "$t/clean.json"
grep -q "guarded sonames excluded" "$t/out" && ok "OK line printed" || bad "no OK line"

# ---- every #298 exclusion reappearing in the AppDir is caught ----
for l in libgssapi_krb5.so.2 libkrb5.so.3 libk5crypto.so.3 libkrb5support.so.0 libsqlite3.so.0 \
         libmount.so.1 libblkid.so.1 libcom_err.so.2 libkeyutils.so.1 libX11.so.6 libc.so.6 \
         libwayland-client.so.0 libwayland-cursor.so.0 libwayland-egl.so.1; do
  cp -a "$A" "$t/bad"; : >"$t/bad/usr/lib/$l"
  expect 1 "AppDir with $l" --appdir "$t/bad"
  grep -q "excluded library bundled: usr/lib/$l" "$t/out" || bad "$l not named in the output"
  rm -rf "$t/bad"
done
# versioned real file + symlink, in a subdir
cp -a "$A" "$t/bad"; mkdir -p "$t/bad/usr/lib/extra"; : >"$t/bad/usr/lib/extra/libsqlite3.so.0.8.6"
ln -s libsqlite3.so.0.8.6 "$t/bad/usr/lib/extra/libsqlite3.so.0"
expect 1 "AppDir with versioned file + symlink in a subdir" --appdir "$t/bad"
[ "$(grep -c 'excluded library bundled' "$t/out")" = 2 ] && ok "both file and symlink reported" || bad "file+symlink not both reported"
rm -rf "$t/bad"

# ---- SBOM listing an excluded lib is caught (also mid-list) ----
sbom "$t/bad.json" "libwebkit2gtk-4.1.so.0" "libsoup-3.0.so.0" "libgssapi_krb5.so.2,libkrb5.so.3"
expect 1 "SBOM listing krb5" --sbom "$t/bad.json"
sbom "$t/bad2.json" "libgio-2.0.so.0,libmount.so.1,libglib-2.0.so.0"
expect 1 "SBOM listing libmount mid-list" --sbom "$t/bad2.json"
grep -q "libmount.so.1" "$t/out" || bad "libmount not named"
expect 1 "clean AppDir but dirty SBOM" --appdir "$A" --sbom "$t/bad.json"


# ---- VEX premises: files the not_affected entries say are absent must stay absent ----
for p in usr/bin/xmlcatalog usr/lib/systemd/systemd-journald \
         usr/lib/systemd/system-generators/systemd-gpt-auto-generator usr/lib/libgstrtp-1.0.so.0; do
  cp -a "$A" "$t/bad"; mkdir -p "$t/bad/$(dirname "$p")"; : >"$t/bad/$p"
  expect 1 "AppDir with VEX-premise file $p" --appdir "$t/bad"
  grep -q "VEX not_affected premise broken, file is bundled: $p" "$t/out" || bad "$p not named in the output"
  rm -rf "$t/bad"
done
cp -a "$A" "$t/bad"; ln -s nowhere "$t/bad/usr/lib/libgstrtp-1.0.so"
expect 1 "AppDir with libgstrtp dangling symlink" --appdir "$t/bad"; rm -rf "$t/bad"
cp -a "$A" "$t/ok"; : >"$t/ok/usr/lib/libgstrtsp-1.0.so.0"; : >"$t/ok/usr/lib/libxmlcatalog-not.so.1"
expect 0 "near-miss names are not VEX premises" --appdir "$t/ok"; rm -rf "$t/ok"
sbom "$t/bad3.json" "libgstbase-1.0.so.0,libgstrtp-1.0.so.0,libgstvideo-1.0.so.0"
expect 1 "SBOM listing libgstrtp" --sbom "$t/bad3.json"
grep -q "VEX not_affected premise broken, listed as bundled: libgstrtp-1.0.so.0" "$t/out" || bad "libgstrtp not named"

# ---- dropping a guarded entry from EXCL is caught ----
for drop in 'libsqlite3|' 'libgssapi_krb5|' 'libmount|' 'libkeyutils|'; do
  sed "s/$drop//" "$recipe" >"$t/recipe.sh"
  grep "^ *EXCL=" "$recipe" | grep -qF "$drop" || { bad "fixture: '$drop' not in the real EXCL"; continue; }
  expect 1 "EXCL without ${drop%|}" --recipe "$t/recipe.sh"
done

# ---- REQUIRED (v0.9.7 blocker): libwayland-server + libdbus-1 must be bundled, never EXCL'd ----
for l in libwayland-server.so.0 libdbus-1.so.3; do
  cp -a "$A" "$t/bad"; rm -f "$t/bad/usr/lib/$l"
  expect 1 "AppDir without required $l" --appdir "$t/bad"
  grep -q "required library not bundled: $l" "$t/out" || bad "$l not named in the output"
  rm -rf "$t/bad"
done
sed 's/|libsqlite3|/|libsqlite3|libdbus-1|/' "$recipe" >"$t/recipe.sh"
expect 1 "EXCL with libdbus-1 again" --recipe "$t/recipe.sh"
grep -q "FAIL required: libdbus-1.so.3" "$t/out" || bad "libdbus-1 re-exclusion not named"
sed 's/|libwayland-(client|cursor|egl)|/|libwayland-|/' "$recipe" >"$t/recipe.sh"
grep -q '|libwayland-|' "$t/recipe.sh" || bad "fixture: wayland EXCL entry not found in the real recipe"
expect 1 "EXCL with the whole libwayland- class again" --recipe "$t/recipe.sh"
grep -q "FAIL required: libwayland-server.so.0" "$t/out" || bad "libwayland-server re-exclusion not named"
sed 's/|libwayland-(client|cursor|egl)|/|libwayland-(cursor|egl)|/' "$recipe" >"$t/recipe.sh"
expect 1 "EXCL without libwayland-client" --recipe "$t/recipe.sh"

# ---- fail closed (rc=2) on unusable input ----
printf '#!/bin/sh\necho no excl here\n' >"$t/noexcl.sh"
expect 2 "recipe without EXCL" --recipe "$t/noexcl.sh"
mkdir -p "$t/empty"
expect 2 "AppDir without any .so" --appdir "$t/empty"
expect 2 "missing AppDir" --appdir "$t/nope"
echo '{"components": [{"name": "x"}]}' >"$t/nolibs.json"
expect 2 "SBOM without bundled-libs" --sbom "$t/nolibs.json"
echo 'not json' >"$t/garbage.json"
expect 2 "SBOM not JSON" --sbom "$t/garbage.json"
expect 2 "unknown flag" --frobnicate

[ "$fails" = 0 ] && echo "appimage-excl-check.test: all ok"
exit "$fails"
