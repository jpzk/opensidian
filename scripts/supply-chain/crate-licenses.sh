#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# crate-licenses.sh — licence expression + licence texts of every crates.io package in
# src-tauri/Cargo.lock -> src-tauri/data/licenses/crates.json (#727, Settings > Licenses).
# bash + jq + curl + tar only. Run it after every Cargo.lock change and commit the result:
# src-tauri/build.rs (licenses_gen.rs) refuses to build while a locked crate has no entry.
#
# Why a committed file: the texts live in the .crate archives, not in this repo. A build that read
# them from ~/.cargo would depend on the builder's cache (not reproducible) and break the nix build.
#
# Source of truth: the .crate archive itself, used ONLY after its sha256 equals the checksum in
# Cargo.lock ($CARGO_HOME/registry/cache first, else static.crates.io).
#   license   = [package] license of the archive's Cargo.toml ("A/B" -> "A OR B")
#   texts     = every top-level LICENSE* / LICENCE* / COPYING* / COPYRIGHT* / UNLICENSE* / NOTICE*
#               file (and the license-file), CRLF -> LF, otherwise verbatim
#   no such file in the archive (some workspaces forget it): the same files of the upstream GitHub
#               repository at the commit the archive records (.cargo_vcs_info.json), in the crate's
#               directory, else the repository root; "from" names that commit. Every such file must
#               have a row (sha256 of its bytes) in crate-licenses-upstream.tsv, else the script stops
#               and prints the rows to review and add. A recorded file that differs or is gone stops it too.
#   neither   = rows of crate-licenses-fallback.tsv: another file of the same archive (@FILE), or a
#               locked crate with the same licence expression; a crate with no text at all fails.
#
# Entries whose name, version and checksum did not change are kept, so a bump fetches only the new
# crates; --all rebuilds everything. Output is sorted and has no timestamp.
#
# Usage: scripts/supply-chain/crate-licenses.sh [--all]
# Exit 0 = file written (or already current); 1 = failed, file untouched; 2 = usage.
set -euo pipefail
export LC_ALL=C
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)
lock=${LOCK:-$root/src-tauri/Cargo.lock} out=${OUT:-$root/src-tauri/data/licenses/crates.json}
fb=$here/crate-licenses-fallback.tsv up=${UPSTREAM:-$here/crate-licenses-upstream.tsv}
die() { echo "crate-licenses: $*" >&2; exit 1; }
all=false
case ${1:-} in "") ;; --all) all=true ;; *) echo "usage: crate-licenses.sh [--all]" >&2; exit 2 ;; esac
for c in jq curl tar sha256sum awk; do command -v "$c" >/dev/null || die "missing $c"; done
[ -f "$up" ] || die "no $up"
t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
re='^(licen[sc]e|copying|copyright|unlicense|notice)[^/]*$'
skip='\.(spdx|rs|toml|json|html)$'

