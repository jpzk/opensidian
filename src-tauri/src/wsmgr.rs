// SPDX-License-Identifier: GPL-3.0-or-later
/* #94 WORKSPACE MANAGER, desktop file access — named layouts, Obsidian 1.13.7 core plugin "Workspaces" parity.
   The model (file shape, name rule, the save/delete/rename/activate ops, WSS_CORRUPT / WSS_TOO_BIG, stock
   round-trip) is platform-neutral and lives in crates/core/src/wsmgr.rs (goal wasm-wsm), shared with the web
   build. THIS file keeps what is desktop file-system specific.

   workspace.json (the LAST-SESSION layout, main.rs WS_REL) is NOT touched here: a load makes the
   saved layout the live one, and the ordinary R28 writer then records it there exactly as it
   records any other layout change.

   SAFETY, the same guarantees as workspace.json:
     - every write is vaultfs::write_atomic_durable (vault-dir-fd relative, `.obsidian` walked
       O_NOFOLLOW, RANDOM O_EXCL dot-temp, fsync, renameat, parent fsync) — a kill -9 at any
       instant leaves the old file or the new one, never half of one, and never a write outside
       the vault through a symlinked `.obsidian`;
     - the caller names the vault it serialized FROM and a disagreeing vault is refused (the
       vaultbleed rule of write_workspace): saved workspaces cannot leak between vaults;
     - a file that EXISTS but is not a workspaces document (corrupt, half-synced, hand-edited)
       is never overwritten: a read shows it as empty, a mutation refuses with WSS_CORRUPT (core);
     - the read refuses a symlinked `.obsidian` or file (never reads outside the vault) and
       caps the size.
   Read-modify-write is serialized by one process-wide lock: two mutations from one window can
   not interleave and lose one another. */
pub use opensidian_core::wsmgr::*;
#[cfg(test)]
use serde_json::Value;
#[cfg(test)]
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Mutex;

static LOCK: Mutex<()> = Mutex::new(());

/// read <root>/.obsidian/workspaces.json without following a symlink anywhere below the vault root
/// (#250: by the vaultfs fd walk; the type and size checks are on the opened fd)
pub fn read_in(root: &Path) -> OnDisk {
    let s = match crate::vaultfs::read_string(root, Path::new(WSS_REL), WSS_MAX_BYTES) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return OnDisk::Absent,
        // a symlinked / non-dir .obsidian, a symlinked / non-regular / oversized leaf: not ours
        Err(_) => return OnDisk::Corrupt,
    };
    parse(&s)
}

