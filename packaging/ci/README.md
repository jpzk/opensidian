# packaging/ci — release build environment

The Linux release (`.github/workflows/release.yml`) compiles ONE binary per arch
(x86_64, aarch64) and wraps it four ways (slim + portable AppImage, deb, rpm); the flatpak
compiles in its own runtime. The GitHub runner is only a host: the binary is compiled in a
pinned Debian 13 container and both AppImages are made in a pinned Fedora 44 container.

## Why two build bases (#668)
A program starts only on a glibc at least as new as the versions it was linked against. The
1.0.1 binary was compiled on Fedora 44 and needed `GLIBC_2.43` for two libm functions (`atan2f`,
`log10f`), so the slim AppImage and the deb did not start on Debian 13 (glibc 2.41).
- **Binary** (= slim AppImage, deb, rpm): compiled in the `debian:trixie` image and apt snapshot that
  `deb-build.sh` already pins. Limit: glibc 2.41. Debian's WebKitGTK headers are only linked against;
  nothing of that container is shipped. Same Rust, so the same Rust code; the C compiler (link step
  and C start files) is gcc 14 instead of gcc 16.
- **Portable AppImage**: still bundles Fedora 44's WebKitGTK 2.54.3 and libraries. Those need glibc
  2.43 themselves, so the portable still does not start on Debian 13. Moving the bundle to Debian 13
  needs a Debian WebKitGTK that passes `webkit-wsa-gate.sh` (>= 2.54.3), a second SBOM path for deb
  packages and a new review of the bundled library set: a separate change.
- **Flatpak**: brings its own glibc with the GNOME runtime; the host glibc does not matter.

`glibc-floor.sh <max> <ELF|dir>...` reads the version needs of the ELF files (`readelf -V`) and fails
above the limit. It runs in `appimage-build.sh` (binary 2.41, portable AppDir 2.43) and in the
`glibc-floor` job of `linux.yml`; the deb and rpm stages refuse any other binary (sha256).
`STAGE=binary bash packaging/ci/appimage-build.sh . test` builds and checks only the binary.

`deb-depends-check.sh <Depends file> <binary>` (called by `deb-build.sh`): only minimum versions (`>=`) in Depends,
and a libc6 minimum that is not lower than what the binary needs. `glibc-counter-test.sh` (dispatched `linux.yml`
runs): the published 1.0.1 deb must install on Debian 13, fail there with `GLIBC_2.43`, and be rejected by
`glibc-floor.sh`. These failures are expected and count as a pass; the step is red when they do not happen.

The SBOM is made in the Fedora container (its rpm database is what the portable bundles). It also records where the
binary was compiled: `opensidian:binary:build-base` (Debian image digest + snapshot) and `opensidian:binary:sha256`.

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
- `smoke-run.sh` + `launch-smoke.sh` (job `smoke`): PASS iff the Opensidian window maps
  and the process stays alive. The X server is Xvfb + xwininfo from the pinned lock, run
  in the pinned Fedora 44 env (`--network=host`, shared `/tmp/.X11-unix`); nothing is
  installed from a floating repo except `apt-get install ./<deb>` on stock ubuntu-26.04,
  which is the point of that test. The rpm goes in with plain `rpm -i` (no dnf): its
  Requires must be met by the pinned set. Gates: portable AppImage on ubuntu-26.04 and
  Fedora 44, deb on ubuntu-26.04 and Debian 13, slim AppImage on Debian 13 (fresh container with only
  `libwebkit2gtk-4.1-0`), rpm on Fedora 44 (installed binary sha256 == AppImage
  binary). Info only: ubuntu-24.04, debian-12 (glibc floor, digest-pinned image).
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
