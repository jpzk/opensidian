// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* bases — the Bases core engine (P1): .base YAML parser, schema, expression
   language, query engine, html sanitiser (SPEC recon/bases §4.2).

   SELF-CONTAINED: this module tree uses NO Tauri APIs and NO file-system,
   network or child-process APIs of std (the P1 acceptance greps the tree for
   them), so P6 can
   `git mv` it into the shared core crate for the web/wasm build unchanged.
   Vault data comes in through in-memory types only. */

pub mod collate;
pub mod expr;
pub mod html;
pub mod jsnum;
pub mod query;
pub mod re;
pub mod schema;
pub mod time;
pub mod yaml;

#[cfg(test)]
mod tests {
    #[test]
    fn bases_jiff_bundled_tz() {
        let tz = jiff::tz::TimeZone::get("Europe/Berlin").expect("bundled tzdb");
        let ts: jiff::Timestamp = "2024-03-31T00:30:00Z".parse().unwrap();
        let z = ts.to_zoned(tz);
        assert_eq!(z.offset().seconds(), 3600);
    }
}
