Golden trees for tests/explorer_sort.rs (issue #626), recorded black-box from the reference app's
file explorer (recon/explorer-sort, dumps of the DOM rows after each menu pick). Each run directory
holds the recon vault it was recorded on (manifest.tsv: kind, path, birth / modified / change time in
seconds, as written by the recon's mkvault.sh) and one dump per order, one row per line, depth first,
`<vault path>` at the end:

- r4/ord0..ord5.txt: File name (A to Z), File name (Z to A), Modified time (new to old), Modified time
  (old to new), Created time (new to old), Created time (old to new); vault incl. ties/ and ties2/.
- r1/ord0..ord5.txt + default.txt: an independent earlier recording (other birth times, other readdir
  order); default.txt = a fresh vault before any pick.
- r6/ord{0,1}-{de,ar}.txt: name orders with the app language set to German / Arabic.

big5k/ holds 5000 notes and stays collapsed (its rows are not dumped). Hidden (dot) entries are never
listed. NFD names are listed in NFC.
