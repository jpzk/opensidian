#!/usr/bin/env bash
# Checks that docs/web/commands.md maps every #[tauri::command] in src-tauri/src
# exactly once, to core|vault|stub. Plain bash + coreutils/grep/awk, no other tools.
set -euo pipefail
cd "$(dirname "$0")/.."
doc=docs/web/commands.md
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT

# every grep hit, including ones that are not real attributes
total=$(grep -rhF --include='*.rs' '#[tauri::command' src-tauri/src | wc -l)
# real attributes: the attribute starts the line (allowing indentation)
attrs=$(grep -rhE --include='*.rs' '^[[:space:]]*#\[tauri::command' src-tauri/src | wc -l)

# the fn name that follows each real attribute
grep -rlF --include='*.rs' '#[tauri::command' src-tauri/src | sort | while read -r f; do
  awk '/^[[:space:]]*#\[tauri::command/ {p=1; next}
       p && /^[[:space:]]*(pub(\([a-z]+\))?[[:space:]]+)?(async[[:space:]]+)?fn[[:space:]]+[a-z_0-9]+/ {
         match($0, /fn[[:space:]]+[a-z_0-9]+/); s=substr($0,RSTART,RLENGTH); sub(/fn[[:space:]]+/,"",s); print s; p=0 }' "$f"
done | sort > "$tmp/src"

grep -E '^- `[a-z_0-9]+` -> (core|vault|stub)( \(noop\))?$' "$doc" | sed -E 's/^- `([a-z_0-9]+)`.*/\1/' | sort > "$tmp/doc"
bad=$(grep -E '^- `' "$doc" | grep -vcE '^- `[a-z_0-9]+` -> (core|vault|stub)( \(noop\))?$' || true)

nsrc=$(wc -l < "$tmp/src"); ndoc=$(wc -l < "$tmp/doc")
echo "grep -cF hits:        $total"
echo "real attributes:      $attrs"
echo "non-attribute hits:   $((total - attrs))"
grep -rnF --include='*.rs' '#[tauri::command' src-tauri/src | grep -vE ':[0-9]+:[[:space:]]*#\[tauri::command' | sed 's/^/  not a command: /' | cut -c1-140
echo "fns after attributes: $nsrc"
echo "doc entries:          $ndoc"
fail=0
[ "$attrs" -eq "$nsrc" ] || { echo "FAIL: $attrs attributes but $nsrc fn names found"; fail=1; }
[ "$ndoc" -eq "$attrs" ] || { echo "FAIL: doc has $ndoc entries, source has $attrs commands"; fail=1; }
[ "$bad" -eq 0 ] || { echo "FAIL: $bad bullet(s) with a bad format"; fail=1; }
d=$(sort "$tmp/doc" | uniq -d); [ -z "$d" ] || { echo "FAIL: listed twice: $d"; fail=1; }
m=$(comm -23 "$tmp/src" "$tmp/doc"); [ -z "$m" ] || { echo "FAIL: missing from doc: $m"; fail=1; }
x=$(comm -13 "$tmp/src" "$tmp/doc"); [ -z "$x" ] || { echo "FAIL: in doc but not in source: $x"; fail=1; }

# the web dispatcher's stub tables (crates/web/src/table.rs) must equal the doc's stub lists
tbl=src-tauri/crates/web/src/table.rs
consts() { awk -v c="pub const $1:" 'index($0,c)==1 {p=1; next} p && /^\];/ {p=0} p' "$tbl" | grep -oE '"[a-z_0-9]+"' | tr -d '"' | sort; }
consts UNSUPPORTED > "$tmp/t_stub"; consts NOOP > "$tmp/t_noop"
grep -E '^- `[a-z_0-9]+` -> stub$' "$doc" | sed -E 's/^- `([a-z_0-9]+)`.*/\1/' | sort > "$tmp/d_stub"
grep -E '^- `[a-z_0-9]+` -> stub \(noop\)$' "$doc" | sed -E 's/^- `([a-z_0-9]+)`.*/\1/' | sort > "$tmp/d_noop"
echo "table.rs UNSUPPORTED: $(wc -l < "$tmp/t_stub") (doc stub: $(wc -l < "$tmp/d_stub"))"
echo "table.rs NOOP:        $(wc -l < "$tmp/t_noop") (doc stub (noop): $(wc -l < "$tmp/d_noop"))"
for k in stub noop; do
  m=$(comm -3 "$tmp/t_$k" "$tmp/d_$k" | tr -d '\t' | tr '\n' ' ')
  [ -z "${m// }" ] || { echo "FAIL: table.rs vs doc ($k) differ: $m"; fail=1; }
