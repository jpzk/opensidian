#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-or-later
# LINUX PR TEST STAGE (.github/workflows/linux.yml): the full cargo test + a build of src-tauri,
# inside the SAME pinned Fedora 44 environment the release AppImages are bundled in (the release binary itself
# is compiled in Debian 13 since #668; linux.yml job glibc-floor builds it that way).
#   linux-test.sh <opensidian-tree>        (needs podman + curl on the host; host arch = uname -m)
# Env = packaging/ci/fedora-env.sh (fedport 2026-11-28), exactly as packaging/ci/appimage-build.sh uses
#   it: the digest-pinned Fedora 44 OCI image + EVERY rpm of packaging/ci/fedora-pkgset.lock.tsv
#   (sha256 + rpm -K against the image's Fedora 44 key, rpm -U, no repo, installed set == lock).
#   One lock, one script: this test env cannot drift from the release build env.
# Rust: literal pins here (pin-check.sh checks them statically) that must EQUAL appimage-build.sh's:
#   version + dist manifest sha256 (= scripts/supply-chain/rust-toolchain.sh) -> per-arch xz_hash
#   == pin -> tarball sha256 == pin; installed rustc must be the pinned version.
# Runs:  cargo test --locked --no-fail-fast  (src-tauri, = box T0 scope), then the same in
#        src-tauri/mcp-core (its own Cargo.lock; a path dependency, so the app run never runs its tests), then
#        cargo build --locked --profile devfast  (a build that does not reuse the test profile).
#        Then packaging/ci/bases-dchecks.sh on the test log: Bases D-1..D-7 named tests ran + passed.
# ONLY=bases (linux.yml job bases-aarch64, #785): same pinned env, but only the lib, bases_corpus and bases_fuzz test
#        targets, debug, with the cargo DEFAULT test-thread stack (RUST_MIN_STACK unset). Gate: rc 0 AND the named deep-nesting
#        YAML tests ran and passed. No floors, no mcp-core, no devfast build.
# Gate:  cargo test rc must be 0 AND the passed counts must reach the floors (a run that silently
#        lost tests fails): TOTAL_MIN (all test binaries + doctests) and LIB_MIN (the crate unittests: the src/main.rs test binary).
#        mcp-core: its own rc must be 0 and its passed count must reach MCORE_MIN (all its test binaries).
#        Defaults = the coordinator box count for develop 3b46919 (2026-11-23): 669 total / 592 lib.
#        MCORE_MIN default = the box count of mcp-core on the Agent access integrity branch.
# Output: $OUT (default <tree>/dist/linux-test) cargo-test.log, mcp-core-test.log, cargo-build.log, rpm.log,
#         pkgset.tsv, summary.txt. Nothing is cached: the cargo home lives in $OUT/cargo-home
#         (fresh per run, never restored from or saved to any cache).
set -euo pipefail
T=$(readlink -f "${1:?tree}")
say(){ echo "[$(date +%H:%M:%S)] [linux-test] $*"; }
die(){ say "FAIL: $*"; exit 1; }
TOTAL_MIN=${TOTAL_MIN:-669} LIB_MIN=${LIB_MIN:-592} MCORE_MIN=${MCORE_MIN:-373}
case "$TOTAL_MIN$LIB_MIN$MCORE_MIN" in *[!0-9]*) die "TOTAL_MIN/LIB_MIN/MCORE_MIN must be integers";; esac
ONLY=${ONLY:-}
case "$ONLY" in ''|bases) ;; *) die "ONLY must be empty or bases";; esac
HERE=$(cd "$(dirname "$0")" && pwd)
AB=$HERE/appimage-build.sh; FE=$HERE/fedora-env.sh
[ -s "$AB" ] && [ -s "$FE" ] || die "missing $AB or $FE"
RUST=1.98.0
RUST_MANIFEST_SHA256=3f7d139b73bbbd0004ef6e58b430831c68cdad2b1f64ee2eb35d54c09199489a
RUST_XZ_SHA256_x86_64=ed8ee2df70909c88cbaf87a6cfa3920dac00b537de12a6abe6906641e0f5952f
RUST_XZ_SHA256_aarch64=ac9283184301aeed06ecc9f5aa4c1be7041e18a1b197b6cb6c5d162d98f566da
# abv <NAME>: the value of appimage-build.sh's top-level NAME= line ("..." or bare, comment cut)
abv(){ sed -n "s/^$1=\"\([^\"]*\)\".*/\1/p; t; s/^$1=\([^ \"]*\).*/\1/p" "$AB" | head -1; }
for n in RUST RUST_MANIFEST_SHA256 RUST_XZ_SHA256_x86_64 RUST_XZ_SHA256_aarch64; do
  [ "${!n}" = "$(abv "$n")" ] || die "$n here != $n in appimage-build.sh (update linux-test.sh with the release pins)"
