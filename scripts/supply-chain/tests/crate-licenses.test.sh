#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# crate-licenses.sh: a licence file from an upstream repository is used only when its sha256 is recorded.
# No network: `curl` on PATH is a stand-in that serves $t/www; the crate is made here. GREEN: recorded
# hash -> text + "from" in the output. RED, output file untouched: other bytes than recorded, no recorded
# row (the row to add is printed; also when another file of the directory is recorded), recorded file gone
# (404), server error, no table.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
t=$(mktemp -d); trap 'rm -rf "$t"' EXIT
fails=0
ok()  { echo "ok   $*"; }
bad() { echo "FAIL $*"; fails=1; }
sha() { sha256sum "$1" | cut -d' ' -f1; }

commit=0123456789abcdef0123456789abcdef01234567
at=acme/demo/$commit
mkdir -p "$t/bin" "$t/cargo" "$t/www/static.crates.io/crates/demo" "$t/www/raw.githubusercontent.com/$at" "$t/src/demo-1.0.0"
cat > "$t/bin/curl" <<'SH'
#!/usr/bin/env bash
out='' w='' f=0 url=''
while [ $# -gt 0 ]; do case $1 in -o) out=$2; shift ;; -w) w=1; shift ;; --proto|--retry|-m) shift ;; -*f*) f=1 ;; -*) ;; *) url=$1 ;; esac; shift; done
p=$WWW/${url#https://}; code=200
[ -f "$p" ] || code=404
[ ! -f "$p.code" ] || code=$(cat "$p.code")
if [ "$code" = 200 ]; then cp "$p" "$out"; else [ "$f" = 0 ] || exit 22; echo "$code" > "$out"; fi
[ -z "$w" ] || printf %s "$code"
SH
chmod +x "$t/bin/curl"
printf '[package]\nname = "demo"\nversion = "1.0.0"\nlicense = "MIT"\nrepository = "https://github.com/acme/demo"\n' > "$t/src/demo-1.0.0/Cargo.toml"
printf '{"git":{"sha1":"%s"},"path_in_vcs":"crates/demo"}\n' "$commit" > "$t/src/demo-1.0.0/.cargo_vcs_info.json"
crate=$t/www/static.crates.io/crates/demo/demo-1.0.0.crate
tar czf "$crate" -C "$t/src" demo-1.0.0
printf '[[package]]\nname = "demo"\nversion = "1.0.0"\nchecksum = "%s"\n' "$(sha "$crate")" > "$t/Cargo.lock"
lic=$t/www/raw.githubusercontent.com/$at/LICENSE
printf 'The licence of demo\n' > "$lic"
row=$(sha "$lic")$'\t'$at/LICENSE

run() { # run <table> -> rc in $rc, stdout $t/so, stderr $t/se; the old output is "OLD"
  echo OLD > "$t/out.json"; rc=0
  PATH=$t/bin:$PATH WWW=$t/www CARGO_HOME=$t/cargo LOCK=$t/Cargo.lock OUT=$t/out.json UPSTREAM=$1 \
    bash "$here/crate-licenses.sh" --all > "$t/so" 2> "$t/se" || rc=$?
}
red() { # red <name> <table> <text in stderr>
  run "$2"
  if [ "$rc" = 1 ] && [ "$(cat "$t/out.json")" = OLD ] && grep -qF -- "$3" "$t/se"; then ok "$1: rc=1, output untouched"
  else cat "$t/so" "$t/se"; bad "$1: rc=$rc (want 1, untouched output, '$3')"; fi
}

printf '# table\n%s\n' "$row" > "$t/good.tsv"
run "$t/good.tsv"
if [ "$rc" = 0 ] && jq -e --arg f "https://github.com/acme/demo/tree/$commit" '.crates[0].from == $f
    and .crates[0].texts[0].file == "LICENSE" and .texts[.crates[0].texts[0].id] == "The licence of demo\n"' "$t/out.json" >/dev/null
then ok "recorded hash: text used"; else cat "$t/se"; bad "recorded hash: rc=$rc"; fi

printf '# table\n' > "$t/none.tsv"
red "no recorded row" "$t/none.tsv" "no recorded sha256"
if [ "$(cat "$t/so")" = "$row" ]; then ok "no recorded row: prints the row to add"; else cat "$t/so"; bad "no recorded row: row not printed"; fi

# LICENSE is recorded, a second licence file beside it is not: it must not be left out without a word
mit=${lic}-MIT; printf 'The second licence of demo\n' > "$mit"; row2=$(sha "$mit")$'\t'$at/LICENSE-MIT
red "unrecorded file beside a recorded one" "$t/good.tsv" "no recorded sha256"
if [ "$(cat "$t/so")" = "$row2" ]; then ok "unrecorded file beside a recorded one: prints only its row"; else cat "$t/so"; bad "unrecorded file beside a recorded one: row not printed"; fi
printf '%s\n%s\n' "$row" "$row2" > "$t/both.tsv"; run "$t/both.tsv"
if [ "$rc" = 0 ] && [ "$(jq -r '[.crates[0].texts[].file] | join(" ")' "$t/out.json")" = "LICENSE LICENSE-MIT" ]
then ok "both recorded: both texts used"; else cat "$t/se"; bad "both recorded: rc=$rc"; fi
rm "$mit"

printf 'changed\n' >> "$lic"
red "other bytes than recorded" "$t/good.tsv" "differs from the recorded ${row%%$'\t'*}"
echo 500 > "$lic.code"; red "server error" "$t/good.tsv" "HTTP 500"
red "server error, no recorded row" "$t/none.tsv" "HTTP 500"
rm "$lic" "$lic.code"
red "recorded file gone" "$t/good.tsv" "gone upstream"
red "no table" "$t/absent.tsv" "no $t/absent.tsv"

# the committed table: sha256 TAB owner/repo/40-hex commit/path, no path twice
tab=$here/crate-licenses-upstream.tsv
if [ -z "$(grep -vE '^#|^[0-9a-f]{64}'$'\t''[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+/[0-9a-f]{40}/[A-Za-z0-9_./-]+$' "$tab")" ] \
  && [ -z "$(grep -v '^#' "$tab" | cut -f2 | sort | uniq -d)" ]; then ok "committed table: $(grep -vc '^#' "$tab") rows, well-formed"
else bad "committed table: bad or double row"; fi
[ "$fails" = 0 ] && echo "crate-licenses.test: PASS" || { echo "crate-licenses.test: FAIL"; exit 1; }
