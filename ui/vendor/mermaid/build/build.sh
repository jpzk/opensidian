#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# build.sh — rebuild ui/vendor/mermaid/mermaid.min.js from the committed, pinned recipe (same shape as
# ui/vendor/excalidraw/build/build.sh). Upstream mermaid 12.3.0 is taken from its npm tarball
# (dist/mermaid.core.mjs + its chunks). Two differences from upstream's own dist/mermaid.min.js:
# es-toolkit 1.53.1 instead of 1.45.1 (GHSA-mc5p-3gj7-h877), and js-yaml-seq-key.patch, the js-yaml 4.3.3
# fix for the js-yaml 4.3.2 compiled into the dist (GHSA-2xrw-5p2q-h55j). Never runs install
# scripts. The build machine needs only node+npm+git (no jq); every registry/integrity check runs on the
# verifying machine with curl + jq + sha512sum + basenc:
#
#   sh build.sh lock            [node] npm install --package-lock-only --before=$CUTOFF -> package-lock.json
#   sh build.sh check           [jq]   every lock entry: published <= CUTOFF, lock integrity ==
#                                      registry dist.integrity, mermaid == pinned sha512, es-toolkit == 1.53.1 only
#   TGZ=<dir> sh build.sh fetch [jq]   download every lock tarball to <dir>, verify sha512 against the
#                                      lock locally, write <dir>/SHA256SUMS
#   TGZ=<dir> OUT=<dir> sh build.sh build
#                               [node] npm cache add <dir>/*.tgz, npm ci --offline (integrity from the
#                                      lock), js-yaml-seq-key.patch, esbuild -> OUT/mermaid.min.js, meta.json, SHA256SUMS
#   OUT=<dir> sh build.sh bundled [jq] OUT/bundled.txt = name@version of every package in the bundle
#                                      (metafile inputs mapped through package-lock.json)
# ESBUILD_WRAP=<cmd prefix> runs esbuild under it (e.g. `unshare -rn`, no network).
# CMP=<file> (build): assert the rebuilt mermaid.min.js is byte-identical to <file>.
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
CUTOFF=2026-11-03T23:59:59Z # end of the mermaid 12.3.0 publish day (13:18:31Z); >= 6 weeks before 2026-12-28 (goal estk)
MER_INTEGRITY=sha512-4113TdXeLAsMruJ79OpFL5O8+LTFXhQqZ260rF3tgUmiNAtRm4Uume04I+65PRN6yZ69J4f8rVYWW8zRk65UYw==
ESTK=1.53.1
YAML_FIX="binary keys are not supported" # only js-yaml >= 4.3.3 / the patch has this text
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
  cp "$w/package-lock.json" "$LOCK"; echo "MER-LOCK $(sha256sum "$LOCK" | cut -d' ' -f1)"
  ;;
check)
  bad=0; n=0
  i=$(jq -r '.packages["node_modules/mermaid"].integrity' "$LOCK")
  [ "$i" = "$MER_INTEGRITY" ] && echo "ok   mermaid lock integrity = pinned sha512" || { echo "BAD  mermaid $i"; bad=1; }
  e=$(jq -r '[.packages | to_entries[] | select(.key|test("(^|/)node_modules/es-toolkit$")) | .value.version] | unique | join(" ")' "$LOCK")
  [ "$e" = "$ESTK" ] && echo "ok   es-toolkit resolves to $ESTK only" || { echo "BAD  es-toolkit versions in lock: '$e' (want $ESTK only)"; bad=1; }
  entries > "$w/pk"
  while read -r k p v integ res; do n=$((n+1))
    [ "$integ" != NONE ] || { echo "NOINT $k"; bad=1; continue; }
    curl -4 -fsS --retry 3 -m 60 "$REG/$p" > "$w/m.json"
    t=$(jq -r --arg v "$v" '.time[$v] // "MISSING"' "$w/m.json"); ri=$(jq -r --arg v "$v" '.versions[$v].dist.integrity // "MISSING"' "$w/m.json")
    if [ "$t" = MISSING ] || [ "$t" \> "$CUTOFF" ]; then echo "LATE $p $v $t"; bad=1
    elif [ "$ri" != "$integ" ]; then echo "INTEG $p $v lock=$integ registry=$ri"; bad=1
    else echo "ok   $p $v $t"; fi
  done < "$w/pk"
  [ $bad = 0 ] && echo "MER-CHECK PASS ($n entries, all <= $CUTOFF, integrity = registry)" || { echo "MER-CHECK FAIL"; exit 1; }
  ;;
