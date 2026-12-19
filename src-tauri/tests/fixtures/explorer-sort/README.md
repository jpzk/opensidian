Golden trees for tests/explorer_sort.rs (issue #626), recorded black-box from the reference app's
file explorer (recon/explorer-sort run r4, dumps of the DOM rows after each menu pick):

- manifest.tsv: the recon vault (kind, path, birth / modified / change time in seconds) as written
  by the recon's mkvault.sh; big5k/ holds 5000 notes and stays collapsed (its rows are not dumped).
- ord0..ord5.txt: one row per line, depth first, `<vault path>` at the end, for
  File name (A to Z), File name (Z to A), Modified time (new to old), Modified time (old to new),
  Created time (new to old), Created time (old to new).
Hidden (dot) entries are never listed. NFD names are listed in NFC.
