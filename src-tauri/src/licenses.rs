// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
//! #727 Settings › Licenses: the third-party components the app ships, with their licence
//! texts. The data is generated at build time (build.rs, licenses_gen.rs) and embedded:
//! nothing is read from disk or the network at run time. Pane: ui/licenses.js.

use serde_json::{json, Value};
use std::sync::OnceLock;

const DATA: &str = include_str!(concat!(env!("OUT_DIR"), "/licenses.json"));

fn data() -> &'static Value {
    static D: OnceLock<Value> = OnceLock::new();
    D.get_or_init(|| serde_json::from_str(DATA).unwrap_or(Value::Null))
}

/// [{id, name, version, license, origin}], sorted by name; no texts
pub fn list() -> Value {
    let items = data()["items"].as_array().map_or(&[][..], Vec::as_slice);
    let row = |(id, i): (usize, &Value)| json!({ "id": id, "name": i["name"], "version": i["version"], "license": i["license"], "origin": i["origin"] });
    items.iter().enumerate().map(row).collect()
}

/// [{file, text}] of one row of `list`; None = no such row
pub fn text(id: usize) -> Option<Value> {
    let d = data();
    let refs = d["items"].get(id)?["texts"].as_array()?;
    let one = |r: &Value| Some(json!({ "file": r[0], "text": d["texts"].get(r[1].as_u64()? as usize)? }));
    refs.iter().map(one).collect::<Option<Vec<_>>>().map(Value::Array)
}

/* Gate: none needed. Both commands are read-only, answer text compiled into the binary, take no
path and touch no vault, config, process or network (the same in restricted mode and lockdown). */
#[tauri::command]
pub async fn licenses_list() -> Value {
    crate::span_timed!("licenses_list", list())
}

