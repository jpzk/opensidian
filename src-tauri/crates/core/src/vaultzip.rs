// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* vaultzip — vault import (zip archive or a picked folder) and export (zip)
   over the Vault trait, for front ends whose vault is not a folder the user
   can reach (the browser's OPFS). Public file format: PKWARE APPNOTE.TXT.
   - read: central directory (so data descriptors do not matter), zip64 end
     records + zip64 extra sizes, methods 0 (stored) and 8 (deflate, via
     miniz_oxide, already in the lock); CRC-32 checked (crc32 below: the
     locked crc32fast is too new for the six-week rule). Encrypted /
     other-method entries are skipped, not fatal.
   - safety: every name goes through vault::norm (no "..", no absolute or
     drive paths, no backslash tricks: zip-slip), the DECLARED sizes bound
     memory (MAX_TOTAL, MAX_ENTRIES) and an entry must inflate to exactly its
     declared size (zip bombs), OS junk (__MACOSX, .DS_Store, ...) is dropped.
   - import never touches the vault before the whole archive parsed; "replace"
     empties the vault only once there is at least one file to write.
   - write: deflate when it is smaller, else stored; UTF-8 names (flag bit 11),
     DOS time (UTC) + the "UT" extra (unix mtime); everything under one root
     folder, so a re-import strips it again (see strip_common_root). */
use crate::vault::{norm, Entry, VResult, Vault};

/// at most this many entries are read from one archive
pub const MAX_ENTRIES: usize = 200_000;
/// sum of the declared uncompressed sizes an import may unpack (wasm32 memory is 4 GiB)
pub const MAX_TOTAL: u64 = 2 << 30;

const SIG_LOCAL: u32 = 0x0403_4b50;
const SIG_CENTRAL: u32 = 0x0201_4b50;
const SIG_EOCD: u32 = 0x0605_4b50;
const SIG_EOCD64: u32 = 0x0606_4b50;
const SIG_LOC64: u32 = 0x0706_4b50;
const FLAG_ENCRYPTED: u16 = 1;
const FLAG_UTF8: u16 = 1 << 11;

/// CRC-32 (IEEE 802.3, reflected polynomial 0xEDB88320) as zip uses it;
/// byte-wise table, built at compile time.
const CRC_TABLE: [u32; 256] = {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
};
pub fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, &b| CRC_TABLE[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8))
}

/// One archive / folder member: a vault-relative path and its bytes, or a
/// directory (data None).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub path: String,
    pub data: Option<Vec<u8>>,
}

impl Item {
    pub fn file(path: impl Into<String>, data: Vec<u8>) -> Item {
        Item { path: path.into(), data: Some(data) }
    }
    pub fn dir(path: impl Into<String>) -> Item {
        Item { path: path.into(), data: None }
    }
}

/// What an import did: files written (vault paths), directories created, and
/// the members it left out with the reason.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    pub written: Vec<String>,
    pub dirs: usize,
    pub skipped: Vec<(String, String)>,
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    b.get(i..i + 2).map(|s| u16::from_le_bytes([s[0], s[1]]))
}
fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    b.get(i..i + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}
fn u64_at(b: &[u8], i: usize) -> Option<u64> {
    b.get(i..i + 8).map(|s| u64::from_le_bytes(s.try_into().unwrap_or([0; 8])))
}

const BAD: &str = "not a zip archive (or a damaged one)";

