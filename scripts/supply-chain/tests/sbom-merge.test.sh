#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# rust-sbom.sh / flatpak-sbom.sh / sbom-merge.sh / vex-osv-config.sh, offline (no network, no dpkg):
# positives on the repo's Cargo.lock + flatpak manifest + a stand-in AppImage SBOM sharing brotli@1.2.1;
# negatives on scratch copies. Never touches the checkout.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd); root=$(cd "$here/../.." && pwd)
t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
export SOURCE_DATE_EPOCH=1700000000
fails=0
ok()  { echo "ok   $*"; }
bad() { echo "FAIL $*"; fails=1; }
check() { local name=$1 f=$2 q=$3; if jq -e "$q" "$f" >/dev/null; then ok "$name"; else bad "$name"; fi; }
expect_fail() { local name=$1 pat=$2; shift 2
  set +e; "$@" >"$t/so" 2>"$t/se"; rc=$?; set -e
  if [ "$rc" -ne 0 ] && [ ! -s "$t/so" ] && grep -q -- "$pat" "$t/se"; then ok "$name: rc=$rc"
  else cat "$t/se"; bad "$name: rc=$rc stdout=$(wc -c <"$t/so")B (want !=0, empty stdout, '$pat')"; fi; }

n_lock=$(grep -c '^\[\[package\]\]' "$root/src-tauri/Cargo.lock")
"$here/rust-sbom.sh" >"$t/rust.json"
check "rust: CycloneDX 1.6, one comp per non-root Cargo.lock package ($((n_lock-1)))" "$t/rust.json" \
  ".bomFormat == \"CycloneDX\" and .specVersion == \"1.6\" and (.components | length) == $((n_lock-1))"
check "rust: every registry crate has the Cargo.lock sha256" "$t/rust.json" \
  '[.components[] | select(.name != "glib" and .name != "opensidian-mcp-core") | .hashes[0].content | test("^[0-9a-f]{64}$")] | all'
