# corpus overrides (SPEC §6.1 rule 7)

Each `<id>.expected.tsv` here replaces the stock expectation of that case; the
runner fails if an override equals the stock golden (stale). One line per
override: case, row, reason, deviation id.

- 0057, row fx04 (`rv` = `str.reverse()`, str = `Ünïcode 日本語 🚀`): reversed by Unicode
  scalar values, the emoji survives instead of two lone surrogates. D-7.
- 1054, row fx01, columns f06843 f06844 f06845 f06846 f06849 f06850: JS
  lookahead `(?=l)` / backreference `\1` used to match/replace/split → cell error
  `unsupported regular expression` (linear-time engine). D-9.
- 1057, row fx01, columns f06881 f06882 f06885 f06886: JS lookbehind `(?<!H)`
  used to match/replace/split → cell error `unsupported regular expression`. D-9.
- 1038, row fx01, columns f06835..f06838: list literal of 5000 numbers (~15k
  chars) is evaluated in full (stock: empty cell, no error): length 5000,
  unique+sort `0 1 2 3 4 5 6`, filter count 714, map/reduce 29994. D-8.
  Columns f06839 f06840: lookahead regex → `unsupported regular expression`. D-9.
- 1039, row fx01, column g04421: list literal 1..1000 (~3.9k chars) evaluated
  in full, length 1000 (stock: empty cell). D-8.
- 1196 (`.expected.err`): a top-level YAML list is not a base → banner
  `Query is an invalid format. It should be a YAML object.` (stock: index keys
  `"0": a` and a table). D-8.
- 1235 (`.meta` count): `limit: 0.5` is no limit → `1 result` (stock:
  `0.5 results`). D-8.
- 1246 (`.expected.err`): flow nesting deeper than 256 → explicit depth-cap
  banner with its position (stock: `Maximum call stack size exceeded`). D-8.
- 1083, extra line 3: the stock golden repeats the 12 formula cells of row
  fx01 as a second line without a file name while its own count says
  `1 result` — a recording artifact of the table extractor, not a row. The
  override keeps header + the one row unchanged. Not a deviation; flagged
  for review (no SPEC id).

## fzx probe world (runner, not an override)

Cases 1189 1190 1218 1221 1223 list every vault file (`533 results`). During
that recording run the vault held, besides the 218 fixture files and the case
file, the run's own probe `.base` files. The golden viewport (22 rows) shows
`a-sum.base`, `b-formula.base`, `c-sort.base`, `fm01.base`..`fm09.base`; the
other 302 probe names and the case file's name were not recorded. The runner
(`FZX_ALL_FILES` in tests/bases_corpus.rs) synthesises them as
`fm10.base`..`fm311.base` and `fzz-case.base` (placeholder content, names
sorting after the viewport), so 218 + 3 + 311 + 1 = 533. Goldens unchanged.

## fmt index snapshot (runner, not an override)

Cases 0171 (empty file) and 0172 (`{}`) list every file (`238 results`). The
recording ENV line reads `nfiles: 238  bases: 123`: `app.vault.getFiles()` at
probe start held the run's 123 corpus bases and only 115 of the 218 fixture
files (the vault on disk held 218 + 123 = 341; a later probe of the same vault
reports 341). 238 is therefore stock's index snapshot at that moment, not a
semantic rule. The runner (`FMT_ALL_FILES` in tests/bases_corpus.rs) models
that snapshot: every fmt corpus base of the run (all fmt ids except 181, which
came from a later run) at `_fmt/corpus/<n>.base`, plus the first 115 fixture
files in `vault.times` order (which 115 were indexed was not recorded; they
sort after the 22-row viewport of corpus bases either way). 123 + 115 = 238.
Goldens unchanged.
