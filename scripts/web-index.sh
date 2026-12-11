# SPDX-License-Identifier: GPL-3.0-or-later
# web-index.sh — sourced by scripts/web-build.sh and scripts/web-dev.sh (not run).
# ui/index.html is the desktop page, unchanged. Unless web/ ships its own
# index.html, the web page is that file with the shim loaded first, so
# window.__TAURI__ exists before any ui script captures it.
# The caller defines die().

# Strict CSP (the desktop's tauri.conf.json policy minus the ipc/plugin schemes):
# scripts only from the origin, wasm compile allowed, no eval, no remote anything.
WEB_CSP="default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; media-src 'self' blob:; font-src 'self'; connect-src 'self'; worker-src 'self'; manifest-src 'self'; object-src 'none'; base-uri 'self'; form-action 'none'"

# web_index_html FILE: turn a copy of ui/index.html into the web page, in place.
web_index_html(){
  local f=$1 HEAD n d
  grep -q '<meta charset="utf-8">' "$f" || die "ui/index.html: no charset meta to anchor the shim"
  HEAD="<meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"$WEB_CSP\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta name=\"theme-color\" content=\"#1c1c1c\"><link rel=\"manifest\" href=\"manifest.webmanifest\"><link rel=\"icon\" href=\"icons/icon-192.png\"><link rel=\"apple-touch-icon\" href=\"icons/icon-192.png\"><script src=\"tauri-shim.js\"></script>"
  sed -i "0,/<meta charset=\"utf-8\">/s||$HEAD|" "$f"
  grep -q 'http-equiv="Content-Security-Policy"' "$f" || die "index.html: CSP meta not injected"
  grep -q 'rel="manifest"' "$f" || die "index.html: manifest link not injected"
  # The desktop injects its boot data (window.__OS_I18N) before any page script;
  # on web that data comes from the wasm, which loads asynchronously. So every
  # ui <script src> becomes an inert placeholder that the shim turns back into
  # an ordered (async=false) script once the backend is ready.
  n=$(grep -c '<script src="[^"]*"></script>' "$f")
  sed -i -E '/tauri-shim\.js/!s#<script src="([^"]*)"></script>#<script type="text/x-os-ui" data-src="\1"></script>#g' "$f"
  d=$(grep -c 'type="text/x-os-ui"' "$f")
  [ "$d" -eq $((n - 1)) ] || die "index.html: deferred $d of $((n - 1)) ui scripts"
  grep -q '<script>' "$f" && die "index.html: inline script (not deferrable, and the CSP forbids it)"
  return 0
}
