#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# vendor-verify.sh — prove ui/vendor/vendor.lock.json against the vendored BYTES and the npm
# registry (issue #188). bash + jq + curl + coreutils + tar only; no npm, no node.
#
# Source of truth: ui/vendor/vendor.lock.json. VENDOR.md files are prose and are NEVER read here.
# For every library in the lock:
#   a) GET <registry>/<name>: the record of <version> (.version, .dist.integrity, .dist.tarball) must
#      equal the lock, field by field AND as a sha256 of its canonical JSON (#189 pin-check: fetch);
#   b) download the lock's tarball URL, its sha512 must equal the lock integrity; extract with tar;
#      every vendored file's sha256 must equal the lock sha256 AND the file at tarball_path
#      (local_header_lines=N: the vendored file is N lines of our own header + the upstream bytes;
#      the whole file must also equal vendored_sha256; concat=[tarball paths] + concat_separator: the
#      vendored file is exactly those tarball files in that order, each followed by the separator,
#      rebuilt from the tarball here — prism-components.js, #186;
#      source=<URL>: a file the npm tarball does not ship, e.g. fluent/LICENSE — the URL must be
#      https://raw.githubusercontent.com/<owner>/<repo>/<40-hex commit>/<path> (immutable: no branch or
#      tag ref), it is fetched once with https only and no redirects followed, and its sha256 must
#      equal the lock sha256 AND the vendored file; a source entry has no tarball_path/concat);
#   c) every embedded_version rule (ERE in the file's bytes) must match and yield exactly the lock
#      version (pdfjsVersion, moment header + .version, MathJax VERSION; prism has none);
#   d) every file under ui/vendor must be a lock file, a bundle, or listed in allowed_unlocked
#      (exact paths); symlinks are refused; any VENDOR.md (retired prose notes) is an error;
#   e) lock published == registry time[version], and published is >= 42 days (six weeks) before
#      added (the date the bytes landed in git), unless the lock carries an age_exemption for a security
#      fix (reason "security-fix", the GHSA/CVE ids it fixes, who approved it; see age_exempt_ok), or an
#      operator waiver (reason "operator-waiver" + who approved it) that still needs >= 7 days
#      (age_waiver_ok; for a bundle, one age_exemption on the bundle covers its package-lock entries).
# For every bundle (CodeMirror cm6.js, an esbuild bundle no upstream file matches): the bundle
#   sha256 must equal the lock, its committed package-lock.json must exist, its non-dev packages
#   must be exactly the lock's bundles[].packages (name, version, integrity), every package must
#   have version/integrity/resolved equal to the registry's version/dist.integrity/dist.tarball,
#   and every shipped package's publish date must match the registry and obey the six-week rule.
#   bundles[].files[] (codemirror/LICENSE, the excalidraw font LICENSEs and fonts/**/*.woff2 at tag v0.18.1)
#   take only the commit-pinned source form above.
#   bundles[].assets[] (excalidraw.css, generated THIRD-PARTY.md, fonts/Excalifont/LICENSE): files with no upstream
#   source; each is locked by its exact sha256 and counts as covered.
#   allowed_unlocked may not cover a bundle's shipped tree: an entry under a bundle's directory must lie
#   in its build directory (the package_lock's directory: recipe inputs), so a shipped file next to a bundle
#   (an asset or a font) that loses its sha256/source lock is uncovered and fails, never silently allowed.
#
# Exit 0 = all proven; 1 = any mismatch (all problems are listed); 2 = usage.
# Usage: scripts/supply-chain/vendor-verify.sh
#   VENDOR_DIR=<dir>   vendored tree (default ui/vendor); LOCK=<file> (default $VENDOR_DIR/vendor.lock.json)
#   NPM_REGISTRY=<url> (default https://registry.npmjs.org)
set -euo pipefail
export LC_ALL=C

