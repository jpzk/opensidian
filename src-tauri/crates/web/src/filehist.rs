// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* File recovery on the web: snapshots of vault notes kept in the APP store
   (OPFS app/history/, the same store as opensidian.json), so they live outside
   the vault like the desktop's <app data>/history/ and never get indexed or
   exported with it. One vault per origin, so there is one history.

     history/index.json   {"format":1,"next":N,"rows":[Row...],"pending":{path:ts}}
     history/v/<seq>      the bytes of version <seq>

   The rules the modal sees are the shared core ones (opensidian_core::filerec):
   which files get snapshots, the settings file, the plugin switch, the size unit
   and the line diff. The store is simpler than the desktop journal (no CAS, no
   watcher: the browser has no external editors), with the same visible policy:
   - an opened note gets a baseline; an own save is stored at most once per
     snapshot interval, a save inside the interval is PENDING and is stored by
     the first hook or listing after the interval (the desktop tick)
   - before a note is deleted or renamed, its pending edit is stored now
   - a restore first stores the text it overwrites, then the restored bytes
   - rows older than History length are dropped (with their blobs)
   - byte-identical to the newest row = no new row
   A broken index.json is never overwritten: every write hook refuses. */
use opensidian_core::filerec::{is_note, line_diff, plugin_on, text_units, DiffLine, Settings};
use opensidian_core::vault::norm;
use opensidian_core::Vault;
use serde_json::{json, Map, Value};

pub const INDEX: &str = "history/index.json";
pub const DIR: &str = "history";
const BLOBS: &str = "history/v";
/// .obsidian files the store reads from the VAULT
pub const SETTINGS_REL: &str = ".obsidian/file-recovery.json";
pub const CORE_PLUGINS_REL: &str = ".obsidian/core-plugins.json";
const DAY_MS: u64 = 86_400_000;
const FORMAT: u64 = 1;

/// A listed version: the desktop Row's JSON shape (Entry flattened + len).
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub seq: u64,
    pub ts_ms: u64,
    pub reason: String,
    /// content id (fnv1a-64 hex) — dedup only, bytes are compared too
    pub sha: String,
    pub size: u64,
    pub path: String,
    /// UTF-16 units of the decoded text (core text_units)
    pub len: u64,
}

impl Row {
    pub fn to_json(&self) -> Value {
        json!({ "seq": self.seq, "ts_ms": self.ts_ms, "reason": self.reason, "sha": self.sha, "size": self.size,
                "path": self.path, "from": Value::Null, "len": self.len })
    }
    fn from_json(v: &Value) -> Option<Row> {
        Some(Row {
            seq: v.get("seq")?.as_u64()?,
            ts_ms: v.get("ts_ms")?.as_u64()?,
            reason: v.get("reason")?.as_str()?.to_string(),
            sha: v.get("sha")?.as_str()?.to_string(),
            size: v.get("size")?.as_u64()?,
            path: v.get("path")?.as_str()?.to_string(),
            len: v.get("len")?.as_u64()?,
        })
    }
}

#[derive(Debug, Default)]
struct Journal {
    next: u64,
    rows: Vec<Row>,
    /// path -> ts of the deferred own save
    pending: Map<String, Value>,
}

fn fnv(b: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &x in b {
        h ^= x as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("fnv1a-{h:016x}")
}

fn blob(seq: u64) -> String {
    format!("{BLOBS}/{seq}")
}

/// The vault's switch and settings (absent / unreadable = ON, defaults). An
/// array core-plugins.json (the legacy list form) means ON only if listed.
pub async fn config(vault: &dyn Vault) -> Option<Settings> {
    let cp = vault.read_string(CORE_PLUGINS_REL).await.ok().and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let on = match &cp {
        Some(Value::Array(a)) => a.iter().any(|x| x.as_str() == Some("file-recovery")),
        Some(v) => plugin_on(v),
        None => true,
    };
    if !on {
        return None;
    }
    let s = vault.read_string(SETTINGS_REL).await.ok().and_then(|s| serde_json::from_str::<Value>(&s).ok());
    Some(s.map(|v| Settings::from_json(&v)).unwrap_or_default())
}

pub struct Hist<'a> {
    pub st: &'a dyn Vault,
    pub vault: &'a dyn Vault,
    pub settings: Settings,
}