/// (entry count, central directory offset) from the end records.
fn end_records(b: &[u8]) -> Result<(u64, u64), String> {
    // EOCD = 22 bytes + a comment of at most 65535
    let lo = b.len().saturating_sub(22 + 0xFFFF);
    let mut i = b.len().checked_sub(22).ok_or(BAD)?;
    let eocd = loop {
        if u32_at(b, i) == Some(SIG_EOCD) && 22 + u16_at(b, i + 20).unwrap_or(0) as usize == b.len() - i {
            break i;
        }
        if i == lo {
            return Err(BAD.into());
        }
        i -= 1;
    };
    let mut count = u16_at(b, eocd + 10).ok_or(BAD)? as u64;
    let mut cd = u32_at(b, eocd + 16).ok_or(BAD)? as u64;
    // zip64: locator right before the EOCD points at the zip64 end record
    if eocd >= 20 && u32_at(b, eocd - 20) == Some(SIG_LOC64) {
        let at = u64_at(b, eocd - 12).ok_or(BAD)? as usize;
        if u32_at(b, at) != Some(SIG_EOCD64) {
            return Err(BAD.into());
        }
        count = u64_at(b, at + 32).ok_or(BAD)?;
        cd = u64_at(b, at + 48).ok_or(BAD)?;
    }
    Ok((count, cd))
}

/// zip64 extended information extra field (0x0001): replaces the 32-bit
/// fields that are 0xFFFFFFFF, in the order usize, csize, local offset.
fn zip64_extra(extra: &[u8], usize_: &mut u64, csize: &mut u64, off: &mut u64) -> Result<(), String> {
    let mut i = 0;
    while i + 4 <= extra.len() {
        let id = u16_at(extra, i).ok_or(BAD)?;
        let len = u16_at(extra, i + 2).ok_or(BAD)? as usize;
        let body = extra.get(i + 4..i + 4 + len).ok_or(BAD)?;
        if id == 1 {
            let mut j = 0;
            for f in [usize_, csize, off] {
                if *f == 0xFFFF_FFFF {
                    *f = u64_at(body, j).ok_or(BAD)?;
                    j += 8;
                }
            }
            return Ok(());
        }
        i += 4 + len;
    }
    Ok(())
}

/// Parse a whole archive. Members that cannot be unpacked (encrypted, an
/// unknown method) are returned in the skip list; a structural error, a CRC
/// mismatch or a size over the limits fails the whole archive.
pub fn read_zip(b: &[u8]) -> Result<(Vec<Item>, Vec<(String, String)>), String> {
    let (count, cd) = end_records(b)?;
    if count as usize > MAX_ENTRIES {
        return Err(format!("the archive has {count} entries, the limit is {MAX_ENTRIES}"));
    }
    let mut items = Vec::new();
    let mut skipped = Vec::new();
    let mut total: u64 = 0;
    let mut p = usize::try_from(cd).map_err(|_| BAD)?;
    for _ in 0..count {
        if u32_at(b, p) != Some(SIG_CENTRAL) {
            return Err(BAD.into());
        }
        let flags = u16_at(b, p + 8).ok_or(BAD)?;
        let method = u16_at(b, p + 10).ok_or(BAD)?;
        let crc = u32_at(b, p + 16).ok_or(BAD)?;
        let mut csize = u32_at(b, p + 20).ok_or(BAD)? as u64;
        let mut usize_ = u32_at(b, p + 24).ok_or(BAD)? as u64;
        let nlen = u16_at(b, p + 28).ok_or(BAD)? as usize;
        let xlen = u16_at(b, p + 30).ok_or(BAD)? as usize;
        let clen = u16_at(b, p + 32).ok_or(BAD)? as usize;
        let mut off = u32_at(b, p + 42).ok_or(BAD)? as u64;
        let name_b = b.get(p + 46..p + 46 + nlen).ok_or(BAD)?;
        let extra = b.get(p + 46 + nlen..p + 46 + nlen + xlen).ok_or(BAD)?;
        zip64_extra(extra, &mut usize_, &mut csize, &mut off)?;
        p += 46 + nlen + xlen + clen;
        // names without the UTF-8 flag (bit 11) are CP437 by the spec; the tools
        // that matter write UTF-8 regardless, so every name decodes as UTF-8 (lossy)
        let name = String::from_utf8_lossy(name_b).replace('\\', "/");
        if name.ends_with('/') {
            items.push(Item::dir(name.trim_end_matches('/')));
            continue;
        }
        if flags & FLAG_ENCRYPTED != 0 {
            skipped.push((name, "encrypted".into()));
            continue;
        }
        if method != 0 && method != 8 {
            skipped.push((name, format!("compression method {method} is not supported")));
            continue;
        }
        total = total.saturating_add(usize_);
        if total > MAX_TOTAL {
            return Err(format!("the archive unpacks to more than {} MiB", MAX_TOTAL >> 20));
        }
        let lo = usize::try_from(off).map_err(|_| BAD)?;
        if u32_at(b, lo) != Some(SIG_LOCAL) {
            return Err(BAD.into());
        }
        let start = lo + 30 + u16_at(b, lo + 26).ok_or(BAD)? as usize + u16_at(b, lo + 28).ok_or(BAD)? as usize;
        let end = usize::try_from(csize).ok().and_then(|c| start.checked_add(c)).ok_or(BAD)?;
        let raw = b.get(start..end).ok_or(BAD)?;
        let want = usize::try_from(usize_).map_err(|_| BAD)?;
        let data = if method == 0 {
            raw.to_vec()
        } else {
            miniz_oxide::inflate::decompress_to_vec_with_limit(raw, want).map_err(|e| format!("{name}: {e}"))?
        };
        if data.len() != want {
            return Err(format!("{name}: size does not match the archive's directory"));
        }
        if crc32(&data) != crc {
            return Err(format!("{name}: CRC mismatch (damaged archive)"));
        }
        items.push(Item::file(name, data));
    }
    Ok((items, skipped))
}

