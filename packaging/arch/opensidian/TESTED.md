# Opensidian AUR package: clean-root test record

## 0.9.9-1 (2026-12-20): box-tested, all steps pass

Clean-root run of `test/01..04c` on the shared box (2026-12-20 17:41Z–18:30Z) for the PKGBUILD from commit `a0a139c1`. It used the same bootstrap, ALA snapshot and toolchain pins as 0.9.8-1 below (rust 1:1.99.1-1, webkit2gtk-4.1 2.54.2-1, gtk3 1:3.24.52-2, namcap 3.6.0-3). The bootstrap was streamed again and checked against the sha256 pin `0c9c97b7…b45c10` and the GPG signature (EDDSA key `3E80CA1A…54449A5C`).

- **Bootstrap:** `BOOTSTRAP-OK` (182 base packages).
- **Build:** `opensidian-0.9.9.tar.gz ... Passed` (verifysource). `makepkg rc=0`, `Finished making: opensidian 0.9.9-1`. `check()`: 35 suites, 1309 passed, 0 failed.
  - `opensidian-0.9.9-1-x86_64.pkg.tar.zst` sha256 `9b5cec788666e43993ab544cfbd627250a2873e08bfa625f7b3a66dfc876740d`
  - `opensidian-0.9.9.tar.gz` sha256 `81f06e245b85eef34cdc143b831831ebe93a36a0557a04fca140f67c1180e8f0` (22964849 B, same as PKGBUILD `sha256sums`)
- **namcap:** `namcap PKGBUILD rc=0`, `namcap pkg rc=0`, 0 `E:` lines in both logs. The only `W:` is the known ld-linux unused-library false positive.
- **.SRCINFO:** `makepkg --printsrcinfo` (stderr empty) is byte-identical to the committed `.SRCINFO` (diff rc=0, empty diff).
- **Install:** `pacman -U rc=0`. Depends: cairo dbus gdk-pixbuf2 glib2 glibc gtk3 hicolor-icon-theme libgcc libsoup3 webkit2gtk-4.1. The package owns 26 files and `pacman -Qkk` shows 0 altered. `/usr/bin/opensidian` is executable (45,186,560 B). `desktop-file-validate /usr/share/applications/com.madewithtea.opensidian.desktop` rc=0.
- **Launch:** on a display lease, the "Opensidian" window (1100x700) was mapped in 0.78 s. The process was still running after 12 s, and the screenshot shows the "Welcome to Opensidian" vault picker. Same test-only WebKit env as 0.9.8-1.
- **Remove:** `pacman -R rc=0`, `pacman -Q` rc=1, 0 owned files left, no `/usr/bin/opensidian`, no .desktop file.

Earlier attempts the same day did not reach the package: run 1 (13:36Z) failed on test-harness bugs (bootstrap upload file name, and a quoting bug in the background-step wrapper), and run 2 (14:26Z) found the box coordinator unreachable.

---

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

## Environment pins

- Box: shared test host from `/workspace/coord/BOX.md`; per-goal scratch dir `/var/tmp/aur-test`. The scratch dir was removed after the run.
- Clean root: `archlinux-bootstrap-2026.10.01-x86_64.tar.zst`, checked against the sha256 and GPG signature above. It was extracted to `$W/root` and pacman was pointed only at the **Arch Linux Archive snapshot 2026-10-25**. Then `pacman -Syyuu` and `pacman -S base-devel namcap git desktop-file-utils` ran in it. The package lists are in `root-pkgs-base.txt` (182 pkgs) and `05-root-pkgs-final.txt` (306 pkgs).
- Toolchain from that snapshot: `rust 1:1.99.1-1` (rustc 1.99.1, 2026-10-13), `webkit2gtk-4.1 2.54.2-1`, `gtk3 1:3.24.52-2`, `gcc 16.2.1`, `namcap 3.6.0-3`, `desktop-file-utils 0.28-1`.
- MSRV: v0.9.8's `src-tauri/Cargo.toml` declares no `rust-version`. The PKGBUILD ignores `rust-toolchain.toml`. Rust 1.99.1 from the 2026-10-25 snapshot builds the code and passes its tests, so no earlier ALA date was needed. The date also satisfies the rule of 2026-10-29 or earlier.
- Root without sudo: the scripts use `bwrap --unshare-user` (see `test/common.sh`). `asroot` maps the real uid to 0 for pacman. `asuser` runs makepkg as non-root uid 1000 (`builder`). `makepkg -s` can't sudo in a single-uid namespace, so the makedepends/depends were installed first with `pacman -S --asdeps` as ns-root.
- Crates come only from `src-tauri/Cargo.lock` (`cargo fetch --locked` in `prepare()`, `--frozen` in build/check).
- Load limits on the shared box: rebuilds ran under `nice -n 19` with `MAKEFLAGS=-j4 CARGO_BUILD_JOBS=4`. The first build (step 02) was reniced to 19 while it ran, but it had started without a -j limit.

