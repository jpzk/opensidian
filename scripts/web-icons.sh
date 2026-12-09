#!/bin/bash
# scripts/web-icons.sh: regenerate web/icons/ (PWA icons 192, 512, maskable 512)
# from src-tauri/icons/macos-1024.png with the scripts/icongen dev tool. The
# tool resolves against a copy of src-tauri/Cargo.lock (cargo prunes it to the
# png tree and keeps the versions), and the script then checks that every
# package in the pruned lock appears with the same version and checksum in
# src-tauri/Cargo.lock, so no new crate enters. Not part of web-build.sh: the
# generated PNGs are committed.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
T=${ICONGEN_DIR:-$(mktemp -d)}
mkdir -p "$T"; cp -a "$ROOT/scripts/icongen/." "$T/"
cp "$ROOT/src-tauri/Cargo.lock" "$T/Cargo.lock"
(cd "$T" && cargo build --release)
pk(){ awk '/^\[\[package\]\]/{if(n!="")print n" "v" "c; n=v=c=""} /^name = /{n=$3} /^version = /{v=$3} /^checksum = /{c=$3} END{print n" "v" "c}' "$1" | tr -d '"' | grep -v '^opensidian' | LC_ALL=C sort; }
extra=$(LC_ALL=C comm -23 <(pk "$T/Cargo.lock") <(pk "$ROOT/src-tauri/Cargo.lock"))
[ -z "$extra" ] || { echo "icongen: packages not in src-tauri/Cargo.lock:" >&2; echo "$extra" >&2; exit 1; }
echo "icongen lock: $(pk "$T/Cargo.lock" | wc -l) packages, all in src-tauri/Cargo.lock: $(pk "$T/Cargo.lock" | cut -d' ' -f1,2 | tr '\n' ' ')"
mkdir -p "$ROOT/web/icons"
"${CARGO_TARGET_DIR:-$T/target}/release/opensidian-icongen" "$ROOT/src-tauri/icons/macos-1024.png" "$ROOT/web/icons"
(cd "$ROOT/web/icons" && sha256sum icon-192.png icon-512.png icon-maskable-512.png)