/// days since 1970-01-01 -> (y, m, d), proleptic Gregorian (inverse of
/// Hinnant's days_from_civil)
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// unix ms -> (DOS time, DOS date) in UTC, clamped to the DOS range 1980..=2107
fn dos_time(mtime_ms: u64) -> (u16, u16) {
    let secs = (mtime_ms / 1000) as i64;
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    if y < 1980 {
        return (0, (1 << 5) | 1);
    }
    if y > 2107 {
        return ((23 << 11) | (59 << 5) | 29, (127 << 9) | (12 << 5) | 31);
    }
    let s = secs.rem_euclid(86_400);
    let t = ((s / 3600) << 11) | (((s / 60) % 60) << 5) | ((s % 60) / 2);
    (t as u16, (((y - 1980) as u16) << 9) | ((m as u16) << 5) | d as u16)
}

/// One member for write_zip: path inside the archive, bytes (None = dir), mtime.
pub struct OutEntry {
    pub path: String,
    pub data: Option<Vec<u8>>,
    pub mtime_ms: u64,
}

/// Build an archive. Fails past the classic (non-zip64) limits: 65535
/// entries / 4 GiB, far beyond what a browser vault export holds.
pub fn write_zip(entries: &[OutEntry]) -> Result<Vec<u8>, String> {
    const TOO_BIG: &str = "the vault is too large for a zip export (65535 entries / 4 GiB)";
    if entries.len() > 0xFFFF {
        return Err(TOO_BIG.into());
    }
    let mut out = Vec::new();
    let mut central = Vec::new();
    let u32_of = |x: usize| u32::try_from(x).ok().filter(|v| *v != u32::MAX).ok_or(TOO_BIG);
    for e in entries {
        let is_dir = e.data.is_none();
        let name = if is_dir { format!("{}/", e.path) } else { e.path.clone() };
        let raw: &[u8] = e.data.as_deref().unwrap_or(&[]);
        let crc = crc32(raw);
        let packed = if raw.is_empty() { Vec::new() } else { miniz_oxide::deflate::compress_to_vec(raw, 6) };
        let (method, body): (u16, &[u8]) = if !raw.is_empty() && packed.len() < raw.len() { (8, &packed) } else { (0, raw) };
        let (t, d) = dos_time(e.mtime_ms);
        let secs = u32::try_from(e.mtime_ms / 1000).unwrap_or(u32::MAX);
        // "UT" extended timestamp: flags 1 = mtime present
        let mut ut = vec![0x55, 0x54, 5, 0, 1];
        ut.extend_from_slice(&secs.to_le_bytes());
        let off = u32_of(out.len())?;
        let (csize, usize_) = (u32_of(body.len())?, u32_of(raw.len())?);
        let nlen = u16::try_from(name.len()).map_err(|_| format!("{name}: name too long"))?;
        let common = |v: &mut Vec<u8>| {
            v.extend_from_slice(&20u16.to_le_bytes()); // version needed 2.0
            v.extend_from_slice(&FLAG_UTF8.to_le_bytes());
            v.extend_from_slice(&method.to_le_bytes());
            v.extend_from_slice(&t.to_le_bytes());
            v.extend_from_slice(&d.to_le_bytes());
            v.extend_from_slice(&crc.to_le_bytes());
            v.extend_from_slice(&csize.to_le_bytes());
            v.extend_from_slice(&usize_.to_le_bytes());
            v.extend_from_slice(&nlen.to_le_bytes());
            v.extend_from_slice(&(ut.len() as u16).to_le_bytes());
        };
        out.extend_from_slice(&SIG_LOCAL.to_le_bytes());
        common(&mut out);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&ut);
        out.extend_from_slice(body);

        central.extend_from_slice(&SIG_CENTRAL.to_le_bytes());
        central.extend_from_slice(&0x0314u16.to_le_bytes()); // made by: unix, 2.0
        common(&mut central);
        central.extend_from_slice(&0u16.to_le_bytes()); // comment
        central.extend_from_slice(&0u16.to_le_bytes()); // disk
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        let mode: u32 = if is_dir { (0o040_755 << 16) | 0x10 } else { 0o100_644 << 16 };
        central.extend_from_slice(&mode.to_le_bytes());
        central.extend_from_slice(&off.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
        central.extend_from_slice(&ut);
    }
    let cd_off = u32_of(out.len())?;
    let cd_len = u32_of(central.len())?;
    out.extend_from_slice(&central);
    out.extend_from_slice(&SIG_EOCD.to_le_bytes());
    out.extend_from_slice(&[0; 4]); // disk numbers
    let n = entries.len() as u16;
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&cd_len.to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    Ok(out)
}

