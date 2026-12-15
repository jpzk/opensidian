// SPDX-License-Identifier: GPL-3.0-or-later
/* rename migration. THE ONE TABLE, old -> new (all rows: same rule below):

   goal opensidian (operator 2026-09-30: "change all names from rustidian to
   opensidian"; the product was called rustidian up to v0.15):
     ~/.rustidian.json                    -> ~/.opensidian.json
     <vault>/.rustidian-bookmarks         -> <vault>/.opensidian-bookmarks
     ~/.local/share/dev.koto.rustidian    -> ~/.local/share/<APP_ID>

   goal app-id (operator 2026-12-10: the app id is com.madewithtea.opensidian,
   NOT dev.koto.opensidian, user data carried over; v0.9.8 and older used
   OLD_ID). Per OS, every dir that holds user data under the old id
   (rows_xdg / rows_macos / rows_windows; APP_ID = appid.rs):
     Linux+mac ~/.local/share/dev.koto.opensidian -> ~/.local/share/<APP_ID>
               (our own data dir: file history, lock fallback, and on Linux
               tauri's webview data_directory = WebKitGTK localStorage +
               IndexedDB + cookies — tauri resolves it as LocalData/<identifier>)
     Linux     ~/.config/dev.koto.opensidian      -> ~/.config/<APP_ID>
               (tauri app_config_dir; empty today, carried so nothing a
               plugin/webview put there is lost)
     macOS     ~/Library/Application Support/dev.koto.opensidian -> .../<APP_ID>
               (tauri app_data/app_local_data_dir)
               ~/Library/WebKit/dev.koto.opensidian -> ~/Library/WebKit/<APP_ID>
               (WKWebView's default website data store is keyed by the bundle
               id: localStorage/IndexedDB live here)
     Windows   <LocalAppData>\dev.koto.opensidian -> <LocalAppData>\<APP_ID>
               (tauri data_directory -> WebView2 EBWebView user data folder =
               localStorage/IndexedDB; vault locks)
   The OLD_ID rows come BEFORE the rustidian row for the same target: the most
   recent install's data wins, the rustidian row then sees NewWins. Caches
   (~/.cache/<id>, ~/Library/Caches/<id>) are NOT carried: regenerable.
   Flatpak: the sandbox of the new app id cannot see ~/.var/app/dev.koto.opensidian
   — see docs/app-id-migration.md for what a bundle user does.

   ONE RULE for every row (`carry`): the NEW path wins whenever it exists; if
   it is absent and the OLD one exists, the old one is COPIED to the new path
   (bytes for a file, recursively for a directory) and the new one is used
   from then on. The old path is never written, moved or deleted — a user who
   downgrades still finds the old version's files exactly as it left them.

   Env vars are a CLEAN rename (RUSTIDIAN_* is not read at all; every switch is
   OPENSIDIAN_* now) — they are a developer/test surface, not user data.

   Runs BEFORE the config is first read and before Landlock closes (main()),
   so neither the old file's location nor the write roots constrain it. The
   bookmark row runs per vault, lazily, from read_bm_tree (the vault is a
   write root, so it works under Landlock too). */

/* LEGACY BUILT-IN THEMES (goal themes4, operator 2026-10-03). v0.1 seeded three
   in-house themes into every vault it opened; v0.2 ships four upstream themes
   instead (builtins.rs). THE DECISION, and why nothing in this file runs for it:

   - The old "palette" key in ~/.opensidian.json was already dead before this
     goal (main.rs, "THE PALETTE AXIS IS GONE"): unread, round-tripped, never
     applied. Nothing to migrate.
   - A vault's CHOICE lives in Obsidian's own `.obsidian/appearance.json`
     (`cssTheme`). It is NOT rewritten: that file is shared with Obsidian
     and we round-trip it byte-wise (themefs.rs), so an upgrade must not edit
     it behind the user's back.
   - The vault still has the old theme dir (every vault v0.1 opened does,
     because seeding wrote it and seeding never deletes): it stays an ordinary
     third-party theme — listed, chosen, painted, exactly as before.
   - The dir is gone: the name is unlisted, and the existing rule "an unlisted
     cssTheme paints the default theme" (main.rs vault_css_watch; ui/main.js) applies —
     i.e. it paints the default theme (AnuPpuccin) without writing anything, and reappears the
     moment the user drops the folder back in.
   So the mapping "old value -> Default unless the dir exists" is the scan's
   own predicate; the tests below pin each leg through the production paths
   (seed_builtin_themes, themes_scan, css_theme) so a later change to seeding
   or listing that broke an upgraded vault is a red unit test. */
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const OLD_CFG: &str = ".rustidian.json";
pub const NEW_CFG: &str = ".opensidian.json";
pub const OLD_BM: &str = ".rustidian-bookmarks";
pub const NEW_BM: &str = ".opensidian-bookmarks";
/// the rustidian (<= v0.15) data dir, relative to $HOME
pub const OLD_DATA: &str = ".local/share/dev.koto.rustidian";
/// our data dir, relative to $HOME: ".local/share/" + appid::APP_ID (pinned by a test)
pub const NEW_DATA: &str = ".local/share/com.madewithtea.opensidian";
/// the app id up to v0.9.8 (goal app-id, operator 2026-12-10) — read-only source of the carry rows
pub const OLD_ID: &str = "dev.koto.opensidian";
/// the rustidian app id (<= v0.15)
pub const LEGACY_ID: &str = "dev.koto.rustidian";

