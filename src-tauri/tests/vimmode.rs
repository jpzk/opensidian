// SPDX-License-Identifier: GPL-3.0-or-later
//! #657 vim key bindings: the engine is vendored and pinned, and the UI wires it.
//!
//! - cm6.js publishes @replit/codemirror-vim on window.__osModules (entry.js), built from a recipe that
//!   pins @replit/codemirror-vim + @replit/codemirror-vim-core EXACT in package.json, with the same
//!   version + sha512 integrity in build/package-lock.json and in vendor.lock.json bundles[codemirror]
//!   (scripts/supply-chain/vendor-verify.sh re-checks them against the registry on the box / CI).
//! - editor.js carries a vim compartment on every state it builds and swaps it live (Ed.setVim);
//!   main.js reads app.json vimMode before the first editor mounts and on every settings open.
//! - editor-api.js makes window.CodeMirrorAdapter the real adapter (commands.save for `:w`, Vim API).

use std::path::PathBuf;

fn root() -> PathBuf { PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..") }
fn read(p: &str) -> String { std::fs::read_to_string(root().join(p)).unwrap_or_else(|e| panic!("{p}: {e}")) }
fn json(p: &str) -> serde_json::Value { serde_json::from_str(&read(p)).unwrap_or_else(|e| panic!("{p}: {e}")) }

const VIM: [(&str, &str); 2] = [("@replit/codemirror-vim", "6.4.0"), ("@replit/codemirror-vim-core", "0.1.0")];

#[test]
fn vim_engine_is_pinned_exact_in_recipe_package_lock_and_vendor_lock() {
    let pj = json("ui/vendor/codemirror/build/package.json");
    let pl = json("ui/vendor/codemirror/build/package-lock.json");
    let vl = json("ui/vendor/vendor.lock.json");
    let b = vl["bundles"].as_array().unwrap().iter().find(|b| b["name"] == "codemirror").expect("codemirror bundle");
    for (name, ver) in VIM {
        assert_eq!(pj["dependencies"][name], ver, "package.json pins {name} exact (no range)");
        let e = &pl["packages"][format!("node_modules/{name}")];
        assert_eq!(e["version"], ver, "package-lock {name}");
        let integ = e["integrity"].as_str().expect("integrity");
        assert!(integ.starts_with("sha512-"), "{name}: sha512 integrity");
        assert_eq!(e["resolved"], format!("https://registry.npmjs.org/{name}/-/{}-{ver}.tgz", name.rsplit('/').next().unwrap()));
        let l = b["packages"].as_array().unwrap().iter().find(|p| p["name"] == name).unwrap_or_else(|| panic!("vendor.lock lacks {name}"));
        assert_eq!((l["version"].as_str(), l["integrity"].as_str(), l["license"].as_str()), (Some(ver), Some(integ), Some("MIT")));
        // six-week rule (#657 goal): published on or before 2026-11-09 (= 42 days before 2026-12-21)
        assert!(l["published"].as_str().unwrap() <= "2026-11-09", "{name} must be >= 6 weeks old");
    }
    let cm6 = std::fs::read(root().join("ui/vendor/codemirror/cm6.js")).unwrap();
    let sha = {
        use sha2::Digest;
        let d = sha2::Sha256::digest(&cm6);
        d.iter().map(|x| format!("{x:02x}")).collect::<String>()
    };
    assert_eq!(b["sha256"], sha, "vendor.lock bundles[codemirror].sha256 = cm6.js");
    assert_eq!(b["bytes"], cm6.len(), "vendor.lock bundles[codemirror].bytes = cm6.js");
}

#[test]
fn cm6_bundle_publishes_the_vim_module() {
    let entry = read("ui/vendor/codemirror/build/entry.js");
    assert!(entry.contains("import * as replitVim from \"@replit/codemirror-vim\";"), "entry.js imports the engine");
    assert!(entry.contains("\"@replit/codemirror-vim\": replitVim,"), "entry.js registers it on __osModules");
    let cm6 = read("ui/vendor/codemirror/cm6.js");
    assert!(cm6.contains("\"@replit/codemirror-vim\":"), "cm6.js was rebuilt from that entry");
    assert!(cm6.contains("cm-fat-cursor"), "cm6.js carries the vim engine (its block-cursor class)");
    let banner = read("ui/vendor/codemirror/build/banner.txt");
    assert!(banner.contains("@replit/codemirror-vim-core: MIT License"), "the bundle banner names the vim licence");
    assert!(read("THIRD-PARTY.md").contains("### @replit/codemirror-vim 6.4.0, @replit/codemirror-vim-core 0.1.0"));
}

#[test]
fn vim_is_wired_live_through_one_compartment() {
    let ed = read("ui/editor.js");
    let sy = read("ui/editsync.js");
    let m = read("ui/main.js");
    for needle in [
        "v._vimI = v._ext.length; v._ext.push(Ed.vimMountExt());",
        "if (v._vimI != null) v._ext[v._vimI] = Ed.vimMountExt();",
        "for (const view of Ed._csViews) view.dispatch({ effects: Ed.VIMC.reconfigure(Ed.vimExt()) });",
        "CMs.Prec.highest(m.vim({ status: false }))",
    ] {
        assert!(ed.contains(needle), "ui/editor.js lacks: {needle}");
    }
    assert!(sy.contains("if (v._vimI != null) v._ext[v._vimI] = Ed.vimMountExt();"), "EdSync.fresh keeps the vim compartment");
    // vault entry reads vimMode BEFORE the first editor mounts (a vault saved with vimMode:true opens in vim)
    let a = m.find("async function enterVault()").expect("enterVault");
    let r = a + m[a..].find("await vimRead();").expect("enterVault reads vimMode");
    assert!(m[a..].find("renderLayout").map_or(true, |x| a + x > r), "vimRead runs before the layout renders");
    let o = m.find("async function openSettings()").expect("openSettings");
    assert!(m[o..o + 4000].contains("await vimRead();"), "a hand edit of app.json shows up on settings open");
    assert!(m.contains("if (r.key === \"vimMode\") return vimCtl();"));
    assert_eq!(read("ui/census.js").lines().filter(|l| l.starts_with("CENSUS.push(() => Ed.vimTok());")).count(), 1);
}

#[test]
fn codemirror_adapter_is_the_real_vim_adapter() {
    let ea = read("ui/plugins/editor-api.js");
    for needle in [
        "const VIMM = window.__osModules && window.__osModules[\"@replit/codemirror-vim\"];",
        "if (!A.commands.save) A.commands.save = () => { if (typeof cmdSave === \"function\") cmdSave(); };",
        "Object.defineProperty(A, \"Vim\", { value: VIMM.Vim,",
        "Object.defineProperty(window, \"CodeMirrorAdapter\", { value: A,",
    ] {
        assert!(ea.contains(needle), "ui/plugins/editor-api.js lacks: {needle}");
    }
    // the real adapter is installed BEFORE the inert fallback (which only runs without the engine)
    assert!(ea.find("value: A,").unwrap() < ea.find("unsupported in opensidian: no vim mode").unwrap());
}

/// the toggle reuses the existing set-editor-vim-key-bindings(-desc) strings: present in every locale
#[test]
fn vim_row_strings_exist_in_every_locale() {
    let mut n = 0;
    for e in std::fs::read_dir(root().join("locales")).unwrap() {
        let p = e.unwrap().path().join("main.ftl");
        if !p.exists() { continue; }
        let s = std::fs::read_to_string(&p).unwrap();
        for k in ["set-editor-vim-key-bindings =", "set-editor-vim-key-bindings-desc ="] {
            assert!(s.lines().any(|l| l.starts_with(k)), "{}: lacks {k}", p.display());
        }
        n += 1;
    }
    assert_eq!(n, 19, "19 locales");
}