# #527: the in-repo path crate is listed exactly once, as first-party: no hash, no crates.io link.
mcp_ver=$(grep -A1 '^name = "opensidian-mcp-core"$' "$root/src-tauri/Cargo.lock" | sed -n 's/^version = "\(.*\)"/\1/p')
check "rust: opensidian-mcp-core $mcp_ver is first-party (src-tauri/mcp-core), no hash, no download link" "$t/rust.json" \
  "[.components[] | select(.name == \"opensidian-mcp-core\")] | length == 1
   and .[0] == {type: \"library\", \"bom-ref\": \"pkg:cargo/opensidian-mcp-core@$mcp_ver\", name: \"opensidian-mcp-core\",
                version: \"$mcp_ver\", purl: \"pkg:cargo/opensidian-mcp-core@$mcp_ver\",
                properties: [{name: \"opensidian:first-party\", value: \"src-tauri/mcp-core\"}]}"
check "rust: exactly one first-party component" "$t/rust.json" \
  '[.components[] | select((.properties // []) | any(.name == "opensidian:first-party"))] | length == 1'
grep -A4 '^name = "serde"$' "$root/src-tauri/Cargo.lock" | sed -n 's/^checksum = "\(.*\)"/\1/p' >"$t/serde.sum"
check "rust: serde hash == Cargo.lock checksum" "$t/rust.json" \
  "[.components[] | select(.name == \"serde\") | .hashes[0].content] == [\"$(cat "$t/serde.sum")\"]"
glib_ver=$(grep -A1 '^name = "glib"$' "$root/src-tauri/Cargo.lock" | sed -n 's/^version = "\(.*\)"/\1/p')
glib_sum=$(grep -A3 '^name = "glib"$' "$root/src-tauri/Cargo.lock" | sed -n 's/^checksum = "\(.*\)"/\1/p')
check "rust: glib $glib_ver is a plain registry crate (tauri 2.13 family, no path patch), Cargo.lock sha256" "$t/rust.json" \
  "[.components[] | select(.name == \"glib\")] | length == 1 and .[0].purl == \"pkg:cargo/glib@$glib_ver\" and .[0].hashes[0].content == \"$glib_sum\" and (.[0].pedigree == null)"
check "rust: root opensidian is metadata.component, not a component" "$t/rust.json" \
  '.metadata.component.name == "opensidian" and ([.components[] | select(.name == "opensidian")] | length == 0)'
check "rust: every dependency ref resolves" "$t/rust.json" \
  '([.components[]."bom-ref"] + [.metadata.component."bom-ref"]) as $k | [.dependencies[] | .ref, .dependsOn[]] | unique | all(. as $r | $k | index($r))'

"$here/flatpak-sbom.sh" >"$t/flatpak.json"
check "flatpak: org.gnome.Platform 49 platform comp + brotli v1.2.1 sha256" "$t/flatpak.json" \
  '([.components[] | select(.type == "platform" and .name == "org.gnome.Platform" and .version == "49")] | length == 1)
   and ([.components[] | select(.purl == "pkg:github/google/brotli@v1.2.1") | .hashes[0].content] == ["98d35d11a78dc453aebb7d10c3748f3f73ff78c8267c0dc697b8631f67bf7e8f"])'

# stand-in for webkit-bundle-sbom.sh / vendor-sbom.sh output (both need dpkg / the npm registry)
jq -n '{bomFormat:"CycloneDX",specVersion:"1.6",version:1,
  metadata:{component:{type:"application","bom-ref":"opensidian-portable-appimage-bundle",name:"b"}},
  components:[{type:"library","bom-ref":"brotli@1.2.1",name:"brotli",version:"1.2.1",purl:"pkg:github/google/brotli@v1.2.1",
               properties:[{name:"opensidian:note",value:"appimage"}]},
              {type:"library","bom-ref":"deb:webkit2gtk@2.52.5-1",name:"webkit2gtk",version:"2.52.5-1",purl:"pkg:deb/ubuntu/webkit2gtk@2.52.5-1?arch=source&distro=ubuntu-26.04"}],
  dependencies:[{ref:"opensidian-portable-appimage-bundle",dependsOn:["brotli@1.2.1","deb:webkit2gtk@2.52.5-1"]}]}' >"$t/webkit.json"
jq -n '{bomFormat:"CycloneDX",specVersion:"1.6",version:1,
  metadata:{component:{type:"application","bom-ref":"opensidian-ui-vendor",name:"v"}},
  components:[{type:"library","bom-ref":"pkg:npm/pdfjs-dist@5.4.296",name:"pdfjs-dist",version:"5.4.296",purl:"pkg:npm/pdfjs-dist@5.4.296"}],
  dependencies:[{ref:"opensidian-ui-vendor",dependsOn:["pkg:npm/pdfjs-dist@5.4.296"]}]}' >"$t/vendor.json"

p=$("$here/sbom-merge.sh" -o "$t/out" "$t/vendor.json" "$t/rust.json" "$t/webkit.json" "$t/flatpak.json")
v=$(awk -F'"' '/^\[package\]/{p=1;next} /^\[/{p=0} p&&/^version *=/{print $2;exit}' "$root/src-tauri/Cargo.toml")
[ "$p" = "$t/out/opensidian-$v.cdx.json" ] && ok "merge: writes opensidian-$v.cdx.json" || bad "merge path $p"
want=$(( n_lock-1 + 1 + 2 + 2 + 4 ))   # rust + vendor + webkit + flatpak(runtime,brotli) + 4 sub-roots
want=$(( want - 1 ))                         # brotli@1.2.1 kept once
check "merge: CycloneDX 1.6 (jq -e), urn:uuid serial, $want unique components" "$p" \
  ".bomFormat == \"CycloneDX\" and .specVersion == \"1.6\" and (.serialNumber | test(\"^urn:uuid:\")) and (.components | length) == $want and ([.components[].\"bom-ref\"] | length == (unique | length))"
check "merge: brotli@1.2.1 once, both notes + flatpak sha256 kept" "$p" \
  '[.components[] | select(."bom-ref" == "brotli@1.2.1")] | length == 1 and (.[0].properties | length) == 2 and (.[0].hashes | length) == 1'
check "merge: release root dependsOn the 4 sub-roots" "$p" \
  '[.dependencies[] | select(.ref == .ref and .ref == "opensidian-release@'"$v"'") | .dependsOn | length] == [4]'
check "merge: glib + org.gnome.Platform + pdfjs-dist + webkit deb present" "$p" \
  '[.components[].purl] as $u | ["pkg:cargo/glib@'"$glib_ver"'","pkg:npm/pdfjs-dist@5.4.296"] | all(. as $x | $u | index($x))
   and ([$u[] | select(. != null and startswith("pkg:generic/org.gnome.Platform@49"))] | length == 1)'
p2=$("$here/sbom-merge.sh" -o "$t/out2" "$t/vendor.json" "$t/rust.json" "$t/webkit.json" "$t/flatpak.json")
[ "$(sha256sum <"$p")" = "$(sha256sum <"$p2")" ] && ok "merge: reproducible bytes (SOURCE_DATE_EPOCH)" || bad "merge not reproducible"
p3=$("$here/sbom-merge.sh" -o "$t/out3" -v 1.2.3 "$t/rust.json")
[ "$(basename "$p3")" = opensidian-1.2.3.cdx.json ] && ok "merge: -v names the file" || bad "merge -v"
check "merge: root license GPL-3.0-or-later, no purl without -t" "$p" \
  '.metadata.component.licenses == [{expression: "GPL-3.0-or-later"}] and (.metadata.component | has("purl") | not)'
p4=$("$here/sbom-merge.sh" -o "$t/out4" -t v1.2.3 "$t/rust.json")
check "merge: -t v1.2.3 -> version 1.2.3, purl pkg:github/jpzk/opensidian@v1.2.3, file name" "$p4" \
  '.metadata.component | .version == "1.2.3" and .purl == "pkg:github/jpzk/opensidian@v1.2.3" and ."bom-ref" == "opensidian-release@1.2.3" and .licenses == [{expression: "GPL-3.0-or-later"}]'
[ "$(basename "$p4")" = opensidian-1.2.3.cdx.json ] && ok "merge: -t names the file" || bad "merge -t file $p4"
p5=$("$here/sbom-merge.sh" -o "$t/out5" -v 1.2.3 -t v1.2.3 "$t/rust.json")
[ -s "$p5" ] && ok "merge: -v and -t agreeing is fine" || bad "merge -v+-t"
jq '.components[0].licenses = [{expression: "MIT"}]' "$t/webkit.json" >"$t/wk-lic.json"
p6=$("$here/sbom-merge.sh" -o "$t/out6" "$t/wk-lic.json" "$t/flatpak.json")
check "merge: brotli license MIT kept once when both inputs carry it" "$p6" \
  '[.components[] | select(."bom-ref" == "brotli@1.2.1") | .licenses] == [[{expression: "MIT"}]]'

# negatives
cp "$root/src-tauri/Cargo.lock" "$t/git.lock"
printf '\n[[package]]\nname = "evil"\nversion = "0.1.0"\nsource = "git+https://example.invalid/evil#abc"\n' >>"$t/git.lock"
expect_fail "rust: git-sourced crate fails closed" "without a crates.io source" "$here/rust-sbom.sh" "$t/git.lock"
cp "$root/src-tauri/Cargo.lock" "$t/gitroot.lock"
printf '\n[[package]]\nname = "opensidian"\nversion = "0.0.1"\nsource = "git+https://example.invalid/opensidian#abc"\n' >>"$t/gitroot.lock"
expect_fail "rust: git-sourced crate NAMED opensidian is not exempt" "opensidian@0.0.1 \[git+https" "$here/rust-sbom.sh" "$t/gitroot.lock"
cp "$root/src-tauri/Cargo.lock" "$t/pathcrate.lock"
printf '\n[[package]]\nname = "evil"\nversion = "0.1.0"\n' >>"$t/pathcrate.lock"
expect_fail "rust: source-less crate not declared as a first-party path dep fails closed" "evil@0.1.0 \[\]" "$here/rust-sbom.sh" "$t/pathcrate.lock"
sed '/^name = "opensidian-mcp-core"$/{n;s/^version = .*/version = "9.9.9"/}' "$root/src-tauri/Cargo.lock" >"$t/mcpver.lock"
grep -A1 '^name = "opensidian-mcp-core"$' "$t/mcpver.lock" | grep -qx 'version = "9.9.9"' || bad "fixture: mcp-core version not planted"
expect_fail "rust: first-party name with a version Cargo.toml does not pin fails closed" "opensidian-mcp-core@9.9.9 \[\]" "$here/rust-sbom.sh" "$t/mcpver.lock"
sed '/^name = "opensidian-mcp-core"$/{n;a\
source = "git+https://example.invalid/mcp#abc"
}' "$root/src-tauri/Cargo.lock" >"$t/mcpgit.lock"
grep -A2 '^name = "opensidian-mcp-core"$' "$t/mcpgit.lock" | grep -q '^source = "git+' || bad "fixture: mcp-core git source not planted"
expect_fail "rust: first-party name from a git source is not exempt" "opensidian-mcp-core@0.1.0 \[git+https" "$here/rust-sbom.sh" "$t/mcpgit.lock"
sed '0,/^checksum = /s/^checksum = .*/checksum = "nothex"/' "$root/src-tauri/Cargo.lock" >"$t/sum.lock"
expect_fail "rust: registry crate with a bad checksum" "without a sha256" "$here/rust-sbom.sh" "$t/sum.lock"
sed 's/^runtime-version:.*$//' "$root/packaging/flatpak/com.madewithtea.opensidian.yml" >"$t/m.yml"
expect_fail "flatpak: no runtime-version" "runtime/runtime-version" "$here/flatpak-sbom.sh" "$t/m.yml"
sed '/^        sha256: 98d3/d' "$root/packaging/flatpak/com.madewithtea.opensidian.yml" >"$t/m2.yml"
expect_fail "flatpak: archive without sha256" "without url/sha256" "$here/flatpak-sbom.sh" "$t/m2.yml"
jq '.components[0].version = "1.2.0"' "$t/webkit.json" >"$t/wk-conflict.json"
expect_fail "merge: same bom-ref, different version" "different purl/version/hashes" "$here/sbom-merge.sh" -o "$t/x" "$t/wk-conflict.json" "$t/flatpak.json"
jq '.components[0].hashes = [{alg:"SHA-256",content:("0"*64)}]' "$t/webkit.json" >"$t/wk-hash.json"
expect_fail "merge: same bom-ref, different sha256" "different purl/version/hashes" "$here/sbom-merge.sh" -o "$t/x" "$t/wk-hash.json" "$t/flatpak.json"
jq '.dependencies[0].dependsOn += ["ghost"]' "$t/vendor.json" >"$t/dangle.json"
expect_fail "merge: dangling dependency ref" "naming no component: ghost" "$here/sbom-merge.sh" -o "$t/x" "$t/dangle.json"
jq '.specVersion = "1.5"' "$t/vendor.json" >"$t/v15.json"
expect_fail "merge: non-1.6 input" "not a CycloneDX 1.6" "$here/sbom-merge.sh" -o "$t/x" "$t/v15.json"
jq '.components[0].licenses = [{expression: "Apache-2.0"}]' "$t/webkit.json" >"$t/wk-lic2.json"
expect_fail "merge: same bom-ref, different license" "different purl/version/hashes/licenses" "$here/sbom-merge.sh" -o "$t/x" "$t/wk-lic2.json" "$t/flatpak.json"
# one source package, two binary .debs (webkit-bundle-sbom.sh shape, dry run 44542613403 tripped on it):
# ONE component, two SHA-256 + two licenses -> must merge, and keep both; a second input with a
# different set under that bom-ref still fails closed.
HA=$(printf "%064d" 0 | tr 0 a); HB=$(printf "%064d" 0 | tr 0 b)
jq --arg a "$HA" --arg b "$HB" '.components[1] += {hashes: [{alg:"SHA-256",content:$a},{alg:"SHA-256",content:$b}],
  licenses: [{license:{id:"LGPL-2.1-or-later"}},{license:{id:"BSD-2-Clause"}}]}' "$t/webkit.json" >"$t/wk-2bin.json"