/// what `carry` did — the unit tests and the console line read this.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Carry {
    /// the new path already existed: used as-is, the old one not even read
    NewWins,
    /// new absent, old present: old copied to new
    Copied,
    /// neither exists: nothing to do (fresh install)
    Neither,
}

/// THE resolution rule, for a file or a directory.
pub fn carry(old: &Path, new: &Path) -> io::Result<Carry> {
    if new.exists() {
        return Ok(Carry::NewWins);
    }
    if old.is_dir() {
        // copy into a sibling scratch dir, then rename: a crash mid-copy must
        // not leave a half-populated NEW dir that would "win" next start
        let part = new.with_extension(format!("part-{}", std::process::id()));
        let _ = fs::remove_dir_all(&part);
        if let Err(e) = copy_dir(old, &part) {
            let _ = fs::remove_dir_all(&part);
            return Err(e);
        }
        if let Err(e) = fs::rename(&part, new) {
            let _ = fs::remove_dir_all(&part);
            return Err(e);
        }
        return Ok(Carry::Copied);
    }
    if old.is_file() {
        if let Some(d) = new.parent() {
            fs::create_dir_all(d)?;
        }
        let part = new.with_extension(format!("part-{}", std::process::id()));
        if let Err(e) = fs::copy(old, &part) {
            let _ = fs::remove_file(&part);
            return Err(e);
        }
        if let Err(e) = fs::rename(&part, new) {
            let _ = fs::remove_file(&part);
            return Err(e);
        }
        return Ok(Carry::Copied);
    }
    Ok(Carry::Neither)
}

fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for e in fs::read_dir(from)? {
        let e = e?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        let ft = e.file_type()?;
        // Symlink before is_dir: on Windows a directory reparse point reports both.
        if ft.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(fs::read_link(&src)?, &dst)?;
            #[cfg(windows)]
            {
                // Fail-closed: pick file vs dir by the target (or the link's own
                // FILE_ATTRIBUTE_DIRECTORY when the target is missing), then
                // propagate. Swallowing the error used to commit a partial tree
                // as Copied; next start NewWins and the entry is gone for good.
                let t = fs::read_link(&src)?;
                let as_dir = fs::metadata(&t)
                    .map(|m| m.is_dir())
                    .unwrap_or_else(|_| fs::symlink_metadata(&src).map(|m| m.file_type().is_dir()).unwrap_or(false));
                if as_dir {
                    std::os::windows::fs::symlink_dir(&t, &dst)?;
                } else {
                    std::os::windows::fs::symlink_file(&t, &dst)?;
                }
            }
        } else if ft.is_dir() {
            copy_dir(&src, &dst)?;
        } else {
            fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

fn report(what: &str, old: &Path, new: &Path, r: io::Result<Carry>) {
    match r {
        Ok(Carry::Copied) => eprintln!("migrate: {what} {} -> {}", old.display(), new.display()),
        Ok(_) => {}
        Err(e) => eprintln!("migrate: {what} {} -> {} FAILED ({e}); starting without it", old.display(), new.display()),
    }
}

/// one row of THE TABLE for a per-user dir: (what, old, new)
pub type Row = (&'static str, PathBuf, PathBuf);

/// rows Linux + macOS share: our own data dir under $HOME (file history, lock
/// fallback; on Linux also tauri's webview data_directory). OLD_ID first.
#[allow(dead_code)] // the per-OS builders are compiled everywhere for the tests
fn rows_home(home: &Path) -> Vec<Row> {
    let s = home.join(".local/share");
    vec![
        ("data", s.join(OLD_ID), home.join(NEW_DATA)),
        ("data", home.join(OLD_DATA), home.join(NEW_DATA)),
    ]
}

/// Linux / BSD (XDG). Pure path builder: compiled on every OS so the unit
/// tests pin it everywhere; run_home picks the one for this OS.
#[allow(dead_code)]
pub fn rows_xdg(home: &Path) -> Vec<Row> {
    let mut r = rows_home(home);
    r.push(("config", home.join(".config").join(OLD_ID), home.join(".config").join(crate::appid::APP_ID)));
    r
}

/// macOS: tauri's app data dir + WKWebView's bundle-id keyed website data.
#[allow(dead_code)]
pub fn rows_macos(home: &Path) -> Vec<Row> {
    let id = crate::appid::APP_ID;
    let (asup, wk) = (home.join("Library/Application Support"), home.join("Library/WebKit"));
    let mut r = rows_home(home);
    r.push(("appdata", asup.join(OLD_ID), asup.join(id)));
    r.push(("webkit", wk.join(OLD_ID), wk.join(id)));
    r
}

/// Windows: `local` = token-resolved LocalAppData (09-F5; None = nothing
/// trustworthy = no rows). WebView2 user data (EBWebView) + locks. No $HOME rows:
/// as before the rename, nothing under a %USERPROFILE%/HOME-derived tree is copied.
#[allow(dead_code)]
pub fn rows_windows(local: Option<&Path>) -> Vec<Row> {
    let id = crate::appid::APP_ID;
    let mut r = Vec::new();
    if let Some(base) = local {
        r.push(("data", base.join(OLD_ID), base.join(id)));
        r.push(("data", base.join(LEGACY_ID), base.join(id)));
    }
    r
}

/// THE TABLE's per-user rows for the OS we run on.
pub fn home_rows(home: &Path) -> Vec<Row> {
    #[cfg(windows)]
    {
        // 09-F5: token-resolved LocalAppData (drive-absolute env only as fallback), never a
        // `HOME`/`.`-derived tree another user could pre-create; nothing trustworthy = no carry
        let local = crate::vaultlock::win_local_app_data();
        if local.is_none() {
            eprintln!("migrate: data: no per-user LocalAppData; skipped");
        }
        let _ = home;
        rows_windows(local.as_deref())
    }
    #[cfg(target_os = "macos")]
    {
        rows_macos(home)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        rows_xdg(home)
    }
}

/// the per-user rows (config file + every app dir). Called once, first thing in main().
pub fn run_home(home: &Path) {
    let (o, n) = (home.join(OLD_CFG), home.join(NEW_CFG));
    report("config", &o, &n, carry(&o, &n));
    for (what, o, n) in home_rows(home) {
        report(what, &o, &n, carry(&o, &n));
    }
}

/// the per-vault row: returns the bookmark dotfile to read, if any.
/// NOT `carry`: the vault is untrusted input, and carry's predictable
/// `.part-<pid>` + fs::copy + fs::rename follow a planted symlink. Same rule
/// (new wins, old never written), but: ANY entry at the new name wins (a
/// symlink is not replaced), the old file is opened O_NOFOLLOW and capped,
/// and the new one lands via vaultfs (random O_EXCL temp + renameat on the
/// vault-root fd).
pub fn vault_bookmarks(vault: &Path) -> Option<PathBuf> {
    let (o, n) = (vault.join(OLD_BM), vault.join(NEW_BM));
    report("bookmarks", &o, &n, carry_vault_file(vault, OLD_BM, NEW_BM));
    fs::symlink_metadata(&n).ok().filter(|m| m.is_file()).map(|_| n)
}

const MAX_BM_BYTES: u64 = 4 * 1024 * 1024;

fn carry_vault_file(vault: &Path, old: &str, new: &str) -> io::Result<Carry> {
    if fs::symlink_metadata(vault.join(new)).is_ok() {
        return Ok(Carry::NewWins);
    }
    // #250: the vaultfs read primitive (O_NOFOLLOW|O_NONBLOCK leaf, regular
    // file by fstat, cap on the fd): a symlinked / FIFO old dotfile is not carried
    let bytes = match crate::vaultfs::read(vault, Path::new(old), MAX_BM_BYTES) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Carry::Neither),
        Err(e) if e.kind() == io::ErrorKind::FileTooLarge => {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "bookmark dotfile too large"))
        }
        Err(e) => return Err(e),
    };
    crate::vaultfs::write_atomic(vault, Path::new(new), &bytes)?;
    Ok(Carry::Copied)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("opensidian-migrate-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn old_only_is_copied_and_left_untouched() {
        let h = tmp("oldonly");
        let old = br#"{"last":"/v","list":["/v"],"theme":"light","palette":"1984"}"#;
        fs::write(h.join(OLD_CFG), old).unwrap();
        assert_eq!(carry(&h.join(OLD_CFG), &h.join(NEW_CFG)).unwrap(), Carry::Copied);
        assert_eq!(fs::read(h.join(NEW_CFG)).unwrap(), old.to_vec(), "new = old, byte for byte");
        assert_eq!(fs::read(h.join(OLD_CFG)).unwrap(), old.to_vec(), "old never written");
        // second start: the new file now exists and wins
        assert_eq!(carry(&h.join(OLD_CFG), &h.join(NEW_CFG)).unwrap(), Carry::NewWins);
        let _ = fs::remove_dir_all(&h);
    }

    #[test]
    fn both_present_new_wins_and_nothing_is_rewritten() {
        let h = tmp("both");
        fs::write(h.join(OLD_CFG), br#"{"theme":"light"}"#).unwrap();
        fs::write(h.join(NEW_CFG), br#"{"theme":"dark"}"#).unwrap();
        assert_eq!(carry(&h.join(OLD_CFG), &h.join(NEW_CFG)).unwrap(), Carry::NewWins);
        assert_eq!(fs::read(h.join(NEW_CFG)).unwrap(), br#"{"theme":"dark"}"#.to_vec());
        assert_eq!(fs::read(h.join(OLD_CFG)).unwrap(), br#"{"theme":"light"}"#.to_vec());
        let _ = fs::remove_dir_all(&h);
    }

    #[test]
    fn neither_present_is_a_fresh_install() {
        let h = tmp("neither");
        assert_eq!(carry(&h.join(OLD_CFG), &h.join(NEW_CFG)).unwrap(), Carry::Neither);
        assert!(!h.join(NEW_CFG).exists(), "nothing invented");
        let _ = fs::remove_dir_all(&h);
    }

    #[test]
    fn run_home_copies_config_and_data_dir_recursively() {
        let h = tmp("home");
        fs::write(h.join(OLD_CFG), b"{}").unwrap();
        let od = h.join(OLD_DATA);
        fs::create_dir_all(od.join("WebKitCache/x")).unwrap();
        fs::write(od.join("WebKitCache/x/blob"), b"abc").unwrap();
        fs::write(od.join("top"), b"t").unwrap();
        run_home(&h);
        assert_eq!(fs::read(h.join(NEW_CFG)).unwrap(), b"{}".to_vec());
        let nd = h.join(NEW_DATA);
        assert_eq!(fs::read(nd.join("WebKitCache/x/blob")).unwrap(), b"abc".to_vec());
        assert_eq!(fs::read(nd.join("top")).unwrap(), b"t".to_vec());
        assert!(od.join("top").is_file(), "copy, not move");
        // no scratch dir left behind
        let left: Vec<_> = fs::read_dir(nd.parent().unwrap()).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
        assert_eq!(left.len(), 2, "old + new only: {left:?}");
        let _ = fs::remove_dir_all(&h);
    }

    #[test]
    fn existing_new_data_dir_is_not_merged_into() {
        let h = tmp("datanew");
        fs::create_dir_all(h.join(OLD_DATA)).unwrap();
        fs::write(h.join(OLD_DATA).join("old"), b"o").unwrap();
        fs::create_dir_all(h.join(NEW_DATA)).unwrap();
        run_home(&h);
        assert!(!h.join(NEW_DATA).join("old").exists(), "new wins: nothing copied into it");
        let _ = fs::remove_dir_all(&h);
    }

    // goal app-id: dev.koto.opensidian -> com.madewithtea.opensidian

    #[test]
    fn new_data_is_the_app_id_dir_and_old_id_is_not_it() {
        assert_eq!(NEW_DATA, format!(".local/share/{}", crate::appid::APP_ID));
        assert_eq!(crate::appid::APP_ID, "com.madewithtea.opensidian");
        assert_ne!(OLD_ID, crate::appid::APP_ID);
    }

    #[test]
    fn xdg_rows_are_the_linux_paths_old_id_before_rustidian() {
        let h = Path::new("/home/u");
        let r = rows_xdg(h);
        let p = |s: &str| PathBuf::from(s);
        assert_eq!(r, vec![
            ("data", p("/home/u/.local/share/dev.koto.opensidian"), p("/home/u/.local/share/com.madewithtea.opensidian")),
            ("data", p("/home/u/.local/share/dev.koto.rustidian"), p("/home/u/.local/share/com.madewithtea.opensidian")),
            ("config", p("/home/u/.config/dev.koto.opensidian"), p("/home/u/.config/com.madewithtea.opensidian")),
        ]);
    }

    #[test]
    fn macos_rows_cover_app_support_and_webkit_store() {
        let r = rows_macos(Path::new("/Users/u"));
        let p = |s: &str| PathBuf::from(s);
        assert_eq!(&r[..2], &rows_xdg(Path::new("/Users/u"))[..2], "same home data rows");
        assert_eq!(&r[2..], &[
            ("appdata", p("/Users/u/Library/Application Support/dev.koto.opensidian"), p("/Users/u/Library/Application Support/com.madewithtea.opensidian")),
            ("webkit", p("/Users/u/Library/WebKit/dev.koto.opensidian"), p("/Users/u/Library/WebKit/com.madewithtea.opensidian")),
        ]);
    }

    #[test]
    fn windows_rows_are_local_app_data_only_and_none_without_a_trusted_base() {
        let la = PathBuf::from("/LA");
        assert_eq!(rows_windows(Some(&la)), vec![
            ("data", la.join("dev.koto.opensidian"), la.join("com.madewithtea.opensidian")),
            ("data", la.join("dev.koto.rustidian"), la.join("com.madewithtea.opensidian")),
        ]);
        assert!(rows_windows(None).is_empty(), "09-F5: no trusted LocalAppData = no carry");
    }

    #[test]
    fn old_id_data_dir_is_carried_with_webkit_storage_and_left_untouched() {
        let h = tmp("appid");
        let od = h.join(".local/share").join(OLD_ID);
        fs::create_dir_all(od.join("localstorage")).unwrap();
        fs::write(od.join("localstorage/app_0.localstorage"), b"ls").unwrap();
        fs::create_dir_all(od.join("history/v1")).unwrap();
        fs::write(od.join("history/v1/n"), b"h").unwrap();
        // an older rustidian dir too: the newer OLD_ID data must win
        fs::create_dir_all(h.join(OLD_DATA)).unwrap();
        fs::write(h.join(OLD_DATA).join("rust"), b"r").unwrap();
        // the rows of THIS OS after the shared data rows (run_home runs exactly home_rows):
        // ~/.config on Linux/BSD, Application Support + WebKit on macOS. Their paths are
        // pinned by xdg_rows_* / macos_rows_*; here each must really be carried.
        let rows = home_rows(&h);
        assert_eq!(&rows[..2], &rows_home(&h)[..], "shared data rows first");
        let extra = rows[2..].to_vec();
        #[cfg(not(target_os = "macos"))]
        assert_eq!(extra, vec![("config", h.join(".config").join(OLD_ID), h.join(".config/com.madewithtea.opensidian"))]);
        #[cfg(target_os = "macos")]
        assert_eq!(extra.iter().map(|r| r.0).collect::<Vec<_>>(), vec!["appdata", "webkit"]);
        for (_, o, _) in &extra {
            fs::create_dir_all(o).unwrap();
            fs::write(o.join("c"), b"c").unwrap();
        }
        run_home(&h);
        let nd = h.join(NEW_DATA);
        assert_eq!(fs::read(nd.join("localstorage/app_0.localstorage")).unwrap(), b"ls".to_vec());
        assert_eq!(fs::read(nd.join("history/v1/n")).unwrap(), b"h".to_vec());
        assert!(!nd.join("rust").exists(), "OLD_ID row ran first; the rustidian row saw NewWins");
        #[cfg(not(target_os = "macos"))]
        assert_eq!(fs::read(h.join(".config/com.madewithtea.opensidian/c")).unwrap(), b"c".to_vec());
        #[cfg(target_os = "macos")]
        {
            assert_eq!(fs::read(h.join("Library/Application Support/com.madewithtea.opensidian/c")).unwrap(), b"c".to_vec());
            assert_eq!(fs::read(h.join("Library/WebKit/com.madewithtea.opensidian/c")).unwrap(), b"c".to_vec());
        }
        for (w, _, n) in &extra {
            assert_eq!(fs::read(n.join("c")).unwrap(), b"c".to_vec(), "{w} row carried");
        }
        // old dirs untouched, byte for byte, nothing added
        assert_eq!(fs::read(od.join("localstorage/app_0.localstorage")).unwrap(), b"ls".to_vec());
        assert_eq!(fs::read_dir(&od).unwrap().count(), 2);
        for (w, o, _) in &extra {
            assert_eq!(fs::read(o.join("c")).unwrap(), b"c".to_vec(), "{w} old untouched");
            assert_eq!(fs::read_dir(o).unwrap().count(), 1, "{w} old: nothing added");
        }
        // no scratch left: old id, rustidian, new
        assert_eq!(fs::read_dir(h.join(".local/share")).unwrap().count(), 3);
        // second start: everything NewWins, a change in old is not re-copied
        fs::write(od.join("late"), b"x").unwrap();
        for (_, o, _) in &extra {
            fs::write(o.join("late"), b"x").unwrap();
        }
        run_home(&h);
        assert!(!nd.join("late").exists());
        for (w, _, n) in &extra {
            assert!(!n.join("late").exists(), "{w}: NewWins on the second start");
        }
        let _ = fs::remove_dir_all(&h);
    }

    #[test]
    fn rustidian_only_still_reaches_the_new_id() {
        let h = tmp("rustonly");
        fs::create_dir_all(h.join(OLD_DATA)).unwrap();
        fs::write(h.join(OLD_DATA).join("rust"), b"r").unwrap();
        run_home(&h);
        assert_eq!(fs::read(h.join(NEW_DATA).join("rust")).unwrap(), b"r".to_vec());
        let _ = fs::remove_dir_all(&h);
    }

    #[test]
    fn vault_bookmarks_resolution() {
        let v = tmp("bm");
        assert_eq!(vault_bookmarks(&v), None, "neither: no dotfile");
        fs::write(v.join(OLD_BM), b"Ideas\n").unwrap();
        assert_eq!(vault_bookmarks(&v), Some(v.join(NEW_BM)));
        assert_eq!(fs::read(v.join(NEW_BM)).unwrap(), b"Ideas\n".to_vec());
        fs::write(v.join(NEW_BM), b"Other\n").unwrap();
        assert_eq!(vault_bookmarks(&v), Some(v.join(NEW_BM)));
        assert_eq!(fs::read(v.join(NEW_BM)).unwrap(), b"Other\n".to_vec(), "new wins");
        assert_eq!(fs::read(v.join(OLD_BM)).unwrap(), b"Ideas\n".to_vec(), "old untouched");
        let _ = fs::remove_dir_all(&v);
    }

    /// hostile vault: the per-vault carry never writes through a symlink and
    /// never copies an outside file in. (a) NEW_BM is a dangling symlink to an
    /// outside path -> it "wins", nothing is created there; (b) OLD_BM is a
    /// symlink to an outside secret -> not carried; (c) a planted symlink at
    /// the old predictable scratch name is left alone.
    #[test]
    fn vaultfs_vault_bookmark_carry_refuses_symlinks() {
        let v = tmp("bmlink");
        let out = tmp("bmlink-out");
        // (a)
        fs::write(v.join(OLD_BM), b"Ideas\n").unwrap();
        std::os::unix::fs::symlink(out.join("planted"), v.join(NEW_BM)).unwrap();
        assert_eq!(vault_bookmarks(&v), None);
        assert!(fs::symlink_metadata(out.join("planted")).is_err(), "nothing written through NEW_BM link");
        fs::remove_file(v.join(NEW_BM)).unwrap();
        // (c) old scheme's scratch name, pointed outside
        let part = v.join(NEW_BM).with_extension(format!("part-{}", std::process::id()));
        std::os::unix::fs::symlink(out.join("victim"), &part).unwrap();
        assert_eq!(vault_bookmarks(&v), Some(v.join(NEW_BM)));
        assert_eq!(fs::read(v.join(NEW_BM)).unwrap(), b"Ideas\n".to_vec());
        assert!(fs::symlink_metadata(out.join("victim")).is_err(), "scratch link not followed");
        assert!(fs::symlink_metadata(&part).unwrap().file_type().is_symlink(), "planted link untouched");
        // (b)
        let v2 = tmp("bmlink2");
        fs::write(out.join("secret"), b"SECRET\n").unwrap();
        std::os::unix::fs::symlink(out.join("secret"), v2.join(OLD_BM)).unwrap();
        assert_eq!(vault_bookmarks(&v2), None);
        assert!(fs::symlink_metadata(v2.join(NEW_BM)).is_err(), "outside bytes not carried into the vault");
        for d in [&v, &v2, &out] {
            let _ = fs::remove_dir_all(d);
        }
    }

    // ---- legacy built-in themes (goal themes4) — see the header above ----

    /// names the v0.1 binary seeded; test INPUTS only (lint-themes B skips
    /// test modules): no production code knows these names any more.
    const LEGACY: [&str; 3] = ["1984", "Slate", "Wasp"];

    fn legacy_vault(tag: &str, with_dirs: bool) -> PathBuf {
        let v = tmp(tag);
        fs::create_dir_all(v.join(".obsidian")).unwrap();
        fs::write(v.join(".obsidian/appearance.json"), b"{\n  \"cssTheme\": \"Wasp\"\n}").unwrap();
        if with_dirs {
            for n in LEGACY {
                let d = v.join(".obsidian/themes").join(n);
                fs::create_dir_all(&d).unwrap();
                let m = format!("{{\"name\":\"{n}\",\"version\":\"0.1.0\",\"minAppVersion\":\"0.0.0\",\"author\":\"opensidian\"}}");
                fs::write(d.join("manifest.json"), m).unwrap();
                fs::write(d.join("theme.css"), "body.theme-dark { --background-primary: #010203; }\n").unwrap();
            }
        }
        v
    }

    /// Upgrade leg 1: the vault still holds the v0.1-seeded dirs. Seeding the
    /// v0.2 built-ins leaves every legacy byte AND mtime alone, the legacy
    /// themes stay LISTED, and the choice in appearance.json is untouched —
    /// so the user's `Wasp` keeps painting after the upgrade.
    #[test]
    fn legacy_theme_dirs_survive_the_upgrade_and_stay_chosen() {
        let v = legacy_vault("legacy-kept", true);
        let snap = |v: &Path| {
            LEGACY
                .iter()
                .flat_map(|n| ["manifest.json", "theme.css"].map(|f| v.join(".obsidian/themes").join(n).join(f)))
                .map(|p| (fs::read(&p).unwrap(), fs::metadata(&p).unwrap().modified().unwrap()))
                .collect::<Vec<_>>()
        };
        let before = snap(&v);
        let app_before = fs::read(v.join(".obsidian/appearance.json")).unwrap();
        let rep = crate::builtins::seed_builtin_themes(&v);
        assert!(rep.failed.is_empty(), "{rep:?}");
        assert_eq!(rep.wrote.len(), crate::builtins::BUILTIN_THEMES.len(), "the new four are added: {rep:?}");
        for n in LEGACY {
            assert!(!rep.wrote.iter().chain(&rep.kept).any(|w| w == n), "seeding must not even consider {n}");
        }
        assert_eq!(snap(&v), before, "a legacy theme's bytes or mtime changed");
        assert_eq!(fs::read(v.join(".obsidian/appearance.json")).unwrap(), app_before, "appearance.json rewritten");
        let s = crate::themefs::themes_scan(&v);
        for n in LEGACY {
            assert!(s.listed.iter().any(|l| l == n), "{n} must stay listed: {s:?}");
        }
        assert_eq!(s.listed.len(), 3 + crate::builtins::BUILTIN_THEMES.len(), "{s:?}");
        assert_eq!(crate::themefs::css_theme(&v), "Wasp", "the choice is kept");
        let _ = fs::remove_dir_all(&v);
    }

    /// Upgrade leg 2: the dir is gone. The choice is NOT rewritten (Obsidian's
    /// file), and the name is not listed — which is exactly the condition
    /// under which the frontend paints the default theme (AnuPpuccin). Dropping the folder back in
    /// lists it again with no other step.
    #[test]
    fn a_legacy_choice_without_its_dir_resolves_to_default_without_a_write() {
        let v = legacy_vault("legacy-gone", false);
        let app_before = fs::read(v.join(".obsidian/appearance.json")).unwrap();
        crate::builtins::seed_builtin_themes(&v);
        let s = crate::themefs::themes_scan(&v);
        assert!(!s.listed.iter().any(|l| l == "Wasp"), "a theme with no dir cannot be listed: {s:?}");
        assert_eq!(s.listed.len(), crate::builtins::BUILTIN_THEMES.len(), "{s:?}");
        assert_eq!(crate::themefs::css_theme(&v), "Wasp", "the stored choice is left as the user/Obsidian wrote it");
        assert_eq!(fs::read(v.join(".obsidian/appearance.json")).unwrap(), app_before, "appearance.json rewritten");
        // reversible: the folder comes back -> the choice is live again
        let d = v.join(".obsidian/themes/Wasp");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("manifest.json"), r#"{"name":"Wasp","version":"0.1.0","minAppVersion":"0.0.0","author":"x"}"#).unwrap();
        fs::write(d.join("theme.css"), "body.theme-dark { --background-primary: #010203; }\n").unwrap();
        assert!(crate::themefs::themes_scan(&v).listed.iter().any(|l| l == "Wasp"));
        let _ = fs::remove_dir_all(&v);
    }
}

#[cfg(all(test, windows))]
mod tests_windows {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("opensidian-migrate-win-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// Plain directory carry still works (no symlink involved).
    #[test]
    fn carry_dir_plain_copies_and_cleans_scratch() {
        let h = tmp("plain");
        let old = h.join("olddata");
        let new = h.join("newdata");
        fs::create_dir_all(old.join("sub")).unwrap();
        fs::write(old.join("sub/f.txt"), b"x").unwrap();
        assert_eq!(carry(&old, &new).unwrap(), Carry::Copied);
        assert_eq!(fs::read(new.join("sub/f.txt")).unwrap(), b"x");
        let left: Vec<_> = fs::read_dir(&h).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
        assert_eq!(left.len(), 2, "old + new only, no .part left: {left:?}");
        let _ = fs::remove_dir_all(&h);
    }

    /// Fail-closed: a directory tree containing a symlink must not commit a
    /// partial copy. If creating the fixture symlink needs a privilege we
    /// don't have, the test is skipped (same environment the user lacks).
    #[test]
    fn carry_dir_with_symlink_is_fail_closed() {
        let h = tmp("symlink");
        let old = h.join("olddata");
        let new = h.join("newdata");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("kept.txt"), b"k").unwrap();
        let target = h.join("target-dir");
        fs::create_dir_all(&target).unwrap();
        let link = old.join("link-to-target");
        match std::os::windows::fs::symlink_dir(&target, &link) {
            Ok(()) => {}
            Err(e) => {
                eprintln!("skip: cannot create directory symlink ({e}); need Developer Mode or SeCreateSymbolicLinkPrivilege");
                let _ = fs::remove_dir_all(&h);
                return;
            }
        }
        let r = carry(&old, &new);
        // Either Copied with the symlink recreated, or Err with .part cleaned.
        // The old "best effort" path returned Ok(Copied) while dropping the link.
        match r {
            Ok(Carry::Copied) => {
                assert!(fs::symlink_metadata(new.join("link-to-target")).unwrap().file_type().is_symlink());
                assert_eq!(fs::read(new.join("kept.txt")).unwrap(), b"k");
            }
            Ok(other) => panic!("unexpected carry result: {other:?}"),
            Err(_) => {
                assert!(!new.exists(), "failed carry must not leave the new path");
                let parts: Vec<_> = fs::read_dir(&h)
                    .unwrap()
                    .filter_map(|e| e.ok())
                    .filter(|e| e.file_name().to_string_lossy().contains(".part-"))
                    .collect();
                assert!(parts.is_empty(), "failed carry must remove .part: {parts:?}");
            }
        }
        let _ = fs::remove_dir_all(&h);
    }
}
