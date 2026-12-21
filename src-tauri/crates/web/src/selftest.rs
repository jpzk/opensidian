// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* selftest — DEBUG-ONLY `bases_selftest` dispatch command (SPEC §5 P6
   acceptance 2): runs the SAME §6.1 corpus runner as the desktop cargo test
   (opensidian_core::bases::corpus, not a copy) over the corpus build.rs embeds,
   inside the browser's wasm. No wasm-bindgen-test, no new crate. Compiled only
   with debug_assertions (scripts/web-build.sh --debug); a release build has
   neither this module nor the corpus bytes, and the command falls through to
   "not implemented on web yet". */

use std::collections::BTreeMap;

use opensidian_core::bases::corpus;
use serde_json::{json, Value};

mod embed { include!(concat!(env!("OUT_DIR"), "/bases_corpus.rs")); }

/// args: { prefix?: "0" } — case-id prefix ("0" = the 124 fmt cases, "" = every embedded case)
/// -> { total, passed, failed: [{ id, diff }], files }
pub fn bases_selftest(args: &Value) -> Result<Value, String> {
    let prefix = args.get("prefix").and_then(Value::as_str).unwrap_or("0");
    let map: BTreeMap<&str, &[u8]> = embed::FILES.iter().copied().collect();
    let src = |p: &str| map.get(p).map(|b| b.to_vec());
    let (total, bad) = corpus::selftest(&src, prefix);
    if total == 0 { return Err("bases_selftest: no corpus cases embedded".into()); }
    Ok(json!({
        "total": total,
        "passed": total - bad.len(),
        "failed": bad.iter().map(|(id, d)| json!({ "id": id, "diff": d })).collect::<Vec<_>>(),
        "files": embed::FILES.len(),
    }))
}

#[cfg(test)]
mod tests {
    /// the embedded corpus is complete and the shared runner passes all 124 fmt cases on it
    #[test]
    fn bases_selftest_embedded_fmt_124() {
        let r = super::bases_selftest(&serde_json::json!({})).unwrap();
        assert_eq!(r["total"], 124, "{r}");
        assert_eq!(r["passed"], 124, "{r}");
    }
}