p7=$("$here/sbom-merge.sh" -o "$t/out7" "$t/wk-2bin.json" "$t/flatpak.json" 2>"$t/err7") \
  && ok "merge: one source pkg with 2 binary .debs (2 SHA-256, 2 licenses) merges" || { cat "$t/err7"; bad "merge: 2-binary source rejected"; }
[ -n "${p7:-}" ] && check "merge: both deb SHA-256 + both licenses kept on deb:webkit2gtk" "$p7" \
  '[.components[] | select(."bom-ref" == "deb:webkit2gtk@2.52.5-1")] | length == 1
   and ((.[0].hashes | map(.content) | sort) == [("a" * 64), ("b" * 64)]) and ((.[0].licenses | length) == 2)'
p8=$("$here/sbom-merge.sh" -o "$t/out8" "$t/wk-2bin.json" "$t/wk-2bin.json" 2>"$t/err8") \
  && ok "merge: identical 2-hash component in two inputs merges" || { cat "$t/err8"; bad "merge: identical 2-hash dup rejected"; }
[ -n "${p8:-}" ] && check "merge: identical dup kept once with 2 hashes" "$p8" \
  '[.components[] | select(."bom-ref" == "deb:webkit2gtk@2.52.5-1") | .hashes | length] == [2]'
jq --arg a "$HA" '.components[1].hashes = [{alg:"SHA-256",content:$a}]' "$t/wk-2bin.json" >"$t/wk-1bin.json"
expect_fail "merge: same source bom-ref, hash SET differs (2 vs 1)" "different purl/version/hashes" "$here/sbom-merge.sh" -o "$t/x" "$t/wk-2bin.json" "$t/wk-1bin.json"
jq '.components[1].licenses = [{license:{id:"LGPL-2.1-or-later"}}]' "$t/wk-2bin.json" >"$t/wk-1lic.json"
expect_fail "merge: same source bom-ref, license SET differs (2 vs 1)" "different purl/version/hashes/licenses" "$here/sbom-merge.sh" -o "$t/x" "$t/wk-2bin.json" "$t/wk-1lic.json"
expect_fail "merge: -v disagrees with -t" "disagrees with -t" "$here/sbom-merge.sh" -o "$t/x" -v 1.2.4 -t v1.2.3 "$t/rust.json"
expect_fail "merge: tag without v" "bad tag" "$here/sbom-merge.sh" -o "$t/x" -t 1.2.3 "$t/rust.json"
expect_fail "merge: tag with junk" "bad tag" "$here/sbom-merge.sh" -o "$t/x" -t 'v1.2.3;rm' "$t/rust.json"

