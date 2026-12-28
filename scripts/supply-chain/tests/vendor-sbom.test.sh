#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# vendor-sbom.sh: on the repo it emits valid CycloneDX 1.6 (jq -e) built from vendor.lock.json,
# with mathjax, pdfjs-dist, prismjs, moment and every non-dev package of the committed
# CodeMirror package-lock.json; it emits NOTHING and exits non-zero when vendor-verify fails
# (flipped byte, VENDOR.md back, unlisted file). The mermaid.min.js bundle (rebuilt, estk) dependsOn its
# esbuild-bundled package-lock packages + the vendor-embedded.tsv rows; a changed licence list fails
# closed. Scratch copies only (mktemp). Needs network
# (vendor-verify.sh talks to the npm registry).
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd); root=$(cd "$here/../.." && pwd)
s=$here/vendor-sbom.sh; t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
fails=0
ok()  { echo "ok   $*"; }
bad() { echo "FAIL $*"; fails=1; }

pl=$root/ui/vendor/codemirror/build/package-lock.json
want=$(jq -c '[.packages | to_entries[] | select(.key != "" and (.value.dev // false) == false)
               | {n: (.key | sub("^.*node_modules/"; "")), v: .value.version}] | sort' "$pl")
if SOURCE_DATE_EPOCH=0 "$s" >"$t/bom.json" 2>"$t/err"; then
  if jq -e --argjson want "$want" '
       .bomFormat == "CycloneDX" and .specVersion == "1.6" and .version == 1
       and (.metadata.timestamp == "1970-01-01T00:00:00Z")
       and ([.components[].purl // empty] as $p
            | all("pkg:npm/mathjax@3.2.2", "pkg:npm/pdfjs-dist@6.4.299",
                  "pkg:npm/prismjs@1.30.0", "pkg:npm/moment@2.31.0"; . as $x | $p | index($x)))
       and ([.components[] | select(.properties // [] | map(.value) | index("ui/vendor/codemirror/build/package-lock.json"))
             | {n: .name, v: .version}] | sort) == $want
       and ([.components[] | select(.name | test("esbuild"))] | length) == 0
       and ([.components[] | (.hashes // [] | length > 0) or (.properties // [] | map(.name) | index("opensidian:hash-note") != null)] | all)
       and ([.components[]."bom-ref"] | length == (unique | length))
       and (.dependencies[] | select(.ref == "file:ui/vendor/codemirror/cm6.js") | .dependsOn | length) == ($want | length)
     ' "$t/bom.json" >/dev/null; then
    ok "repo: CycloneDX 1.6, $(jq '.components|length' "$t/bom.json") components ($(jq length <<<"$want") from codemirror package-lock)"
  else bad "repo: SBOM content check (jq -e)"; fi
else bad "repo run rc!=0: $(tail -3 "$t/err")"; fi


# G5: the CodeMirror bundle ships its LICENSE (codemirror/LICENSE, commit-pinned upstream source,
# sha256 in the lock) and the bundle component names it
if jq -e --arg sha "$(sha256sum "$root/ui/vendor/codemirror/LICENSE" | cut -d' ' -f1)" '
     .components[] | select(."bom-ref" == "file:ui/vendor/codemirror/cm6.js")
     | (.licenses == [{license: {id: "MIT"}}])
       and ([.properties[] | select(.name == "opensidian:file") | .value
             | select(test("^ui/vendor/codemirror/LICENSE sha256:" + $sha + " <- https://raw.githubusercontent.com/[^/]+/[^/]+/[0-9a-f]{40}/LICENSE$"))] | length) == 1
   ' "$t/bom.json" >/dev/null; then ok "G5: cm6.js component carries codemirror/LICENSE sha256 + pinned source"
else bad "G5: cm6.js component has no codemirror/LICENSE file property"; fi

applic=$(awk -F'"' '/^\[package\]/{p=1; next} /^\[/{p=0} p && /^license *=/{print $2; exit}' "$root/src-tauri/Cargo.toml")
jq -e --arg l "$applic" 'any(.metadata.component.properties[]; .name == "opensidian:aggregate") and .metadata.component.licenses == [{expression: $l}]
    and all(.components[]; (.licenses // []) | length > 0)' "$t/bom.json" >/dev/null \
  && ok "D: ui/vendor aggregate root licensed $applic (src-tauri/Cargo.toml), every component licensed" || bad "D: ui/vendor root not licensed $applic or a component without license"

# G4: mermaid.min.js is a bundle rebuilt from upstream mermaid 12.3.0 (estk, es-toolkit GHSA-mc5p-3gj7-h877):
# every package of build/bundled.txt (esbuild metafile) is a pkg:npm component from build/package-lock.json and
# every mermaid row of vendor-embedded.tsv (compiled into upstream's dist) an embedded component; the bundle
# component dependsOn exactly those; es-toolkit only at 1.53.1; licenses (id + expression) kept
mbt=$root/ui/vendor/mermaid/build/bundled.txt
mwant=$( { sed -E 's/^(@?[^@]+)@(.*)$/\1 \2/' "$mbt"; awk -F'\t' '!/^#/ && $1 == "mermaid" {print $4" "$5}' "$here/vendor-embedded.tsv"; } \
  | jq -Rn -c '[inputs | select(. != "") | split(" ") | "pkg:npm/\(.[0] | sub("^@"; "%40"))@\(.[1])"] | sort')
if [ -s "$t/bom.json" ] && jq -e --argjson w "$mwant" '
     (.dependencies[] | select(.ref == "file:ui/vendor/mermaid/mermaid.min.js") | .dependsOn | sort) == $w
     and ($w | length) == 79
     and ([.components[] | select(.name == "es-toolkit") | .version] | unique) == ["1.53.1"]
     and ([.components[] | select(.name == "vscode-languageserver")] | length) == 0
     and (.components[] | select(."bom-ref" == "file:ui/vendor/mermaid/mermaid.min.js") | .type == "file")
     and (.components[] | select(.purl == "pkg:npm/mermaid@12.3.0") | .hashes[0].alg == "SHA-512")
     and (.components[] | select(.name == "dompurify") | .licenses) == [{expression: "MPL-2.0 OR Apache-2.0"}]
     and (.components[] | select(.name == "elkjs") | .licenses) == [{expression: "EPL-2.0 OR GPL-3.0-or-later"}]
     and (.components[] | select(.name == "chevrotain") | .licenses == [{license: {id: "Apache-2.0"}}])
     and (.components[] | select(.name == "chevrotain-allstar") | .licenses == [{license: {id: "MIT"}}]
              and (.properties | any(.name == "opensidian:embedded_in" and (.value | startswith("ui/vendor/mermaid/mermaid.min.js")))))
     and (.components[] | select(.name == "khroma") | .licenses == [{license: {id: "MIT"}}])
     and ([.components[] | select(.name == "d3-array") | .version] | sort) == ["2.12.1", "3.2.4"]
     and ([.components[] | select(.purl == "pkg:npm/%40braintree/sanitize-url@7.1.2")] | length) == 1
     and ([.dependencies[].dependsOn[]] - [.components[]."bom-ref"] | length) == 0
     and ([.dependencies[].ref] | length) == ([.dependencies[].ref] | unique | length)
   ' "$t/bom.json" >/dev/null; then ok "mermaid bundle: 79 components (70 bundled + 9 embedded), dependsOn exact, es-toolkit 1.53.1 only, licenses (id + expression)"
else bad "mermaid bundle components (jq -e)"; fi

fresh() { rm -rf "$t/v"; cp -a "$root/ui/vendor" "$t/v"; }
neg() { # $1 = label; expects rc!=0 and empty stdout
  if VENDOR_DIR=$t/v "$s" >"$t/o" 2>"$t/e"; then bad "$1 accepted"
  elif [ -s "$t/o" ]; then bad "$1: rc!=0 but wrote stdout"
  else ok "$1 -> non-zero, no SBOM ($(tail -1 "$t/e" | sed "s|$t/v|<v>|"))"; fi
}
fresh; printf 'x' | dd of="$t/v/pdfjs/pdf.min.mjs" bs=1 seek=1000 conv=notrunc status=none; neg "flipped byte in pdfjs/pdf.min.mjs"
fresh; echo prose >"$t/v/pdfjs/VENDOR.md"; neg "pdfjs/VENDOR.md added back"
fresh; echo x >"$t/v/stray.js"; neg "unlisted ui/vendor/stray.js"
mb=$t/v/mermaid/LICENSES-bundled.txt
fresh; sed -i 's/^d3-array@3.2.4  (SPDX: ISC)$/d3-array 3.2.4 (ISC)/' "$mb"; neg "mermaid bundled: malformed package line"
fresh; sed -i 's|^source: https://registry.npmjs.org/cytoscape/-/cytoscape-3.34.0.tgz$|source: https://evil.example/cytoscape-3.34.0.tgz|' "$mb"; neg "mermaid bundled: non-registry source URL"
fresh; sed -i '1s/(mermaid 12.3.0,/(mermaid 11.17.2,/' "$mb"; neg "mermaid bundled: title names another mermaid version (LICENSES-bundled.txt asset sha256)"
fresh; printf '%s
' '=====================================================================' 'stray@1.0.0  (SPDX: MIT)' >>"$mb"; neg "mermaid bundled: truncated last block"
fresh; rm "$mb"; neg "mermaid bundled: LICENSES-bundled.txt missing"
fresh; printf 'x' | dd of="$t/v/mermaid/mermaid.min.js" bs=1 seek=100000 conv=notrunc status=none; neg "flipped byte in mermaid/mermaid.min.js (bundle sha256)"
fresh; jq '(.packages["node_modules/es-toolkit"]) |= (.version = "1.45.1" | .resolved = "https://registry.npmjs.org/es-toolkit/-/es-toolkit-1.45.1.tgz")' \
  "$t/v/mermaid/build/package-lock.json" >"$t/pl" && mv "$t/pl" "$t/v/mermaid/build/package-lock.json"; neg "mermaid build lock back on es-toolkit 1.45.1 (lock packages != package-lock)"

# #299 G2: npm packages compiled INTO mathjax/tex-chtml-full.js (no package-lock ships with it) come
# from the pinned table vendor-embedded.tsv: one pkg:npm component each (Apache-2.0 per registry,
# SHA-512 = registry integrity), the mathjax component dependsOn them; the node-only externals
# speech-rule-engine requires at runtime (commander, xmldom-sre, wicked-good-xpath) are NOT components
if [ -s "$t/bom.json" ] && jq -e '
     [.components[] | select(.properties // [] | any(.name == "opensidian:embedded_in" and (.value | startswith("ui/vendor/mathjax/tex-chtml-full.js"))))] as $e
     | ($e | map(.purl) | sort) == ["pkg:npm/mhchemparser@4.1.1", "pkg:npm/mj-context-menu@0.6.1", "pkg:npm/speech-rule-engine@4.0.6"]
     and ($e | all(.licenses == [{license: {id: "Apache-2.0"}}]
                   and (.hashes[0].alg == "SHA-512") and (.hashes[0].content | test("^[0-9a-f]{128}$"))
                   and (.externalReferences[0].url == "https://registry.npmjs.org/\(.name)/-/\(.name)-\(.version).tgz")
                   and (.properties | any(.name == "opensidian:embedded-marker"))
                   and (.properties | any(.name == "opensidian:evidence"))))
     and ((.dependencies[] | select(.ref == "pkg:npm/mathjax@3.2.2") | .dependsOn | sort) == ($e | map(."bom-ref") | sort))
     and ([.components[] | select(.name | IN("commander", "xmldom-sre", "wicked-good-xpath", "esm"))] | length) == 0
   ' "$t/bom.json" >/dev/null; then ok "G2: mathjax embeds speech-rule-engine 4.0.6, mj-context-menu 0.6.1, mhchemparser 4.1.1 (pkg:npm, Apache-2.0, sha512), mathjax dependsOn them"
else bad "G2: mathjax embedded components (jq -e)"; fi
negE() { # $1 label, $2 expected stderr pattern, $3 table file; rc!=0, empty stdout, the G2 reason
  if VENDOR_DIR=$t/v VENDOR_EMBEDDED=$3 "$s" >"$t/o" 2>"$t/e"; then bad "$1 accepted"
  elif [ -s "$t/o" ]; then bad "$1: rc!=0 but wrote stdout"
  elif ! grep -q -- "$2" "$t/e"; then bad "$1: failed for another reason: $(tail -1 "$t/e")"
  else ok "$1 -> non-zero, no SBOM ($(grep -- "$2" "$t/e" | head -1 | sed "s|$t|<t>|g"))"; fi
}
et=$here/vendor-embedded.tsv
fresh; negE "G2: embedded table missing" "embedded table" "$t/nope.tsv"
fresh; sed 's/^mathjax\t3\.2\.2\t/mathjax\t3.2.1\t/' "$et" >"$t/e1.tsv"; negE "G2: rows only for another mathjax version" "no embedded rows for locked mathjax 3.2.2" "$t/e1.tsv"
fresh; sed 's/CtxtMenu_/CtxtMenu_NOT_IN_BUNDLE/' "$et" >"$t/e2.tsv"; negE "G2: marker absent from the bundle" "marker not found" "$t/e2.tsv"
fresh; sed 's|\tmathjax/tex-chtml-full.js\tmhchemparser|\tmathjax/other.js\tmhchemparser|' "$et" >"$t/e3.tsv"; negE "G2: bundle file not a locked file of the host" "not a locked file of mathjax" "$t/e3.tsv"
fresh; sed 's/\tApache-2.0\tsha512-R75/\t\tsha512-R75/' "$et" >"$t/e4.tsv"; negE "G2: row without license" "bad row" "$t/e4.tsv"
fresh; { cat "$et"; grep '^mathjax.*mhchemparser' "$et"; } >"$t/e5.tsv"; negE "G2: duplicate row" "twice" "$t/e5.tsv"
fresh; { cat "$et"; printf 'nosuchlib\t1.0.0\tx.js\tfoo\t1.0.0\tMIT\tsha512-AAAA\tm\te\n'; } >"$t/e6.tsv"; negE "G2: row for a host not in the lock" "not a locked library" "$t/e6.tsv"
fresh; sed 's/\tsha512-Hqa4[^\t]*\t/\tsha1-abc\t/' "$et" >"$t/e7.tsv"; negE "G2: non-sha512 integrity" "bad row" "$t/e7.tsv"
fresh; sed 's/^mermaid\t12\.3\.0\t/mermaid\t12.2.0\t/' "$et" >"$t/e8.tsv"; negE "G2: rows only for another mermaid version (bundle host)" "no embedded rows for locked mermaid 12.3.0" "$t/e8.tsv"
fresh; sed 's/LLStarLookaheadStrategy/LLStarLookaheadStrategy_NOT_IN_BUNDLE/' "$et" >"$t/e9.tsv"; negE "G2: marker absent from the mermaid bundle" "marker not found" "$t/e9.tsv"
fresh; sed 's|\tmermaid/mermaid.min.js\tfastdom|\tmermaid/LICENSE\tfastdom|' "$et" >"$t/e10.tsv"; negE "G2: file not the mermaid bundle" "not a locked file of mermaid" "$t/e10.tsv"
exit $fails