impl Hist<'_> {
    async fn load(&self) -> Result<Journal, String> {
        let Ok(s) = self.st.read_string(INDEX).await else {
            if self.st.stat(INDEX).await.ok().flatten().is_some() {
                return Err("file history index is unreadable".into());
            }
            return Ok(Journal { next: 1, ..Journal::default() });
        };
        let v: Value = serde_json::from_str(&s).map_err(|e| format!("file history index is broken: {e}"))?;
        if v.get("format").and_then(Value::as_u64) != Some(FORMAT) {
            return Err("file history index has an unknown format".into());
        }
        let rows = v.get("rows").and_then(Value::as_array).ok_or("file history index has no rows")?;
        let rows: Option<Vec<Row>> = rows.iter().map(Row::from_json).collect();
        let rows = rows.ok_or("file history index has a broken row")?;
        let next = v.get("next").and_then(Value::as_u64).unwrap_or(1).max(rows.iter().map(|r| r.seq + 1).max().unwrap_or(1));
        let pending = v.get("pending").and_then(Value::as_object).cloned().unwrap_or_default();
        Ok(Journal { next, rows, pending })
    }

    async fn save(&self, j: &Journal) -> Result<(), String> {
        let rows: Vec<Value> = j.rows.iter().map(Row::to_json).collect();
        let body = json!({ "format": FORMAT, "next": j.next, "rows": rows, "pending": j.pending }).to_string();
        self.st.write(INDEX, body.as_bytes()).await.map_err(|e| e.to_string())
    }

    fn newest<'j>(j: &'j Journal, path: &str) -> Option<&'j Row> {
        j.rows.iter().filter(|r| r.path == path).max_by_key(|r| r.seq)
    }

    /// Store `bytes` as a new version of `path` unless they equal its newest row.
    async fn put(&self, j: &mut Journal, path: &str, bytes: &[u8], reason: &str, now: u64) -> Result<Option<u64>, String> {
        let sha = fnv(bytes);
        if let Some(n) = Self::newest(j, path) {
            if n.sha == sha && n.size == bytes.len() as u64 && self.st.read(&blob(n.seq)).await.is_ok_and(|b| b == bytes) {
                return Ok(None);
            }
        }
        let seq = j.next;
        self.st.write(&blob(seq), bytes).await.map_err(|e| e.to_string())?;
        j.next += 1;
        j.rows.push(Row { seq, ts_ms: now, reason: reason.into(), sha, size: bytes.len() as u64, path: path.into(), len: text_units(bytes) });
        Ok(Some(seq))
    }

    /// Store the vault's current bytes of `path` (a missing file stores nothing).
    async fn put_disk(&self, j: &mut Journal, path: &str, reason: &str, now: u64) -> Result<Option<u64>, String> {
        match self.vault.read(path).await {
            Ok(b) => self.put(j, path, &b, reason, now).await,
            Err(_) => Ok(None),
        }
    }

    /// Store every pending save whose interval is over.
    async fn flush(&self, j: &mut Journal, now: u64) -> Result<(), String> {
        let iv = self.settings.interval_ms();
        let jr: &Journal = j;
        let due: Vec<String> =
            jr.pending.keys().filter(|p| Self::newest(jr, p).is_none_or(|n| now.saturating_sub(n.ts_ms) >= iv)).cloned().collect();
        for p in due {
            j.pending.remove(&p);
            self.put_disk(j, &p, "own-save", now).await?;
        }
        Ok(())
    }

    /// Drop rows older than History length, and their blobs.
    async fn prune(&self, j: &mut Journal, now: u64) {
        let max = (self.settings.keep_days * DAY_MS as f64) as u64;
        let (keep, gone): (Vec<Row>, Vec<Row>) = std::mem::take(&mut j.rows).into_iter().partition(|r| now.saturating_sub(r.ts_ms) <= max);
        j.rows = keep;
        for r in gone {
            let _ = self.st.delete(&blob(r.seq)).await;
        }
    }

    /// Flush due pending saves, prune, save (the tail of every write hook).
    async fn finish(&self, mut j: Journal, now: u64) -> Result<Journal, String> {
        self.flush(&mut j, now).await?;
        self.prune(&mut j, now).await;
        self.save(&j).await?;
        Ok(j)
    }

    /// stock A6: a note shown in an editor gets its baseline (dedup vs newest).
    pub async fn opened(&self, path: &str, now: u64) -> Result<(), String> {
        if !is_note(path) {
            return Ok(());
        }
        let mut j = self.load().await?;
        if Self::newest(&j, path).is_none() {
            self.put_disk(&mut j, path, "own-save", now).await?;
        }
        self.finish(j, now).await.map(|_| ())
    }

    /// The app just wrote `path`: stored now if its interval is over, else pending.
    pub async fn saved(&self, path: &str, now: u64) -> Result<(), String> {
        if !is_note(path) {
            return Ok(());
        }
        let iv = self.settings.interval_ms();
        let mut j = self.load().await?;
        let inside = Self::newest(&j, path).is_some_and(|n| now.saturating_sub(n.ts_ms) < iv);
        if inside {
            j.pending.insert(path.to_string(), json!(now));
        } else {
            j.pending.remove(path);
            self.put_disk(&mut j, path, "own-save", now).await?;
        }
        self.finish(j, now).await.map(|_| ())
    }

    /// `path` is about to be deleted / moved away: its pending edit is stored now.
    pub async fn leaving(&self, path: &str, now: u64) -> Result<(), String> {
        if !is_note(path) {
            return Ok(());
        }
        let mut j = self.load().await?;
        if j.pending.remove(path).is_some() {
            self.put_disk(&mut j, path, "own-save", now).await?;
        }
        self.finish(j, now).await.map(|_| ())
    }

    /// Visible versions of `path`, newest first (after a due flush).
    pub async fn versions(&self, path: &str, now: u64) -> Result<Vec<Row>, String> {
        let j = self.load().await?;
        let j = self.finish(j, now).await?;
        let mut v: Vec<Row> = j.rows.into_iter().filter(|r| r.path == path).collect();
        v.sort_by(|a, b| b.seq.cmp(&a.seq));
        Ok(v)
    }

    /// Every path with a version, sorted (deleted files included, stock G6).
    pub async fn files(&self, now: u64) -> Result<Vec<String>, String> {
        let j = self.load().await?;
        let j = self.finish(j, now).await?;
        let set: std::collections::BTreeSet<String> = j.rows.into_iter().map(|r| r.path).collect();
        Ok(set.into_iter().collect())
    }

    async fn row(&self, seq: u64) -> Result<Row, String> {
        self.load().await?.rows.into_iter().find(|r| r.seq == seq).ok_or_else(|| format!("no snapshot {seq}"))
    }

    pub async fn read(&self, seq: u64) -> Result<Vec<u8>, String> {
        self.row(seq).await?;
        self.st.read(&blob(seq)).await.map_err(|e| e.to_string())
    }

    /// stock A12: `seq` against the next older version of its path (oldest: vs empty).
    pub async fn diff(&self, seq: u64) -> Result<Vec<DiffLine>, String> {
        let j = self.load().await?;
        let r = j.rows.iter().find(|r| r.seq == seq).ok_or_else(|| format!("no snapshot {seq}"))?;
        let new = self.st.read(&blob(seq)).await.map_err(|e| e.to_string())?;
        let older = j.rows.iter().filter(|o| o.path == r.path && o.seq < seq).max_by_key(|o| o.seq);
        let old = match older {
            Some(o) => self.st.read(&blob(o.seq)).await.map_err(|e| e.to_string())?,
            None => Vec::new(),
        };
        Ok(line_diff(&String::from_utf8_lossy(&old), &String::from_utf8_lossy(&new)))
    }

    /// stock A15 / A10: write version `seq` back over (or recreate) its file, or
    /// to `as_path` (a note path); the overwritten text is stored first.
    /// Returns (vault path written, ts of the restored version).
    pub async fn restore(&self, seq: u64, as_path: Option<&str>, now: u64) -> Result<(String, u64), String> {
        let r = self.row(seq).await?;
        let target = match as_path {
            Some(a) => {
                let a = norm(a).map_err(|e| e.to_string())?;
                if a.is_empty() || !is_note(&a) {
                    return Err(format!("cannot restore to {a}"));
                }
                a
            }
            None => r.path.clone(),
        };
        let bytes = self.st.read(&blob(seq)).await.map_err(|e| e.to_string())?;
        let mut j = self.load().await?;
        j.pending.remove(&target);
        self.put_disk(&mut j, &target, "pre-write", now).await?;
        self.vault.write(&target, &bytes).await.map_err(|e| e.to_string())?;
        self.put(&mut j, &target, &bytes, "restore", now).await?;
        self.finish(j, now).await?;
        Ok((target, r.ts_ms))
    }

    /// stock "Clear history": every version gone.
    pub async fn clear(&self) -> Result<(), String> {
        if self.st.stat(DIR).await.map_err(|e| e.to_string())?.is_none() {
            return Ok(());
        }
        self.st.delete(DIR).await.map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opensidian_core::{block_ready, MemVault};

    const MIN: u64 = 60_000;
    const T0: u64 = 1_800_000_000_000;

    fn texts(h: &Hist, p: &str, now: u64) -> Vec<String> {
        block_ready(h.versions(p, now)).unwrap().iter().map(|r| String::from_utf8(block_ready(h.read(r.seq)).unwrap()).unwrap()).collect()
    }

    #[test]
    fn baseline_then_one_save_per_interval_and_pending_flushes_later() {
        let (st, v) = (MemVault::default(), MemVault::default());
        let h = Hist { st: &st, vault: &v, settings: Settings { interval_minutes: 5.0, keep_days: 7.0 } };
        block_ready(v.write("N.md", b"a")).unwrap();
        block_ready(h.opened("N.md", T0)).unwrap();
        block_ready(h.opened("N.md", T0 + 1)).unwrap();
        assert_eq!(texts(&h, "N.md", T0 + 2), ["a"], "baseline once");
        block_ready(v.write("N.md", b"ab")).unwrap();
        block_ready(h.saved("N.md", T0 + MIN)).unwrap();
        block_ready(v.write("N.md", b"abc")).unwrap();
        block_ready(h.saved("N.md", T0 + 2 * MIN)).unwrap();
        assert_eq!(texts(&h, "N.md", T0 + 3 * MIN), ["a"], "inside the interval: pending");
        assert_eq!(texts(&h, "N.md", T0 + 5 * MIN), ["abc", "a"], "the listing after the interval stores the pending save");
        // a non-note gets nothing
        block_ready(v.write("x.txt", b"t")).unwrap();
        block_ready(h.opened("x.txt", T0)).unwrap();
        assert_eq!(block_ready(h.files(T0 + 6 * MIN)).unwrap(), ["N.md"]);
        // the store lives in its own Vault, never in the vault
        assert!(block_ready(v.stat("history")).unwrap().is_none());
        let rows = block_ready(h.versions("N.md", T0 + 6 * MIN)).unwrap();
        let j = rows[0].to_json();
        assert_eq!((j["len"].as_u64(), j["size"].as_u64(), j["path"].as_str(), j["reason"].as_str()), (Some(3), Some(3), Some("N.md"), Some("own-save")));
    }

    #[test]
    fn delete_stores_the_pending_edit_and_restore_recreates() {
        let (st, v) = (MemVault::default(), MemVault::default());
        let h = Hist { st: &st, vault: &v, settings: Settings { interval_minutes: 5.0, keep_days: 7.0 } };
        block_ready(v.write("d/N.md", b"one")).unwrap();
        block_ready(h.opened("d/N.md", T0)).unwrap();
        block_ready(v.write("d/N.md", b"two")).unwrap();
        block_ready(h.saved("d/N.md", T0 + MIN)).unwrap();
        block_ready(h.leaving("d/N.md", T0 + 2 * MIN)).unwrap();
        block_ready(v.delete("d/N.md")).unwrap();
        assert_eq!(texts(&h, "d/N.md", T0 + 3 * MIN), ["two", "one"]);
        let rows = block_ready(h.versions("d/N.md", T0 + 3 * MIN)).unwrap();
        let (p, ts) = block_ready(h.restore(rows[1].seq, None, T0 + 4 * MIN)).unwrap();
        assert_eq!((p.as_str(), ts), ("d/N.md", T0));
        assert_eq!(block_ready(v.read("d/N.md")).unwrap(), b"one");
        assert_eq!(texts(&h, "d/N.md", T0 + 5 * MIN), ["one", "two", "one"], "the restore is listed on top");
        // restoring over live text stores that text first
        block_ready(v.write("d/N.md", b"unsaved")).unwrap();
        block_ready(h.restore(rows[0].seq, None, T0 + 6 * MIN)).unwrap();
        assert_eq!(texts(&h, "d/N.md", T0 + 7 * MIN)[..2], ["two".to_string(), "unsaved".to_string()]);
        // as_path must be a note path
        assert!(block_ready(h.restore(rows[0].seq, Some("../x.md"), T0)).is_err());
        assert!(block_ready(h.restore(rows[0].seq, Some("x.png"), T0)).is_err());
        assert!(block_ready(h.restore(9999, None, T0)).is_err());
        // diff: vs the next older version, the oldest vs empty
        let ops = |d: Vec<DiffLine>| d.iter().map(|l| format!("{} {}", l.op, l.text)).collect::<Vec<_>>();
        assert_eq!(ops(block_ready(h.diff(rows[0].seq)).unwrap()), ["del one", "ins two"]);
        assert_eq!(ops(block_ready(h.diff(rows[1].seq)).unwrap()), ["ins one"]);
    }

    #[test]
    fn history_length_prunes_and_clear_empties_and_broken_index_is_kept() {
        let (st, v) = (MemVault::default(), MemVault::default());
        let h = Hist { st: &st, vault: &v, settings: Settings { interval_minutes: 0.0, keep_days: 1.5 } };
        block_ready(v.write("A.md", b"old")).unwrap();
        block_ready(h.saved("A.md", T0)).unwrap();
        block_ready(v.write("A.md", b"mid")).unwrap();
        block_ready(h.saved("A.md", T0 + 10 * 3_600_000)).unwrap();
        block_ready(v.write("A.md", b"new")).unwrap();
        block_ready(h.saved("A.md", T0 + 40 * 3_600_000)).unwrap();
        // keepDays 1.5 = 36 h: the 40 h old row and its blob are gone, the 30 h one stays
        assert_eq!(texts(&h, "A.md", T0 + 40 * 3_600_000), ["new", "mid"]);
        assert_eq!(block_ready(st.list("history/v")).unwrap().len(), 2);
        block_ready(h.clear()).unwrap();
        assert!(block_ready(h.files(T0)).unwrap().is_empty());
        block_ready(h.clear()).unwrap();
        block_ready(st.write(INDEX, b"{not json")).unwrap();
        assert!(block_ready(h.saved("A.md", T0)).is_err());
        assert_eq!(block_ready(st.read(INDEX)).unwrap(), b"{not json", "a broken index is never overwritten");
    }

    #[test]
    fn config_reads_the_switch_and_settings_from_the_vault() {
        let v = MemVault::default();
        assert_eq!(block_ready(config(&v)), Some(Settings::default()));
        block_ready(v.write(SETTINGS_REL, br#"{"intervalMinutes":1,"keepDays":3}"#)).unwrap();
        assert_eq!(block_ready(config(&v)), Some(Settings { interval_minutes: 1.0, keep_days: 3.0 }));
        block_ready(v.write(CORE_PLUGINS_REL, br#"{"file-recovery":false}"#)).unwrap();
        assert_eq!(block_ready(config(&v)), None);
        block_ready(v.write(CORE_PLUGINS_REL, br#"["canvas"]"#)).unwrap();
        assert_eq!(block_ready(config(&v)), None, "a list without file-recovery = off");
        block_ready(v.write(CORE_PLUGINS_REL, br#"["file-recovery"]"#)).unwrap();
        assert!(block_ready(config(&v)).is_some());
    }
}
