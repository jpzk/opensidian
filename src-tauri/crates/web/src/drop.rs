// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* drop — OS file drops into the running web app (web-drop, docs/web/drop.md).
   The desktop gets a drop as paths from the native XDND transport, stores them
   under a one-shot ticket (dropticket.rs) and emits `drop-files` {ticket, names};
   ui/ then calls attach_files(note, ticket). The web shim keeps that contract so
   ui/ is shared unchanged: it reads the DataTransfer, STAGES the bytes here
   (drop_stage -> ticket), and emits the same `drop-files` event. attach_files /
   drop_into consume the ticket and land the files through the Vault trait.
   Every rule (name, type, cap, content, collision, link text) is core::drop;
   this file only holds the staged bytes and does the writes.

   A ticket is a HANDLE, not a capability: the bytes came from this page anyway.
   It is still single use, expires, and the store is bounded (count + bytes). */
use std::cell::{Cell, RefCell};

use opensidian_core::drop::{self as rules, Refused};
use opensidian_core::{clock, Vault};
use serde_json::{json, Value};

/// a staged ticket lives this long (desktop dropticket: a drop is consumed at once)
pub const TTL_MS: u64 = 60_000;
/// at most this many tickets pending; the oldest is dropped first
pub const MAX_PENDING: usize = 4;

/// one dropped item as the shim read it: data None = not read (a directory, an
/// unreadable entry, or over its cap / the staging budget)
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub name: String,
    pub size: u64,
    pub dir: bool,
    pub data: Option<Vec<u8>>,
    /// Some(budget): the bytes were not kept, the drop went over the staging budget
    pub over: Option<u64>,
}

struct Staged {
    ticket: String,
    at_ms: u64,
    items: Vec<Item>,
}

#[derive(Default)]
pub struct Drops {
    pending: RefCell<Vec<Staged>>,
    seq: Cell<u64>,
}

fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

impl Drops {
    /// Stage one drop -> its ticket (32 hex). More than MAX_ENTRIES items is refused
    /// whole; bytes past MAX_STAGED_BYTES in total are not kept (that item is
    /// refused TooBig when it is landed).
    pub fn stage(&self, items: Vec<Item>) -> Result<String, String> {
        self.stage_budget(items, rules::MAX_STAGED_BYTES)
    }

    fn stage_budget(&self, mut items: Vec<Item>, budget: u64) -> Result<String, String> {
        if items.is_empty() {
            return Err("nothing to attach".into());
        }
        if items.len() > rules::MAX_ENTRIES {
            return Err(format!("a drop may carry at most {} files", rules::MAX_ENTRIES));
        }
        let mut total = 0u64;
        for it in &mut items {
            match &it.data {
                Some(d) => {
                    let n = d.len() as u64;
                    if total + n > budget {
                        it.data = None;
                        it.over = Some(budget);
                    } else {
                        total += n;
                    }
                }
                // the shim did not read an admissible file because the drop was over the budget
                None if !it.dir && rules::admit(&it.name, it.size).is_ok() && total + it.size > budget => it.over = Some(budget),
                None => {}
            }
        }
        let now = clock::now_ms();
        let n = self.seq.get().wrapping_add(1);
        self.seq.set(n);
        let ticket = format!("{:016x}{:016x}", mix(now ^ n.rotate_left(32)), mix(n ^ 0x5bd1_e995 ^ now.rotate_left(17)));
        let mut p = self.pending.borrow_mut();
        p.retain(|s| now.saturating_sub(s.at_ms) < TTL_MS);
        while p.len() >= MAX_PENDING {
            p.remove(0);
        }
        p.push(Staged { ticket: ticket.clone(), at_ms: now, items });
        Ok(ticket)
    }

    /// Consume a ticket (single use, whatever happens next).
    pub fn take(&self, ticket: &str) -> Result<Vec<Item>, String> {
        let now = clock::now_ms();
        let mut p = self.pending.borrow_mut();
        let i = p.iter().position(|s| s.ticket == ticket).ok_or("this drop is no longer available (unknown or used ticket)")?;
        let s = p.remove(i);
        if now.saturating_sub(s.at_ms) >= TTL_MS {
            return Err("this drop is no longer available (expired)".into());
        }
        Ok(s.items)
    }