/// OS metadata that is never vault content
fn is_junk(path: &str) -> bool {
    path.split('/').any(|c| c == "__MACOSX")
        || matches!(path.rsplit('/').next(), Some(".DS_Store" | "Thumbs.db" | "desktop.ini"))
}

/// A zip of a vault FOLDER ("MyVault/...") and a picked folder
/// (webkitRelativePath "MyVault/...") both carry the folder's name as the first
/// component of every member: drop it, so the members land at the vault root.
/// Not stripped when the shared component is itself vault content (".obsidian",
/// ".trash") or when any file sits at the top level.
fn strip_common_root(items: &mut [Item]) {
    let first = |p: &str| p.split('/').next().unwrap_or("").to_string();
    let Some(root) = items.iter().find(|i| i.data.is_some()).map(|i| first(&i.path)) else { return };
    if root.is_empty() || root == ".obsidian" || root == ".trash" {
        return;
    }
    let pre = format!("{root}/");
    let all = items.iter().all(|i| i.path == root && i.data.is_none() || i.path.starts_with(&pre));
    if all {
        for i in items.iter_mut() {
            i.path = i.path.strip_prefix(&pre).unwrap_or("").to_string();
        }
    }
}

/// Normalise members into vault paths: junk dropped, unsafe names skipped
/// (zip-slip), the common root stripped, duplicates skipped (first wins).
pub fn plan(mut items: Vec<Item>) -> (Vec<Item>, Vec<(String, String)>) {
    let mut skipped = Vec::new();
    items.retain(|i| !is_junk(&i.path));
    let mut ok = Vec::with_capacity(items.len());
    for mut i in items {
        let raw = i.path.replace('\\', "/");
        // an absolute member name is refused, not re-rooted: the archive was
        // not made from a vault (or was made to escape one)
        match norm(&raw).ok().filter(|_| !raw.starts_with('/')) {
            Some(n) => {
                i.path = n;
                ok.push(i)
            }
            None => skipped.push((raw, "unsafe path".to_string())),
        }
    }
    strip_common_root(&mut ok);
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(ok.len());
    for i in ok {
        if i.path.is_empty() {
            continue; // the root folder itself
        }
        if !seen.insert(i.path.clone()) {
            skipped.push((i.path, "duplicate".to_string()));
            continue;
        }
        out.push(i);
    }
    (out, skipped)
}

