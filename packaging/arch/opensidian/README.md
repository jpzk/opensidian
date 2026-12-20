# AUR package: opensidian (source build)

Status: on the AUR as `opensidian` (maintainer jpzk; 0.9.8-1 published 2026-12-10).
This directory tracks the latest release (0.9.9); pushing a bump to the AUR is the
maintainer's step. Built and tested in a pinned clean Arch root (ALA 2026-10-25), see
[TESTED.md](TESTED.md) for the pins, commands and results.

## Files
- `PKGBUILD`: source build from the GitHub tag tarball. It runs plain `cargo build --release` in `src-tauri/` with crates locked by `Cargo.lock` and follows the Arch Rust guidelines (fetch --locked in prepare, --frozen build/test).
- `.SRCINFO`: always regenerate it with `makepkg --printsrcinfo > .SRCINFO`.
- `TESTED.md`: clean-root test record.
- `test/`: the scripts used for that record (bwrap user-namespace root, no sudo). Run them with `W=/var/tmp/<run>` (default `/var/tmp/aur-test`) after staging this PKGBUILD as `$W/pkg/PKGBUILD` and the verified bootstrap as `$W/bootstrap.tar.gz`; the package file name is read from the PKGBUILD.

## Test locally (clean environment)
    makepkg --verifysource
    extra-x86_64-build              # devtools clean chroot (preferred)
    # or: makepkg -s  as non-root in a clean root (see test/)
    namcap PKGBUILD
    namcap opensidian-*.pkg.tar.zst # expect 0 E: lines
    makepkg --printsrcinfo > .SRCINFO

## Publish (maintainer, own AUR SSH key)
    git clone ssh://aur@aur.archlinux.org/opensidian.git aur-opensidian
    cp PKGBUILD .SRCINFO aur-opensidian/
    cd aur-opensidian && git add PKGBUILD .SRCINFO
    git commit -m "opensidian <ver>-1" && git push origin master   # branch must be master

## Release bump
1. pkgver=<new>, pkgrel=1
2. updpkgsums
3. makepkg --printsrcinfo > .SRCINFO
4. clean-chroot build + namcap, then push to AUR

## Notes
- License: GPL-3.0-or-later (from LICENSE + source headers).
- `depends=` is the full direct-link set namcap reports on the built package.
- TODO upstream: signed annotated tags (git tag -s), then switch source to
  `git+$url.git#tag=v$pkgver?signed` + `validpgpkeys`.