    pub fn pending(&self) -> usize {
        self.pending.borrow().len()
    }
}

/// desktop Attached: text to insert, vault paths written, one sentence per refusal
#[derive(Debug, Default, PartialEq)]
pub struct Landed {
    pub text: String,
    pub copied: Vec<String>,
    pub refused: Vec<String>,
    /// notes (.md, without the extension) that landed: the index learns them
    pub notes: Vec<String>,
}

impl Landed {
    pub fn to_json(&self) -> Value {
        json!({ "text": self.text, "copied": self.copied, "refused": self.refused, "kept": [], "notes": self.notes })
    }
}

/// Land every item into `dir` (a core::drop::safe_dir value, "" = root, already
/// existing): never an overwrite, a refused item is never written.
pub async fn land(v: &dyn Vault, dir: &str, items: Vec<Item>, notice: Option<String>) -> Landed {
    let mut out = Landed::default();
    out.refused.extend(notice);
    let mut taken: Vec<String> = match v.list(dir).await {
        Ok(es) => es.into_iter().map(|e| e.name).collect(),
        Err(_) => Vec::new(),
    };
    let mut links = Vec::new();
    for it in items {
        let shown = it.name.clone();
        match land_one(v, dir, it, &mut taken).await {
            Ok((name, form)) => {
                links.push(rules::link_text(&name, form));
                let rel = if dir.is_empty() { name.clone() } else { format!("{dir}/{name}") };
                if form == rules::Form::NoteLink {
                    if let Some(n) = rel.strip_suffix(".md") {
                        out.notes.push(n.to_string());
                    }
                }
                out.copied.push(rel);
            }
            Err(r) => out.refused.push(r.say(&shown)),
        }
    }
    out.text = links.join("\n");
    out
}

async fn land_one(v: &dyn Vault, dir: &str, it: Item, taken: &mut Vec<String>) -> Result<(String, rules::Form), Refused> {
    if it.dir {
        return Err(Refused::NotAFile); // folders are refused, as on desktop (docs/web/drop.md §3.2)
    }
    let (name, rule) = rules::admit(&it.name, it.size)?;
    let data = match (it.data, it.over) {
        (Some(d), _) => d,
        (None, Some(b)) => return Err(Refused::TooBig(it.size.max(b + 1), b)),
        // not read by the shim although type and size were fine: unreadable
        (None, None) => return Err(Refused::NotAFile),
    };
    rules::check_bytes(name, rule, &data)?;
    for cand in rules::cand_names(name) {
        // the listing is the first filter; stat right before the write is the second
        // (another tab of this origin may have written meanwhile): never an overwrite
        if taken.iter().any(|t| t == &cand) {
            continue;
        }
        let rel = if dir.is_empty() { cand.clone() } else { format!("{dir}/{cand}") };
        match v.stat(&rel).await {
            Ok(None) => {}
            Ok(Some(_)) => {
                taken.push(cand);
                continue;
            }
            Err(e) => return Err(Refused::Io(e.to_string())),
        }
        if let Err(e) = v.write(&rel, &data).await {
            let _ = v.delete(&rel).await;
            return Err(Refused::Io(e.to_string()));
        }
        taken.push(cand.clone());
        return Ok((cand, rule.form));
    }
    Err(Refused::NoFreeName)
}

#[cfg(test)]
mod tests {
    use super::*;
    use opensidian_core::{block_ready, MemVault};

    fn it(name: &str, data: &[u8]) -> Item {
        Item { name: name.into(), size: data.len() as u64, dir: false, data: Some(data.to_vec()), over: None }
    }

