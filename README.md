<img width="1000" height="525" alt="image-1794573234435" src="https://github.com/user-attachments/assets/8e448f62-eb11-4213-9848-4f99455d3d43" />

# Opensidian
Open-source and non-profit under GPLv3, vault-compatible cross-platform markdown notes app. It's based on Rust + Tauri v2 and under heavy development. We're looking for Linux distribution maintainers. Not affiliated with or endorsed by Obsidian or Dynalist Inc.; "Obsidian" is their trademark. Opensidian is a clean-room functional clone: it reimplements Obsidian's behaviour from the outside and contains none of its code.

## What's new in Opensidian 1.0
- **Templater** and **Bases** are new core plugins, on by default in new vaults. Templater runs templates with Opensidian's own interpreter (user scripts and system commands are not supported); Bases shows `.base` files as table, cards, list and kanban views.
- **Agent** is a new AI chat in the sidebar that works with your own model. It is off by default and asks before it changes a note.
- **New decoration:** every editor pane is a rounded card on the window background, with small gaps between split panes instead of divider lines.
- **Vim key bindings**, heading folding, PDF export (Linux), sort order in the file explorer and one file menu for every file type.

All changes: [Opensidian 1.0 release notes](https://github.com/jpzk/opensidian/releases/tag/v1.0).

## Install

### Linux x86_64 — packages

Download one from the [1.0.1 release](https://github.com/jpzk/opensidian/releases/tag/v1.0.1):

| Download | Choose it if | Tested on |
|---|---|---|
| [slim AppImage](https://github.com/jpzk/opensidian/releases/download/v1.0.1/opensidian-1.0.1-x86_64-slim.AppImage) | you want the smallest file and have WebKitGTK 4.1 | Fedora 44 (`sudo dnf install webkit2gtk4.1`), Ubuntu 26.04 LTS, Debian 13 after 1.0.1 (`sudo apt install libwebkit2gtk-4.1-0`) |
| [portable AppImage](https://github.com/jpzk/opensidian/releases/download/v1.0.1/opensidian-1.0.1-x86_64-portable.AppImage) | you want nothing to install: WebKit is bundled (needs only the X11/GL/font libraries every desktop has) | Fedora 44, Ubuntu 26.04 LTS |
| [Flatpak](https://github.com/jpzk/opensidian/releases/download/v1.0.1/opensidian-1.0.1-x86_64.flatpak) | you want it sandboxed; pulls the GNOME 49 runtime from Flathub on first install | Fedora 44, Ubuntu 26.04 LTS (`flatpak` package installed) |
| [RPM](https://github.com/jpzk/opensidian/releases/download/v1.0.1/opensidian-1.0.1-x86_64.rpm) | you run Fedora and want a system package with a menu entry and icon; dnf pulls WebKitGTK 4.1 for you | Fedora 44 (see the RPM note below) |
| [DEB](https://github.com/jpzk/opensidian/releases/download/v1.0.1/opensidian-1.0.1-x86_64.deb) | you run Debian or Ubuntu and want a system package with a menu entry and icon; apt pulls WebKitGTK 4.1 for you | Ubuntu 26.04 LTS, Debian 13 after 1.0.1 (`sudo apt install ./opensidian-1.0.1-x86_64.deb`) |

**Linux aarch64 (64-bit ARM):** the same five formats are in the release:
[slim AppImage](https://github.com/jpzk/opensidian/releases/download/v1.0.1/opensidian-1.0.1-aarch64-slim.AppImage),
[portable AppImage](https://github.com/jpzk/opensidian/releases/download/v1.0.1/opensidian-1.0.1-aarch64-portable.AppImage),
[Flatpak](https://github.com/jpzk/opensidian/releases/download/v1.0.1/opensidian-1.0.1-aarch64.flatpak),
[RPM](https://github.com/jpzk/opensidian/releases/download/v1.0.1/opensidian-1.0.1-aarch64.rpm),
[DEB](https://github.com/jpzk/opensidian/releases/download/v1.0.1/opensidian-1.0.1-aarch64.deb).

Checksums and signature: [SHA256SUMS](https://github.com/jpzk/opensidian/releases/download/v1.0.1/SHA256SUMS),
[SHA256SUMS.asc](https://github.com/jpzk/opensidian/releases/download/v1.0.1/SHA256SUMS.asc) (see [Verify your download](#verify-your-download)).

**glibc, current distros only:** up to 1.0.1 the AppImages, DEB and RPM need glibc 2.43 or newer, so they do not start on Debian 13 (glibc 2.41).
After 1.0.1 the slim AppImage, DEB and RPM start with glibc 2.41, so on Debian 13 too. The portable AppImage still needs glibc 2.43,
because the WebKit it bundles comes from Fedora 44. On an older distro such as Ubuntu 24.04 LTS or Debian 12, use the Flatpak, which brings its own runtime.

**RPM on rpm 6 (e.g. Fedora 44):** the RPM itself is not GPG-signed (as in v0.9.2), and rpm 6 rejects unsigned
packages by default (`does not verify: no signature`). [Verify the file](#verify-your-download) first. Then install the dependencies from your
signed Fedora repositories, and skip the signature check only for the one file you verified:

```sh
sudo dnf install webkit2gtk4.1 gstreamer1-plugins-good    # dependencies, signature-checked as usual
sudo rpm -Uvh --nosignature opensidian-1.0.1-x86_64.rpm  # install or upgrade; fetches nothing else
```

The RPM requires `gstreamer1-plugins-good`, which audio recordings (WebM/Opus) need to play, so install it with the dependencies above.

Avoid `dnf install --nogpgcheck` here: it also turns off the signature checks for every dependency in the same transaction.

### macOS — Apple silicon and Intel

Download one from the [1.0.1 release](https://github.com/jpzk/opensidian/releases/tag/v1.0.1):

| Download | Choose it if | Minimum macOS |
|---|---|---|
| [universal dmg](https://github.com/jpzk/opensidian/releases/download/v1.0.1/opensidian-1.0.1-universal.dmg) (recommended) | you want one app for both Apple silicon and Intel Macs: open the dmg and drag Opensidian to Applications | 11 on Apple silicon, 10.15 on Intel |
| [Apple silicon zip](https://github.com/jpzk/opensidian/releases/download/v1.0.1/opensidian-1.0.1-macos-aarch64-unsigned.app.zip) | you want an Apple silicon only zip instead of the dmg: unzip it and move `Opensidian.app` to Applications | 11 (Big Sur) |
| [Intel zip](https://github.com/jpzk/opensidian/releases/download/v1.0.1/opensidian-1.0.1-macos-x86_64-unsigned.app.zip) | you want an Intel only zip instead of the dmg: unzip it and move `Opensidian.app` to Applications | 10.15 (Catalina) |

Checksums and signature: [SHA256SUMS](https://github.com/jpzk/opensidian/releases/download/v1.0.1/SHA256SUMS),
[SHA256SUMS.asc](https://github.com/jpzk/opensidian/releases/download/v1.0.1/SHA256SUMS.asc) (see [Verify your download](#verify-your-download)).
Tested on macOS 27 (by the maintainer) and macOS 26 (CI launch smoke on Apple silicon and Intel). Older versions down to the minimum are supported by the toolkit but not tested yet.

**Unsigned, first launch:** the macOS builds are not signed or notarized by Apple yet (signing and notarization are coming soon),
so macOS blocks the first launch of `Opensidian.app` from Applications:

- **macOS 15 (Sequoia) and newer:** open **System Settings › Privacy & Security**, scroll to the message about Opensidian, click **Open Anyway** and confirm.
- **Older macOS (14 and earlier):** right-click (or Control-click) `Opensidian.app` in Applications, choose **Open**, then **Open** again in the dialog.

**Verify on macOS** before the first launch, as in [Verify your download](#verify-your-download) (GnuPG, e.g. `brew install gnupg`, provides `gpg` and `gpgv`):

```sh
shasum -a 256 --ignore-missing -c SHA256SUMS                # every file you downloaded must report OK
gpgv --keyring ./opensidian.gpg SHA256SUMS.asc SHA256SUMS   # key import: step 1 of Verify your download
```

### Windows — x86_64

Download one from the [1.0.1 release](https://github.com/jpzk/opensidian/releases/tag/v1.0.1):

| Download | Choose it if |
|---|---|
| [installer](https://github.com/jpzk/opensidian/releases/download/v1.0.1/opensidian-1.0.1-windows-x86_64-unsigned-setup.exe) (recommended) | you want Opensidian installed: it installs for the current user, no administrator rights needed |
| [portable exe](https://github.com/jpzk/opensidian/releases/download/v1.0.1/opensidian-1.0.1-windows-x86_64-unsigned.exe) | you want the same program without installing it |

Opensidian uses the WebView2 runtime that ships with Windows.

Checksums and signature: [SHA256SUMS](https://github.com/jpzk/opensidian/releases/download/v1.0.1/SHA256SUMS),
[SHA256SUMS.asc](https://github.com/jpzk/opensidian/releases/download/v1.0.1/SHA256SUMS.asc) (see [Verify your download](#verify-your-download)).
SBOM: [opensidian-1.0.1-windows-x86_64.cdx.json](https://github.com/jpzk/opensidian/releases/download/v1.0.1/opensidian-1.0.1-windows-x86_64.cdx.json) (CycloneDX, scanned for CVEs in CI).

**Unsigned, first launch:** the Windows files are not code-signed yet (no Authenticode signature),
so on the first start Microsoft Defender SmartScreen shows "Windows protected your PC".
Check the download first, then click **More info** › **Run anyway**.

**Verify on Windows** before the first launch, in PowerShell:

```powershell
Get-FileHash .\opensidian-1.0.1-windows-x86_64-unsigned-setup.exe -Algorithm SHA256   # the hash must equal ...
Select-String -Path .\SHA256SUMS -Pattern 'windows-x86_64-unsigned-setup\.exe$'   # ... the one listed here
```

For the portable exe, use `.\opensidian-1.0.1-windows-x86_64-unsigned.exe` and the pattern `'windows-x86_64-unsigned\.exe$'`. To check the signature of `SHA256SUMS` itself, see step 1 of [Verify your download](#verify-your-download).

### Arch Linux & Omarchy

[`opensidian`](https://aur.archlinux.org/packages/opensidian) on the AUR builds from the tagged source with `cargo --locked`. On Omarchy, `yay` comes preinstalled:

```sh
yay -S opensidian
```

Without an AUR helper:

```sh
git clone https://aur.archlinux.org/opensidian.git
cd opensidian
less PKGBUILD   # review it first, as with any AUR package
makepkg -si
```

### Nix & NixOS

```sh
nix profile add github:jpzk/opensidian
```

## Verify your download
Put the file(s) you downloaded in one directory together with `SHA256SUMS` and `SHA256SUMS.asc`.

1. **Signature:** `SHA256SUMS` is signed with key `A6E6 9ED6 BC47 79F3 2817  2148 4CC1 AFDE 15B6 4EA3`
   (the same key as v0.9.2, v0.9.3 and v0.9.4):

   ```sh
   curl -LO https://github.com/jpzk/opensidian/releases/download/v1.0.1/SHA256SUMS \
        -LO https://github.com/jpzk/opensidian/releases/download/v1.0.1/SHA256SUMS.asc
   gpg --keyserver hkps://keys.openpgp.org --recv-keys A6E69ED6BC4779F3281721484CC1AFDE15B64EA3
   gpg --export A6E69ED6BC4779F3281721484CC1AFDE15B64EA3 > opensidian.gpg
   gpgv --keyring ./opensidian.gpg SHA256SUMS.asc SHA256SUMS   # accepts only this key
   ```

   Unlike a plain `gpg --verify`, `gpgv` with this one-key keyring rejects a signature made by any other key you may have.

2. **Checksums:** every file you downloaded must report `OK`:

   ```sh
   sha256sum -c --ignore-missing SHA256SUMS
   ```

3. **Build provenance:** v0.9.3 is the first release with GitHub artifact attestations (SLSA provenance).
   They prove each file was built by this repository's `release.yml` workflow on GitHub-hosted runners.
   With the [GitHub CLI](https://cli.github.com/):

   ```sh
   # repeat for each file you downloaded
   gh attestation verify opensidian-1.0.1-x86_64.rpm -R jpzk/opensidian \
     --signer-workflow jpzk/opensidian/.github/workflows/release.yml \
     --deny-self-hosted-runners
   gh release verify v1.0.1 -R jpzk/opensidian   # the release itself (it is immutable)
   gh release verify-asset v1.0.1 opensidian-1.0.1-x86_64.rpm -R jpzk/opensidian   # each file is pinned by the release attestation
   ```

   v0.9.2 and earlier releases have no attestations.

## Build from source
Tested 2026-10-03 on fresh Ubuntu 26.04 LTS and Fedora 44 with Rust 1.98.0
(build ~2.5 min on 4 cores, binary runs and renders on both).

1. System deps. Ubuntu/Debian:

   ```sh
   sudo apt install build-essential libssl-dev libwebkit2gtk-4.1-dev \
     libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev
   ```

   Fedora:

   ```sh
   sudo dnf install gcc gcc-c++ make openssl-devel webkit2gtk4.1-devel \
     gtk3-devel libappindicator-gtk3-devel librsvg2-devel
   ```

2. Rust, if you don't have it (distro rustc is often older than 1.98):

   ```sh
   curl --proto '=https' -sSf https://sh.rustup.rs | sh -s -- --default-toolchain 1.98.0
   . "$HOME/.cargo/env"
   ```

3. Build:

   ```sh
   git clone https://github.com/jpzk/opensidian && cd opensidian/src-tauri
   cargo build --release --locked   # -> target/release/opensidian
   ```

### Packaging for a distribution
If your package manager does the updates, leave the in-app update check out of the build:

```sh
AUTO_UPDATE_FEATURE=false cargo build --release --locked
```

`AUTO_UPDATE_FEATURE` is read at build time only and is `true` when unset. With `false` the
update check is not compiled in: no request to GitHub for new releases, no "Check for updates"
button and no switch for it in Settings. An `updateAuto` key in `~/.opensidian.json` is ignored.
Set it for `cargo test` too if the package runs the tests. Any other value stops the build.

## Nix
The repo ships a flake (Nix 2.4+). It pins nixpkgs unstable and builds with
`--locked` against `src-tauri/Cargo.lock`, so the toolchain and every crate
are pinned.

```sh
nix run .     # build and run
nix build .   # -> result/bin/opensidian, with the desktop file installed
nix develop   # dev shell: rust-analyzer, clippy, rustfmt,
              # clippy, rustfmt and all native deps; then:
              #   cd src-tauri && cargo test --locked
```

On NixOS, the `spawn::tests::switch_alive_probe_reads_proc` test fails:
it hardcodes `/bin/true`, which does not exist there. The flock/landlock
integration tests also need a wider sandbox than the Nix build sandbox
grants, which is why the flake runs `cargo test` from the dev shell and
not as a flake check.

## Licence
GPL-3.0-or-later ([LICENSE](LICENSE)). Read [THIRD-PARTY.md](THIRD-PARTY.md) before redistributing.

## Themes
Most Obsidian community themes work as they are. Ships with **AnuPpuccin** (default), **Material Gruvbox**,
**Minimal** and **Solarized**, unmodified ([THIRD-PARTY.md](THIRD-PARTY.md)).

Sixteen more are made for Opensidian, each dark and light: **Azulejo**, **Breathe**, **Colors**, **De Stijl**,
**Inference**, **Kundalini**, **Lily Pond**, **Pragmatic Curve**, **Pragmatic Edge**, **Sage**, **Seigaiha**, **Swell**,
**Tide & Clay**, **Zen**, **Zenburn** and **eInk**. A vault that lacks one of the twenty gets it when you open the vault;
a theme file that is already there is never overwritten, even if it is another theme of the same name. Zenburn uses the colours of Jani Nurminen's Vim scheme ([THIRD-PARTY.md](THIRD-PARTY.md)).

To add one, put its `manifest.json` and `theme.css` in `<vault>/.obsidian/themes/<Name>/` (folder name =
`"name"` in the manifest) and pick it in **Settings ▸ Appearance ▸ Themes**. CSS snippets go in
`.obsidian/snippets/`. Both reload live. A broken theme shows greyed out with the reason, and the app
stays on AnuPpuccin. In the command palette, the arrow keys preview the "Use theme" rows; Enter keeps one, Escape goes back.

## Community plugins
Off by default. Each vault starts in restricted mode: no community plugin code runs.

**Turning it on.** Open **Settings ▸ Community plugins** and switch **Restricted mode** off. The
choice is per vault and is saved in `~/.opensidian.json`, outside the vault, so a vault you open
cannot turn its own plugins on.

**What that means.** With restricted mode off, the plugins you enable run code from the internet
with your user's rights, the same as in Obsidian. They can run programs, open network connections
and servers, send HTTP requests to any host, and open files and links with your system's default
apps. Apart from the dialog before a program starts (below), there is no per-plugin permission
prompt. Enable only plugins you trust.

**Running programs.** Each time a plugin starts a program, a native dialog names the program,
its arguments, the folder and the plugin, and asks: **Deny** (the default), **Allow once**, or
**Always allow this program**. Always is saved in `~/.opensidian.json` for that vault, plugin
and program, together with a sha256 of the plugin's `main.js` + `manifest.json` and of the
program file, all read from disk by the app. If any of them changes, you are asked again.
The sha256 is of the files on disk, not a proof of the code that is running: a plugin that
rewrites its own files could put the approved bytes back before a spawn and reuse the grant.
Only the dialog can add such a grant; **Settings ▸ Community plugins ▸ Allowed programs** lists
them (an old one is marked outdated and never used) and has a **Revoke** button for each.
Caveat: Always allow lets the plugin run that program again with ANY arguments, without asking.
Arguments can be malicious (for example options that make the program run other commands, or a
script an interpreter reads), and they are not checked again. Allow an interpreter or a shell
(`sh`, `python`, `node`, ...) always only if you would let the plugin run anything.

**Browse.** **Settings ▸ Community plugins ▸ Browse** lists the community plugins. You can search,
sort, and open a plugin to read its details and README. Install, Update and Uninstall download
only from GitHub over HTTPS. The sha256 of every installed file is recorded. Installing does not
enable a plugin; you enable it yourself. Copying a plugin folder into `<vault>/.obsidian/plugins/`
still works.

**Secrets.** Plugins that store secrets (API keys, tokens) use your system keyring through the
Secret Service: gnome-keyring, KWallet or KeePassXC. Secrets are never written to a file. Without
a running keyring, secret storage reports that it is unsupported and those plugins cannot save
secrets.

## Agent prompts
Notes in the vault folder `agent/prompts` are commands in the Agent's prompt box: `/summarize` sends the text of
`agent/prompts/summarize.md`. Details: [docs/agent-prompts.md](docs/agent-prompts.md).

## MCP (agent access)
Off by default, per vault. **Settings ▸ MCP ▸ MCP for this vault** lets a program you run (an AI agent, through the
`opensidian mcp` bridge or the vault's TCP port) read one vault and, if you allow it, propose or
make changes. Every new connection asks you in a native dialog: **Allow** or **Deny**.

**X11.** On X11 any program running as your user can answer that dialog for you (it can send
clicks and keys to other windows). Wayland keeps windows apart; use a Wayland session when you
turn MCP on. A TCP connection from `127.0.0.1` can also come through a forwarder such as
`tailscale serve` or an SSH tunnel. Details: [docs/agent-access.md](docs/agent-access.md).

## Donate

Donation makes it possible! 

bc1qzyh8c8kr8aylywqacsjwau6frzwjqt3cpa603w (BTC)

## AI disclosure

opensidian was built predominantly with AI models. Nearly all of the code, the design docs, and this README were written by Claude (Anthropic's models, via Claude Code) working from prompts, reviews, and corrections by a single human maintainer. The human decided what to build and what the trust model must guarantee, read and pushed back on the output, and ran it; the models wrote most of the lines. Commit messages record the design rationale in the same way — many were drafted by the model and edited by the maintainer.
