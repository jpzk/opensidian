// SPDX-License-Identifier: GPL-3.0-or-later
/* secrets_win — app.secretStorage on Windows, in the Credential Manager.

   The contract is secrets.rs's (read it first): the OS keyring is the ONLY
   store, never a file of ours, and there is no fallback. On Windows the user's
   keyring is the Credential Manager ("Windows Credentials" in the control
   panel): each entry is encrypted with the user's logon key by the system
   (DPAPI) and is readable only inside that user's session.

   One generic credential per (vault, id):
     TargetName  opensidian:v1:<sha256 hex of the lowercased canonical vault path>:<id>
     UserName    opensidian
     Comment     `Opensidian secret "<id>"` — never the path (CRED_MAX_STRING_LENGTH
                 is 256, which a deep vault path overflows, and the path is not
                 the Credential Manager's business)
     Blob        the value, UTF-8
     Persist     LOCAL_MACHINE — kept on this computer, never roamed to another
                 by a domain profile
   Target names are case-insensitive keys to the system and CredEnumerateW
   matches its filter without case. The hex key is case-free and wildcard-free,
   so the filter `opensidian:v1:<hex>:*` cannot over-match, and load() still
   re-checks the exact prefix of every entry it gets back, so an over-match
   could never become a read of another vault's secrets. An id is [a-z0-9-]
   (secrets::valid_id): it holds no ':'.

   Entries written before v1 (`opensidian:<raw vault path>:<id>`, audit 08-F1)
   are moved to the v1 name the first time the vault's store is touched: copied
   (unless a v1 entry with that id already exists), then the old one deleted.
   Only targets that start with the old prefix EXACTLY (case-sensitive) move.

   ONE LIMIT, stated to the caller rather than worked around: a generic
   credential's blob is at most CRED_MAX_CREDENTIAL_BLOB_SIZE (2560) bytes,
   where the Secret Service takes our full MAX_VALUE. A longer value is refused
   with an error that says so. It is not split over several entries: a secret
   that is half written is worse than one that is refused. */

use crate::secrets::{Op, APP};
use std::collections::BTreeMap;
use windows_sys::Win32::Foundation::{GetLastError, ERROR_NOT_FOUND};
use windows_sys::Win32::Security::Credentials::*;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn failed(what: &str) -> String {
    format!("secret storage: {what}: {}", std::io::Error::last_os_error())
}

/// the v1 key of a vault: sha256 hex of its lowercased canonical path
fn vault_key(vault: &str) -> String {
    crate::plugin_pins::sha256_hex(vault.to_lowercase().as_bytes())
}

fn prefix(vault: &str) -> String {
    format!("{APP}:v1:{}:", vault_key(vault))
}

/// the pre-v1 prefix, kept only to migrate old entries
fn legacy_prefix(vault: &str) -> String {
    format!("{APP}:{vault}:")
}

/// the Comment of an entry: the id only, always under CRED_MAX_STRING_LENGTH (an id is <= 64)
fn comment_for(key: &str) -> String {
    format!("Opensidian secret \"{key}\"")
}

/// a NUL-terminated UTF-16 string the system handed us
/// SAFETY: `p` is null or points at a NUL-terminated buffer that outlives the call
unsafe fn from_wide(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut n = 0;
    while *p.add(n) != 0 {
        n += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
}

/// the id of `target` if it is EXACTLY `pre` (case-sensitive) followed by a valid id
fn id_after<'a>(target: &'a str, pre: &str) -> Option<&'a str> {
    target.strip_prefix(pre).filter(|id| crate::secrets::valid_id(id))
}

