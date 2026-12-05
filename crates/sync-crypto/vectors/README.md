# sync-crypto known-answer vectors

Format: `osy-vec-1` (docs/sync/test-vectors.md). Wycheproof JSON files live
in `wycheproof/` (own README with their pinned commit).

## bip340.vec — BIP340 Schnorr / secp256k1 (suite 0x03)

Source: the official BIP340 test vectors, `bip-0340/test-vectors.csv` in
<https://github.com/bitcoin/bips>.

- pinned commit: `c597d68e983096f623817c9feb1692d46722eb89`
- file URL: <https://raw.githubusercontent.com/bitcoin/bips/c597d68e983096f623817c9feb1692d46722eb89/bip-0340/test-vectors.csv>
- sha256 of test-vectors.csv (as fetched, CRLF line endings):
  `34c9d1d9c3a88d524bc80778540dc43f8306ec249a7485293063c376db851c2d`
- fetched 2026-12-05; 19 cases (index 0-18): 4 signing+verify cases with a
  secret key and aux_rand (0-3), 15 verify-only cases incl. 10 invalid
  (5-14) and the 2022-12 variable-length messages (15-18: 0, 1, 17, 100 bytes).

Conversion (1:1, hex lower-cased, no case dropped or added):

```sh
c=c597d68e983096f623817c9feb1692d46722eb89
curl -sL https://raw.githubusercontent.com/bitcoin/bips/$c/bip-0340/test-vectors.csv -o tv.csv
sha256sum tv.csv   # must print 34c9d1d9...db851c2d
tr -d '\r' < tv.csv | awk -F, 'NR>1{
  printf "\n[bip340-%s]\n", $1
  printf "sk =%s\n", ($2==""?"":" " tolower($2))
  printf "pk = %s\n", tolower($3)
  printf "aux =%s\n", ($4==""?"":" " tolower($4))
  printf "msg =%s\n", ($5==""?"":" " tolower($5))
  printf "sig = %s\n", tolower($6)
  printf "result = %s\n", ($7=="TRUE"?"valid":"invalid")
  if ($8!="") printf "comment = %s\n", $8
}'
```

(the header block of `bip340.vec` is hand-written above that output).
Test: `crates/sync-crypto/tests/bip340.rs` — every `valid` case with `sk`
must reproduce `pk` and, signing with the given `aux`, exactly `sig`; every
case must verify to its `result`.
