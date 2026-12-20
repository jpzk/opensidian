#!/bin/bash
# bases_sync_corpus.sh HARNESS_GIT_DIR REF — copy the Bases conformance corpus
# (recon/bases/corpus/ of the maintainer's recon repo) into
# src-tauri/tests/bases_corpus/ and SCRUB it for the public tree:
#   * .meta: only the observation keys the runner reads are kept
#     (count tz case note notes columns write); provenance lines
#     (source:, covers:) are dropped — they point into the private recon tree.
#   * INDEX.tsv: the `findings` column is dropped; DIFF-1.15.0.tsv: the
#     `finding` and `evidence` columns are dropped.
#   * .base / .expected.* / .written.base are copied byte-for-byte (they are
#     inputs and our own black-box observations of the stock app's output).
# Then SOURCE is rewritten: the ref + one "sha256  path" line per copied file.
# Test bases_corpus_source_sha256 (tests/bases_corpus.rs) recomputes the list.
set -eu
G=${1:?harness git dir}; REF=${2:?ref}
OUT=$(cd "$(dirname "$0")" && pwd)/bases_corpus
C=$(git -C "$G" rev-parse "$REF^{commit}")
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
git -C "$G" archive "$C" recon/bases/corpus | tar -C "$T" -x
S=$T/recon/bases/corpus
rm -rf "$OUT/cases"; mkdir -p "$OUT/cases"
for f in "$S"/cases/*; do
  b=${f##*/}
  case $b in
    *.meta) grep -E '^(count|tz|case|note|notes|columns|write):' "$f" > "$OUT/cases/$b" || true ;;
    *) cp "$f" "$OUT/cases/$b" ;;
  esac
done
awk -F'\t' -v OFS='\t' '{ $8=""; for(i=8;i<NF;i++) $i=$(i+1); NF--; print }' "$S/INDEX.tsv" > "$OUT/INDEX.tsv"
awk -F'\t' -v OFS='\t' '{ NF=8; print }' "$S/DIFF-1.15.0.tsv" > "$OUT/DIFF-1.15.0.tsv"
# Fixture vault (SPEC §6.1 step 1): the recon generators mkvault.sh (seed 1337,
# N=200, own LCG, synthetic data only) + the mkfx.sh Fx/ overlay, run ONCE here
# and committed as vault/. vault.times = deterministic ctime/mtime sidecar (ms
# since epoch, path-sorted, 1 s apart from 2026-12-18T19:00:00Z) so file.ctime /
# file.mtime cases do not depend on checkout times.
git -C "$G" archive "$C" recon/bases/fmt/bin/mkvault.sh recon/bases/fmt/bin/mkfx.sh | tar -C "$T" -x
rm -rf "$OUT/vault" "$OUT/vault.times"
bash "$T/recon/bases/fmt/bin/mkfx.sh" "$OUT/vault" 200 >/dev/null
( cd "$OUT/vault"; find . -type f | sed 's#^\./##' | LC_ALL=C sort \
  | awk -v t=1797620400000 '{ printf "%s\t%d\t%d\n", $0, t + NR*1000, t + NR*1000 }' ) > "$OUT/vault.times"
cd "$OUT"
{ echo "# Bases conformance corpus — copied by src-tauri/tests/bases_sync_corpus.sh"
  echo "harness: jpzk/opensidian-harness $C recon/bases/corpus (scrubbed, see script)"
  echo "# sha256 of every copied file, checked by test bases_corpus_source_sha256"
  find cases vault INDEX.tsv DIFF-1.15.0.tsv vault.times -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum
} > SOURCE
echo "synced $(ls cases | wc -l) case files from $C"
