# packaging/ci — release build environment

The Linux release (`.github/workflows/release.yml`) compiles ONE binary per arch
(x86_64, aarch64) and wraps it six ways (slim + portable AppImage, flatpak, rpm, deb,
pacman — the last one x86_64 only). The GitHub runner is only a host: the binary and both
AppImages are built inside a pinned Fedora 44 container.

## Portable build env (job `appimage`)
- `appimage-build.sh <tree> <ver>` — entry point (also usable on a box with podman).
- `fedora-env.sh` — the environment, shared with `linux-test.sh` (linux.yml PR tests):
  - base: `Fedora-Container-Base-Generic-44-1.7.<arch>.oci.tar.xz`, sha256 + manifest
    digest per arch, the SAME pin as `rpm-build.sh` (checked).
  - packages: exactly the rows of `fedora-pkgset.lock.tsv` (name, epoch:version-release,
    arch, sha256, koji build). Each rpm is fetched from kojipkgs (immutable build
    store, not a mirror), checked by sha256, GPG-verified (`rpm -K`) with the
    Fedora 44 key taken from the pinned image itself, and installed offline with
    `rpm` (no dnf repo at build time). `rpm -qa` must then equal the lock.
  - the lock's own sha256 is pinned in `fedora-env.sh` (`LOCK_SHA256`); `pin-check.sh`
    (rule `rpmlock`) fails CI on any drift between lock, env and `appimage-build.sh`.
  - Rust 1.98.0 from static.rust-lang.org, sha256-checked (`rust-toolchain.sh`).
- `build-appimage.sh slim|portable` — AppDirs; probes `/usr/lib64` and
  `/usr/libexec/webkit2gtk-4.1` (Fedora) as well as the Debian multiarch paths.
- SBOM: `scripts/supply-chain/sbom-local.sh --release` inside the same container; the
  WebKit closure comes from the rpm database as
  `pkg:rpm/fedora/<name>@<version>-<release>?arch=<arch>&distro=fedora-44`.
- WebKit CVE gate: `webkit-wsa-gate.sh` (bundled webkit2gtk4.1 >= every WebKitGTK
  advisory's fixed-in, `webkit-wsa.tsv`; osv.dev cannot score Fedora purls) plus
  `osv-fixed-gate.sh` for what osv can score.

## Updating the package set
1. `scripts/supply-chain/fedora-resolve.sh <arch> ...` per arch, ONE koji event for
   both (maintainer tool; resolves the closure, splices signed rpms, `rpm -K`,
   sha256, proves the closure with `rpm --test -i` into an empty root).
2. Merge both arches into `fedora-pkgset.lock.tsv` (header records the koji event and
   date), set `LOCK_SHA256` in `fedora-env.sh`, update `appimage-build.sh` pins.
3. Project rule: every package > 6 weeks old. The current lock is an operator
   exception (2026-11-28, webkitgtk 2.54.3-2.fc44 for WSA-2026-0007); see its header.

## Wraps and smoke
- `rpm-build.sh` (Fedora 44 base) and `deb-build.sh` (debian:trixie) wrap the SAME
  binary; each refuses unless its `/usr/bin/opensidian` sha256 equals the AppImage's.
- `arch-build.sh` (archlinux:base-20261011 by index digest) writes the pacman package
  `opensidian-<ver>-x86_64.pkg.tar.zst` around the same binary: files + `.PKGINFO`
  (`packaging/arch/PKGINFO.in`) + `.MTREE`, the tar layout libalpm reads, assembled by
  `bsdtar`/`zstd` instead of `makepkg` (a PKGBUILD would rebuild the binary; that path is
  the AUR package `opensidian`, which also covers aarch64). x86_64 only: the official Arch
  image publishes an amd64 manifest, so there is no Arch environment to build and check an
  aarch64 package in. Same-binary gate, `pacman -Qip/-Qlp` and a namcap `E:` gate
  (ustar, not restricted-pax: pax writes a per-entry `ctime=`, which made the same commit
  hash differently every run). Reproducible metadata: every timestamp is the packaged
  commit's (SOURCE_DATE_EPOCH), `.MTREE` is gzipped with `-n`, the file list is sorted
  before tar. DELTA, stated openly: the Arch repos are rolling, so the tooling
  (libarchive, zstd, namcap) and the packages namcap maps sonames against are synced at
  build time instead of pinned to versions like the Fedora lock; the package content
  (binary + reviewed `.PKGINFO`) does not float. `.BUILDINFO` is deliberately absent:
  there was no build to describe, and provenance is the release attestation + SBOM.
- `smoke-run.sh` + `launch-smoke.sh` (job `smoke`): PASS iff the Opensidian window maps
  and the process stays alive. The X server is Xvfb + xwininfo from the pinned lock, run
  in the pinned Fedora 44 env (`--network=host`, shared `/tmp/.X11-unix`); nothing is
  installed from a floating repo except the two rows whose point is exactly that:
  `apt-get install ./<deb>` on stock ubuntu-26.04 and the `pacman -Syu` + `pacman -U`
  Arch row (today's Arch repos). The rpm goes in with plain `rpm -i` (no dnf): its
  Requires must be met by the pinned set. The pacman package goes in with `pacman -Syu`
  then `pacman -U` in the digest-pinned Arch base image (x86_64 only: the official image
  has no arm64 manifest); the base image is bare, so the PORTABLE launch first gets the
  X/GL/font host class from the package's own `Depends` (the Arch counterpart of
  `ubuntu-host-libs.sh`). Arch is rolling, so that test is exactly "do its Depends resolve
  against today's repos". Gates: portable AppImage on ubuntu-26.04 and
  Fedora 44, deb on ubuntu-26.04, rpm on Fedora 44, pacman on Arch (installed binary
  sha256 == AppImage binary). Info only: ubuntu-24.04, debian-12 (glibc floor,
  digest-pinned image).
- `mcp-smoke.sh [binary]`: agent access end to end on a debug or release binary (Xvfb,
  xdotool, python3; temp HOME). PASS iff the first-connect dialog is answered, tools/list
  has 20 tools in Suggest mode, note_read works, note_propose_edit leaves the note's bytes
  unchanged and note_edit is refused naming Edit mode. See src-tauri/mcp-core/README.md.
- `mcp-tcp-smoke.sh [binary]`: per-vault access and the optional TCP transport (Xvfb,
  xdotool, curl; temp HOME, two vaults). PASS iff vault A's TCP port answers 401 without
  or with a wrong token, 403 for a foreign Origin or Host, 405 for GET, and 200 with a
  server-made session id only after the native connect question is answered Allow; and
  vault B (own switch off, core-plugins.json saying on) has no socket, no open port, and
  `--mcp --vault B` is refused.
- `ubuntu-host-libs.sh` (ubuntu-26.04 rows only): the stock runner is headless, and the
  portable leaves the GL/X/font class (+ zlib, gpg-error, gssapi-krb5, libmount, sqlite3)
  to the host by policy. Before the PORTABLE launch it installs every `name=version` pin of
  release.yml `HOST_LIBS` that the runner image lacks; a pin with `if:dep=depver` applies
  only when the image has dep at exactly depver (the mesa set follows the image's own mesa
  build; exactly one applying pin per such package, else FAIL) (fetched by exact version from
  snapshot.ubuntu.com at the release.yml `HOST_SNAP` timestamps only, signed by the archive keyring; apt's
  simulation must be exactly those debs: no extra package, no upgrade/downgrade), then
  `check` runs ldd on every bundled ELF (fails on any "not found", before the launch).
  `restore` purges them again and asserts the stock dpkg state before the deb install.