"$here/vex-osv-config.sh" >"$t/osv.toml"
n_vex=$(jq '[.vulnerabilities[] | select(.analysis.state != "exploitable") | [.id] + [.references[]?.id] | unique[]] | length' "$root/supply-chain/vex.cdx.json")
# exploitable (= VEX status affected, e.g. CVE-2024-43091) must stay a visible finding, never an ignore
! grep -q '43091' "$t/osv.toml" && ok "osv config: affected UBUNTU-CVE-2024-43091 / CVE-2024-43091 not ignored" || bad "osv config ignores an affected entry"
jq '(.vulnerabilities[] | select(.id=="UBUNTU-CVE-2024-43091") | .analysis.state) = "not_affected"' "$root/supply-chain/vex.cdx.json" >"$t/vex-na.json"
"$here/vex-osv-config.sh" "$t/vex-na.json" >"$t/osv-na.toml"; grep -q '^id = "UBUNTU-CVE-2024-43091"$' "$t/osv-na.toml" \
  && ok "osv config: the same entry as not_affected WOULD be ignored (filter is on the state)" || bad "osv config: state filter"
[ "$(grep -c '^\[\[IgnoredVulns\]\]$' "$t/osv.toml")" -eq "$n_vex" ] && ok "osv config: $n_vex IgnoredVulns (ids + aliases)" || bad "osv config count"
grep -q '^id = "RUSTSEC-2026-0543"$' "$t/osv.toml" && grep -q '^effectiveUntil = 2027-05-15T23:59:59Z$' "$t/osv.toml" \
  && ok "osv config: effectiveUntil = VEX expiry" || bad "osv config ignoreUntil"
jq '.vulnerabilities[0].properties = []' "$root/supply-chain/vex.cdx.json" >"$t/vex-noexp.json"
expect_fail "osv config: VEX entry without expiry" "no opensidian:expires" "$here/vex-osv-config.sh" "$t/vex-noexp.json"

[ "$fails" -eq 0 ] && echo "ALL PASS" || { echo "FAILURES"; exit 1; }
