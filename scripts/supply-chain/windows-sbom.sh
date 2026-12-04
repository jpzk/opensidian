#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# windows-sbom.sh — CycloneDX 1.6 SBOM of the Windows build (.github/workflows/windows.yml):
# x86_64-pc-windows-msvc, the unsigned Inno Setup installer and the raw opensidian.exe. bash + jq
# only; modelled on macos-sbom.sh and reuses the Linux generators unchanged (rust-sbom.sh,
# vendor-sbom.sh, sbom-merge.sh):
#   rust    rust-sbom.sh output (release form: --metadata <all-features metadata> for licenses,
#           --resolve <windows metadata> --target x86_64-pc-windows-msvc for scope) FILTERED to the
#           crates in `cargo metadata --locked --filter-platform x86_64-pc-windows-msvc
#           --format-version 1` .resolve.nodes (normal + build + dev edges for that target: a
#           conservative superset of what links). Fails closed on: a resolved crate missing from the
#           rust-sbom.sh output; a Linux-only (webkit2gtk, gtk, landlock) or macOS-only (objc2) crate
#           surviving the filter; no webview2-com / windows crate (not a Windows resolve); a rust part
#           whose recorded opensidian:rust:target is another triple.
#   vendor  vendor-sbom.sh (ui/vendor, proven by vendor-verify.sh first) as given.
#   windows the non-cargo things the build ships or needs, from the build job's build-info file:
#           - Microsoft Windows >= WINDOWS_MIN (opensidian.iss MinVersion), operating-system root;
#           - Microsoft Edge WebView2 Runtime: the evergreen system runtime the app renders with,
#             REQUIRED, NOT bundled (the installer only checks for it); WebView2Loader linkage
#             (WEBVIEW2_LOADER static = linked in from webview2-com-sys, dynamic = needs the DLL);
#           - MSVC C runtime as linked (from the built exe's import table, dumpbin /dependents):
#             VCRUNTIME static = vcruntime linked into opensidian.exe (bundled, MSVC_TOOLS version),
#             dynamic = VCRUNTIME140.dll required from the Visual C++ Redistributable (NOT bundled:
#             the installer does not ship it); UCRT dynamic = Universal CRT, part of Windows 10+;
#           - Inno Setup INNO_SETUP_VERSION: the compiler that built the installer; its Setup.e32
#             stub and uninstaller are embedded in the setup .exe (bundled in the installer only),
#             sha256 of ISCC.exe + Setup.e32 recorded. The ISCC banner may print the major
#             only ("6"), so 6 or 6.x[.y[.z]] is accepted; identity is the two sha256s.
#           None of these has an OSV ecosystem: they are listed (no cargo/npm purl), not OSV-scanned.
# Usage: windows-sbom.sh -m <cargo-metadata-windows.json> -r <rust.cdx.json> -j <vendor.cdx.json>
#                        -b <build-info-windows-x86_64.env> -o <dir> [-v <version>]
#   build-info.env: KEY=VALUE lines from the Windows build job: TRIPLE, WINDOWS_MIN,
#   INNO_SETUP_VERSION, ISCC_SHA256, SETUP_E32_SHA256, MSVC_TOOLS, VCRUNTIME, UCRT, WEBVIEW2_LOADER,
#   BUILD_IMAGE, EXE_SHA256, DLLS (comma list of the exe's imported DLLs).
#   -> <dir>/opensidian-<ver>-windows-x86_64.cdx.json; prints the path. SOURCE_DATE_EPOCH fixes timestamps.
# Exit 0 = written; 1 = bad input / self-check failed; 2 = usage.
set -euo pipefail
export LC_ALL=C
here=$(cd "$(dirname "$0")" && pwd)
TRIPLE=x86_64-pc-windows-msvc
die() { echo "windows-sbom: $*" >&2; exit 1; }
usage() { echo "usage: windows-sbom.sh -m metadata.json -r rust.cdx.json -j vendor.cdx.json -b build-info.env -o dir [-v ver]" >&2; exit 2; }
meta= rust= vend= info= out= ver=
while getopts m:r:j:b:o:v: o; do
  case $o in m) meta=$OPTARG;; r) rust=$OPTARG;; j) vend=$OPTARG;; b) info=$OPTARG;; o) out=$OPTARG;; v) ver=$OPTARG;; *) usage;; esac
