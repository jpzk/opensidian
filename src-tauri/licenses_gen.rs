// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
//! #727 Settings › Licenses: the list of third-party components with their licence
//! texts, joined at BUILD time from the files the SBOM scripts use too. Used by build.rs
//! (writes OUT_DIR/licenses.json, embedded by src/licenses.rs) and by its unit tests.
//! Reads the repository only: no network, no ~/.cargo, so the result is the same on
//! every builder.
//!
//! Sources:
//! - Rust: `src-tauri/Cargo.lock` + `src-tauri/data/licenses/crates.json` (texts out of the
//!   checksum-verified .crate archives, scripts/supply-chain/crate-licenses.sh);
//! - JS: `ui/vendor/vendor.lock.json`, `scripts/supply-chain/vendor-embedded.tsv` and the
//!   licence files shipped beside the bundles;
//! - fonts: the licence files beside them; themes, icons, wording: `THIRD-PARTY.md`.
//!
//! Fails closed (Err, so the build stops): a locked crate or a bundled package without a
//! licence text, or a section of THIRD-PARTY.md this file does not know.

use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// THIRD-PARTY.md sections that are components of their own: (heading, name, licence)
const NOTICES: &[(&str, &str, &str)] = &[
    ("Catppuccin (Mocha palette)", "Catppuccin", "MIT"),
    ("AnuPpuccin (built-in theme)", "AnuPpuccin", "GPL-3.0"),
    ("Material Gruvbox (built-in theme)", "Material Gruvbox", "MIT"),
    ("Minimal (built-in theme)", "Minimal", "MIT"),
    ("Solarized (built-in theme)", "Solarized", "MIT"),
    ("Zenburn (colour scheme, built-in theme)", "Zenburn", "GPL-1.0-or-later"),
    ("Lucide icons (glyph geometry)", "Lucide", "ISC AND MIT"),
    ("Calendar plugin by Liam Cain (setting and dialog wording)", "Calendar plugin by Liam Cain", "MIT"),
];

/// THIRD-PARTY.md sections whose packages come from Cargo.lock / vendor.lock.json
const COVERED: &[&str] = &[
    "CodeMirror 6 and Lezer (vendored editor)",
    "Excalidraw (core plugin, vendored drawing editor)",
    "Plugin-API libraries (vendored, loaded only for community plugins)",
    "Project Fluent (UI translation engine, issue #220)",
];

/// font directory of the Excalidraw bundle -> family name, where they differ
const FONT_NAMES: &[(&str, &str)] =
    &[("Cascadia", "Cascadia Code"), ("ComicShanns", "Comic Shanns"), ("Liberation", "Liberation Sans"), ("Lilita", "Lilita One")];

/// the MIT terms, for a package that declares MIT and ships no text of its own
const MIT_TERMS: &str = "Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the \"Software\"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
";

pub struct Item {
    pub name: String,
    pub version: String,
    pub license: String,
    /// the registry it comes from ("crates.io", "npm"), "" for everything else
    pub origin: &'static str,
    /// (file name, text)
    pub texts: Vec<(String, String)>,
}

/// (name, version, checksum) of every crates.io package in a Cargo.lock; our own path
/// crates have no checksum and are not third-party
pub fn locked(lock: &str) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    for block in lock.split("[[package]]").skip(1) {
        let key = |k: &str| -> Option<String> {
            block.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix(" = \"")?.strip_suffix('"')).map(String::from)
        };
        if let (Some(n), Some(v), Some(c)) = (key("name"), key("version"), key("checksum")) {
            out.push((n, v, c));
        }
    }
    out
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}

fn parse(what: &str, src: &str) -> Result<Value, String> {
    serde_json::from_str(src).map_err(|e| format!("{what}: {e}"))
}