fn write(target: &str, key: &str, value: &[u8]) -> Result<(), String> {
    let max = CRED_MAX_CREDENTIAL_BLOB_SIZE as usize;
    if value.len() > max {
        return Err(format!("secret storage: value too large for the Windows Credential Manager ({} bytes, max {max})", value.len()));
    }
    let (mut target, mut user, mut comment) = (wide(target), wide(APP), wide(&comment_for(key)));
    let mut blob = value.to_vec();
    let c = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: target.as_mut_ptr(),
        Comment: comment.as_mut_ptr(),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        UserName: user.as_mut_ptr(),
        ..Default::default()
    };
    // SAFETY: every pointer in `c` names a live, NUL-terminated (or sized) buffer
    let ok = unsafe { CredWriteW(&c, 0) };
    blob.fill(0); // our copy of the value does not linger in freed memory
    if ok == 0 { Err(failed("write")) } else { Ok(()) }
}

fn remove(target: &str) -> Result<(), String> {
    let target = wide(target);
    // SAFETY: NUL-terminated target name
    if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } == 0 && unsafe { GetLastError() } != ERROR_NOT_FOUND {
        return Err(failed("delete"));
    }
    Ok(()) // deleting what is not there is not an error (as on the Secret Service)
}

fn set(vault: &str, key: &str, value: &str) -> Result<(), String> {
    write(&format!("{}{key}", prefix(vault)), key, value.as_bytes())
}

fn delete(vault: &str, key: &str) -> Result<(), String> {
    remove(&format!("{}{key}", prefix(vault)))
}

/// {id: value-bytes or None} of the entries whose target is exactly `pre` + a valid id
fn enumerate(pre: &str, values: bool) -> Result<BTreeMap<String, Option<Vec<u8>>>, String> {
    let filter = wide(&format!("{pre}*"));
    let (mut n, mut list): (u32, *mut *mut CREDENTIALW) = (0, std::ptr::null_mut());
    // SAFETY: out-parameters of the documented shapes; the array is freed below
    if unsafe { CredEnumerateW(filter.as_ptr(), 0, &mut n, &mut list) } == 0 {
        return if unsafe { GetLastError() } == ERROR_NOT_FOUND { Ok(BTreeMap::new()) } else { Err(failed("list")) };
    }
    let mut out = BTreeMap::new();
    for i in 0..n as usize {
        // SAFETY: `list` holds `n` valid pointers until CredFree
        let c = unsafe { &**list.add(i) };
        let target = unsafe { from_wide(c.TargetName) };
        // the system matched the filter without case: keep only an exact prefix
        let Some(id) = id_after(&target, pre) else { continue };
        let value = values.then(|| {
            // SAFETY: the blob is CredentialBlobSize bytes long
            if c.CredentialBlob.is_null() { Vec::new() } else { unsafe { std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize) }.to_vec() }
        });
        out.insert(id.to_string(), value);
    }
    // SAFETY: the buffer CredEnumerateW allocated, freed once
    unsafe { CredFree(list as *const core::ffi::c_void) };
    Ok(out)
}

/// move this vault's pre-v1 entries to their v1 names (audit 08-F1)
fn migrate(vault: &str) -> Result<(), String> {
    let old = enumerate(&legacy_prefix(vault), true)?;
    if old.is_empty() {
        return Ok(());
    }
    let have = enumerate(&prefix(vault), false)?;
    for (id, value) in old {
        let mut value = value.unwrap_or_default();
        let r = if have.contains_key(&id) { Ok(()) } else { write(&format!("{}{id}", prefix(vault)), &id, &value) };
        value.fill(0);
        r?; // the old entry stays until its copy is written
        remove(&format!("{}{id}", legacy_prefix(vault)))?;
    }
    Ok(())
}

/// {id: value} of this vault's entries; `values` false = ids only, no blob is copied
fn load(vault: &str, values: bool) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    for (id, v) in enumerate(&prefix(vault), values)? {
        let v = match v {
            Some(b) => String::from_utf8(b).map_err(|_| "secret storage: a stored value is not UTF-8".to_string())?,
            None => String::new(),
        };
        out.insert(id, v);
    }
    Ok(out)
}