root=$(cd "$(dirname "$0")/../.." && pwd)
vd=${VENDOR_DIR:-$root/ui/vendor}
lock=${LOCK:-$vd/vendor.lock.json}
reg=${NPM_REGISTRY:-https://registry.npmjs.org}
for t in jq curl tar sha256sum sha512sum base64 od comm date; do
  command -v "$t" >/dev/null || { echo "vendor-verify: $t required" >&2; exit 2; }
done
[ -d "$vd" ] || { echo "vendor-verify: no such dir: $vd" >&2; exit 2; }
[ -f "$lock" ] || { echo "vendor-verify: no lock: $lock" >&2; exit 1; }

nerr=0
err() { echo "vendor-verify: FAIL $*" >&2; nerr=$((nerr + 1)); }
ok() { echo "vendor-verify: ok   $*"; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
covered=$work/covered; : >"$covered"

sha256() { sha256sum "$1" | cut -d' ' -f1; }
# "sha512-<base64>" -> lowercase hex ("" if malformed)
sri_hex() {
  case $1 in sha512-*) ;; *) return 0 ;; esac
  printf '%s' "${1#sha512-}" | base64 -d 2>/dev/null | od -An -v -tx1 | tr -d ' \n'
}
purl_of() { local n=$1; printf 'pkg:npm/%s@%s' "${n/#@/%40}" "$2"; }
# the pinned registry record of one version: canonical JSON of {version, integrity, tarball}
#   rec VERSION INTEGRITY TARBALL -> stdout (one line); pin_of ... -> its sha256
rec() { jq -cnS --arg v "$1" --arg i "$2" --arg t "$3" '{version: $v, integrity: $i, tarball: $t}'; }
pin_of() { rec "$@" | sha256sum | cut -d' ' -f1; }
# registry packument -> $work/meta.json = versions[v] + {time: time[v]} (fails if v is absent).
#   meta NAME VERSION PIN: PIN = sha256 of the lock's record (pin_of). The packument itself is a
#   mutable index (new versions, dist-tags), so it cannot be hash-pinned as a whole; the record
#   it serves for VERSION is: its canonical {version, integrity, tarball} must hash to PIN, else
#   FAIL (#189). The field checks of the callers still run and name the field that differs.
meta() {
  curl -4 -fsS --retry 3 -m 120 "$reg/$1" -o "$work/pack.json" &&
    jq -e --arg v "$2" '.versions[$v] as $d | select($d != null) | $d + {time: .time[$v]}' \
      "$work/pack.json" >"$work/meta.json" || return 1
  rec "$(jq -r .version "$work/meta.json")" "$(jq -r .dist.integrity "$work/meta.json")" "$(jq -r .dist.tarball "$work/meta.json")" >"$work/meta.rec"
  echo "$3  $work/meta.rec" | sha256sum -c --status - || err "$1@$2: registry record $(cat "$work/meta.rec") != lock pin sha256 $3"
}
# whole days from the date of ISO timestamp $1 to the date of $2
days() { echo $((($(date -ud "${2:0:10}" +%s) - $(date -ud "${1:0:10}" +%s)) / 86400)); }
MINDAYS=42 # six-week rule
# age_exempt_ok <library json>: the ONLY way past the six-week rule is a security fix, written down in
# the lock as age_exemption = {reason: "security-fix", advisories: ["GHSA-…"|"CVE-…", …] (non-empty,
# each the advisory the bump fixes), approved: "<who + date>"} and nothing else. Hashes, registry
# integrity and publish date are still proven exactly as for every other library.
age_exempt_ok() {
  jq -e '.age_exemption | type == "object" and (keys == ["advisories", "approved", "reason"])
    and .reason == "security-fix" and (.approved | type == "string" and length > 0)
    and (.advisories | type == "array" and length > 0
         and all(.[]; type == "string" and test("^(GHSA(-[23456789cfghjmpqrvwx]{4}){3}|CVE-[0-9]{4}-[0-9]{4,})$")))' <<<"$1" >/dev/null
}
# age_waiver_ok <library|bundle json>: operator waiver of the six-week rule (operator decision 2026-12-04:
# versions younger than six weeks MAY be used). Shape: age_exemption = {reason: "operator-waiver",
# approved: "<who + date>"} and nothing else. It never goes below MINDAYS_WAIVER: a release must still be
# >= 7 days old on the day it is added. Hashes, registry integrity and publish date are proven exactly as
# for every other library.
MINDAYS_WAIVER=7
age_waiver_ok() {
  jq -e '.age_exemption | type == "object" and (keys == ["approved", "reason"])
    and .reason == "operator-waiver" and (.approved | type == "string" and length > 0)' <<<"$1" >/dev/null
}
# a files[] "source" URL must be an immutable, commit-addressed raw file: https, one fixed host,
# /<owner>/<repo>/<40-hex commit sha>/<path> (no branch or tag refs, no query, no '..', no userinfo)
SRC_HOST=raw.githubusercontent.com
source_ok() {
  case $1 in *..* | *'?'* | *'#'* | *'@'* | *%*) return 1 ;; esac
  printf '%s' "$1" | grep -Eqx "https://${SRC_HOST//./\\.}/[A-Za-z0-9._-]+/[A-Za-z0-9._-]+/[0-9a-f]{40}/[A-Za-z0-9._/-]+"
}
# check_source <id> <files[] entry json> <tag>: a commit-pinned upstream file (fluent/LICENSE,
# codemirror/LICENSE). Fetched once, https only, no redirects followed; its sha256 must equal the
# lock AND the vendored bytes. Returns 0 even on mismatch (errors are counted by err).
check_source() {
  local id=$1 F=$2 tag=$3 p s src sf up
  p=$(jq -r .path <<<"$F"); s=$(jq -r .sha256 <<<"$F"); src=$(jq -r .source <<<"$F")
  jq -e 'has("tarball_path") or has("concat") | not' <<<"$F" >/dev/null \
    || { err "$id: $p: a source entry must not also have tarball_path/concat"; return 0; }
  printf '%s' "$s" | grep -Eqx '[0-9a-f]{64}' || { err "$id: $p: lock sha256 '$s' is not 64 hex"; return 0; }
  source_ok "$src" || { err "$id: $p: source '$src' is not https://$SRC_HOST/<owner>/<repo>/<40-hex commit>/<path>"; return 0; }
  [ -f "$vd/$p" ] && [ ! -L "$vd/$p" ] || { err "$id: vendored file $p missing"; return 0; }
  sf=$work/src.$tag
  if ! curl -4 -fsS --proto =https --max-redirs 0 --retry 3 -m 120 "$src" -o "$sf"; then err "$id: $p: download $src failed"; return 0; fi
  up=$(sha256sum "$sf" | cut -d' ' -f1)
  [ "$up" = "$s" ] || err "$id: lock sha256 of $p ($s) != source $src ($up)"
  [ "$(sha256 "$vd/$p")" = "$up" ] || err "$id: $p differs from source $src"
}

