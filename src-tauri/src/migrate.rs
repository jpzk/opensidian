// SPDX-License-Identifier: GPL-3.0-or-later
#![cfg_attr(target_os = "android", allow(dead_code))] // goal android: desktop-only path, compiled out of run()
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
   #509: a NEW dir that holds nothing but our own pre-migration artefacts
   (PRE_MIGRATION: locks/ and the MCP spool, written by `cargo test`, `opensidian
   --mcp` or the lock fallback before the first start) does not win — the old dir
   is copied in, keeping those artefacts. A row skipped because NEW wins says so
   on stderr. Copied dirs keep their source mode (0700 stays 0700).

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
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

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

/// #509: what the app itself may create inside the NEW data dir BEFORE the first start's
/// migration ran — the lock fallback (`locks/`, vaultlock::lock_dir: Windows always; Linux
/// without XDG_RUNTIME_DIR; macOS) and the MCP bridge spool (`provenance/spool`,
/// mcp/bridge.rs spool_dir; `opensidian --mcp` returns before migrate::run_home). A NEW dir
/// holding nothing but these is not "the new install's data": the old dir is still copied in.
pub const PRE_MIGRATION: [&str; 2] = ["locks", "provenance/spool"];

/// #509: does `new` hold nothing but our own pre-migration artefacts (PRE_MIGRATION, each a
/// real dir of regular files; empty parents allowed)? A symlink anywhere, any other entry,
/// or an unreadable dir = no (the new dir wins, as before).
fn only_artefacts(new: &Path) -> bool {
    fn plain_files(d: &Path) -> bool {
        match fs::read_dir(d) {
            Ok(it) => it.into_iter().all(|e| e.and_then(|e| e.file_type()).is_ok_and(|t| t.is_file())),
            Err(_) => false,
        }
    }
    fn walk(d: &Path, rel: &Path) -> bool {
        let Ok(it) = fs::read_dir(d) else { return false };
        for e in it {
            let Ok(e) = e else { return false };
            let Ok(t) = e.file_type() else { return false };
            let r = rel.join(e.file_name());
            if !t.is_dir() {
                return false; // a file, symlink or reparse point outside the artefact dirs
            }
            if PRE_MIGRATION.iter().any(|a| Path::new(a) == r) {
                if !plain_files(&e.path()) {
                    return false;
                }
            } else if PRE_MIGRATION.iter().any(|a| Path::new(a).starts_with(&r)) {
                if !walk(&e.path(), &r) {
                    return false; // a parent of an artefact dir (provenance/) with something else in it
                }
            } else {
                return false;
            }
        }
        true
    }
    fs::symlink_metadata(new).is_ok_and(|m| m.is_dir()) && walk(new, Path::new(""))
}

/// copy `src`'s regular files into `dst` (created), overwriting same-named ones.
/// `root` is the scratch copy `dst` lies in (carry_over_artefacts' `part`, a copy of OLD):
/// OLD may hold a symlink (or a file) where an artefact dir or file goes. Nothing at or
/// below `root` is ever followed: a non-dir component between `root` and `dst` and a
/// non-regular entry at a target name are unlinked (the link itself, never its target),
/// and every file is written with create_new (O_CREAT|O_EXCL: fails on a symlink instead
/// of writing through it). bot review #585 / migrate.rs:158.
fn overlay_files(src: &Path, root: &Path, dst: &Path) -> io::Result<()> {
    if !src.is_dir() {
        return Ok(());
    }
    let rel = dst.strip_prefix(root).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "overlay dst outside root"))?;
    if !fs::symlink_metadata(root)?.is_dir() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "overlay root is not a real dir"));
    }
    let mut d = root.to_path_buf();
    for c in rel.components() {
        d.push(c);
        match fs::symlink_metadata(&d) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => {
                unlink_entry(&d)?;
                mkdir_private(&d)?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => mkdir_private(&d)?,
            Err(e) => return Err(e),
        }
    }
    for e in fs::read_dir(src)? {
        let e = e?;
        if !e.file_type()?.is_file() {
            continue;
        }
        let to = dst.join(e.file_name());
        match fs::symlink_metadata(&to) {
            Ok(m) if m.is_dir() => fs::remove_dir_all(&to)?, // a real dir in our scratch copy
            Ok(_) => unlink_entry(&to)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let mut r = fs::File::open(e.path())?;
        let mut w = fs::OpenOptions::new().write(true).create_new(true).open(&to)?;
        io::copy(&mut r, &mut w)?;
        w.set_permissions(r.metadata()?.permissions())?;
    }
    Ok(())
}

