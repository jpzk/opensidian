#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# windows-sbom.sh, offline: x86_64-pc-windows-msvc SBOM from the repo's Cargo.lock (rust-sbom.sh) +
# a synthetic `cargo metadata --filter-platform` resolve (no cargo here) + a stand-in vendor part +
# the fixture build-info (fixtures/windows-sbom/build-info-windows-x86_64.env); then the result goes
# through sbom-validate.sh and license-policy.sh; negatives on scratch inputs. Never touches the checkout.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
fx=$here/tests/fixtures/windows-sbom
t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
export SOURCE_DATE_EPOCH=1700000000
fails=0
ok()  { echo "ok   $*"; }
bad() { echo "FAIL $*"; fails=1; }
S=$here/windows-sbom.sh
NONWIN='["gtk","webkit2gtk","landlock","objc2"]'

"$here/rust-sbom.sh" > "$t/rust.json"
# licensed rust part: a license on every crate (stand-in for rust-sbom.sh --metadata) so the
# result can go through license-policy.sh like the release does
jq '.components |= map(. + {licenses: [{expression: "MIT OR Apache-2.0"}]})
    | .metadata.component.licenses = [{expression: "GPL-3.0-or-later"}]
    | .metadata.properties = [{name: "opensidian:rust:target", value: "x86_64-pc-windows-msvc"}]' "$t/rust.json" > "$t/rust-lic.json"
jq -n '{bomFormat:"CycloneDX",specVersion:"1.6",version:1,
  metadata:{component:{type:"application","bom-ref":"opensidian-ui-vendor",name:"v",licenses:[{expression:"GPL-3.0-or-later"}]}},
  components:[{type:"library","bom-ref":"pkg:npm/pdfjs-dist@5.4.296",name:"pdfjs-dist",version:"5.4.296",purl:"pkg:npm/pdfjs-dist@5.4.296",licenses:[{expression:"Apache-2.0"}]}],
  dependencies:[{ref:"opensidian-ui-vendor",dependsOn:["pkg:npm/pdfjs-dist@5.4.296"]}]}' > "$t/vendor.json"
# one crate the windows resolve leaves out (a non-windows-specific one), to prove the filter
X=$(jq -r --argjson nw "$NONWIN" '[.components[] | select(.name as $n | ($nw + ["windows","webview2-com"]) | index($n) | not)][0] | "\(.name)@\(.version)"' "$t/rust.json")
jq --arg ex "$X" --argjson nw "$NONWIN" '([.metadata.component] + .components) | map(select(.name as $n | $nw | index($n) | not))
   | map("\(.name)@\(.version)") | map(select(. != $ex))
   | {packages: map({id: ., name: split("@")[0], version: split("@")[1]}), resolve: {root: .[0], nodes: map({id: .})}}' "$t/rust.json" > "$t/meta.json"
BI=$fx/build-info-windows-x86_64.env
A=(-m "$t/meta.json" -r "$t/rust-lic.json" -j "$t/vendor.json" -b "$BI" -v 0.9.6)