# name version checksum of every registry package (a path crate has no source line)
awk '/^\[\[package/{n=v=""} /^name = /{gsub(/"/,"",$3);n=$3} /^version = /{gsub(/"/,"",$3);v=$3}
     /^checksum = /{gsub(/"/,"",$3);print n,v,$3}' "$lock" > "$t/list"
[ -s "$t/list" ] || die "no registry package in $lock"
echo '{"crates":[],"texts":{}}' > "$t/old"
[ "$all" = true ] || [ ! -s "$out" ] || cp "$out" "$t/old"
jq -r '.crates[] | "\(.name) \(.version) \(.checksum)"' "$t/old" > "$t/have"

fetch() { curl -fsSL --proto '=https' --retry 3 -m 120 -o "$1" "$2"; }
crate() {  # crate <name> <version> <sha256> -> $t/c.crate, verified
  local f
  for f in "${CARGO_HOME:-$HOME/.cargo}"/registry/cache/*/"$1-$2.crate"; do
    [ -f "$f" ] && echo "$3  $f" | sha256sum -c --status && { cp "$f" "$t/c.crate"; return; }
  done
  fetch "$t/c.crate" "https://static.crates.io/crates/$1/$1-$2.crate" || die "$1 $2: download failed"
  echo "$3  $t/c.crate" | sha256sum -c --status || die "$1 $2: sha256 differs from Cargo.lock"
}
tomlkey() { awk -v k="$1" '/^\[/{p=($0=="[package]")} p && index($0,k" = \"")==1 {s=substr($0,length(k)+5); sub(/"[ \t]*$/,"",s); print s; exit}' "$t/Cargo.toml"; }
add() {  # add <file name> <path>: one licence text -> $t/files (tsv) + $t/texts/<id>
  local id
  sed 's/\r$//' "$2" > "$t/txt"; [ -s "$t/txt" ] || return 0
  id=$(sha256sum "$t/txt" | cut -c1-16)
  cp "$t/txt" "$t/texts/$id"; printf '%s\t%s\n' "$1" "$id" >> "$t/files"
}
get() {  # get <path under raw.githubusercontent.com> -> $t/raw + $got (its sha256); 1 = no such file (404)
  local code
  code=$(curl -sSL --proto '=https' --retry 3 -m 60 -o "$t/raw" -w '%{http_code}' "https://raw.githubusercontent.com/$1") || die "$1: download failed"
  [ "$code" != 404 ] || return 1
  [ "$code" = 200 ] || die "$1: HTTP $code"
  got=$(sha256sum "$t/raw" | cut -d' ' -f1)
}
upstream() {  # upstream <repository url> <archive top dir>: licence files at the recorded commit; sets $from
  local slug sha dir p d want path at
  slug=$(sed -nE 's#^https?://github\.com/([A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+).*#\1#p' <<<"$1"); slug=${slug%.git}
  [ -n "$slug" ] || return 0
  tar xzOf "$t/c.crate" "$2/.cargo_vcs_info.json" > "$t/vcs" 2>/dev/null || return 0
  sha=$(jq -r '.git.sha1 // ""' "$t/vcs"); dir=$(jq -r '.path_in_vcs // ""' "$t/vcs")
  [[ $sha =~ ^[0-9a-f]{40}$ ]] && [[ $dir != *..* ]] || return 0
  for d in "$dir" ""; do
    at=$slug/$sha/${d:+$d/}
    # recorded: exactly the recorded files, each equal to its sha256
    awk -F'\t' -v a="$at" '!/^#/ && index($2,a)==1 && substr($2,length(a)+1) !~ /\// {print $1 "\t" $2}' "$up" > "$t/rows"
    while IFS=$'\t' read -r want path; do
      get "$path" || die "$path: recorded in $(basename "$up"), but gone upstream"
      [ "$got" = "$want" ] || die "$path: sha256 $got differs from the recorded $want"
      add "${path##*/}" "$t/raw"
    done < "$t/rows"
    # not recorded: look which other files exist, print their hashes, use none of them
    : > "$t/more"
    for p in LICENSE LICENSE.md LICENSE.txt LICENSE-MIT LICENSE-MIT.md LICENSE-MIT.txt LICENSE-APACHE LICENSE-APACHE.md \
             LICENSE-APACHE.txt LICENSE-APACHE-2.0 LICENSE-ZLIB LICENSE-ZLIB.md LICENSE-ZLIB.txt COPYRIGHT COPYING NOTICE; do
      cut -f2 "$t/rows" | grep -xF -- "$at$p" >/dev/null && continue
      if get "$at$p"; then printf '%s\t%s\n' "$got" "$at$p" >> "$t/more"; fi
    done
    [ ! -s "$t/more" ] || { cat "$t/more" >> "$t/unrec"; return 0; }
    [ -s "$t/files" ] && { from="https://github.com/$slug/tree/$sha${d:+/$d}"; return 0; }
  done
  return 0
}

mkdir -p "$t/texts" "$(dirname "$out")"
: > "$t/new"; : > "$t/unrec"; n=0
while read -r name ver sum; do
  grep -qxF "$name $ver $sum" "$t/have" && continue
  n=$((n+1)); crate "$name" "$ver" "$sum"
  top=$name-$ver; from=; : > "$t/files"
  tar xzOf "$t/c.crate" "$top/Cargo.toml" > "$t/Cargo.toml"
  lic=$(tomlkey license); lf=$(tomlkey license-file); repo=$(tomlkey repository); lf=${lf#./}
  tar tzf "$t/c.crate" | awk -v p="$top/" 'index($0,p)==1 {print substr($0,length(p)+1)}' > "$t/names"
  { grep -iE "$re" "$t/names" | grep -viE "$skip" || true; [ -z "$lf" ] || grep -xF -- "$lf" "$t/names" || true; } | sort -u > "$t/lic"
  while IFS= read -r p; do tar xzOf "$t/c.crate" "$top/$p" > "$t/raw"; add "$p" "$t/raw"; done < "$t/lic"
  [ -s "$t/files" ] || upstream "$repo" "$top"
  own=$(awk -F'\t' -v n="$name" '$1==n && $2 ~ /^@/ {print substr($2,2)}' "$fb")
  if [ ! -s "$t/files" ] && [ -n "$own" ]; then tar xzOf "$t/c.crate" "$top/$own" > "$t/raw" || die "$name $ver: no $own"; add "$own" "$t/raw"; fi
  [ -n "$lic" ] || { [ -n "$lf" ] && lic="See license text" || die "$name $ver: no license in Cargo.toml"; }
  jq -cn --arg n "$name" --arg v "$ver" --arg c "$sum" --arg l "$lic" --arg f "$from" --rawfile files "$t/files" '
    { name: $n, version: $v, checksum: $c, license: ($l | gsub("\\s*/\\s*"; " OR ")) }
    + (if $f == "" then {} else { from: $f } end)
    + { texts: [ $files | split("\n")[] | select(. != "") | split("\t") | { file: .[0], id: .[1] } ] }' >> "$t/new"
  echo "crate-licenses: $name $ver: $lic ($(wc -l < "$t/files") texts)${from:+ from $from}" >&2
done < "$t/list"
[ ! -s "$t/unrec" ] || { awk '!s[$0]++' "$t/unrec"; die "the upstream files above have no recorded sha256: review them, then add these rows to $up"; }

: > "$t/newtexts"
for f in "$t/texts"/*; do [ -f "$f" ] || continue; jq -cn --arg i "$(basename "$f")" --rawfile s "$f" '{($i): $s}' >> "$t/newtexts"; done
grep -v "^#" "$fb" > "$t/fb" || true
jq -n --slurpfile old "$t/old" --slurpfile new "$t/new" --slurpfile nt "$t/newtexts" --rawfile list "$t/list" --rawfile fb "$t/fb" '
  ([ $list | split("\n")[] | select(. != "") ] | map({ key: ., value: true }) | from_entries) as $want
  | [ $old[0].crates[], $new[] ] | map(select($want["\(.name) \(.version) \(.checksum)"]))
  | . as $c
  | ([ $fb | split("\n")[] | select(. != "") | split("\t") | { key: .[0], value: .[1] } ] | from_entries) as $sib
  | map(if (.texts | length) > 0 then . else . as $e
        | ([ $c[] | select(.name == $sib[$e.name] and .license == $e.license and (.texts | length) > 0) ] | last) as $s
        | if $s == null then . else $e + { from: "\($s.name) \($s.version)", texts: $s.texts } end end)
  | sort_by(.name, .version) | . as $crates
  | ($old[0].texts + ($nt | add // {})) as $texts
  | ([ .[].texts[].id ] | unique) as $ids
  | { "$comment": "generated by scripts/supply-chain/crate-licenses.sh from the .crate archives pinned in Cargo.lock; do not edit",
      crates: $crates, texts: ($ids | map({ key: ., value: $texts[.] }) | from_entries) }' > "$t/out"
jq -r '.crates[] | select((.texts | length) == 0) | "\(.name) \(.version) (\(.license))"' "$t/out" > "$t/none"
[ ! -s "$t/none" ] || { cat "$t/none" >&2; die "no licence text found for the crates above: add a row to $fb"; }
jq -e --rawfile list "$t/list" '(.crates | length) == ([ $list | split("\n")[] | select(. != "") ] | length)
  and ([ .texts[] | type == "string" and length > 0 ] | all)' "$t/out" >/dev/null || die "self-check failed"
if [ -f "$out" ] && [ "$(sha256sum < "$t/out")" = "$(sha256sum < "$out")" ]; then echo "crate-licenses: current ($(wc -l < "$t/list") crates)" >&2; exit 0; fi
cp "$t/out" "$out"
echo "crate-licenses: wrote $out ($(wc -l < "$t/list") crates, $n fetched, $(jq '.texts | length' "$out") texts, $(stat -c %s "$out") bytes)" >&2