#[tauri::command]
pub async fn licenses_text(id: usize) -> Result<Value, String> {
    crate::span_timed!("licenses_text", text(id)).ok_or_else(|| "no such entry".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::licenses_gen as lg;

    const LOCK: &str = include_str!("../Cargo.lock");
    const CRATES: &str = include_str!("../data/licenses/crates.json");
    const VENDOR: &str = include_str!("../../ui/vendor/vendor.lock.json");

    fn has(l: &Value, name: &str, version: &str, origin: &str) -> bool {
        l.as_array().unwrap().iter().any(|i| i["name"] == name && i["version"] == version && i["origin"] == origin)
    }

    #[test]
    fn every_locked_crate_and_bundled_package_is_listed() {
        let l = list();
        let crates = lg::locked(LOCK);
        assert!(crates.len() > 300, "only {} crates in Cargo.lock", crates.len());
        for (n, v, _) in &crates {
            assert!(has(&l, n, v, "crates.io"), "crate {n} {v} is not listed");
        }
        let v: Value = serde_json::from_str(VENDOR).unwrap();
        let mut n = 0;
        let bundled = v["bundles"].as_array().unwrap().iter().flat_map(|b| b["packages"].as_array().unwrap()).filter(|p| p["bundled"] != false);
        for p in v["libraries"].as_array().unwrap().iter().chain(bundled) {
            n += 1;
            assert!(has(&l, p["name"].as_str().unwrap(), p["version"].as_str().unwrap(), "npm"), "npm {} {} is not listed", p["name"], p["version"]);
        }
        assert!(n > 100, "only {n} npm packages");
        for name in ["Inter", "Source Code Pro", "Excalifont", "Cascadia Code", "Lucide", "Catppuccin", "AnuPpuccin", "Minimal"] {
            assert!(has(&l, name, "", ""), "{name} is not listed");
        }
        assert!(!has(&l, "opensidian-mcp-core", "0.1.0", "crates.io"), "our own crate is not third-party");
    }

    #[test]
    fn every_row_has_a_license_and_a_text() {
        let l = list();
        let rows = l.as_array().unwrap();
        for (k, i) in rows.iter().enumerate() {
            assert_eq!(i["id"], k);
            assert!(!i["license"].as_str().unwrap().is_empty(), "{} has no licence", i["name"]);
            let t = text(k).unwrap_or_else(|| panic!("{} has no text", i["name"]));
            let t = t.as_array().unwrap();
            let len = |x: &Value| x["text"].as_str().map_or(0, |s| s.trim().len());
            assert!(t.iter().all(|x| len(x) > 0) && t.iter().any(|x| len(x) > 400), "{}: no full licence text", i["name"]);
        }
        assert!(text(rows.len()).is_none());
        let at = |n: &str| rows.iter().position(|i| i["name"] == n).unwrap_or_else(|| panic!("no {n}"));
        for (name, want) in [
            ("moment", "JS Foundation"),
            ("@codemirror/state", "Marijn Haverbeke"),
            ("@excalidraw/excalidraw", "2020 Excalidraw"),
            ("tslib", "Microsoft Corporation"),
            ("mermaid", "Knut Sveidqvist"),
            ("elkjs", "Eclipse Public License"),
            ("Lucide", "Lucide Icons and Contributors"),
            ("Source Code Pro", "Reserved Font Name 'Source'"),
            ("AnuPpuccin", "GNU GENERAL PUBLIC LICENSE"),
            ("Zenburn", "Jani Nurminen"),
            ("serde", "Apache License"),
            ("objc2", "Permission is hereby granted"),
        ] {
            let t = text(at(name)).unwrap().to_string();
            assert!(t.contains(want), "{name}: its text does not contain {want:?}");
        }
    }

    #[test]
    fn a_crate_without_an_entry_stops_the_build() {
        assert!(lg::crates(LOCK, CRATES).is_ok());
        let bumped = format!("{LOCK}\n[[package]]\nname = \"zz-new\"\nversion = \"1.0.0\"\nsource = \"registry+x\"\nchecksum = \"00\"\n");
        let e = lg::crates(&bumped, CRATES).err().expect("an unlisted crate must fail");
        assert!(e.contains("zz-new 1.0.0") && e.contains("crate-licenses.sh"), "{e}");
    }

    /// the repository in a scratch directory, with one MIT crate that has no text any more: the
    /// standard MIT terms must not stand in for it
    #[cfg(unix)]
    #[test]
    fn an_mit_crate_without_a_text_stops_the_build() {
        use std::os::unix::fs::symlink;
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..").canonicalize().unwrap();
        let tmp = std::env::temp_dir().join(format!("opensidian-lic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("src-tauri/data/licenses")).unwrap();
        for p in ["ui", "scripts", "THIRD-PARTY.md", "src-tauri/Cargo.lock"] {
            symlink(repo.join(p), tmp.join(p)).unwrap();
        }
        let run = |data: &str| {
            std::fs::write(tmp.join("src-tauri/data/licenses/crates.json"), data).unwrap();
            lg::collect(&tmp).map(|(items, _)| items.len())
        };
        let whole = run(CRATES);
        let mut d: Value = serde_json::from_str(CRATES).unwrap();
        let c = d["crates"].as_array_mut().unwrap().iter_mut().find(|c| c["license"] == "MIT").expect("an MIT crate");
        c["texts"] = json!([]);
        let id = format!("{} {}", c["name"].as_str().unwrap(), c["version"].as_str().unwrap());
        let bare = run(&d.to_string());
        std::fs::remove_dir_all(&tmp).unwrap();
        assert!(whole.is_ok(), "the unchanged data must pass: {whole:?}");
        let e = bare.expect_err("an MIT crate without a text must stop the build");
        assert!(e.contains(&id), "{e} does not name {id}");
    }

    #[test]
    fn the_embedded_data_is_what_the_repository_generates() {
        let (items, _) = lg::collect(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..")).unwrap();
        assert_eq!(lg::to_json(&items), DATA);
    }

    #[test]
    fn notice_sections_are_split_outside_of_code_fences() {
        let md = "# T\n## A (x)\n```\n## not a heading\nlast```\n## B\nno text\n### C 1.0, D 2.0\n```\nc\n```\n## E\n```\ne\n```\n";
        let want = |l: &[(&str, &str)]| l.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
        assert_eq!(lg::sections(md, "### "), want(&[("C 1.0, D 2.0", "c\n")]));
        assert_eq!(lg::sections(md, "## ")[0], want(&[("A (x)", "## not a heading\nlast\n")])[0]);
        assert_eq!(lg::sections(md, "## ").len(), 3);
    }

    /// the page draws texts as text, never as markup, and has no other source than the commands
    #[test]
    fn the_pane_paints_text_only() {
        let js = include_str!("../../ui/licenses.js");
        assert!(js.contains("\"licenses_list\"") && js.contains("\"licenses_text\""));
        for bad in ["innerHTML", "insertAdjacentHTML", "outerHTML", "document.write", "fetch(", "http:", "https:"] {
            assert!(!js.contains(bad), "ui/licenses.js uses {bad}");
        }
    }
}
