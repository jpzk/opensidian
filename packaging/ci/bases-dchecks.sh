#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
# BASES D-1..D-7 IN CI (Bases P7, SPEC §3 + §5 P7): every Bases deviation from stock has named product
# tests; this asserts that each of them RAN and PASSED in a cargo test log (linux-test.sh's full run,
# or a box `cargo test` log). A renamed, deleted, #[ignore]d or filtered-out test fails the check, so
# a D-n guard cannot silently drop out of CI while the overall pass count still clears the floors.
#   bases-dchecks.sh <cargo-test.log>      rc 0 = every D-n has all its tests "... ok"; rc 1 = not; rc 2 = usage
#   bases-dchecks.sh --list                the D-n -> test table
# Harness-side halves of D-5 (bases-live external-base-write) and D-6 (bases-ui new-escape) run in the
# harness T2 gate; the product halves are below.
set -uo pipefail
DT='D-1 bases_remote_blocked_by_default   render model: remote src blocked before consent
D-1 excalnet_off_by_default_and_bound_to_identity   shared remote-load choke point off by default
D-2 bases_html_sanitiser   html() allow-list golden table (no script/handlers/iframes)
D-3 bases_write_preserves   UI edits of a .base keep comments, unknown keys, order
D-4 bases_cell_edit_bytes   cell edit changes only the edited frontmatter entry (e1..e4)
D-5 reapply_rebases_pending_op   pending op re-based onto external .base bytes
D-6 bases_edit_new_item_plan_and_create   New: plan only, nothing created before the name is confirmed
D-6 bases_ui_table_view_and_live_updates   UI: New popover + Escape creates nothing
D-7 bases_reverse_code_points   String reverse() keeps code points intact
D-7 bases_corpus_0057   corpus 0057 golden override (fx04 reverse)'
[ "${1:-}" = --list ] && { printf '%s\n' "$DT"; exit 0; }
L=${1:?usage: bases-dchecks.sh <cargo-test.log> | --list}
[ -s "$L" ] || { echo "[bases-dchecks] FAIL: no log $L"; exit 2; }
bad=0; seen=""
while read -r d t why; do
  # libtest: "test <module path::>name ... ok"; exactly one hit per name
  n=$(grep -cE "^test ([A-Za-z0-9_]+::)*$t \.\.\. ok\$" "$L")
  if [ "$n" -ge 1 ]; then echo "[bases-dchecks] ok   $d $t"
  else
    st=$(grep -E "^test ([A-Za-z0-9_]+::)*$t \.\.\. " "$L" | head -1 | sed 's/.* \.\.\. //'); st=${st:-not run}
    echo "[bases-dchecks] FAIL $d $t: $st ($why)"; bad=1
  fi
  case " $seen " in *" $d "*) ;; *) seen="$seen $d";; esac
done <<< "$DT"
for d in D-1 D-2 D-3 D-4 D-5 D-6 D-7; do
  case " $seen " in *" $d "*) ;; *) echo "[bases-dchecks] FAIL $d has no test"; bad=1;; esac
done
[ "$bad" = 0 ] && echo "[bases-dchecks] PASS: D-1..D-7 all tests ran and passed" || echo "[bases-dchecks] FAIL"
exit "$bad"