/// read, apply `op`, write durably — under the process lock. A Corrupt file is refused, never replaced.
pub fn mutate_in(root: &Path, op: impl FnOnce(serde_json::Value) -> Result<serde_json::Value, String>) -> Result<serde_json::Value, String> {
    let _g = LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let out = op(base(read_in(root))?)?;
    let bytes = encode(&out)?;
    crate::vaultfs::write_atomic_durable(root, Path::new(WSS_REL), &bytes).map_err(|e| e.to_string())?;
    Ok(list(&OnDisk::Doc(out)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    fn tmp(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("os-wsmgr-{tag}-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(p.join(".obsidian")).unwrap();
        p
    }
    fn lay(f: &str) -> Value {
        json!({"main": {"id": "m", "type": "split", "children": [{"id": "t", "type": "tabs", "children": [
            {"id": "l1", "type": "leaf", "state": {"type": "markdown", "state": {"file": f, "mode": "source", "source": false}}}]}],
            "direction": "vertical"}, "left": {"id": "L", "type": "split", "children": []}, "active": "l1",
            "lastOpenFiles": [f]})
    }
    fn names(r: &Value) -> Vec<String> {
        r["names"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn save_load_rename_delete_roundtrip() {
        let root = tmp("rt");
        let r = mutate_in(&root, |d| op_save(d, "A", &lay("a.md"))).unwrap();
        assert_eq!(names(&r), ["A"]);
        assert_eq!(r["active"], "A");
        mutate_in(&root, |d| op_save(d, "B", &lay("b.md"))).unwrap();
        let OnDisk::Doc(_) = read_in(&root) else { panic!("written file must parse") };
        let a = get(&read_in(&root), "A").unwrap();
        assert_eq!(a["main"]["children"][0]["children"][0]["state"]["state"]["file"], "a.md");
        assert!(a.get("lastOpenFiles").is_none(), "a saved layout carries no lastOpenFiles (stock getLayout)");
        // overwrite keeps position, replaces the layout
        let r = mutate_in(&root, |d| op_save(d, "A", &lay("c.md"))).unwrap();
        assert_eq!(names(&r), ["A", "B"]);
        assert_eq!(get(&read_in(&root), "A").unwrap()["active"], "l1");
        assert_eq!(get(&read_in(&root), "A").unwrap()["main"]["children"][0]["children"][0]["state"]["state"]["file"], "c.md");
        // rename keeps position and follows active
        let r = mutate_in(&root, |d| op_rename(d, "A", "Z")).unwrap();
        assert_eq!(names(&r), ["Z", "B"]);
        assert_eq!(r["active"], "Z");
        assert!(mutate_in(&root, |d| op_rename(d, "Z", "B")).is_err(), "rename onto an existing name is refused");
        let r = mutate_in(&root, |d| op_delete(d, "Z")).unwrap();
        assert_eq!(names(&r), ["B"]);
        assert_eq!(r["active"], "", "deleting the active workspace clears active");
        let r = mutate_in(&root, |d| op_activate(d, "B")).unwrap();
        assert_eq!(r["active"], "B");
        let left: Vec<_> = fs::read_dir(root.join(".obsidian")).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["workspaces.json"], "no temp left beside the file");
    }

    #[test]
    fn stock_file_loads_and_foreign_keys_survive() {
        let root = tmp("stock");
        let stock = r#"{"workspaces":{"Writing":{"main":{"id":"a","type":"split","children":[],"direction":"vertical"},"left":{"id":"b","type":"split","children":[]},"left-ribbon":{"hiddenItems":{"canvas:Create new canvas":false}},"active":"x","mtime":"2025-01-01T00:00:00+01:00","plug":1}},"active":"Writing","zz":true}"#;
        fs::write(root.join(WSS_REL), stock).unwrap();
        let r = list(&read_in(&root));
        assert_eq!(names(&r), ["Writing"]);
        assert_eq!(r["active"], "Writing");
        mutate_in(&root, |d| op_save(d, "Writing", &lay("a.md"))).unwrap();
        let OnDisk::Doc(v) = read_in(&root) else { panic!() };
        assert_eq!(v["zz"], true, "unknown top-level key kept");
        assert_eq!(v["workspaces"]["Writing"]["plug"], 1, "an entry's foreign key survives an overwrite");
    }

    #[test]
    fn corrupt_is_never_overwritten() {
        let root = tmp("bad");
        fs::write(root.join(WSS_REL), "{not json").unwrap();
        assert!(matches!(read_in(&root), OnDisk::Corrupt));
        assert_eq!(list(&read_in(&root))["names"], json!([]));
        assert_eq!(mutate_in(&root, |d| op_save(d, "A", &lay("a.md"))).unwrap_err(), WSS_CORRUPT);
        assert_eq!(fs::read_to_string(root.join(WSS_REL)).unwrap(), "{not json");
        fs::write(root.join(WSS_REL), "[1,2]").unwrap();
        assert!(mutate_in(&root, |d| op_delete(d, "A")).is_err());
        assert_eq!(fs::read_to_string(root.join(WSS_REL)).unwrap(), "[1,2]");
    }

    #[test]
    fn save_never_writes_a_file_over_the_cap() {
        // codeant #110: a save that grew the file past WSS_MAX_BYTES made every later read Corrupt
        let root = tmp("cap");
        let mk = |pad: &str| json!({"workspaces": {"big": {"main": {"id": "m", "type": "split", "children": []}, "pad": pad}}, "active": "big"});
        let l0 = serde_json::to_vec_pretty(&mk("")).unwrap().len() as u64;
        let near = mk(&"x".repeat((WSS_MAX_BYTES - l0 - 50) as usize));
        let before = serde_json::to_vec_pretty(&near).unwrap();
        assert!(before.len() as u64 <= WSS_MAX_BYTES);
        fs::write(root.join(WSS_REL), &before).unwrap();
        assert!(matches!(read_in(&root), OnDisk::Doc(_)));
        assert_eq!(mutate_in(&root, |d| op_save(d, "A", &lay("a.md"))).unwrap_err(), WSS_TOO_BIG);
        assert_eq!(fs::read(root.join(WSS_REL)).unwrap(), before, "refused save leaves the file byte-identical");
        assert!(matches!(read_in(&root), OnDisk::Doc(_)), "still readable, not Corrupt");
        let r = mutate_in(&root, |d| op_delete(d, "big")).unwrap(); // shrinking ops keep working
        assert_eq!(names(&r), Vec::<String>::new());
        assert_eq!(names(&mutate_in(&root, |d| op_save(d, "A", &lay("a.md"))).unwrap()), ["A"]);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_obsidian_is_refused() {
        let root = tmp("sym");
        let out = tmp("symout");
        fs::remove_dir_all(root.join(".obsidian")).unwrap();
        std::os::unix::fs::symlink(out.join(".obsidian"), root.join(".obsidian")).unwrap();
        assert!(mutate_in(&root, |d| op_save(d, "A", &lay("a.md"))).is_err());
        assert!(!out.join(WSS_REL).exists(), "nothing written through the symlink");
    }

    #[test]
    #[cfg(unix)] // symlinks, FIFOs or mode bits
    fn read250_leaf_symlink_devzero_fifo_and_oversize_are_not_read() {
        let root = tmp("r250");
        let out = tmp("r250out");
        let doc = r#"{"workspaces":{"secret":{}},"active":"secret"}"#;
        fs::write(out.join("w.json"), doc).unwrap();
        let p = root.join(WSS_REL);
        let fifo = |p: &Path| {
            let c = std::ffi::CString::new(p.to_str().unwrap()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        };
        for case in ["outside", "devzero", "fifo", "over"] {
            let _ = fs::remove_file(&p);
            match case {
                "outside" => std::os::unix::fs::symlink(out.join("w.json"), &p).unwrap(),
                "devzero" => std::os::unix::fs::symlink("/dev/zero", &p).unwrap(),
                "fifo" => fifo(&p),
                _ => {
                    // a VALID document one byte over the cap (trailing JSON whitespace)
                    let mut b = doc.as_bytes().to_vec();
                    b.resize(WSS_MAX_BYTES as usize + 1, b' ');
                    fs::write(&p, b).unwrap()
                }
            }
            let r = root.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || tx.send(matches!(read_in(&r), OnDisk::Corrupt)).unwrap());
            let corrupt = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap_or_else(|_| panic!("{case}: read_in hung"));
            assert!(corrupt, "{case}: must not be read as a document");
        }
        // a regular file is still read
        let _ = fs::remove_file(&p);
        fs::write(&p, doc).unwrap();
        assert!(matches!(read_in(&root), OnDisk::Doc(_)));
    }

    #[test]
    fn names_and_layout_validated() {
        assert!(clean_name("  ").is_err());
        assert!(clean_name("a\nb").is_err());
        assert!(clean_name(&"x".repeat(WSS_NAME_MAX + 1)).is_err());
        assert_eq!(clean_name("  Writing ").unwrap(), "Writing");
        let d = json!({"workspaces": {}});
        assert!(op_save(d.clone(), "A", &json!([1])).is_err());
        assert!(op_save(d, "A", &json!({"left": {}})).is_err());
    }
}