done
grep -qE 'bash "?(\$T/)?packaging/ci/fedora-env\.sh"? install' "$AB" || die "appimage-build.sh does not build in fedora-env.sh (one env for both)"
[ "$RUST" = "$(sed -n 's/^channel *= *"\([^"]*\)".*/\1/p' "$T/rust-toolchain.toml")" ] || die "rust-toolchain.toml channel != $RUST"
grep -q "^RUST_MANIFEST_SHA256=$RUST_MANIFEST_SHA256 " "$T/scripts/supply-chain/rust-toolchain.sh" || die "rust-toolchain.sh manifest sha256 != $RUST_MANIFEST_SHA256"
ARCH=$(uname -m)
case "$ARCH" in x86_64|aarch64) ;; *) die "unsupported arch $ARCH";; esac
TGT=$ARCH-unknown-linux-gnu
eval "RSHA=\$RUST_XZ_SHA256_$ARCH"
command -v podman >/dev/null || die "no podman"
OUT=$(readlink -f "${OUT:-$T/dist/linux-test}"); rm -rf "$OUT"; mkdir -p "$OUT/cargo-home"
IMG=$(bash "$T/packaging/ci/fedora-env.sh" image) || die "fedora image"   # literal path: pin-check var_pinned
RPMS=${FEDORA_RPM_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/opensidian-appimage/rpms-$ARCH}
bash "$FE" fetch "$RPMS" || die "fedora-env.sh fetch"
say "tree $T  arch $ARCH  image $IMG  lock $(sha256sum "$HERE/fedora-pkgset.lock.tsv" | cut -d' ' -f1)  rust $RUST  floors $TOTAL_MIN/$LIB_MIN mcp-core $MCORE_MIN"

# ---- rust toolchain: manifest sha256 -> per-arch hash -> tarball sha256 (as appimage-build.sh) ----
M=$OUT/channel-rust-$RUST.toml
curl -4 -fsSL --proto '=https' -m 120 -o "$M" "https://static.rust-lang.org/dist/channel-rust-$RUST.toml"
echo "$RUST_MANIFEST_SHA256  $M" | sha256sum -c - || die "rust $RUST dist manifest sha256 mismatch"
MH=$(awk -v H="[pkg.rust.target.$TGT]" '$0==H{f=1;next} /^\[/{f=0} f&&/^xz_hash /{gsub(/"/,"",$3);print $3}' "$M")
MU=$(awk -v H="[pkg.rust.target.$TGT]" '$0==H{f=1;next} /^\[/{f=0} f&&/^xz_url /{gsub(/"/,"",$3);print $3}' "$M")
[ "$MH" = "$RSHA" ] || die "rust manifest xz_hash for $TGT is '$MH', pinned $RSHA"
RT=$OUT/rust-$RUST-$TGT.tar.xz
curl -4 -fsSL --proto '=https' -m 900 -o "$RT" "$MU"
echo "$RSHA  $RT" | sha256sum -c - || die "rust $RUST $TGT tarball sha256 mismatch"
say "rust $RUST $TGT sha256 $RSHA (manifest $RUST_MANIFEST_SHA256)"

rc=0
podman run --rm --network=host -e ARCH="$ARCH" -e TGT="$TGT" -e RUST="$RUST" -e IMGREF="$IMG" -e ONLY="$ONLY" \
  -v "$RPMS":/rpms:ro -v "$T":/w -v "$OUT":/out -v "$RT":/rust.tar.xz:ro -w /w "$IMG" bash -euo pipefail -c '
  say(){ echo "[$(date +%H:%M:%S)] [linux-test/fc44] $*"; }
  say "$(cat /etc/fedora-release) $(uname -m)"
  bash packaging/ci/fedora-env.sh install /rpms /out/pkgset.tsv > /out/rpm.log 2>&1 || { cat /out/rpm.log; exit 1; }
  tail -3 /out/rpm.log
  say "pkgset: $(grep -vc "^#" /out/pkgset.tsv) packages, sha256 $(sha256sum /out/pkgset.tsv | cut -d" " -f1)"
  mkdir /tmp/rust && tar -xJf /rust.tar.xz -C /tmp/rust --strip-components=1
  /tmp/rust/install.sh --prefix=/opt/rust --components=rustc,cargo,rust-std-$TGT >/dev/null
  export PATH=/opt/rust/bin:$PATH CARGO_HOME=/out/cargo-home CARGO_TARGET_DIR=/out/target TMPDIR=/tmp CARGO_TERM_COLOR=never
  rustc --version | grep -q "^rustc $RUST " || { say "FAIL: $(rustc --version) != $RUST"; exit 1; }
  # cargo test runs UNPRIVILEGED: several tests pin non-root semantics (a 0555 vault refuses
  # writes, /root is not the user home) and fail as container root; the build stays as root
  useradd -m -U -s /bin/bash tst
  mkdir -p /out/cargo-home /out/target && chown -R tst:tst /w /out
  cd /w/src-tauri
  if [ "$ONLY" = bases ]; then
    say "cargo test --locked --no-fail-fast --lib --test bases_corpus --test bases_fuzz (debug, default thread stack)"
    trc=0; runuser -u tst -- env -u RUST_MIN_STACK HOME=/home/tst PATH="$PATH" CARGO_HOME=/out/cargo-home CARGO_TARGET_DIR=/out/target TMPDIR=/tmp CARGO_TERM_COLOR=never cargo test --locked --no-fail-fast --lib --test bases_corpus --test bases_fuzz > /out/cargo-test.log 2>&1 || trc=$?
    echo "$trc" > /out/test.rc; say "cargo test rc=$trc"
    chown -R 0:0 /w /out; rm -rf /out/target /out/cargo-home; exit 0
  fi
  say "cargo test --locked --no-fail-fast (as $(id tst))"
  trc=0; runuser -u tst -- env HOME=/home/tst PATH="$PATH" CARGO_HOME=/out/cargo-home CARGO_TARGET_DIR=/out/target TMPDIR=/tmp CARGO_TERM_COLOR=never cargo test --locked --no-fail-fast > /out/cargo-test.log 2>&1 || trc=$?
  echo "$trc" > /out/test.rc; say "cargo test rc=$trc"
  # mcp-core is a path dependency of the app: the run above builds it but never runs its own tests
  say "mcp-core: cargo test --locked --no-fail-fast (as $(id -un tst))"
  mrc=0; (cd mcp-core && runuser -u tst -- env HOME=/home/tst PATH="$PATH" CARGO_HOME=/out/cargo-home CARGO_TARGET_DIR=/out/target TMPDIR=/tmp CARGO_TERM_COLOR=never cargo test --locked --no-fail-fast) > /out/mcp-core-test.log 2>&1 || mrc=$?
  echo "$mrc" > /out/mcp-core-test.rc; say "mcp-core cargo test rc=$mrc"
  chown -R 0:0 /w /out
  say "cargo build --locked --profile devfast"
  brc=0; AUTO_UPDATE_FEATURE=true cargo build --locked --profile devfast > /out/cargo-build.log 2>&1 || brc=$?
  echo "$brc" > /out/build.rc; say "cargo build rc=$brc"; tail -3 /out/cargo-build.log
  [ "$brc" = 0 ] && ls -l /out/target/devfast/opensidian && sha256sum /out/target/devfast/opensidian || true
  # #793: the distribution build (no update check): it compiles, and the binary carries none of it
  if [ "$brc" = 0 ]; then
    say "AUTO_UPDATE_FEATURE=false cargo build --locked --profile devfast"
    cp /out/target/devfast/opensidian /tmp/opensidian-default
    { AUTO_UPDATE_FEATURE=false cargo build --locked --profile devfast && bash ../packaging/ci/auto-update-check.sh on /tmp/opensidian-default && bash ../packaging/ci/auto-update-check.sh off /out/target/devfast/opensidian; } > /out/auto-update-off.log 2>&1 || brc=$?
    echo "$brc" > /out/build.rc; say "auto-update-off rc=$brc"; tail -8 /out/auto-update-off.log
  fi
  rm -rf /out/target /out/cargo-home   # nothing of this run survives it
' || rc=$?
[ "$rc" = 0 ] || die "container stage rc=$rc"
L=$OUT/cargo-test.log; [ -s "$L" ] || die "no cargo test log"
if [ "$ONLY" = bases ]; then
  ok=1; TRC=$(cat "$OUT/test.rc")
  { echo "arch=$ARCH only=bases cargo_test_rc=$TRC"; grep -hE "^test result:|^ *Running |has overflowed its stack|^test .* FAILED\$|panicked at" "$L" || true; } | tee "$OUT/summary.txt"
  for t in bases::yaml::tests::bases_yaml_depth_cap_no_overflow bases_corpus_1246 bases_yaml_fuzz_smoke \
    bases::yaml::tests::bases_yaml_depth_cap_small_stack bases_base_too_deep_is_an_error bases_frontmatter_too_deep_is_ignored; do
    if grep -qE "^test $t \.\.\. ok\$" "$L"; then echo "ok   $t"; else echo "FAIL $t"; ok=0; fi
  done | tee -a "$OUT/summary.txt"
  grep -q "^FAIL " "$OUT/summary.txt" && ok=0
  [ "$TRC" = 0 ] && [ "$ok" = 1 ] || die "Bases YAML tests ($ARCH, debug, default stack)"
  say "PASS: Bases YAML tests ($ARCH, debug, default stack)"; exit 0
fi
M=$OUT/mcp-core-test.log; [ -s "$M" ] || die "no mcp-core cargo test log"
TRC=$(cat "$OUT/test.rc"); BRC=$(cat "$OUT/build.rc"); MRC=$(cat "$OUT/mcp-core-test.rc")
# counts: per test binary (each "Running ..."/"Doc-tests ..." section) only its LAST "test result:" line
# is the binary's own summary; earlier ones in a section are re-exec'd test subprocesses (filtered
# single-test runs) whose output lands in the parent's log. unit = the src/main.rs unittests binary
# (the crate's suite lives there; src/lib.rs holds only the few shared modules)
sect() { awk '/^ *(Running|Doc-tests) /{if(n!="")print n" "p; n=$0; p=0; next}
  /^test result:/{p=0; for(i=1;i<=NF;i++) if($(i+1)=="passed;") p=$i}
  END{if(n!="")print n" "p}' "$1"; }
TOTAL=$(sect "$L" | awk '{s+=$NF} END{print s+0}')
FAILED=$(awk '/^test result:/{for(i=1;i<=NF;i++) if($(i+1)=="failed;") s+=$i} END{print s+0}' "$L")
LIB=$(sect "$L" | awk '/Running unittests src\/main.rs / && !d{print $NF; d=1}')
LIB=${LIB:-0}
MCORE=$(sect "$M" | awk '{s+=$NF} END{print s+0}')
MFAILED=$(awk '/^test result:/{for(i=1;i<=NF;i++) if($(i+1)=="failed;") s+=$i} END{print s+0}' "$M")
{ echo "arch=$ARCH image=$IMG lock=$(sha256sum "$HERE/fedora-pkgset.lock.tsv" | cut -c1-16) rust=$RUST"
  echo "cargo_test_rc=$TRC passed_total=$TOTAL failed_total=$FAILED passed_unit_main=$LIB floors=$TOTAL_MIN/$LIB_MIN"
  echo "mcp_core_test_rc=$MRC passed_mcp_core=$MCORE failed_mcp_core=$MFAILED floor=$MCORE_MIN"
  echo "cargo_build_devfast_rc=$BRC"
  grep -hE '^test .* FAILED$|^failures:$|panicked at' "$L" "$M" | head -40 || true; } | tee "$OUT/summary.txt"
grep -hE '^test result:|Running ' "$L" "$M" | sed -n '1,100s/^/    /p'
ok=1
[ "$TRC" = 0 ] || { say "FAIL: cargo test rc=$TRC ($FAILED failed)"; ok=0; }
[ "$TOTAL" -ge "$TOTAL_MIN" ] || { say "FAIL: $TOTAL tests passed < floor $TOTAL_MIN"; ok=0; }
[ "$LIB" -ge "$LIB_MIN" ] || { say "FAIL: unit (src/main.rs) $LIB passed < floor $LIB_MIN"; ok=0; }
[ "$MRC" = 0 ] || { say "FAIL: mcp-core cargo test rc=$MRC ($MFAILED failed)"; ok=0; }
[ "$MCORE" -ge "$MCORE_MIN" ] || { say "FAIL: mcp-core $MCORE tests passed < floor $MCORE_MIN"; ok=0; }
[ "$BRC" = 0 ] || { say "FAIL: cargo build --profile devfast rc=$BRC (default or AUTO_UPDATE_FEATURE=false)"; tail -40 "$OUT/cargo-build.log"; [ ! -f "$OUT/auto-update-off.log" ] || tail -40 "$OUT/auto-update-off.log"; ok=0; }
# Bases D-1..D-7 (SPEC §3): every deviation's named tests must have run and passed in this log
bash "$HERE/bases-dchecks.sh" "$L" | tee "$OUT/bases-dchecks.txt"; [ "${PIPESTATUS[0]}" = 0 ] || { say "FAIL: Bases D-1..D-7 checks (bases-dchecks.txt)"; ok=0; }
[ "$ok" = 1 ] || exit 1
say "PASS: $TOTAL passed ($LIB lib) + mcp-core $MCORE passed, 0 failed, devfast build ok, Bases D-1..D-7 ok"