done
shift $((OPTIND - 1))
[ $# -eq 0 ] && [ -n "$meta" ] && [ -n "$rust" ] && [ -n "$vend" ] && [ -n "$info" ] && [ -n "$out" ] || usage
for f in "$meta" "$rust" "$vend" "$info"; do [ -s "$f" ] || die "missing/empty input $f"; done
kv() { # kv KEY [ERE]: value from build-info, non-empty, one line, whole value matches ERE
  local v n re=${2:-}; [ -n "$re" ] || re='[0-9A-Za-z._ ()+-]{1,64}'
  n=$(grep -c "^$1=" "$info" || true)
  [ "$n" -eq 1 ] || die "build-info $1: want exactly one line, got $n"
  v=$(sed -n "s/^$1=//p" "$info")
  printf '%s' "$v" | grep -Eqx "$re" || die "build-info $1='$v' missing or malformed"
  printf '%s' "$v"
}
[ "$(kv TRIPLE)" = "$TRIPLE" ] || die "build-info TRIPLE is not $TRIPLE"
winmin=$(kv WINDOWS_MIN '[0-9]+(\.[0-9]+){1,3}')
inno=$(kv INNO_SETUP_VERSION '6(\.[0-9]+){0,3}')
iscc=$(kv ISCC_SHA256 '[0-9a-f]{64}')
e32=$(kv SETUP_E32_SHA256 '[0-9a-f]{64}')
msvc=$(kv MSVC_TOOLS '[0-9]+(\.[0-9]+){1,3}')
vcrt=$(kv VCRUNTIME 'static|dynamic')
ucrt=$(kv UCRT 'static|dynamic')
wv2l=$(kv WEBVIEW2_LOADER 'static|dynamic')
image=$(kv BUILD_IMAGE)
exesha=$(kv EXE_SHA256 '[0-9a-f]{64}')
dlls=$(kv DLLS '[A-Za-z0-9._-]+(,[A-Za-z0-9._-]+)*')
# the linkage words must agree with the import list they were derived from
has_dll() { printf ',%s,' "$dlls" | tr 'A-Z' 'a-z' | grep -Eq ",$1,"; }
if has_dll 'vcruntime140(_[0-9])?\.dll'; then [ "$vcrt" = dynamic ] || die "VCRUNTIME=static but DLLS imports vcruntime140"
else [ "$vcrt" = static ] || die "VCRUNTIME=dynamic but DLLS has no vcruntime140*.dll"; fi
if has_dll '(ucrtbase\.dll|api-ms-win-crt-[a-z0-9-]+\.dll)'; then [ "$ucrt" = dynamic ] || die "UCRT=static but DLLS imports the UCRT"
else [ "$ucrt" = static ] || die "UCRT=dynamic but DLLS has no ucrtbase/api-ms-win-crt DLL"; fi
if has_dll 'webview2loader\.dll'; then [ "$wv2l" = dynamic ] || die "WEBVIEW2_LOADER=static but DLLS imports WebView2Loader.dll"
else [ "$wv2l" = static ] || die "WEBVIEW2_LOADER=dynamic but DLLS has no WebView2Loader.dll"; fi
t=$(mktemp -d); trap 'rm -rf "$t"' EXIT

# 1. Rust: keep only the crates cargo resolves for x86_64-pc-windows-msvc
jq -e '.resolve.nodes | type == "array" and length > 0' "$meta" >/dev/null 2>&1 || die "$meta has no .resolve.nodes (cargo metadata without --no-deps?)"
rt=$(jq -r '[.metadata.properties[]? | select(.name == "opensidian:rust:target") | .value] | first // ""' "$rust")
[ -z "$rt" ] || [ "$rt" = "$TRIPLE" ] || die "rust part was resolved for '$rt', not $TRIPLE"
jq -r '(.resolve.nodes | map(.id)) as $ids | .packages[] | select(.id as $i | $ids | index($i)) | "\(.name)@\(.version)"' "$meta" \
  | sort -u > "$t/resolved"
[ -s "$t/resolved" ] || die "no resolved packages in $meta"
jq -n --arg tgt "$TRIPLE" --rawfile res "$t/resolved" --slurpfile sbs "$rust" '
  ($res | split("\n") | map(select(length > 0))) as $keep
  | $sbs[0] as $sb
  | ($sb.metadata.component."bom-ref") as $root
  | ($sb.components | map(select("\(.name)@\(.version)" as $k | $keep | index($k)))) as $c
  | ([$c[]."bom-ref"] + [$root]) as $refs
  | ($keep - ([$c[] | "\(.name)@\(.version)"] + ["\($sb.metadata.component.name)@\($sb.metadata.component.version)"])) as $missing
  | if ($missing | length) > 0 then error("resolved for \($tgt) but not in rust-sbom.sh output: \($missing | join(", "))") else . end
  | $sb
  | .metadata.component.properties = ((.metadata.component.properties // [])
       + [{name: "opensidian:rust:target", value: $tgt},
          {name: "opensidian:rust:scope", value: "cargo metadata --filter-platform \($tgt) .resolve.nodes (normal+build+dev)"}] | unique)
  | .components = $c
  | .dependencies = [ .dependencies[] | select(.ref as $r | $refs | index($r))
                      | .dependsOn = [ .dependsOn[] | select(. as $d | $refs | index($d)) ] ]
' > "$t/rust.cdx.json" 2>"$t/err" || die "$(sed 's/^jq: error[^:]*: //' "$t/err")"
for bad in webkit2gtk gtk landlock objc2; do
  jq -e --arg n "$bad" '[.components[] | select(.name == $n)] | length == 0' "$t/rust.cdx.json" >/dev/null \
    || die "non-Windows crate '$bad' survived the $TRIPLE filter"
done
for need in webview2-com windows; do
  jq -e --arg n "$need" '[.components[] | select(.name == $n)] | length >= 1' "$t/rust.cdx.json" >/dev/null \
    || die "no $need in the $TRIPLE graph (not a Windows resolve?)"
done

# 2. Windows platform part: OS, WebView2 Runtime, MSVC CRT, Inno Setup
jq -n --arg winmin "$winmin" --arg inno "$inno" --arg iscc "$iscc" --arg e32 "$e32" --arg msvc "$msvc" \
      --arg vcrt "$vcrt" --arg ucrt "$ucrt" --arg wv2l "$wv2l" --arg image "$image" --arg exesha "$exesha" \
      --arg dlls "$dlls" --arg tgt "$TRIPLE" '
  def ms: {name: "Microsoft Corporation"};
  def lic($n): [{license: {name: $n}}];
  def p($k; $v): {name: $k, value: $v};
  ("os:microsoft-windows@\($winmin)") as $os
  | ([ { type: "framework", "bom-ref": "os:microsoft-webview2-runtime", name: "Microsoft Edge WebView2 Runtime (Evergreen)",
         version: "evergreen, provided by Windows / Microsoft Edge Update", supplier: ms, scope: "required",
         licenses: lic("LicenseRef-Microsoft-WebView2-Runtime"),
         description: "System web view the app renders with (tauri wry, WebView2). NOT bundled: preinstalled on Windows 11 and current Windows 10, updated by Microsoft; the installer only checks for it (opensidian.iss HasWebView2). No purl: not covered by the OSV scan.",
         properties: [p("opensidian:provided-by"; "operating-system"), p("opensidian:bundled"; "false"),
                      p("opensidian:api"; "WebView2 (tauri wry, webview2-com)"),
                      p("opensidian:webview2-loader"; (if $wv2l == "static" then "static: WebView2LoaderStatic linked into opensidian.exe from the webview2-com-sys crate (see its cargo component)" else "dynamic: WebView2Loader.dll imported" end))] } ]
     + (if $vcrt == "static" then
         [ { type: "library", "bom-ref": "msvc:vcruntime-static@\($msvc)", name: "Microsoft Visual C++ runtime (vcruntime, static)",
             version: $msvc, supplier: ms, scope: "required", licenses: lic("LicenseRef-Microsoft-Visual-CPP-Runtime"),
             description: "vcruntime linked statically into opensidian.exe (no VCRUNTIME140.dll import) by MSVC tools \($msvc).",
             properties: [p("opensidian:bundled"; "true"), p("opensidian:linkage"; "static")] } ]
       else
         [ { type: "library", "bom-ref": "os:microsoft-vcruntime140", name: "Microsoft Visual C++ Redistributable (VCRUNTIME140.dll)",
             version: "14.x, built with MSVC tools \($msvc)", supplier: ms, scope: "required", licenses: lic("LicenseRef-Microsoft-Visual-CPP-Runtime"),
             description: "Imported dynamically by opensidian.exe and NOT bundled: the installer does not ship it; it must be present on the machine (Visual C++ Redistributable).",
             properties: [p("opensidian:provided-by"; "system (Visual C++ Redistributable)"), p("opensidian:bundled"; "false"), p("opensidian:linkage"; "dynamic")] } ]
       end)
     + (if $ucrt == "dynamic" then
         [ { type: "library", "bom-ref": "os:microsoft-ucrt", name: "Microsoft Universal C Runtime (UCRT)",
             version: "provided by Windows >= \($winmin)", supplier: ms, scope: "required", licenses: lic("LicenseRef-Microsoft-Windows-Component"),
             description: "ucrtbase.dll / api-ms-win-crt-*, part of Windows 10 and later; imported dynamically, not bundled.",
             properties: [p("opensidian:provided-by"; "operating-system"), p("opensidian:bundled"; "false"), p("opensidian:linkage"; "dynamic")] } ]
       else
         [ { type: "library", "bom-ref": "msvc:ucrt-static@\($msvc)", name: "Microsoft Universal C Runtime (UCRT, static)",
             version: $msvc, supplier: ms, scope: "required", licenses: lic("LicenseRef-Microsoft-Visual-CPP-Runtime"),
             description: "UCRT linked statically into opensidian.exe (+crt-static) by MSVC tools \($msvc).",
             properties: [p("opensidian:bundled"; "true"), p("opensidian:linkage"; "static")] } ]
       end)
     + [ { type: "application", "bom-ref": "pkg:generic/inno-setup@\($inno)", name: "Inno Setup", version: $inno,
           purl: "pkg:generic/inno-setup@\($inno)", supplier: {name: "Jordan Russell / Martijn Laan (jrsoftware.org)"},
           scope: "required", licenses: lic("LicenseRef-Inno-Setup"),
           hashes: [{alg: "SHA-256", content: $iscc}],
           externalReferences: [{type: "website", url: "https://jrsoftware.org/isinfo.php"},
                                {type: "license", url: "https://jrsoftware.org/files/is/license.txt"}],
           description: "Installer compiler (ISCC.exe, from the GitHub Windows image) that built opensidian-<ver>-windows-x86_64-unsigned-setup.exe; its Setup.e32 stub and uninstaller are embedded in the setup .exe (not in the raw opensidian.exe). hashes = ISCC.exe.",
           properties: [p("opensidian:bundled"; "installer only (Setup.e32 stub + uninstaller)"),
                        p("opensidian:iscc:sha256"; $iscc), p("opensidian:setup-e32:sha256"; $e32)] } ]
    ) as $c
  | { bomFormat: "CycloneDX", specVersion: "1.6", version: 1,
      metadata: { component: { type: "operating-system", "bom-ref": $os, name: "Microsoft Windows", version: ">= \($winmin)",
                               supplier: ms, licenses: lic("LicenseRef-Microsoft-Windows-Component"),
                               properties: [p("opensidian:os:minimum"; $winmin), p("opensidian:rust:target"; $tgt),
                                            p("opensidian:windows:build-image"; $image),
                                            p("opensidian:windows:msvc-tools"; $msvc),
                                            p("opensidian:windows:exe-sha256"; $exesha),
                                            p("opensidian:windows:exe-imports"; $dlls),
                                            p("opensidian:windows:vcruntime"; $vcrt), p("opensidian:windows:ucrt"; $ucrt),
                                            p("opensidian:windows:authenticode"; "unsigned")] } },
      components: $c,
      dependencies: ([{ref: $os, dependsOn: [$c[]."bom-ref"] | sort}] + [$c[] | {ref: ."bom-ref", dependsOn: []}]) }' > "$t/win.cdx.json"

# 3. merge (same merger as the Linux release SBOM)
mkdir -p "$out"
m=$("$here/sbom-merge.sh" -o "$t/merged" ${ver:+-v "$ver"} "$t/rust.cdx.json" "$vend" "$t/win.cdx.json")
[ -s "$m" ] || die "sbom-merge.sh wrote nothing"
dest="$out/$(basename "$m" .cdx.json)-windows-x86_64.cdx.json"
jq --arg tgt "$TRIPLE" '.metadata.properties = ((.metadata.properties // [])
     + [{name: "opensidian:rust:target", value: $tgt}, {name: "opensidian:windows:binary", value: "x86_64"},
        {name: "opensidian:windows:authenticode", value: "unsigned"}])' "$m" > "$dest"
# the cargo part must be exactly the windows resolve (name@version), every purl once
jq -r '"\(.metadata.component.name)@\(.metadata.component.version)"' "$rust" > "$t/root"
grep -vxF -f "$t/root" "$t/resolved" > "$t/want" || true
jq -r '.components[] | select(.purl // "" | startswith("pkg:cargo/")) | "\(.name)@\(.version)"' "$dest" | sort > "$t/got"
comm -3 "$t/want" "$t/got" > "$t/diff"
[ ! -s "$t/diff" ] || die "cargo components != the $TRIPLE resolve: $(head -5 "$t/diff" | tr "\n\t" "  ")"
jq -e '.bomFormat == "CycloneDX" and .specVersion == "1.6"
       and ([.components[] | select(."bom-ref" == "os:microsoft-webview2-runtime" and .scope == "required")] | length == 1)
       and ([.components[] | select(."bom-ref" | startswith("pkg:generic/inno-setup@"))] | length == 1)
       and ([.components[] | select(.purl // "" | startswith("pkg:cargo/"))] | length > 0)
       and ([.components[] | select(.purl // "" | startswith("pkg:npm/"))] | length > 0)
       and ([.components[] | .purl // empty] | length == (unique | length))' "$dest" >/dev/null \
  || die "merged SBOM failed self-check"
"$here/sbom-validate.sh" "$dest" >&2 || die "sbom-validate.sh refused $dest"
printf '%s\n' "$dest"