/// every locked crate with its texts; Err names the crates crates.json does not have
pub fn crates(lock: &str, data: &str) -> Result<Vec<Item>, String> {
    let d = parse("crates.json", data)?;
    let mut by = HashMap::new();
    for c in d["crates"].as_array().ok_or("crates.json: no crates")? {
        by.insert((s(c, "name"), s(c, "version"), s(c, "checksum")), c);
    }
    let (mut out, mut missing) = (Vec::new(), Vec::new());
    for id in locked(lock) {
        let Some(c) = by.get(&id) else {
            missing.push(format!("{} {}", id.0, id.1));
            continue;
        };
        let mut texts = Vec::new();
        for t in c["texts"].as_array().into_iter().flatten() {
            let text = d["texts"][s(t, "id").as_str()].as_str().unwrap_or("");
            texts.push((s(t, "file"), text.to_string()));
        }
        let license = s(c, "license");
        out.push(Item { name: id.0, version: id.1, license, origin: "crates.io", texts });
    }
    if out.is_empty() && missing.is_empty() {
        return Err("Cargo.lock: no registry package found".into());
    }
    if !missing.is_empty() {
        return Err(format!(
            "no licence entry for {}: run scripts/supply-chain/crate-licenses.sh and commit src-tauri/data/licenses/crates.json",
            missing.join(", ")
        ));
    }
    Ok(out)
}

/// the sections of a notices file under headings `mark` ("## " / "### "): heading ->
/// text of the first ``` block below it ("" = none). A higher heading ends a section.
/// A closing fence may sit at the end of the text's last line (a licence without a
/// final newline).
pub fn sections(md: &str, mark: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let (mut fence, mut open, mut done, mut text) = (false, false, false, String::new());
    for l in md.lines() {
        if fence {
            let (body, end) = match l.strip_suffix("```") {
                Some(b) => (b, true),
                None => (l, false),
            };
            if !(end && body.is_empty()) {
                text.push_str(body);
                text.push('\n');
            }
            if end {
                fence = false;
                if open && !done {
                    if let Some(last) = out.last_mut() {
                        last.1 = std::mem::take(&mut text);
                    }
                    done = true;
                }
            }
        } else if l.starts_with("```") {
            fence = true;
            text.clear();
        } else if let Some(h) = l.strip_prefix(mark) {
            out.push((h.trim().to_string(), String::new()));
            open = true;
            done = false;
        } else if l.starts_with('#') && l.trim_start_matches('#').starts_with(' ') && l.find(' ') < mark.find(' ') {
            open = false;
        }
    }
    out
}

/// LICENSES-bundled.txt: blocks "name@version  (SPDX: X; note)" / source / rule / text
pub fn bundled_txt(src: &str) -> Vec<(String, String, String)> {
    let (eq, dash) = (format!("\n{}\n", "=".repeat(69)), format!("\n{}\n", "-".repeat(69)));
    let mut out = Vec::new();
    for part in src.split(eq.as_str()).skip(1) {
        let Some((head, text)) = part.split_once(dash.as_str()) else { continue };
        let first = head.lines().next().unwrap_or("");
        let Some((id, spdx)) = first.split_once("  (SPDX: ") else { continue };
        let spdx = spdx.strip_suffix(')').unwrap_or(spdx).split(';').next().unwrap_or("").trim();
        out.push((id.trim().to_string(), spdx.to_string(), format!("{}\n", text.trim_end())));
    }
    out
}

/// "@scope/name@1.2.3" -> ("@scope/name", "1.2.3")
fn split_id(id: &str) -> Option<(&str, &str)> {
    id.rsplit_once('@').filter(|(n, v)| !n.is_empty() && !v.is_empty())
}

/// "(MIT AND Zlib)" -> "MIT AND Zlib"
fn bare(l: &str) -> &str {
    l.strip_prefix('(').and_then(|x| x.strip_suffix(')')).filter(|x| !x.contains('(')).unwrap_or(l)
}

struct Repo {
    root: PathBuf,
    inputs: Vec<PathBuf>,
}

impl Repo {
    fn read(&mut self, rel: &str) -> Result<String, String> {
        let p = self.root.join(rel);
        let t = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        self.inputs.push(p);
        Ok(t.replace("\r\n", "\n"))
    }
}