/// one op against the Credential Manager. `_addr` is the Secret Service's bus
/// address on Linux and means nothing here.
pub fn run(_addr: Option<&str>, vault: &str, op: Op) -> Result<serde_json::Value, String> {
    migrate(vault)?;
    match op {
        Op::Load => Ok(serde_json::json!({ "secrets": load(vault, true)? })),
        Op::Ids => Ok(serde_json::json!({ "ids": load(vault, false)?.into_keys().collect::<Vec<_>>() })),
        Op::Set(k, v) => set(vault, k, v).map(|_| serde_json::Value::Null),
        Op::Delete(k) => delete(vault, k).map(|_| serde_json::Value::Null),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real store, under a vault name nothing else uses, cleaned up at the
    /// end. A session with no credential store (some service accounts) skips
    /// loudly rather than pass silently.
    #[test]
    fn secrets_win_round_trips_per_vault_and_leaves_nothing_behind() {
        // the vault key as the app makes it on Windows: canonical, so with the \\?\ prefix
        // (its '?' goes into the CredEnumerateW filter, which must still match it literally)
        let v = format!(r"\\?\C:\opensidian-test\vault-{}-{:x}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
        let other = format!("{v}-other");
        if let Err(e) = run(None, &v, Op::Set("probe", "x")) {
            eprintln!("secrets_win test SKIPPED: this session has no usable Credential Manager ({e})");
            return;
        }
        let r = (|| -> Result<(), String> {
            run(None, &v, Op::Set("openai-key", "sk-é-ü 🔑"))?;
            run(None, &v, Op::Set("empty", ""))?;
            run(None, &other, Op::Set("openai-key", "theirs"))?;
            assert_eq!(run(None, &v, Op::Ids)?, serde_json::json!({"ids": ["empty", "openai-key", "probe"]}));
            assert_eq!(run(None, &v, Op::Load)?, serde_json::json!({"secrets": {"empty": "", "openai-key": "sk-é-ü 🔑", "probe": "x"}}));
            assert_eq!(run(None, &other, Op::Load)?, serde_json::json!({"secrets": {"openai-key": "theirs"}}), "another vault sees only its own");
            run(None, &v, Op::Set("openai-key", "replaced"))?;
            assert_eq!(run(None, &v, Op::Load)?["secrets"]["openai-key"], "replaced");
            let big = "x".repeat(CRED_MAX_CREDENTIAL_BLOB_SIZE as usize + 1);
            let e = run(None, &v, Op::Set("big", &big)).unwrap_err();
            assert!(e.contains("too large for the Windows Credential Manager"), "{e}");
            assert!(run(None, &v, Op::Load)?["secrets"].get("big").is_none(), "a refused value is not half stored");
            run(None, &v, Op::Delete("openai-key"))?;
            run(None, &v, Op::Delete("openai-key"))?; // twice: not an error
            assert_eq!(run(None, &v, Op::Ids)?, serde_json::json!({"ids": ["empty", "probe"]}));
            Ok(())
        })();
        for (vault, id) in [(&v, "probe"), (&v, "empty"), (&v, "openai-key"), (&v, "big"), (&other, "openai-key")] {
            let _ = run(None, vault, Op::Delete(id));
        }
        r.unwrap();
        assert_eq!(run(None, &v, Op::Ids).unwrap(), serde_json::json!({"ids": []}), "nothing left in the user's store");
        assert_eq!(run(None, &other, Op::Ids).unwrap(), serde_json::json!({"ids": []}));
    }

    /// audit 08-F1: the target is a case-free, wildcard-free hash and the prefix is re-checked exactly
    #[test]
    fn secrets_win_target_is_hashed_and_prefix_checked_exactly() {
        let v = r"\\?\C:\Users\me\Notes\Work";
        let pre = prefix(v);
        assert!(pre.starts_with("opensidian:v1:") && pre.ends_with(':'), "{pre}");
        let hex = &pre["opensidian:v1:".len()..pre.len() - 1];
        assert_eq!(hex.len(), 64);
        assert!(hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)), "{hex}");
        assert!(!pre.contains(v) && !pre.contains('?') && !pre.contains('*') && !pre.contains('\\'));
        assert_eq!(prefix(&v.to_uppercase()), pre, "the lowercased canonical path is the key");
        assert_ne!(prefix(r"\\?\C:\Users\me\Notes\Other"), pre);
        assert_eq!(id_after(&format!("{pre}openai-key"), &pre), Some("openai-key"));
        assert_eq!(id_after(&format!("{}openai-key", pre.to_uppercase()), &pre), None, "a case-only match is not ours");
        assert_eq!(id_after(&format!("{pre}sub:openai-key"), &pre), None);
        assert_eq!(id_after(&format!("{pre}Bad"), &pre), None);
        assert_eq!(id_after("opensidian:v1:other:openai-key", &pre), None);
        let lp = legacy_prefix(r"\\?\C:\n\Work");
        assert_eq!(id_after(r"opensidian:\\?\C:\n\work:k", &lp), None, "legacy: another vault differing in case does not migrate");
        assert_eq!(id_after(r"opensidian:\\?\C:\n\Work:k", &lp), Some("k"));
    }

    /// audit 08-F2: the Comment never carries the path, so a deep vault still writes
    #[test]
    fn secrets_win_comment_has_no_path_and_long_vaults_write() {
        let id = "a".repeat(64);
        assert!(comment_for(&id).encode_utf16().count() < 256 /* CRED_MAX_STRING_LENGTH */);
        let v = format!(r"\\?\C:\opensidian-test\{}\vault-{}", "deep-folder\\".repeat(30), std::process::id());
        assert!(v.len() > 300);
        if let Err(e) = run(None, &v, Op::Set("probe", "x")) {
            if e.contains("parameter") {
                panic!("a long vault path must not overflow the Comment: {e}");
            }
            eprintln!("secrets_win test SKIPPED: this session has no usable Credential Manager ({e})");
            return;
        }
        let r = run(None, &v, Op::Load);
        let _ = run(None, &v, Op::Delete("probe"));
        assert_eq!(r.unwrap(), serde_json::json!({"secrets": {"probe": "x"}}));
    }

    /// audit 08-F1: entries under the old raw-path name move to v1 on first use; a case variant does not
    #[test]
    fn secrets_win_migrates_legacy_entries_once() {
        let v = format!(r"\\?\C:\opensidian-test\Mig-{}-{:x}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
        let variant = v.replace("Mig-", "mig-");
        if let Err(e) = write(&format!("{}old-key", legacy_prefix(&v)), "old-key", b"legacy") {
            eprintln!("secrets_win test SKIPPED: this session has no usable Credential Manager ({e})");
            return;
        }
        let r = (|| -> Result<(), String> {
            write(&format!("{}clash", legacy_prefix(&v)), "clash", b"old")?;
            write(&format!("{}clash", prefix(&v)), "clash", b"new")?;
            write(&format!("{}theirs", legacy_prefix(&variant)), "theirs", b"t")?;
            assert_eq!(run(None, &v, Op::Load)?, serde_json::json!({"secrets": {"clash": "new", "old-key": "legacy"}}), "migrated; v1 wins a clash; the case variant is not pulled in");
            assert!(enumerate(&legacy_prefix(&v), false)?.is_empty(), "old entries are gone");
            assert_eq!(enumerate(&legacy_prefix(&variant), false)?.len(), 1, "the case variant's own old entry is untouched");
            Ok(())
        })();
        let _ = remove(&format!("{}theirs", legacy_prefix(&variant)));
        for t in [format!("{}old-key", legacy_prefix(&v)), format!("{}clash", legacy_prefix(&v)), format!("{}old-key", prefix(&v)), format!("{}clash", prefix(&v))] {
            let _ = remove(&t);
        }
        r.unwrap();
    }
}