## Commands (scripts in `test/`, sourced with `common.sh`)

1. `01-bootstrap.sh`: extract the bootstrap, write the ALA mirrorlist, `pacman-key --init/--populate`, `pacman -Syyuu`, `pacman -S base-devel namcap git desktop-file-utils`.
2. `02-build.sh`: `makepkg --verifysource`, then `makepkg -s --noconfirm` (non-root), then `makepkg --printsrcinfo`.
3. `02b-rebuild.sh`: the PKGBUILD changed (full `depends=` per namcap), so it was rebuilt from the committed PKGBUILD 7340ae26 with `makepkg --verifysource -f` and `makepkg -s -f --noconfirm`. This run reused srcdir: dependency crates came from cache and the `opensidian` crate itself was recompiled (release about 6 min, plus `check()`). It then ran step 03.
4. `03-namcap.sh`: `namcap PKGBUILD`, `namcap opensidian-0.9.8-1-x86_64.pkg.tar.zst`, `makepkg --printsrcinfo`.
5. `04a-install.sh`: `pacman -U`, `pacman -Qi`, `pacman -Qlq`, `test -x /usr/bin/opensidian`, `desktop-file-validate`, list hicolor icons, `pacman -Qkk`.
6. `04b-launch.sh`: run `/usr/bin/opensidian` on a box **display lease** inside a read-only bwrap of the root. Check the process and window after more than 10 s and take a screenshot.
7. `04c-remove.sh`: `pacman -R`, `pacman -Q` (expect rc=1), check that no owned file is left.

## Results (raw logs in `/workspace/goal/aur-test/` on the test VM)

- **Build:** `opensidian-0.9.8.tar.gz ... Passed` (`02b-verifysource.log`). `makepkg rc=0`, `Finished making: opensidian 0.9.8-1` (`02b-makepkg.log`). All `check()` (`cargo test`) suites passed, 0 failed. The first build is logged in `02-makepkg.log` (rc=0).
- **namcap:** 0 `E:` lines in both `03-namcap-PKGBUILD.log` (empty) and `03-namcap-pkg.log`. The one remaining `W:` says ld-linux is an unused dependency, which is a known false positive.
- **.SRCINFO:** `makepkg --printsrcinfo` (`03-SRCINFO`, stderr empty) is byte-identical to the committed `.SRCINFO`.
- **Install:** `pacman -U rc=0`. Depends: cairo dbus gdk-pixbuf2 glib2 glibc gtk3 hicolor-icon-theme libgcc libsoup3 webkit2gtk-4.1. The package owns 26 files. `/usr/bin/opensidian` is executable (27,019,672 B). `desktop-file-validate /usr/share/applications/dev.koto.opensidian.desktop` rc=0 (0.9.8-1 record, before the 2026-12-10 app-id rename to com.madewithtea.opensidian). hicolor icons are present at 48/64/128/256/512 png plus a scalable svg. `pacman -Qkk` shows 0 altered files (`04a-install.log`, `04-files.txt`).
- **Launch:** after 16 s the opensidian process and its WebKitNetworkProcess/WebProcess children were alive. An X window named "Opensidian" (1100x700) was mapped and the screenshot shows the vault picker (`04b-observe.json`, `04b-launch-screenshot.jpg`, `04b-app-output.json`).
  - Test-only env: `WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1`, because WebKit's own bwrap sandbox can't nest inside the test's user namespace. Also `WEBKIT_DISABLE_DMABUF_RENDERER=1` for Xvfb. Neither is part of the package, and a normal desktop needs neither.
- **Remove:** `pacman -R rc=0`, `pacman -Q` rc=1, 0 owned files left, no `/usr/bin/opensidian`, no .desktop file (`04c-remove.log`).

## Notes

- `opensidian-debug` is tiny (about 5.5 KB) because upstream `[profile.release] strip = "symbols"` strips the binary at compile time. The PKGBUILD leaves it alone, since overriding it would change the reproducible-build profile.
- `options=('!lto')`: makepkg's `-flto` CFLAGS break linking of the cc-built C parts of crates.
- Not done, on purpose: no push to aur.archlinux.org and no GitHub PR. Both are the operator's call.