/// Write planned members into the vault. `replace` first deletes everything at
/// the vault root (only when there is at least one file to write). A member the
/// vault refuses (e.g. a file where a folder is) is skipped with the reason.
pub async fn import_items(v: &dyn Vault, items: Vec<Item>, replace: bool) -> Result<Report, String> {
    let (items, mut skipped) = plan(items);
    if !items.iter().any(|i| i.data.is_some()) {
        return Err("nothing to import: no files found".into());
    }
    if replace {
        let top = v.list("").await.map_err(|e| e.to_string())?;
        for Entry { name, .. } in top {
            v.delete(&name).await.map_err(|e| e.to_string())?;
        }
    }
    let mut rep = Report::default();
    for i in items {
        let r = match &i.data {
            None => v.mkdir(&i.path).await.map(|_| rep.dirs += 1),
            Some(d) => v.write(&i.path, d).await.map(|_| rep.written.push(i.path.clone())),
        };
        if let Err(e) = r {
            skipped.push((i.path, e.to_string()));
        }
    }
    rep.skipped = skipped;
    Ok(rep)
}

/// Import a zip archive: parse it completely, then write (see import_items).
pub async fn import_zip(v: &dyn Vault, zip: &[u8], replace: bool) -> Result<Report, String> {
    let (items, skipped) = read_zip(zip)?;
    let mut rep = import_items(v, items, replace).await?;
    rep.skipped.splice(0..0, skipped);
    Ok(rep)
}

