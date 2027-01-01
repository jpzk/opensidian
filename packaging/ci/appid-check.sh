#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
# appid-check.sh — ONE app id everywhere (goal app-id, operator 2026-12-10:
# com.madewithtea.opensidian). Static, offline, bash + grep only. Exit 0 = all
# consistent. Also runs desktop-file-validate / appstreamcli validate --no-net
# when they are installed (reported SKIP otherwise, never a silent pass).
#   APP_ID (appid.rs) == tauri identifier == flatpak app-id == metainfo <id>
#   == desktop file name == Icon= == StartupWMClass= == launchable == AppImage
#   APPID; developer id com.madewithtea; the old id only in the migration
#   table + the metainfo <replaces>/<provides> rename entries.
set -uo pipefail
cd "$(dirname "$0")/../.."
ID=com.madewithtea.opensidian; OLD=dev.koto.opensidian
D=packaging/flatpak/$ID.desktop; M=packaging/flatpak/$ID.metainfo.xml; Y=packaging/flatpak/$ID.yml
fail=0; ok(){ echo "OK   $*"; }; bad(){ echo "FAIL $*"; fail=1; }
chk(){ if grep -q -- "$2" "$3" 2>/dev/null; then ok "$1"; else bad "$1 ($3 lacks: $2)"; fi; }
for f in "$D" "$M" "$Y"; do [ -f "$f" ] && ok "exists $f" || bad "missing $f"; done
chk "appid.rs APP_ID"        "pub const APP_ID: &str = \"$ID\";" src-tauri/src/appid.rs
chk "tauri identifier"       "\"identifier\": \"$ID\"" src-tauri/tauri.conf.json
chk "flatpak app-id"         "^app-id: $ID\$" "$Y"
chk "metainfo id"            "<id>$ID</id>" "$M"
chk "metainfo developer"     '<developer id="com.madewithtea">' "$M"
chk "metainfo launchable"    "<launchable type=\"desktop-id\">$ID.desktop</launchable>" "$M"
chk "metainfo replaces old"  "<id>$OLD</id>" "$M"
chk "desktop Name"           '^Name=Opensidian$' "$D"
chk "desktop Icon"           "^Icon=$ID\$" "$D"
chk "desktop StartupWMClass" "^StartupWMClass=$ID\$" "$D"
chk "AppImage APPID"         "^APPID=$ID\$" packaging/ci/build-appimage.sh
chk "AppImage metainfo"      'usr/share/metainfo/$APPID.metainfo.xml' packaging/ci/build-appimage.sh
chk "deb APPID"              "^APPID=$ID\$" packaging/ci/deb-build.sh
chk "rpm appid"              "%global appid $ID" packaging/rpm/opensidian.spec
chk "migrate OLD_ID"         "pub const OLD_ID: &str = \"$OLD\";" src-tauri/src/migrate.rs
# the old id anywhere else in tracked files = an unfinished rename
if git rev-parse --git-dir >/dev/null 2>&1; then
  left=$(git grep -n 'dev\.koto' -- . ':!src-tauri/src/migrate.rs' ':!docs/app-id-migration.md' ':!packaging/ci/appid-check.sh' \
         | grep -v -e "^$M:.*<id>$OLD" -e "^$M:.*$OLD (<= 0.9.8)" -e '^packaging/arch/opensidian/TESTED.md:.*0.9.8-1 record' \
         -e '^src-tauri/gen/android/' -e '^src-tauri/tauri\.android\.conf\.json:' || true)   # android keeps its own app id (tauri.android.conf.json)
  [ -z "$left" ] && ok "no stray dev.koto" || bad "stray dev.koto:"$'\n'"$left"
fi
if command -v desktop-file-validate >/dev/null; then
  desktop-file-validate "$D" && ok "desktop-file-validate" || bad "desktop-file-validate"
else echo "SKIP desktop-file-validate (not installed)"; fi
if command -v appstreamcli >/dev/null; then
  appstreamcli validate --no-net --explain "$M" && ok "appstreamcli validate --no-net" || bad "appstreamcli validate"
else echo "SKIP appstreamcli (not installed)"; fi
[ $fail = 0 ] && echo "APPID-CHECK OK ($ID)" || echo "APPID-CHECK FAIL"
exit $fail
