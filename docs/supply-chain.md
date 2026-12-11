# Supply-chain checks

Workflow: `.github/workflows/supply-chain.yml` (#188). It is the **one** workflow for CVE
scanning and dependency policy work. Scripts live in `scripts/supply-chain/` (bash + jq + coreutils,
no python/js tooling); their tests are in `scripts/supply-chain/tests/`.

## Triggers (operator decisions 2026-11-17, 2026-11-23)

- push to `main`, `develop` and `release/**`
- push of tags `v*`
- weekly cron (Monday 04:23 UTC), so new advisories show up when no code changes
- `workflow_dispatch` (input `codemirror_rebuild` turns on the opt-in rebuild job; input `ref` picks
  the ref to check out, empty = the dispatched ref)
- `workflow_call`, so `release.yml` (no inputs) and `linux.yml` can call it

**Pull requests (operator 2026-11-23, supersedes the 2026-11-17 "no PR trigger" decision):** every PR
to `develop` / `main` runs this whole workflow through `.github/workflows/linux.yml`
(`pull_request` -> `workflow_call`), so pin-check, cargo audit / deny / vet, the vendored-JS CVE scan,
the VEX check and the gate self-tests gate PRs again, with the same fail-closed jobs as a push run.
There is still no `pull_request` trigger in `supply-chain.yml` itself and never
`pull_request_target`: a fork PR runs with GitHub's read-only `GITHUB_TOKEN` and no secrets, and the
calling job is `permissions: contents: read` (a called workflow can only narrow the caller's token).
`linux.yml`'s `workflow_dispatch` input `pr` tests an open PR's head (`refs/pull/<n>/head`, passed
here as `ref`) without pushing to that PR. See the header of `linux.yml`.

`release.yml` branches named `v<ver>-release` are not matched by `release/**`; releases reach this
workflow through `workflow_call` instead. The concurrency group includes `github.workflow` (the
caller's name under `workflow_call`), so a tag push and a `release.yml` call on the same tag do not
cancel each other.

## Hardening

- Top-level `permissions: contents: read`, no secrets (`github.token` only raises the GitHub API
  rate limit for `osv-install.sh`), `persist-credentials: false`, no caches.
- No job gets `id-token` or `attestations` (attest-sbom was removed with the CI SBOM, 2026-11-19;
  the release SBOM is attested in release.yml).
- Every action is pinned by full commit SHA, the Rust toolchain to an exact release, node and
  esbuild (rebuild job only) by sha256/sha512. Pins are at least 6 weeks old.
- actionlint: `.github/actionlint.yaml` lists `ubuntu-26.04` / `ubuntu-26.04-arm`. Those are
  GitHub-hosted labels that actionlint 1.7.12's built-in table predates. They are not self-hosted
  runners; the file is just how actionlint is told about labels it does not know.

### Exception: the scanners are not pinned

cargo-audit, cargo-deny and cargo-vet (operator decision 2026-11-15) and **osv-scanner** (operator
2026-11-17, #189 item 3: "dont pin scanners in workflow but everything else") always run their
latest release. Everything else stays pinned.

- cargo tools: `cargo install --locked <tool>`. Each job prints a `resolved version` step.
- osv-scanner: `scripts/supply-chain/osv-install.sh` picks the asset for the runner's
  architecture from `uname -m` (`linux_amd64` / `linux_arm64`; any other machine fails closed).
  In supply-chain.yml it makes one call to the GitHub `releases/latest` API, refuses prereleases
  and drafts, checks the asset with `sha256sum -c` against that asset's `digest` from the API, and
  fails closed if there is no digest (same pattern as `opengrep.yml`). It logs the tag, sha256 and
  `--version`.
- Exception to the exception: the release.yml AppImage WebKit CVE gate runs
  `osv-install.sh --pinned` on both arches. The version and one sha256 per arch live in
  `scripts/supply-chain/osv-scanner.pins` (one release, >= 6 weeks old, digests cross-checked
  against the API and the release's `osv-scanner_SHA256SUMS`). There is no API call; an arch without
  a pinned digest, a malformed pin file or a digest mismatch fails the job. The advisory data is
  still live (osv.dev). Bump the pin like any other pinned tool. Tested by
  `tests/osv-install.test.sh`.

Why: these are vulnerability scanners. Advisory DBs and formats keep changing, so an old release
can fail to parse new advisories, or skip them, and the check stops protecting anything. The blast
radius is bounded: the workflow has `contents: read`, no secrets, no caches and no privileged
trigger. A compromised scanner release could make a run pass or fail falsely, but it can't push
code or read secrets.

The cost: runs can't be reproduced by tool version, and a broken new release can turn CI red with
no change here. Check the `resolved version` step first. The exception also overrides the 6-week
rule. At the time of writing osv-scanner resolved to **v2.7.1**
(sha256 `fb7dab19…6ee8`), built 2026-11-09, so it is less than 6 weeks old. That is allowed by the
exception and is exactly the trade-off it accepts.

## Jobs

### audit — cargo audit

`cargo audit --deny warnings` in `src-tauri/`. Checks every crate in `Cargo.lock` against the
RustSec advisory DB. It fails on vulnerabilities and, because of `--deny warnings`, also on
unmaintained, unsound and yanked crates. Ignored ids are in `src-tauri/.cargo/audit.toml` and must
match the VEX (see vex-check).

### deny — cargo deny

`cargo deny --manifest-path src-tauri/Cargo.toml --config deny.toml --locked check`:

- `advisories`: the same RustSec DB, plus a deny on yanked versions. Ignores are in `deny.toml`
  and must match `audit.toml` and the VEX.
- `sources`: only crates.io. Any other registry or git dependency fails. The vendored `glib`
  `[patch]` is a path crate and is allowed.
- `bans`: wildcard version requirements fail. Duplicate versions only warn.
- `licenses`: every dependency license must be on the allow-list. The app crate's own
  GPL-3.0-or-later is an exception for `opensidian` only.

### vet — cargo vet

`cargo vet --locked` in `src-tauri/`. Every crate version needs an audit. That can be our own
(`supply-chain/audits.toml`), an import (mozilla, google, bytecode-alliance, zcash, isrg; pinned in
`supply-chain/imports.lock`) or an exemption (`supply-chain/config.toml`, baseline 2026-11-15).
**A new crate or a version bump without an audit fails** (after landing, see Triggers).

### vendor-js-cve — vendored JS

Source of truth: `ui/vendor/vendor.lock.json`. The old per-library prose notes (one markdown file per library) were
deleted (operator 2026-11-17) and every fact they held moved into the lock: SPDX license, npm
publish date, tarball URL, `dist.integrity`, tarball sha256, files taken (tarball path + sha256 for
each) and `loaded_by`. Each upstream `LICENSE` and `SHA256SUMS` stay beside their library.

`scripts/supply-chain/vendor-verify.sh` proves the lock:

1. registry metadata for `name@version`: `dist.integrity` and `dist.tarball` must equal the lock,
   field by field and as the sha256 of the canonical record `{version, integrity, tarball}` (the
   packument is a mutable index, so the per-version record is what is pinned; #189);
2. download the tarball, verify sha512, extract with `tar`, and require each vendored file to
   match the file at its recorded tarball path byte for byte (sha256);
3. check the version embedded in the bytes (pdfjsVersion, the moment header, MathJax/Prism strings);
4. fail on any file under `ui/vendor` the lock doesn't cover (only `LICENSE`, `SHA256SUMS`,
   `vendor.lock.json` allowed), and on any retired prose notes file that comes back;
5. the lock publish date must equal registry `time[version]` and be ≥ 6 weeks before the entry
   was added.

CodeMirror (`cm6.js`) is an esbuild bundle, so no upstream file matches its bytes. Its build inputs
(`package.json`, `package-lock.json`, `entry.js`, `build.sh`) are committed under
`ui/vendor/codemirror/build/`. The verify script checks every `package-lock.json` integrity
against the registry and the bundle sha256 against the lock.

Only after that passes, `vendor-sbom.sh` writes the vendor SBOM: `pkg:npm` components for mathjax,
pdfjs-dist, prismjs and moment, plus a file component for `cm6.js` that depends on the 22
shipped (non-dev) packages from the CodeMirror `package-lock.json`. esbuild is a dev dependency, is
not shipped and is excluded. The job scans it with osv-scanner (no longer uploaded as an SBOM part, 2026-11-19)
against the VEX-derived config.

### WebKit bundle CVE gate (release.yml job appimage) — the WebKit the portable AppImage bundles

Only the **portable** AppImage bundles WebKitGTK/GTK. The slim AppImage, the .deb and the flatpak
use the system/runtime WebKit and are not covered here (the flatpak runtime is a component in the
SBOM).

The portable AppImage is built by `packaging/ci/appimage-build.sh` from `snapshot.ubuntu.com` at
`SNAP` with every requested package pinned `pkg=version` (#189). The SBOM step runs INSIDE that build container
after the build (no install on the runner host),
so the dpkg database it reads is the one the AppImage was bundled from
(both arches). `scripts/supply-chain/webkit-bundle-sbom.sh`:

- roots: WebKit{Web,Network,GPU}Process, the injected bundle and `libwebkit2gtk-4.1.so.0` (plus the
  app binary if `--bin` is given), found in the same dirs as `build-appimage.sh`;
- `ldd` closure, minus the exclude regex read from `build-appimage.sh`;
- `dpkg -S` → binary package → `dpkg-query` → **source** package + source version;
- one component per source package:
  `pkg:deb/ubuntu/<src>@<srcver>?arch=source&distro=ubuntu-26.04`. Binary package names and sonames
  are kept as properties;
- `libbrotli*` is replaced by `build-appimage.sh`, so it maps to `pkg:github/google/brotli@v1.2.1`;
- fails closed on an unowned library, a library `ldd` cannot resolve (`=> not found`), a missing
  helper or a non-deb distro.

`osv-fixed-gate.sh` then fails the job only on findings that have a `fixed` version for that
package/ecosystem. No-fix-yet findings are listed but don't fail the job.

Decisions and known gaps:

- **Source-package purls.** OSV keys Debian/Ubuntu advisories by source package. Scanning binary
  package names would come out falsely green.
- **Pinned apt (#189).** The scanned set IS the release set: the scan reads the SBOM generated in
  the release build container (the old host-side job's residual gap, runner-image libraries not
  re-installed from the snapshot, is gone). Bumping WebKitGTK means bumping `SNAP` + `PKGS` in
  `appimage-build.sh`, `webkit-apt.sh` and `sbom-local.sh` together (they refuse when they differ).
- **`--bin`.** The release SBOM passes the built opensidian binary, so libraries linked only by the
  app binary (not by WebKit) are in the closure too.

### glib-vendor-check (removed)

Until the tauri 2.13 family, `src-tauri/vendor/glib-0.18.5` (crates.io glib 0.18.5 + the
gtk-rs-core `b5a4071e` backport for RUSTSEC-2024-0429) was wired in by `[patch.crates-io]` and
proven by `glib-vendor-check.sh`. tauri 2.13 / wry 0.58 use gtk 0.19 / webkit2gtk 3 and crates.io
glib 0.22.x, which carries that fix upstream (glib >= 0.20), so the vendor tree, the patch, the
script and its CI job were removed. glib is now an ordinary Cargo.lock crate that cargo audit,
deny and vet check like any other.

### vex-check — ignored advisories

`supply-chain/vex.cdx.json` (CycloneDX 1.6 VEX) is the **single source** for ignored advisories: each
entry has a reason (`analysis.detail`) and an `opensidian:expires` date.
`scripts/supply-chain/vex-check.sh` fails when:

- the RustSec ids in `deny.toml` `[advisories].ignore`, `src-tauri/.cargo/audit.toml` and the VEX
  (not counting resolved entries) differ;
- any expiry is in the past, or an entry has no detail.

**Resolved rule:** an entry with `analysis.state = resolved` (fixed in what we ship, e.g. a
vendored backport; none today, since the glib 0.18.5 backport is gone) must **not** be in either
ignore list. Its detail must name the `scripts/supply-chain/*.sh` that proves the fix.

`vex-osv-config.sh` turns the VEX into an osv-scanner config (`[[IgnoredVulns]]` with id and
aliases, `effectiveUntil` = expiry). The config is written to `$RUNNER_TEMP/osvcfg`, outside the
SBOM dir, because osv-scanner automatically loads an `osv-scanner.toml` next to the scanned file.

To ignore an advisory: add it to the VEX with reason and expiry, **and** to `deny.toml` and
`audit.toml` if it is a RustSec id. Remove it when it expires.

### SBOM — generated in the release build container (release.yml, 2026-11-19 12:47Z)

> Operator: "compute it in the build environment on a github workflow" + "include the stuff for a
> good sbom". Root cause of the old CI SBOM failure (G1): supply-chain.yml generated the WebKit
> part on the ubuntu-26.04 **runner host** after an apt install there, which conflicted with the
> runner image's newer libraries and, when it worked, described the runner rather than the build.

`release.yml` job `appimage` (x86_64 + aarch64) runs `packaging/ci/appimage-build.sh` with
`SBOM_TAG`; inside the same digest-pinned container, right after the build,
`scripts/supply-chain/sbom-local.sh --release` merges:

- `rust-sbom.sh`: `Cargo.lock` → `pkg:cargo` components with crates.io sha256 each; licenses from
  `cargo metadata --all-features` (`license_file` crates: `LicenseRef-cargo-license-file` + a note);
  crates outside the `cargo metadata --filter-platform <arch>-unknown-linux-gnu` resolve are kept
  with `scope: excluded` and a reason. glib 0.18.5 is explicit with its `.crate` sha256 + pedigree.
  Any non-crates.io source fails closed.
- `vendor-sbom.sh`: the vendored JS (after `vendor-verify.sh`), including the 74 npm packages
  bundled in `mermaid.min.js` (`LICENSES-bundled.txt`) as `pkg:npm` components mermaid dependsOn.
- `flatpak-sbom.sh`: runtime `org.gnome.Platform` 49 and the brotli module, with licenses.
- `webkit-bundle-sbom.sh --bin <built ELF> --pkgset <pkgset tsv>`: the portable AppImage WebKit
  closure from the container's dpkg database; per source package the DEP-5 license and the SHA-256
  of every binary `.deb` (from the snapshot index apt verified).

`sbom-merge.sh -t <tag>` sets the root (license GPL-3.0-or-later, version + purl
`pkg:github/jpzk/opensidian@<tag>`). `sbom-local.sh --release` refuses `--skip`, records
commit/dirty/parts/skipped/arch in `metadata.properties` (`opensidian:sbom-local:*`; skipped must be
empty), then requires `sbom-validate.sh --release` (jq structural CycloneDX 1.6 check: there is no
pinned JSON-schema validator without a new dependency) and `license-policy.sh` (G7) to pass.
Output: `opensidian-<ver>-<arch>.cdx.json` + `.sha256`, attested and attached to the draft.

The WebKit bundle CVE gate (formerly supply-chain.yml `webkit-bundle-cve`) runs in the same
`appimage` job on that in-container WebKit part, both arches, and stays **blocking**.
Locally, `sbom-local.sh` (without `--release`) still works: `--webkit podman` recreates the build
container, `--skip webkit` is recorded in the SBOM.

### Windows x86_64 — build, SBOM, CVE scan (windows.yml, called by release.yml)

The Windows port (da2c0bb) is built by `.github/workflows/windows.yml`. That workflow is reusable
(`workflow_call` from release.yml job `windows`, plus `workflow_dispatch`) and keeps the #420 guard:
it runs only on `main`, `release/**`, `v*-release` and `v*` tags, never on `develop` or a feature branch.
Its rows in the supply-chain picture:

- **cargo audit / cargo deny / cargo vet**: these read `src-tauri/Cargo.lock`. The lockfile holds every
  target's crates (`windows*`, `webview2-com*`, ...), so Windows crates are covered with no extra
  setting. `deny.toml` `[graph]` has no `targets` list, which makes cargo-deny check all platforms.
  Do **not** add a `targets` list unless it includes `x86_64-pc-windows-msvc` as well as the Linux and
  macOS triples.
- **SBOM**: job `sbom` (ubuntu-26.04, needs `build`). It runs `rust-sbom.sh --metadata <all-features>
  --resolve <cargo metadata --locked --filter-platform x86_64-pc-windows-msvc> --target
  x86_64-pc-windows-msvc`, then `vendor-sbom.sh`, then `scripts/supply-chain/windows-sbom.sh`.
  windows-sbom.sh keeps only the crates in the Windows resolve and fails closed when a Linux-only or
  macOS-only crate is left in. Non-cargo components come from the build job's
  `build-info-windows-x86_64.env`:
  - Windows (the OS root);
  - the WebView2 Runtime: evergreen and **required, not bundled**;
  - the WebView2Loader linkage;
  - the MSVC C runtime, as linked according to `dumpbin /dependents` (VCRUNTIME static/dynamic,
    UCRT from the OS);
  - Inno Setup, with the version and the sha256 of `ISCC.exe` and `Setup.e32`.

  Then `sbom-validate.sh --release` and `license-policy.sh` run. The output is
  `opensidian-<ver>-windows-x86_64.cdx.json` + `.sha256`, uploaded as artifact
  `sbom-windows-x86_64`, attested and attached to the draft by release.yml.
- **CVE gate**: in the same `sbom` job, osv-scanner (pinned by `osv-install.sh`) scans the Windows SBOM
  against `supply-chain/vex.cdx.json`. The gates are `osv-fixed-gate.sh` and the strict VEX gate, the
  same as macOS. The gate is blocking: draft-release needs `windows`.
- **After release**: `sbom-scan.yml` (every `*.cdx.json` release asset, category
  `sbom-windows-x86_64`), the `sbom-crosscheck.sh` osv-scanner vs grype comparison (release assets;
  `fetch-run` takes `sbom-windows-*` artifacts) and cvewatch (every `*.cdx.json` asset) pick the
  Windows SBOM up by name pattern.
- **Unsigned**: there is no Authenticode signature yet. The installer and the portable exe are
  labelled UNSIGNED in the release.yml header and in the release notes.

### license-policy — the SBOM's licenses

`scripts/supply-chain/license-policy.sh <sbom>`: every component (and the root) must carry a
license; SPDX expressions are evaluated (AND/OR/WITH); allowed = `deny.toml` `[licenses] allow`
(read from deny.toml, no copy) + `extra_allow` in `license-policy.json` (ISC). Anything else needs an
exception in `license-policy.json` with a match (purl/bom-ref prefix) and a reason. Fails closed.

### gate-tests — the gates still fail on their fixtures

Runs every `scripts/supply-chain/tests/*.test.sh`. Each test runs its gate on the repo (must pass)
and on scratch copies / stubs (must fail): past-expiry and missing VEX entries, a
`pdfjs-dist@4.1.392` SBOM (CVE-2024-4367), an unlisted file in `ui/vendor`, a flipped vendored
byte, a yanked or edited glib, an `ldd` "not found", a git crate named `opensidian`, a failed or
malformed osv-scanner run. A gate that silently stops failing turns this job red.

**Formerly red, fixed:** `npm moment@2.30.1`, GHSA-4p3w-j4w9-5jqw / CVE-2026-17495 (path traversal
via a crafted non-string locale name). moment is exposed to plugins as `require("obsidian").moment`,
so `not_affected` couldn't be proven and it was never suppressed. Fixed by vendoring moment 2.31.0
(published 2026-09-15, 63 days before it was added, six-week rule), with `package/LICENSE` shipped
unmodified as `ui/vendor/moment.LICENSE`; vendor-verify proves both files against the tarball.

**chrono unmaintained:** RUSTSEC-2026-0543 (informational, no vulnerability) hit chrono 0.4.45,
which comes in transitively through serde_with (tauri-utils). It is `in_triage` in the VEX and in
both ignore lists, expiring 2027-05-15, the same as the other unmaintained transitive crates.

Local test scan (vendor + rust + flatpak): 499 scanned packages, 12 VEX ignores applied,
0 findings.

### attest-sbom (removed 2026-11-19)

Removed with the host-side CI SBOM. The release SBOM is attested in `release.yml` job `appimage`
with `actions/attest-build-provenance` (same as every other asset; not in dispatch dry runs):
`gh attestation verify opensidian-<ver>-<arch>.cdx.json --repo jpzk/opensidian`.

### codemirror-rebuild (opt-in)

Runs on the weekly cron, or on `workflow_dispatch` with `codemirror_rebuild: true`. It is the only
job with node tooling:

- node v24.21.0 LTS (2026-09-07), tarball sha256 pinned and checked with `sha256sum -c`;
- esbuild 0.28.2 (2026-08-08), pinned through the `package-lock.json` sha512 integrity
  (`npm ci --ignore-scripts`, registry.npmjs.org only);
- **network isolation:** both esbuild calls run under `sudo unshare --net` (loopback only, dropped
  back to the runner uid). The step first proves that a curl to the registry *fails* inside that
  wrapper;
- `build.sh check` (dependency publish dates ≤ the recipe CUTOFF, 2026-11-27 since round 2), then `cm6.js` sha256 must equal
  `vendor.lock.json` `bundles[codemirror].sha256`.

**Reproducibility:** tested (round 2, 2026-12-04: node v24.21.0 sha256-pinned, esbuild 0.28.2 from the lock, built twice on
the shared test box, without the netns wrapper), the rebuild is **byte-for-byte identical**: sha256
`6bf7ee9dfdd49bf82bd1adb231ea71a50dde56f4310ee366386190f962e5f8b7`, 651934 bytes. A flipped-byte
copy fails. CI confirmation on node 24.21.0 is recorded in the PR / goal progress notes.

### release.yml integration

`release.yml` has a job `supply-chain: uses: ./.github/workflows/supply-chain.yml` (no inputs, job
permissions `contents: read` only, since no called job attests anything any more).
`draft-release` needs `[appimage, sums, supply-chain]`, so EVERY remaining supply-chain gate and the
appimage job's SBOM / license-policy / WebKit CVE gates must be green before a draft is staged.
The draft has 15 CI assets: the ten packages, SHA256SUMS, and `opensidian-<ver>-<arch>.cdx.json` +
`.sha256` per arch.

**The SBOM is not listed in SHA256SUMS**; it has its own `.sha256` and attestation.

## Adding or updating a dependency

1. Change `Cargo.toml` and commit the updated `Cargo.lock`.
2. Run the checks locally with the latest tools, like CI does, **before** merging (CI only checks
   after landing):
   ```sh
   cargo install --locked cargo-vet   # likewise cargo-deny, cargo-audit
   cd src-tauri && cargo vet
   ```
3. If `cargo vet` reports an unvetted crate: import (`cargo vet` without `--locked`, commit
   `imports.lock`), audit it yourself (`cargo vet inspect` / `diff`, then `certify`), or, as a last
   resort, `cargo vet add-exemption` with a reason in the PR.
4. New license → `[licenses].allow` in `deny.toml`. Git dependency → `[sources].allow-git`, pinned
   by `rev`.
5. Ignoring an advisory → VEX entry plus `deny.toml` + `audit.toml` (see vex-check).
6. Vendored JS → update `ui/vendor/vendor.lock.json` (registry integrity, tarball URL, publish
   date ≥ 6 weeks old, per-file tarball path + sha256), then run
   `scripts/supply-chain/vendor-verify.sh`. Younger releases need an `age_exemption`: a security fix
   (`{reason: "security-fix", advisories: [GHSA/CVE ids], approved}`, any age) or an operator waiver
   (`{reason: "operator-waiver", approved}`, still ≥ 7 days old when added; operator decision
   2026-12-04). For the CodeMirror bundle the waiver sits on the bundle entry and covers its
   package-lock packages.

## Limits

- **Advisory DBs (RustSec, OSV) are not pinned.** cargo audit, cargo deny and osv-scanner fetch them fresh on every
  run. A red run with no code change usually means a new advisory was published, so use the weekly
  schedule as an alarm. It also means results can't be reproduced bit for bit.
  Example: RUSTSEC-2026-0543 (chrono 0.4.45 unmaintained, informational, no vulnerability; chrono
  comes in transitively through serde_with / tauri-utils) turned `cargo audit` red with no code
  change. It is ignored in both `src-tauri/.cargo/audit.toml` and `deny.toml`, expiring 2027-05-15,
  the same as the other unmaintained transitive crates and the same exception #188 carries.
- **cargo vet trusts people, not code.** Imported audits are only as good as the organisations
  behind them. Exemptions in the baseline were not audited. They only freeze today's graph.
- `cargo vet --locked` does not pick up audits that importers publish later, so run `cargo vet` (or
  `cargo vet regenerate imports`) on purpose to refresh `imports.lock`.
- A git dependency for a crate version that is already exempted or audited still passes cargo vet.
  That case is caught by cargo deny `sources` (`unknown-git = "deny"`), so keep both checks.
- The GitHub Actions themselves are only SHA-pinned (pin-check enforces the SHA), not scanned.
- None of these checks catch malicious code in an already-trusted version, or a compromised build
  environment. Pinning plus the 6-week age rule just shrinks that window, and the three scanners
  are deliberately outside it (see the exception above).

## pin-check (#189)

`scripts/supply-chain/pin-check.sh` fails CI (`supply-chain.yml` job `pin-check`) when any build,
CI, packaging or bundled dependency is not pinned to an exact version **and** a content hash:

- `uses:` without a 40-hex commit SHA (local `./` actions excepted)
- `image:` / `container:` / `FROM` / `podman|docker pull|run|create` without `@sha256:<64 hex>`
- `apt-get install` without `pkg=version`, `dnf install` without `pkg-version-release`
- `cargo install` without `--locked` and `--version`
- `flatpak install` without `--commit=<64 hex>`
- `curl`/`wget` downloads without a `sha256sum`/`sha512sum` check within 6 lines, unless a
  `gpgv`/`sqv` line within 6 lines verifies the same output file, fails closed (`|| die` /
  `|| exit N`, never `|| true`, not piped) and uses a `--keyring` that is a committed repo file
  listed with its sha256 in `supply-chain/keyrings.tsv` (no host or downloaded keyring; the
  script re-checks that sha256 at runtime); `curl … | sh`
- `npm`/`npx`/`yarn`/`pnpm`/`bun`/`pipx`/`go install` (forbidden), `pip install` without `--require-hashes`

Exceptions live in `supply-chain/pin-allow.tsv` (TAB-separated: rule, path, needle, expiry, scanner,
reason). An entry needs a reason and an unexpired `YYYY-MM-DD`; an entry that no longer matches
anything is itself a finding. The scanner exception is a *named* list (semgrep, opengrep,
cargo-audit, cargo-deny, cargo-vet, osv-scanner): a scanner entry's needle must contain the
scanner's name, so the exception cannot cover anything else, even inside a scanner job.
Self-test: `bash scripts/supply-chain/tests/pin-check.test.sh` (one red fixture per rule, plus
mutations that unpin one thing each in an all-green fixture tree).

### AppImage build environment (#189 item 1)

The slim and portable AppImages (and the binary the rpm/deb wrap) are built by
`packaging/ci/appimage-build.sh` inside `ubuntu:resolute-20261105.1` pinned by its
multi-arch manifest-list digest. apt reads only `snapshot.ubuntu.com` at `SNAP`
(resolute, -updates, -security; main, universe), with the archive signatures still
checked. The image's own packages are upgraded to that snapshot first, so no image
library older than the snapshot is bundled. Every requested package is pinned
`pkg=version`, and the script fails if the installed version differs or if its `.deb`
sha256 differs from `packaging/ci/appimage-snapshot.lock.tsv` (one row per package
and arch, written by `scripts/supply-chain/snapshot-resolve.sh`). Everything they pull
in is fixed by the frozen snapshot. The `ubuntu-26.04` runner floats by design, but it
is only the host that runs podman: nothing it ships is compiled in or bundled.

**Snapshot age (operator decision 2026-11-19).** The AppImage build env, and the image
it sits on, track the NEWEST dated snapshot: distro security updates in the bundled
WebKit closure must not wait 6 weeks. This is an explicit exception to the 6-week age
rule for this snapshot only. It is still a fixed dated pin, never `/latest`. Every other
dependency keeps the 6-week rule, including the flatpak host packages in
`packaging/flatpak/runtimes.sh`, which therefore stay on their own older `SNAP`.

Each build records two workflow artifacts, `appimage-pkgset-<ver>-<arch>`:
- `pkgset-<ver>-<arch>.tsv`: every installed package with its name, version, arch
  and the sha256 of the `.deb`. This is the SBOM input for #188.
- `libset-<ver>-<arch>.tsv`: the sha256 of every library in the portable AppDir.
  Two builds of the same tag must produce identical files.

Rust 1.98.0 comes from the dist tarball. The script checks
`channel-rust-1.98.0.toml` against `RUST_MANIFEST_SHA256`. The per-arch `xz_hash`
in that manifest must equal `RUST_XZ_SHA256_<arch>`, and the tarball must match it.

**Bump the snapshot** weekly (`snapshot-bump.yml` proposes it as a PR), or when the
WebKit bundle CVE gate reports a fix newer than `SNAP`:
1. Take the newest snapshot timestamp that is already in the past (a fixed
   `YYYYMMDDTHHMMSSZ`, never `/latest`) and the newest `resolute-*` image tag. The
   snapshot must not be older than the image.
2. Read `docker-content-digest` from the registry for the tag's manifest list, and
   check that it contains both linux/amd64 and linux/arm64/v8. Set `DIGEST` (and
   `WK_IMG` in `sbom-local.sh`).
3. Run `scripts/supply-chain/snapshot-resolve.sh <SNAP> <PKGS names> jq libjq1 >
   packaging/ci/appimage-snapshot.lock.tsv`. It checks the committed keyring against its sha256 in
   `supply-chain/keyrings.tsv`, every InRelease signature (gpgv, that keyring only) and
   every `Packages.xz` sha256, picks the highest version across the three pockets (what
   apt does), and fails if a package is missing or differs between amd64 and arm64.
   Copy the versions into `PKGS` here and in `scripts/supply-chain/sbom-local.sh` and
   `scripts/supply-chain/webkit-apt.sh`; both refuse to run while they differ.
4. Run the dry-run release. The CVE gate must pass without new VEX. Diff `pkgset`
   against the previous snapshot and review what changed.

**Bump Rust**: see "Rust toolchain" below. In this script set `RUST`, copy
`RUST_MANIFEST_SHA256` and both `xz_hash` values from the manifest. The script refuses
to run if `RUST` differs from `rust-toolchain.toml` or its sha256 from
`rust-toolchain.sh`.

### Flatpak build environment (#189 item 2)

`packaging/flatpak/runtimes.sh` sets up the flatpak job in `release.yml`:
- `host`: the runner's apt reads only `snapshot.ubuntu.com` at its own `SNAP` (6-week rule; the
  AppImage build env is the only cutting-edge snapshot). It installs `flatpak`, `flatpak-builder` and `elfutils` as
  `pkg=version`, then checks the installed versions.
- `remote`: adds flathub from `flathub.flatpakrepo` after checking its sha256
  (`FLATHUB_REPO_SHA256`). The file carries flathub's GPG key, so a changed key fails
  here. flatpak then checks every pulled commit's signature against that key.
- `log`: prints each pinned commit with its date, plus the newest flathub commits of
  the ref. This is the input for a bump.
- `install`: installs `org.gnome.Platform//49`, `org.gnome.Sdk//49` and
  `org.freedesktop.Sdk.Extension.rust-stable//25.08` with `--no-related`, moves each
  one to its pinned commit (`flatpak update --commit=`), and checks the deployed commit
  (`flatpak info --show-commit`). It fails if a commit is younger than 6 weeks, or if
  anything other than the 3 pinned refs is installed. The build log has one
  `PINNED <ref> <commit>` line per ref.

A branch such as `//49` is not a pin, because flathub moves it with every runtime
update. Each `COMMIT_<ref>` is a full 64-hex ostree commit for each arch. pin-check
accepts `--commit="$VAR"` only when every `VAR=` assignment in the file is 64 hex. The
flathub submission of `com.madewithtea.opensidian` must build against the same commits.

**Bump a runtime commit** for a runtime security update, or a new GNOME branch:
1. Read the `log` step of the last release run. For each ref and arch, pick the newest
   commit that is at least 6 weeks old. A new branch also means updating the manifest's
   `runtime-version` and the `REF_*` lines.
2. Set the six `COMMIT_*` values. Run the dry-run release, and check the `PINNED`
   lines and the flatpak artifacts.
3. Bump `HOST_PKGS` together with `SNAP`, using the same procedure as the AppImage
   snapshot, against the `resolute` indexes for both arches.

### Rust toolchain (#189 item 5)

`rust-toolchain.toml` names the channel (an exact `x.y.z`, never `stable`) and the
components. A version is not a pin, so `scripts/supply-chain/rust-toolchain.sh`:
1. downloads `channel-rust-<channel>.toml` and checks it against `RUST_MANIFEST_SHA256`
   in the script (the `.sha256` file next to it on the server is not a pin: it comes
   from the same place);
2. runs `rustup toolchain install`, which checks every component against that manifest;
3. checks that the installed `rustc -vV` commit-hash is the manifest's `[pkg.rustc]`
   `git_commit_hash`. The log has one `PINNED rust <v> rustc <commit>` line.

The `supply-chain.yml` jobs install Rust through this script. The AppImage build
installs from the dist tarball (above) and checks the same channel and sha256. The
build box (`bin/hz/release-build.sh` in the harness) must use the same channel.

**Bump the toolchain**: pick a release at least 6 weeks old. Set `channel` in
`rust-toolchain.toml`, `RUST_TOOLCHAIN` in `release.yml` and `supply-chain.yml`, and
`RUST`, `RUST_MANIFEST_SHA256` and both `RUST_XZ_SHA256_<arch>` in
`packaging/ci/appimage-build.sh`. Set the same `RUST_MANIFEST_SHA256` in
`rust-toolchain.sh`. Check the value with
`bash scripts/supply-chain/rust-toolchain.sh --manifest-only`.

### Web build (wasm32) (goal/wasm, 2026-12-09)

The browser build (`scripts/web-build.sh`, `docs/web.md`) adds no new toolchain. It
uses the same Rust and manifest pin, plus one target, and one tool. There is no npm,
node, bundler or python anywhere in it.

- **Target**: the channel stays `1.98.0`; only `wasm32-unknown-unknown` is added, and
  NOT through `rust-toolchain.toml`. rustup installs every `targets` entry there on the
  first proxy call (`cargo metadata` included), so a read-only or offline `RUSTUP_HOME`
  fails every desktop cargo command. That happened on the shared box on 2026-12-09
  (permission denied in the shared rustup tmp), and the flatpak sandbox and CI caches
  would hit the same thing. Instead, `scripts/web-build.sh` adds the target for the same
  channel: `rustup target add wasm32-unknown-unknown --toolchain 1.98.0`. If that
  `RUSTUP_HOME` is not writable, it uses its own scratch `RUSTUP_HOME`/`CARGO_HOME`
  outside the repo. Either way, rustup checks the `rust-std` component against the same
  `channel-rust-1.98.0.toml` that `rust-toolchain.sh` pins with `RUST_MANIFEST_SHA256`.
  Desktop builds never download the wasm target.
- **No rustup at all (shared box, read-only toolchain)**: the build calls the 1.98.0
  toolchain binaries directly and adds a scratch sysroot next to them. The chain of
  checks, all against pins already in the repo:
  1. `channel-rust-1.98.0.toml` must hash to `RUST_MANIFEST_SHA256`
     (`3f7d139b…9489a`, the same pin `rust-toolchain.sh` uses). Its `.asc` signature
     also verifies with the Rust release key `108F 6620 5EAE B0AA A8DD 5E1C 85AB 96E6
     FA1B E5FE`.
  2. `rust-std-1.98.0-wasm32-unknown-unknown.tar.xz` (dist 2026-08-20) must match that
     manifest's `xz_hash`, which is
     `3bb537c09555b96020a38a3a8810c38908b194eff3c2cb6184a45dda5c6828de`.
  3. Only `lib/rustlib/wasm32-unknown-unknown` is extracted into
     `<scratch>/wsys/lib/rustlib/`. The host `x86_64-unknown-linux-gnu` dir is symlinked
     next to it, which supplies `rust-lld`. The build then passes
     `RUSTFLAGS="--sysroot <scratch>/wsys"` together with
     `--target wasm32-unknown-unknown`. With `--target`, cargo gives RUSTFLAGS only to
     target crates, so build scripts and proc-macros still use the host sysroot.
     RUSTFLAGS is REPLACED, not appended to: the box env script sets a host-only
     `-C link-arg=-Wl,-rpath-link,...`, which `rust-lld -flavor wasm` rejects when the
     cdylib (crates/web) is linked. An rlib (crates/core) has no link step, which is
     why appending looked fine at first.
  Verified on the box 2026-12-09:
  `cargo build -p opensidian-core --target wasm32-unknown-unknown --locked` finishes,
  and Cargo.lock is unchanged.
- **wasm-bindgen family is held at the 2026-09-25 release.** wasm-bindgen-cli has to
  equal the locked `wasm-bindgen` crate exactly, because its glue format changes with
  every patch release. The lock had `0.2.130`, published 2026-10-30, which was 40 days
  old on 2026-12-09. That is under the 6-week rule for a newly added tool. So the
  family was moved back one release in `src-tauri/Cargo.lock`. Every one of these
  versions was published 2026-09-25 (75 days old) and none is yanked:
  - `wasm-bindgen =0.2.129`
  - `wasm-bindgen-macro =0.2.129`
  - `wasm-bindgen-macro-support =0.2.129`
  - `wasm-bindgen-shared =0.2.129`
  - `wasm-bindgen-futures =0.4.79`
  - `js-sys =0.3.106`
  - `web-sys =0.3.106`
  - `wasm-bindgen-cli =0.2.129` (tool, not in the lock)

  `0.2.129` depends on `once_cell` (already locked, 1.21.4). Nothing else changed.
  All reverse dependencies in the lock accept these versions: iana-time-zone,
  reqwest, softbuffer, uuid, wasm-streams and web-time. They require at most
  `wasm-bindgen ^0.2.108`, `js-sys ^0.3.85`, `web-sys ^0.3.85` and
  `wasm-bindgen-futures ^0.4.58`. The desktop build compiles none of these crates,
  because they are only pulled in on wasm targets. The checksums are the crates.io
  checksums. The cargo vet exemptions in `src-tauri/supply-chain/config.toml` moved
  to the same versions.
- **wasm-bindgen-cli** is installed by `web-build.sh` with
  `cargo install wasm-bindgen-cli --version =<locked> --locked --root <scratch>`. The
  `<locked>` version is read from `src-tauri/Cargo.lock`, so the crate and the tool
  cannot drift. `--locked` uses the dependency lock published with the CLI. The
  script aborts if `wasm-bindgen --version` is not the locked version. The tool goes
  into `$WEB_TOOLS` (default `<cargo target dir>/web-tools`, which git ignores), never
  into `~/.cargo/bin`. Verified on the box 2026-12-09 (commit `bbb3be0b`): the install
  takes about 3 minutes and its published lock has 254 packages. A lock that ships
  inside a crate can only name versions that already existed when that crate was
  published, so every one of the 254 is at least as old as the CLI (2026-09-25,
  75 days). cargo prints two kinds of warning for it:
  - Five lock entries were yanked after the CLI was published: `serde`,
    `serde_core` and `serde_derive` 1.0.229, `pin-project-lite` 0.2.17 and
    `yoke-derive` 0.8.3. `--locked` still uses them.
  - `buf_redux` 0.8.4 and `multipart` 0.18.0 are flagged for future incompatibility.
    Only `wasm-bindgen-test-runner` pulls them in, and the web build never runs it.
  All of these are build-time tool dependencies. None of their code ends up in
  `dist/`: the shipped wasm is built from `src-tauri/Cargo.lock` only, and the
  wasm-bindgen glue is generated text.
- **New crates** used by `crates/core` and `crates/web` follow "Adding or updating a
  dependency" below. Each one is an exact `=` pin that is already in the lock where
  possible, published at least 6 weeks before 2026-12-09, and has a vet audit or
  exemption, and `cargo deny check` passes.
- **To bump**: move the whole family together (crates.io publishes them in the same
  minute). Pick a release at least 6 weeks old, update the lock with
  `cargo update -p wasm-bindgen --precise <v>`, and update the vet exemptions.
  `web-build.sh` picks up the matching CLI version by itself.

### Scanners

cargo-audit, cargo-deny and cargo-vet (and semgrep/opengrep/osv-scanner) are the
named exception in `pin-allow.tsv` (see the top of this file). They have no bump
procedure: CI installs the latest release and logs its version. If a scanner release
breaks CI, fix the config or the finding. Do not pin the scanner around it.

### Runner images and Android

- The GitHub-hosted runner (`ubuntu-26.04`) floats by design (#189 item 8). Every
  build that ships runs inside a pinned container or a pinned flatpak runtime, so
  the runner only hosts podman/flatpak. Nothing from the runner is compiled in or
  bundled. The host tools it does install (flatpak, flatpak-builder, elfutils) come
  from the pinned snapshot.
- Android (#189 item 7): `develop` has no Android build. There is no Gradle project,
  wrapper, SDK or NDK in the tree, so there is nothing to lock yet. The android-merge
  branch is not part of this pin. When it lands it must add Gradle dependency locking
  (`gradle.lockfile`), `gradle/verification-metadata.xml` with sha256 for every
  artifact, the wrapper's `distributionSha256Sum`, and pinned SDK/NDK/build-tools
  versions with checksums. pin-check will be extended to cover them then.