fetch)
  t=${TGZ:?TGZ=<dir>}; mkdir -p "$t"; bad=0; : > "$t/SHA256SUMS"
  entries > "$w/pk"
  while read -r k p v integ res; do
    f=$(echo "$p" | tr / _)-$v.tgz
    [ -s "$t/$f" ] || curl -4 -fsS --retry 3 -m 600 -o "$t/$f" "$res"
    if [ "$(sri "$t/$f")" = "$integ" ]; then (cd "$t" && sha256sum "$f" >> SHA256SUMS); else echo "SHA512-MISMATCH $f"; bad=1; fi
  done < "$w/pk"
  sort -u -o "$t/SHA256SUMS" "$t/SHA256SUMS"
  [ $bad = 0 ] && echo "MER-FETCH PASS $(wc -l <"$t/SHA256SUMS") tarballs sha512-verified" || { echo "MER-FETCH FAIL"; exit 1; }
  ;;
build)
  t=${TGZ:?TGZ=<dir>}; out=${OUT:?OUT=<dir>}; mkdir -p "$out"
  cp "$HERE/package.json" "$LOCK" "$HERE/entry.js" "$HERE/banner.txt" "$HERE/js-yaml-seq-key.patch" "$w/"
  ( cd "$t" && sha256sum -c --quiet SHA256SUMS ) || { echo "MER-TGZ-SHA256 FAIL"; exit 1; }
  cd "$w"; npmenv
  for f in "$t"/*.tgz; do npm cache add "$f" >/dev/null; done
  npm ci --offline
  grep -q '"version": "12.3.0"' node_modules/mermaid/package.json || { echo "MER-VERSION-MISMATCH"; exit 1; }
  ev=$(find node_modules -path '*node_modules/es-toolkit/package.json' -exec grep -h '"version":' {} + | tr -d ' ,"' | sort -u | tr '\n' ' ')
  [ "$ev" = "version:$ESTK " ] || { echo "MER-ESTK-MISMATCH installed: $ev"; exit 1; }
  echo "MER-ESTK installed es-toolkit $ESTK only"
  # exact context or nothing; the greps (code only: the dist also has source maps) catch a git apply that skipped the file
  ( cd node_modules/mermaid && GIT_CEILING_DIRECTORIES="$w" git apply -p1 "$w/js-yaml-seq-key.patch" )
  old=$(grep -rlF --include='*.mjs' 'Array.prototype.slice.call(keyNode)' node_modules/mermaid/dist/chunks/mermaid.core | wc -l)
  new=$(grep -rlF --include='*.mjs' "$YAML_FIX" node_modules/mermaid/dist/chunks/mermaid.core | wc -l)
  [ "$old $new" = "0 1" ] || { echo "MER-YAML-PATCH FAIL (old code in $old, fix in $new files)"; exit 1; }
  echo "MER-YAML-PATCH js-yaml-seq-key.patch applied"
  ${ESBUILD_WRAP:-} ./node_modules/.bin/esbuild --version
  ${ESBUILD_WRAP:-} ./node_modules/.bin/esbuild entry.js --bundle --format=iife --platform=browser \
    --target=es2022 --minify --charset=utf8 --legal-comments=none \
    --define:process.env.NODE_ENV='"production"' \
    --banner:js="$(cat banner.txt)" --metafile=meta.json --log-level=warning --outfile=mermaid.build.js
  cp mermaid.build.js "$out/mermaid.min.js"; cp meta.json "$out/"
  ( cd "$out" && sha256sum mermaid.min.js > SHA256SUMS )
  echo "MER-SHA256 $(sha256sum "$out/mermaid.min.js" | cut -d' ' -f1) $(wc -c <"$out/mermaid.min.js") bytes"
  ver=$(grep -oE '=\{version:"[0-9]+\.[0-9]+\.[0-9]+"' "$out/mermaid.min.js" | sort -u | tr '\n' ' ')
  echo "MER-EMBEDDED-VERSION $ver"; [ "$ver" = '={version:"12.3.0" ' ] || { echo "MER-EMBEDDED-VERSION not 12.3.0"; exit 1; }
  echo "MER-HOSTS (literal URLs left in the bundle, for the security review):"
  grep -ao 'https\?://[A-Za-z0-9.-]*' "$out/mermaid.min.js" | sort | uniq -c | sort -rn
  if [ -n "${CMP:-}" ]; then
    c=$(sha256sum "$CMP" | cut -d' ' -f1); h=$(sha256sum "$out/mermaid.min.js" | cut -d' ' -f1)
    [ "$h" = "$c" ] && echo "MER-REBUILD IDENTICAL" || { echo "MER-REBUILD DIFFERS $c"; exit 1; }
  fi
  ;;
bundled)
  out=${OUT:?OUT=<dir>}
  jq -r '.inputs | keys[] | select(test("node_modules/"))' "$out/meta.json" | sed -E 's#^(.*node_modules/(@[^/]+/)?[^/]+)/.*#\1#' | sort -u \
    | while read -r k; do echo "$(echo "$k" | sed 's#.*node_modules/##')@$(jq -r --arg k "$k" '.packages[$k].version' "$LOCK")"; done | sort -u > "$out/bundled.txt"
  echo "MER-BUNDLED $(wc -l <"$out/bundled.txt") packages"; cat "$out/bundled.txt"
  ;;
*) echo "usage: sh build.sh lock|check|fetch|build|bundled"; exit 2;;
esac