if p=$("$S" "${A[@]}" -o "$t/one" 2>"$t/err"); then
  [ "$(basename "$p")" = opensidian-0.9.6-windows-x86_64.cdx.json ] && ok "file name opensidian-0.9.6-windows-x86_64.cdx.json" || bad "name $(basename "$p")"
  want=$(jq '.resolve.nodes | length - 1' "$t/meta.json")
  got=$(jq '[.components[] | select(.purl // "" | startswith("pkg:cargo/"))] | length' "$p")
  [ "$got" -eq "$want" ] && ok "$got cargo components = the windows resolve" || bad "$got cargo components, want $want"
  jq -e --arg x "$X" '[.components[] | "\(.name)@\(.version)"] | index($x) == null' "$p" >/dev/null \
    && ok "crate outside the windows resolve ($X) dropped" || bad "$X not dropped"
  jq -e --argjson nw "$NONWIN" '[.components[] | select(.name as $n | $nw | index($n))] | length == 0' "$p" >/dev/null \
    && ok "no Linux/macOS-only crate" || bad "non-windows crate present"
  jq -e '[.components[] | select(.name == "webview2-com" or .name == "windows")] | length >= 2' "$p" >/dev/null \
    && ok "webview2-com + windows crates present" || bad "windows crates missing"
  jq -e '.components[] | select(."bom-ref" == "os:microsoft-webview2-runtime") | .scope == "required" and ([.properties[] | select(.name == "opensidian:bundled") | .value] == ["false"])' "$p" >/dev/null \
    && ok "WebView2 Runtime: required, not bundled" || bad "WebView2 Runtime component wrong"
  jq -e '[.components[] | select(."bom-ref" == "pkg:generic/inno-setup@6.7.1" and .hashes[0].content == "1111111111111111111111111111111111111111111111111111111111111111")] | length == 1' "$p" >/dev/null \
    && ok "Inno Setup 6.7.1 with ISCC.exe sha256" || bad "Inno Setup component wrong"
  jq -e '([.components[] | select(."bom-ref" == "msvc:vcruntime-static@14.50.35717")] | length == 1)
         and ([.components[] | select(."bom-ref" == "os:microsoft-ucrt")] | length == 1)' "$p" >/dev/null \
    && ok "CRT: vcruntime static (bundled), UCRT dynamic (OS)" || bad "CRT components wrong"
  jq -e '[.components[] | select(."bom-ref" == "os:microsoft-windows@10.0")] | length == 1' "$p" >/dev/null \
    && ok "Windows >= 10.0 OS component" || bad "no Windows OS component"
  jq -e '[.metadata.properties[] | select(.name == "opensidian:rust:target") | .value] == ["x86_64-pc-windows-msvc"]' "$p" >/dev/null \
    && ok "target recorded" || bad "target not recorded"
  jq -e '[.components[] | .purl // empty] | length == (unique | length)' "$p" >/dev/null && ok "every purl once" || bad "duplicate purl"
  "$here/sbom-validate.sh" "$p" >/dev/null 2>&1 && ok "sbom-validate.sh passes" || bad "sbom-validate.sh refused"
  "$here/license-policy.sh" "$p" > "$t/lp" 2>&1 && ok "license-policy.sh passes (Microsoft/Inno exceptions)" || bad "license-policy.sh: $(tail -5 "$t/lp")"
  "$S" "${A[@]}" -o "$t/two" >/dev/null 2>&1 && [ "$(sha256sum < "$p")" = "$(sha256sum < "$t/two/$(basename "$p")")" ] && ok "deterministic" || bad "not deterministic"
else bad "windows SBOM: $(cat "$t/err")"; fi

# dynamic vcruntime variant: VCRUNTIME140.dll required, NOT bundled
sed -e 's/^VCRUNTIME=.*/VCRUNTIME=dynamic/' -e 's/^DLLS=/DLLS=VCRUNTIME140.dll,/' "$BI" > "$t/bi-dyn.env"
if p=$("$S" -m "$t/meta.json" -r "$t/rust-lic.json" -j "$t/vendor.json" -b "$t/bi-dyn.env" -v 0.9.6 -o "$t/dyn" 2>"$t/err") \
   && jq -e '[.components[] | select(."bom-ref" == "os:microsoft-vcruntime140")] | length == 1' "$p" >/dev/null; then
  ok "dynamic vcruntime: os:microsoft-vcruntime140 (not bundled)"
else bad "dynamic vcruntime: $(cat "$t/err")"; fi

# major-only Inno Setup banner ("Inno Setup 6 Command-Line Compiler" -> INNO_SETUP_VERSION=6)
sed 's/^INNO_SETUP_VERSION=.*/INNO_SETUP_VERSION=6/' "$BI" > "$t/bi-inno6.env"
if p=$("$S" -m "$t/meta.json" -r "$t/rust-lic.json" -j "$t/vendor.json" -b "$t/bi-inno6.env" -v 0.9.6 -o "$t/inno6" 2>"$t/err") \
   && jq -e '[.components[] | select(."bom-ref" == "pkg:generic/inno-setup@6" and .version == "6" and .hashes[0].content == "1111111111111111111111111111111111111111111111111111111111111111")] | length == 1' "$p" >/dev/null \
   && "$here/sbom-validate.sh" "$p" >/dev/null 2>&1; then
  ok "major-only INNO_SETUP_VERSION=6 accepted (pkg:generic/inno-setup@6, ISCC sha256 kept)"
else bad "major-only INNO_SETUP_VERSION=6: $(cat "$t/err")"; fi

