#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# build.sh — build ui/vendor/excalidraw/{excalidraw.js,excalidraw.css,fonts/} from the committed,
# pinned recipe (same shape as ui/vendor/codemirror/build/build.sh). Never runs install scripts.
# Split so the build machine needs only node+npm (no jq); every registry/integrity check runs on
# the verifying machine with curl + jq + sha512sum + basenc:
#
#   sh build.sh lock            [node] npm install --package-lock-only --before=$CUTOFF -> package-lock.json
#   sh build.sh check           [jq]   every lock entry: published <= CUTOFF, lock integrity ==
#                                      registry dist.integrity, @excalidraw/excalidraw == pinned sha512
#   TGZ=<dir> sh build.sh fetch [jq]   download every lock tarball to <dir>, verify sha512 against the
#                                      lock locally, write <dir>/SHA256SUMS
#   TGZ=<dir> OUT=<dir> sh build.sh build
#                               [node] npm cache add <dir>/*.tgz, npm ci --offline (integrity from the
#                                      lock), the two documented patches, esbuild -> OUT/excalidraw.js,
#                                      excalidraw.css, fonts/, meta.json, SHA256SUMS
#   OUT=<dir> sh build.sh bundled [jq] OUT/bundled.txt = name@version of every package in the bundle
#                                      (metafile inputs mapped through package-lock.json)
# ESBUILD_WRAP=<cmd prefix> runs esbuild under it (e.g. `unshare -rn`, no network).
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
CUTOFF=2026-10-31T23:59:59Z # 6 weeks before 2026-12-12 (goal excal-core)
EXC_INTEGRITY=sha512-6i5Gt7IDTOH//qa0Z315Ly5iVRhjWpu2whrlQFqkuwrkKUWgRsMk0P5qdE7bpyDpai7jeLeWYkyj1eVAfni1lw==
REG=${NPM_REGISTRY:-https://registry.npmjs.org}
LOCK=$HERE/package-lock.json
mode=${1:-build}
w=$(mktemp -d); trap 'rm -rf "$w"' EXIT
npmenv() { export HOME="$w/.home" npm_config_cache="$w/.npm" npm_config_registry="$REG/" \
  npm_config_ignore_scripts=true npm_config_audit=false npm_config_fund=false npm_config_update_notifier=false; }
sri() { printf 'sha512-%s' "$(sha512sum "$1" | cut -d' ' -f1 | tr a-f A-F | basenc --base16 -d | base64 -w0)"; }
entries() { jq -r '.packages | to_entries[] | select(.key!="") | "\(.key) \(.key|sub(".*node_modules/";"")) \(.value.version) \(.value.integrity // "NONE") \(.value.resolved // "NONE")"' "$LOCK"; }
case $mode in
lock)
  cp "$HERE/package.json" "$w/"
  ( cd "$w" && npmenv && npm install --package-lock-only --before="$CUTOFF" )
  cp "$w/package-lock.json" "$LOCK"; echo "EXC-LOCK $(sha256sum "$LOCK" | cut -d' ' -f1)"
  ;;
check)
  bad=0; n=0
  i=$(jq -r '.packages["node_modules/@excalidraw/excalidraw"].integrity' "$LOCK")
  [ "$i" = "$EXC_INTEGRITY" ] && echo "ok   @excalidraw/excalidraw lock integrity = pinned sha512" || { echo "BAD  @excalidraw/excalidraw $i"; bad=1; }
  entries > "$w/pk"
  while read -r k p v integ res; do n=$((n+1))
    [ "$integ" != NONE ] || { echo "NOINT $k"; bad=1; continue; }
    curl -4 -fsS --retry 3 -m 60 "$REG/$p" > "$w/m.json"
    t=$(jq -r --arg v "$v" '.time[$v] // "MISSING"' "$w/m.json"); ri=$(jq -r --arg v "$v" '.versions[$v].dist.integrity // "MISSING"' "$w/m.json")
    if [ "$t" = MISSING ] || [ "$t" \> "$CUTOFF" ]; then echo "LATE $p $v $t"; bad=1
    elif [ "$ri" != "$integ" ]; then echo "INTEG $p $v lock=$integ registry=$ri"; bad=1
    else echo "ok   $p $v $t"; fi
  done < "$w/pk"
  [ $bad = 0 ] && echo "EXC-CHECK PASS ($n entries, all <= $CUTOFF, integrity = registry)" || { echo "EXC-CHECK FAIL"; exit 1; }
  ;;
