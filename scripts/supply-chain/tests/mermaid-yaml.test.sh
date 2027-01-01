#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The js-yaml fix backported into the vendored mermaid bundle works (GHSA-2xrw-5p2q-h55j, VEX state "resolved"):
# src-tauri/tests/js/mermaid_yaml.test.mjs loads diagram frontmatter in the committed bundle. Needs node (on the
# runner image already, nothing is downloaded); no node = FAIL, never a skip.
set -euo pipefail
root=$(cd "$(dirname "$0")/../../.." && pwd)
command -v node >/dev/null || { echo "mermaid-yaml.test: FAIL (node missing)"; exit 1; }
node "$root/src-tauri/tests/js/mermaid_yaml.test.mjs" || { echo "mermaid-yaml.test: FAIL"; exit 1; }
echo "mermaid-yaml.test: PASS"
