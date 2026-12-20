#!/bin/bash
# bases_sync_corpus.sh SRC_GIT_DIR REF CORPUS_SUBDIR GEN_SUBDIR — copy the Bases
# conformance corpus out of the maintainer's private observation repo into
# src-tauri/tests/bases_corpus/ and SCRUB it for the public tree.
#   CORPUS_SUBDIR = the corpus directory inside that repo (cases/, INDEX.tsv,
#   DIFF-1.15.0.tsv); GEN_SUBDIR = the directory holding the fixture
#   generators mkvault.sh + mkfx.sh. Paths are arguments on purpose: the
#   private repo layout is not part of the public tree.
# Scrub:
#   * .meta: only the observation keys the runner reads are kept
#     (count tz case note notes columns write); provenance lines are dropped.
#   * .base: internal run/goal labels in comments are rewritten (same line
#     count, so YAML positions do not move); everything else byte-for-byte.
#   * INDEX.tsv: the `findings` column is dropped; DIFF-1.15.0.tsv: the
#     `finding` and `evidence` columns are dropped.
#   * .expected.* / .written.base are copied byte-for-byte (our own black-box
#     observations of the stock app's output).
# Then SOURCE is rewritten: the source commit + one "sha256  path" line per
# copied file. Test bases_src_sha256_list (tests/bases_corpus.rs) recomputes it.
set -eu
G=${1:?source git dir}; REF=${2:?ref}; CS=${3:?corpus subdir}; GS=${4:?generator subdir}
OUT=$(cd "$(dirname "$0")" && pwd)/bases_corpus
C=$(git -C "$G" rev-parse "$REF^{commit}")
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
git -C "$G" archive "$C" "$CS" | tar -C "$T" -x
S=$T/$CS
rm -rf "$OUT/cases"; mkdir -p "$OUT/cases"
for f in "$S"/cases/*; do
  b=${f##*/}
  case $b in
    *.meta) grep -E '^(count|tz|case|note|notes|columns|write):' "$f" > "$OUT/cases/$b" || true ;;
    *.base) sed -E -e 's/ \(bases-f[a-z]{2}\)//' -e 's/\(bases-f[a-z]{2}, /(/' -e 's/\(bases-f[a-z]{2} /(/' \
                   -e '/^#/s/^# bases-f[a-z]{2} /# /' -e '/^#/s/ ?fuzz//g' -e 's/bases-f[a-z]{2} ?//g' "$f" > "$OUT/cases/$b" ;;
    *) cp "$f" "$OUT/cases/$b" ;;
  esac
done
awk -F'\t' -v OFS='\t' '{ $8=""; for(i=8;i<NF;i++) $i=$(i+1); NF--; print }' "$S/INDEX.tsv" > "$OUT/INDEX.tsv"
awk -F'\t' -v OFS='\t' '{ NF=8; print }' "$S/DIFF-1.15.0.tsv" > "$OUT/DIFF-1.15.0.tsv"
# Fixture vault (SPEC §6.1 step 1): generators mkvault.sh (seed 1337, N=200,
# own LCG, synthetic data only) + the mkfx.sh Fx/ overlay, run ONCE here and
# committed as vault/. vault.times = deterministic ctime/mtime sidecar (ms
# since epoch, path-sorted, 1 s apart from 2026-12-18T19:00:00Z) so file.ctime /
# file.mtime cases do not depend on checkout times.
git -C "$G" archive "$C" "$GS/mkvault.sh" "$GS/mkfx.sh" | tar -C "$T" -x
rm -rf "$OUT/vault" "$OUT/vault.times"
bash "$T/$GS/mkfx.sh" "$OUT/vault" 200 >/dev/null
( cd "$OUT/vault"; find . -type f | sed 's#^\./##' | LC_ALL=C sort \
  | awk -v t=1797620400000 '{ printf "%s\t%d\t%d\n", $0, t + NR*1000, t + NR*1000 }' ) > "$OUT/vault.times"
cd "$OUT"
{ echo "# Bases conformance corpus — copied by src-tauri/tests/bases_sync_corpus.sh"
  echo "source-commit: $C (maintainer's private observation repo; scrubbed copy, see script)"
  echo "# sha256 of every copied file, checked by test bases_src_sha256_list"
  find cases vault INDEX.tsv DIFF-1.15.0.tsv vault.times -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum
} > SOURCE
echo "synced $(ls cases | wc -l) case files from $C"
