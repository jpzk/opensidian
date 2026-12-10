# AUR package: opensidian (source build)

Status: DRAFT — not yet built/tested in a clean chroot, not yet on the AUR.

## Test locally (clean environment)
    updpkgsums                      # refresh sha256sums
    extra-x86_64-build              # devtools clean chroot (preferred)
    # or: makepkg -s  as non-root in docker archlinux:base-devel
    namcap PKGBUILD
    namcap opensidian-*.pkg.tar.zst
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

## TODO
- confirm license SPDX id and depends= (namcap / ldd)
- signed annotated tags (git tag -s) -> switch source to
  git+$url.git#tag=v$pkgver?signed + validpgpkeys