jq -e '.lockfileVersion == 1 and (.libraries|type=="array") and (.bundles|type=="array")
       and (.allowed_unlocked|type=="array")' "$lock" >/dev/null \
  || { echo "vendor-verify: FAIL $lock: not a lockfileVersion 1 vendor lock" >&2; exit 1; }

nlib=$(jq '.libraries|length' "$lock")
for ((i = 0; i < nlib; i++)); do
  L=$(jq -c ".libraries[$i]" "$lock")
  name=$(jq -r .name <<<"$L"); ver=$(jq -r .version <<<"$L")
  integ=$(jq -r .integrity <<<"$L"); url=$(jq -r .tarball <<<"$L")
  id="$name@$ver"; bad=$nerr
  [ "$(jq -r .purl <<<"$L")" = "$(purl_of "$name" "$ver")" ] || err "$id: purl $(jq -r .purl <<<"$L") != $(purl_of "$name" "$ver")"
  want=$(sri_hex "$integ"); [ ${#want} -eq 128 ] || err "$id: lock integrity is not a sha512 SRI"

  # a) registry metadata
  if meta "$name" "$ver" "$(pin_of "$ver" "$integ" "$url")"; then
    rv=$(jq -r .version "$work/meta.json"); ri=$(jq -r .dist.integrity "$work/meta.json"); rt=$(jq -r .dist.tarball "$work/meta.json")
    [ "$rv" = "$ver" ] || err "$id: registry version is $rv"
    [ "$ri" = "$integ" ] || err "$id: registry dist.integrity $ri != lock $integ"
    [ "$rt" = "$url" ] || err "$id: registry dist.tarball $rt != lock $url"
    # e) publish date == registry time[version], and >= 6 weeks before the bytes were added
    rtime=$(jq -r '.time // ""' "$work/meta.json"); pub=$(jq -r '.published // ""' <<<"$L"); add=$(jq -r '.added // ""' <<<"$L")
    [ -n "$pub" ] && [ "$pub" = "$rtime" ] || err "$id: lock published '$pub' != registry time[$ver] '$rtime'"
    if [ -n "$pub" ] && [ -n "$add" ] && d=$(days "$pub" "$add" 2>/dev/null); then
      if [ "$d" -ge "$MINDAYS" ]; then :
      elif age_exempt_ok "$L"; then
        ok "$id: published $pub only $d day(s) before added $add: six-week rule waived for a security fix ($(jq -r '.age_exemption.advisories | join(", ")' <<<"$L"))"
      elif age_waiver_ok "$L" && [ "$d" -ge "$MINDAYS_WAIVER" ]; then
        ok "$id: published $pub $d day(s) before added $add: six-week rule waived by operator ($(jq -r '.age_exemption.approved' <<<"$L")), >= $MINDAYS_WAIVER days"
      else err "$id: published $pub only $d day(s) before added $add (six-week rule: >= $MINDAYS; a security fix or an operator waiver (>= $MINDAYS_WAIVER days) needs a well-formed age_exemption)"; fi
    else err "$id: lock needs published + added dates"; fi
  else
    err "$id: no version $ver in registry packument $reg/$name"
  fi

  # b) tarball bytes
  tgz=$work/lib$i.tgz; x=$work/lib$i
  if ! curl -4 -fsS --retry 3 -m 300 "$url" -o "$tgz"; then err "$id: download $url failed"; continue; fi
  got=$(sha512sum "$tgz" | cut -d' ' -f1)
  if [ "$got" != "$want" ]; then err "$id: tarball sha512 $got != lock integrity"; continue; fi
  mkdir -p "$x"; tar -xzf "$tgz" -C "$x" --no-same-owner --no-same-permissions || { err "$id: tar failed"; continue; }
  nf=$(jq '.files|length' <<<"$L")
  for ((j = 0; j < nf; j++)); do
    F=$(jq -c ".files[$j]" <<<"$L")
    p=$(jq -r .path <<<"$F"); tp=$(jq -r .tarball_path <<<"$F"); s=$(jq -r .sha256 <<<"$F")
    hl=$(jq -r '.local_header_lines // 0' <<<"$F")
    printf '%s\n' "$p" >>"$covered"
    if jq -e 'has("source")' <<<"$F" >/dev/null; then
      # a file the npm tarball does not ship (fluent/LICENSE): pinned to an upstream commit URL
      check_source "$id" "$F" "lib$i.$j"
      continue
    fi
    if jq -e 'has("concat")' <<<"$F" >/dev/null; then
      # a derived file: the exact concatenation of tarball files (in lock order), each followed by
      # concat_separator; rebuilt here from the tarball, it must equal the lock sha256 and the vendored bytes
      [ -f "$vd/$p" ] && [ ! -L "$vd/$p" ] || { err "$id: vendored file $p missing"; continue; }
      jq -e '(.concat|type=="array") and (.concat|length>0) and (.concat_separator|type=="string")' <<<"$F" >/dev/null \
        || { err "$id: $p: concat needs a non-empty array + a concat_separator string"; continue; }
      jq -j '.concat_separator' <<<"$F" >"$work/sep"; : >"$work/cat"; cbad=0
      while IFS= read -r cp; do
        case $cp in /* | *..* | "") err "$id: $p: unsafe concat path '$cp'"; cbad=1; break ;; esac
        [ -f "$x/$cp" ] && [ ! -L "$x/$cp" ] || { err "$id: $p: concat part $cp not in tarball"; cbad=1; break; }
        cat "$x/$cp" "$work/sep" >>"$work/cat"
      done <<EOF_CAT
$(jq -r '.concat[]' <<<"$F")
EOF_CAT
      [ "$cbad" = 0 ] || continue
      up=$(sha256 "$work/cat")
      [ "$up" = "$s" ] || err "$id: lock sha256 of $p ($s) != concatenation of $(jq '.concat|length' <<<"$F") tarball files ($up)"
      [ "$(sha256 "$vd/$p")" = "$up" ] || err "$id: $p differs from the concatenation of its tarball files"
      continue
    fi
    case $tp in /* | *..*) err "$id: unsafe tarball_path $tp"; continue ;; esac
    [ -f "$vd/$p" ] && [ ! -L "$vd/$p" ] || { err "$id: vendored file $p missing"; continue; }
    [ -f "$x/$tp" ] || { err "$id: $tp not in tarball"; continue; }
    up=$(sha256 "$x/$tp")
    [ "$up" = "$s" ] || err "$id: lock sha256 of $tp ($s) != tarball ($up)"
    if [ "$hl" -gt 0 ]; then
      body=$(tail -n +"$((hl + 1))" "$vd/$p" | sha256sum | cut -d' ' -f1)
      [ "$body" = "$up" ] || err "$id: $p (after $hl header lines) differs from tarball $tp"
      [ "$(sha256 "$vd/$p")" = "$(jq -r .vendored_sha256 <<<"$F")" ] || err "$id: $p != lock vendored_sha256"
    else
      [ "$(sha256 "$vd/$p")" = "$up" ] || err "$id: $p differs from tarball $tp"
    fi
  done

  # c) embedded version strings
  nr=$(jq '.embedded_version|length' <<<"$L")
  for ((j = 0; j < nr; j++)); do
    p=$(jq -r ".embedded_version[$j].path" <<<"$L"); re=$(jq -r ".embedded_version[$j].regex" <<<"$L")
    [ -f "$vd/$p" ] || { err "$id: embedded_version file $p missing"; continue; }
    vs=$(grep -oE -- "$re" "$vd/$p" | grep -oE '[0-9]+(\.[0-9]+)+' | sort -u | tr '\n' ' ' || true)
    [ "$vs" = "$ver " ] || err "$id: $p embeds version '${vs% }' (rule /$re/), lock says $ver"
  done
  [ "$bad" = "$nerr" ] && ok "$id: registry, tarball sha512, $nf file(s), $nr version string(s)"
done

nb=$(jq '.bundles|length' "$lock")
for ((i = 0; i < nb; i++)); do
  B=$(jq -c ".bundles[$i]" "$lock")
  bn=$(jq -r .name <<<"$B"); p=$(jq -r .path <<<"$B"); pl=$(jq -r .package_lock <<<"$B")
  printf '%s\n' "$p" >>"$covered"
  if [ -f "$vd/$p" ] && [ ! -L "$vd/$p" ]; then
    [ "$(sha256 "$vd/$p")" = "$(jq -r .sha256 <<<"$B")" ] || err "bundle $bn: $p sha256 != lock"
  else err "bundle $bn: $p missing"; fi
  [ -f "$vd/$pl" ] || { err "bundle $bn: package-lock $pl missing"; continue; }
  jq -e '.lockfileVersion >= 2 and (.packages|type=="object")' "$vd/$pl" >/dev/null || { err "bundle $bn: $pl not a v2/v3 package-lock"; continue; }
  badd=$(jq -r '.added // ""' <<<"$B")
  bad=$nerr
  # bundles[].files[]: files next to the bundle (codemirror/LICENSE). A bundle has no tarball, so
  # only the commit-pinned "source" form is accepted.
  nbf=$(jq '.files // [] | length' <<<"$B")
  for ((j = 0; j < nbf; j++)); do
    F=$(jq -c ".files[$j]" <<<"$B")
    printf '%s\n' "$(jq -r .path <<<"$F")" >>"$covered"
    jq -e 'has("source")' <<<"$F" >/dev/null || { err "bundle $bn: files[$j] $(jq -r .path <<<"$F"): a bundle file needs a commit-pinned source"; continue; }
    check_source "bundle $bn" "$F" "bundle$i.$j"
  done
  # bundles[].assets[]: files shipped next to the bundle (excalidraw/excalidraw.css, THIRD-PARTY.md,
  # fonts/Excalifont/LICENSE): copied/generated by the recipe, no commit-pinned source
  # exists for them, so each one is locked by its exact sha256 (a missing or changed byte fails).
  na=0
  while IFS=$'\t' read -r ap ah; do
    [ -n "$ap" ] || continue
    na=$((na + 1)); printf '%s\n' "$ap" >>"$covered"
    [[ "$ah" =~ ^[0-9a-f]{64}$ ]] || { err "bundle $bn: asset $ap has no sha256"; continue; }
    if [ -f "$vd/$ap" ] && [ ! -L "$vd/$ap" ]; then
      [ "$(sha256 "$vd/$ap")" = "$ah" ] || err "bundle $bn: asset $ap sha256 != lock"
    else err "bundle $bn: asset $ap missing"; fi
  done <<EOF_AS
$(jq -r '.assets // [] | .[] | "\(.path)\t\(.sha256 // "")"' <<<"$B")
EOF_AS
  # the lock's bundled-package list must be exactly the package-lock's non-dev packages
  plset=$(jq -r '.packages|to_entries[]|select(.key!="" and (.value.dev|not))|"\(.key|sub("^.*node_modules/";"")) \(.value.version) \(.value.integrity)"' "$vd/$pl" | sort -u) # one entry per name+version+integrity: npm may nest the same package at several paths
  lkset=$(jq -r '.packages[]?|"\(.name) \(.version) \(.integrity)"' <<<"$B" | sort)
  if [ "$plset" != "$lkset" ]; then # temp files, not <(...): some sandboxes have no /dev/fd
    printf '%s\n' "$plset" >"$work/pl.set"; printf '%s\n' "$lkset" >"$work/lk.set"
    err "bundle $bn: lock packages != $pl non-dev packages: only-lock=[$(comm -23 "$work/lk.set" "$work/pl.set" | tr '\n' ';')] only-package-lock=[$(comm -13 "$work/lk.set" "$work/pl.set" | tr '\n' ';')]"
  fi
  n=0
  while read -r key pv pi pr pd; do
    pn=${key##*node_modules/}; n=$((n + 1))
    if ! meta "$pn" "$pv" "$(pin_of "$pv" "$pi" "$pr")"; then err "bundle $bn: $pn@$pv not in registry"; continue; fi
    [ "$(jq -r .dist.integrity "$work/meta.json")" = "$pi" ] || err "bundle $bn: $pn@$pv integrity != registry"
    [ "$(jq -r .dist.tarball "$work/meta.json")" = "$pr" ] || err "bundle $bn: $pn@$pv resolved != registry dist.tarball"
    rtime=$(jq -r '.time // ""' "$work/meta.json")
    if [ "$pd" = true ]; then # build tool (esbuild): integrity only, never shipped
      continue
    fi
    lpub=$(jq -r --arg n "$pn" --arg v "$pv" '.packages[]?|select(.name==$n and .version==$v)|.published' <<<"$B") # name+version: a bundle may ship two versions of one package
    [ "$lpub" = "${rtime:0:10}" ] || err "bundle $bn: $pn@$pv lock published '$lpub' != registry ${rtime:0:10}"
    if d=$(days "$rtime" "$badd"); then
      [ "$d" -ge "$MINDAYS" ] || { age_waiver_ok "$B" && [ "$d" -ge "$MINDAYS_WAIVER" ]; } \
        || err "bundle $bn: $pn@$pv published $rtime, $d day(s) before added $badd (>= $MINDAYS, or >= $MINDAYS_WAIVER with an operator-waiver age_exemption on the bundle)"
    else err "bundle $bn: $pn@$pv: bad dates published '$rtime' added '$badd'"; fi
  done <<EOF_PL
$(jq -r '.packages | to_entries[] | select(.key != "") | "\(.key) \(.value.version) \(.value.integrity) \(.value.resolved) \(.value.dev // false)"' "$vd/$pl")
EOF_PL
  [ "$bad" = "$nerr" ] && ok "bundle $bn: $p sha256, $nbf file(s), $na asset(s), $n package-lock entries match the registry"
done

# d) the prose notes were retired for vendor.lock.json (#188): one coming back is an error by itself
while IFS= read -r f; do
  [ -n "$f" ] && err "${f#"$vd"/}: VENDOR.md was retired, record facts in vendor.lock.json"
done <<EOF_MD
$(find "$vd" -iname 'VENDOR.md')
EOF_MD

# d) coverage: nothing under ui/vendor escapes the lock
jq -r '.allowed_unlocked[]' "$lock" >>"$covered"
# a bundle's shipped files (bundle, files[], assets[]) are covered only by their own sha256/source lock:
# allowed_unlocked may name a path under a bundle's directory only inside that bundle's build directory
bu=$(jq -r '.allowed_unlocked as $u | .bundles[] | .name as $n | (.path|sub("/[^/]*$";"")) as $d
  | (.package_lock|sub("/[^/]*$";"")) as $b | $u[] | select(startswith($d + "/") and (startswith($b + "/")|not))
  | "\($n)\t\($d)\t\($b)\t\(.)"' "$lock") || { err "allowed_unlocked vs bundle directories: cannot evaluate the lock"; bu=; }
while IFS=$'\t' read -r bn bd bb u; do
  [ -n "$u" ] || continue
  err "bundle $bn: allowed_unlocked $u lies in the bundle's shipped tree $bd/ (outside $bb/): a shipped file needs a sha256 (assets[]) or source (files[]) lock"
done <<EOF_BU
$bu
EOF_BU
unl=0
while IFS= read -r f; do
  [ -n "$f" ] || continue
  rel=${f#"$vd"/}
  if [ -L "$f" ]; then err "symlink in vendor tree: $rel"; unl=1; continue; fi
  grep -qxF -- "$rel" "$covered" || { err "$rel is not covered by vendor.lock.json"; unl=1; }
done <<EOF_FILES
$(find "$vd" \( -type f -o -type l \) | sort)
EOF_FILES
[ "$unl" = 0 ] && ok "coverage: every file under $(basename "$vd") is locked or explicitly allowed"

if [ "$nerr" != 0 ]; then echo "vendor-verify: FAILED ($nerr problem(s))" >&2; exit 1; fi
echo "vendor-verify: PASS ($nlib libraries, $nb bundle(s))"
