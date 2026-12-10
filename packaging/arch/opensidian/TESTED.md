# Opensidian AUR package: clean-root test record

(Draft. Commands and results are completed in the next commit; this section was written first so the artifact hashes are recorded before the local copies are deleted.)

## Artifact hashes (sha256)

The local copies were deleted on 2026-12-10 to free disk space on the test VM, and the box scratch dir is gone too. Each one can be rebuilt or re-downloaded from the pins below.

- `archlinux-bootstrap-2026.10.01-x86_64.tar.zst` (archive.archlinux.org/iso/2026.10.01/):
  `0c9c97b7a58a8a023c9e07f84cb307a9e8006e65d8fc4c17b83ddc8010b45c10`
  (matches the ISO-dir `sha256sums.txt`)
  - GPG: `Good signature from "Pierre Schmitz <pierre@archlinux.org>"`, EDDSA key
    `3E80 CA1A 8B89 F69C BA57 D98A 76A5 EF90 5444 9A5C`, made 2026-10-01 14:51:38 UTC
    (the key was not certified in the throwaway keyring; we checked the fingerprint, not a trust path)
- `bootstrap.tar.gz` (the verified .zst above repacked as gzip on the VM; this is the file that was extracted on the box):
  `f2b27ca58e53aee23787f44ca1f0f3ac2f42f4001e399f67016e0a8a207f93e6`
- `opensidian-0.9.8.tar.gz` (v0.9.8 tag tarball, the PKGBUILD `source`):
  `9915a758ab6d282f812662c9ec716799d7d0be9fba93ecb3306fb9e05d1c6ad4` (same as PKGBUILD `sha256sums`)
- `opensidian-0.9.8-1-x86_64.pkg.tar.zst` (final build from PKGBUILD 7340ae26; this is the package that was installed, launched and removed):
  `097c1c4bdb15b005634daa00bf09b44b5902647a3b683cc918cecc6308240465`

Pacman mirror: `Server = https://archive.archlinux.org/repos/2026/10/25/$repo/os/$arch`