fetch)
  t=${TGZ:?TGZ=<dir>}; mkdir -p "$t"; bad=0; : > "$t/SHA256SUMS"
  entries > "$w/pk"
  while read -r k p v integ res; do
    f=$(echo "$p" | tr / _)-$v.tgz
    [ -s "$t/$f" ] || curl -4 -fsS --retry 3 -m 600 -o "$t/$f" "$res"
    if [ "$(sri "$t/$f")" = "$integ" ]; then (cd "$t" && sha256sum "$f" >> SHA256SUMS); else echo "SHA512-MISMATCH $f"; bad=1; fi
  done < "$w/pk"
  [ $bad = 0 ] && echo "EXC-FETCH PASS $(wc -l <"$t/SHA256SUMS") tarballs sha512-verified" || { echo "EXC-FETCH FAIL"; exit 1; }
  ;;
build)
  t=${TGZ:?TGZ=<dir>}; out=${OUT:?OUT=<dir>}; mkdir -p "$out"
  cp "$HERE/package.json" "$LOCK" "$HERE/entry.js" "$HERE/stub-mermaid.js" "$HERE/banner.txt" "$w/"
  ( cd "$t" && sha256sum -c --quiet SHA256SUMS ) || { echo "EXC-TGZ-SHA256 FAIL"; exit 1; }
  cd "$w"; npmenv
  for f in "$t"/*.tgz; do npm cache add "$f" >/dev/null; done
  npm ci --offline
  d=node_modules/@excalidraw/excalidraw/dist/prod
  grep -q '"version": "0.18.1"' node_modules/@excalidraw/excalidraw/package.json || { echo "EXC-VERSION-MISMATCH"; exit 1; }
  # Patch 1: upstream appends https://esm.sh/@excalidraw/excalidraw@<v>/dist/prod/ as a font
  # fallback after EXCALIDRAW_ASSET_PATH. Point it at a local, non-existent path on the page's own
  # origin so a missing font can never leave the app origin. It must be an ABSOLUTE url: upstream
  # calls new URL(font, fallback) for every font face, and a relative base throws TypeError
  # ("cannot be parsed as a URL"), so Fonts.registered never initialises and every text path that
  # reads font metrics (getLineHeight in startTextEditing) throws: the text tool created nothing.
  # Inside upstream's template literal, so the base is resolved against document.baseURI at load.
  # Exactly one hit before, zero after, exactly one fallback after.
  n=$(cat $d/*.js $d/data/*.js $d/locales/*.js | grep -o 'https://esm\.sh/' | wc -l)
  [ "$n" = 1 ] || { echo "EXC-PATCH expected 1 esm.sh hit, got $n"; exit 1; }
  f=$(grep -l 'https://esm\.sh/' $d/*.js)
  echo "EXC-PATCH $f before $(sha256sum "$f" | cut -d' ' -f1)"
  if grep -q '`https://esm\.sh/' "$f"; then
    echo "EXC-PATCH form: template literal"
    sed -i 's#`https://esm\.sh/#`${new URL("opensidian-no-remote-fallback/",document.baseURI).href}#' "$f"
  elif grep -q '"https://esm\.sh/' "$f"; then
    echo "EXC-PATCH form: string literal"
    sed -i 's#"https://esm\.sh/#new URL("opensidian-no-remote-fallback/",document.baseURI).href+"#' "$f"
  else echo "EXC-PATCH esm.sh in an unknown form"; grep -o '.\{60\}https://esm\.sh/.\{60\}' "$f"; exit 1; fi
  echo "EXC-PATCH $f after  $(sha256sum "$f" | cut -d' ' -f1)"
  [ "$(cat $d/*.js $d/data/*.js $d/locales/*.js | grep -c 'esm\.sh')" = 0 ] || { echo "EXC-PATCH esm.sh left"; exit 1; }
  [ "$(grep -o 'new URL("opensidian-no-remote-fallback/",document.baseURI).href' "$f" | wc -l)" = 1 ] || { echo "EXC-PATCH fallback missing"; exit 1; }
  # Patch 2 (structural network-off): upstream bakes its hosted-service build env into dist/prod as one
  # object literal (share-link backend json.excalidraw.com, library browse/publish, Excalidraw+ links,
  # AI backend, collab websocket, and the excalidraw-room-persistence Firebase web config incl. its
  # public apiKey). Blank every backend value so the shipped bundle names no collab/AI/share/Firebase
  # endpoint and carries no API key; library browsing (network toggle ON) is opened by our plugin with
  # its own URL through the existing openExternal IPC. Each key: exactly one definition before, blank after.
  P2F=$(ls $d/*.js $d/data/*.js $d/locales/*.js)
  for k in VITE_APP_BACKEND_V2_GET_URL VITE_APP_BACKEND_V2_POST_URL VITE_APP_LIBRARY_URL VITE_APP_LIBRARY_BACKEND \
           VITE_APP_PLUS_LP VITE_APP_PLUS_APP VITE_APP_AI_BACKEND VITE_APP_WS_SERVER_URL VITE_APP_FIREBASE_CONFIG; do
    re="$k: ?(\"(\\\\.|[^\"\\\\])*\"|'(\\\\.|[^'\\\\])*'|\`[^\`]*\`)"
    n=$(cat $P2F | grep -oE "$re" | wc -l)
    [ "$n" = 1 ] || { echo "EXC-PATCH2 $k expected 1 definition, got $n"; exit 1; }
    v='""'; [ $k = VITE_APP_FIREBASE_CONFIG ] && v="'{}'"   # read as JSON where used: keep it parseable
    for f in $(grep -lE "$re" $P2F); do sed -i -E "s#$re#$k:$v#" "$f"; echo "EXC-PATCH2 $k -> $v in ${f##*/}"; done
  done
  for h in AIza firebase excalidraw-room-persistence cloudfunctions oss-collab oss-ai json.excalidraw.com; do
    [ "$(cat $P2F | grep -c "$h")" = 0 ] || { echo "EXC-PATCH2 $h left in dist/prod"; exit 1; }
  done
  ${ESBUILD_WRAP:-} ./node_modules/.bin/esbuild --version
  ${ESBUILD_WRAP:-} ./node_modules/.bin/esbuild entry.js --bundle --format=iife --platform=browser \
    --target=es2022 --minify --charset=utf8 --legal-comments=none --conditions=production \
    --define:process.env.NODE_ENV='"production"' \
    --alias:@excalidraw/mermaid-to-excalidraw=./stub-mermaid.js \
    --banner:js="$(cat banner.txt)" --metafile=meta.json --log-level=warning --outfile=excalidraw.build.js
  cp excalidraw.build.js "$out/excalidraw.js"; cp $d/index.css "$out/excalidraw.css"
  rm -rf "$out/fonts"; cp -r $d/fonts "$out/fonts"; cp meta.json "$out/"
  ( cd "$out" && find excalidraw.js excalidraw.css fonts -type f | sort | xargs sha256sum > SHA256SUMS )
  echo "EXC-SHA256 $(sha256sum "$out/excalidraw.js" | cut -d' ' -f1) $(wc -c <"$out/excalidraw.js") bytes"
  echo "EXC-HOSTS (literal URLs left in the bundle, for the security review):"
  grep -o 'https\?://[A-Za-z0-9.-]*' "$out/excalidraw.js" | sort | uniq -c | sort -rn
  echo "EXC-PROCESS-REFS $(grep -o 'process\.[a-z]*' "$out/excalidraw.js" | sort | uniq -c | tr '\n' ' ')"
  for h in AIza firebase excalidraw-room-persistence cloudfunctions oss-collab oss-ai json.excalidraw.com; do
    c=$(grep -ao "$h" "$out/excalidraw.js" | wc -l); echo "EXC-NOHOST $h=$c"; [ "$c" = 0 ] || { echo "EXC-PATCH2 $h in bundle"; exit 1; }
  done
  fb=$(grep -oE "opensidian-no-remote-fallback/.,document.baseURI" "$out/excalidraw.js" | wc -l); echo "EXC-FALLBACK-ABS $fb"; [ "$fb" = 1 ] || { echo "EXC-PATCH fallback not absolute in bundle"; exit 1; }
  if [ -n "${CMP:-}" ]; then
    c=$(sha256sum "$CMP" | cut -d' ' -f1); h=$(sha256sum "$out/excalidraw.js" | cut -d' ' -f1)
    [ "$h" = "$c" ] && echo "EXC-REBUILD IDENTICAL" || { echo "EXC-REBUILD DIFFERS $c"; exit 1; }
  fi
  ;;
bundled)
  out=${OUT:?OUT=<dir>}
  jq -r '.inputs | keys[] | select(test("node_modules/"))' "$out/meta.json" | sed -E 's#^(.*node_modules/(@[^/]+/)?[^/]+)/.*#\1#' | sort -u \
    | while read -r k; do echo "$(echo "$k" | sed 's#.*node_modules/##')@$(jq -r --arg k "$k" '.packages[$k].version' "$LOCK")"; done | sort -u > "$out/bundled.txt"
  echo "EXC-BUNDLED $(wc -l <"$out/bundled.txt") packages"; cat "$out/bundled.txt"
  ;;
*) echo "usage: sh build.sh lock|check|fetch|build|bundled"; exit 2;;
esac