fn npm(r: &mut Repo, notices: &str, out: &mut Vec<Item>) -> Result<(), String> {
    let lock = parse("vendor.lock.json", &r.read("ui/vendor/vendor.lock.json")?)?;
    let mut push = |name: &str, version: &str, license: &str, file: &str, text: String| {
        out.push(Item { name: name.into(), version: version.into(), license: bare(license).into(), origin: "npm", texts: vec![(file.into(), text)] });
    };
    // name@version -> text, from every file that carries texts of bundled packages
    let mut texts: HashMap<String, String> = HashMap::new();
    let mermaid = bundled_txt(&r.read("ui/vendor/mermaid/LICENSES-bundled.txt")?);
    for (id, _, t) in &mermaid {
        texts.insert(id.clone(), t.clone());
    }
    for (h, t) in sections(&r.read("ui/vendor/excalidraw/THIRD-PARTY.md")?, "## ") {
        let id = h.split(' ').next().unwrap_or("").to_string();
        if !t.is_empty() {
            texts.entry(id).or_insert(t);
        }
    }
    for (h, t) in sections(notices, "### ") {
        // "### @lezer/common 1.5.7, @lezer/lr 1.4.13 (note)": one text for all of them
        for part in h.split(" (").next().unwrap_or("").split(", ") {
            if let (Some((n, v)), false) = (part.split_once(' '), t.is_empty()) {
                texts.entry(format!("{n}@{v}")).or_insert_with(|| t.clone());
            }
        }
    }
    let version_of = |k: &str| lock["bundles"].as_array().into_iter().flatten().find(|b| b["name"] == k).map(|b| s(b, "version")).unwrap_or_default();
    texts.insert(format!("mermaid@{}", version_of("mermaid")), r.read("ui/vendor/mermaid/LICENSE")?);
    let excal = r.read("ui/vendor/excalidraw/excalidraw.LICENSE")?;

    for l in lock["libraries"].as_array().ok_or("vendor.lock.json: no libraries")? {
        let name = s(l, "name");
        let file = l["files"].as_array().into_iter().flatten().filter_map(|f| f["path"].as_str()).find(|p| p.ends_with("LICENSE"));
        let file = file.ok_or_else(|| format!("vendor.lock.json: {name} has no LICENSE file"))?.to_string();
        let text = r.read(&format!("ui/vendor/{file}"))?;
        push(&name, &s(l, "version"), &s(l, "license"), "LICENSE", text);
    }
    for b in lock["bundles"].as_array().ok_or("vendor.lock.json: no bundles")? {
        for p in b["packages"].as_array().into_iter().flatten().filter(|p| p["bundled"] != false) {
            let (n, v, lic) = (s(p, "name"), s(p, "version"), s(p, "license"));
            match texts.get(&format!("{n}@{v}")) {
                Some(t) => push(&n, &v, &lic, "LICENSE", t.clone()),
                None if n == "@excalidraw/excalidraw" => push(&n, &v, &lic, "LICENSE", excal.clone()),
                None if lic == "MIT" => push(&n, &v, &lic, "package.json", "The package ships no licence file; its package.json declares the MIT License.\n".into()),
                None => return Err(format!("no licence text for the bundled npm package {n} {v} ({lic})")),
            }
        }
    }
    // packages compiled into upstream's own bundles, so no package-lock names them
    for (id, spdx, t) in &mermaid {
        let (n, v) = split_id(id).ok_or_else(|| format!("LICENSES-bundled.txt: {id}"))?;
        push(n, v, spdx, "LICENSE", t.clone());
    }
    let mathjax = r.read("ui/vendor/mathjax/LICENSE")?;
    for l in r.read("scripts/supply-chain/vendor-embedded.tsv")?.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
        let c: Vec<&str> = l.split('\t').collect();
        if c.len() < 6 {
            return Err(format!("vendor-embedded.tsv: bad row {l}"));
        }
        let (host, n, v, lic) = (c[0], c[3], c[4], c[5]);
        match texts.get(&format!("{n}@{v}")) {
            Some(t) => push(n, v, lic, "LICENSE", t.clone()),
            None if host == "mathjax" && lic == "Apache-2.0" => push(n, v, lic, "LICENSE", mathjax.clone()),
            None => return Err(format!("no licence text for {n} {v}, compiled into {host}")),
        }
    }
    Ok(())
}