# negatives
neg() { # neg <label> <meta> <rust> <build-info>
  if "$S" -m "$2" -r "$3" -j "$t/vendor.json" -b "$4" -v 0.9.6 -o "$t/neg" >/dev/null 2>"$t/err"; then bad "$1 accepted"
  else ok "$1 refused: $(tail -1 "$t/err")"; fi
}
jq '.packages += [{id:"gtk@0.18.2",name:"gtk",version:"0.18.2"}] | .resolve.nodes += [{id:"gtk@0.18.2"}]' "$t/meta.json" > "$t/m-gtk.json"
neg "Linux-only crate in the windows resolve" "$t/m-gtk.json" "$t/rust-lic.json" "$BI"
jq '.packages += [{id:"objc2@0.6.4",name:"objc2",version:"0.6.4"}] | .resolve.nodes += [{id:"objc2@0.6.4"}]' "$t/meta.json" > "$t/m-objc.json"
neg "macOS-only crate in the windows resolve" "$t/m-objc.json" "$t/rust-lic.json" "$BI"
jq '.packages |= map(select(.name != "webview2-com")) | .resolve.nodes |= map(select(.id | startswith("webview2-com@") | not))' "$t/meta.json" > "$t/m-nowv.json"
neg "resolve without webview2-com" "$t/m-nowv.json" "$t/rust-lic.json" "$BI"
jq '.packages += [{id:"notinlock@9.9.9",name:"notinlock",version:"9.9.9"}] | .resolve.nodes += [{id:"notinlock@9.9.9"}]' "$t/meta.json" > "$t/m-x.json"
neg "resolved crate missing from rust-sbom.sh" "$t/m-x.json" "$t/rust-lic.json" "$BI"
jq '.metadata.properties = [{name: "opensidian:rust:target", value: "x86_64-unknown-linux-gnu"}]' "$t/rust-lic.json" > "$t/r-linux.json"
neg "rust part resolved for linux" "$t/meta.json" "$t/r-linux.json" "$BI"
sed 's/^TRIPLE=.*/TRIPLE=aarch64-pc-windows-msvc/' "$BI" > "$t/b1.env"; neg "build-info for another triple" "$t/meta.json" "$t/rust-lic.json" "$t/b1.env"
sed 's/^INNO_SETUP_VERSION=.*/INNO_SETUP_VERSION=5.6.1/' "$BI" > "$t/b2.env"; neg "Inno Setup 5" "$t/meta.json" "$t/rust-lic.json" "$t/b2.env"
for v in '6.' '60' '6.7.1.0.2' '6 beta' ''; do
  sed "s/^INNO_SETUP_VERSION=.*/INNO_SETUP_VERSION=$v/" "$BI" > "$t/b2m.env"
  neg "malformed INNO_SETUP_VERSION '$v'" "$t/meta.json" "$t/rust-lic.json" "$t/b2m.env"
done
sed 's/^ISCC_SHA256=.*/ISCC_SHA256=$(id)/' "$BI" > "$t/b3.env"; neg "malformed ISCC sha256" "$t/meta.json" "$t/rust-lic.json" "$t/b3.env"
sed 's/^VCRUNTIME=.*/VCRUNTIME=dynamic/' "$BI" > "$t/b4.env"; neg "VCRUNTIME=dynamic without the DLL import" "$t/meta.json" "$t/rust-lic.json" "$t/b4.env"
sed 's/^DLLS=/DLLS=WebView2Loader.dll,/' "$BI" > "$t/b5.env"; neg "WEBVIEW2_LOADER=static with a WebView2Loader.dll import" "$t/meta.json" "$t/rust-lic.json" "$t/b5.env"
grep -v '^UCRT=' "$BI" > "$t/b6.env"; neg "missing UCRT key" "$t/meta.json" "$t/rust-lic.json" "$t/b6.env"
{ cat "$BI"; echo 'MSVC_TOOLS=14.99.0'; } > "$t/b7.env"; neg "duplicate build-info key" "$t/meta.json" "$t/rust-lic.json" "$t/b7.env"
"$S" -m "$t/meta.json" -r "$t/rust-lic.json" -j "$t/vendor.json" -o "$t/u" >/dev/null 2>&1 && bad "missing -b accepted" || ok "missing -b refused (usage)"
exit "$fails"