/// remove a non-directory entry without following it (a symlink: the link itself; on
/// Windows a directory symlink/junction needs remove_dir, which also does not follow)
fn unlink_entry(p: &Path) -> io::Result<()> {
    match fs::remove_file(p) {
        Ok(()) => Ok(()),
        #[cfg(windows)]
        Err(_) if fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink()) => fs::remove_dir(p),
        Err(e) => Err(e),
    }
}

/// create `d` and its missing parents 0700 (unix): a dir copy_dir later chmods to its
/// source's mode is never wider than that in between
fn mkdir_private(d: &Path) -> io::Result<()> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(d)
}

/// THE resolution rule, for a file or a directory.
pub fn carry(old: &Path, new: &Path) -> io::Result<Carry> {
    if new.exists() {
        if old.is_dir() && only_artefacts(new) {
            return carry_over_artefacts(old, new);
        }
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

/// #509: `new` holds only PRE_MIGRATION artefacts. Same atomicity as the plain dir carry: old
/// is copied to a scratch sibling, the artefacts of `new` are copied over it (theirs win: a
/// lock file or a queued spool record written under the new id), then the scratch replaces
/// `new` (new -> `.pre-<pid>`, scratch -> new, the aside dir removed). A crash leaves the
/// artefact-only dir (next start retries), no dir at all (next start does the plain copy) or
/// the complete one — never a half-populated NEW dir. `old` is only read.
fn carry_over_artefacts(old: &Path, new: &Path) -> io::Result<Carry> {
    let pid = std::process::id();
    let (part, aside) = (new.with_extension(format!("part-{pid}")), new.with_extension(format!("pre-{pid}")));
    let _ = fs::remove_dir_all(&part);
    let swap = || -> io::Result<()> {
        copy_dir(old, &part)?;
        for a in PRE_MIGRATION {
            overlay_files(&new.join(a), &part, &part.join(a))?;
        }
        // Windows: fails while another process has a file in `new` open (a held lock);
        // nothing moved yet, so the error path below leaves `new` as it was
        fs::rename(new, &aside)?;
        if let Err(e) = fs::rename(&part, new) {
            let _ = fs::rename(&aside, new); // the artefacts back where they were
            return Err(e);
        }
        Ok(())
    };
    if let Err(e) = swap() {
        let _ = fs::remove_dir_all(&part);
        return Err(e);
    }
    let _ = fs::remove_dir_all(&aside);
    Ok(Carry::Copied)
}

/// recursive copy; every dir keeps its source's permission bits (sec099 M1: create_dir_all
/// made them 0777 & ~umask, so the app-id carry turned a 0700 WebKit / history dir into 0755).
/// Created 0700 (mkdir_private), chmod'ed to the source mode once its entries are in.
fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    mkdir_private(to)?;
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
    #[cfg(unix)]
    fs::set_permissions(to, fs::Permissions::from_mode(fs::metadata(from)?.permissions().mode() & 0o7777))?;
    Ok(())
}

fn report(what: &str, old: &Path, new: &Path, r: io::Result<Carry>) {
    if let Some(l) = report_line(what, old, new, &r, false) {
        eprintln!("{l}");
    }
}

/// the console line for one row, if any. #509 (c): `log_skip` (the per-user rows) also
/// states a NewWins skip while the old path exists — a skipped copy used to be silent, so a
/// NEW dir pre-created by something else looked exactly like a migration that never ran.
fn report_line(what: &str, old: &Path, new: &Path, r: &io::Result<Carry>, log_skip: bool) -> Option<String> {
    match r {
        Ok(Carry::Copied) => Some(format!("migrate: {what} {} -> {}", old.display(), new.display())),
        Ok(Carry::NewWins) if log_skip && fs::symlink_metadata(old).is_ok() => {
            Some(format!("migrate: {what} {} not copied: {} already exists (new wins)", old.display(), new.display()))
        }
        Ok(_) => None,
        Err(e) => Some(format!("migrate: {what} {} -> {} FAILED ({e}); starting without it", old.display(), new.display())),
    }
}

/// a per-user row: carry + its line (skips included)
fn carry_home(what: &str, old: &Path, new: &Path) -> Option<String> {
    let l = report_line(what, old, new, &carry(old, new), true);
    if let Some(l) = &l {
        eprintln!("{l}");
    }
    l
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
/// Returns the console lines it printed (the tests read them).
pub fn run_home(home: &Path) -> Vec<String> {
    let (o, n) = (home.join(OLD_CFG), home.join(NEW_CFG));
    let mut lines: Vec<String> = carry_home("config", &o, &n).into_iter().collect();
    for (what, o, n) in home_rows(home) {
        lines.extend(carry_home(what, &o, &n));
    }
    lines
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
        // #509: a NEW dir with data of its own (not only our pre-migration artefacts) wins
        fs::create_dir_all(h.join(NEW_DATA).join("locks")).unwrap();
        fs::write(h.join(NEW_DATA).join("mine"), b"m").unwrap();
        let lines = run_home(&h);
        assert!(!h.join(NEW_DATA).join("old").exists(), "new wins: nothing copied into it");
        assert_eq!(fs::read(h.join(NEW_DATA).join("mine")).unwrap(), b"m".to_vec());
        // #509 (c): the skip is on the console, naming both paths
        let want = format!("migrate: data {} not copied: {} already exists (new wins)", h.join(OLD_DATA).display(), h.join(NEW_DATA).display());
        assert!(lines.contains(&want), "{want:?} not in {lines:?}");
        let _ = fs::remove_dir_all(&h);
    }

    /// #509 (c): no old path = nothing skipped = no line (a fresh install / an old dir that
    /// never existed stays quiet)
    #[test]
    fn a_skip_line_needs_an_old_path() {
        let h = tmp("skipquiet");
        fs::create_dir_all(h.join(NEW_DATA)).unwrap();
        fs::write(h.join(NEW_DATA).join("mine"), b"m").unwrap();
        fs::write(h.join(NEW_CFG), b"{}").unwrap();
        assert_eq!(run_home(&h), Vec::<String>::new());
        let _ = fs::remove_dir_all(&h);
    }

    /// #509 (a), the reported case through run_home: `cargo test` / `opensidian --mcp` ran
    /// before the first start and left `<APP_ID>/locks` + `provenance/spool` -> the old id's
    /// data is still carried, the artefacts are kept, the old dir is untouched
    #[test]
    fn pre_created_locks_and_spool_do_not_block_the_app_id_migration() {
        let h = tmp("prelocks");
        let od = h.join(".local/share").join(OLD_ID);
        fs::create_dir_all(od.join("localstorage")).unwrap();
        fs::write(od.join("localstorage/app_0.localstorage"), b"ls").unwrap();
        fs::create_dir_all(od.join("locks")).unwrap();
        fs::write(od.join("locks/vault-old.lock"), b"/old\n").unwrap();
        let nd = h.join(NEW_DATA);
        fs::create_dir_all(nd.join("locks")).unwrap();
        fs::write(nd.join("locks/cfg-1.lock"), b"").unwrap();
        fs::write(nd.join("locks/vault-old.lock"), b"/new\n").unwrap();
        fs::create_dir_all(nd.join(crate::mcp::bridge::SPOOL_DIR)).unwrap();
        fs::write(nd.join(crate::mcp::bridge::SPOOL_DIR).join("r1"), b"rec").unwrap();
        let before = snapshot(&od);
        let lines = run_home(&h);
        assert_eq!(fs::read(nd.join("localstorage/app_0.localstorage")).unwrap(), b"ls".to_vec(), "old data carried");
        assert_eq!(fs::read(nd.join("locks/cfg-1.lock")).unwrap(), b"".to_vec(), "new artefact kept");
        assert_eq!(fs::read(nd.join("locks/vault-old.lock")).unwrap(), b"/new\n".to_vec(), "the new artefact wins over the old file");
        assert_eq!(fs::read(nd.join(crate::mcp::bridge::SPOOL_DIR).join("r1")).unwrap(), b"rec".to_vec(), "spool kept");
        assert_eq!(snapshot(&od), before, "old dir changed");
        let want = format!("migrate: data {} -> {}", od.display(), nd.display());
        assert!(lines.contains(&want), "{want:?} not in {lines:?}");
        // no scratch (.part-/.pre-) left: old id + new only
        let left: Vec<_> = fs::read_dir(h.join(".local/share")).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left.len(), 2, "{left:?}");
        let _ = fs::remove_dir_all(&h);
    }

    /// #509 (d) / sec099 M1: every copied dir keeps its source's mode (0700 stays 0700, an odd
    /// 0750 stays 0750), on the plain copy and on the artefact path alike
    #[test]
    fn copied_dirs_keep_their_mode() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o7777;
        let set = |p: &Path, m: u32| fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
        for (tag, pre) in [("mode-plain", false), ("mode-art", true)] {
            let h = tmp(tag);
            let (old, new) = (h.join("old"), h.join("new"));
            fs::create_dir_all(old.join("WebKit/IndexedDB")).unwrap();
            fs::create_dir_all(old.join("history")).unwrap();
            fs::write(old.join("WebKit/IndexedDB/db"), b"x").unwrap();
            set(&old.join("WebKit/IndexedDB"), 0o700);
            set(&old.join("WebKit"), 0o700);
            set(&old.join("history"), 0o750);
            set(&old, 0o700);
            if pre {
                fs::create_dir_all(new.join("locks")).unwrap();
            }
            assert_eq!(carry(&old, &new).unwrap(), Carry::Copied, "{tag}");
            assert_eq!(mode(&new), 0o700, "{tag}: top");
            assert_eq!(mode(&new.join("WebKit")), 0o700, "{tag}: WebKit");
            assert_eq!(mode(&new.join("WebKit/IndexedDB")), 0o700, "{tag}: IndexedDB");
            assert_eq!(mode(&new.join("history")), 0o750, "{tag}: history");
            let _ = fs::remove_dir_all(&h);
        }
    }

    /// (path, bytes, mtime, mode) of every entry under `d`, sorted — "untouched" means equal
    fn snapshot(d: &Path) -> Vec<(PathBuf, Vec<u8>, std::time::SystemTime, u32)> {
        use std::os::unix::fs::PermissionsExt;
        let mut out = Vec::new();
        let mut todo = vec![d.to_path_buf()];
        while let Some(p) = todo.pop() {
            let m = fs::symlink_metadata(&p).unwrap();
            let bytes = if m.is_file() { fs::read(&p).unwrap() } else { Vec::new() };
            out.push((p.strip_prefix(d).unwrap().to_path_buf(), bytes, m.modified().unwrap(), m.permissions().mode()));
            if m.is_dir() {
                todo.extend(fs::read_dir(&p).unwrap().map(|e| e.unwrap().path()));
            }
        }
        out.sort();
        out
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
        assert_eq!(rep.wrote.len(), crate::builtins::BUILTIN_THEMES.len(), "every built-in is added: {rep:?}");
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

/// #509 on every OS (Windows included): carry's artefact rule on temp paths only — never
/// run_home, whose Windows rows are the real LocalAppData
#[cfg(test)]
mod tests_509 {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("opensidian-migrate509-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn old_dir(h: &Path) -> PathBuf {
        let o = h.join("old");
        fs::create_dir_all(o.join("EBWebView/Default")).unwrap();
        fs::write(o.join("EBWebView/Default/Local State"), b"ls").unwrap();
        o
    }

    /// (a) the issue's Windows layout: `<APP_ID>\locks\vault-*.lock` + `cfg-*.lock` from a
    /// test run -> EBWebView is carried, the locks stay, old is not written
    #[test]
    fn a_new_dir_of_only_locks_and_spool_gets_the_old_data() {
        let h = tmp("art");
        let (old, new) = (old_dir(&h), h.join("new"));
        fs::create_dir_all(new.join("locks")).unwrap();
        fs::write(new.join("locks/vault-0123.lock"), b"C:\\v\n").unwrap();
        fs::write(new.join("locks/cfg-4567.lock"), b"").unwrap();
        fs::create_dir_all(new.join(crate::mcp::bridge::SPOOL_DIR)).unwrap();
        fs::write(new.join(crate::mcp::bridge::SPOOL_DIR).join("r1"), b"rec").unwrap();
        assert_eq!(carry(&old, &new).unwrap(), Carry::Copied);
        assert_eq!(fs::read(new.join("EBWebView/Default/Local State")).unwrap(), b"ls".to_vec());
        assert_eq!(fs::read(new.join("locks/vault-0123.lock")).unwrap(), b"C:\\v\n".to_vec());
        assert!(new.join("locks/cfg-4567.lock").is_file());
        assert_eq!(fs::read(new.join(crate::mcp::bridge::SPOOL_DIR).join("r1")).unwrap(), b"rec".to_vec());
        assert_eq!(fs::read_dir(&old).unwrap().count(), 1, "nothing added to old");
        assert_eq!(fs::read(old.join("EBWebView/Default/Local State")).unwrap(), b"ls".to_vec());
        let left: Vec<_> = fs::read_dir(&h).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left.len(), 2, "old + new only, no .part-/.pre- left: {left:?}");
        // second start: the dir now holds data -> NewWins, nothing re-copied
        fs::write(old.join("late"), b"x").unwrap();
        assert_eq!(carry(&old, &new).unwrap(), Carry::NewWins);
        assert!(!new.join("late").exists());
        let _ = fs::remove_dir_all(&h);
    }

    /// (a) an EMPTY new dir holds no data either: carried into
    #[test]
    fn an_empty_new_dir_gets_the_old_data() {
        let h = tmp("empty");
        let (old, new) = (old_dir(&h), h.join("new"));
        fs::create_dir_all(new.join("provenance")).unwrap(); // the spool's parent, alone
        assert_eq!(carry(&old, &new).unwrap(), Carry::Copied);
        assert!(new.join("EBWebView/Default/Local State").is_file());
        let _ = fs::remove_dir_all(&h);
    }

    /// (a) the exception is narrow: anything that is not one of our artefacts (a file at the
    /// top, another dir, a dir inside locks/, a file in provenance/ outside the spool) = the
    /// new install's data = NewWins, nothing copied, nothing removed
    #[test]
    fn anything_else_in_the_new_dir_still_wins() {
        let cases: [(&str, &[&str], &[&str]); 5] = [
            ("file", &["locks"], &["locks/a.lock", "top"]),
            ("dir", &["locks", "EBWebView"], &[]),
            ("nested", &["locks/sub"], &[]),
            ("prov", &["provenance/spool", "provenance/0123"], &[]),
            ("provfile", &["provenance/spool"], &["provenance/state.json"]),
        ];
        for (tag, dirs, files) in cases {
            let h = tmp(&format!("else-{tag}"));
            let (old, new) = (old_dir(&h), h.join("new"));
            for d in dirs {
                fs::create_dir_all(new.join(d)).unwrap();
            }
            for f in files {
                fs::write(new.join(f), b"n").unwrap();
            }
            assert_eq!(carry(&old, &new).unwrap(), Carry::NewWins, "{tag}");
            assert!(!new.join("EBWebView/Default").exists(), "{tag}: nothing copied");
            for f in files {
                assert_eq!(fs::read(new.join(f)).unwrap(), b"n".to_vec(), "{tag}: {f} kept");
            }
            let _ = fs::remove_dir_all(&h);
        }
    }

    /// (a) a symlinked artefact dir is not ours to trust: NewWins, the link is not followed
    #[cfg(unix)]
    #[test]
    fn a_symlinked_locks_dir_still_wins() {
        let h = tmp("link");
        let (old, new) = (old_dir(&h), h.join("new"));
        fs::create_dir_all(h.join("elsewhere")).unwrap();
        fs::create_dir_all(&new).unwrap();
        std::os::unix::fs::symlink(h.join("elsewhere"), new.join("locks")).unwrap();
        assert_eq!(carry(&old, &new).unwrap(), Carry::NewWins);
        assert!(!h.join("elsewhere/EBWebView").exists());
        let _ = fs::remove_dir_all(&h);
    }

    /// bot review #585 (migrate.rs:158): OLD holds a symlink where an artefact dir / file
    /// goes (`locks -> <outside>`, `locks/<f> -> <outside file>`, `provenance -> <outside>`).
    /// The overlay must not write through any of them: the outside tree stays byte-identical
    /// and the migrated dir gets real dirs / regular files holding NEW's artefacts.
    #[cfg(unix)]
    #[test]
    fn overlay_never_follows_a_symlink_from_old_at_the_destination() {
        use std::os::unix::fs::symlink;
        for tag in ["dirlink", "filelink", "provlink"] {
            let h = tmp(&format!("olink-{tag}"));
            let (old, new, out) = (old_dir(&h), h.join("new"), h.join("outside"));
            fs::create_dir_all(&out).unwrap();
            fs::write(out.join("vault-1.lock"), b"victim").unwrap();
            fs::write(out.join("r1"), b"victim").unwrap();
            match tag {
                "dirlink" => symlink(&out, old.join("locks")).unwrap(),
                "filelink" => {
                    fs::create_dir_all(old.join("locks")).unwrap();
                    symlink(out.join("vault-1.lock"), old.join("locks/vault-1.lock")).unwrap();
                }
                _ => {
                    fs::create_dir_all(out.join("spool")).unwrap();
                    fs::write(out.join("spool/r1"), b"victim").unwrap();
                    symlink(&out, old.join("provenance")).unwrap();
                }
            }
            fs::create_dir_all(new.join("locks")).unwrap();
            fs::write(new.join("locks/vault-1.lock"), b"new").unwrap();
            fs::create_dir_all(new.join(crate::mcp::bridge::SPOOL_DIR)).unwrap();
            fs::write(new.join(crate::mcp::bridge::SPOOL_DIR).join("r1"), b"rec").unwrap();
            assert_eq!(carry(&old, &new).unwrap(), Carry::Copied, "{tag}");
            assert_eq!(fs::read(out.join("vault-1.lock")).unwrap(), b"victim".to_vec(), "{tag}: written through a symlink");
            assert_eq!(fs::read(out.join("r1")).unwrap(), b"victim".to_vec(), "{tag}");
            if tag == "provlink" {
                assert_eq!(fs::read(out.join("spool/r1")).unwrap(), b"victim".to_vec(), "{tag}: spool written through provenance link");
            }
            assert_eq!(fs::read_dir(&out).unwrap().count(), if tag == "provlink" { 3 } else { 2 }, "{tag}: nothing added outside");
            for p in ["locks", "provenance", crate::mcp::bridge::SPOOL_DIR] {
                assert!(fs::symlink_metadata(new.join(p)).unwrap().is_dir(), "{tag}: {p} is a real dir");
            }
            for (f, want) in [("locks/vault-1.lock", &b"new"[..])] {
                let m = fs::symlink_metadata(new.join(f)).unwrap();
                assert!(m.file_type().is_file(), "{tag}: {f} is a regular file");
                assert_eq!(fs::read(new.join(f)).unwrap(), want.to_vec(), "{tag}");
            }
            assert_eq!(fs::read(new.join(crate::mcp::bridge::SPOOL_DIR).join("r1")).unwrap(), b"rec".to_vec(), "{tag}");
            assert!(fs::symlink_metadata(old.join(if tag == "provlink" { "provenance" } else { "locks" })).is_ok(), "{tag}: old untouched");
            let _ = fs::remove_dir_all(&h);
        }
    }

    /// (c) the console line of each outcome; a NewWins skip is stated only for the per-user
    /// rows and only when there was something to skip
    #[test]
    fn report_line_states_a_new_wins_skip() {
        let h = tmp("line");
        let (old, new) = (old_dir(&h), h.join("new"));
        let skip = format!("migrate: data {} not copied: {} already exists (new wins)", old.display(), new.display());
        assert_eq!(report_line("data", &old, &new, &Ok(Carry::NewWins), true), Some(skip));
        assert_eq!(report_line("data", &old, &new, &Ok(Carry::NewWins), false), None, "per-vault row: quiet");
        assert_eq!(report_line("data", &h.join("absent"), &new, &Ok(Carry::NewWins), true), None, "no old path: quiet");
        assert_eq!(report_line("data", &old, &new, &Ok(Carry::Neither), true), None);
        assert_eq!(report_line("data", &old, &new, &Ok(Carry::Copied), true), Some(format!("migrate: data {} -> {}", old.display(), new.display())));
        let _ = fs::remove_dir_all(&h);
    }

    /// Windows: a lock file held open in the new dir makes the swap's first rename fail; the
    /// carry then reports an error and leaves new exactly as it was (retried next start)
    #[cfg(windows)]
    #[test]
    fn a_held_lock_fails_closed_on_windows() {
        let h = tmp("held");
        let (old, new) = (old_dir(&h), h.join("new"));
        fs::create_dir_all(new.join("locks")).unwrap();
        let held = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(new.join("locks/vault-1.lock")).unwrap();
        match carry(&old, &new) {
            Ok(Carry::Copied) => assert!(new.join("EBWebView").is_dir() && new.join("locks/vault-1.lock").is_file()),
            Ok(o) => panic!("{o:?}"),
            Err(_) => {
                assert!(new.join("locks/vault-1.lock").is_file() && !new.join("EBWebView").exists());
                let left: Vec<_> = fs::read_dir(&h).unwrap().map(|e| e.unwrap().file_name()).collect();
                assert_eq!(left.len(), 2, "{left:?}");
            }
        }
        drop(held);
        let _ = fs::remove_dir_all(&h);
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