fn fonts(r: &mut Repo, out: &mut Vec<Item>) -> Result<(), String> {
    let mut push = |name: &str, license: &str, text: String| {
        out.push(Item { name: name.into(), version: String::new(), license: license.into(), origin: "", texts: vec![("LICENSE".into(), text)] });
    };
    let ofl = r.read("ui/fonts/LICENSE-OFL.txt")?;
    for name in ["Inter", "Source Code Pro"] {
        let part = ofl.split("\n==== ").skip(1).find(|p| p.starts_with(&format!("{name} (")));
        let (_, text) = part.and_then(|p| p.split_once('\n')).ok_or_else(|| format!("LICENSE-OFL.txt: no part for {name}"))?;
        push(name, "OFL-1.1", format!("{}\n", text.trim()));
    }
    let dir = r.root.join("ui/vendor/excalidraw/fonts");
    let mut dirs = Vec::new();
    for e in std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let e = e.map_err(|e| format!("{}: {e}", dir.display()))?;
        if e.path().is_dir() {
            dirs.push(e.file_name().to_string_lossy().into_owned());
        }
    }
    r.inputs.push(dir);
    dirs.sort();
    for d in dirs {
        let t = r.read(&format!("ui/vendor/excalidraw/fonts/{d}/LICENSE"))?;
        let lic = if t.to_ascii_uppercase().contains("SIL OPEN FONT LICENSE") {
            "OFL-1.1"
        } else if t.starts_with("MIT License") {
            "MIT"
        } else {
            return Err(format!("fonts/{d}/LICENSE: licence not recognised"));
        };
        push(FONT_NAMES.iter().find(|(k, _)| *k == d).map_or(d.as_str(), |(_, n)| *n), lic, t);
    }
    Ok(())
}

fn notices(md: &str, out: &mut Vec<Item>) -> Result<(), String> {
    let secs = sections(md, "## ");
    for (h, text) in &secs {
        let Some((_, name, lic)) = NOTICES.iter().find(|(k, ..)| *k == h.as_str()) else {
            if COVERED.contains(&h.as_str()) {
                continue;
            }
            return Err(format!("THIRD-PARTY.md: section \"{h}\" is not in licenses_gen.rs (NOTICES or COVERED)"));
        };
        out.push(Item { name: (*name).into(), version: String::new(), license: (*lic).into(), origin: "", texts: vec![("LICENSE".into(), text.clone())] });
    }
    for (h, ..) in NOTICES {
        if !secs.iter().any(|(k, _)| k == h) {
            return Err(format!("THIRD-PARTY.md: section \"{h}\" is gone"));
        }
    }
    Ok(())
}

/// Err names a component without a licence or without a text. Only then a package that names the
/// MIT License, but whose own files do not spell it out (objc2, fastdom, radix-ui), gets the
/// standard terms: added first, they would hide that the text is missing.
fn complete(items: &mut [Item]) -> Result<(), String> {
    if let Some(i) = items.iter().find(|i| i.license.is_empty() || i.texts.is_empty() || i.texts.iter().any(|(_, t)| t.trim().is_empty())) {
        return Err(format!("{} {}: no licence or an empty text", i.name, i.version));
    }
    for i in items.iter_mut().filter(|i| i.license == "MIT" && !i.texts.iter().any(|(_, t)| t.contains("Permission is hereby granted"))) {
        i.texts.push(("MIT".into(), MIT_TERMS.into()));
    }
    Ok(())
}

/// everything, sorted by name; `root` = the repository. Also the files read (rerun-if-changed).
pub fn collect(root: &Path) -> Result<(Vec<Item>, Vec<PathBuf>), String> {
    let mut r = Repo { root: root.to_path_buf(), inputs: Vec::new() };
    let mut items = crates(&r.read("src-tauri/Cargo.lock")?, &r.read("src-tauri/data/licenses/crates.json")?)?;
    let md = r.read("THIRD-PARTY.md")?;
    npm(&mut r, &md, &mut items)?;
    fonts(&mut r, &mut items)?;
    notices(&md, &mut items)?;
    items.sort_by_cached_key(|i| (i.name.trim_start_matches('@').to_lowercase(), i.version.clone(), i.origin));
    let mut seen = BTreeSet::new();
    items.retain(|i| seen.insert((i.name.clone(), i.version.clone(), i.origin)));
    complete(&mut items)?;
    Ok((items, r.inputs))
}

/// {"items":[{name,version,license,origin,texts:[[file, index]]}],"texts":[..]}, each text once
pub fn to_json(items: &[Item]) -> String {
    let (mut ids, mut texts): (HashMap<&str, usize>, Vec<&str>) = (HashMap::new(), Vec::new());
    let mut rows = Vec::new();
    for i in items {
        let mut refs = Vec::new();
        for (file, t) in &i.texts {
            let n = *ids.entry(t.as_str()).or_insert_with(|| {
                texts.push(t.as_str());
                texts.len() - 1
            });
            refs.push(json!([file, n]));
        }
        rows.push(json!({ "name": i.name, "version": i.version, "license": i.license, "origin": i.origin, "texts": refs }));
    }
    json!({ "items": rows, "texts": texts }).to_string()
}