/// Every file and every empty folder of the vault (dotfiles included: the
/// vault's .obsidian config belongs to the vault), under `root/` in the archive.
pub async fn export_vault(v: &dyn Vault, root: &str) -> VResult<Vec<u8>> {
    let root = norm(root).ok().filter(|r| !r.is_empty() && !r.contains('/')).unwrap_or_else(|| "vault".into());
    let mut out = Vec::new();
    let mut stack = vec![String::new()];
    while let Some(dir) = stack.pop() {
        let entries = v.list(&dir).await?;
        if entries.is_empty() && !dir.is_empty() {
            out.push(OutEntry { path: format!("{root}/{dir}"), data: None, mtime_ms: 0 });
        }
        for Entry { name, meta } in entries {
            let rel = if dir.is_empty() { name } else { format!("{dir}/{name}") };
            if meta.is_dir {
                stack.push(rel);
            } else {
                let data = v.read(&rel).await?;
                out.push(OutEntry { path: format!("{root}/{rel}"), data: Some(data), mtime_ms: meta.mtime_ms });
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    write_zip(&out).map_err(|e| crate::VaultError::new(crate::ErrKind::Io, e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::{block_ready, MemVault};

    fn files(v: &MemVault) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        let mut stack = vec![String::new()];
        while let Some(d) = stack.pop() {
            for e in block_ready(v.list(&d)).unwrap() {
                let p = if d.is_empty() { e.name } else { format!("{d}/{}", e.name) };
                if e.meta.is_dir {
                    stack.push(p)
                } else {
                    let b = block_ready(v.read(&p)).unwrap();
                    out.push((p, b))
                }
            }
        }
        out.sort();
        out
    }

    #[test]
    fn reads_an_info_zip_archive_and_strips_the_vault_folder() {
        let (items, skipped) = read_zip(include_bytes!("testdata/infozip-vault.zip")).unwrap();
        assert!(skipped.is_empty());
        let png = items.iter().find(|i| i.path == "MyVault/Sub/img.png").unwrap();
        assert_eq!(png.data.as_deref(), Some(&b"\x89PNG\r\n\x1a\nrawbytes\x00\x01"[..]));
        let uni = items.iter().find(|i| i.path == "MyVault/Sub/Deep/\u{dc}n\u{ef}code.md").expect("utf-8 name");
        assert_eq!(uni.data.as_ref().unwrap().len(), 4800, "deflated member inflated");
        let v = MemVault::new();
        let rep = block_ready(import_zip(&v, include_bytes!("testdata/infozip-vault.zip"), false)).unwrap();
        assert_eq!(rep.written.len(), 4, "{rep:?}");
        assert!(rep.skipped.is_empty(), "{rep:?}");
        assert_eq!(block_ready(v.read_string("Hello.md")).unwrap(), "# Hello\n\nSee [[Sub/Deep/\u{dc}n\u{ef}code]].\n");
        assert_eq!(block_ready(v.read_string(".obsidian/appearance.json")).unwrap(), "{\"theme\":\"obsidian\"}");
        assert!(block_ready(v.stat("Sub/Empty")).unwrap().is_some_and(|m| m.is_dir), "empty folder kept");
    }

    #[test]
    fn reads_zip64_end_records_written_by_a_streaming_zip() {
        let (items, _) = read_zip(include_bytes!("testdata/infozip-stdin-zip64.zip")).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].data.as_deref(), Some("stream\n".repeat(100).as_bytes()));
    }

    #[test]
    fn export_import_round_trip_is_byte_identical() {
        let src = MemVault::new();
        let bin: Vec<u8> = (0..=255u8).cycle().take(5000).collect();
        for (p, d) in [
            ("Note.md", b"# n\n[[Sub/Other]]\n".to_vec()),
            ("Sub/Other.md", "x ".repeat(3000).into_bytes()),
            ("Sub/pic.png", bin.clone()),
            (".obsidian/app.json", b"{\"strictLineBreaks\":true}".to_vec()),
            ("canvas/Board.canvas", b"{\"nodes\":[],\"edges\":[]}".to_vec()),
            ("\u{e4}\u{f6}\u{fc} \u{1f600}.md", b"emoji name".to_vec()),
            ("empty.md", Vec::new()),
        ] {
            block_ready(src.write(p, &d)).unwrap();
        }
        block_ready(src.mkdir("Folder/Nothing")).unwrap();
        let zip = block_ready(export_vault(&src, "My Vault")).unwrap();
        if let Ok(p) = std::env::var("OS_ZIP_DUMP") {
            std::fs::write(p, &zip).unwrap(); // the box script checks it with `unzip -t`
        }
        let (items, _) = read_zip(&zip).unwrap();
        assert!(items.iter().all(|i| i.path.starts_with("My Vault/")));
        let dst = MemVault::new();
        block_ready(dst.write("Old.md", b"stays on merge")).unwrap();
        let rep = block_ready(import_zip(&dst, &zip, false)).unwrap();
        assert_eq!(rep.written.len(), 7);
        assert!(rep.skipped.is_empty());
        let mut want = files(&src);
        want.push(("Old.md".into(), b"stays on merge".to_vec()));
        want.sort();
        assert_eq!(files(&dst), want);
        assert!(block_ready(dst.stat("Folder/Nothing")).unwrap().is_some_and(|m| m.is_dir));
        // replace: the old note is gone, the rest identical
        let rep = block_ready(import_zip(&dst, &zip, true)).unwrap();
        assert_eq!(rep.written.len(), 7);
        assert_eq!(files(&dst), files(&src));
    }

    #[test]
    fn hostile_members_are_skipped_and_nothing_is_lost_on_a_bad_archive() {
        let e = |p: &str, d: &[u8]| OutEntry { path: p.into(), data: Some(d.to_vec()), mtime_ms: 0 };
        let zip = write_zip(&[
            e("../evil.md", b"x"),
            e("/etc/passwd", b"x"),
            e("C:/win.md", b"x"),
            e("a/../../b.md", b"x"),
            e("__MACOSX/._Note.md", b"x"),
            e("Sub/.DS_Store", b"x"),
            e("ok.md", b"fine"),
            e("ok.md", b"second"),
        ])
        .unwrap();
        let v = MemVault::new();
        let rep = block_ready(import_zip(&v, &zip, false)).unwrap();
        assert_eq!(rep.written, vec!["ok.md".to_string()]);
        let reasons: Vec<&str> = rep.skipped.iter().map(|s| s.1.as_str()).collect();
        assert_eq!(reasons.iter().filter(|r| **r == "unsafe path").count(), 4, "{rep:?}");
        assert!(reasons.contains(&"duplicate"));
        assert_eq!(block_ready(v.read_string("ok.md")).unwrap(), "fine");
        assert_eq!(files(&v).len(), 1, "no junk, nothing outside the vault");

        // a damaged archive (CRC flipped) is refused before replace deletes anything
        let mut bad = write_zip(&[e("n.md", b"hello hello hello")]).unwrap();
        let cd = bad.windows(4).rposition(|w| w == SIG_CENTRAL.to_le_bytes()).unwrap();
        bad[cd + 16] ^= 0xFF;
        let keep = MemVault::new();
        block_ready(keep.write("Keep.md", b"k")).unwrap();
        assert!(block_ready(import_zip(&keep, &bad, true)).unwrap_err().contains("CRC"));
        assert!(block_ready(import_zip(&keep, b"PK not a zip", true)).is_err());
        let empty = write_zip(&[]).unwrap();
        assert!(block_ready(import_zip(&keep, &empty, true)).unwrap_err().contains("nothing to import"));
        assert_eq!(files(&keep).len(), 1);
    }

    #[test]
    fn declared_sizes_bound_memory() {
        // a member that claims 1 byte but inflates to more is refused (bomb)
        let big = vec![b'a'; 100_000];
        let mut zip = write_zip(&[OutEntry { path: "b.md".into(), data: Some(big), mtime_ms: 0 }]).unwrap();
        for sig in [SIG_LOCAL, SIG_CENTRAL] {
            let at = zip.windows(4).position(|w| w == sig.to_le_bytes()).unwrap();
            let off = if sig == SIG_LOCAL { 22 } else { 24 };
            zip[at + off..at + off + 4].copy_from_slice(&1u32.to_le_bytes());
        }
        assert!(read_zip(&zip).is_err());
    }

    #[test]
    fn folder_pick_paths_strip_the_folder_but_not_vault_content() {
        let (p, _) = plan(vec![Item::file("Vault/a.md", vec![1]), Item::file("Vault/.obsidian/x.json", vec![2]), Item::dir("Vault")]);
        assert_eq!(p.iter().map(|i| i.path.as_str()).collect::<Vec<_>>(), ["a.md", ".obsidian/x.json"]);
        let (p, _) = plan(vec![Item::file(".obsidian/a.json", vec![1]), Item::file(".obsidian/b.json", vec![2])]);
        assert_eq!(p[0].path, ".obsidian/a.json");
        let (p, _) = plan(vec![Item::file("Top.md", vec![1]), Item::file("Sub/b.md", vec![2])]);
        assert_eq!(p[1].path, "Sub/b.md");
        let (p, _) = plan(vec![Item::file("Win\\Sub\\n.md", vec![1]), Item::file("Win\\m.md", vec![1])]);
        assert_eq!(p.iter().map(|i| i.path.as_str()).collect::<Vec<_>>(), ["Sub/n.md", "m.md"]);
    }

    #[test]
    fn crc32_check_value() {
        // the CRC-32/ISO-HDLC check value, and the fixture's members (unzip -v)
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"{\"theme\":\"obsidian\"}"), 0xd0e0_ec06);
    }

    #[test]
    fn dos_time_is_utc_and_clamped() {
        // 2026-11-01 12:34:56 UTC = the fixture's stamp
        let ms = 1_793_536_496_000u64;
        let (t, d) = dos_time(ms);
        assert_eq!((d >> 9, (d >> 5) & 15, d & 31), (46, 11, 1));
        assert_eq!((t >> 11, (t >> 5) & 63, (t & 31) * 2), (12, 34, 56));
        assert_eq!(dos_time(0).1, (1 << 5) | 1);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
    }
}