done

# docs "UI on web": every "- guard: <cmd>." line names a stub-classed command that ui/ checks
# with webOff("<cmd>") (main.js), web("<cmd>") (a local alias of it) or a main.js CMD_NEEDS entry
grep -E '^- guard: [a-z_0-9]+\.' "$doc" | sed -E 's/^- guard: ([a-z_0-9]+)\..*/\1/' > "$tmp/guards"
echo "UI web guards:        $(wc -l < "$tmp/guards")"
[ -s "$tmp/guards" ] || { echo "FAIL: no UI web guards listed"; fail=1; }
while read -r g; do
  grep -qx "$g" "$tmp/t_stub" || { echo "FAIL: guard $g is not in table.rs UNSUPPORTED"; fail=1; }
  { grep -rqE --include="*.js" "(webOff|web)\(\"$g\"\)" ui || awk '/^const CMD_NEEDS = \{/ {p=1; next} p && /^\};/ {p=0} p' ui/main.js | grep -qF ": \"$g\""; } || { echo "FAIL: guard $g listed but ui/ never checks it"; fail=1; }
done < "$tmp/guards"
# STRICT (goal wasm-wsm): a command the doc calls core or vault must really be served on web, i.e. have
# its own arm in the web dispatcher Backend::call (crates/web/src/backend.rs). Without one it falls to
# `_ => Err("not implemented on web yet")` and the doc would be lying. Arms are the match patterns at
# the dispatcher's own indentation (12 spaces) between `pub async fn call(` and that fallback arm, so a
# nested match inside an arm is not counted. stub / stub (noop) are covered by the table.rs check above.
be=src-tauri/crates/web/src/backend.rs
awk '/^    pub async fn call\(/ {p=1; next} p && /not implemented on web yet/ {p=0} p' "$be" \
  | grep -oE '^ {12}"[a-z_0-9]+"( *\| *"[a-z_0-9]+")* *(=>|\|)' | grep -oE '"[a-z_0-9]+"' | tr -d '"' | sort -u > "$tmp/arms"
grep -qE '^ {12}_ => Err\(format!\("not implemented on web yet' "$be" || { echo "FAIL: dispatcher fallback arm not found in $be (check script out of date)"; fail=1; }
grep -E '^- `[a-z_0-9]+` -> (core|vault)$' "$doc" | sed -E 's/^- `([a-z_0-9]+)`.*/\1/' | sort > "$tmp/d_served"
echo "web dispatcher arms:  $(wc -l < "$tmp/arms") (doc core|vault: $(wc -l < "$tmp/d_served"))"
m=$(comm -23 "$tmp/d_served" "$tmp/arms" | tr '\n' ' ')
[ -z "${m// }" ] || { echo "FAIL: doc says core|vault but the web backend has no arm (falls to 'not implemented on web yet'): $m"; fail=1; }
# and a command with an arm is not also a stub (the table answers first: the arm would be dead code)
s=$(cat "$tmp/t_stub" "$tmp/t_noop" | sort | comm -12 - "$tmp/arms" | tr '\n' ' ')
[ -z "${s// }" ] || { echo "FAIL: stub in table.rs but also dispatched (dead arm): $s"; fail=1; }

[ "$fail" -eq 0 ] && echo "OK: every command mapped once (core|vault|stub), stub tables match, every core|vault command dispatched on web, UI web guards present"
exit "$fail"