    #[test]
    fn tickets_are_single_use_and_bounded() {
        let d = Drops::default();
        assert!(d.stage(vec![]).is_err());
        let t = d.stage(vec![it("a.png", b"x")]).unwrap();
        assert_eq!(t.len(), 32);
        assert!(t.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(d.take(&t).unwrap().len(), 1);
        assert!(d.take(&t).is_err(), "single use");
        assert!(d.take("0".repeat(32).as_str()).is_err());
        let ts: Vec<String> = (0..MAX_PENDING + 2).map(|_| d.stage(vec![it("a.png", b"x")]).unwrap()).collect();
        assert_eq!(d.pending(), MAX_PENDING);
        assert!(d.take(&ts[0]).is_err(), "oldest evicted");
        assert!(d.take(&ts[MAX_PENDING + 1]).is_ok());
        let many: Vec<Item> = (0..rules::MAX_ENTRIES + 1).map(|i| it(&format!("{i}.png"), b"x")).collect();
        assert!(d.stage(many).is_err());
    }

    #[test]
    fn land_rules_collisions_and_confinement() {
        let v = MemVault::default();
        block_ready(v.write("att/img.png", b"old")).unwrap();
        let items = vec![
            it("img.png", b"\x89PNG new"),
            it("doc.pdf", b"%PDF-1.4\n"),
            it("ref.md", b"# Ref\n"),
            it("fake.pdf", b"MZ"),
            it("../up.png", b"x"),
            it(".hidden.png", b"x"),
            it("evil\u{202E}gnp.png", b"x"),
            it("page.html", b"<script>"),
            Item { name: "big.png".into(), size: 33 << 20, dir: false, data: None, over: None },
            Item { name: "Folder".into(), size: 0, dir: true, data: None, over: None },
            it("evil.svg", b"<svg><script>x</script></svg>"),
        ];
        let l = block_ready(land(&v, "att", items, None));
        assert_eq!(l.copied, ["att/img 1.png", "att/doc.pdf", "att/ref.md", "att/evil.svg"]);
        assert_eq!(l.text, "![[img 1.png]]\n![[doc.pdf]]\n[[ref]]\n![[evil.svg]]");
        assert_eq!(l.notes, ["att/ref"]);
        assert_eq!(block_ready(v.read("att/img.png")).unwrap(), b"old", "never an overwrite");
        assert_eq!(block_ready(v.read("att/img 1.png")).unwrap(), b"\x89PNG new");
        assert_eq!(
            l.refused,
            [
                "fake.pdf: not a .pdf file (its content does not match the extension)",
                "../up.png: unsafe file name",
                ".hidden.png: unsafe file name",
                "evil\u{202E}gnp.png: unsafe file name",
                "page.html: .html is not a file type Opensidian can attach",
                "big.png: 33 MB is over the 32 MB limit",
                "Folder: not a regular file",
            ]
        );
        // nothing but the 4 landed files + the seed exists anywhere
        let all: Vec<String> = block_ready(v.list("att")).unwrap().into_iter().map(|e| e.name).collect();
        assert_eq!(all, ["doc.pdf", "evil.svg", "img 1.png", "img.png", "ref.md"]);
        assert_eq!(block_ready(v.list("")).unwrap().len(), 1);
    }

    #[test]
    fn staging_budget_refuses_the_overflow() {
        let d = Drops::default();
        let pdf = |n: &str| it(n, b"%PDF-1.4 0123456789"); // 19 bytes
        let t = d.stage_budget(vec![pdf("a.pdf"), pdf("b.pdf"), pdf("c.pdf"), it("d.png", b"x")], 40).unwrap();
        let items = d.take(&t).unwrap();
        assert!(items[0].data.is_some() && items[1].data.is_some());
        assert_eq!((items[2].data.is_none(), items[2].over), (true, Some(40)));
        assert!(items[3].data.is_some(), "a small item after the overflow still fits");
        // not read by the shim because of the budget (data None, admissible): over too
        let t = d.stage_budget(vec![pdf("e.pdf"), Item { name: "f.pdf".into(), size: 30, dir: false, data: None, over: None }], 40).unwrap();
        assert_eq!(d.take(&t).unwrap()[1].over, Some(40));
        let v = MemVault::default();
        let l = block_ready(land(&v, "", items, None));
        assert_eq!(l.copied, ["a.pdf", "b.pdf", "d.png"]);
        assert_eq!(l.refused, ["c.pdf: 0 MB is over the 0 MB limit"]);
    }
}
