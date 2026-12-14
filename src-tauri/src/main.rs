#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
// This program comes with ABSOLUTELY NO WARRANTY. It is free software, and you
// are welcome to redistribute it under the terms of the GNU GPL version 3 or
// (at your option) any later version. See LICENSE, or <https://www.gnu.org/licenses/>.
/* lost-write: a dropped Result is how a failed save becomes a reported
   success. rustc warned about exactly that in link_mention for weeks and
   nobody read the build log — a warning nobody reads is not a safety net.
   DENY, so the next one is a build error. Where ignoring is genuinely right,
   write `let _ = ...` WITH a reason next to it. */
#![deny(unused_must_use)]
use pulldown_cmark::{html, Event, LinkType, Options, Parser, Tag, TagEnd};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tauri::State;

mod appid;
mod devperm; // devaccess: the ONE decision for every webview permission request (Settings › Security › Device access)
mod audiorec; // #116: Audio recorder core plugin — the mic gate (audio-only, armed) and the save
mod webmdur; // #197: a saved recording gets the Duration a live WebM muxer could not write
mod builtins;
mod callout; // #59: Obsidian callouts in the reading render
use opensidian_lib::canvasfs;
mod cfgstore;
mod consent; // spawn-consent: native GTK prompts before trusting a vault and before every plugin spawn
mod clip; // #37 C3-3: the editor menu clipboard rows (GTK CLIPBOARD, text only)
mod mdtable; // #37 C3-7: the LP table menu (Row/Column/Sort/Align) as text transforms
mod census; // census-gate (#30): the window-title census is opt-in (OPENSIDIAN_CENSUS=1 / devui)
use opensidian_lib::datefmt;
use opensidian_lib::graphq;
use opensidian_lib::index;
mod mcp; // Agent access (MCP): settings, socket + bridge, consent, the Host on vaultfs / index / File recovery
mod migrate;
#[cfg(windows)]
mod pick_win; // the system folder dialog for choosing a vault (pick_folder)
use opensidian_lib::outline;
mod pdf;
mod plugins;
mod excalnet; // goal excal-core: the Excalidraw "Allow network access" grant (app-side, per vault identity)
mod plugin_store;
#[cfg(windows)]
mod http_win; // the plugin store's HTTPS client on Windows (WinHTTP), see plugin_store::http_get
#[cfg(windows)]
mod secrets_win; // app.secretStorage in the Windows Credential Manager, see secrets::run
mod plugin_pins; // #251: plugin code pinned by sha256 (main.js, manifest.json, styles.css) in ~/.opensidian.json, enforced at load
mod pasteimg;
mod qscreate;
mod perf;
mod props; // #119: types.json, the vault property census, the Properties in document mode
mod sandbox;
#[cfg(target_os = "macos")]
mod macos; // AppKit / WebKit / Security glue for the macOS port
// cp-secrets: app.secretStorage over the OS keyring (Secret Service)
mod secrets;
mod security; // #144: Settings › Security — the one reader of the "security" key (docs/security-section.md)
mod settings;
mod spawn;
mod spawner;
mod spawn_allow; // #74: "Always allow this program" grants (key + plugin/program fingerprints) in ~/.opensidian.json
mod desk_http;
mod desk_net;
mod desk_proc;
mod filemove; // #485: move / rename a non-note file from the explorer + its link rewrite
mod filehist; // File recovery core plugin: local snapshots outside the vault (Sync-independent)
mod history; // the snapshot store behind filehist (CAS + journal), std + sha2 only
#[cfg(test)]
mod testutil; // shared unit-test helpers (write_exe: no ETXTBSY from a write fd a parallel fork inherited)
#[cfg(feature = "devui")]
mod devui; // goal devui: DEV-ONLY UI hot reload, never in a default/release build
mod i18n; // #220: UI translations (Project Fluent) — locales/<lang>/main.ftl embedded, shared with ui/i18n.js
mod vaultlock;
mod srcmode;
mod themefs;
mod updates;
use opensidian_lib::vaultfs;
mod watcher;
mod winsize;
mod reveal; // #281: a vault-boot window is shown ONCE, when the UI is in (bounded fail-open timer)
mod wsmgr; // #94: named layouts in .obsidian/workspaces.json (Obsidian core Workspaces parity)
mod dropticket; // #280: a native drop is a one-shot ticket; attach_files consumes it
mod xdnd; // #51: the window's OS drop transport — only a drop naming a local file is ours, a link drag reaches the editor
use index::{link_parts, links_in, resolve, tag_spans, Graph, Index};

/* perf-index: root + in-memory Index (src/index.rs). The index replaces the
   perf-lp NoteCache: names, contents, links and backlink edges live in RAM,
   built once per vault open and kept == disk by write_note/rename_note.
   search/graph/backlinks/render never touch the filesystem.

   vaultbleed (operator 2026-10-03, SEVERE): ONE VAULT PER PROCESS, FOR THE
   PROCESS'S LIFETIME. `root` is a OnceLock: bound at most once (argv boot or
   the picker), never re-rooted. Opening/switching to another vault spawns a
   new process. With no second root ever reachable, the watcher, the css
   watch and every command can only ever see this one vault — bleed is
   impossible by construction, not by locking discipline. */
struct Vault {
    root: OnceLock<PathBuf>,
    index: Arc<Mutex<Index>>,
    /// vaultbleed B: the flock that makes this the ONLY backend on the vault
    /// (vaultlock.rs); held until the process exits
    lock: OnceLock<vaultlock::VaultLock>,
    /// typing-srclong: the watcher baseline, walked by bind BEFORE Index::build
    /// and taken by the first watch_tick. Without it that first tick seeded its
    /// baseline from its own later walk, and a note created in between was in
    /// neither the index nor any diff: never reported (the typing phase red
    /// "external create of TYPEGATE not in the tree", 4/8 runs under load).
    seed: Arc<Mutex<Option<watcher::Snapshot>>>,
}

fn cur_vault(v: &Vault) -> Option<PathBuf> {
    v.root.get().cloned()
}

/* File recovery core plugin (stock 1.13.7, RECON A1-A19): local snapshots of
   the open vault's notes, kept OUTSIDE the vault (filehist.rs, history/).
   No Sync dependency: no account, no vault id from Sync, works with Sync
   never configured. Hooks sit INSIDE the note writers (write_note_in,
   create_note_in, update_links_in, move_note_in, delete_note_in), read_note
   (A6 baseline on open) and the watcher tick (A8 external edits + the
   deferred A7/A8 captures). Best effort: a history failure is logged, never
   returned to a save. */
static FILEHIST: filehist::FileHist = filehist::FileHist::new();

/// (app data dir, store id) for the history of `root`; `None` = off: the
/// core plugin switched off in .obsidian/core-plugins.json, or the extra
/// kill switch OPENSIDIAN_HISTORY=0.
#[cfg(not(test))]
fn hist_locate(root: &Path) -> Option<(PathBuf, String)> {
    if !recovery_switched_on(root) {
        return None;
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    Some((home.join(migrate::NEW_DATA), filehist::vault_id(root)))
}

/// File recovery is switched on for `root`: its core plugin switch, and not the kill switch
fn recovery_switched_on(root: &Path) -> bool {
    if std::env::var("OPENSIDIAN_HISTORY").is_ok_and(|v| v == "0") {
        return false;
    }
    let core = settings::vcfg_in(root, &settings::VaultCfg { file: "core-plugins".into(), patch: None }).unwrap_or_default();
    filehist::plugin_on(&core)
}

/* Under `cargo test` the main.rs tests drive the writers against throwaway
   vaults and must never write into $HOME: history is OFF unless a test sets
   its own app-data dir on ITS thread (thread-local, so parallel tests never
   see each other's store). */
#[cfg(test)]
thread_local! {
    static HIST_TEST_DATA: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}
/* a test whose vault is written from other threads (agent access sessions) names its
   app-data dir per vault root instead */
#[cfg(test)]
static HIST_TEST_VAULTS: Mutex<Vec<(PathBuf, PathBuf)>> = Mutex::new(Vec::new());
#[cfg(test)]
pub(crate) fn hist_test_vault(root: &Path, data: &Path) {
    HIST_TEST_VAULTS.lock().unwrap_or_else(|e| e.into_inner()).push((root.to_path_buf(), data.to_path_buf()));
}
#[cfg(test)]
fn hist_locate(root: &Path) -> Option<(PathBuf, String)> {
    HIST_TEST_DATA
        .with(|d| d.borrow().clone())
        .or_else(|| HIST_TEST_VAULTS.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(v, _)| v == root).map(|(_, d)| d.clone()))
        .map(|d| (d, "test-vault".to_string()))
}

/* vaultbleed: a named point INSIDE a root+index critical path, where a test
   can land a vault switch deterministically instead of hoping a sleep lines
   it up. Production: a no-op the optimiser deletes. Tests: a thread-local
   closure (thread-local, so parallel cargo tests never see each other's hook).
   The hook always runs with NO vault lock held — a test hook that switches the
   vault must be able to take every lock bind_vault takes. */
#[cfg(test)]
thread_local! {
    static VAULT_HOOK: std::cell::RefCell<Option<Box<dyn FnMut(&'static str)>>> = std::cell::RefCell::new(None);
}
#[inline(always)]
fn vault_hook(_at: &'static str) {
    #[cfg(test)]
    VAULT_HOOK.with(|h| {
        if let Some(f) = h.borrow_mut().as_mut() {
            f(_at)
        }
    });
}

/// sorted note list from the index (empty when no vault open)
fn cur_notes(v: &Vault) -> Vec<String> {
    v.index.lock().unwrap().names().to_vec()
}

/// bind this process to its vault — the ONE place the root is assigned. The
/// root is claimed first (OnceLock::set is the atomic set-once), so a second
/// bind — a second picker click, a create_vault in an open vault — is Err and
/// changes nothing; only then is the index built for the claimed root.
fn bind_vault(v: &Vault, p: &Path) -> Result<(), String> {
    bind_vault_locked(v, p, &vaultlock::env_lock_dir()).map_err(|e| e.to_string())
}

#[derive(Debug)]
enum BindErr {
    Bound(PathBuf, PathBuf),
    Lock(vaultlock::LockErr),
    /// #293: the sandbox was asked for and is not in force (sandbox::boot_may_bind)
    Sandbox(String),
}
impl std::fmt::Display for BindErr {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            BindErr::Bound(cur, p) => write!(f, "this window already has a vault open ({}); open {} in a new window", cur.display(), p.display()),
            BindErr::Lock(e) => write!(f, "{e}"),
            BindErr::Sandbox(why) => write!(f, "{} {why}", sandbox::REFUSED_HEAD),
        }
    }
}

/// bind_vault with the lock directory named (tests pass a private one).
/// Order: refuse if bound -> take the vault's flock (Busy = open in another
/// process, vaultbleed B) -> claim the root. The lock is stored only after the
/// root claim succeeded; a failed claim drops (releases) it.
fn bind_vault_locked(v: &Vault, p: &Path, lock_dir: &Path) -> Result<(), BindErr> {
    claim_vault(v, p, lock_dir)?;
    let (base, ix) = index_vault(p);
    *v.index.lock().unwrap() = ix;
    *v.seed.lock().unwrap() = Some(base);
    Ok(())
}

/// The claim half of a bind: everything but the walk + index (refuse if bound,
/// flock, set-once root, built-in themes, app.json).
fn claim_vault(v: &Vault, p: &Path, lock_dir: &Path) -> Result<(), BindErr> {
    // #293: every bind (boot, picker, create) consults the ONE decision first: asked for and
    // not in force binds nothing — before the lock, the root or any vault write
    if let sandbox::BootBind::Refuse(why) = sandbox::boot_may_bind(sandbox::landlock_enabled(), sandbox::outcome()) {
        return Err(BindErr::Sandbox(why));
    }
    if let Some(cur) = cur_vault(v) {
        return Err(BindErr::Bound(cur, p.to_path_buf()));
    }
    let canon = p.canonicalize().map_err(|e| BindErr::Lock(vaultlock::LockErr::Io(format!("{}: {e}", p.display()))))?;
    let lk = vaultlock::acquire_in(lock_dir, &canon).map_err(BindErr::Lock)?;
    v.root.set(p.to_path_buf()).map_err(|_| BindErr::Bound(cur_vault(v).unwrap(), p.to_path_buf()))?;
    eprintln!("[vaultlock] pid={} holds {} ({})", std::process::id(), canon.display(), lk.path.display());
    let _ = v.lock.set(lk);
    // R3 (item 4): seed before the index walk, so the frontend's themes_scan —
    // which runs after this returns — sees the built-ins as ordinary theme
    // dirs. Seeding writes only paths that do not exist (builtins.rs).
    builtins::seed_and_record(p);
    ensure_app_json(p);
    Ok(())
}

/// The index half of a bind: the watcher baseline, walked first so nothing
/// created after it is missed, then the one walk + read of every note.
fn index_vault(p: &Path) -> (watcher::Snapshot, Index) {
    let base = watcher::snapshot(p);
    let ix = span_timed!("index_build", Index::build(p), serde_json::json!({"notes": 0}));
    (base, ix)
}

/// issue #106: the BOOT bind (VAULT_DIR / argv / last vault). The claim is
/// synchronous (a Busy or bad vault still exits before any window), but the
/// walk + index of a big vault no longer runs in front of the window: a worker
/// thread takes the index and seed locks FIRST — main waits only for that
/// handshake — and fills them, while webkit starts and loads the page in
/// parallel. Every reader (each command, the watcher's first tick) goes
/// through `v.index.lock()` / `v.seed.lock()`, so it blocks until the build
/// is in and never sees the empty index: same answers, same order (baseline
/// before index), only overlapped with the webview start. A thread that
/// cannot be spawned falls back to the synchronous build.
fn bind_vault_boot(v: &Vault, p: &Path, lock_dir: &Path) -> Result<(), BindErr> {
    claim_vault(v, p, lock_dir)?;
    let (index, seed, root) = (Arc::clone(&v.index), Arc::clone(&v.seed), p.to_path_buf());
    let (held_tx, held_rx) = std::sync::mpsc::channel::<()>();
    let spawned = std::thread::Builder::new().name("index-build".into()).spawn(move || {
        let mut sg = seed.lock().unwrap();
        let mut ig = index.lock().unwrap();
        let _ = held_tx.send(()); // both locks held: main may go on
        let (base, ix) = index_vault(&root);
        *ig = ix;
        *sg = Some(base);
    });
    // Ok(()) = the worker holds both locks; Err = it ended (panicked) before
    // taking them, or never started: build here, as before.
    if spawned.is_err() || held_rx.recv().is_err() {
        let (base, ix) = index_vault(p);
        *v.index.lock().unwrap_or_else(|e| e.into_inner()) = ix;
        *v.seed.lock().unwrap_or_else(|e| e.into_inner()) = Some(base);
    }
    Ok(())
}
/// #144 toggle 12 "Restart now": the old window (`restart`, the pid its --switch token names)
/// holds the vault lock until it exits right after spawning us. While THAT pid is alive a busy
/// lock is waited for (bounded, RESTART_LOCK_WAIT); once it is gone one last try decides. Any
/// other boot (no restart token) keeps the immediate refusal.
const RESTART_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(30);
fn bind_vault_boot_after(v: &Vault, p: &Path, lock_dir: &Path, restart: Option<u32>) -> Result<(), BindErr> {
    let t0 = std::time::Instant::now();
    loop {
        match bind_vault_boot(v, p, lock_dir) {
            Err(BindErr::Lock(vaultlock::LockErr::Busy(_))) if restart.is_some_and(spawn::alive) && t0.elapsed() < RESTART_LOCK_WAIT => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(BindErr::Lock(vaultlock::LockErr::Busy(_))) if restart.is_some() && t0.elapsed() < RESTART_LOCK_WAIT => {
                // the old window just exited: the kernel dropped its flock, one last try
                eprintln!("[sec] restart: pid={} gone after {}ms, taking the vault", restart.unwrap_or(0), t0.elapsed().as_millis());
                return bind_vault_boot(v, p, lock_dir);
            }
            r => return r,
        }
    }
}

/// census C4 (make-md): an opened vault always carries `.obsidian/app.json` —
/// stock materializes it on open, so a plugin that reads it straight through
/// the adapter (make-md: adapter.read(configDir + "/app.json")) gets `{}` on a
/// fresh vault instead of ENOENT. Only ever CREATES (O_EXCL, `.obsidian`
/// walked no-follow from the vault dir fd): an existing file — or a symlink
/// in its place — is left byte-for-byte alone. `{}` reads as every key's
/// default, exactly like the absent file did for our own readers. A failure
/// (read-only vault, refused symlink) is logged and the bind goes on.
fn ensure_app_json(root: &Path) {
    let r = vaultfs::Vault::open(root)
        .and_then(|vfs| vfs.create_new(Path::new(".obsidian/app.json"), true))
        .and_then(|mut f| std::io::Write::write_all(&mut f, b"{}"));
    match r {
        Ok(()) => eprintln!("[vaultinit] created .obsidian/app.json"),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => eprintln!("[vaultinit] .obsidian/app.json not created: {e}"),
    }
}

/// component-wise traversal check: only plain, non-hidden components allowed
fn safe_rel(name: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in Path::new(name).components() {
        match c {
            Component::Normal(s) if !s.to_string_lossy().starts_with('.') => out.push(s),
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

/// the vault-relative FILE path of note `name` (`sub/N` -> `sub/N.md`), built
/// the way note_path_in builds it, for the fd-relative writers in vaultfs
fn note_rel(name: &str) -> Option<PathBuf> {
    let rel = safe_rel(name)?;
    let leaf = format!("{}.md", rel.file_name()?.to_string_lossy());
    Some(rel.with_file_name(leaf))
}

/// S2 vault confinement: canonical parent must live under the canonical root
/// and the leaf must not be a symlink. `create` makes missing parents (what
/// write/rename need) — but only after the deepest EXISTING ancestor proved
/// to be inside the vault, so mkdir never walks through a symlinked dir.
/// Returns the canonical path; keys stay the relative names, so the
/// index==disk invariant is untouched.
fn note_path_in(root: &Path, name: &str, create: bool) -> Option<PathBuf> {
    let rel = safe_rel(name)?;
    let croot = root.canonicalize().ok()?;
    let dir = root.join(rel.parent().unwrap_or(Path::new("")));
    if create {
        let mut a = dir.as_path();
        while !a.exists() {
            a = a.parent()?;
        }
        if !a.canonicalize().ok()?.starts_with(&croot) {
            return None;
        }
        // audit #6: mkdirat component by component from the vault dir fd,
        // O_NOFOLLOW at every step — a dir swapped for a symlink after the
        // ancestor check above is refused, not walked through
        vaultfs::mkdir_p(root, rel.parent().unwrap_or(Path::new(""))).ok()?;
    }
    let cdir = dir.canonicalize().ok()?;
    if !cdir.starts_with(&croot) {
        return None;
    }
    let p = cdir.join(format!("{}.md", rel.file_name()?.to_string_lossy()));
    if fs::symlink_metadata(&p).map(|m| m.is_symlink()).unwrap_or(false) {
        return None;
    }
    Some(p)
}

/* ---- R29 image embeds: the vault-contained byte server ------------------
   The attacker's input here is a .md file that arrived by sync/clone/share,
   so a rendered document decides which path we read. The containment rule is
   ours (docs/requirements.md R29.5) and lives in `img_path_in` below, the
   sibling of `note_path_in`: same shape, same two-sided canonicalize, so the
   two are read together. Landlock is NOT the guard — sandbox.rs:46 allowlists
   /etc and /usr for reading and sandbox.rs:94 reports it unsupported on this
   kernel; it is defence in depth that is currently absent.                */

/// R29.8: what is served — Obsidian's list minus `bmp` and `avif` (scope only).
/// ext -> Content-Type.
///
/// `svg` was left out of v1 as scriptable with no sanitizer here. It is served
/// now WITHOUT a sanitizer, because the page never lets an SVG run as a
/// document: every place that shows one does it through `<img>` (image_html,
/// editor.js imgEl, the canvas image card), and an SVG loaded as an image runs
/// no script and fetches nothing, in WebKit and Chromium alike. Two fences
/// stand behind that, in case some later code puts the URL somewhere else:
///   - the page CSP keeps the image scheme out of frame/object/script sources
///     (default-src 'self'), and navigation to it is refused (nav_allowed);
///   - the SVG response itself carries `SVG_CSP` (below), a sandbox with no
///     script and no network, so even opened as a document it is inert.
const IMG_TYPES: [(&str, &str); 6] = [
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("svg", "image/svg+xml"),
];

/// The Content-Security-Policy every SVG response carries (see IMG_TYPES): no
/// script, no network, no frames; only its own inline styles and data: images
/// and fonts, which Illustrator-style exports embed.
const SVG_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; sandbox";

/// #276: the headers EVERY vault-image response carries, in one place so a
/// unit test can pin them. `mime` is IMG_TYPES' Content-Type; an SVG (a
/// document format) additionally gets SVG_CSP, so it stays inert even if it
/// is ever opened as a document instead of through `<img>`.
fn img_headers(mime: &'static str) -> Vec<(&'static str, &'static str)> {
    let mut h = vec![("Content-Type", mime), ("X-Content-Type-Options", "nosniff"), ("Cache-Control", "no-store")];
    if mime == "image/svg+xml" {
        h.push(("Content-Security-Policy", SVG_CSP));
    }
    h
}

/// the scheme our images are served on; the CSP names it exactly (R29 / S1)
const IMG_SCHEME: &str = "opensidian-img";
/// WebView2 serves a custom protocol as http://<scheme>.localhost/... (not <scheme>://localhost/...);
/// WebKitGTK and WKWebView keep the scheme form. One helper, so image_html and the CSP origins agree.
fn custom_scheme_url(scheme: &str, path: &str) -> String {
    #[cfg(windows)]
    {
        format!("http://{scheme}.localhost/{path}")
    }
    #[cfg(not(windows))]
    {
        format!("{scheme}://localhost/{path}")
    }
}

/// R29.10: the label the R29.4 banner carries in place of a REMOTE target.
/// Both engines paint the same sentence (ui/editor.js `imgEl` sets it as
/// data-miss, style.css paints it) — R29.7 says the two renderers agree, and
/// that includes this box. A constant, never the URL: see `image_html`.
const REMOTE_IMG_LABEL: &str = "remote image";

/// S5-style cap: an image bigger than this is not served (a synced vault must
/// not be able to make us allocate a multi-GB buffer inside the webview IPC).
const MAX_IMG_BYTES: u64 = 32 * 1024 * 1024;

/// pdfdrop: what an OS drop may attach, per type -> (cap, the bytes the OPENED
/// source must start with, keep the source = COPY instead of move). Images: IMG_TYPES at MAX_IMG_BYTES and no content
/// check (R31 S4, unchanged). PDF: pdf::MAX_PDF_BYTES, because pdf::load refuses
/// anything bigger, so a larger drop cap would move into the vault a file the
/// embed then cannot show; and `%PDF-` at offset 0, checked by vaultfs on the fd
/// it imports from (a check by path first would re-open the path: TOCTOU).
/// Move vs copy: images MOVE (osdrop, operator 2026-10-08). A PDF is COPIED,
/// because stock 1.13.7 copies a PDF dropped from the file manager (source left
/// in place, byte-identical file in the attachment folder) and the pdfdrop brief
/// says to match stock where it differs from our image move.
fn drop_rule(ext: &str) -> Option<(u64, &'static [u8], bool)> {
    if IMG_TYPES.iter().any(|(e, _)| *e == ext) {
        return Some((MAX_IMG_BYTES, b"", false));
    }
    if ext == pdf::PDF_EXT {
        return Some((pdf::MAX_PDF_BYTES, b"%PDF-", true));
    }
    None
}

/// percent-decode a markdown image target (R29.3: `my%20pic.png` -> `my pic.png`).
/// Strict: a `%` not followed by two hex digits is not a valid escape and the
/// whole target is refused rather than half-decoded. Decoding happens BEFORE
/// any containment check — decode-after-validate is exactly how `%2e%2e%2f`
/// becomes the escape.
fn pct_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hi = (*b.get(i + 1)? as char).to_digit(16)?;
            let lo = (*b.get(i + 2)? as char).to_digit(16)?;
            out.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// R29.5 containment: a vault-relative image target -> the canonical file to
/// read, or None (serve nothing, say nothing — Obsidian does not leak whether an
/// out-of-vault file exists, see R29.5).
///
/// Order matters, every step earns its place:
///  1. percent-decode first, so `%2e%2e%2f` is a plain `../` to the check below;
///  2. `safe_rel` refuses `..`, absolute paths, hidden components and (via
///     `Component::Normal`) anything with a NUL, and a scheme'd target like
///     `file:///etc/passwd` never reaches here (the renderer keeps schemes out);
///  3. extension allowlist — R29.8, lowercased;
///  4. canonicalize BOTH sides and compare, because a prefix test on the raw
///     string is not containment. Canonicalizing the ROOT too is what keeps a
///     genuinely symlinked vault (req S2) working;
///  5. the LEAF must not be a symlink — that is the symlink-inside-the-vault-
///     pointing-out case, which canonicalizing the dir alone would not catch.
#[cfg_attr(not(test), allow(dead_code))] // the R29.5 rule as a path check (tests); serving is contained_open (#250)
fn img_path_in(root: &Path, target: &str) -> Option<PathBuf> {
    contained_in(root, target, |ext| IMG_TYPES.iter().any(|(e, _)| *e == ext), MAX_IMG_BYTES)
}

/// pdfembed: the R29.5 rule, verbatim, for the ONE other embeddable type. Same
/// function body as `img_path_in` (`contained_in`), only the allowlist (`pdf`)
/// and the cap (`pdf::MAX_PDF_BYTES`) differ — so a PDF embed cannot escape by
/// any route an image embed cannot (README "security design": `../`, `%2e%2e`,
/// absolute, hidden, symlinked leaf, symlinked dir out of the vault).
#[cfg_attr(not(test), allow(dead_code))]
fn pdf_path_in(root: &Path, target: &str) -> Option<PathBuf> {
    contained_in(root, target, |ext| ext == pdf::PDF_EXT, pdf::MAX_PDF_BYTES)
}

/// the shared body of `img_path_in` / `pdf_path_in` (steps 1-5 above).
#[cfg_attr(not(test), allow(dead_code))]
fn contained_in(root: &Path, target: &str, ext_ok: impl Fn(&str) -> bool, cap: u64) -> Option<PathBuf> {
    let rel = contained_rel(target, ext_ok)?;
    let croot = root.canonicalize().ok()?;
    let cdir = root.join(rel.parent().unwrap_or(Path::new(""))).canonicalize().ok()?;
    if !cdir.starts_with(&croot) {
        return None;
    }
    let p = cdir.join(rel.file_name()?);
    let m = fs::symlink_metadata(&p).ok()?;
    if m.is_symlink() || !m.is_file() || m.len() > cap {
        return None;
    }
    Some(p)
}

/// steps 1-3 above: the lexical part of the rule (decode, NUL, `safe_rel`,
/// extension allowlist) -> the vault-relative path
fn contained_rel(target: &str, ext_ok: impl Fn(&str) -> bool) -> Option<PathBuf> {
    let dec = pct_decode(target)?;
    if dec.contains('\0') {
        return None;
    }
    let rel = safe_rel(&dec)?;
    let ext = rel.extension()?.to_str()?.to_ascii_lowercase();
    if !ext_ok(&ext) {
        return None;
    }
    Some(rel)
}

/// #250 (audit F-9): what the app SERVES goes through here, not through the
/// path check above. Steps 1-3, then the file is OPENED by `vaultfs` (the
/// openat walk from the vault fd, O_NOFOLLOW at every component and on the
/// leaf, O_NONBLOCK, regular file by fstat on the fd) and the cap is checked
/// on that fd. The caller reads (or queues) THAT fd: no path is resolved
/// again between the check and the read, so a leaf or folder swapped for a
/// symlink afterwards cannot redirect it. Stricter than step 4 on purpose: a
/// symlinked folder is refused even when it points back inside the vault
/// (the note index never lists files below one either).
fn contained_open(root: &Path, target: &str, ext_ok: impl Fn(&str) -> bool, cap: u64) -> Option<(PathBuf, fs::File)> {
    let rel = contained_rel(target, ext_ok)?;
    let f = vaultfs::Vault::open(root).ok()?.open_read(&rel).ok()?;
    (f.metadata().ok()?.len() <= cap).then_some((rel, f))
}

/// #250: the opened PDF for an embed target (the `pdf_path_in` rule, fd-based)
fn pdf_open_in(root: &Path, target: &str) -> Option<fs::File> {
    contained_open(root, target, |ext| ext == pdf::PDF_EXT, pdf::MAX_PDF_BYTES).map(|(_, f)| f)
}

/// R29: bytes + Content-Type for a contained image, or None. The type comes
/// from OUR allowlist, never from the file, and the response is served
/// `nosniff` so a mislabeled blob cannot be re-interpreted as script.
/// #250: read from the fd `contained_open` checked, capped on that fd.
fn serve_image(root: &Path, target: &str) -> Option<(&'static str, Vec<u8>)> {
    let (rel, f) = contained_open(root, target, |ext| IMG_TYPES.iter().any(|(e, _)| *e == ext), MAX_IMG_BYTES)?;
    let ext = rel.extension()?.to_str()?.to_ascii_lowercase();
    let mime = IMG_TYPES.iter().find(|(e, _)| *e == ext).map(|(_, m)| *m)?;
    Some((mime, vaultfs::read_fd(f, MAX_IMG_BYTES).ok()?))
}

/// percent-ENCODE a vault-relative path for the `opensidian-img:` URL. Unreserved
/// RFC3986 characters and `/` survive; everything else (space, `#`, `?`, `%`,
/// non-ASCII) becomes %XX, so `pct_decode` on the serving side gets the exact
/// bytes back. Without this a note named `a#b.png` would lose everything after
/// the `#` to URL fragment parsing, and `a?b.png` to the query.
fn pct_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/* ---- cvf-mediasrv: canvas audio/video bytes over IPC --------------------
   WebKitGTK's GStreamer player reads only http(s) and blob: (no URI handler
   for a custom scheme), so a canvas audio/video card assembles a Blob from
   bounded `media_read` slices. The path comes from a synced .canvas, so the
   file is OPENED by an openat walk from the vault dir fd with O_NOFOLLOW at
   every component (a symlinked directory is refused even when it points back
   inside the vault), and the type comes from OUR list. */

/// ext -> Content-Type. Anything not listed is refused.
const MEDIA_TYPES: [(&str, &str); 13] = [
    ("mp3", "audio/mpeg"),
    ("m4a", "audio/mp4"),
    ("ogg", "audio/ogg"),
    ("oga", "audio/ogg"),
    ("opus", "audio/ogg"),
    ("wav", "audio/wav"),
    ("flac", "audio/flac"),
    ("3gp", "audio/3gpp"), // #116: stock audio embed set (canvasfs MEDIA_EXTS too)
    ("webm", "video/webm"),
    ("mp4", "video/mp4"),
    ("m4v", "video/mp4"),
    ("mov", "video/quicktime"),
    ("ogv", "video/ogg"),
];

/// at most this many bytes per `media_read` slice
const MEDIA_CHUNK: u64 = 4 * 1024 * 1024;

/// a canvas audio/video card's file larger than this is not loaded (the Blob
/// lives in memory); the card shows its "cannot play" state instead
const MEDIA_BLOB_MAX: u64 = 256 * 1024 * 1024;

fn media_mime(ext: &str) -> Option<&'static str> {
    let ext = ext.to_ascii_lowercase();
    MEDIA_TYPES.iter().find(|(e, _)| *e == ext).map(|(_, m)| *m)
}

/// open `rel` read-only by walking from the canonical vault root, one
/// openat(O_NOFOLLOW) per component, and check the OPENED fd is a regular
/// file (O_NONBLOCK so a FIFO cannot hang the open). No path is re-resolved
/// between the check and the read.
#[cfg(unix)]
fn media_open(root: &Path, rel: &Path) -> Option<fs::File> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    let open_at = |dfd: libc::c_int, name: &std::ffi::OsStr, flags: libc::c_int| -> Option<OwnedFd> {
        let c = CString::new(name.as_bytes()).ok()?;
        // SAFETY: valid dir fd + NUL-terminated name; the fd is owned below
        let fd = unsafe { libc::openat(dfd, c.as_ptr(), flags | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
        (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
    };
    let croot = root.canonicalize().ok()?;
    let c = CString::new(croot.as_os_str().as_bytes()).ok()?;
    // SAFETY: NUL-terminated path; the fd is owned below
    let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC) };
    if fd < 0 {
        return None;
    }
    let mut dir = unsafe { OwnedFd::from_raw_fd(fd) };
    let comps: Vec<&std::ffi::OsStr> = rel
        .components()
        .map(|c| match c {
            Component::Normal(s) => Some(s),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let (leaf, dirs) = comps.split_last()?;
    for d in dirs {
        dir = open_at(dir.as_raw_fd(), d, libc::O_RDONLY | libc::O_DIRECTORY)?;
    }
    let f = fs::File::from(open_at(dir.as_raw_fd(), leaf, libc::O_RDONLY | libc::O_NONBLOCK)?);
    f.metadata().ok()?.is_file().then_some(f)
}

/// Windows: the same refusals through vaultfs's handle walk (every component opened as itself, a
/// reparse point refused), and the OPENED handle must be a regular file.
#[cfg(windows)]
fn media_open(root: &Path, rel: &Path) -> Option<fs::File> {
    let v = vaultfs::Vault::open(root).ok()?;
    v.open_read(rel).ok().filter(|f| f.metadata().map(|m| m.is_file()).unwrap_or(false))
}

/// cvf-mediasrv (ruling 1.2): rename ONE media file inside the vault — the
/// canvas card menu's "Rename" in a vault whose plugin file access is off
/// (restricted mode answers plugin_vfs rename with EPERM). Narrow on purpose:
/// both names pass the MEDIA_TYPES (+ served IMG_TYPES: the image card has the
/// same menu, 963-cvfmenus renames a png) whitelist with the SAME extension
/// (case-insensitive), `safe_rel` refuses `..`, absolute and hidden paths, NUL
/// is refused, and `vaultfs::move_file` walks both parents no-follow from the
/// vault dir fd, refuses a non-regular (symlink) source and claims the target
/// O_EXCL (no overwrite). It opens no other plugin_vfs operation.
fn media_rename_in(root: &Path, from: &str, to: &str) -> Result<(), String> {
    let rel = |s: &str| -> Result<(PathBuf, String), String> {
        if s.contains('\0') {
            return Err("invalid name".into());
        }
        let r = safe_rel(s).ok_or("invalid name")?;
        let ext = r.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).ok_or("not a media file")?;
        if media_mime(&ext).is_none() && !IMG_TYPES.iter().any(|(e, _)| *e == ext) {
            return Err("not a media file".into());
        }
        Ok((r, ext))
    };
    let ((fr, fe), (tr, te)) = (rel(from)?, rel(to)?);
    if fe != te {
        return Err("the extension cannot change".into());
    }
    if fr == tr {
        return Ok(());
    }
    vaultfs::Vault::open(root).and_then(|vfs| vfs.move_file(&fr, &tr)).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists { "target exists".to_string() } else { e.to_string() }
    })
}

#[tauri::command]
fn media_rename(v: State<Vault>, from: String, to: String) -> Result<(), String> {
    span_timed!("media_rename", (|| {
        let root = cur_vault(&v).ok_or("no vault open")?;
        media_rename_in(&root, &from, &to)
    })())
}

/// cvf-mediasrv (ruling 2): one bounded slice of a canvas audio/video file.
/// NUL, `safe_rel` (refuses `..`, absolute, hidden), the MEDIA_TYPES whitelist
/// (no images), the no-follow regular-file open, then the size cap: a file
/// over MEDIA_BLOB_MAX is refused BEFORE any byte is read. An offset at EOF is
/// an empty slice, past EOF an error. Works in restricted mode — it opens no
/// plugin_vfs operation. Ok((file size, at most MEDIA_CHUNK bytes from `offset`)).
fn media_read_in(root: &Path, path: &str, offset: u64) -> Result<(u64, Vec<u8>), String> {
    use std::io::{Read, Seek, SeekFrom};
    if path.contains('\0') {
        return Err("invalid name".into());
    }
    let rel = safe_rel(path).ok_or("invalid name")?;
    rel.extension().and_then(|e| e.to_str()).and_then(media_mime).ok_or("not a media file")?;
    let mut f = media_open(root, &rel).ok_or("not found")?;
    let size = f.metadata().map_err(|e| e.to_string())?.len();
    if size > MEDIA_BLOB_MAX {
        return Err("too large".into());
    }
    if offset > size {
        return Err("offset past end".into());
    }
    f.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
    let mut body = Vec::with_capacity(MEDIA_CHUNK.min(size - offset) as usize);
    f.take(MEDIA_CHUNK).read_to_end(&mut body).map_err(|e| e.to_string())?;
    Ok((size, body))
}

/// raw IPC body: 8-byte big-endian file size, then the slice (an ArrayBuffer in JS)
#[tauri::command]
fn media_read(v: State<Vault>, path: String, offset: u64) -> Result<tauri::ipc::Response, String> {
    span_timed!("media_read", (|| {
        media_allowed("media_read")?;
        let root = cur_vault(&v).ok_or("no vault open")?;
        let (size, body) = media_read_in(&root, &path, offset)?;
        let mut out = Vec::with_capacity(8 + body.len());
        out.extend_from_slice(&size.to_be_bytes());
        out.extend_from_slice(&body);
        Ok(tauri::ipc::Response::new(out))
    })(), serde_json::json!({"offset": offset}))
}

/// R29.1/R29.2: the html for ONE image embed, from the index's image list.
///
/// Resolution goes through `index::resolve` — the SAME resolver `[[note]]`
/// links use — for BOTH syntaxes, so `![[pic.png]]` and `![](sub/pic.png)`
/// cannot disagree about what a name means (two resolvers for one syntax is
/// how this codebase grew its last bug). The `src` is the path the INDEX
/// holds, never the raw target: the index only ever contains real, non-hidden,
/// non-symlinked vault members, so a target that resolves to nothing gets no
/// URL at all — and the byte server re-checks containment independently.
///
/// Unresolved -> R29.4's banner, verbatim wording, target escaped. R29.5 makes
/// an out-of-vault target take this same branch, so an escape is
/// indistinguishable from a typo and leaks nothing about the filesystem.
///
/// R29.10 rides the same branch: a target carrying ANY scheme (`https://…`,
/// `http://…`, `file://…`) is never resolved and never minted — one rule, one
/// banner. The label is the literal `remote image`, NOT the target, so the URL
/// itself never reaches the DOM: an attribute a note controls is a beacon the
/// moment some later CSS/JS reads it.
fn image_html(imgs: &[String], target: &str, alt: &str) -> String {
    if is_remote_img(target) {
        // #144 toggle 1 (Load external resources), layer 1. On: an https target mints
        // its element with the URL (the CSP's img-src / media-src carry https: only
        // then — security::csp_remote). Off (default) or http://: R29.4's banner, the
        // URL never reaches the DOM, and the banner names the setting that is the cause.
        let on = security::remote_on();
        if on && url_scheme(target).as_deref() == Some("https") {
            return remote_html(target, alt);
        }
        let why = if on { security::REMOTE_HTTP_ONLY_HTTPS.to_string() } else { security::remote_off_text() };
        return format!(
            "<span class=\"imgmiss\" data-sec=\"remoteMedia\">\u{201c}{REMOTE_IMG_LABEL}\u{201d} was blocked. <span class=\"secwhy\">{}</span></span>",
            esc(&why)
        );
    }
    if url_scheme(target).is_some() {
        return format!(
            "<span class=\"imgmiss\">\u{201c}{REMOTE_IMG_LABEL}\u{201d} could not be found.</span>"
        );
    }
    // pdfembed: `![](f.pdf)` / `![](f.pdf#page=3)` — the fragment is the
    // embed's page/height, not part of the path.
    let (path, frag) = target.split_once('#').unwrap_or((target, ""));
    if is_pdf_target(path) {
        return pdf_html(imgs, path, frag, alt);
    }
    // #116: `![](x.webm)` — an audio player (no fragment form), like `![[x.webm]]`
    if frag.is_empty() && !target.contains('#') && is_audio_target(path) {
        return audio_html(path, alt);
    }
    let dec = pct_decode(target).unwrap_or_else(|| target.to_string());
    match index::resolve(imgs, &dec).map(|i| &imgs[i]) {
        // #144 toggle 4 off: a resolved vault image gets the placeholder, never a URL
        Some(rel) if !security::media_on() => media_off_html(rel),
        Some(rel) => format!(
            "<img class=\"vimg\" src=\"{}\" alt=\"{}\">",
            custom_scheme_url(IMG_SCHEME, &pct_encode(rel)),
            esc(alt)
        ),
        None => format!(
            "<span class=\"imgmiss\">\u{201c}{}\u{201d} could not be found.</span>",
            esc(target)
        ),
    }
}

/// #144 toggle 4 OFF: the placeholder an image / PDF / audio embed gets instead of its element.
/// `name` = the file's last path component (escaped); no URL, no data-* path reaches the DOM.
fn media_off_html(name: &str) -> String {
    let base = name.rsplit('/').next().unwrap_or(name);
    format!(
        "<span class=\"imgmiss secmedia\" data-sec=\"vaultMedia\">{} \u{2014} {} <span class=\"secwhy\">{}</span></span>",
        esc(base),
        security::MEDIA_OFF,
        esc(&security::named("vaultMedia"))
    )
}

/// #144 toggle 1 ON: the element for an https:// embed. Audio / video by the path's
/// extension (query / fragment ignored), everything else an image. preload none +
/// lazy + no-referrer: rendering a note sends no Referer and a player fetches only on Play.
fn remote_html(url: &str, alt: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let (u, a) = (esc(url), esc(alt));
    if ["mp4", "m4v", "mov", "ogv"].contains(&ext.as_str()) {
        format!("<video class=\"rmedia\" controls preload=\"none\" src=\"{u}\" title=\"{a}\"></video>")
    } else if AUDIO_EXTS.contains(&ext.as_str()) {
        format!("<audio class=\"rmedia\" controls preload=\"none\" src=\"{u}\" title=\"{a}\"></audio>")
    } else {
        format!("<img class=\"rimg\" src=\"{u}\" alt=\"{a}\" loading=\"lazy\" referrerpolicy=\"no-referrer\">")
    }
}

/// #116 audio embeds: the extensions `![[x.webm]]` / `![](x.mp3)` play as an <audio> player
/// (stock's audio set; ui/editor.js Ed.AUDIO_EXTS is the same list)
const AUDIO_EXTS: [&str; 7] = ["mp3", "webm", "wav", "m4a", "ogg", "3gp", "flac"];

/// #116: is this embed target an audio file (`![[Recording 20261115.webm]]`)?
fn is_audio_target(target: &str) -> bool {
    target
        .rsplit_once('.')
        .is_some_and(|(s, e)| !s.is_empty() && AUDIO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

/// #116: the html for ONE audio embed — an EMPTY span carrying the note's target (escaped) and the
/// alt; ui/editor.js Ed.audioFill resolves the target against the vault's media list (canvas_io
/// media, the same list live preview uses) and builds the <audio>, so both views paint one element.
/// No path is minted here: an unresolved or escaping target gets no player, only the banner.
fn audio_html(target: &str, alt: &str) -> String {
    // #144 toggle 4 off: no span for Ed.audioFill to resolve — the placeholder (target's name only)
    if !security::media_on() {
        return media_off_html(&pct_decode(target).unwrap_or_else(|| target.to_string()));
    }
    format!(
        "<span class=\"internal-embed media-embed audio-embed\" data-target=\"{}\" data-alt=\"{}\"></span>",
        esc(target),
        esc(alt)
    )
}

/// pdfembed: `#page=N`, `#height=N`, `#page=N&height=N` -> (page, height).
/// Strict decimal, unknown keys and junk ignored; page defaults to 1, height to
/// None (the UI then sizes the frame from page 1's aspect, stock's rule).
fn pdf_frag(frag: &str) -> (usize, Option<u32>) {
    let (mut page, mut h) = (1usize, None);
    for kv in frag.trim_start_matches('#').split('&') {
        let Some((k, v)) = kv.split_once('=') else { continue };
        if v.is_empty() || v.len() > 6 || !v.bytes().all(|c| c.is_ascii_digit()) { continue }
        let n: u32 = v.parse().unwrap_or(0);
        match k {
            "page" if n >= 1 => page = n as usize,
            "height" if n >= 1 => h = Some(n),
            _ => {}
        }
    }
    (page, h)
}

/// pdfembed: the html for ONE PDF embed — both syntaxes, same resolver as
/// `image_html` (index::resolve over the SAME list; pdfs ride Index::images()).
/// The span carries NO text: the UI (ui/editor.js Ed.pdfFill) builds the frame
/// from data-* and `pdf_info`, so reading view and live preview paint one
/// element. data-pdf is the INDEX's path, never the note's target. Unresolved
/// -> the R29.4-style banner (`pdfmiss` sizes it like stock's 37 px one).
fn pdf_html(imgs: &[String], target: &str, frag: &str, alt: &str) -> String {
    let dec = pct_decode(target).unwrap_or_else(|| target.to_string());
    match index::resolve(imgs, &dec).map(|i| &imgs[i]).filter(|r| is_pdf_target(r)) {
        // #144 toggle 4 off: no data-pdf for Ed.pdfFill (pdf_info would refuse anyway)
        Some(rel) if !security::media_on() => media_off_html(rel),
        Some(rel) => {
            let (page, h) = pdf_frag(frag);
            format!(
                "<span class=\"internal-embed pdf-embed\" data-pdf=\"{}\" data-page=\"{page}\" data-height=\"{}\" data-alt=\"{}\"></span>",
                pct_encode(rel),
                h.map(|h| h.to_string()).unwrap_or_default(),
                esc(alt)
            )
        }
        None => format!(
            "<span class=\"imgmiss pdfmiss\">\u{201c}{}\u{201d} could not be found.</span>",
            esc(&dec)
        ),
    }
}

/// is this wikilink target an image embed (`![[pic.png]]`) rather than a NOTE
/// embed (`![[Second Note]]`, out of scope — requirements.md:410)?
fn is_img_target(target: &str) -> bool {
    target
        .rsplit_once('.')
        .is_some_and(|(_, e)| index::IMG_EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

/// pdfembed: is this embed target a PDF (`![[f.pdf]]`, `![](f.pdf)`)? Same
/// extension test as `is_img_target`, one other allowlist.
fn is_pdf_target(target: &str) -> bool {
    target
        .rsplit_once('.')
        .is_some_and(|(_, e)| e.eq_ignore_ascii_case(pdf::PDF_EXT))
}

/// pdfembed: page count + page sizes (pt) for a vault-relative PDF path, for
/// the frame's "N of M" and its per-page box sizes. Read-only; contained by
/// `pdf_path_in` (the R29.5 rule) BEFORE a byte is read; parsed on the one
/// pdf-render worker. None = missing / escaped / broken — the UI paints one
/// placeholder for all three, so an escape is indistinguishable from a typo.
/// Timed (perf-coverage): the span covers the worker queue wait + the parse,
/// i.e. what the frame waits for before it can size itself.
#[tauri::command]
async fn pdf_info(v: State<'_, Vault>, path: String, otel: Option<perf::Ctx>) -> Result<Option<pdf::Info>, String> {
    // #144 toggle 4: refused BEFORE the path is resolved or the worker queued
    media_allowed("pdf_info")?;
    let Some(f) = cur_vault(&v).and_then(|r| pdf_open_in(&r, &path)) else { return Ok(None) };
    let (tx, rx) = std::sync::mpsc::channel();
    pdf::queue_info_file(f, Box::new(move |i| {
        let _ = tx.send(i);
    }));
    span_timed!(otel => "pdf_info", tauri::async_runtime::spawn_blocking(move || rx.recv().ok().flatten()).await)
        .map_err(|e| e.to_string())
}

/* ---- R31 drop-to-attach (feedback #18), MOVE since osdrop -----------------
   A drop is the FIRST user-driven write of arbitrary bytes into the vault, so
   everything R29 built (read-side containment) is only half of what is needed
   here. The whole behaviour lives in `attach_drop` below: it takes the vault,
   the note being edited and the dropped paths, MOVES what it is allowed to
   move and RETURNS the text to insert. The Tauri command and the
   drop transport (xdnd.rs) are pass-throughs. The transport (a real XDND
   drag from another X client -> WebKitGTK -> xdnd (a local-file uri-list only, #51) ->
   `drop-files` -> attach_files) is exercised end to end by the release-
   mandatory gate phase `osdrop`, which drags with real pointer input.

   MOVE, not copy (osdrop, operator 2026-10-08: "it should move the file to the
   vault"), and safely — vaultfs::import_move: stage under a hidden random name
   (same filesystem: link(2), no bytes copied; otherwise: copy, fsync, verify
   size + sha256 against the source), commit with renameat2(RENAME_NOREPLACE),
   fsync the directory, and only THEN unlink the source. Any failure before the
   commit leaves the source intact and nothing visible in the vault. A source
   that cannot be removed after the commit (a read-only drop folder under
   Landlock) stays, and the UI says so: a duplicate, never a loss.

   Order of the checks is the design, each earns its place:
     S1 SOURCE  — a file manager can hand us anything: canonicalize, and refuse
                  a symlink / dir / fifo / socket / device outright; re-checked
                  on the opened fd (O_NOFOLLOW) and by inode before the unlink.
     S3 NAME    — the basename is ATTACKER-CONTROLLED TEXT, not a name just
                  because the OS produced it: safe_rel + NUL + control chars.
     S4 TYPE    — the EXTENSION allowlist decides what is moved (drop_rule:
                  IMG_TYPES + pdf), never a content sniff for images; a .pdf
                  must also START with %PDF- on the opened fd (pdfdrop: a PDF
                  goes to a parser, so a renamed exe is refused at the door).
                  img_path_in / pdf_path_in decide what is served. A refused
                  file is never opened for write, renamed or unlinked.
     S2 DEST    — the attachment dir is canonicalized against the canonical
                  vault root (the note_path_in shape), so vault/attachments ->
                  /home/user cannot turn a drop into a write outside the vault.
     S5 NO OVER — renameat2(RENAME_NOREPLACE) (link(2) where a filesystem lacks
                  it): never exists()-then-write, and never an overwrite. Data
                  loss outranks Obsidian parity (rule of order): the collision
                  gets a new name, the old file stays.
     CAP        — per type (drop_rule: MAX_IMG_BYTES, pdf::MAX_PDF_BYTES) on
                  the source metadata BEFORE anything, and
                  again on the stream when copying, so a file that grows
                  mid-copy cannot smuggle bytes past the cap.              */

/// R31.1 the ONE name an OS drop reaches the UI under. Not `tauri://drag-drop`
/// (Tauri's own, which also fires for hover/leave and carries a pointer
/// position the editor has no use for): a name we own, carrying exactly the
/// paths, so the seam between "the OS dropped something" and "opensidian
/// attaches it" is one grep away for whoever reads this next.
const DROP_EVENT: &str = "drop-files";

/// R31.5 why a single dropped file was refused. Typed, because the UI must say
/// WHY: a drop that silently does nothing is indistinguishable from a bug, and
/// (R31.8) a REMOTE drag must not be described as a missing file.
#[derive(Debug, PartialEq, Clone, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum Refused {
    Remote,          // a URL, not a file: R29.10 says no note may cause a fetch
    NotAFile,        // dir, fifo, socket, device, or gone
    Symlink,         // S1: a symlinked source is refused, never followed
    BadName,         // S3: traversal, NUL, control chars, hidden, non-UTF8
    BadExt(String),  // S4: no drop_rule for this extension
    BadMagic(String), // pdfdrop: the content does not start with the type's magic (.pdf without %PDF-)
    TooBig(u64, u64), // (size, the cap of its type) — drop_rule
    Unreadable,      // R31.12: outside the sandbox's drop-source folders (EACCES)
    NoFreeName,      // 1000 collisions deep: refuse rather than loop
    Io(String),      // the copy itself failed (ENOSPC, EACCES from landlock, ...)
}

impl Refused {
    /// the sentence the UI shows. Must describe the CAUSE — the R29.10 refusal
    /// used to reuse R29.4's "could not be found", which is an error that
    /// misdescribes itself.
    fn say(&self, name: &str) -> String {
        match self {
            Refused::Remote => "remote images are disabled".into(),
            Refused::NotAFile => format!("{name}: not a regular file"),
            Refused::Symlink => format!("{name}: symlinks are not copied"),
            Refused::BadName => format!("{name}: unsafe file name"),
            Refused::BadExt(e) => format!("{name}: .{e} is not a file type Opensidian can attach"),
            Refused::BadMagic(e) => format!("{name}: not a .{e} file (its content does not match the extension)"),
            Refused::TooBig(n, cap) => format!("{name}: {} MB is over the {} MB limit", n / 1048576, cap / 1048576),
            Refused::Unreadable => format!(
                "{name}: Opensidian may only read dropped files from {} (sandbox)",
                sandbox::DROP_READ_DIRS.iter().map(|d| format!("~/{d}")).collect::<Vec<_>>().join(", ")
            ),
            Refused::NoFreeName => format!("{name}: no free file name left in the attachment folder"),
            Refused::Io(e) => format!("{name}: could not be moved ({e})"),
        }
    }
}

/// R31 whole-drop failure: nothing was moved and there is nothing to insert.
#[derive(Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum DropErr {
    Empty,           // a drop carrying no path at all
    NoNote,          // no note open, or the target name is not a vault note
    BadAttachDir,    // S2: the attachment folder is not inside the vault
}

impl DropErr {
    fn say(&self) -> String {
        match self {
            DropErr::Empty => "nothing to attach".into(),
            DropErr::NoNote => "open a note first".into(),
            DropErr::BadAttachDir => "the attachment folder is not inside the vault".into(),
        }
    }
}

/// R31 what a drop did: the text to insert at the cursor, what landed in the
/// vault (so the index can learn the new images), and one sentence per refusal.
#[derive(Debug, Default, PartialEq, serde::Serialize)]
struct Attached {
    text: String,          // "" = insert nothing
    copied: Vec<String>,   // vault-relative paths, in drop order
    refused: Vec<String>,  // human sentences, already formatted
    kept: Vec<String>,     // osdrop: attached, but the original could not be removed (sentences)
}

/// R31.3 the attachment folder: Obsidian's default is the VAULT ROOT (recon
/// 2026-09-12: `.obsidian/app.json` is `{}` and the file lands at the root).
/// `attachmentFolderPath` is honoured when it is a plain vault-relative folder;
/// a note-relative `./sub` value is NOT supported in v1 and falls back to the
/// root with a visible notice, never silently. Returns (dir, notice).
fn attach_dir(root: &Path) -> Result<(PathBuf, Option<String>), DropErr> {
    let croot = root.canonicalize().map_err(|_| DropErr::BadAttachDir)?;
    let cfg = vcfg_read(root, ".obsidian/app.json").unwrap_or_default();
    let want = serde_json::from_str::<serde_json::Value>(&cfg)
        .ok()
        .and_then(|v| v.get("attachmentFolderPath")?.as_str().map(str::to_string))
        .unwrap_or_default();
    let want = want.trim();
    if want.is_empty() || want == "/" || want == "." {
        return Ok((croot, None));
    }
    let Some(rel) = safe_rel(want) else {
        return Ok((croot, Some(format!("attachmentFolderPath {want:?} is not supported — attaching to the vault root"))));
    };
    // S2, the note_path_in shape: the deepest EXISTING ancestor must already be
    // inside the vault before anything is created, so mkdir never walks through
    // a symlinked directory.
    let dir = root.join(&rel);
    let mut a = dir.as_path();
    while !a.exists() {
        a = a.parent().ok_or(DropErr::BadAttachDir)?;
    }
    if !a.canonicalize().map_err(|_| DropErr::BadAttachDir)?.starts_with(&croot) {
        return Err(DropErr::BadAttachDir);
    }
    vaultfs::mkdir_p(root, &rel).map_err(|_| DropErr::BadAttachDir)?;
    let cdir = dir.canonicalize().map_err(|_| DropErr::BadAttachDir)?;
    if !cdir.starts_with(&croot) || !cdir.is_dir() {
        return Err(DropErr::BadAttachDir);
    }
    Ok((cdir, None))
}

/// S3: the dropped basename -> a name we are willing to create, or None.
/// `safe_rel` already refuses `..`, absolute paths, hidden components and NUL;
/// this adds "exactly one component" and "no control characters".
fn attach_name(p: &Path) -> Option<String> {
    let name = p.file_name()?.to_str()?;
    if name.contains('\0') || name.chars().any(|c| c.is_control()) {
        return None;
    }
    let rel = safe_rel(name)?;
    (rel.components().count() == 1 && rel.as_os_str() == name).then(|| name.to_string())
}

/// R31.4 collision: Obsidian appends ` <n>` to the STEM, keeping the extension
/// (recon: `Pasted image ... .png` -> `... 1.png` -> `... 2.png`). Never an
/// overwrite (S5): these are only CANDIDATES — vaultfs::import_move commits
/// with renameat2(RENAME_NOREPLACE), so a taken name is skipped by the kernel,
/// never by an exists() test.
fn cand_names(name: &str) -> impl Iterator<Item = String> {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    let name = name.to_string();
    (0..1000).map(move |n| if n == 0 { name.clone() } else { format!("{stem} {n}{ext}") })
}

/// R31 THE function. MOVES every droppable image into the vault's attachment
/// folder (osdrop, operator 2026-10-08: "move the file to the vault"), COPIES a
/// PDF (pdfdrop: stock copies it; drop_rule) and
/// returns the markdown to insert. Never symlinks, never overwrites, and a
/// refused file is never touched. The caller inserts the text and teaches the
/// index the new images (R29.11: the index is what both renderers resolve
/// against, so a moved file that is not in the index would not paint).
fn attach_drop(root: &Path, note: &str, paths: &[PathBuf]) -> Result<Attached, DropErr> {
    if paths.is_empty() {
        return Err(DropErr::Empty);
    }
    if note.is_empty() || note_path_in(root, note, false).is_none() {
        return Err(DropErr::NoNote);
    }
    let (dir, notice) = attach_dir(root)?;
    let croot = root.canonicalize().map_err(|_| DropErr::BadAttachDir)?;
    let rel_path = dir.strip_prefix(&croot).map_err(|_| DropErr::BadAttachDir)?.to_path_buf();
    let rel_dir = vaultfs::rel_slash(&rel_path);
    // audit #6: every create/rename/unlink below is relative to this dir fd
    let vfs = vaultfs::Vault::open(root).map_err(|_| DropErr::BadAttachDir)?;
    let mut out = Attached::default();
    out.refused.extend(notice);
    let mut links: Vec<String> = Vec::new();
    for p in paths {
        let shown = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| p.display().to_string());
        match attach_one(&vfs, &rel_path, p) {
            Ok((name, kept)) => {
                links.push(format!("![[{name}]]"));
                out.copied.push(if rel_dir.is_empty() { name.clone() } else { format!("{rel_dir}/{name}") });
                if let Some(why) = kept {
                    out.kept.push(format!("{shown}: copied, the original could not be removed ({why})"));
                }
            }
            Err(r) => out.refused.push(r.say(&shown)),
        }
    }
    out.text = links.join("\n");
    Ok(out)
}

/// one dropped path -> (the name it got in the attachment folder, Some(why) when
/// the source had to stay where it was)
fn attach_one(vfs: &vaultfs::Vault, dir: &Path, p: &Path) -> Result<(String, Option<String>), Refused> {
    let raw = p.to_string_lossy();
    // R31.8 / R29.10: a browser drag delivers a URL, never a file. Downloading
    // it would be a network fetch caused by a note, which is forbidden — and
    // the refusal says exactly that instead of "could not be found".
    if raw.contains("://") || raw.starts_with("http:") || raw.starts_with("https:") || raw.starts_with("data:") {
        return Err(Refused::Remote);
    }
    let name = attach_name(p).ok_or(Refused::BadName)?;
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let Some((cap, magic, keep_src)) = drop_rule(&ext) else {
        return Err(Refused::BadExt(ext));
    };
    // S1: symlink_metadata, so a symlinked source is REFUSED and not followed
    let m = fs::symlink_metadata(p).map_err(|_| Refused::NotAFile)?;
    if m.is_symlink() {
        return Err(Refused::Symlink);
    }
    if !m.is_file() {
        return Err(Refused::NotAFile);
    }
    if m.len() > cap {
        return Err(Refused::TooBig(m.len(), cap));
    }
    let src = p.canonicalize().map_err(|_| Refused::NotAFile)?;
    if !fs::symlink_metadata(&src).map(|m| m.is_file()).unwrap_or(false) {
        return Err(Refused::NotAFile);
    }
    // S1 again, by fd, S5 and CAP: vaultfs re-checks the opened source and
    // commits with NOREPLACE; every Err leaves the source untouched.
    use vaultfs::ImportErr as E;
    let im = vfs.import_move(&src, dir, &mut cand_names(&name), cap, magic, keep_src).map_err(|e| match e {
        // R31.12: the sandbox only grants READ on the drop-source folders, so
        // EACCES here is the expected answer for a file anywhere else. Say
        // THAT, not "os error 13" — a refusal that misdescribes its cause is
        // the bug trap (g) is about.
        E::OpenSrc(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Refused::Unreadable,
        E::OpenSrc(e) | E::Io(e) => Refused::Io(e.to_string()),
        E::NotRegular => Refused::NotAFile,
        E::TooBig(n) => Refused::TooBig(n, cap),
        E::BadMagic => Refused::BadMagic(ext.clone()),
        E::Changed => Refused::Io("the file changed while it was being moved".into()),
        E::NoFreeName => Refused::NoFreeName,
    })?;
    eprintln!("[osdrop] {} -> {} ({}, source {:?})", src.display(), im.name, im.how, im.src);
    Ok((im.name, match im.src {
        vaultfs::SrcFate::Removed | vaultfs::SrcFate::Copied => None,
        vaultfs::SrcFate::Kept(why) => Some(why),
    }))
}

/* R31 THE WRAPPER — 7 statements, no behaviour. An OS drop is delivered by
   wry/GTK to Rust and re-emitted by Tauri itself as `tauri://drag-drop`
   (tauri-2.11.5 manager/webview.rs:722), so the DOM never sees a DataTransfer
   with files and there is nothing to intercept in JS: ui/main.js listens for
   that event and calls this command. `async` so a 32 MB copy runs on the
   async runtime instead of the event loop (rule of order: no lag the user can
   feel). The index learns the copied images here because BOTH renderers
   resolve `![[x.png]]` against `Index::images()` (R29.11) — a file copied but
   not indexed would not paint.
   #280: the page no longer names the paths. The native drop transport (xdnd.rs) stored them
   under a one-shot ticket (dropticket.rs) and the page only got that ticket + the display
   names; this command takes the ticket and consumes it (attach_ticket). A raw path, an
   unknown, reused, expired or other-window ticket is refused before anything is touched. */
#[tauri::command]
async fn attach_files(
    win: tauri::Window,
    v: State<'_, Vault>,
    note: String,
    ticket: String,
    otel: Option<perf::Ctx>,
) -> Result<Attached, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    let a = span_timed!(otel => "attach_files", attach_ticket(&root, &note, win.label(), &ticket), serde_json::json!({}))?;
    index_attached(&v, &a);
    Ok(a)
}

/// #280 THE gate in front of attach_drop for a drop: the paths come from the ticket the
/// native drop minted, never from the caller. The ticket is consumed first (single use,
/// whatever happens next); an Err here has moved, copied and created nothing.
fn attach_ticket(root: &Path, note: &str, win: &str, ticket: &str) -> Result<Attached, String> {
    let paths = dropticket::take(win, ticket).map_err(|e| {
        eprintln!("[osdrop] attach_files refused: {e:?}");
        e.say()
    })?;
    attach_drop(root, note, &paths).map_err(|e| e.say())
}

/// R29.11: both renderers resolve ![[x.png]] against the index, so it learns what landed
fn index_attached(v: &Vault, a: &Attached) {
    let mut ix = v.index.lock().unwrap();
    for rel in &a.copied {
        ix.add_image(rel);
    }
}

/* #280 R31.7 "Insert attachment" (the typed path, the keyboard road for people and probes
   with no pointer) names its path in the PAGE, so it cannot be told apart from a script
   calling it. It is therefore no drop and gets no ticket: the user confirms the exact path
   in a NATIVE dialog (consent::Kind::Attach, default answer Cancel) before attach_drop
   runs; every rule after that is the drop's. No dialog = nothing attached (fail closed). */
#[tauri::command]
async fn attach_typed(win: tauri::Window, v: State<'_, Vault>, note: String, path: String) -> Result<Attached, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    if path.trim().is_empty() {
        return Err(DropErr::Empty.say());
    }
    let slot = consent::admit()?;
    if !consent::ask(slot, win, consent::Kind::Attach, consent::attach_question(&path, &note)).await? {
        return Err("attach cancelled".into());
    }
    let a = attach_drop(&root, &note, &[PathBuf::from(&path)]).map_err(|e| e.say())?;
    index_attached(&v, &a);
    Ok(a)
}

/* gh-paste (#19) THE WRAPPER — the clipboard twin of attach_files. The editor's
   paste handler (ui/main.js attachPaste) hands over the clipboard File's bytes
   (base64: the IPC is JSON) and the webview's local clock; every rule lives
   in pasteimg::paste_into. The base64 length is capped BEFORE decoding, and the
   index learns the image so both renderers resolve the embed on first paint. */
#[tauri::command]
async fn paste_image(
    v: State<'_, Vault>,
    note: String,
    mime: String,
    data: String,
    tm: datefmt::Tm,
) -> Result<pasteimg::Pasted, String> {
    span_timed!("paste_image", (|| {
        let root = cur_vault(&v).ok_or("no vault open")?;
        if data.len() as u64 > pasteimg::MAX_PASTE_BYTES / 3 * 4 + 8 {
            return Err(pasteimg::PasteErr::TooBig(data.len() as u64 / 4 * 3).say());
        }
        let bytes = vaultfs::b64_decode(&data).ok_or("the clipboard image is not valid base64")?;
        let st = pasteimg::stamp(&tm).map_err(|e| e.say())?;
        let (cfg, md) = pasteimg::app_cfg(&root);
        let imgs: Vec<String> = v.index.lock().unwrap().images().to_vec();
        let taken = |n: &str| imgs.iter().any(|p| p.rsplit('/').next() == Some(n));
        let p = pasteimg::paste_into(&root, &note, &mime, &bytes, &st, &cfg, md, &taken).map_err(|e| e.say())?;
        eprintln!("[paste] {} bytes -> {}", bytes.len(), p.path);
        v.index.lock().unwrap().add_image(&p.path);
        Ok(p)
    })(), serde_json::json!({"b64": data.len()}))
}

/* #116 Audio recorder — the IPC half of audiorec.rs. audio_token hands the
   per-page-load secret to its FIRST caller (the core recorder in ui/main.js, at
   boot, before any plugin script); audio_rec_start / audio_rec_stop need it.
   #136: the capture itself runs in the hidden recorder webview `rec-<window>`
   (ui/recorder.html, audiorec.rs "EXCLUSIVE MIC"): the app window's gate denies
   every capture request, so a plugin of the app page never receives a stream.
     app window                         recorder webview (rec-<label>)
     audio_rec_start(token) ─ builds ─> audio_rec_go       (gate connected + armed)
            <──── ok / "<Error>: msg" ─ audio_rec_started  (getUserMedia + MediaRecorder)
     audio_rec_stop(token, note, tm) ─> audio_rec_started returns (= stop)
            <──────── base64 webm ───── audio_rec_data
     -> mic off + webview destroyed -> save (audio_save rules) -> the embed
   The recorder-side commands answer only a webview whose label is rec-<parent>
   while <parent> has a session; a label is the webview's, not the caller's choice. */
#[tauri::command]
fn audio_token(win: tauri::WebviewWindow) -> Result<String, String> {
    audiorec::token(win.label())
}

/// how long the app window waits for its recorder page: to start, and for the data after a stop
const REC_START_WAIT: std::time::Duration = std::time::Duration::from_secs(15);
const REC_DATA_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// the recorder webview of app window `parent`: microphone off, webview gone, session dropped
fn rec_close(app: &tauri::AppHandle, parent: &str) {
    use tauri::Manager;
    audiorec::sess_drop(parent);
    if audiorec::indicator_on(parent) {
        match app.get_webview_window(parent) {
            Some(w) => rec_indicator(&w, false),
            None => {
                audiorec::indicator_set(parent, false);
            }
        }
    }
    if let Some(rw) = app.get_webview_window(&audiorec::rec_label(parent)) {
        let _ = audiorec::mic_off(&rw); // reason: the webview is destroyed next either way
        audiorec::rec_offscreen_drop(&rw);
        if let Err(e) = rw.destroy() {
            eprintln!("[audiorec] recorder webview not closed: {e}");
        }
    }
}

/* #295 (audit F-8) the recording indicator the page cannot hide: while app window <label>
   records, its NATIVE window title starts with audiorec::REC_MARK ("● Recording — "). Chosen over
   a tray icon / desktop notification because the app has neither (no tray-icon feature, no
   notification plugin: adding one = a new dependency), while the title is what the window manager,
   the taskbar and the window switcher show on both platforms and is set from Rust here.
   - Linux (GTK): a notify::title handler on the GtkWindow re-applies the mark on EVERY title change,
     synchronously, so the page's own setTitle (pushTitle, or a plugin's) cannot drop it; removed
     with the mark when the recording ends (rec_close).
   - macOS / other: no title-change hook in our code, so a thread re-applies the mark every
     audiorec::REC_MARK_TICK while the recording lasts; macOS also shows its own system
     microphone-in-use indicator (menu bar), which no app code can hide. */
#[cfg(target_os = "linux")]
thread_local! {
    static REC_TITLE_HOOK: std::cell::RefCell<std::collections::HashMap<String, gtk::glib::SignalHandlerId>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

#[cfg(target_os = "linux")]
fn rec_indicator(win: &tauri::WebviewWindow, on: bool) {
    audiorec::indicator_set(win.label(), on);
    let w2 = win.clone();
    let r = win.run_on_main_thread(move || {
        use gtk::glib::prelude::ObjectExt;
        use gtk::prelude::GtkWindowExt;
        let Ok(gw) = w2.gtk_window() else {
            eprintln!("[audiorec] indicator: no GTK window for {}", w2.label());
            return;
        };
        // devaccess: both marks in one fixed order (audiorec::title_with), so this hook and the
        // camera hook (audiorec::cam_hook) always aim at the same title
        let lab = w2.label().to_string();
        let fix = move |gw: &gtk::ApplicationWindow, on: bool| {
            let cur = gw.title().map(|t| t.to_string()).unwrap_or_default();
            if let Some(t) = audiorec::title_with(&cur, on, audiorec::cam_on(&lab)) {
                gw.set_title(&t);
            }
        };
        let label = w2.label().to_string();
        REC_TITLE_HOOK.with(|h| {
            let mut h = h.borrow_mut();
            if let Some(id) = h.remove(&label) {
                gw.disconnect(id);
            }
            fix(&gw, on);
            if on {
                let id = gw.connect_notify_local(Some("title"), move |gw, _| fix(gw, true));
                h.insert(label, id);
            }
        });
        eprintln!("[audiorec] indicator {}: {}", w2.label(), if on { "on" } else { "off" });
    });
    if let Err(e) = r {
        eprintln!("[audiorec] indicator not applied: {e}");
    }
}

#[cfg(not(target_os = "linux"))]
fn rec_indicator(win: &tauri::WebviewWindow, on: bool) {
    let gen = audiorec::indicator_set(win.label(), on);
    let fix = |w: &tauri::WebviewWindow, on: bool| {
        if let Ok(cur) = w.title() {
            if let Some(t) = audiorec::title_with(&cur, on, audiorec::cam_on(w.label())) {
                let _ = w.set_title(&t); // reason: a window being destroyed takes its title with it
            }
        }
    };
    fix(win, on);
    if let Some(gen) = gen {
        let w = win.clone();
        std::thread::spawn(move || {
            while audiorec::indicator_live(w.label(), gen) {
                fix(&w, true);
                std::thread::sleep(audiorec::REC_MARK_TICK);
            }
            // a re-apply that raced the off: take the mark down again (unless a new recording runs)
            if !audiorec::indicator_on(w.label()) {
                fix(&w, false);
            }
        });
    }
    eprintln!("[audiorec] indicator {}: {}", win.label(), if on { "on" } else { "off" });
}

/// block (off the async runtime) on a hand-off from the recorder page
async fn rec_recv<T: Send + 'static>(rx: std::sync::mpsc::Receiver<T>, wait: std::time::Duration) -> Option<T> {
    tauri::async_runtime::spawn_blocking(move || rx.recv_timeout(wait).ok()).await.ok().flatten()
}

/// start a recording: a fresh recorder webview, armed for ONE audio-only request; Ok once it records,
/// Err("<DOMException name>: <message>") when it could not (the webview is closed again)
#[tauri::command]
async fn audio_rec_start(app: tauri::AppHandle, win: tauri::WebviewWindow, token: String) -> Result<(), String> {
    use tauri::Manager;
    let parent = win.label().to_string();
    audiorec::authorized(&parent, &token)?;
    if audiorec::is_rec(&parent) {
        return Err("SecurityError: not an app window".into());
    }
    /* #295 (audit F-8): the decision is NATIVE. Settings › Security › Microphone off (or lockdown)
       refuses before any dialog; otherwise EVERY start asks the user in the native consent
       (Record / Cancel, default Cancel) and only Record mints the one-shot grant that
       audiorec::start_check consumes below. A page script driving the core recorder gets the
       dialog, never a silent recording. */
    security::mic_check(security::mic_effective(&cfg_value())).inspect_err(|e| eprintln!("[audiorec] start refused: {e}"))?;
    /* #295 follow-up: Microphone = always allow (app-wide, set only through the native Security
       confirm) skips THIS question and nothing else: the token above, the setting re-read by
       start_check below and the native recording indicator (rec_indicator after the recorder
       runs) apply to every start alike. Lockdown has already turned it into off above. */
    if security::mic_asks(security::mic_effective(&cfg_value())) {
        let vault = cur_vault(&app.state::<Vault>()).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let slot = consent::admit()?;
        if !consent::ask(slot, win.as_ref().window(), consent::Kind::Mic, consent::mic_question(&vault)).await? {
            eprintln!("[audiorec] start: cancelled in the native consent, nothing started");
            return Err(audiorec::NO_GRANT.into());
        }
    } else {
        eprintln!("[audiorec] start: Microphone = always allow, no per-start consent (token, setting and the recording indicator still apply)");
    }
    audiorec::grant(&parent, std::time::Instant::now());
    // the setting is read AGAIN after the dialog (turned off / lockdown meanwhile = refused);
    // the grant is consumed here, whatever the outcome
    audiorec::start_check(&parent, &token, security::mic_check(security::mic_effective(&cfg_value())), std::time::Instant::now())?;
    rec_close(&app, &parent);
    let (gtx, grx) = std::sync::mpsc::channel();
    let (stx, srx) = std::sync::mpsc::channel();
    let (ptx, prx) = std::sync::mpsc::channel();
    audiorec::sess_put(&parent, audiorec::Sess { gated: Some(grx), ready: false, started: Some(stx), stop_tx: Some(ptx), stop_rx: Some(prx), data: None });
    audiorec::arm(&parent, &token, std::time::Instant::now())?;
    let b = tauri::WebviewWindowBuilder::new(&app, audiorec::rec_label(&parent), tauri::WebviewUrl::App("recorder.html".into()))
        .title("audio capture")
        .focused(false)
        .skip_taskbar(true)
        .decorations(false)
        .inner_size(1.0, 1.0);
    // 06-W6-3: no download, ever. Without a handler WebView2 saves any `<a download>` / blob into
    // %USERPROFILE%\Downloads with no consent and no vault rule (and there is no OS sandbox
    // backstop on Windows); false on Requested cancels it.
    #[cfg(windows)]
    let b = b.on_download(|_, _| false);
    #[cfg(not(target_os = "macos"))]
    let b = b.visible(false);
    // macOS: WKWebView never answers getUserMedia from a page in a hidden window, and there is no
    // GTK box to embed it in (rec_offscreen is a no-op), so the recorder is a visible 1x1
    // borderless, unfocused, always-on-top window in the screen corner
    #[cfg(target_os = "macos")]
    let b = b.visible(true).position(0.0, 0.0).always_on_top(true).shadow(false).resizable(false);
    let built = b.build();
    let rw = match built {
        Ok(w) => w,
        Err(e) => {
            rec_close(&app, &parent);
            return Err(format!("NotReadableError: the recorder could not start ({e})"));
        }
    };
    audiorec::rec_offscreen(&rw, &win);
    let lbl = rw.label().to_string();
    let done = move || {
        eprintln!("[audiorec] {lbl}: gate connected");
        let _ = gtx.send(()); // reason: a recorder page that is already gone needs no signal
    };
    // 09-F1: on Windows the recorder page starts only once the WebView2 permission gate is in
    #[cfg(windows)]
    let done = {
        let rw2 = rw.clone();
        move || wv2perm::install_then(&rw2, done)
    };
    audiorec::install_then(&rw, done);
    match rec_recv(srx, REC_START_WAIT).await {
        Some(Ok(())) => {
            eprintln!("[audiorec] recording in {}", rw.label());
            rec_indicator(&win, true);
            Ok(())
        }
        r => {
            eprintln!("[audiorec] recorder start failed: {r:?}");
            rec_close(&app, &parent);
            Err(match r {
                Some(Err(e)) => e,
                _ => "NotReadableError: the recorder did not start".into(),
            })
        }
    }
}

/// recorder page: wait until this webview's gate is connected (then its getUserMedia meets the gate)
#[tauri::command]
async fn audio_rec_go(win: tauri::WebviewWindow) -> Result<(), String> {
    let parent = audiorec::parent_of(win.label()).ok_or("not allowed")?.to_string();
    // a reload of the recorder page (recorder.js: media capture turned on after its first load) asks again
    let rx = audiorec::with_sess(&parent, |s| s.map(|s| (s.gated.take(), s.ready))).ok_or("not allowed")?;
    eprintln!("[audiorec] {}: page up, waiting for the gate", win.label());
    match rx {
        (_, true) => Ok(()),
        (Some(rx), false) => {
            rec_recv(rx, REC_START_WAIT).await.ok_or_else(|| "the microphone gate is not ready".to_string())?;
            audiorec::with_sess(&parent, |s| {
                if let Some(s) = s {
                    s.ready = true;
                }
            });
            eprintln!("[audiorec] {}: gate ready", win.label());
            Ok(())
        }
        (None, false) => Err("not allowed".into()),
    }
}

/// recorder page: a step of its start (the box log shows where a start stopped)
#[tauri::command]
fn audio_rec_log(win: tauri::WebviewWindow, m: String) -> Result<(), String> {
    audiorec::parent_of(win.label()).ok_or("not allowed")?;
    eprintln!("[audiorec] {}: page {}", win.label(), m.chars().take(160).collect::<String>());
    Ok(())
}

/// recorder page: its start outcome; on ok this returns only when the app window stops the recording
#[tauri::command]
async fn audio_rec_started(win: tauri::WebviewWindow, ok: bool, err: String) -> Result<(), String> {
    let parent = audiorec::parent_of(win.label()).ok_or("not allowed")?.to_string();
    let (tx, stop) = audiorec::with_sess(&parent, |s| s.map(|s| (s.started.take(), s.stop_rx.take()))).ok_or("not allowed")?;
    let tx = tx.ok_or("not allowed")?;
    eprintln!("[audiorec] {}: started ok={ok} {}", win.label(), err.chars().take(120).collect::<String>());
    let _ = tx.send(if ok { Ok(()) } else { Err(err.chars().take(300).collect()) }); // reason: a start that gave up already closes this webview
    if ok {
        if let Some(rx) = stop {
            // no cap: a recording lasts until the user stops it (the app window closing drops the session)
            let _ = tauri::async_runtime::spawn_blocking(move || rx.recv()).await;
        }
    }
    Ok(())
}

/// recorder page: the finished recording (base64 webm, "" = nothing recorded)
#[tauri::command]
fn audio_rec_data(win: tauri::WebviewWindow, data: String) -> Result<(), String> {
    let parent = audiorec::parent_of(win.label()).ok_or("not allowed")?.to_string();
    let tx = audiorec::with_sess(&parent, |s| s.and_then(|s| s.data.take())).ok_or("not allowed")?;
    eprintln!("[audiorec] {}: data {} b64 bytes", win.label(), data.len());
    tx.send(data).map_err(|_| "the recording was not taken".to_string())
}

/// stop the recording of this app window: the recorder page hands its data over, its webview is
/// closed (microphone off), the recording -> `Recording <ts>.webm` in the attachment folder of `note`
/// ("" = no note open) and its embed; None = nothing was recorded
#[tauri::command]
async fn audio_rec_stop(app: tauri::AppHandle, win: tauri::WebviewWindow, token: String, note: String, tm: datefmt::Tm) -> Result<Option<pasteimg::Pasted>, String> {
    use tauri::Manager;
    let parent = win.label().to_string();
    audiorec::authorized(&parent, &token)?;
    let (dtx, drx) = std::sync::mpsc::channel();
    let stop = audiorec::with_sess(&parent, |s| s.and_then(|s| {
        s.data = Some(dtx);
        s.stop_tx.take()
    }));
    let data = match stop {
        Some(stop) => {
            let _ = stop.send(()); // reason: a recorder page that already ended still sends its data
            rec_recv(drx, REC_DATA_WAIT).await
        }
        None => None,
    };
    rec_close(&app, &parent);
    let data = data.ok_or("the recorder sent no data")?;
    if data.is_empty() {
        return Ok(None);
    }
    let v = app.state::<Vault>();
    audio_save(&v, &note, &data, &tm).map(Some)
}

/// the recording (base64 webm) -> `Recording <ts>.webm` in the attachment folder of `note`
fn audio_save(v: &Vault, note: &str, data: &str, tm: &datefmt::Tm) -> Result<pasteimg::Pasted, String> {
    span_timed!("audio_save", (|| {
        let root = cur_vault(v).ok_or("no vault open")?;
        if data.len() as u64 > audiorec::MAX_REC_BYTES / 3 * 4 + 8 {
            return Err(format!("the recording is over the {} MB limit", audiorec::MAX_REC_BYTES / 1048576));
        }
        let bytes = vaultfs::b64_decode(data).ok_or("the recording is not valid base64")?;
        let st = pasteimg::stamp(tm).map_err(|e| e.say())?;
        let (cfg, md) = pasteimg::app_cfg(&root);
        let mut media: Vec<String> = v.index.lock().unwrap().images().to_vec();
        // the audio / video files too (codeant M4 on #124): a `Recording <ts>.webm` in ANOTHER folder makes
        // the bare-name embed ambiguous, so its name counts as taken (write_into then picks ` 1`, ` 2`, ...)
        media.extend(canvasfs::media(&root));
        let taken = |n: &str| media.iter().any(|p| p.rsplit('/').next() == Some(n));
        let n = bytes.len();
        let p = audiorec::save_owned(&root, Some(note), bytes, &st, &cfg, md, &taken)?;
        eprintln!("[audiorec] {} bytes -> {}", n, p.path);
        // audio files join the index with the ![[x.webm]] embed (#116); the image list stays images/pdf
        Ok(p)
    })(), serde_json::json!({"b64": data.len()}))
}

/// S5: read the file `p` off disk, None when it is oversized (never part of
/// the vault). #250: through vaultfs with `p`'s directory as the root — the
/// leaf is opened O_NOFOLLOW|O_NONBLOCK, must be a regular file by fstat on
/// that fd, and the cap is checked on the fd. Vault callers use
/// `read_capped_in(root, rel)`, which also walks every parent no-follow.
fn read_capped(p: &Path) -> Option<String> {
    read_capped_in(p.parent()?, Path::new(p.file_name()?))
}

/// #250: the vault file `rel` (note or config) through `vaultfs::read_string`
/// with MAX_NOTE_BYTES on the opened fd. None: absent, refused (a symlink at
/// any component, FIFO, device, directory), over the cap, or not UTF-8.
fn read_capped_in(root: &Path, rel: &Path) -> Option<String> {
    match vaultfs::read_string(root, rel, index::MAX_NOTE_BYTES) {
        Ok(s) => Some(s),
        Err(e) => {
            if e.kind() == std::io::ErrorKind::FileTooLarge {
                index::warn_oversized(&root.join(rel));
            }
            None
        }
    }
}

/// #250 (audit F-3): a `.obsidian/*.json` (or other vault config file) for
/// READING: vaultfs fd read, vaultfs::CFG_MAX on the fd. None = absent,
/// refused or unreadable, which every caller treats as "the default".
fn vcfg_read(root: &Path, rel: &str) -> Option<String> {
    vaultfs::read_string(root, Path::new(rel), vaultfs::CFG_MAX).ok()
}

/// #250: the same for a read-MODIFY-WRITE. Absent = "" (the first write
/// creates it); anything else that cannot be read (a symlinked or
/// non-regular leaf or parent, over the cap, not UTF-8) is an Err, so the
/// merge never overwrites a file it could not read.
fn vcfg_read_rmw(root: &Path, rel: &str) -> Result<String, String> {
    match vaultfs::read_string(root, Path::new(rel), vaultfs::CFG_MAX) {
        Ok(s) => Ok(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("{rel}: {e} — refusing to overwrite it")),
    }
}

// folder tree for the sidebar. vaultfs::walk_real_dirs never descends a
// symlinked directory (audit #9): a `loop -> .` link or a link out of the
// vault is simply not a folder here, same boundary as the note index.
fn list_folders_in(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    vaultfs::walk_real_dirs(root, root, &mut out);
    out.sort();
    out
}

#[tauri::command]
fn list_folders(v: State<Vault>) -> Vec<String> {
    span_timed!("list_folders", {
        let Some(root) = cur_vault(&v) else { return vec![] };
        list_folders_in(&root)
    })
}

#[tauri::command]
fn create_dir(v: State<Vault>, name: String) -> Result<(), String> {
    span_timed!("create_dir", {
        let root = cur_vault(&v).ok_or("no vault open")?;
        let rel = safe_rel(&name).ok_or("invalid folder name")?;
        // perf-index: an empty dir holds no notes -> index unchanged.
        // S2 / audit #6: mkdirat per component from the vault dir fd, O_NOFOLLOW
        // at every step, so it never crosses a symlinked dir
        vaultfs::mkdir_p(&root, &rel).map_err(|_| "outside vault".to_string())
    })
}

#[tauri::command]
fn list_notes(v: State<Vault>, otel: Option<perf::Ctx>) -> Vec<String> {
    span_timed!(otel => "list_notes", cur_notes(&v))
}

/// R29.6/R29.7: the same image list the Rust renderer resolves against, handed
/// to live preview. ONE source of truth for "does this embed resolve?", so the
/// two engines cannot disagree about a name (the `extlink` phase exists because
/// they disagreed once before).
#[tauri::command]
fn list_images(v: State<Vault>, otel: Option<perf::Ctx>) -> Vec<String> {
    span_timed!(otel => "list_images", v.index.lock().unwrap().images().to_vec())
}

/// The quick switcher's file rows (FR-TYPES-11): every regular file of the vault
/// that is neither a note ("x.md") nor a canvas (the switcher lists those
/// already) — "Up.MD", "Data.base", "pic.png", "notes.txt" — vault paths, sorted.
/// Dot entries are skipped, symlinks are never listed or followed, the walk is
/// bounded (QS_FILES_MAX). Picking one opens its view, if the app has one.
#[tauri::command]
fn qs_files(v: State<Vault>) -> Vec<String> {
    cur_vault(&v).map(|r| qs_files_in(&r)).unwrap_or_default()
}

const QS_FILES_MAX: usize = 20_000;
fn qs_files_in(root: &Path) -> Vec<String> {
    // read250: the walk goes through vaultfs (O_NOFOLLOW from the root fd, entries typed by fstatat:
    // a symlink is neither dir nor file), never a path-based read_dir
    let mut out = Vec::new();
    vaultfs::walk_tree(root, vaultfs::MAX_WALK_DEPTH, |e, _| {
        if out.len() >= QS_FILES_MAX {
            return false;
        }
        let Some(n) = e.name.to_str() else { return false };   // FR-TYPES-16: not UTF-8 = never offered
        if n.starts_with('.') {
            return false;
        }
        let Some(ft) = e.ft else { return false };
        if ft.is_dir() {
            return true;
        }
        if ft.is_file() && !n.ends_with(".md") && !n.to_ascii_lowercase().ends_with(".canvas") {
            if e.rel.to_str().is_some() {
                out.push(vaultfs::rel_slash(&e.rel)); // '/'-separated on Windows too (no-op on unix)
            }
        }
        false
    });
    out.sort();
    out
}

/// canvas-core: the Canvas core plugin's file I/O (canvasfs.rs) — `.canvas`
/// files only, vault-confined, and NOT gated on plugin trust: Canvas is an
/// app feature, so it works in restricted mode like notes do.
#[tauri::command]
fn canvas_io(v: State<Vault>, op: String, path: Option<String>, data: Option<String>, otel: Option<perf::Ctx>) -> Result<serde_json::Value, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    // File recovery (FR-TYPES-12): a .canvas has history like a note — opening it is
    // its baseline (the canvas view calls filehist_opened), an app write is an own save
    // (captured BEFORE + AFTER, as notes). canvas_io "read" is NOT a baseline: the link
    // graph and embeds read every canvas without the user opening it.
    let hrel = path.as_deref().filter(|p| p.to_ascii_lowercase().ends_with(".canvas")).map(PathBuf::from);
    if let (Some(rel), "write") = (&hrel, op.as_str()) {
        FILEHIST.pre_write(&root, &hist_locate, rel);
    }
    let r = span_timed!(otel => "canvas_io", canvasfs::op(&root, &op, path.as_deref().unwrap_or(""), data.as_deref()));
    match (&hrel, op.as_str(), &r) {
        (Some(rel), "write", Ok(_)) => FILEHIST.own_save(&root, &hist_locate, rel),
        _ => {}
    }
    // issue #31: a canvas renamed / moved takes its bookmarks along (stock FINDINGS rename); a trash
    // (delete) leaves them, stale, as stock does (D5)
    if let (true, Ok(_), Some(from), Some(to)) = (op == "rename", &r, path.as_deref(), data.as_deref()) {
        rename_bookmark_path_in(&root, from, to);
    }
    r
}


/// goal excal-core: the Excalidraw core plugin's file I/O for plain `.excalidraw` drawings
/// (canvasfs::excal_op) — `.excalidraw` leaves only, vault-confined, read / write-existing /
/// create-new; NOT gated on plugin trust (an app feature, same class as canvas_io).
/// `.excalidraw.md` drawings are notes: read_note / write_note.
#[tauri::command]
fn excal_io(v: State<Vault>, op: String, path: Option<String>, data: Option<String>) -> Result<serde_json::Value, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    canvasfs::excal_op(&root, &op, path.as_deref().unwrap_or(""), data.as_deref())
}
/// goal excal-core: is "Allow network access" on for the open vault? Only the app-side grant
/// (excalnet::granted, bound to the folder's identity) counts; no vault file is read.
#[tauri::command]
fn excal_net_get(v: State<Vault>) -> Result<bool, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    Ok(excalnet::granted(&cfg_value(), &plugins::trust_key(&root)))
}

/// goal excal-core: the ONE writer of the grant. on = true asks the native question first
/// (consent::Kind::ExcalNet; Keep offline / closed / any failure = nothing written, Ok(false));
/// on = false clears it without asking. Returns the grant as it is afterwards.
#[tauri::command]
async fn excal_net_set(win: tauri::Window, v: State<'_, Vault>, on: bool) -> Result<bool, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    let key = plugins::trust_key(&root);
    if !on {
        cfg_update(&[excalnet::op(&key, false)?]);
        eprintln!("[excalidraw] network access off");
        return Ok(false);
    }
    if excalnet::granted(&cfg_value(), &key) {
        return Ok(true);
    }
    let op = excalnet::op(&key, true)?; // no identity: refused before anything is asked
    let slot = consent::admit()?;
    if !consent::ask(slot, win, consent::Kind::ExcalNet, consent::excal_net_question(&key.path)).await? {
        return Ok(false);
    }
    cfg_update(&[op]);
    eprintln!("[excalidraw] network access on");
    Ok(excalnet::granted(&cfg_value(), &key))
}
/// canvas_attach (canvasfs::attach): a NEW png/jpg/jpeg/gif/webp file in the
/// vault from base64 bytes — export as image, pasted images. Vault-confined,
/// create-new only, NOT gated on plugin trust (same class as canvas_io).
#[tauri::command]
fn canvas_attach(v: State<Vault>, path: String, data_b64: String, otel: Option<perf::Ctx>) -> Result<String, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    span_timed!(otel => "canvas_attach", canvasfs::attach(&root, &path, &data_b64))
}

#[tauri::command]
fn read_note(v: State<Vault>, name: String, otel: Option<perf::Ctx>) -> String {
    span_timed!(otel =>
        "read_note",
        cur_vault(&v)
            .zip(note_rel(&name))
            .and_then(|(root, rel)| read_capped_in(&root, &rel))
            .unwrap_or_default()
    )
}

// F1 (dataloss-audit): the Result is the product. A save that did not land
// MUST reach the UI — a swallowed ENOSPC/EROFS costs every edit of a session.
/* #128: OFF the main thread. A sync command runs on the GTK main thread — the
   thread that also dispatches input to the webview — and a save is O(note):
   fsync + an Index::upsert that reparses the whole note (5000 lines: p95 30 ms).
   A checkbox click landing while an autosave was in flight queued behind it
   (task_toggle queue_ms p95 32 ms, max 47). Now the body runs on the blocking
   pool. Ordering is unchanged: the UI serialises a group's saves (g.saveQ) and
   awaits each result, the quit flush awaits every write in flight, the vault
   root is a OnceLock (a switch is refused) and the index mutex is taken before
   the bytes go down, exactly as before. */
#[tauri::command]
async fn write_note(app: tauri::AppHandle, name: String, content: String, expect: Option<String>, otel: Option<perf::Ctx>) -> Result<WriteRes, String> {
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || {
        let v = app.state::<Vault>();
        let bytes = content.len();
        span_timed!(otel => "write_note", write_note_inner(&v, &name, &content, expect.as_deref()), serde_json::json!({
            "bytes": bytes,
            // as-unlinked: cumulative lock waits behind an unlinked-mentions scan
            "unlinked_waits": UNLINKED_WAITS.load(std::sync::atomic::Ordering::SeqCst),
            "unlinked_wait_us": UNLINKED_WAIT_US.load(std::sync::atomic::Ordering::SeqCst)
        })).map(|stamp| write_res(stamp, &content))
    })
    .await
    .map_err(|e| format!("write_note: {e}"))?
}

/* pf-save: the R11.3 save check used to read the WHOLE note back over IPC before
   every autosave (read_note: n bytes to the UI + two LF normalisations + a
   compare), only to learn that the disk still held the bytes this tab wrote.
   write_note now returns the file's stamp (note_stamp: inode/size/mtime/ctime)
   and takes it back as `expect`: under the index lock, a disk that still has
   that stamp is written straight away (O(1) check); any other disk refuses with
   STALE and the UI takes the full read + merge path, exactly as before. */
const STALE: &str = "stale";

/* as-encode (#474): the save result = the stamp above + the UTF-8 size of the bytes that went down.
   The UI used to learn that size by TextEncoder-encoding the whole note on the main thread after
   every autosave (O(note) per save, only to publish the census [svq:n,bytes]); the backend has it
   for free: a Rust String is UTF-8 and `content.as_bytes()` is exactly what write_atomic wrote. */
#[derive(Debug, PartialEq, serde::Serialize)]
struct WriteRes {
    stamp: String,
    bytes: usize,
}

fn write_res(stamp: String, content: &str) -> WriteRes {
    WriteRes { stamp, bytes: content.len() }
}

fn note_stamp(root: &Path, name: &str) -> Option<String> {
    let frel = note_rel(name)?;
    vaultfs::Vault::open(root).and_then(|v| v.note_stamp(&frel)).ok()
}

fn write_note_inner(v: &Vault, name: &str, content: &str, expect: Option<&str>) -> Result<String, String> {
    let root = cur_vault(v).ok_or("no vault open")?;
    vault_hook("write_note:pre_lock");
    write_delay();
    // R11: lock BEFORE the write — the watcher reads+compares under this
    // lock, so it never sees our bytes on disk without them in the index
    let held = UNLINKED_HOLD.load(std::sync::atomic::Ordering::SeqCst);
    let t = std::time::Instant::now();
    let mut ix = v.index.lock().unwrap();
    if held {
        UNLINKED_WAITS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        UNLINKED_WAIT_US.fetch_add(t.elapsed().as_micros() as u64, std::sync::atomic::Ordering::SeqCst);
    }
    write_note_expect(&root, &mut ix, name, content, expect)
}

/// pf-save: write_note_in behind the optional stamp precondition; Ok = the new stamp ("" if it cannot be read)
fn write_note_expect(root: &Path, ix: &mut Index, name: &str, content: &str, expect: Option<&str>) -> Result<String, String> {
    if let Some(x) = expect {
        if note_stamp(root, name).as_deref() != Some(x) {
            return Err(STALE.into());
        }
    }
    write_note_in(root, ix, name, content)?;
    Ok(note_stamp(root, name).unwrap_or_default())
}

/* tab-dataloss test hook: OPENSIDIAN_WRITE_DELAY_MS makes every note write a SLOW
   disk (sleep before the bytes go down), so "close a dirty tab, then quit while the
   write is still in flight" is reproducible without box load. Inert unless set;
   out-of-range values are ignored (same contract as OPENSIDIAN_SAVE_MS). */
fn write_delay_ms(v: Option<&str>) -> u64 {
    v.and_then(|s| s.parse::<u64>().ok()).filter(|n| (1..=30_000).contains(n)).unwrap_or(0)
}
fn write_delay() {
    let ms = write_delay_ms(std::env::var("OPENSIDIAN_WRITE_DELAY_MS").ok().as_deref());
    if ms > 0 {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

/* F1/F3 dataloss: the pure core of a note save, so the durability and the
   error path are testable without Tauri. Every failure is RETURNED (F1) and
   the index is upserted only after the bytes are on disk (index == disk). */
fn write_note_in(root: &Path, ix: &mut Index, name: &str, content: &str) -> Result<(), String> {
    write_note_in_by(root, ix, name, content, None)
}

/// [`write_note_in`] for a writer other than the editor: `by` = `agent:<name>` for a
/// direct agent write, so File recovery records (and shows) who wrote it
pub(crate) fn write_note_in_by(root: &Path, ix: &mut Index, name: &str, content: &str, by: Option<&str>) -> Result<(), String> {
    let rel = safe_rel(name).ok_or("invalid name")?;
    let frel = note_rel(name).ok_or("invalid name")?;
    // F3 + audit #2/#4: durable replace through the vault dir fd — parents
    // made with mkdirat and walked with O_NOFOLLOW (a symlinked or swapped
    // parent is refused), a RANDOM O_EXCL sibling temp (a planted `X.md.tmp`
    // symlink is never opened), fsync, renameat in the same parent fd.
    // Failure leaves the OLD file intact.
    // File recovery: an external change still waiting for its interval is
    // snapshotted before it is overwritten (filehist.rs pre_write)
    FILEHIST.pre_write(root, &hist_locate, &frel);
    vaultfs::write_atomic(root, &frel, content.as_bytes()).map_err(|e| e.to_string())?;
    match by {
        Some(b) => FILEHIST.agent_save(root, &hist_locate, &frel, b),
        None => FILEHIST.own_save(root, &hist_locate, &frel),
    }
    // index == disk: reparse this note, patch its outgoing edges
    // (a NEW key triggers a full in-memory edge rebuild inside upsert)
    ix.upsert(&vaultfs::rel_slash(&rel), content);
    Ok(())
}

/* R28.3 + W5 + audit #2/#5: the session layout is written WHILE THE APP RUNS,
   repeatedly, under a `kill -9` that may land at any instant, so it takes the
   note path's guarantees: vault-dir-fd relative, `.obsidian` walked with
   O_NOFOLLOW (a symlinked `.obsidian` is refused, never written through), a
   RANDOM O_EXCL dot-temp (never a predictable `workspace.json.tmp` a planted
   symlink could redirect, never a `.json` a reader could pick up half-written),
   fsync, renameat, then the parent-directory fsync so the rename itself is
   DURABLE on ext4/xfs. A failure leaves the previous layout intact. */
const WS_REL: &str = ".obsidian/workspace.json";

fn write_layout_in(root: &Path, content: &str) -> Result<(), String> {
    vaultfs::write_atomic_durable(root, Path::new(WS_REL), content.as_bytes()).map_err(|e| e.to_string())
}

/// F4 dataloss: the error a create returns when the note is already there.
/// The UI matches on it to OPEN the existing note instead of clobbering it.
const EXISTS: &str = "exists";

/* F4 dataloss: creation must never replace an existing note with a stub.
   create_new(2) is the kernel's atomic exists-check, so unlike a JS-side
   `if (!notesCache.includes(n))` there is no window in which another writer
   (git checkout, sync client, the 1000ms-stale index) can land a real file
   between the check and the truncate. */
#[tauri::command]
fn create_note(v: State<Vault>, name: String, content: Option<String>, otel: Option<perf::Ctx>) -> Result<(), String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    let mut ix = v.index.lock().unwrap();
    // feedback #20: an ABSENT content is an EMPTY note, not a seeded one. The
    // default lives here as well as at ui/main.js createNote so that neither
    // side can re-mint "# name" on its own; a new note is zero bytes on disk.
    let content = content.unwrap_or_default();
    span_timed!(otel => "create_note", create_note_in(&root, &mut ix, &name, &content))
}

fn create_note_in(root: &Path, ix: &mut Index, name: &str, content: &str) -> Result<(), String> {
    create_note_in_by(root, ix, name, content, None)
}

/// [`create_note_in`] with the writer (see [`write_note_in_by`])
pub(crate) fn create_note_in_by(root: &Path, ix: &mut Index, name: &str, content: &str, by: Option<&str>) -> Result<(), String> {
    use std::io::Write;
    let rel = safe_rel(name).ok_or("invalid name")?;
    let frel = note_rel(name).ok_or("invalid name")?;
    // O_EXCL|O_NOFOLLOW relative to a parent walked without following links
    let mut f = vaultfs::Vault::open(root)
        .and_then(|v| v.create_new(&frel, true))
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists { EXISTS.to_string() } else { e.to_string() }
        })?;
    f.write_all(content.as_bytes()).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    match by {
        Some(b) => FILEHIST.agent_save(root, &hist_locate, &frel, b),
        None => FILEHIST.own_save(root, &hist_locate, &frel),
    }
    ix.upsert(&vaultfs::rel_slash(&rel), content);
    Ok(())
}


/* m5 F2 rename: fs::rename old.md -> new.md inside root. Parents created,
   overwrite refused. Wikilinks updated vault-wide after the move —
   perf-index: the rewrite runs over the in-memory index (no vault read);
   only notes whose text changed are written back. Pure-ish core for tests.

   R34: this is now the COMPOSITE of the two halves below. F2 keeps its
   one-shot semantics; the title-rename path calls move_note_in, shows the
   counted prompt, and only then calls update_links_in. */
fn rename_in(root: &Path, ix: &mut Index, old: &str, new: &str) -> Result<(), String> {
    move_note_in(root, ix, old, new)?;
    update_links_in(root, ix, old, new);
    Ok(())
}

/* R34.1/R34.3: the MOVE, and NOTHING else. Not one inbound [[old]] is
   touched — rewriting them is a separate, consented call. Returns the blast
   radius (links, files) counted BEFORE the move, which is the sentence the
   Update links modal states.

   Collision is refused by the KERNEL, not by a stat: create_new(2) claims the
   target name atomically (O_EXCL), so unlike `if np.exists()` there is no
   window in which another writer (sync client, git checkout, a second
   rename) can land a real file between the check and the move. Only after
   the claim is ours does rename(2) run — it overwrites exactly one file, the
   zero-byte placeholder we just created. A crash between the two leaves that
   placeholder behind; an empty note is a visible, recoverable state, a
   clobbered one is not. */
fn move_note_in(root: &Path, ix: &mut Index, old: &str, new: &str) -> Result<(usize, usize), String> {
    let orel = safe_rel(old).ok_or("invalid name")?;
    let nrel = safe_rel(new).ok_or("invalid name")?;
    // S2: both ends confined to the vault (symlinked source/parent -> refused)
    let op = note_path_in(root, old, false).ok_or("invalid name")?;
    if !op.is_file() {
        return Err("no such note".into());
    }
    let np = note_path_in(root, new, true).ok_or("invalid name")?;
    // rename is rare and rewrites text vault-wide: resync the index from disk
    // FIRST so a note another writer dropped in since boot (smoke seeds one;
    // LATER: file watcher) gets its [[old]] links rewritten too. One walk per
    // rename — the hot paths (search/graph/backlinks) stay disk-free.
    *ix = Index::build(root);
    let (okey, nkey) = (vaultfs::rel_slash(&orel), vaultfs::rel_slash(&nrel));
    // counted BEFORE the move, off the freshly-resynced index
    let radius = ix.rename_blast(&okey, &nkey);
    // audit #6: claim (O_EXCL|O_NOFOLLOW) + renameat, both relative to parent
    // dir fds walked no-follow from the vault root; a refused rename unlinks
    // its own claim. No path is re-resolved between the check and the move.
    let (ofr, nfr) = (note_rel(old).ok_or("invalid name")?, note_rel(new).ok_or("invalid name")?);
    vaultfs::Vault::open(root)
        .and_then(|vfs| vfs.move_file(&ofr, &nfr))
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                "target exists".to_string()
            } else {
                e.to_string()
            }
        })?;
    // File recovery: journaled after the move is a fact on disk; the new
    // path gets no visible row from it (stock A11)
    FILEHIST.renamed(root, &hist_locate, &ofr, &nfr);
    // index==disk invariant: if the key is somehow missing, seed it from the
    // moved file rather than dropping the note
    let fallback = if ix.content(&okey).is_none() { read_capped_in(root, &nfr) } else { None };
    ix.move_key(&okey, &nkey, fallback);
    // R9.8: the note's name changed, so its BOOKMARK follows it — here, after
    // the rename is a fact on disk, and never before: everything above this
    // line can still return Err, and a refused rename must leave
    // .obsidian/bookmarks.json byte-for-byte unchanged. See rename_bookmark_in.
    // This is also the reason the fix is not in rename_in: the move_note
    // command calls move_note_in DIRECTLY, so a note MOVED to another folder
    // changes its vault-relative name by exactly this code and keeps its
    // bookmark for free.
    rename_bookmark_in(root, &okey, &nkey);
    Ok(radius)
}

/* R34.3: the CONSENTED half — rewrite every inbound [[old]] to [[new]],
   preserving alias, #anchor and embed form (index::rewrite_links). Returns
   how many files were written. Never called without the user's answer. */
fn update_links_in(root: &Path, ix: &mut Index, old: &str, new: &str) -> usize {
    let okey = safe_rel(old).map(|p| vaultfs::rel_slash(&p)).unwrap_or_default();
    let nkey = safe_rel(new).map(|p| vaultfs::rel_slash(&p)).unwrap_or_default();
    let mut wrote = 0;
    let Ok(vfs) = vaultfs::Vault::open(root) else { return 0 };
    for (n, c) in ix.rewrite_to(&okey, &nkey) {
        // audit #1: no path re-resolution between check and write. Only an
        // EXISTING regular note is rewritten (a symlinked leaf, a symlinked or
        // swapped parent are skipped); the write itself is the fd-relative
        // atomic replace, which refuses the same things again at write time.
        let Some(frel) = note_rel(&n) else { continue };
        if !vfs.is_file(&frel) {
            continue;
        }
        FILEHIST.pre_write(root, &hist_locate, &frel);
        if vfs.write_atomic(&frel, c.as_bytes(), false).is_ok() {
            FILEHIST.own_save(root, &hist_locate, &frel);
            wrote += 1;
        }
    }
    wrote
}

/// R34.3: what the Update links modal states — "This will affect {links}
/// link[s] in {files} file[s]". files==0 means Obsidian shows NO modal.
#[derive(serde::Serialize)]
struct Blast {
    links: usize,
    files: usize,
}

/* R34.1: the title-rename backend. The file moves NOW (Obsidian renames on
   Enter, before any question is asked) and the caller is handed the blast
   radius to put in the prompt. Inbound links are untouched until the caller
   answers with update_links. */
#[tauri::command]
fn move_note(v: State<Vault>, old: String, new: String, otel: Option<perf::Ctx>) -> Result<Blast, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    let mut ix = v.index.lock().unwrap();
    let (links, files) = span_timed!(otel => "move_note", move_note_in(&root, &mut ix, &old, &new))?;
    Ok(Blast { links, files })
}

/* R34.3: the answer to the prompt. Separate command on purpose — a rename
   that rewrote links without this call could not be told from one that did,
   and the phase's negative control is exactly that difference. */
#[tauri::command]
fn update_links(v: State<Vault>, old: String, new: String, otel: Option<perf::Ctx>) -> Result<usize, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    let mut ix = v.index.lock().unwrap();
    Ok(span_timed!(otel => "update_links", update_links_in(&root, &mut ix, &old, &new)))
}

/* #485: move / rename ONE non-note file (filemove.rs): the File explorer's drag, "Move file to...", the palette
   move and "Rename..." on an image, PDF, audio, video, .base, .json, ... The link rewrite follows the vault's
   alwaysUpdateLinks + newLinkFormat and runs in the same call (computed before the move, undone if a write
   fails). Ok(notes rewritten). */
#[tauri::command]
fn move_file(v: State<Vault>, old: String, new: String) -> Result<usize, String> {
    span_timed!("move_file", (|| {
        let root = cur_vault(&v).ok_or("no vault open")?;
        let mut ix = v.index.lock().unwrap();
        let (update, fmt) = (link_consent_in(&root), filemove::link_format_in(&root));
        filemove::move_file_in(&root, &mut ix, &old, &new, update, &fmt)
    })())
}

/// #485: the explorer rows "Detect all file extensions" adds (filemove::extra_files_in)
#[tauri::command]
fn tree_extra_files(v: State<Vault>) -> Vec<String> {
    cur_vault(&v).map(|r| filemove::extra_files_in(&r)).unwrap_or_default()
}

/* R34.8 — CONSENT IS REMEMBERED IN THE VAULT, not in the session. Measured on
   Obsidian: answering `Always update` wrote `.obsidian/app.json` =
   {"alwaysUpdateLinks": true} (31 bytes, committed as
   docs/recon-title-rename/D-app.json-after-always-update) and the SECOND
   rename in the same session raised no modal while still rewriting all four
   links. So the prompt is conditional on this flag, and the flag outlives the
   process — which is why it is read off disk rather than cached in the UI. */
fn link_consent_in(root: &Path) -> bool {
    app_bool_in(root, "alwaysUpdateLinks")
}

/// one boolean key of the vault's `.obsidian/app.json`. Absent, unparsable or
/// not a bool = false, which is Obsidian's default for every key read this way
/// (alwaysUpdateLinks, strictLineBreaks).
fn app_bool_in(root: &Path, key: &str) -> bool {
    let cfg = vcfg_read(root, ".obsidian/app.json").unwrap_or_default();
    serde_json::from_str::<serde_json::Value>(&cfg)
        .ok()
        .and_then(|v| v.get(key).and_then(|b| b.as_bool()))
        .unwrap_or(false)
}

/* The write half. app.json is the USER's file and holds keys we do not own
   (attachmentFolderPath, R31.3), so this is a MERGE into the parsed object and
   never a fresh document. An app.json we cannot parse, or one that is not an
   object, is REFUSED rather than replaced: losing someone's vault config to
   remember a checkbox is the same trade as overwriting a note on collision,
   and it goes the same way. The write is temp+fsync+rename, so a crash cannot
   leave a truncated config either. */
fn set_link_consent_in(root: &Path, on: bool) -> Result<(), String> {
    set_app_bool_in(root, "alwaysUpdateLinks", on)
}

/// merge ONE boolean key into app.json — the refusal and temp+fsync+rename
/// rules above hold for every key written through here
fn set_app_bool_in(root: &Path, key: &str, on: bool) -> Result<(), String> {
    let cur = vcfg_read_rmw(root, ".obsidian/app.json")?;
    let mut v = if cur.trim().is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_str::<serde_json::Value>(&cur).map_err(|e| format!("app.json is not JSON ({e}) — refusing to overwrite it"))?
    };
    if !v.is_object() {
        return Err("app.json is not a JSON object — refusing to overwrite it".into());
    }
    v.as_object_mut().unwrap().insert(key.into(), serde_json::Value::Bool(on));
    let body = serde_json::to_string(&v).map_err(|e| e.to_string())?;
    // audit #2/#5: through the vault dir fd — `.obsidian` walked no-follow
    // (a symlinked `.obsidian` is refused), random O_EXCL temp (no fixed
    // `app.json.tmp` a planted symlink could redirect), fsync, renameat
    vaultfs::write_atomic(root, Path::new(".obsidian/app.json"), body.as_bytes()).map_err(|e| e.to_string())
}

/// R34.8: does the vault already carry the user's answer? `true` -> the UI
/// rewrites links without asking; `false` -> the modal.
#[tauri::command]
fn link_consent(v: State<Vault>) -> Result<bool, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    Ok(link_consent_in(&root))
}

/// R34.8: record the `Always update` answer in the vault.
#[tauri::command]
fn set_link_consent(v: State<Vault>, on: bool) -> Result<(), String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    set_link_consent_in(&root, on)
}

/* goal/linebreak REQ-1 — Obsidian's Settings > Editor > Display "Strict line
   breaks" (docs/linebreak/recon.md). Obsidian's key, Obsidian's file:
   `<vault>/.obsidian/app.json` "strictLineBreaks", default false (Obsidian's
   app.json is `{}` until the toggle is first clicked; the key then stays,
   true/false). Read off disk on every reading render (`render` below), so a
   toggle, another window or a hand edit all take effect on the next render. */
/// goal qscreate: the vault-relative name the quick switcher creates for `query`
/// (stock newFileLocation rules, src-tauri/src/qscreate.rs). Err = the notice to
/// show (empty string = nothing to create, no notice).
#[tauri::command]
fn qs_new_name(v: State<Vault>, query: String, active: Option<String>) -> Result<String, String> {
    // judged span: reads app.json and stats the candidate path(s) on disk
    span_timed!("qs_new_name", {
        let root = cur_vault(&v).ok_or("no vault open")?;
        match qscreate::resolve_in(&root, &query, active.as_deref()) {
            qscreate::QsName::Create(n) => Ok(n),
            qscreate::QsName::Refused(m) => Err(m.to_string()),
            qscreate::QsName::Empty => Err(String::new()),
        }
    })
}

#[tauri::command]
fn strict_line_breaks(v: State<Vault>) -> bool {
    cur_vault(&v).is_some_and(|r| app_bool_in(&r, "strictLineBreaks"))
}

#[tauri::command]
fn set_strict_line_breaks(v: State<Vault>, on: bool) -> Result<(), String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    set_app_bool_in(&root, "strictLineBreaks", on)
}

/* issue #119 — Properties (src-tauri/src/props.rs). "Properties in document" is
   Obsidian's Editor > Display dropdown, Obsidian's key: app.json
   "propertiesInDocument" = "visible" | "hidden" | "source", absent = visible. Read
   on every ask (a hand edit or another window shows on the next settings open /
   note open); written by the same merge as the boolean keys above. */
fn app_value_in(root: &Path, key: &str) -> Option<serde_json::Value> {
    let cfg = vcfg_read(root, ".obsidian/app.json")?;
    serde_json::from_str::<serde_json::Value>(&cfg).ok()?.get(key).cloned()
}

fn props_mode_in(root: &Path) -> &'static str {
    props::mode_of(app_value_in(root, "propertiesInDocument").as_ref())
}

fn set_props_mode_in(root: &Path, mode: &str) -> Result<(), String> {
    if !props::MODES.contains(&mode) {
        return Err(format!("unknown Properties in document mode {mode:?}"));
    }
    let cur = vcfg_read_rmw(root, ".obsidian/app.json")?;
    let mut v = if cur.trim().is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_str::<serde_json::Value>(&cur).map_err(|e| format!("app.json is not JSON ({e}) — refusing to overwrite it"))?
    };
    let o = v.as_object_mut().ok_or("app.json is not a JSON object — refusing to overwrite it")?;
    o.insert("propertiesInDocument".into(), serde_json::Value::String(mode.into()));
    let body = serde_json::to_string(&v).map_err(|e| e.to_string())?;
    vaultfs::write_atomic(root, Path::new(".obsidian/app.json"), body.as_bytes()).map_err(|e| e.to_string())
}

#[tauri::command]
fn props_mode(v: State<Vault>) -> String {
    cur_vault(&v).map(|r| props_mode_in(&r)).unwrap_or("visible").to_string()
}

#[tauri::command]
fn set_props_mode(v: State<Vault>, mode: String) -> Result<(), String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    set_props_mode_in(&root, &mode)
}

/// #119: the user's property types (.obsidian/types.json), lowercase name -> type
#[tauri::command]
fn props_types(v: State<Vault>) -> std::collections::BTreeMap<String, String> {
    cur_vault(&v).map(|r| props::types_in(&r)).unwrap_or_default()
}

/// #119: assign (or with ty None, drop) the type of a property in types.json, by merge
#[tauri::command]
fn set_prop_type(v: State<Vault>, name: String, ty: Option<String>) -> Result<(), String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    let cur = vcfg_read_rmw(&root, props::TYPES_REL)?;
    let body = props::types_merged(&cur, &name, ty.as_deref())?;
    vaultfs::write_atomic(&root, Path::new(props::TYPES_REL), body.as_bytes()).map_err(|e| e.to_string())
}

/// #119: the notes whose frontmatter holds `key` (the Properties view's Rename)
#[tauri::command]
fn props_notes(v: State<Vault>, key: String) -> Vec<String> {
    let ix = v.index.lock().unwrap();
    props::notes_with(ix.docs().map(|(n, c, _)| (n, c)), &key)
}

/// #119: every vault property (key, notes holding it, distinct values) off the index
#[tauri::command]
fn props_index(v: State<Vault>) -> Vec<props::PropStat> {
    span_timed!("props_index", {
        let ix = v.index.lock().unwrap();
        props::census(ix.docs().map(|(_, c, _)| c))
    })
}

/* goal/minimalmargin — Obsidian's Settings > Editor > Display "Readable line
   length": `<vault>/.obsidian/app.json` "readableLineLength". Unlike the keys
   above its default is ON (stock 1.13.7 recon: a vault without the key paints
   the bounded column, docs/recon-minimalmargin). The UI mirrors it as the
   `is-readable-line-width` class on every note view, which is the class the
   themes (Minimal 9.0.2) key their column width and file margins on. */
fn readable_line_length_in(root: &Path) -> bool {
    let cfg = vcfg_read(root, ".obsidian/app.json").unwrap_or_default();
    serde_json::from_str::<serde_json::Value>(&cfg)
        .ok()
        .and_then(|v| v.get("readableLineLength").and_then(|b| b.as_bool()))
        .unwrap_or(true)
}

#[tauri::command]
fn readable_line_length(v: State<Vault>) -> bool {
    cur_vault(&v).map_or(true, |r| readable_line_length_in(&r))
}

/* goal graphparity — the graph view's Forces panel (docs/recon-graphpanel). Obsidian's
   file, Obsidian's keys: `<vault>/.obsidian/graph.json` holds centerStrength,
   repelStrength, linkStrength, linkDistance (numbers), close and collapse-forces
   (bools), next to keys we do not own (search, showTags, colorGroups, ...). goal ggkeep: `scale` (the
   graph zoom, a positive number) is ours too — stock writes it on every zoom and a fresh graph
   view opens at it (notes/stock.md of the ggkeep goal).
   Same rules as app.json: a MERGE into the parsed object (a stock-written file
   round-trips), an unparsable or non-object file is REFUSED rather than replaced,
   and the write goes through the vault dir fd (no-follow `.obsidian`, random temp,
   renameat). Only the six owned keys, each with its own type, are accepted. */
const GRAPH_REL: &str = ".obsidian/graph.json";
/// graph.json keys the graph-controls card writes (stock names, docs/recon-graphctx §8); any
/// other key is stock's / a plugin's and is refused, never written
const GRAPH_NUM_KEYS: [&str; 7] = [
    "centerStrength", "repelStrength", "linkStrength", "linkDistance",
    "textFadeMultiplier", "nodeSizeMultiplier", "lineSizeMultiplier",
];
const GRAPH_BOOL_KEYS: [&str; 10] = [
    "close", "collapse-filter", "collapse-color-groups", "collapse-display", "collapse-forces",
    "showTags", "showAttachments", "hideUnresolved", "showOrphans", "showArrow",
];
/// colorGroups (R§3.3): `[{query: string, color: {a: number, rgb: 24-bit int}}]`
fn graph_groups_ok(v: &serde_json::Value) -> bool {
    v.as_array().is_some_and(|a| {
        a.iter().all(|r| {
            r.get("query").is_some_and(|q| q.is_string())
                && r.get("color").is_some_and(|c| {
                    c.get("a").and_then(|x| x.as_f64()).is_some_and(f64::is_finite)
                        && c.get("rgb").and_then(|x| x.as_u64()).is_some_and(|x| x <= 0xff_ffff)
                })
        })
    })
}

/// the whole graph.json object; absent / unreadable / unparsable / not an object = {}
fn graph_settings_in(root: &Path) -> serde_json::Value {
    vcfg_read(root, GRAPH_REL)
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| serde_json::json!({}))
}

fn set_graph_settings_in(root: &Path, patch: &serde_json::Value) -> Result<(), String> {
    let p = patch.as_object().ok_or("graph settings patch is not an object")?;
    for (k, val) in p {
        let ok = if GRAPH_NUM_KEYS.contains(&k.as_str()) {
            val.as_f64().is_some_and(f64::is_finite)
        } else if GRAPH_BOOL_KEYS.contains(&k.as_str()) {
            val.is_boolean()
        } else if k == "scale" {
            val.as_f64().is_some_and(|x| x.is_finite() && x > 0.0)
        } else if k == "search" {
            val.is_string()
        } else if k == "colorGroups" {
            graph_groups_ok(val)
        } else {
            return Err(format!("graph.json: key {k:?} is not ours to write"));
        };
        if !ok {
            return Err(format!("graph.json: bad value for {k:?}"));
        }
    }
    let cur = vcfg_read_rmw(root, GRAPH_REL)?;
    let mut v = if cur.trim().is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_str::<serde_json::Value>(&cur).map_err(|e| format!("graph.json is not JSON ({e}) — refusing to overwrite it"))?
    };
    let o = v.as_object_mut().ok_or("graph.json is not a JSON object — refusing to overwrite it")?;
    for (k, val) in p {
        o.insert(k.clone(), val.clone());
    }
    let body = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    vaultfs::mkdir_p(root, Path::new(".obsidian")).map_err(|e| e.to_string())?;
    vaultfs::write_atomic(root, Path::new(GRAPH_REL), body.as_bytes()).map_err(|e| e.to_string())
}

#[tauri::command]
fn graph_settings(v: State<Vault>) -> serde_json::Value {
    span_timed!("graph_settings", cur_vault(&v).map(|r| graph_settings_in(&r)).unwrap_or_else(|| serde_json::json!({})))
}

/// vault-scoped like write_workspace: a save armed in vault A and landing after a
/// switch to B is stale and dropped, never written into B's graph.json
#[tauri::command(async)]
fn set_graph_settings(v: State<Vault>, vault: String, patch: serde_json::Value) -> Result<(), String> {
    span_timed!("set_graph_settings", (|| {
        let root = cur_vault(&v).ok_or("no vault open")?;
        if root != PathBuf::from(&vault) {
            return Err(format!("stale graph settings write: from {vault}, current vault is {}", root.display()));
        }
        set_graph_settings_in(&root, &patch)
    })())
}

#[tauri::command]
fn rename_note(v: State<Vault>, old: String, new: String, otel: Option<perf::Ctx>) -> Result<(), String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    let mut ix = v.index.lock().unwrap();
    span_timed!(otel => "rename_note", rename_in(&root, &mut ix, &old, &new))
}

/* R24.7/R24.8 — DELETE, AND NOTHING BUT DELETE. ------------------------------

   R24.8 is the whole rule of this path: *a delete NEVER edits linking notes*.
   So this function is deliberately NOT built on rename_in — it calls neither
   update_links_in nor rewrite_to, and the only path it writes through is the
   deleted note's own. What the user sees instead is R24.9, which is already
   shipped: once the key leaves the index the inbound `[[Target]]` links stop
   resolving and render faded. That faded link IS the notification; rewriting
   the linking notes would destroy the user's text to hide a fact.

   WHERE IT GOES. Obsidian says "moved to your system trash". This app cannot
   honestly say that: `sandbox.rs::write_roots` grants write access to /tmp,
   /dev, /run, /var/tmp, ~/.cache, ~/.local/share/com.madewithtea.opensidian, the vault
   and the config file — and to nothing else. ~/.local/share/Trash is NOT in
   that set, so under an enforced Landlock ruleset (which the box enforces) an
   XDG trash move is EACCES, and widening the ruleset to reach a directory full
   of other applications' deleted files is a security decision, not a file-ops
   one. The destination is therefore the vault's own `.trash/` — which is
   Obsidian's other documented option, is inside the one directory we may already
   write, and is on the SAME FILESYSTEM as the note, so the move is one
   rename(2): atomic, never a copy, and it cannot half-delete a note by filling
   a disk. `walk()` (index.rs:374) skips every dot-prefixed entry and
   `safe_rel` refuses one, so the trashed copy is invisible to the explorer,
   the index, search and the graph — it is gone from the vault in every sense
   the user can observe, and still recoverable with a file manager. The
   confirmation names THIS destination; a dialog that says "system trash" while
   writing somewhere else is the same class of lie as a comment that outruns
   its code.

   NOT TOUCHED, ON PURPOSE: `.obsidian/bookmarks.json`. A delete writes the deleted
   note's path and nothing else, and this codebase already tolerates a bookmark
   with no file behind it (see rename_bookmark_in's "the target name may be a
   stale bookmark with no file"). R24 says nothing about bookmarks; the
   conservative reading of R24.8 is that a delete edits no other file AT ALL,
   and a unit test pins the bookmarks file byte-identical across a delete. */
const TRASH_DIR: &str = ".trash";

/// Returns the vault-relative path the note now occupies inside the trash —
/// what the UI reports, and what a test reads the original bytes back from.
fn delete_note_in(root: &Path, ix: &mut Index, name: &str) -> Result<String, String> {
    let rel = safe_rel(name).ok_or("invalid name")?;
    let key = vaultfs::rel_slash(&rel);
    let frel = note_rel(name).ok_or("invalid name")?;
    // S2: confined to the vault, and never through a symlinked leaf/parent
    let p = note_path_in(root, name, false).ok_or("invalid name")?;
    if !p.is_file() {
        return Err("no such note".into());
    }
    let tdir = Path::new(TRASH_DIR);
    // File recovery: no visible row (stock A9); bytes newer than the last
    // snapshot are kept first (DEVIATION, data loss) + an internal tombstone
    FILEHIST.pre_delete(root, &hist_locate, &frel);
    // audit #6: a symlinked (or swapped) .trash is refused, never written through
    vaultfs::Vault::open(root)
        .and_then(|vfs| {
            vfs.mkdir_p(tdir)?;
            let base = rel.file_name().map(|b| b.to_string_lossy().into_owned()).unwrap_or_default();
            // one renameat inside the vault onto a name CLAIMED with O_EXCL
            // (`base.md`, `base.1.md`, ...): the note is either where it was or
            // in the trash, never in neither place, never over another copy
            vfs.trash(&frel, tdir, &base, "md")
        })
        .map(|dest| {
            // index==disk: the key is gone, so every inbound link stops resolving
            // and R24.9's faded rendering appears. No other note is touched.
            ix.remove(&key);
            vaultfs::rel_slash(&dest)
        })
        .map_err(|e| {
            // the note is still where it was: journal it live again
            FILEHIST.external(root, &hist_locate, &frel);
            format!("cannot move the note to the vault trash: {e}")
        })
}

/// R24.7: the explorer's Delete, behind the confirmation the UI raises. The
/// count the dialog states comes from `backlinks_ctx` (links per line, files
/// per note) — no second counter for this path, and none is added here.
#[tauri::command]
fn delete_note(v: State<Vault>, name: String, otel: Option<perf::Ctx>) -> Result<String, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    let mut ix = v.index.lock().unwrap();
    span_timed!(otel => "delete_note", delete_note_in(&root, &mut ix, &name))
}

/* ---------- File recovery commands (stock 1.13.7 RECON A3-A15, A19) ----------
   The modal (ui/filerec.js) lists snapshotted files and their versions; the
   store lives outside the vault. Paths here are store keys: vault-relative,
   `/` separated, WITH the extension ("sub/N.md"). */
fn hist_run<R>(v: &Vault, f: impl FnOnce(&mut filehist::Hist) -> R) -> Result<R, String> {
    let root = cur_vault(v).ok_or("no vault open")?;
    FILEHIST.with(&root, &hist_locate, f).ok_or_else(|| "file recovery is off".to_string())
}

/// What filehist_opened snapshots: a note NAME ("sub/N" -> "sub/N.md"), or a
/// vault PATH that already carries a history extension other than lowercase
/// ".md" — a canvas / base / "Up.MD" (FR-TYPES-11/12; history::is_note).
fn hist_open_rel(name: &str) -> Option<PathBuf> {
    if !name.ends_with(".md") && history::is_note(name) {
        return safe_rel(name);
    }
    note_rel(name)
}

/// stock A6: a note opened in an editor gets a baseline snapshot (deduped).
#[tauri::command]
fn filehist_opened(v: State<Vault>, name: String) {
    if let (Some(root), Some(rel)) = (cur_vault(&v), hist_open_rel(&name)) {
        FILEHIST.opened(&root, &hist_locate, &rel);
    }
}

/// stock G6 / A9: every path with a listed snapshot (deleted files included).
#[tauri::command]
fn filehist_files(v: State<Vault>) -> Result<Vec<String>, String> {
    hist_run(&v, |h| filehist::visible_files(&h.store))
}

/// FR-TYPES-S1/S2: the modal's read-only queries hash-verify whole blobs (a
/// 50 MB snapshot = seconds in a debug build). As sync commands they ran on the
/// main thread and froze the webview (keys lost, Escape ignored); not any more.
async fn hist_bg<R: Send + 'static>(root: Option<PathBuf>, f: impl FnOnce(&mut filehist::Hist) -> R + Send + 'static) -> Result<R, String> {
    let root = root.ok_or("no vault open")?;
    tauri::async_runtime::spawn_blocking(move || FILEHIST.with(&root, &hist_locate, f))
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "file recovery is off".to_string())
}

/// stock A5: the listed snapshots of `path`, newest first (date + size).
#[tauri::command]
async fn filehist_versions(v: State<'_, Vault>, path: String) -> Result<Vec<filehist::Row>, String> {
    hist_bg(cur_vault(&v), move |h| filehist::version_rows(&h.store, &path)).await
}

/// The text of snapshot `seq` (lossy UTF-8: a preview / Copy source).
/// `max` (bytes, optional): only the first `max` bytes, cut on a char
/// boundary — the modal's preview of a 50 MB note must not push 50 MB through
/// IPC into the webview (FR-TYPES-S2: that froze the modal).
#[tauri::command]
async fn filehist_read(v: State<'_, Vault>, seq: u64, max: Option<usize>) -> Result<String, String> {
    let mut b = hist_bg(cur_vault(&v), move |h| h.store.read_version(seq)).await?.map_err(|e| e.to_string())?;
    if let Some(m) = max.filter(|m| *m < b.len()) {
        let mut cut = m;
        while cut > 0 && (b[cut] & 0xc0) == 0x80 {
            cut -= 1;
        }
        b.truncate(cut);
    }
    Ok(String::from_utf8_lossy(&b).into_owned())
}

/// stock A12 "Show changes": line diff of `seq` vs the next older snapshot.
#[tauri::command]
async fn filehist_diff(v: State<'_, Vault>, seq: u64) -> Result<Vec<filehist::DiffLine>, String> {
    hist_bg(cur_vault(&v), move |h| filehist::diff_prev(&h.store, seq)).await?.map_err(|e| e.to_string())
}

#[derive(serde::Serialize)]
struct Restored {
    /// store key of the file written back
    path: String,
    /// when the restored snapshot was taken (the notice's "from N minutes ago")
    ts_ms: u64,
}

/// stock A15 / A10: write snapshot `seq` back over (or recreate) its file,
/// no confirmation, and add a snapshot for it. The index lock is taken FIRST
/// (lock order) and the note re-read into it, so the watcher never mistakes
/// the restore for an external edit (which would add a second row).
/// `as_path` (optional): the name the modal shows (NFC) — used only to
/// recreate a vanished file (FR-TYPES-15, see filehist::recreate_alias_ok).
#[tauri::command]
fn filehist_restore(app: tauri::AppHandle, v: State<Vault>, seq: u64, as_path: Option<String>) -> Result<Restored, String> {
    use tauri::Emitter as _;
    let root = cur_vault(&v).ok_or("no vault open")?;
    let mut ix = v.index.lock().unwrap();
    let (path, ts_ms) = FILEHIST
        .with(&root, &hist_locate, |h| -> Result<(String, u64), String> {
            let ts = h.store.entry(seq).map(|e| e.ts_ms).ok_or_else(|| format!("no snapshot {seq}"))?;
            let e = h.restore_as(seq, as_path.as_deref(), filehist::now_ms()).map_err(|e| e.to_string())?;
            Ok((e.path, ts))
        })
        .ok_or("file recovery is off")??;
    let name = path.strip_suffix(".md").filter(|n| safe_rel(n).is_some()).map(str::to_string);
    if let Some(n) = &name {
        if let Some(text) = note_rel(n).and_then(|r| read_capped_in(&root, &r)) {
            let key = safe_rel(n).map(|p| p.display().to_string()).unwrap_or_default();
            ix.upsert(&key, &text);
        }
    }
    drop(ix);
    if let Some(n) = name {
        // own write, invisible to the watcher: tell the window so an open tab re-reads it
        let _ = app.emit("vault-changed", &watcher::Change { modified: vec![n], ..Default::default() });
    }
    Ok(Restored { path, ts_ms })
}

/// stock A19 "Clear history": every snapshot of this vault gone.
#[tauri::command]
fn filehist_clear(v: State<Vault>) -> Result<(), String> {
    hist_run(&v, |h| h.clear())?.map_err(|e| e.to_string())
}

/// The settings tab / core plugin switch wrote a vault config file: the open
/// store follows it (settings.rs settings_model calls this after a write).
pub(crate) fn filehist_cfg_written(root: &Path, file: &str) {
    match file {
        "file-recovery" => FILEHIST.reload_settings(root),
        "core-plugins" => FILEHIST.plugin_switched(root, &hist_locate),
        _ => {}
    }
}

#[tauri::command]
fn vault_get(v: State<Vault>) -> Option<String> {
    cur_vault(&v).map(|p| p.display().to_string())
}

/* R1.6 vault persistence: ~/.opensidian.json {"last": path, "list": [paths]}.
   Written only on explicit open/create — VAULT_DIR boots (probes) never touch it. */
fn cfg_path() -> PathBuf {
    PathBuf::from(user_home()).join(".opensidian.json")
}

/// $HOME on Unix (/ when unset); %USERPROFILE%, then $HOME, on Windows.
fn user_home() -> String {
    #[cfg(windows)]
    {
        std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_else(|_| ".".into())
    }
    #[cfg(not(windows))]
    {
        std::env::var("HOME").unwrap_or_else(|_| "/".into())
    }
}

/// whole config as a Value, read under the shared cfg lock (cfgstore.rs)
fn cfg_value() -> serde_json::Value {
    // vaultbleed D: a confined window has no rule on the config (sandbox.rs) — ask the spawner
    if let Some(c) = spawner::client() {
        return c.read_cfg().unwrap_or_else(|e| {
            eprintln!("config read failed: {e}");
            serde_json::json!({})
        });
    }
    cfgstore::read_value_in(&vaultlock::env_lock_dir(), &cfg_path())
}

/* vaultbleed C: the ONLY way anything writes ~/.opensidian.json. N windows = N
   processes write it; cfgstore does the locked read-modify-write + atomic
   rename. A call site names the key it changes, never a whole Value it read
   earlier (that read is stale by the time another window has written). */
fn cfg_update(ops: &[cfgstore::Op]) {
    if let Err(e) = cfg_try_update(ops) {
        eprintln!("config write failed: {e}");
    }
}

/// the same write, the error returned: for a caller that must not go on when it failed
/// (#288 review: uninstall refuses when the pin could not be forgotten)
pub(crate) fn cfg_try_update(ops: &[cfgstore::Op]) -> Result<(), String> {
    match spawner::client() {
        Some(c) => c.cfg(ops), // confined: the unconfined spawner applies the Ops
        None => cfgstore::update_in(&vaultlock::env_lock_dir(), &cfg_path(), ops).map(|_| ()),
    }
}

/// #144 toggle 3: the network choke point (security::net_check) with the current config.
/// Called first by every outbound path; `every_outbound_path_goes_through_the_choke_point` pins it.
pub(crate) fn net_allowed(what: &str) -> Result<(), String> {
    security::net_check(&security::effective(&cfg_value()), what)
}

/// #144 toggle 2 (+ 3): the plugin network commands ask this — offline first, then the
/// community-plugin network toggle (security::plugin_net_check). `plugin` is a message label.
pub(crate) fn plugin_net_allowed(what: &str, plugin: Option<&str>) -> Result<(), String> {
    security::plugin_net_check(&security::effective(&cfg_value()), what, plugin)
}

/// #144 toggle 10: desk_proc_spawn + desk_shell ask this BEFORE consent::admit (no question
/// queued, no dialog) with the EFFECTIVE value (live, lockdown included)
pub(crate) fn spawn_allowed(what: &str, plugin: Option<&str>) -> Result<(), String> {
    security::spawn_check(&security::effective(&cfg_value()), what, plugin).map_err(|e| {
        eprintln!("[sec] refused {e}");
        e
    })
}

/// #144 toggle 4: the vault-media commands and the opensidian-img: handler ask this
/// with the EFFECTIVE value (live: no reload needed for the refusal itself)
pub(crate) fn media_allowed(what: &str) -> Result<(), String> {
    security::media_check(&security::effective(&cfg_value()), what)
}

/// #144 toggles 8 + 9: clip_text / clip_has_text / clip_set_text ask this FIRST with the
/// EFFECTIVE value (live) and the page realm's taint (security::REALM_PLUGIN)
pub(crate) fn clip_allowed(what: &str) -> Result<(), String> {
    let tainted = security::REALM_PLUGIN.load(std::sync::atomic::Ordering::SeqCst);
    security::clip_check(&security::effective(&cfg_value()), tainted, what).map_err(|e| {
        eprintln!("[sec] refused {e}");
        e
    })
}

fn cfg_set(k: &str, x: serde_json::Value) {
    cfg_update(&[cfgstore::Op::Set(k.into(), x)]);
}

fn read_cfg() -> (Option<String>, Vec<String>) {
    let v = cfg_value();
    let last = v["last"].as_str().map(String::from);
    let list = v["list"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default();
    (last, list)
}

#[cfg(test)]
use cfgstore::push_recent;

fn persist_vault(p: &Path) {
    cfg_update(&[cfgstore::Op::PushRecent(p.display().to_string())]);
}

/* ux-4: left sidebar width persistence (clamped 150-600, default 344 total
   = 44 ribbon + 300 #side, stock 1.13.7, stays when the key is absent) */
#[tauri::command]
fn get_sidebar_w() -> Option<u64> {
    cfg_value()["sidebar_w"].as_u64()
}

#[tauri::command]
fn set_sidebar_w(w: u64) {
    cfg_set("sidebar_w", serde_json::json!(w.clamp(150, 600)));
}

/* ---------- R28 WORKSPACE PERSISTENCE: the two files, and why they are two ----
   R28.1  the LAYOUT lives inside the vault, in Obsidian's own file and Obsidian's own
          shape: <vault>/.obsidian/workspace.json. A vault carries its own
          session, so a vault opened by Obsidian and back again (R28.16)
          finds the tabs where it left them.
   R28.2  the WINDOW GEOMETRY does NOT live there. It goes in ~/.opensidian.json
          ("win"), beside the other machine-scoped settings (sidebar_w, theme,
          zoom). This is not tidiness: a vault synced between a laptop and a
          desktop would otherwise carry one machine's window rectangle to the
          other and the two would fight over it on every launch. The layout is
          a property of the VAULT; the rectangle is a property of the MACHINE.
   `.obsidian` is a hidden directory, so `safe_rel`/`notes_of` refuse it and the
   R11 watcher never sees these writes — the layout cannot masquerade as a note
   and a save cannot trigger a vault-changed storm. */
fn workspace_path(root: &Path) -> PathBuf {
    root.join(".obsidian").join("workspace.json")
}

/// R28.13: a missing, unreadable or UNPARSEABLE layout is reported as ABSENT,
/// never as an error. The first launch of a vault and the launch after a
/// half-synced file are the same path, and that path must land on a usable
/// window rather than on an error screen.
#[tauri::command]
fn read_workspace(v: State<Vault>) -> Option<serde_json::Value> {
    // SPANNED, not scoped. This is a disk read plus a JSON parse on the LAUNCH
    // path — the one moment a user is already waiting — so an uninstrumented
    // version would render as fast by being absent, which is exactly what
    // scripts/perf-coverage.sh exists to refuse. Written with and_then rather
    // than `?` on purpose: an early return would leave the span unclosed and
    // the miss path (first launch, corrupt file) unmeasured, and that path is
    // the one that touches the slowest disk case.
    span_timed!(
        "read_workspace",
        cur_vault(&v)
            .and_then(|root| vcfg_read(&root, ".obsidian/workspace.json"))
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
    )
}

/// goal insdate (docs/insdate/recon.md): the text "Templates: Insert current
/// date/time" puts at the caret. `kind` is "date" or "time"; `tm` is the
/// webview's LOCAL clock (the only side that knows the zone without a tz
/// library). The format comes from .obsidian/templates.json keys dateFormat /
/// timeFormat, re-read on EVERY call (edits honoured without restart) and
/// NEVER written (REQ-4): this fn has no write path. A key that is missing,
/// not a string, or "" falls back to Obsidian's default for that key alone
/// (REQ-3); an unreadable / unparseable file reads as "no keys".
#[tauri::command]
fn insert_datetime(v: State<Vault>, kind: String, tm: datefmt::Tm) -> Result<String, String> {
    let (key, default) = match kind.as_str() {
        "date" => ("dateFormat", "YYYY-MM-DD"),
        "time" => ("timeFormat", "HH:mm"),
        _ => return Err(format!("insert_datetime: unknown kind {kind:?}")),
    };
    // SPANNED: a disk read + JSON parse on a keypress path.
    Ok(span_timed!("insert_datetime", {
        let fmt = cur_vault(&v).and_then(|root| templates_format(&root, key));
        datefmt::render(fmt.as_deref(), default, &tm)
    }))
}

/// read-only lookup of one string key in <vault>/.obsidian/templates.json
fn templates_format(root: &Path, key: &str) -> Option<String> {
    let s = vcfg_read(root, ".obsidian/templates.json")?;
    let j: serde_json::Value = serde_json::from_str(&s).ok()?;
    j.get(key)?.as_str().map(str::to_owned)
}

/// R28.3: called WHILE THE APP RUNS (see wsFlush in ui/main.js), not at exit.
/// There is deliberately no exit handler anywhere in this feature: a handler
/// that runs on a clean quit is exactly the mechanism a `kill -9`, an OOM kill
/// or a power cut skips.
///
/// W6: `(async)` IS THE FIX, not decoration. A plain sync command runs on the
/// MAIN thread, the same thread every other sync command (read_note included)
/// is dispatched on, so a layout write with its fsync queued ahead of a
/// read_note stalled note_open by the fsync. `(async)` moves it to the async
/// runtime's worker pool: the durable write keeps its fsync (W5) and stops
/// being able to delay a note.
#[tauri::command(async)]
fn write_workspace(
    v: State<Vault>,
    vault: String,
    layout: serde_json::Value,
) -> Result<(), String> {
    // THE WRITE IS VAULT-SCOPED, and that argument is the whole point of it.
    // A layout write is ARMED by a mutation in one vault and EXECUTED up to
    // WS_MS later, plus an IPC hop; (pre-vaultbleed) `set_vault` could land in that window. If
    // this command resolved the destination from `cur_vault` alone — as it did
    // until the dloss phase caught it — a switch from A to B would write A's
    // tabs into B's `.obsidian/workspace.json`, and on the next launch B would
    // restore A's layout. That is the same class of cross-vault leak that
    // R28/F2 already forbids for note buffers, and it is a SYNCED-VAULT
    // corruption, not a cosmetic one: the file is inside the vault (R28.1), so
    // the wrong layout propagates to the user's other machines.
    // The caller passes the vault it serialized FROM; disagreeing means the
    // write is stale by definition and the only correct action is to drop it.
    // Refusing here rather than trusting the UI to cancel its timer is
    // deliberate: the guard holds even if a future call site forgets.
    // SPANNED, and the span covers the WHOLE command including the fsync. This
    // one runs on every layout mutation (wsTouch throttles it, it does not stop
    // it), so a slow durable write here is felt as lag on a tab switch — the
    // precise shape of bottleneck the slow-op console was built to name. The
    // closure keeps the `?` early exits INSIDE the measured region; `$extra` is
    // built only when telemetry is on, so the second to_string costs an
    // untraced run nothing.
    span_timed!(
        "write_workspace",
        (|| {
            let root = cur_vault(&v).ok_or("no vault open")?;
            if root != PathBuf::from(&vault) {
                return Err(format!(
                    "stale layout write: serialized from {vault}, current vault is {}",
                    root.display()
                ));
            }
            write_layout_in(&root, &layout.to_string())
        })(),
        serde_json::json!({ "bytes": layout.to_string().len() })
    )
}


/* #94 WORKSPACE MANAGER (src-tauri/src/wsmgr.rs): named layouts in <vault>/.obsidian/workspaces.json,
   Obsidian's core "Workspaces" file. Reads never fail (a missing/corrupt file lists as empty, R28.13's
   rule); mutations are VAULT-SCOPED exactly like write_workspace — the UI names the vault the layout was
   serialized from and a disagreeing vault is refused, so a saved layout can never land in another vault. */
#[tauri::command]
fn wsm_list(v: State<Vault>) -> serde_json::Value {
    span_timed!("wsm_list", cur_vault(&v).map(|r| wsmgr::list(&wsmgr::read_in(&r))).unwrap_or_else(|| wsmgr::list(&wsmgr::OnDisk::Absent)))
}

#[tauri::command]
fn wsm_get(v: State<Vault>, name: String) -> Option<serde_json::Value> {
    span_timed!("wsm_get", cur_vault(&v).and_then(|r| wsmgr::get(&wsmgr::read_in(&r), &name)))
}

/// op: "save" (name, layout) | "delete" (name) | "rename" (name -> to) | "activate" (name)
#[tauri::command(async)]
fn wsm_op(
    v: State<Vault>,
    vault: String,
    op: String,
    name: String,
    to: Option<String>,
    layout: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    span_timed!("wsm_op", (|| {
        let root = cur_vault(&v).ok_or("no vault open")?;
        if root != PathBuf::from(&vault) {
            return Err(format!("stale workspaces write: serialized from {vault}, current vault is {}", root.display()));
        }
        wsm_op_in(&root, &op, &name, to.as_deref(), layout.as_ref())
    })())
}

fn wsm_op_in(root: &Path, op: &str, name: &str, to: Option<&str>, layout: Option<&serde_json::Value>) -> Result<serde_json::Value, String> {
    match op {
        "save" => {
            let l = layout.ok_or("save: no layout")?;
            wsmgr::mutate_in(root, |d| wsmgr::op_save(d, name, l))
        }
        "delete" => wsmgr::mutate_in(root, |d| wsmgr::op_delete(d, name)),
        "rename" => {
            let t = to.ok_or("rename: no new name")?;
            wsmgr::mutate_in(root, |d| wsmgr::op_rename(d, name, t))
        }
        "activate" => wsmgr::mutate_in(root, |d| wsmgr::op_activate(d, name)),
        _ => Err(format!("wsm_op: unknown op {op:?}")),
    }
}
#[tauri::command]
fn recent_vaults() -> Vec<String> {
    span_timed!("recent_vaults", recent_shown(read_cfg().1).into_iter().filter(|p| Path::new(p).is_dir()).collect())
}

/// Windows: the vault path a person sees and the recent list records. canonicalize answers in
/// the verbatim form (`\\?\D:\notes`), which is right for file calls but not as a NAME: it is not
/// what the user picked or will recognise, and the same vault, once picked (`D:\notes`) and once
/// opened through argv (open in new window, switch), showed up twice in the recent list. The
/// plain form (desk_proc::plain_path) names the same directory. Every config key that must not
/// drift (trust, secrets, window record, vault id, lock) canonicalizes on its own, so none of
/// them changes. Elsewhere: unchanged.
fn shown_vault_path(p: PathBuf) -> PathBuf {
    #[cfg(windows)]
    return desk_proc::plain_path(&p);
    #[cfg(not(windows))]
    p
}

/// the recent list as shown: entries an older build recorded in the verbatim form are shown
/// plain, and a vault recorded in both forms is shown once (its newest place). The config file
/// is not rewritten here.
fn recent_shown(list: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in list {
        let s = shown_vault_path(PathBuf::from(&p)).display().to_string();
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

/// the BOOT picker's one bind (vaultbleed: Err once this process has a vault —
/// an open window opens other vaults with open_vault_window, a new process)
#[tauri::command]
fn pick_vault(app: tauri::AppHandle, win: tauri::Window, v: State<Vault>, path: String, otel: Option<perf::Ctx>) -> Result<String, String> {
    span_timed!(otel => "pick_vault", pick_vault_inner(&app, &win, &v, &path))
}

fn pick_vault_inner(app: &tauri::AppHandle, win: &tauri::Window, v: &State<Vault>, path: &str) -> Result<String, String> {
    let p = PathBuf::from(path.trim());
    vault_rules(&p)?; // S4 + is_dir — shared with the argv boot (vaultarg)
    if let Some(cur) = cur_vault(v) {
        // checked BEFORE the restart decision: a bound process never restarts here
        return Err(BindErr::Bound(cur, p).to_string());
    }
    if sandbox::boot_pick_must_restart(sandbox::landlock_enabled(), sandbox::confined_to().is_some()) {
        return restart_into(app, win, &p); // audit #3: never bind unconfined
    }
    if !sandbox::allows(&p) {
        persist_vault(&p); // next boot confines to this one instead
        return Err(format!("sandboxed to {} — vault saved, restart Opensidian to open it", sandbox::confined_to().unwrap().display()));
    }
    bind_vault(v, &p)?; // Err once bound: a live process is never re-rooted
    persist_vault(&p);
    agent_sync(app);
    Ok(p.display().to_string())
}

/* feedback #20 [R32.6]: the starter note a NEW vault is seeded with. Recon
   (2026-09-12): Obsidian's create-vault flow writes exactly one file,
   `Welcome.md`, and it carries NO heading — the big "Welcome" on screen is
   the INLINE TITLE, the filename rendered.
   So the `# Welcome` line opensidian used to seed was redundant the moment the
   inline title landed: it drew the word twice, once from the filename and
   once from bytes we wrote ourselves.
   Seeding CONTENT is deliberate and stays (R1.2) — it is NOT note creation,
   which materializes zero bytes (`create_note`). The prose is opensidian's own;
   only the heading is dropped. We keep a trailing newline because a text file
   should end in \n. */
const NEW_VAULT_SEED_NAME: &str = "Welcome.md";
const NEW_VAULT_SEED: &str =
    "This is your new vault. Notes are plain Markdown files.\nLink them with [[Wiki Links]].\n";

fn seed_new_vault(dir: &Path) -> std::io::Result<()> {
    fs::write(dir.join(NEW_VAULT_SEED_NAME), NEW_VAULT_SEED)
}

/// validate + mkdir + seed a NEW vault directory. Binds nothing: the boot
/// picker binds it (create_vault), an open window hands it to a new process
/// (create_vault_dir -> open_vault_window).
fn make_vault_dir(parent: &str, name: &str) -> Result<PathBuf, String> {
    let name = name.trim();
    if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
        return Err("invalid vault name".into());
    }
    let p = PathBuf::from(parent.trim()).join(name);
    if !picker_allows(&p) {
        return Err(format!("not allowed as a vault: {}", p.display())); // S4
    }
    if p.exists() {
        return Err(format!("already exists: {}", p.display()));
    }
    if !sandbox::allows(Path::new(parent.trim())) {
        return Err(format!("sandboxed to {} — create the folder outside Opensidian, then pick it and restart", sandbox::confined_to().unwrap().display()));
    }
    // 09-F2: Windows has no umask; the vault gets a protected owner/SYSTEM/Administrators DACL
    // instead of inheriting "Authenticated Users: Modify" from C:\ or a data volume.
    #[cfg(windows)]
    vaultfs::create_vault_dir(&p).map_err(|e| e.to_string())?;
    #[cfg(not(windows))]
    fs::create_dir_all(&p).map_err(|e| e.to_string())?;
    seed_new_vault(&p).map_err(|e| e.to_string())?;
    Ok(p)
}

/// boot picker only: create AND bind (the one bind of this process).
#[tauri::command]
fn create_vault(app: tauri::AppHandle, win: tauri::Window, v: State<Vault>, parent: String, name: String) -> Result<String, String> {
    span_timed!("create_vault", {
        if let Some(cur) = cur_vault(&v) {
            // vaultbleed: never re-root a live process (checked before any disk write)
            return Err(format!("this window already has a vault open ({}); create the new vault from a new window", cur.display()));
        }
        let p = make_vault_dir(&parent, &name)?;
        if sandbox::boot_pick_must_restart(sandbox::landlock_enabled(), sandbox::confined_to().is_some()) {
            // audit #3: the folder + seed are made here (sandbox.rs module comment),
            // everything after that happens in the confined process
            return restart_into(&app, &win, &p);
        }
        bind_vault(&v, &p)?;
        persist_vault(&p);
        agent_sync(&app);
        Ok(p.display().to_string())
    })
}

/// an OPEN window's "create vault": make the directory only; the UI then opens
/// it with open_vault_window. This process's root never changes.
#[tauri::command]
fn create_vault_dir(parent: String, name: String) -> Result<String, String> {
    span_timed!("create_vault_dir", match spawner::client() {
        // confined: the new folder is outside this vault — the spawner makes it
        Some(c) => c.create(&parent, &name),
        None => make_vault_dir(&parent, &name).map(|p| p.display().to_string()),
    })
}

/* vaultbleed A: "open another vault" from an open window = a NEW PROCESS on it
   (spawn.rs). `replace` = "switch vault" (item 14, spawn.rs THE SWITCH
   HANDSHAKE): the UI has already flushed every buffer and the layout to disk
   (leaveVault) before calling; the child gets this window's rect and a token,
   and this process exits only once the child has marked ready (window shown at
   that rect, painted) — or on timeout while the child is still alive. A child
   that dies first (or a refused spawn) leaves this window untouched, with the
   error returned. Returns the new pid. Opening THIS window's own vault is
   refused (nothing to open). async: the wait must not block the GTK thread
   this window keeps painting on. */
#[tauri::command]
async fn open_vault_window(app: tauri::AppHandle, win: tauri::Window, v: State<'_, Vault>, path: String, replace: bool) -> Result<u32, String> {
    let p = PathBuf::from(path.trim());
    vault_rules(&p)?;
    if let Some(cur) = cur_vault(&v) {
        if p.canonicalize().ok() == cur.canonicalize().ok() {
            return Err(format!("{} is the vault of this window", p.display()));
        }
    }
    let sw = if replace { Some(switch_of(&win)?) } else { None };
    let (p2, sw2) = (p.clone(), sw.clone());
    // vsfix: the span times the SPAWN (lock probe + fork/exec, in-process or
    // through the spawner) — the part this window owns. A switch's wait for the
    // child below is the child's boot + first paint, bounded by SWITCH_WAIT and
    // logged with its own ms by [vaultwin]; timing it here would warn on every
    // switch about work this process does not do.
    let pid = span_timed!(
        "open_vault_window",
        tauri::async_runtime::spawn_blocking(move || match spawner::client() {
            // vaultbleed D: a child of a confined window would be confined to THIS
            // vault for life (landlock is inherited) — the unconfined spawner
            // starts it, after the same checks (LiveSpawner::open)
            Some(c) => c.open(&p2, sw2.as_ref()),
            None => spawn_checked(&p2, sw2.as_ref()),
        })
        .await
        .map_err(|e| e.to_string())
    )??;
    let Some(sw) = sw else { return Ok(pid) };
    await_switch(&app, &p, pid, &sw).await
}

/// item 14: the Switch that hands THIS window's rect to the child
fn switch_of(win: &tauri::Window) -> Result<spawn::Switch, String> {
    let r = switch_rect(win)?;
    let sw = spawn::Switch { x: r.x.round() as i32, y: r.y.round() as i32, w: r.w.round() as u32, h: r.h.round() as u32, max: r.max, token: spawn::new_token() };
    // never hand the child a flag it would drop: it would open unswitched,
    // never mark ready, and this window would hang until SWITCH_WAIT
    sw.check().map_err(|e| format!("cannot switch: this window's geometry is unreadable ({e})"))?;
    Ok(sw)
}

/// item 14, old window side: wait for the switched child `pid` on `p` to mark
/// ready, then exit this process. Err (and this window stays) if it died first.
async fn await_switch(app: &tauri::AppHandle, p: &Path, pid: u32, sw: &spawn::Switch) -> Result<u32, String> {
    let canon = p.canonicalize().map_err(|e| e.to_string())?;
    let me = std::process::id();
    eprintln!("[vaultwin] switch: pid={me} waits for pid={pid} token={} rect={}x{}@{},{} max={}", sw.token, sw.w, sw.h, sw.x, sw.y, sw.max);
    let t0 = std::time::Instant::now();
    let tok = sw.token.clone();
    let got = tauri::async_runtime::spawn_blocking(move || {
        let dir = vaultlock::env_lock_dir();
        spawn::await_ready(|| vaultlock::ready_in(&dir, &canon, &tok), || spawn::alive(pid), SWITCH_WAIT, std::time::Duration::from_millis(25))
    })
    .await
    .map_err(|e| e.to_string())?;
    let ms = t0.elapsed().as_millis();
    match got {
        spawn::Handoff::Died => {
            eprintln!("[vaultwin] switch: pid={pid} exited before it was ready ({ms}ms); pid={me} stays");
            Err(format!("the window for {} did not start; this window stays open", p.display()))
        }
        h => {
            eprintln!("[vaultwin] switch: handoff {h:?} after {ms}ms; pid={me} exits after pid={pid}");
            // goal winsize: app.exit fires no CloseRequested — save this vault's rect
            // here (the switch rect is the live one, switch_rect)
            {
                use tauri::Manager;
                if let Some(w) = app.webview_windows().values().next() {
                    let r = WinRect { x: sw.x as f64, y: sw.y as f64, w: sw.w as f64, h: sw.h as f64, max: sw.max, dec: false, full: false, tiled: false, comp: false };
                    winsize_save(&w.as_ref().window(), r, "switch");
                }
            }
            app.exit(0);
            Ok(pid)
        }
    }
}

/// a boot-picker restart is in flight: a second pick is refused, not doubled
static RESTARTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/* audit #3 (sandbox.rs module comment): the boot picker of an UNCONFINED
   process with Landlock on never binds. It saves the choice and starts a fresh
   process on `p`. That process confines itself before webkit and takes over
   this window's rect with the "switch vault" handshake, and then this process
   exits. pick_vault is a sync command on the GTK thread, so the wait for the
   child runs on the async runtime, and the command returns at once with an Err
   that the picker shows while the child boots. If the child dies, this window
   stays and the error goes to stderr. Nothing in the vault is read or written
   in this process. */
fn restart_into(app: &tauri::AppHandle, win: &tauri::Window, p: &Path) -> Result<String, String> {
    use std::sync::atomic::Ordering::SeqCst;
    if RESTARTING.swap(true, SeqCst) {
        return Err("already opening a vault in a sandboxed window".into());
    }
    let started = switch_of(win).and_then(|sw| {
        persist_vault(p); // the restarted process, and every later boot, opens it confined
        // unconfined process: no spawner, spawn directly (same checks)
        spawn_checked(p, Some(&sw)).map(|pid| (pid, sw))
    });
    let (pid, sw) = match started {
        Ok(x) => x,
        Err(e) => {
            RESTARTING.store(false, SeqCst);
            return Err(e);
        }
    };
    eprintln!("[landlock] boot pick: unconfined picker restarts into {} (pid={pid})", p.display());
    let (app2, p2) = (app.clone(), p.to_path_buf());
    tauri::async_runtime::spawn(async move {
        if let Err(e) = await_switch(&app2, &p2, pid, &sw).await {
            eprintln!("[landlock] boot pick: {e}");
            RESTARTING.store(false, SeqCst);
        }
    });
    Err(format!("opening {} in a sandboxed window…", p.display()))
}

/// how long a switching window waits for the new one before it exits anyway
/// (the child's own fallback shows + marks ready at SWITCH_FALLBACK)
const SWITCH_WAIT: std::time::Duration = std::time::Duration::from_secs(20);
const SWITCH_FALLBACK: std::time::Duration = std::time::Duration::from_secs(8);

/// this process was started by a switch (`--switch=` in argv, main())
static SWITCHED: OnceLock<spawn::Switch> = OnceLock::new();
static SWITCH_SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SWITCH_DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/* goal winsize (winsize.rs has the rules and the stock evidence pointers).
   WIN_REC: this vault's saved record + the config default size, read in main()
   before the Builder; set => the window is created hidden and winsize_restore
   places it in setup (#281: the SHOW is boot_show's). A switch-started window never reads it
   (the old window's rect wins). WIN_TRACK: the last normal (not maximized) bounds. */
static WIN_REC: OnceLock<(serde_json::Value, (f64, f64))> = OnceLock::new();
/* #281 startup reveal (reveal.rs): every window that boots INTO a vault (not a switch, not the
   picker) is created hidden and shown once — by boot_reveal (the UI: layout + theme + tree +
   tabs in) or by the reveal::FALLBACK timer, whichever is first. BOOT_MAX: the restored record
   is maximized; applied before the show, so the first mapped frame is already the final size. */
static BOOT_GATE: reveal::Gate = reveal::Gate::new();
static BOOT_MAX: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static WIN_TRACK: Mutex<winsize::Track> = Mutex::new(winsize::Track::new());

/// the record's key: the canonical vault path
fn winsize_key(p: &Path) -> String {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf()).display().to_string()
}

/// setup: sanitise the record against the monitors' work areas, then size and
/// place (or centre) the HIDDEN window. #281: no show here — boot_show maps it
/// once (maximized first when the record says so): the user never watches the
/// window resize, and never sees it before the UI is in.
fn winsize_restore(w: &tauri::WebviewWindow, rec: &serde_json::Value, default: (f64, f64), wayland: bool) {
    let mut ms = w.available_monitors().unwrap_or_default();
    if let Ok(Some(p)) = w.primary_monitor() {
        ms.sort_by_key(|m| m.name() != p.name()); // primary first (stable)
    }
    let mons: Vec<winsize::Rect> = ms
        .iter()
        .map(|m| {
            let a = m.work_area();
            let (p, s) = (a.position.to_logical::<f64>(m.scale_factor()), a.size.to_logical::<f64>(m.scale_factor()));
            winsize::Rect { x: p.x, y: p.y, w: s.width, h: s.height }
        })
        .collect();
    let plan = winsize::sanitise(Some(rec), &mons, default, wayland);
    let _ = w.set_size(tauri::LogicalSize::new(plan.w, plan.h));
    match plan.pos {
        Some((x, y)) => {
            let _ = w.set_position(tauri::LogicalPosition::new(x, y));
            WIN_TRACK.lock().unwrap_or_else(|e| e.into_inner()).see(winsize::Rect { x, y, w: plan.w, h: plan.h });
        }
        None => {
            let _ = w.center();
        }
    }
    BOOT_MAX.store(plan.max, std::sync::atomic::Ordering::SeqCst);
    eprintln!("[winsize] restore pid={} why={} rect={}x{}@{:?} max={} mons={:?}", std::process::id(), plan.why, plan.w, plan.h, plan.pos, plan.max, mons);
}

/// Moved/Resized: remember the normal bounds; CloseRequested: save (stock's
/// timing — a clean close only, so a SIGKILL loses the change as it does there)
fn winsize_event(w: &tauri::Window, e: &tauri::WindowEvent) {
    match e {
        tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) => {
            let off = |r: tauri::Result<bool>| r.unwrap_or(true);
            if !off(w.is_visible().map(|v| !v)) && !off(w.is_maximized()) && !off(w.is_fullscreen()) && !off(w.is_minimized()) {
                if let Ok(r) = win_rect(w.clone(), None) {
                    WIN_TRACK.lock().unwrap_or_else(|e| e.into_inner()).see(winsize::Rect { x: r.x, y: r.y, w: r.w, h: r.h });
                }
            }
        }
        // main thread: the cached rect (live_rect hops to the main thread and waits)
        tauri::WindowEvent::CloseRequested { .. } => match win_rect(w.clone(), None) {
            Ok(r) => winsize_save(w, r, "close"),
            Err(e) => eprintln!("[winsize] save skipped: rect unreadable ({e})"),
        },
        _ => {}
    }
}

/// write this window's record for its vault (MergeIn: stock's extra keys and
/// every other vault's record survive). Maximized/fullscreen: stock S7 — a
/// maximized window saves its NORMAL bounds, a fullscreen one its current rect.
fn winsize_save(w: &tauri::Window, cur: WinRect, why: &str) {
    use tauri::Manager;
    let Some(root) = cur_vault(&w.state::<Vault>()) else { return };
    let key = winsize_key(&root);
    let wayland = w.try_state::<DragProto>().map(|p| !p.x11).unwrap_or(false);
    let now = winsize::Rect { x: cur.x, y: cur.y, w: cur.w, h: cur.h };
    let track = WIN_TRACK.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let full = w.is_fullscreen().unwrap_or(false);
    let r = if cur.max && !full { track.normal(Some(now)) } else { Some(now) };
    let r = r.filter(|r| spawn::plausible_size(r.w, r.h)).or_else(|| track.normal(None));
    let Some(r) = r else {
        eprintln!("[winsize] save skipped why={why}: no plausible rect ({}x{}@{},{})", cur.w, cur.h, cur.x, cur.y);
        return;
    };
    let rec = winsize::record(r, cur.max, wayland);
    cfg_update(&[cfgstore::Op::MergeIn(winsize::KEY.into(), key.clone(), rec.clone())]);
    eprintln!("[winsize] save pid={} why={why} vault={key} rec={rec}", std::process::id());
}

/// item 14, child side, step 1: put the (hidden) window at the old window's
/// rect and show it. Idempotent; a no-op for a window not started by a switch
/// (that one is visible from the config already).
#[tauri::command]
fn switch_show(app: tauri::AppHandle) {
    let Some(sw) = SWITCHED.get() else { return };
    if SWITCH_SHOWN.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    use tauri::Manager;
    // vsfix: the span times the window placement + show (WM round trips the
    // user waits on during a switch); the early returns above are flag reads
    span_timed!("switch_show", {
        if let Some(w) = app.webview_windows().values().next() {
            let _ = w.set_position(tauri::LogicalPosition::new(sw.x as f64, sw.y as f64));
            let _ = w.set_size(tauri::LogicalSize::new(sw.w as f64, sw.h as f64));
            if sw.max {
                let _ = w.maximize();
            }
            let _ = w.show();
            let _ = w.set_focus();
        }
    });
    eprintln!("[vaultwin] switch: pid={} shown at {}x{}@{},{} max={}", std::process::id(), sw.w, sw.h, sw.x, sw.y, sw.max);
}

/// item 14, child side, step 2 (the UI calls it after two painted frames):
/// tell the old window it may go — `ready <token>` in OUR vault lock file.
#[tauri::command]
fn switch_ready(app: tauri::AppHandle, v: State<Vault>) {
    let Some(sw) = SWITCHED.get() else { return };
    switch_show(app);
    if SWITCH_DONE.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    // vsfix: the span times the lock-file write the old window is polling for
    match span_timed!("switch_ready", v.lock.get().map(|l| l.mark_ready(&sw.token))) {
        Some(Ok(())) => eprintln!("[vaultwin] switch: pid={} ready token={}", std::process::id(), sw.token),
        Some(Err(e)) => eprintln!("[vaultwin] switch: ready not written ({e}); the old window exits on its timeout"),
        None => eprintln!("[vaultwin] switch: no vault lock held; the old window exits on its timeout"),
    }
}

/// #281: map the vault-boot window (once; the caller won BOOT_GATE). Maximize first
/// when the restored record says so, so no resize is ever on screen. The log line carries
/// wall-clock ms (call / after show) so a startup trace can split boot time from map latency.
fn boot_show(app: &tauri::AppHandle, why: reveal::Why) {
    use tauri::Manager;
    let ms = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let t0 = ms();
    if let Some(w) = app.webview_windows().values().next() {
        if BOOT_MAX.load(std::sync::atomic::Ordering::SeqCst) {
            let _ = w.maximize();
        }
        let _ = w.show();
    }
    let t1 = ms();
    match why {
        reveal::Why::Ready => eprintln!("[reveal] pid={} shown: UI ready t_call_ms={} t_shown_ms={}", std::process::id(), t0, t1),
        reveal::Why::Timeout => eprintln!(
            "[reveal] pid={} UI did not report ready (no boot progress for {:?}, or {:?} hidden); showing anyway (fail open) t_call_ms={} t_shown_ms={}",
            std::process::id(),
            reveal::FALLBACK,
            reveal::CAP,
            t0,
            t1
        ),
    }
}

/// #281: the UI has the vault in (enterVault: layout, vault theme + snippets, tree,
/// restored tabs, the first note rendered). A switch-started window keeps its own
/// path (switch_show / switch_ready); the picker's window was never hidden.
#[tauri::command]
fn boot_reveal(app: tauri::AppHandle) {
    if !reveal::ready(&BOOT_GATE, |why| boot_show(&app, why)) && BOOT_GATE.armed() {
        // the fail-open timer already mapped it: say when the UI WAS in (a boot trace
        // splits a stalled boot from a slow one)
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        eprintln!("[reveal] pid={} UI ready after the fail-open show t_ready_ms={}", std::process::id(), ms);
    }
}

/// #281: one boot step is done (main.js boot IIFE + enterVault stages): the fail-open
/// timer restarts its stall window (reveal::Gate::progress). Cheap; the UI never awaits it.
#[tauri::command]
fn boot_progress() {
    BOOT_GATE.progress();
}

/// vault_rules + the lock probe + spawn: the ONE path that starts a window on
/// another vault, run in-process (unconfined) or by the spawner (confined).
/// vaultbleed B: refuse up front instead of spawning a child that would refuse
/// (and, for a switch, after this window had already exited).
fn spawn_checked(p: &Path, sw: Option<&spawn::Switch>) -> Result<u32, String> {
    vault_rules(p)?;
    if let Ok(c) = p.canonicalize() {
        // #144 toggle 12 "Restart now": the window restarting onto its own vault still holds
        // the lock; its child waits for it (boot) only while the pid the token names lives
        let restart = sw.and_then(|s| spawn::restart_of(&s.token)).is_some_and(spawn::alive);
        if !restart && vaultlock::held_in(&vaultlock::env_lock_dir(), &c) {
            return Err(format!("{} is {}", p.display(), vaultlock::DUP_MSG));
        }
    }
    spawn::open_in_new_process(p, sw)
}

/// vaultbleed D: what the unconfined spawner (spawner.rs) does for a confined
/// window. Every check runs HERE again — the request comes from a process the
/// sandbox exists to distrust.
struct LiveSpawner;

impl spawner::Handler for LiveSpawner {
    fn open(&self, p: &Path, sw: Option<&spawn::Switch>) -> Result<u32, String> {
        spawn_checked(p, sw)
    }
    fn create(&self, parent: &str, name: &str) -> Result<PathBuf, String> {
        make_vault_dir(parent, name)
    }
    fn cfg(&self, ops: &[cfgstore::Op]) -> Result<(), String> {
        cfgstore::update_in(&vaultlock::env_lock_dir(), &cfg_path(), ops).map(|_| ())
    }
    fn read_cfg(&self) -> serde_json::Value {
        cfgstore::read_value_in(&vaultlock::env_lock_dir(), &cfg_path())
    }
    fn list_dirs(&self, path: &str) -> Vec<String> {
        list_dirs_here(path)
    }
}

/// otel (R18): frontend spans (ui/otel.js) arrive in ONE batch per 250ms — [{name, traceId, spanId,
/// parentSpanId, startMs, endMs, attrs}] — and land in the same OPENSIDIAN_OTEL file as backend spans,
/// one OTLP/JSON request line per batch. Returns false when telemetry is off so the UI stops sending.
#[tauri::command]
fn log_spans(spans: Vec<serde_json::Value>) -> bool {
    perf::ui_spans(&spans);
    // TRUE unconditionally, and that is the perf-console change. The frontend
    // uses this reply to decide whether to keep measuring at all (ui/otel.js:
    // `on === false` makes every later call a no-op), and the slow-op console
    // warning needs UI spans in EVERY run, not only in runs that set
    // OPENSIDIAN_OTEL. ui_spans() above warns on a breach whether or not a trace
    // file is being written; returning perf::enabled() here would have switched
    // the whole feature off for ordinary users — the ones who actually feel the
    // lag. Cost when untraced: one IPC per 250ms while spans are being produced,
    // and no file I/O.
    true
}

/// graph-webgl: hidden hooks for the graph draw path. OPENSIDIAN_GRAPH_RENDERER=gl|2d forces a
/// renderer (tests); OPENSIDIAN_GRAPH_LOSE_CTX=1 makes the UI lose its WebGL context once the sim
/// settled (smoke graphgl: the 2D fallback must keep drawing).
/// OPENSIDIAN_GRAPH_SETTLE_TRACE=1 arms the per-step settle trace (gate phase graphsettle, ui/main.js
/// settleTest): one otel span per settle, numbers only. Unset, the UI keeps no trace.
#[tauri::command]
fn graph_renderer_pref() -> serde_json::Value {
    // #144 toggle 5: WebGL off (or forced off by HTML canvas / lockdown) = the 2D path, named
    let gl = security::effective(&cfg_value()).sec.webgl;
    serde_json::json!({
        "renderer": if gl { std::env::var("OPENSIDIAN_GRAPH_RENDERER").ok() } else { Some("2d".to_string()) },
        "security": if gl { serde_json::Value::Null } else { security::webgl_off_text().into() },
        "lose_ctx": std::env::var_os("OPENSIDIAN_GRAPH_LOSE_CTX").is_some(),
        "settle_trace": std::env::var("OPENSIDIAN_GRAPH_SETTLE_TRACE").as_deref() == Ok("1"),
    })
}

/// R34.18 inline-title TYPE PROBE — a test-only hook, OFF unless OPENSIDIAN_TYPEPROBE=1.
/// It buys the smoke two things it cannot get from outside the webview:
///   1. the census publishes [tty:]/[lpc:] — computed type of the rendered title
///      and of the caret surface, and the scroller's child-list signature;
///   2. three chords (ctrl+alt+shift+1/2/3) perturb the caret surface's type,
///      restore it, and move --font-text-size, so `fast titletype` can show its
///      own assertions going RED and back GREEN inside ONE run.
/// Gating it here (rather than publishing the tokens always) is deliberate: no
/// pre-existing phase's census string changes, so the gate keeps judging the
/// same bytes it judged before.
#[tauri::command]
fn type_probe() -> bool {
    std::env::var("OPENSIDIAN_TYPEPROBE").as_deref() == Ok("1")
}

/// themecsp RIG APPLICATOR — a test-only hook, OFF unless OPENSIDIAN_SMOKE_CSS=<path>.
/// It returns the contents of the named CSS file so the smoke can inject it as an
/// inline <style>: style-src 'unsafe-inline' means the STYLE is ALLOWED TO EXIST,
/// and the property the egress proof falsifies is that nothing inside it can REACH
/// the network. This models the threat (attacker-controlled CSS in the document)
/// with the CHEAPEST possible injector.
///   NOT a CSS loader: no product feature calls this, it is inert without the env
///   var, a shipped build never sets it, and it takes an absolute path the OPERATOR
///   chose (the test rig), never a vault-relative or user-influenced name. The
///   census then publishes body's computed style so a phase can prove an Obsidian-shaped
///   rule won a pixel (crit 5). Precedent: type_probe (OPENSIDIAN_TYPEPROBE), main.rs.
#[tauri::command]
fn smoke_css() -> Option<String> {
    let path = std::env::var("OPENSIDIAN_SMOKE_CSS").ok()?;
    std::fs::read_to_string(&path).ok()
}

/// F2 (dataloss-audit) test hook: the vault-switch race lives INSIDE the save
/// debounce window, so at 250ms it is not mechanically reproducible.
/// OPENSIDIAN_SAVE_MS widens the window for the smoke; every normal run gets
/// the default 250ms (the env var is absent, and out-of-range values are ignored).
#[tauri::command]
fn save_debounce_ms() -> u64 {
    std::env::var("OPENSIDIAN_SAVE_MS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|n| (1..=60_000).contains(n))
        .unwrap_or(250)
}

/// S4: the picker commands take arbitrary absolute paths from the webview.
/// Deny system trees and any dot-component (hidden dirs, `..`); /workspace
/// and $HOME stay browsable even when they sit under a denied prefix (e.g.
/// HOME=/root). /, /home, /mnt, /media, /run/media, /tmp remain open.
///
/// Windows: s::canonicalize yields \\?\D:\..., whose first component is a Prefix: that is how
/// an absolute path looks there, so it is allowed (refusing it refused every vault argument). The
/// system trees are the Windows ones, compared case-insensitively with the \\?\ form stripped.
fn picker_allows(p: &Path) -> bool {
    #[cfg(unix)]
    const DENY: [&str; 8] = ["/proc", "/sys", "/dev", "/etc", "/usr", "/boot", "/root", "/var"];
    if !p.is_absolute() {
        return false;
    }
    // macOS port: the system trees as canonicalize() spells them (/etc -> /private/etc, /var ->
    // /private/var) plus the macOS-only ones. /private/var/folders is the per-user $TMPDIR, the
    // twin of Linux's /tmp, which stays open like /tmp does.
    #[cfg(target_os = "macos")]
    {
        const MAC_DENY: [&str; 6] = ["/private/etc", "/private/var", "/System", "/Library", "/bin", "/sbin"];
        if MAC_DENY.iter().any(|d| p.starts_with(d)) && !p.starts_with("/private/var/folders") {
            if let Ok(h) = std::env::var("HOME") {
                if h.len() > 1 && p.starts_with(&h) {
                    return true;
                }
            }
            return false;
        }
    }
    if p.components().any(|c| match c {
        Component::Normal(s) => s.to_string_lossy().starts_with('.'),
        Component::RootDir => false,
        #[cfg(windows)]
        Component::Prefix(_) => false,
        _ => true, // `..`, `.`, prefixes
    }) {
        return false;
    }
    #[cfg(not(windows))]
    {
        if p.starts_with("/workspace") {
            return true;
        }
        let h = user_home();
        if h.len() > 1 && p.starts_with(&h) {
            return true;
        }
    }
    #[cfg(windows)]
    {
        // 09-F4 / RC3: the deny-list is checked on the CANONICAL spelling (8.3 aliases, `/`
        // separators and case all resolved), and only a plain local drive path gets that far:
        // UNC, \\?\UNC, \\.\ devices and \\?\GLOBALROOT are refused before any filesystem call
        // (a canonicalize of a UNC path is an SMB/WebDAV logon).
        if !win_disk_path(p) || p.components().any(|c| matches!(c, Component::Normal(s) if s.to_string_lossy().contains(':'))) {
            return false;
        }
        let Some(canon) = win_canonical_lower(p) else { return false };
        let home = win_norm(&user_home());
        if home.len() > 3 && win_under(&canon, &home) {
            return true;
        }
        !win_system_trees().iter().any(|d| win_under(&canon, d))
    }
    #[cfg(not(windows))]
    {
        !DENY.iter().any(|d| p.starts_with(d))
    }
}

/// 09-F1: the WebView2 permission gate. Without a `PermissionRequested` handler WebView2 shows its
/// own prompt (or replays a grant it saved in the profile for http://tauri.localhost), so the
/// Device access rows and the #136 microphone rule (devperm::decide) did not apply on Windows.
/// This registers ONE handler per webview that classifies the request (`kind`), asks
/// devperm::decide and writes the answer itself: Allow -> ALLOW only when the answer can be kept
/// out of the profile (SavesInProfile = FALSE), everything else -> DENY. Ask has no native consent
/// on Windows yet, so it is DENY (fail closed). The handler is a hand-built COM object (IUnknown +
/// Invoke) because the WebView2 binding crate is not a direct dependency; the slot numbers are the
/// vtable order of WebView2.h (public Microsoft headers):
///   ICoreWebView2: 3 get_Settings .. 23 add_PermissionRequested
///   ICoreWebView2PermissionRequestedEventArgs: 3 get_Uri, 4 get_PermissionKind,
///     5 get_IsUserInitiated, 6 get_State, 7 put_State, 8 GetDeferral; Args2: 9/10 Handled;
///     Args3: 11 get_SavesInProfile, 12 put_SavesInProfile
#[cfg(windows)]
mod wv2perm {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU32, Ordering};

    type Hr = i32;
    const S_OK: Hr = 0;
    const E_NOINTERFACE: Hr = 0x8000_4002_u32 as i32;
    const E_POINTER: Hr = 0x8000_4003_u32 as i32;

    #[repr(C)]
    #[derive(PartialEq, Eq, Clone, Copy, Debug)]
    pub struct Guid {
        d1: u32,
        d2: u16,
        d3: u16,
        d4: [u8; 8],
    }
    pub const IID_IUNKNOWN: Guid = Guid { d1: 0, d2: 0, d3: 0, d4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46] };
    /// ICoreWebView2PermissionRequestedEventHandler
    pub const IID_HANDLER: Guid = Guid { d1: 0x15e1_c6a3, d2: 0xc72a, d3: 0x4df3, d4: [0x91, 0xd7, 0xd0, 0x97, 0xfb, 0xec, 0x6b, 0xfd] };
    /// ICoreWebView2PermissionRequestedEventArgs3 (put_SavesInProfile). A runtime without it answers
    /// E_NOINTERFACE and every request is then denied (no grant that could outlive the decision).
    pub const IID_ARGS3: Guid = Guid { d1: 0xe616_70bb, d2: 0x778f, d3: 0x4ab9, d4: [0x89, 0xe4, 0x0d, 0xc2, 0x8c, 0x3b, 0xd8, 0xc8] };

    // COREWEBVIEW2_PERMISSION_KIND
    pub const K_MICROPHONE: i32 = 1;
    pub const K_CAMERA: i32 = 2;
    pub const K_GEOLOCATION: i32 = 3;
    pub const K_NOTIFICATIONS: i32 = 4;
    pub const K_CLIPBOARD_READ: i32 = 6;
    // COREWEBVIEW2_PERMISSION_STATE
    pub const S_ALLOW: i32 = 1;
    pub const S_DENY: i32 = 2;

    /// a WebView2 permission kind -> the devperm kind (anything not listed: Unknown = denied)
    pub fn kind(k: i32) -> crate::devperm::Kind {
        use crate::devperm::Kind;
        match k {
            K_MICROPHONE => Kind::UserMedia { audio: true, video: false, display: false },
            K_CAMERA => Kind::UserMedia { audio: false, video: true, display: false },
            K_GEOLOCATION => Kind::Geolocation,
            K_NOTIFICATIONS => Kind::Notification,
            K_CLIPBOARD_READ => Kind::Clipboard,
            _ => Kind::Unknown,
        }
    }

    /// the state written back: ALLOW only for Allow AND when the grant stays out of the profile
    pub fn state(d: crate::devperm::Decision, unsaved: bool) -> i32 {
        if d == crate::devperm::Decision::Allow && unsaved { S_ALLOW } else { S_DENY }
    }

    #[repr(C)]
    struct Vtbl {
        query_interface: unsafe extern "system" fn(*mut Handler, *const Guid, *mut *mut c_void) -> Hr,
        add_ref: unsafe extern "system" fn(*mut Handler) -> u32,
        release: unsafe extern "system" fn(*mut Handler) -> u32,
        invoke: unsafe extern "system" fn(*mut Handler, *mut c_void, *mut c_void) -> Hr,
    }

    #[repr(C)]
    pub struct Handler {
        vtbl: *const Vtbl,
        refs: AtomicU32,
        label: String,
    }

    static VTBL: Vtbl = Vtbl { query_interface: qi, add_ref, release, invoke };

    unsafe extern "system" fn qi(this: *mut Handler, iid: *const Guid, out: *mut *mut c_void) -> Hr {
        if out.is_null() || iid.is_null() {
            return E_POINTER;
        }
        // SAFETY: COM contract: `iid` and `out` are valid pointers supplied by the caller
        unsafe {
            if *iid == IID_IUNKNOWN || *iid == IID_HANDLER {
                add_ref(this);
                *out = this.cast();
                S_OK
            } else {
                *out = std::ptr::null_mut();
                E_NOINTERFACE
            }
        }
    }
    unsafe extern "system" fn add_ref(this: *mut Handler) -> u32 {
        // SAFETY: `this` is a live Handler (COM: the caller holds a reference)
        unsafe { (*this).refs.fetch_add(1, Ordering::Relaxed) + 1 }
    }
    unsafe extern "system" fn release(this: *mut Handler) -> u32 {
        // SAFETY: `this` is a live Handler; the last Release frees the Box made in `new`
        unsafe {
            let n = (*this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
            if n == 0 {
                drop(Box::from_raw(this));
            }
            n
        }
    }

    /// slot `n` of the COM object `obj`'s vtable
    unsafe fn slot(obj: *mut c_void, n: usize) -> *const c_void {
        // SAFETY: caller passes a live COM interface pointer with at least n+1 slots
        unsafe { *(*(obj as *const *const *const c_void)).add(n) }
    }

    /// ask Args3 to keep the answer out of the profile; true only when that worked
    unsafe fn unsaved(args: *mut c_void) -> bool {
        type Qi = unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hr;
        type Rel = unsafe extern "system" fn(*mut c_void) -> u32;
        type PutBool = unsafe extern "system" fn(*mut c_void, i32) -> Hr;
        // SAFETY: `args` is the live event-args interface WebView2 passed to Invoke
        unsafe {
            let q: Qi = std::mem::transmute(slot(args, 0));
            let mut a3: *mut c_void = std::ptr::null_mut();
            if q(args, &IID_ARGS3, &mut a3) != S_OK || a3.is_null() {
                return false;
            }
            let put: PutBool = std::mem::transmute(slot(a3, 12));
            let ok = put(a3, 0) == S_OK;
            let rel: Rel = std::mem::transmute(slot(a3, 2));
            rel(a3);
            ok
        }
    }

    unsafe extern "system" fn invoke(this: *mut Handler, _sender: *mut c_void, args: *mut c_void) -> Hr {
        if args.is_null() {
            return E_POINTER;
        }
        type GetI32 = unsafe extern "system" fn(*mut c_void, *mut i32) -> Hr;
        type PutI32 = unsafe extern "system" fn(*mut c_void, i32) -> Hr;
        // SAFETY: `this` is our live Handler, `args` the live event args (COM contract)
        unsafe {
            let get_kind: GetI32 = std::mem::transmute(slot(args, 4));
            let put_state: PutI32 = std::mem::transmute(slot(args, 7));
            let mut k = 0i32;
            // a kind that cannot be read is Unknown: denied
            let kd = if get_kind(args, &mut k) == S_OK { kind(k) } else { crate::devperm::Kind::Unknown };
            let label = &(*this).label;
            let (rows, lockdown) = crate::devperm::current();
            let d = crate::devperm::decide(label, kd, rows, lockdown, std::time::Instant::now());
            let st = state(d, d == crate::devperm::Decision::Allow && unsaved(args));
            eprintln!("[devperm] webview2 kind {k} in {label}: {d:?} -> {}", if st == S_ALLOW { "Allow" } else { "Deny" });
            put_state(args, st)
        }
    }

    /// a new handler (one reference, owned by the caller)
    pub fn new(label: &str) -> *mut Handler {
        Box::into_raw(Box::new(Handler { vtbl: &VTBL, refs: AtomicU32::new(1), label: label.to_string() }))
    }

    /// drop the caller's reference
    pub fn put(h: *mut Handler) -> u32 {
        // SAFETY: `h` came from `new` and the caller still owns one reference
        unsafe { release(h) }
    }

    /// register the gate on `core` (a raw ICoreWebView2*); Err(HRESULT) when WebView2 refused it
    pub unsafe fn register(core: *mut c_void, label: &str) -> Result<(), Hr> {
        type Add = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> Hr;
        let h = new(label);
        let mut token = 0i64;
        // SAFETY: `core` is a live ICoreWebView2; add_PermissionRequested AddRefs the handler
        let hr = unsafe {
            let add: Add = std::mem::transmute(slot(core, 23));
            add(core, h.cast(), &mut token)
        };
        put(h);
        if hr == S_OK { Ok(()) } else { Err(hr) }
    }

    /// install the gate on the window's webview, then `done` (on the UI thread). A webview the gate
    /// could not be registered on never runs `done` (the recorder start then fails closed).
    pub fn install_then<R: tauri::Runtime>(w: &tauri::WebviewWindow<R>, done: impl FnOnce() + Send + 'static) {
        let label = w.label().to_string();
        let r = w.with_webview(move |pw| {
            use windows::core::Interface;
            // SAFETY: UI thread (with_webview); the controller and its webview are alive for the call
            let core = unsafe { pw.controller().CoreWebView2() };
            match core {
                Ok(core) => match unsafe { register(core.as_raw(), &label) } {
                    Ok(()) => {
                        eprintln!("[devperm] {label}: webview2 permission gate connected");
                        done();
                    }
                    Err(hr) => eprintln!("[devperm] {label}: webview2 permission gate NOT connected (0x{hr:08x})"),
                },
                Err(e) => eprintln!("[devperm] {label}: no CoreWebView2 ({e})"),
            }
        });
        if let Err(e) = r {
            eprintln!("[devperm] gate not installed: {e}");
        }
    }
}

/// RC3: `p` is a plain local drive path, `X:\...` or `\\?\X:\...`: no UNC (`\\host\share`,
/// `\\?\UNC\...`), no device namespace (`\\.\`), no other verbatim root (`\\?\GLOBALROOT`,
/// `\\?\Volume{..}`), no drive-relative `X:foo`. Purely lexical: it touches nothing.
#[cfg(windows)]
fn win_disk_path(p: &Path) -> bool {
    use std::path::Prefix;
    let mut c = p.components();
    matches!(c.next(), Some(Component::Prefix(px)) if matches!(px.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        && matches!(c.next(), Some(Component::RootDir))
}

/// a path string as compared on Windows: `\\?\` stripped, `/` -> `\`, ASCII-lowercased, no
/// trailing separator (except the drive root's)
#[cfg(any(windows, test))]
fn win_norm(s: &str) -> String {
    let s = s.strip_prefix(r"\\?\").unwrap_or(s).replace('/', "\\").to_ascii_lowercase();
    let t = s.trim_end_matches('\\');
    if t.len() == 2 && t.ends_with(':') { format!("{t}\\") } else { t.to_string() }
}

/// `p` is `d` or lies below it (component-wise, both already win_norm'ed)
#[cfg(any(windows, test))]
fn win_under(p: &str, d: &str) -> bool {
    if d.is_empty() {
        return false;
    }
    p == d || p.strip_prefix(d).is_some_and(|r| d.ends_with('\\') || r.starts_with('\\'))
}

/// the canonical, win_norm'ed form of a disk path: the longest existing ancestor is canonicalized
/// (long names, real case) and the not-yet-existing rest appended. None when a symbolic link sits
/// on the way (its target could be a UNC share: following it IS the network logon) or when
/// canonicalize lands off a local drive.
#[cfg(windows)]
fn win_canonical_lower(p: &Path) -> Option<String> {
    let mut acc = PathBuf::new();
    for c in p.components() {
        acc.push(c.as_os_str());
        if !matches!(c, Component::Normal(_)) {
            continue; // the drive root itself (a bare `C:` would be the drive's current directory)
        }
        match fs::symlink_metadata(&acc) {
            Ok(m) if m.file_type().is_symlink() => return None,
            Ok(_) => {}
            Err(_) => break, // the rest does not exist yet
        }
    }
    let mut base = p.to_path_buf();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(mut c) = base.canonicalize() {
            if !win_disk_path(&c) {
                return None;
            }
            for r in rest.iter().rev() {
                c.push(r);
            }
            return Some(win_norm(&c.to_string_lossy()));
        }
        match base.file_name() {
            Some(n) => rest.push(n.to_os_string()),
            None => return Some(win_norm(&p.to_string_lossy())), // nothing exists (no such drive)
        }
        if !base.pop() {
            return Some(win_norm(&p.to_string_lossy()));
        }
    }
}

/// the system trees a vault may not be: the fixed C: spellings plus wherever this machine's
/// environment says Windows and the program folders are (a system drive other than C:)
#[cfg(windows)]
fn win_system_trees() -> Vec<String> {
    let mut v: Vec<String> = [r"C:\Windows", r"C:\Program Files", r"C:\Program Files (x86)", r"C:\ProgramData"].iter().map(|s| win_norm(s)).collect();
    for k in ["SystemRoot", "windir", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "ProgramData", "CommonProgramFiles"] {
        if let Some(e) = std::env::var_os(k) {
            let e = PathBuf::from(e);
            if win_disk_path(&e) {
                let n = e.canonicalize().map(|c| win_norm(&c.to_string_lossy())).unwrap_or_else(|_| win_norm(&e.to_string_lossy()));
                if n.len() > 3 && !v.contains(&n) {
                    v.push(n);
                }
            }
        }
    }
    v
}

/* ---- vaultarg: `opensidian <dir>` opens <dir> (contract docs/vaultarg/README.md) ----
   argv is untrusted: read raw (args_os, no parser crate), canonicalized ONCE,
   then the SAME rules the picker's pick_vault applies (vault_rules). Resolved in
   main() BEFORE sandbox::enforce so landlock confines to the argument's vault. */

/// the checks pick_vault applies to a path, shared with the argv boot (README §4)
fn vault_rules(p: &Path) -> Result<(), String> {
    if !picker_allows(p) {
        return Err(format!("not allowed as a vault: {}", p.display())); // S4
    }
    if !p.is_dir() {
        return Err(format!("not a directory: {}", p.display()));
    }
    Ok(())
}

/// README §1: flags (leading '-') are ignored; the FIRST other arg is the
/// candidate, further ones are ignored. Pure: returns the stderr notes too.
fn argv_pick(args: &[std::ffi::OsString]) -> (Option<std::ffi::OsString>, Vec<String>) {
    let mut cand = None;
    let mut notes = Vec::new();
    for a in args {
        let lossy = a.to_string_lossy();
        if lossy.starts_with('-') {
            notes.push(format!("ignoring flag '{lossy}'"));
        } else if cand.is_none() {
            cand = Some(a.clone());
        } else {
            notes.push(format!("ignoring extra argument '{lossy}'"));
        }
    }
    (cand, notes)
}

/// README §3-§5: argv candidate -> canonical vault dir, or the reason it is
/// not one. Creates nothing, persists nothing.
fn resolve_vault_arg(a: &std::ffi::OsStr) -> Result<PathBuf, String> {
    let s = a.to_str().ok_or_else(|| "not valid UTF-8".to_string())?;
    if s.is_empty() {
        return Err("empty path".into());
    }
    let p = fs::canonicalize(s).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "does not exist".to_string(),
        _ => e.to_string(),
    })?;
    vault_rules(&p)?;
    if !sandbox::allows(&p) {
        return Err("outside the sandbox".into());
    }
    Ok(shown_vault_path(p)) // Windows: D:\notes, not \\?\D:\notes (the same directory)
}

/// the one-shot in-app reason for a rejected vault argument (README §5)
static BOOT_NOTICE: Mutex<Option<String>> = Mutex::new(None);

/// vaultarg: the UI takes the rejected-argument reason ONCE at boot
#[tauri::command]
fn boot_notice() -> Option<String> {
    BOOT_NOTICE.lock().ok().and_then(|mut g| g.take())
}

/// README §2 precedence for the argument: VAULT_DIR set -> ignored; valid ->
/// persisted + returned; invalid -> reason on stderr + BOOT_NOTICE, None.
fn argv_vault(args: &[std::ffi::OsString], env_set: bool) -> Option<PathBuf> {
    let (cand, notes) = argv_pick(args);
    for n in notes {
        eprintln!("opensidian: {n}");
    }
    let a = cand?;
    if env_set {
        eprintln!("opensidian: VAULT_DIR is set, ignoring vault argument '{}'", a.to_string_lossy());
        return None;
    }
    match resolve_vault_arg(&a) {
        Ok(p) => {
            eprintln!("opensidian: vault argument opens {}", p.display());
            persist_vault(&p);
            Some(p)
        }
        Err(r) => {
            let m = format!("vault argument '{}' not opened: {r}", a.to_string_lossy());
            eprintln!("opensidian: {m}");
            if let Ok(mut g) = BOOT_NOTICE.lock() {
                *g = Some(m);
            }
            None
        }
    }
}

#[tauri::command]
fn home_dir() -> String {
    user_home()
}

/// Windows: ask for a folder with the system's own dialog (pick_win.rs), modal
/// to this window. Ok(None) = cancelled. The answer is only a PROPOSAL: the
/// page hands it to pick_vault / create_vault, where the vault rules decide.
/// Elsewhere the in-app list is the picker; the page never calls this there
/// (ui/main.js OS_WIN).
#[tauri::command]
async fn pick_folder(win: tauri::Window, title: Option<String>, start: Option<String>) -> Result<Option<String>, String> {
    #[cfg(windows)]
    {
        // 05-F1 / 08-F5: nothing the caller sends reaches the shell unchecked. The title is one of
        // the page's two fixed strings (a plugin cannot word a system dialog); the start folder
        // must be a plain local `X:\...` directory, checked lexically BEFORE any filesystem call
        // (SHCreateItemFromParsingName binds a UNC / WebDAV / shell: name, which is a network
        // logon before the dialog exists), and is dropped once community code ran in this page.
        // One dialog at a time.
        static OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        struct Slot;
        impl Drop for Slot {
            fn drop(&mut self) {
                OPEN.store(false, std::sync::atomic::Ordering::SeqCst);
            }
        }
        if OPEN.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return Err("a folder dialog is already open".into());
        }
        let slot = Slot;
        let owner = win.hwnd().map(|h| h.0 as isize).unwrap_or(0);
        let title = pick_title(title.as_deref()).to_string();
        let tainted = security::REALM_PLUGIN.load(std::sync::atomic::Ordering::SeqCst);
        let start = start.filter(|s| !tainted && pick_start_ok(s));
        let r = tauri::async_runtime::spawn_blocking(move || pick_win::pick_folder(owner, title, start)).await.map_err(|e| e.to_string());
        drop(slot);
        r?
    }
    #[cfg(not(windows))]
    {
        let _ = (win, title, start);
        Err("no system folder dialog on this platform".into())
    }
}

/// 05-F1: the folder dialog's title, from the page's two fixed strings only
#[cfg(any(windows, test))]
fn pick_title(t: Option<&str>) -> &'static str {
    match t {
        Some("Choose where to create the vault") => "Choose where to create the vault",
        Some("Open folder as vault") => "Open folder as vault",
        _ => "Choose a folder",
    }
}

/// 05-F1 / 08-F5, lexical half: `X:\...` with nothing a shell parser would read as a network,
/// device, stream or namespace name (`\\`, `/`, a second `:`, wildcards, controls). Touches nothing.
#[cfg(any(windows, test))]
fn pick_start_lexical(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && b[2] == b'\\'
        && !s[2..].contains([':', '/', '*', '?', '"', '<', '>', '|'])
        && !s.contains(r"\\")
        && !s.chars().any(|c| c.is_control())
}

/// the folder dialog's start folder: lexically a local drive path, no symbolic link on the way
/// (its target could be a share), and an existing directory
#[cfg(windows)]
fn pick_start_ok(s: &str) -> bool {
    let p = Path::new(s);
    pick_start_lexical(s) && win_disk_path(p) && win_canonical_lower(p).is_some() && p.is_dir()
}

/// S1: the only way an external URL leaves the app — the webview never
/// navigates (on_navigation + main.js capture). Scheme re-checked here: the
/// DOM is attacker-influenced, the render allowlist is not the trust boundary.
fn check_external(url: &str) -> Result<(), String> {
    if ext_ok(url, false) { Ok(()) } else { Err(format!("blocked scheme: {url}")) }
}

/* #144 toggle 3: while offline mode is on, a link still opens in the system browser
   (operator decision) — after a NATIVE confirm naming the toggle, so a plugin calling this
   command cannot open the browser silently. Online: exactly today's behaviour, no question. */
#[tauri::command]
async fn open_external(win: tauri::Window, url: String) -> Result<(), String> {
    check_external(&url)?;
    if let Err(e) = net_allowed("open in browser") {
        let slot = consent::admit()?;
        if !consent::ask(slot, win, consent::Kind::OfflineOpen, consent::offline_open_question(&url)).await? {
            eprintln!("[sec] open_external while offline: cancelled");
            return Err(e);
        }
    }
    open_external_now(url)
}

/// Windows: ShellExecuteW, the URL one LPCWSTR parameter, never a cmd.exe command line (&, `|` and
/// quotes in a note link cannot be re-parsed as a command).
#[cfg(windows)]
fn open_external_now(url: String) -> Result<(), String> {
    check_external(&url)?;
    // 06-W6-5: the handler's "%1" is the only quoting, so a quote, space or control character
    // could split the argument (mailto: -> classic Outlook `/m "%1"`): refused, and http(s) goes
    // out re-serialised by the URL parser
    if !win_url_clean(&url) {
        return Err(format!("not a clean URL (quote, space or control character): {url}"));
    }
    let l = url.to_ascii_lowercase();
    let url = if l.starts_with("http://") || l.starts_with("https://") { tauri::Url::parse(&url).map_err(|e| e.to_string())?.to_string() } else { url };
    win_shell_execute(std::ffi::OsStr::new(&url), "open")
}

/// Open a path or URL with the Windows shell (no cmd.exe command line).
#[cfg(windows)]
fn win_shell_execute(target: &std::ffi::OsStr, op: &str) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(hwnd: *mut core::ffi::c_void, op: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: i32) -> isize;
    }
    let wide = |s: &std::ffi::OsStr| {
        let mut v: Vec<u16> = s.encode_wide().collect();
        v.push(0);
        v
    };
    let (file, operation) = (wide(target), wide(std::ffi::OsStr::new(op)));
    // 06-W6-6: on its own thread with COM initialised single-threaded (what the ShellExecute docs
    // ask for: handlers and shell extensions may be COM objects), never on an async worker.
    // SAFETY: NUL-terminated wide strings outlive the call; the unused arguments are null.
    let r = win_sta(move || unsafe { ShellExecuteW(std::ptr::null_mut(), operation.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), 1 /* SW_SHOWNORMAL */) })?;
    // ShellExecute returns a value > 32 on success.
    if (r as usize) <= 32 {
        return Err(format!("ShellExecuteW: {r}"));
    }
    Ok(())
}

/// 06-W6-6: run `f` on a fresh thread that has called
/// CoInitializeEx(COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE), as the ShellExecute docs
/// require, and wait for it. COM that cannot be initialised is an Err, never a call without it.
#[cfg(windows)]
fn win_sta<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(reserved: *mut core::ffi::c_void, coinit: u32) -> i32;
        fn CoUninitialize();
    }
    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
    std::thread::Builder::new()
        .name("os-shell-sta".into())
        .spawn(move || {
            // SAFETY: plain Win32 call on this thread, reserved pointer null
            let hr = unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
            if hr < 0 {
                return Err(format!("CoInitializeEx: {hr:#x}"));
            }
            let out = f();
            // SAFETY: balances the successful CoInitializeEx above, on the same thread
            unsafe { CoUninitialize() };
            Ok(out)
        })
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|_| "shell thread panicked".to_string())?
}

/// 06-W6-2: file types Windows' "open" verb RUNS (or that make Explorer, mmc, mshta, WSH, the
/// installer, a mount or a remote connection act on attacker-written bytes) instead of showing
/// them. A vault file of one of these types is never handed to ShellExecute; the app's own PATHEXT
/// is added at run time (win_shell_ext_ok).
#[cfg(any(windows, test))]
const WIN_RUNS: &[&str] = &[
    "exe", "com", "bat", "cmd", "scr", "pif", "cpl", "msc", "msi", "msp", "mst", "hta", "js", "jse", "vbs", "vbe", "vb", "wsf", "wsh", "ws", "wsc", "sct",
    "ps1", "ps1xml", "ps2", "ps2xml", "psc1", "psc2", "psd1", "psm1", "lnk", "url", "website", "appref-ms", "application", "xbap", "gadget",
    "settingcontent-ms", "library-ms", "search-ms", "searchconnector-ms", "reg", "inf", "scf", "shb", "shs", "jar", "diagcab", "diagpkg", "msix",
    "msixbundle", "appx", "appxbundle", "appinstaller", "chm", "hlp", "iso", "img", "vhd", "vhdx", "rdp", "theme", "themepack", "deskthemepack", "xll",
    "dll", "ocx", "sys", "drv", "job", "ins", "isp", "py", "pyw", "pyz", "pyzw", "pl", "rb", "sh", "msh", "msh1", "msh2", "mshxml", "msh1xml", "msh2xml",
    "cer", "crt", "der", "p7b", "p7c", "pfx", "p12", "mof", "plg", "ade", "adp", "mda", "mdb", "mde", "mdt", "mdw", "mdz", "accde", "accdr", "accda",
];

/// 06-W6-2: a name ShellExecute may open: its type is not one that runs. Windows drops trailing
/// dots and spaces when it resolves a name (`x.lnk. ` IS x.lnk), so they are dropped here first;
/// an alternate stream (`x.txt:y.exe`) is refused outright.
#[cfg(any(windows, test))]
fn win_shell_ext_ok_in(name: &str, pathext: &str) -> bool {
    if name.contains(':') {
        return false;
    }
    let n = name.trim_end_matches(['.', ' ']).to_ascii_lowercase();
    let Some((_, ext)) = n.rsplit_once('.') else { return true };
    let ext = ext.trim();
    !WIN_RUNS.contains(&ext) && !pathext.to_ascii_lowercase().split(';').any(|p| p.trim_start_matches('.') == ext && !ext.is_empty())
}

#[cfg(windows)]
fn win_shell_ext_ok(name: &str) -> bool {
    win_shell_ext_ok_in(name, &std::env::var("PATHEXT").unwrap_or_default())
}

/// 06-W6-5: a URL handed to ShellExecute is substituted into the handler's registered command
/// line ("%1"), so nothing in it may end or split an argument: no quote, no whitespace, no
/// control character. http(s) must also parse as a URL.
#[cfg(any(windows, test))]
fn win_url_clean(u: &str) -> bool {
    if u.is_empty() || u.chars().any(|c| c == '"' || c.is_whitespace() || c.is_control()) {
        return false;
    }
    let l = u.to_ascii_lowercase();
    if l.starts_with("http://") || l.starts_with("https://") {
        return tauri::Url::parse(u).is_ok();
    }
    l.starts_with("mailto:")
}

/// 06-W6-1 / 06-W6-2 / 06-W6-5: what desk_shell may hand to ShellExecute on Windows, decided on
/// the plugin's own string BEFORE desk_proc::shell_prepare (whose canonicalize of a UNC or WebDAV
/// name is an NTLM logon to that host, before any dialog and past the network toggles):
///   external: http/https/mailto only, clean (win_url_clean); every other scheme (file:,
///             search-ms:, ms-*:, a drive letter read as a scheme ...) is refused.
///   path / reveal / vault: a plain local drive path (no UNC, \\?\UNC, \\.\, GLOBALROOT, no
///             stream), no symbolic link on the way (its target could be a share), and not a type
///             that runs (WIN_RUNS, PATHEXT).
#[cfg(windows)]
fn win_shell_gate(root: &Path, op: &str, target: &str) -> Result<(), String> {
    match op {
        "external" => {
            let scheme = target.split(':').next().unwrap_or("").to_ascii_lowercase();
            if !matches!(scheme.as_str(), "http" | "https" | "mailto") {
                return Err(format!("EPERM: on Windows only http(s) and mailto URLs are opened: {target}"));
            }
            if !win_url_clean(target) {
                return Err(format!("EINVAL: not a clean URL (quote, space or control character): {target}"));
            }
            Ok(())
        }
        "path" | "reveal" | "vault" => {
            let p = if op == "vault" { root.join(target) } else { desk_proc::map_cwd(root, Some(target)) };
            if !win_disk_path(&p) || p.components().any(|c| matches!(c, Component::Normal(s) if s.to_string_lossy().contains(':'))) {
                return Err(format!("EPERM: not a local drive path: {target}"));
            }
            if win_canonical_lower(&p).is_none() {
                return Err(format!("EPERM: a symbolic link is on the way: {target}"));
            }
            let opened = if op == "reveal" { p.parent().map(Path::to_path_buf).unwrap_or(p) } else { p };
            match opened.file_name() {
                Some(n) if !win_shell_ext_ok(&n.to_string_lossy()) => Err(format!("EPERM: this type of file runs a program when opened: {target}")),
                _ => Ok(()),
            }
        }
        _ => Ok(()), // shell_target refuses an unknown op
    }
}

/// the same rule once more on the exact string ShellExecute gets (t.arg: the canonical path, or
/// the URL), right before the call
#[cfg(windows)]
fn win_exec_target_ok(arg: &str) -> Result<(), String> {
    let l = arg.to_ascii_lowercase();
    let ok = if l.starts_with("http://") || l.starts_with("https://") || l.starts_with("mailto:") {
        win_url_clean(arg)
    } else {
        let p = Path::new(arg);
        win_disk_path(p) && p.file_name().map_or(true, |n| win_shell_ext_ok(&n.to_string_lossy()))
    };
    if ok { Ok(()) } else { Err(format!("EPERM: not opened: {arg}")) }
}

#[cfg(unix)]
fn open_external_now(url: String) -> Result<(), String> {
    check_external(&url)?;
    // std::process::Command only — no shell, no opener plugin. Missing xdg-open
    // (headless smoke, minimal hosts) is a plain Err, never a fallback.
    // macOS: /usr/bin/open hands the URL to the default browser (Launch Services)
    let opener = if cfg!(target_os = "macos") { "/usr/bin/open" } else { "xdg-open" };
    std::process::Command::new(opener)
        .arg(&url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("{opener}: {e}"))
}

#[tauri::command]
fn list_dirs(path: String) -> Vec<String> {
    span_timed!("list_dirs", match spawner::client() {
        // vaultbleed D: a confined window has no right to list outside its
        // vault (no $HOME ReadDir — it was recursive, so it listed every
        // other vault too); the unconfined spawner lists for its picker
        Some(c) => c.list_dirs(&path).unwrap_or_else(|e| {
            eprintln!("[spawner] list_dirs {path}: {e}");
            vec![]
        }),
        None => list_dirs_here(&path),
    })
}

/// the picker listing itself (S4 rules), in-process or in the spawner
fn list_dirs_here(path: &str) -> Vec<String> {
    {
        if !picker_allows(Path::new(&path)) {
            return vec![]; // S4: the picker just shows ".." there
        }
        let mut v: Vec<String> = fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| !n.starts_with('.'))
            .collect();
        v.sort();
        v
    }
}


/// html-escape for text content and attribute values (H1 fix)
fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// R10.1 link label: alias wins; `[[#H]]` shows "H"; otherwise the raw target
/// (LP keeps the '#', reading view joins with " > " like Obsidian)
fn link_label(note: &str, anchor: &str, alias: &str, reading: bool) -> String {
    if !alias.is_empty() {
        alias.to_string()
    } else if note.is_empty() {
        anchor.trim_start_matches('#').to_string()
    } else if reading {
        format!("{note}{}", anchor.replace('#', " > "))
    } else {
        format!("{note}{anchor}")
    }
}

/// scan coalesced text for [[wikilinks]], emitting escaped anchors (H1 fix).
/// data-note = note part (empty = same note), data-anchor = heading text or
/// ^blockid (no leading '#') so the frontend can scroll after navigating.
fn linkify(buf: &str, notes: &[String], imgs: &[String], reading: bool, urls: bool, evs: &mut Vec<Event>) {
    let mut rest = buf;
    while let Some(i) = rest.find("[[") {
        let Some(j) = rest[i + 2..].find("]]") else { break };
        let l = &rest[i + 2..i + 2 + j];
        let (note, anchor, alias) = link_parts(l);
        // R29.1 `![[pic.png]]`: the bang belongs to the embed, so it must not
        // be emitted as text. Only IMAGE extensions take this branch — a note
        // embed `![[Second Note]]` stays the link it is today (req 410).
        if i > 0 && rest.as_bytes()[i - 1] == b'!' && anchor.is_empty() && is_img_target(note) {
            tagify_urls(&rest[..i - 1], urls, evs);
            let alt = if alias.is_empty() { note } else { alias };
            evs.push(Event::Html(image_html(imgs, note, alt).into()));
            rest = &rest[i + 2 + j + 2..];
            continue;
        }
        // pdfembed `![[f.pdf]]`, `![[f.pdf#page=3]]`, `![[f.pdf#height=400|a]]`:
        // unlike an image the anchor is allowed — it IS the page/height.
        if i > 0 && rest.as_bytes()[i - 1] == b'!' && is_pdf_target(note) {
            tagify_urls(&rest[..i - 1], urls, evs);
            let alt = if alias.is_empty() { note } else { alias };
            evs.push(Event::Html(pdf_html(imgs, note, anchor, alt).into()));
            rest = &rest[i + 2 + j + 2..];
            continue;
        }
        // #116 `![[Recording 20261115.webm]]`: an audio player (no anchor form), ui/editor.js fills it
        if i > 0 && rest.as_bytes()[i - 1] == b'!' && anchor.is_empty() && is_audio_target(note) {
            tagify_urls(&rest[..i - 1], urls, evs);
            let alt = if alias.is_empty() { note } else { alias };
            evs.push(Event::Html(audio_html(note, alt).into()));
            rest = &rest[i + 2 + j + 2..];
            continue;
        }
        tagify_urls(&rest[..i], urls, evs);
        let cls = if note.is_empty() || resolve(notes, l).is_some() {
            "wiki"
        } else {
            "wiki wiki-unresolved"
        };
        evs.push(Event::Html(
            format!(
                "<a href=\"#\" class=\"{cls}\" data-note=\"{}\" data-anchor=\"{}\">{}</a>",
                esc(note),
                esc(anchor.trim_start_matches('#')),
                esc(&link_label(note, anchor, alias, reading))
            )
            .into(),
        ));
        rest = &rest[i + 2 + j + 2..];
    }
    if !rest.is_empty() {
        tagify_urls(rest, urls, evs);
    }
}

/// R10.3 block id: ` ^id` (letters/digits/-) at the very end of a block ->
/// (text without it, id). Obsidian hides it in reading view, shows a small grey
/// label in LP — both via CSS on span.blockid.
fn split_block_id(s: &str) -> Option<(&str, &str)> {
    let t = s.trim_end();
    let i = t.rfind(" ^")?;
    let id = &t[i + 2..];
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    Some((&t[..i], id))
}

/// listlinks REQ-4: bare `http://` / `https://` URLs in plain text -> (start,
/// end) byte spans, GFM extended-autolink style: the URL starts at the string
/// start or after whitespace / `(` / `*` / `_` / `~` / `"`, runs to the next
/// whitespace or `<`, then sheds trailing `?!.,:;*_~'"` and any `)` that has no
/// matching `(` inside the URL. Only ever fed text that is not code and not
/// inside a link (render_with_br passes `urls=false` there), so a URL in a code
/// span or in a link label stays literal.
fn url_spans(s: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut from = 0;
    while from < s.len() {
        let hit = ["https://", "http://"]
            .iter()
            .filter_map(|p| s[from..].find(p).map(|i| from + i))
            .min();
        let Some(a) = hit else { break };
        let ok_before = a == 0
            || s[..a].chars().next_back().is_some_and(|c| c.is_whitespace() || matches!(c, '(' | '*' | '_' | '~' | '"'));
        let mut b = s[a..].find(|c: char| c.is_whitespace() || c == '<').map_or(s.len(), |i| a + i);
        loop {
            let t = &s[a..b];
            match t.chars().next_back() {
                Some('?' | '!' | '.' | ',' | ':' | ';' | '*' | '_' | '~' | '\'' | '"') => b -= 1,
                Some(')') if t.matches(')').count() > t.matches('(').count() => b -= 1,
                _ => break,
            }
        }
        let scheme = if s[a..].starts_with("https://") { 8 } else { 7 };
        if ok_before && b > a + scheme {
            out.push((a, b));
            from = b;
        } else {
            from = a + scheme;
        }
    }
    out
}

/// listlinks REQ-3: the target of a scheme-less markdown link `[label](Note.md)`
/// as a wikilink token `note#anchor` — %XX decoded, a trailing `.md` dropped,
/// `./` prefix dropped. Never becomes an href (S1): the anchor it feeds is
/// `href="#"` + data-note, exactly like a wikilink.
fn md_link_target(dest: &str) -> String {
    let b = dest.as_bytes();
    let mut v = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                v.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        v.push(b[i]);
        i += 1;
    }
    let d = String::from_utf8_lossy(&v).into_owned();
    let d = d.strip_prefix("./").unwrap_or(&d).to_string();
    let (note, anchor) = match d.find('#') {
        Some(i) => (d[..i].to_string(), d[i..].to_string()),
        None => (d, String::new()),
    };
    let note = note.strip_suffix(".md").map(str::to_string).unwrap_or(note);
    format!("{note}{anchor}")
}

/// listlinks REQ-3 guard: which scheme-less markdown link targets may become an
/// internal link. No ':' anywhere (a scheme in disguise stays S1 literal text),
/// no absolute path, no `..` segment (a note link never walks out of the vault;
/// those stay literal text exactly as before).
fn md_link_internal_ok(dest: &str) -> bool {
    let d = md_link_target(dest);
    !dest.is_empty()
        && !dest.contains(':')
        && !d.contains(':')
        && !d.starts_with('/')
        && !d.starts_with('\\')
        && !d.split(['/', '\\']).any(|s| s == "..")
}

/// text -> Text / bare-URL anchors (REQ-4, when `urls`) / tag pills
fn tagify_urls(buf: &str, urls: bool, evs: &mut Vec<Event>) {
    let mut at = 0;
    if urls {
        for (a, b) in url_spans(buf) {
            tagify(&buf[at..a], evs);
            let u = esc(&buf[a..b]);
            evs.push(Event::Html(format!("<a href=\"{u}\" class=\"ext\" rel=\"noopener\">{u}</a>").into()));
            at = b;
        }
    }
    tagify(&buf[at..], evs);
}

/// tags: inline #tag -> pill anchor (label + data-tag escaped like wikilinks).
/// Only ever fed text between wikilinks, never code (linkify's callers skip
/// code blocks/spans + frontmatter), so `#tag` in code stays literal.
fn tagify(buf: &str, evs: &mut Vec<Event>) {
    let mut at = 0;
    for (a, b) in tag_spans(buf) {
        evs.push(Event::Text(buf[at..a].to_string().into()));
        let t = esc(&buf[a + 1..b]);
        evs.push(Event::Html(format!("<a href=\"#\" class=\"tag\" data-tag=\"{t}\">#{t}</a>").into()));
        at = b;
    }
    if at < buf.len() {
        evs.push(Event::Text(buf[at..].to_string().into()));
    }
}

fn render_md(content: &str, notes: &[String]) -> String {
    render_with(content, notes, &[], false)
}

/// S1 (docs/security-review.md): scheme of a markdown link/image target,
/// lowercased, or None when there is none (relative / fragment / bare word).
fn url_scheme(url: &str) -> Option<String> {
    let i = url.find(':')?;
    let s = &url[..i];
    let mut cs = s.chars();
    let ok = cs.next().is_some_and(|c| c.is_ascii_alphabetic())
        && cs.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    ok.then(|| s.to_ascii_lowercase())
}

/// S1: only these schemes survive as `<a class="ext">`; everything else
/// (javascript:, data:, file:, vbscript:, relative paths — the webview would
/// navigate the app window itself) is rendered as literal text.
///
/// R29.10: `image` is ALWAYS false-ing. No scheme whatsoever mints an `<img>`
/// — a note must not be able to cause a network fetch, so the renderer refuses
/// to mint a remote src at all and the CSP's `img-src` is only the backstop.
/// Two independent layers: widening one of them must not open the door.
/// A schemed image target takes `image_html`'s banner branch instead (R29.4).
fn ext_ok(url: &str, image: bool) -> bool {
    if image {
        return false;
    }
    matches!(url_scheme(url).as_deref(), Some("http" | "https" | "mailto"))
}

/// R29.10: is this image target REMOTE — i.e. would rendering it fetch bytes
/// over the network? http(s) only; `file:`/`data:`/`javascript:` are S1's
/// business (literal text) and are left exactly where they were.
fn is_remote_img(url: &str) -> bool {
    matches!(url_scheme(url).as_deref(), Some("http" | "https"))
}

/// rvtask R2 (notes/req-rvtask.md §4): reading-view task boxes.
///
/// Each box carries `data-line` = the 0-based FILE line of its "[" — not a
/// block index, not Obsidian's section-relative number (§3 Q4) — so the click path
/// can patch exactly that line: a duplicate task maps by position, a nested /
/// quoted / callout / numbered one by its own line (Q3). The status byte is read
/// from the SOURCE, so "[X]" stays distinguishable from "[x]" (data-task), and
/// a custom status ("[/]" "[-]" "[>]" "[?]" …) is a CHECKED task (Q2), which
/// pulldown-cmark does not know: it arrives as the item's leading text.
/// Off (reading=false) the renderer is byte-identical to before: live preview
/// renders per block, where a line number would be block-relative and wrong.
struct TaskScan<'a> {
    src: &'a str,
    on: bool,
    nl: Vec<usize>,         // byte offsets of every '\n'
    item: Option<usize>,    // evs index of the Start(Item) whose first content we have not seen yet
}

impl<'a> TaskScan<'a> {
    fn new(src: &'a str, on: bool) -> Self {
        let nl = if on { src.bytes().enumerate().filter(|b| b.1 == b'\n').map(|b| b.0).collect() } else { Vec::new() };
        TaskScan { src, on, nl, item: None }
    }
    /// 0-based line of byte offset `off`
    fn line(&self, off: usize) -> usize {
        self.nl.partition_point(|&n| n < off)
    }
    fn item_at(&mut self, idx: usize) {
        self.item = Some(idx);
    }
    /// any event but a paragraph opening (loose item) or the marker itself ends
    /// the window in which a task marker may appear
    fn step(&mut self, ev: &Event) {
        if !matches!(ev, Event::Start(Tag::Paragraph) | Event::TaskListMarker(_)) {
            self.item = None;
        }
    }
    /// emit the box for status `st` whose "[" is at or after `off`
    fn emit(&mut self, st: char, lb: usize, evs: &mut Vec<Event>) {
        let checked = st != ' ';
        let line = self.line(lb);
        if let Some(i) = self.item.take() {
            let ds = if checked { esc(&st.to_string()) } else { String::new() };
            let cls = if checked { "task-list-item is-checked" } else { "task-list-item" };
            evs[i] = Event::Html(format!("<li class=\"{cls}\" data-task=\"{ds}\">").into());
        }
        let c = if checked { " checked=\"\"" } else { "" };
        evs.push(Event::Html(format!("<input type=\"checkbox\"{c} data-line=\"{line}\"/>").into()));
    }
    /// pulldown's own TaskListMarker (' ' / x / X): read the real status byte
    fn marker(&mut self, st: char, off: usize, evs: &mut Vec<Event>) {
        let lb = self.src[off..].find('[').map_or(off, |i| off + i);
        let real = self.src[lb..].chars().nth(1).filter(|c| matches!(c, ' ' | 'x' | 'X')).unwrap_or(st);
        self.emit(real, lb, evs);
    }
    /// custom status: `buf` (starting at source offset `at`) is the item's first
    /// text and begins "[c]" + space/end with c not ' '/x/X/[/]. Returns how many
    /// bytes of `buf` the marker (and the whitespace after it) consumed.
    fn custom(&mut self, buf: &str, at: usize, evs: &mut Vec<Event>) -> Option<usize> {
        if !self.on || self.item.is_none() {
            return None;
        }
        let mut cs = buf.char_indices();
        if cs.next()?.1 != '[' {
            return None;
        }
        let (_, st) = cs.next()?;
        let (close, rb) = cs.next()?;
        if rb != ']' || matches!(st, ' ' | 'x' | 'X' | '[' | ']') || st.is_whitespace() {
            return None;
        }
        let rest = &buf[close + 1..];
        if !(rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t')) {
            return None;
        }
        // the text event may start at a backslash escape; the "[" is at or after `at`
        let lb = self.src[at..].find('[').map_or(at, |i| at + i);
        self.emit(st, lb, evs);
        Some(buf.len() - rest.trim_start().len())
    }
}

/// deep-tasks QE16: Obsidian comments `%%...%%` (inline or across lines) render as
/// nothing in the reading view and in a plugin's MarkdownRenderer.render — stock shows
/// a tasks group heading "%%3%%Normal priority" as "Normal priority". The comment's
/// bytes are dropped but its newlines are kept, so every line number the render maps
/// (task checkboxes, block lines) still names the same source line. Fenced code and
/// inline code spans keep their `%%`; an unclosed `%%` stays literal text.
fn strip_comments(src: &str) -> std::borrow::Cow<'_, str> {
    if !src.contains("%%") {
        return std::borrow::Cow::Borrowed(src);
    }
    let mut out = String::with_capacity(src.len());
    let mut fence: Option<(u8, usize)> = None; // (fence char, run length) while inside a fence
    let mut open: Option<(usize, usize)> = None; // (out len, src offset) at an open comment
    let mut line_at = 0usize;
    for line in src.split_inclusive('\n') {
        let b = line.as_bytes();
        if open.is_none() {
            let ind = b.iter().take_while(|&&c| c == b' ').count();
            let run = |ch: u8| b[ind..].iter().take_while(|&&c| c == ch).count();
            if ind <= 3 {
                if let Some((ch, n)) = fence {
                    if run(ch) >= n && line[ind + run(ch)..].trim().is_empty() {
                        fence = None;
                    }
                    out.push_str(line);
                    line_at += line.len();
                    continue;
                }
                let ch = b.get(ind).copied().unwrap_or(0);
                if (ch == b'`' || ch == b'~') && run(ch) >= 3 {
                    fence = Some((ch, run(ch)));
                    out.push_str(line);
                    line_at += line.len();
                    continue;
                }
            } else if fence.is_some() {
                out.push_str(line);
                line_at += line.len();
                continue;
            }
        }
        let mut i = 0usize;
        while i < b.len() {
            if open.is_some() {
                if b[i..].starts_with(b"%%") {
                    open = None;
                    i += 2;
                } else {
                    if b[i] == b'\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
                continue;
            }
            if b[i] == b'`' {
                // inline code span: a backtick run closed by a run of the same length on this line
                let n = b[i..].iter().take_while(|&&c| c == b'`').count();
                let mut j = i + n;
                let mut close = None;
                while j < b.len() {
                    if b[j] == b'`' {
                        let m = b[j..].iter().take_while(|&&c| c == b'`').count();
                        if m == n {
                            close = Some(j + m);
                            break;
                        }
                        j += m;
                    } else {
                        j += 1;
                    }
                }
                let end = close.unwrap_or(i + n);
                out.push_str(&line[i..end]);
                i = end;
                continue;
            }
            if b[i..].starts_with(b"%%") {
                open = Some((out.len(), line_at + i));
                i += 2;
                continue;
            }
            // copy one whole UTF-8 char
            let w = line[i..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&line[i..i + w]);
            i += w;
        }
        line_at += line.len();
    }
    if let Some((len, at)) = open {
        out.truncate(len);
        out.push_str(&src[at..]);
    }
    std::borrow::Cow::Owned(out)
}

/// reading=true: heading links join with " > " (R10.1). Block ids are emitted
/// as span.blockid in both modes; CSS decides visibility.
fn render_with(content: &str, notes: &[String], imgs: &[String], reading: bool) -> String {
    render_with_br(content, notes, imgs, reading, false)
}

/// #348: Obsidian's `==highlight==` renders as `<mark>` in the reading view (stock DOM:
/// a bare `<mark>`, painted by `--text-highlight-bg`). pulldown-cmark has no such syntax,
/// so this pass runs over the FINAL event list (after linkify), splitting Text events.
/// Rules mirror our live-preview inline scanner (ui/editor.js `["==", "hl", "mark"]`):
/// an opener `==` is followed by a non-space, its closer is the FIRST later `==` and must
/// follow a non-space (else the opener is given up and that `==` may open instead), and
/// the content is never empty (`====` stays literal). Unmatched `==` stays literal text.
/// A pair only forms at one inline depth inside one block (so `<mark>` always nests
/// well-formed: `==a **b** c==` wraps the strong, `**==a** b==` does not pair), and never
/// inside code: code spans are their own events, code/metadata block Text is skipped.
fn mark_highlights(evs: Vec<Event<'_>>) -> Vec<Event<'_>> {
    // an Html event that is block structure (callout frame, embed div, paragraph seam)
    fn html_block(h: &str) -> bool {
        h.contains("<div") || h.contains("</div") || h.contains("<p>") || h.contains("</p>")
    }
    // an ext / internal md-link anchor opened by render_with_br (closed by its own "</a>" event)
    fn html_a_open(h: &str) -> bool {
        h.starts_with("<a ") && !h.contains("</a>")
    }
    // does the neighbour event put a non-space right against a `==` sitting at a Text edge
    fn atom(ev: Option<&Event>, at_start: bool) -> bool {
        match ev {
            Some(Event::Text(n)) => {
                let c = if at_start { n.chars().next() } else { n.chars().next_back() };
                c.is_some_and(|c| !c.is_whitespace())
            }
            Some(Event::Code(_) | Event::InlineMath(_)) => true,
            Some(Event::Html(h)) => !html_block(h),
            Some(Event::Start(_)) => at_start,
            Some(Event::End(_)) => !at_start,
            _ => false,
        }
    }
    fn inline_start(t: &Tag) -> bool {
        matches!(t, Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Superscript | Tag::Subscript)
    }
    fn inline_end(t: &TagEnd) -> bool {
        matches!(t, TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Superscript | TagEnd::Subscript)
    }
    // (event index, byte offset of the `==`, is opener)
    let mut cuts: Vec<(usize, usize, bool)> = Vec::new();
    let mut open: Vec<Option<(usize, usize)>> = vec![None];
    let mut code = false;
    for (k, ev) in evs.iter().enumerate() {
        match ev {
            Event::Start(Tag::CodeBlock(_) | Tag::MetadataBlock(_)) => {
                code = true;
                open = vec![None];
            }
            Event::End(TagEnd::CodeBlock | TagEnd::MetadataBlock(_)) => {
                code = false;
                open = vec![None];
            }
            _ if code => {}
            Event::Start(t) if inline_start(t) => open.push(None),
            Event::End(t) if inline_end(t) => {
                if open.len() > 1 {
                    open.pop();
                }
            }
            Event::Html(h) if html_a_open(h) => open.push(None),
            Event::Html(h) if &**h == "</a>" => {
                if open.len() > 1 {
                    open.pop();
                }
            }
            Event::Html(h) if html_block(h) => open = vec![None],
            Event::Start(_) | Event::End(_) | Event::Rule => open = vec![None],
            Event::Text(t) => {
                let s: &str = t;
                let b = s.as_bytes();
                let mut i = 0usize;
                while i + 1 < b.len() {
                    if !(b[i] == b'=' && b[i + 1] == b'=') {
                        i += 1;
                        continue;
                    }
                    let d = open.len() - 1;
                    if let Some((ok, oo)) = open[d] {
                        if ok == k && oo + 2 == i {
                            // empty content: this opener fails, rescan from its second '='
                            open[d] = None;
                            i = oo + 1;
                            continue;
                        }
                        // '=' is ASCII, so i and i + 2 are char boundaries
                        let prev_ok = match s[..i].chars().next_back() {
                            None => k > 0 && atom(evs.get(k - 1), false),
                            Some(c) => !c.is_whitespace(),
                        };
                        open[d] = None;
                        if prev_ok {
                            cuts.push((ok, oo, true));
                            cuts.push((k, i, false));
                            i += 2;
                            continue;
                        }
                    }
                    let next_ok = match s[i + 2..].chars().next() {
                        None => atom(evs.get(k + 1), true),
                        Some(c) => !c.is_whitespace(),
                    };
                    if next_ok {
                        open[d] = Some((k, i));
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            }
            // code spans, math, breaks, task markers, inline html: content atoms, no seam
            _ => {}
        }
    }
    if cuts.is_empty() {
        return evs;
    }
    cuts.sort_unstable();
    let mut out = Vec::with_capacity(evs.len() + cuts.len() * 2);
    let mut c = 0usize;
    for (k, ev) in evs.into_iter().enumerate() {
        if c >= cuts.len() || cuts[c].0 != k {
            out.push(ev);
            continue;
        }
        let Event::Text(t) = ev else { unreachable!("cuts only index Text events") };
        let t: &str = &t;
        let mut last = 0usize;
        while c < cuts.len() && cuts[c].0 == k {
            let (_, at, opener) = cuts[c];
            if at > last {
                out.push(Event::Text(t[last..at].to_string().into()));
            }
            out.push(Event::Html(if opener { "<mark>" } else { "</mark>" }.into()));
            last = at + 2;
            c += 1;
        }
        if last < t.len() {
            out.push(Event::Text(t[last..].to_string().into()));
        }
    }
    out
}

/// goal/linebreak REQ-3..14: `soft_br` = Obsidian's reading view with "Strict line
/// breaks" OFF (its default): a SOFT break inside a paragraph, list item,
/// quote or emphasis renders as `<br>`, i.e. its own row. Only `SoftBreak`
/// events are touched: code blocks (Text), tables (no soft breaks), `$$` math
/// (one DisplayMath event) and headings never carry one, which is exactly
/// Obsidian's REQ-16 "unaffected" set. Live preview passes false (REQ-17: it
/// shows source lines; its blocks never render a multi-line paragraph).
fn render_with_br(content: &str, notes: &[String], imgs: &[String], reading: bool, soft_br: bool) -> String {
    // deep-tasks QE16: the reading render drops %%comments%% (newlines kept, so line maps hold)
    let stripped = if reading { strip_comments(content) } else { std::borrow::Cow::Borrowed(content) };
    let content: &str = &stripped;
    // Security (docs/security-review.md H1): .md files are untrusted, so raw
    // HTML events are demoted to text (push_html escapes Text). Wikilinks are
    // linkified at the EVENT level — label and data-note attr escaped — so our
    // anchors are the only HTML that survives. Code blocks/spans untouched.
    // NB: pulldown emits "[" "[" "Ideas" "]" "]" as SEPARATE Text events, so
    // consecutive text is coalesced in `buf` before the wikilink scan.
    let mut evs: Vec<Event> = Vec::new();
    let mut buf = String::new();
    let mut in_code = false;
    let mut demoted: Vec<Option<String>> = Vec::new(); // S1: per open link/image, Some(text tail) when rendered as text
    // R29.2: Some((target, alt so far)) while inside a vault-relative image
    let mut img_alt: Option<(String, String)> = None;
    // pulldown's own ENABLE_WIKILINKS would consume [[..]] before our pass;
    // SMART_PUNCTUATION would curl quotes/apostrophes inside link targets,
    // breaking [[name]] -> filename fidelity
    let mut opts = Options::all();
    opts.remove(Options::ENABLE_WIKILINKS);
    opts.remove(Options::ENABLE_SMART_PUNCTUATION);
    // #59: GFM "alerts" would eat a bare `> [!note]` line (5 types only, no fold, no
    // title) into <blockquote class="markdown-alert-note">; callouts are ours (callout.rs).
    // ENABLE_GFM gates nothing else in pulldown-cmark 0.13.
    opts.remove(Options::ENABLE_GFM);
    // #59 callout state: one frame per open blockquote, Some((head, content div open))
    // for a callout. `hdr`: 0 = no header pending, 1 = header paragraph not yet open,
    // 2 = in it with the `[!type]` marker still in `buf`, 3 = in the title text.
    let mut co: Vec<Option<(callout::Head, bool)>> = Vec::new();
    let mut hdr = 0u8;
    let mut hdr_line: &str = "";
    let mut hdr_empty = true;
    // rvtask R2: reading view only — every task checkbox carries the 0-based FILE line of
    // its "[" (duplicates / nested / quoted / numbered map exactly), custom statuses
    // ("[/]" "[-]" ...) are tasks too (Obsidian Q2), and the li gets data-task + is-checked (Q5).
    let mut tk = TaskScan::new(content, reading);
    let mut buf_at = 0usize; // source offset of buf's first byte
    for (ev, range) in Parser::new_ext(content, opts).into_offset_iter() {
        // inside `![alt](rel.png)`: swallow the inner events, keep their text as
        // the alt attribute. Nothing here reaches linkify — an alt is not a place
        // where a wikilink or a tag renders, in either engine.
        if let Some((_, alt)) = img_alt.as_mut() {
            match ev {
                Event::Text(t) | Event::Code(t) => alt.push_str(&t),
                Event::End(TagEnd::Image) => {
                    let (target, alt) = img_alt.take().expect("img_alt set");
                    evs.push(Event::Html(image_html(imgs, &target, &alt).into()));
                }
                _ => {}
            }
            continue;
        }
        match ev {
            // demoted raw html + plain text both join the scan buffer
            Event::Text(t) | Event::Html(t) | Event::InlineHtml(t) if !in_code => {
                if buf.is_empty() {
                    buf_at = range.start;
                }
                buf.push_str(&t)
            }
            // #185: a dollar pair with whitespace just inside it (`$ a$`, `$a $`) is text, not
            // inline math (Obsidian's rule, observed on stock 1.13.7: "$ a$" renders literally)
            Event::InlineMath(t) if !in_code && (t.starts_with(char::is_whitespace) || t.ends_with(char::is_whitespace)) => {
                if buf.is_empty() {
                    buf_at = range.start;
                }
                buf.push('$');
                buf.push_str(&t);
                buf.push('$');
            }
            other => {
                // #59: a callout's header is its first paragraph. Anything else first
                // (no paragraph, e.g. a setext heading) leaves the title at its default.
                if hdr == 1 {
                    if matches!(other, Event::Start(Tag::Paragraph)) {
                        hdr = 2;
                        continue;
                    }
                    if let Some(Some((h, _))) = co.last() {
                        evs.push(Event::Html(format!("{}{}", callout::default_title(&h.ty), callout::close_title(h)).into()));
                    }
                    hdr = 0;
                }
                // #59: the first event of a callout's body opens its content div
                if hdr == 0 && !matches!(other, Event::End(TagEnd::BlockQuote(_))) {
                    if let Some(Some((_, open))) = co.last_mut() {
                        if !*open {
                            *open = true;
                            evs.push(Event::Html(callout::CONTENT_OPEN.into()));
                        }
                    }
                }
                // #59: the header text starts with the `[!type]f` marker: drop it, the
                // rest of the line is the title (still linkified + escaped below)
                if hdr == 2 && !buf.is_empty() {
                    if let Some(Some((h, _))) = co.last() {
                        callout::strip_marker(&mut buf, hdr_line, h);
                    }
                    hdr = 3;
                    hdr_empty = buf.trim().is_empty();
                }
                // rvtask: a custom-status marker "[c] " opening a list item arrives as
                // plain text — pulldown only knows ' ' / x / X. Strip it, emit the box.
                if !buf.is_empty() {
                    if let Some(n) = tk.custom(&buf, buf_at, &mut evs) {
                        buf.drain(..n);
                    }
                }
                tk.step(&other);
                if !buf.is_empty() {
                    // R10.3: ` ^id` closing a paragraph / list item / heading
                    let block_end = matches!(
                        other,
                        Event::End(TagEnd::Paragraph | TagEnd::Item | TagEnd::Heading(_))
                    );
                    match if block_end { split_block_id(&buf) } else { None } {
                        Some((text, id)) => {
                            linkify(text, notes, imgs, reading, demoted.iter().all(Option::is_some), &mut evs);
                            let id = esc(id);
                            evs.push(Event::Html(
                                format!("<span class=\"blockid\" data-bid=\"{id}\">^{id}</span>").into(),
                            ));
                        }
                        None => linkify(&buf, notes, imgs, reading, demoted.iter().all(Option::is_some), &mut evs),
                    }
                    buf.clear();
                }
                // #59: the title is the header's FIRST line. A line break closes it and
                // the rest of that paragraph opens the body; the paragraph's end closes it
                // with no body yet (the content div opens on the next block, if any).
                if hdr == 3 {
                    let brk = matches!(other, Event::SoftBreak | Event::HardBreak);
                    if brk || matches!(other, Event::End(TagEnd::Paragraph)) {
                        if let Some(Some((h, open))) = co.last_mut() {
                            let t = if hdr_empty { callout::default_title(&h.ty) } else { String::new() };
                            evs.push(Event::Html(format!("{t}{}", callout::close_title(h)).into()));
                            if brk {
                                *open = true;
                                evs.push(Event::Html(format!("{}<p>", callout::CONTENT_OPEN).into()));
                            }
                        }
                        hdr = 0;
                        continue;
                    }
                    hdr_empty = false;
                }
                match other {
                    // #59: a blockquote opening with `[!type]` is a callout (callout.rs)
                    Event::Start(Tag::BlockQuote(_)) => {
                        let line = callout::first_line(content, range.start);
                        match callout::head(line) {
                            Some(h) if hdr == 0 => {
                                evs.push(Event::Html(callout::open(&h).into()));
                                hdr = 1;
                                hdr_line = line;
                                hdr_empty = true;
                                co.push(Some((h, false)));
                                continue;
                            }
                            _ => co.push(None),
                        }
                    }
                    Event::End(TagEnd::BlockQuote(_)) => {
                        if let Some(Some((h, open))) = co.pop() {
                            if hdr != 0 {
                                // header never closed (an empty quote body): close it now
                                let t = if hdr_empty { callout::default_title(&h.ty) } else { String::new() };
                                evs.push(Event::Html(format!("{t}{}", callout::close_title(&h)).into()));
                                hdr = 0;
                            }
                            evs.push(Event::Html(if open { "</div></div>\n" } else { "</div>\n" }.into()));
                            continue;
                        }
                    }
                    Event::TaskListMarker(checked) if reading => {
                        tk.marker(if checked { 'x' } else { ' ' }, range.start, &mut evs);
                        continue;
                    }
                    Event::Start(Tag::Item) if reading => {
                        tk.item_at(evs.len());
                    }
                    // goal/linebreak: Obsidian's non-strict reading view (see render_with_br)
                    Event::SoftBreak if soft_br => {
                        evs.push(Event::HardBreak);
                        continue;
                    }
                    Event::Start(Tag::CodeBlock(_) | Tag::MetadataBlock(_)) => in_code = true,
                    Event::End(TagEnd::CodeBlock | TagEnd::MetadataBlock(_)) => in_code = false,
                    // S1: standard links / images — scheme allowlist. Allowed link ->
                    // our own anchor (class ext, rel noopener; main.js routes clicks to
                    // open_external). Allowed image -> pulldown's own <img> (src escaped
                    // by push_html). Anything else -> the literal `[label](url)` as TEXT.
                    Event::Start(Tag::Link { link_type, dest_url, title, .. }) => {
                        if ext_ok(&dest_url, false) {
                            let t = if title.is_empty() { String::new() } else { format!(" title=\"{}\"", esc(&title)) };
                            evs.push(Event::Html(format!("<a href=\"{}\" class=\"ext\" rel=\"noopener\"{t}>", esc(&dest_url)).into()));
                            demoted.push(None);
                        } else if url_scheme(&dest_url).is_none()
                            && md_link_internal_ok(&dest_url)
                            && !matches!(link_type, LinkType::Autolink | LinkType::Email)
                        {
                            // listlinks REQ-3: `[label](Note.md)` is an INTERNAL link
                            // (Obsidian: same styling/click as a wikilink). It becomes our
                            // wikilink anchor — href="#", target only in data-note —
                            // so S1 still never mints a relative href the webview
                            // could navigate the app window to.
                            let l = md_link_target(&dest_url);
                            let (note, anchor, _) = link_parts(&l);
                            let cls = if note.is_empty() || resolve(notes, &l).is_some() { "wiki" } else { "wiki wiki-unresolved" };
                            let t = if title.is_empty() { String::new() } else { format!(" title=\"{}\"", esc(&title)) };
                            evs.push(Event::Html(
                                format!(
                                    "<a href=\"#\" class=\"{cls}\" data-note=\"{}\" data-anchor=\"{}\"{t}>",
                                    esc(note),
                                    esc(anchor.trim_start_matches('#'))
                                )
                                .into(),
                            ));
                            demoted.push(None);
                        } else {
                            let auto = matches!(link_type, LinkType::Autolink | LinkType::Email);
                            if !auto { evs.push(Event::Text("[".into())); }
                            demoted.push(Some(if auto { String::new() } else { format!("]({dest_url})") }));
                        }
                        continue;
                    }
                    Event::End(TagEnd::Link) => {
                        match demoted.pop().flatten() {
                            Some(tail) => { if !tail.is_empty() { evs.push(Event::Text(tail.into())); } }
                            None => evs.push(Event::Html("</a>".into())),
                        }
                        continue;
                    }
                    // R29.2: a target with NO scheme is a vault-relative image.
                    // Its alt text arrives as the events BETWEEN Start and End,
                    // so capture them (img_alt) instead of letting them reach the
                    // wikilink scan, and emit our own <img> at the End.
                    Event::Start(Tag::Image { ref dest_url, .. })
                        if url_scheme(dest_url).is_none() =>
                    {
                        img_alt = Some((dest_url.to_string(), String::new()));
                        continue;
                    }
                    Event::Start(Tag::Image { ref dest_url, .. }) => {
                        if ext_ok(dest_url, true) {
                            // DEAD in a correct build: `ext_ok(_, true)` is false for
                            // every scheme (R29.10). This is the branch that would mint
                            // pulldown's own `<img src="https://…">` — it is what
                            // docs/negctl-remote-img/ restores, and the moment it lives
                            // the note is a beacon. Kept, and only kept, so the control
                            // has something to turn red.
                            demoted.push(None);
                        } else if is_remote_img(dest_url) {
                            // R29.10: http(s) image -> R29.4's banner, same as a missing
                            // local target. No <img>, and the URL never reaches the DOM.
                            img_alt = Some((dest_url.to_string(), String::new()));
                            continue;
                        } else {
                            // S1 unchanged: any OTHER scheme (file:, data:, javascript:)
                            // stays literal text — `imgsec`'s ZJ-File asserts exactly that.
                            evs.push(Event::Text("![".into()));
                            demoted.push(Some(format!("]({dest_url})")));
                            continue;
                        }
                    }
                    Event::End(TagEnd::Image) => {
                        if let Some(tail) = demoted.pop().flatten() {
                            evs.push(Event::Text(tail.into()));
                            continue;
                        }
                    }
                    _ => {}
                }
                evs.push(other);
            }
        }
    }
    if !buf.is_empty() {
        linkify(&buf, notes, imgs, reading, demoted.iter().all(Option::is_some), &mut evs);
    }
    // #348: ==highlight== -> <mark> (stock reading view), after linkify so link/tag html is never split
    let evs = mark_highlights(evs);
    let mut out = String::new();
    html::push_html(&mut out, evs.into_iter());
    // R15.11: pulldown-cmark emits "<input .../>\n" for task markers; that newline is a rendered space (~4px) between the
    // custom checkbox box and the text, which the design does not want (box->text = box + margin only).
    out.replace("type=\"checkbox\"/>\n", "type=\"checkbox\"/>").replace("checked=\"\"/>\n", "checked=\"\"/>")
}

/// R35 SCROLL SYNC: the 1-based SOURCE LINE on which each TOP-LEVEL block of
/// `content` begins, in the same order `render` emits its top-level elements.
///
/// This is the mapping the reading view cannot otherwise have: the rendered
/// HTML carries no line information, and a pixel copy between the two
/// scrollers is wrong by construction (the reading document re-flows to a
/// different height — measured at 0.868x the edit document on the scroll
/// fixture, and NOT uniformly, so no scale factor exists either).
///
/// It is derived from the SAME parser, with the SAME options, that produced
/// the HTML — a second, hand-rolled block splitter in JS would drift from the
/// renderer the first time either changed. Depth 0 only: a nested paragraph
/// inside a list item is not a top-level element.
fn block_lines_of(content: &str) -> Vec<u32> {
    let mut opts = Options::all();
    opts.remove(Options::ENABLE_WIKILINKS);
    opts.remove(Options::ENABLE_SMART_PUNCTUATION);
    opts.remove(Options::ENABLE_GFM); // #59: same options as the renderer (callouts are ours)
    // byte offset -> 1-based line, walked once in step with the (monotonic) block starts
    let mut nl: Vec<usize> = vec![0];
    for (i, b) in content.bytes().enumerate() {
        if b == b'\n' {
            nl.push(i + 1);
        }
    }
    let line_of = |off: usize| -> u32 {
        match nl.binary_search(&off) {
            Ok(i) => (i + 1) as u32,
            Err(i) => i as u32, // i = count of line starts <= off
        }
    };
    let mut depth = 0i32;
    let mut out = Vec::new();
    for (ev, range) in Parser::new_ext(content, opts).into_offset_iter() {
        match ev {
            // a metadata block (frontmatter) is parsed but renders to NOTHING,
            // so it must not consume an element slot in the map
            Event::Start(Tag::MetadataBlock(_)) => depth += 1,
            Event::End(TagEnd::MetadataBlock(_)) => depth -= 1,
            Event::Start(_) => {
                if depth == 0 {
                    out.push(line_of(range.start));
                }
                depth += 1;
            }
            Event::End(_) => depth -= 1,
            Event::Rule => {
                if depth == 0 {
                    out.push(line_of(range.start));
                }
            }
            _ => {}
        }
    }
    out
}

/// the reading view's block map: from the text the reading render keeps, i.e. with its
/// %%comments%% dropped (a comment-only paragraph renders no element, so it takes no slot)
fn reading_block_lines(content: &str) -> Vec<u32> {
    block_lines_of(&strip_comments(content))
}

#[tauri::command]
fn block_lines(content: String) -> Vec<u32> {
    span_timed!("block_lines", reading_block_lines(&content))
}

#[tauri::command]
fn render(v: State<Vault>, content: String, otel: Option<perf::Ctx>) -> String {
    // goal/linebreak: the setting is read BEFORE the index lock (root is its own mutex)
    let soft_br = !cur_vault(&v).is_some_and(|r| app_bool_in(&r, "strictLineBreaks"));
    // ONE lock for both lists: two `v.index.lock()` calls in one expression is
    // a deadlock on a non-reentrant Mutex, not a style question.
    let ix = v.index.lock().unwrap();
    span_timed!(otel => "render", with_page_sec(|| render_with_br(&content, ix.names(), ix.images(), true, soft_br)), serde_json::json!({"bytes": content.len()}))
}

/// modeswitch opt4: the reading view's two asks in ONE round trip. The cost of
/// `render` + `block_lines` on a big note is the IPC, not the parse: on the
/// 30k-line fixture the JS side waited ~1.1 s + ~1.0 s while Rust's own spans
/// stayed under the 100 ms slow ceiling (render 122-131 ms logged, block_lines
/// never). Every ask ships the whole note across the bridge, so asking once
/// halves that. Same functions, same options, so the html and the map are
/// exactly what the two separate commands return.
#[tauri::command]
fn render_view(v: State<Vault>, content: String, otel: Option<perf::Ctx>) -> (String, Vec<u32>) {
    let soft_br = !cur_vault(&v).is_some_and(|r| app_bool_in(&r, "strictLineBreaks"));
    let ix = v.index.lock().unwrap();
    span_timed!(otel => "render_view", (with_page_sec(|| render_with_br(&content, ix.names(), ix.images(), true, soft_br)), reading_block_lines(&content)), serde_json::json!({"bytes": content.len()}))
}

/// pure core of render_blocks: every block rendered against the same note list
fn render_blocks_with(blocks: &[String], notes: &[String], imgs: &[String]) -> Vec<String> {
    blocks.iter().map(|b| render_with(b, notes, imgs, false)).collect()
}

/* perf-lp: live preview renders every block of a note per caret move. One
   IPC round-trip + one note-list lookup for the whole batch instead of
   ~150 render calls each re-walking the vault. */
#[tauri::command]
fn render_blocks(v: State<Vault>, blocks: Vec<String>, otel: Option<perf::Ctx>) -> Vec<String> {
    let n = blocks.len();
    let ix = v.index.lock().unwrap();
    span_timed!(otel => "render_blocks", with_page_sec(|| render_blocks_with(&blocks, ix.names(), ix.images())), serde_json::json!({"blocks": n}))
}

/// R12 source mode: lp rows with every marker revealed (src/srcmode.rs)
#[tauri::command]
fn highlight_blocks(blocks: Vec<String>, otel: Option<perf::Ctx>) -> Vec<String> {
    let n = blocks.len();
    span_timed!(otel => "highlight_blocks", blocks.iter().map(|b| srcmode::highlight_block(b)).collect(), serde_json::json!({"blocks": n}))
}

/// tags: per-note tag list and vault-wide tag -> note count (BTreeMap keeps
/// the JSON object sorted by tag; the UI re-sorts by count)
#[tauri::command]
fn tags(v: State<Vault>, name: String) -> Vec<String> {
    span_timed!("tags", v.index.lock().unwrap().tags(&name).to_vec())
}

#[tauri::command]
fn tag_counts(v: State<Vault>) -> std::collections::BTreeMap<String, usize> {
    span_timed!("tag_counts", v.index.lock().unwrap().tag_counts())
}

#[tauri::command]
fn backlinks(v: State<Vault>, name: String, otel: Option<perf::Ctx>) -> Vec<String> {
    span_timed!(otel => "backlinks", backlinks_inner(&v, &name))
}

fn backlinks_inner(v: &State<Vault>, name: &str) -> Vec<String> {
    // perf-index: inverted edges are maintained in the index — O(1) lookup,
    // no vault read (was: re-read every note per call, 89ms @500 files)
    v.index.lock().unwrap().backlinks(name)
}

/* rsidebar: right sidebar panes served from the index (zero disk reads) */
#[tauri::command]
fn outline(v: State<Vault>, name: String, otel: Option<perf::Ctx>) -> Vec<outline::Heading> {
    span_timed!(otel => "outline", outline::parse(v.index.lock().unwrap().content(&name).unwrap_or("")))
}

#[derive(serde::Serialize)]
struct OutLink {
    text: String,
    /// resolved note name, None = unresolved (ghost)
    target: Option<String>,
}

/// Outgoing links pane: the note's [[links]] in source order, deduped
#[tauri::command]
fn outgoing(v: State<Vault>, name: String) -> Vec<OutLink> {
    span_timed!("outgoing", {
        let ix = v.index.lock().unwrap();
        let names = ix.names();
        let mut out: Vec<OutLink> = Vec::new();
        for l in ix.links(&name) {
            if out.iter().any(|o| o.text == *l) {
                continue;
            }
            out.push(OutLink { text: l.clone(), target: resolve(names, l).map(|j| names[j].clone()) });
        }
        out
    })
}

#[derive(serde::Serialize)]
struct BacklinkCtx {
    note: String,
    /// (0-based line, trimmed line text) for every line linking to the note
    lines: Vec<(u32, String)>,
}

/// Backlinks pane: linking notes + the lines that carry the link
#[tauri::command]
fn backlinks_ctx(v: State<Vault>, name: String) -> Vec<BacklinkCtx> {
    span_timed!("backlinks_ctx", {
        let ix = v.index.lock().unwrap();
        let names = ix.names();
        ix.backlinks(&name)
            .into_iter()
            .map(|src| {
                let lines = ix
                    .content(&src)
                    .unwrap_or("")
                    .lines()
                    .enumerate()
                    .filter(|(_, l)| links_in(l).iter().any(|k| resolve(names, k) == resolve(names, &name)))
                    .map(|(i, l)| (i as u32, l.trim().chars().take(200).collect()))
                    .collect();
                BacklinkCtx { note: src, lines }
            })
            .collect()
    })
}

#[derive(serde::Serialize)]
struct Mention {
    note: String,
    line: u32,
    col: u32,
    len: u32,
    /// the mention's line, trimmed to 200 chars for the pane
    text: String,
    /// issue #178: this hit inside `text` in UTF-16 units (what the pane's JS slices by), so each row
    /// marks ITS occurrence like stock 1.13.7, not the first one on the line; None = not inside `text`
    mcol: Option<u32>,
    mlen: u32,
}

/// R10.5 Backlinks pane "Unlinked mentions": every other note's plain-text
/// occurrences of this note's basename (case-insensitive), from the index
#[tauri::command]
fn unlinked_mentions(v: State<Vault>, name: String) -> Vec<Mention> {
    span_timed!("unlinked_mentions", unlinked_mentions_inner(&v, &name))
}

/* as-unlinked (#474): the Backlinks pane asks for unlinked mentions on every note
   open, and the answer is a scan of every note's bytes. write_note (the autosave)
   takes the same index lock, so any time the scan spends holding it is time the
   save waits. UNLINKED_HOLD is up while this path holds the index lock; write_note
   counts (UNLINKED_WAITS) and times (UNLINKED_WAIT_US) the lock waits that started
   while it was up, and reports both on its span. */
static UNLINKED_HOLD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static UNLINKED_WAITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static UNLINKED_WAIT_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// UNLINKED_HOLD up for the guard's life (down on drop, also on panic)
struct UnlinkedHold;
impl UnlinkedHold {
    fn up() -> Self {
        UNLINKED_HOLD.store(true, std::sync::atomic::Ordering::SeqCst);
        UnlinkedHold
    }
}
impl Drop for UnlinkedHold {
    fn drop(&mut self) {
        UNLINKED_HOLD.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

fn unlinked_mentions_inner(v: &Vault, name: &str) -> Vec<Mention> {
    // as-unlinked: under the lock only the O(notes) snapshot (refcount bumps, no
    // byte copied); the O(vault bytes) scan runs with the lock free, so a save
    // that arrives mid-scan is written at once instead of queueing behind it
    let docs = {
        let ix = v.index.lock().unwrap();
        let _hold = UnlinkedHold::up();
        ix.docs_snapshot()
    };
    vault_hook("unlinked_mentions:scan");
    unlinked_docs(docs.iter().map(|(n, c)| (n.as_str(), &**c)), name)
}

/// the pure core of `unlinked_mentions` over the locked index (goal editordos: testable
/// without Tauri); the command itself scans an unlocked snapshot, see unlinked_mentions_inner
#[cfg(test)]
fn unlinked_in(ix: &Index, name: &str) -> Vec<Mention> {
    unlinked_docs(ix.docs().map(|(n, c, _)| (n, c)), name)
}

/// as-unlinked: the scan over any (name, content) stream in index order — the
/// locked index (unlinked_in) and an unlocked snapshot give the same answer
fn unlinked_docs<'a>(docs: impl Iterator<Item = (&'a str, &'a str)>, name: &str) -> Vec<Mention> {
    let base = name.rsplit('/').next().unwrap_or(name);
    let mut out = Vec::new();
    for (n, c) in docs {
        if n == name {
            continue;
        }
        let hits = index::mentions_in(c, base);
        if hits.is_empty() {
            continue;
        }
        // one line table per note, not a lines().nth() walk per hit (editordos #12)
        let lines: Vec<&str> = c.lines().collect();
        for (line, col, len) in hits {
            let raw = lines.get(line as usize).copied().unwrap_or("");
            let text: String = raw.trim().chars().take(200).collect();
            // issue #178: col/len are BYTES of the untrimmed line; the pane marks `text` (trimmed, UTF-16).
            // `text` is a prefix of raw[lead..] (<= 200 chars), so only a hit inside it gets a mark and the
            // UTF-16 count walks at most those bytes (a 25k-hit line stays linear: editordos_unlinked_in_hostile_note)
            let lead = raw.len() - raw.trim_start().len();
            let (a, b) = (col as usize, (col + len) as usize);
            let (mcol, mlen) = match (raw.get(lead.min(a)..a), raw.get(a..b)) {
                (Some(pre), Some(hit)) if a >= lead && b <= lead + text.len() => {
                    (Some(pre.encode_utf16().count() as u32), hit.encode_utf16().count() as u32)
                }
                _ => (None, 0),
            };
            out.push(Mention { note: n.to_string(), line, col, len, text, mcol, mlen });
        }
    }
    out
}

/// Link button: wrap the matched text in [[ ]] in `note` and save it
#[tauri::command]
fn link_mention(v: State<Vault>, note: String, target: String, line: u32, col: u32, len: u32) -> Result<(), String> {
    span_timed!("link_mention", {
        let root = cur_vault(&v).ok_or("no vault open")?;
        let mut ix = v.index.lock().unwrap();
        link_mention_in(&root, &mut ix, &note, &target, line, col, len)
    })
}

/* F1 dataloss: the pure core, so the ERROR path is testable without Tauri.
   This call site used to drop the write's Result on the floor and return
   Ok(()) — a refused write (ENOSPC, EROFS, the sandbox) was reported to the
   user as a saved one and the edit was gone. The Result IS the product. */
fn link_mention_in(
    root: &Path,
    ix: &mut Index,
    note: &str,
    target: &str,
    line: u32,
    col: u32,
    len: u32,
) -> Result<(), String> {
    let base = target.rsplit('/').next().unwrap_or(target);
    let nc = {
        let c = ix.content(note).ok_or("no such note")?;
        index::link_mention(c, base, line, col, len).ok_or("mention moved — refresh the pane")?
    };
    write_note_in(root, ix, note, &nc)
}

/* treefold: our equivalent of stock's Electron localStorage (notes: goal treefold
   DESIGN). Stock keeps per-user, outside-the-vault UI state such as
   "<vaultId>-file-explorer-unfold" and "<vaultId>-bookmarks-folds" in a flat
   string map namespaced by a 16-hex vault id. Ours: the SAME key strings in the
   sub-object "localStorage" of ~/.opensidian.json, values as native JSON, written
   through cfgstore (locked merge of ONE key: N vault windows never clobber each
   other, unknown keys round-trip). The id lives in "vault_ids"[<canonical root>],
   minted once with insert-if-absent, so racing windows agree on it. */
const LS: &str = "localStorage";

fn mint_vault_id() -> Option<String> {
    let mut b = [0u8; 8];
    vaultfs::os_random(&mut b).ok()?;
    Some(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// mint false (the load path) only READS: opening a vault writes nothing to
/// ~/.opensidian.json (vaultarg: a VAULT_DIR boot or a refused argument persists
/// nothing). The id is minted when the first fold record is actually written.
#[tauri::command]
fn vault_id(v: State<Vault>, mint: Option<bool>) -> Option<String> {
    span_timed!("vault_id", (|| -> Option<String> {
        let root = cur_vault(&v)?;
        let key = fs::canonicalize(&root).unwrap_or(root).display().to_string();
        if let Some(id) = cfg_value()["vault_ids"][key.as_str()].as_str() {
            return Some(id.to_string());
        }
        if !mint.unwrap_or(false) {
            return None;
        }
        cfg_update(&[cfgstore::Op::InsertIn("vault_ids".into(), key.clone(), serde_json::json!(mint_vault_id()?))]);
        // re-read: a racing window may have won the insert, its id is THE id
        cfg_value()["vault_ids"][key.as_str()].as_str().map(str::to_string)
    })())
}

#[tauri::command]
fn ls_get(key: String) -> Option<serde_json::Value> {
    span_timed!("ls_get", cfg_value()[LS].get(key.as_str()).filter(|x| !x.is_null()).cloned())
}

#[tauri::command]
fn ls_set(key: String, value: serde_json::Value) -> Result<(), String> {
    let n = value.as_array().map_or(0, Vec::len);
    span_timed!("ls_set", (|| -> Result<(), String> {
        if key.is_empty() || key.len() > 256 {
            return Err("bad key".into());
        }
        cfg_update(&[cfgstore::Op::SetIn(LS.into(), key, value)]);
        Ok(())
    })(), serde_json::json!({"items": n}))
}

/// active right-sidebar tab, persisted as rside_tab in ~/.opensidian.json
#[tauri::command]
fn get_rside_tab() -> Option<String> {
    cfg_value()["rside_tab"].as_str().map(str::to_string)
}

#[tauri::command]
fn set_rside_tab(tab: String) {
    cfg_set("rside_tab", serde_json::json!(tab));
}

/* THEME: the chosen mode, persisted as "theme" in ~/.opensidian.json through the
   SAME store as every other ui preference (cfg_value/cfg_path — no new store, no
   new crate). ABSENT is a third state and it is the important one: absent means
   "the user never chose", and the frontend then follows the system signal
   (prefers-color-scheme; notes/theme/detect-recon.md). So absent != "dark" — a
   Rust-side default here would be a hardcoded theme wearing a system-detection
   costume, which is exactly what item 8 rejected the tauri theme API for. */
#[tauri::command]
fn get_theme() -> Option<String> {
    match cfg_value()["theme"].as_str() {
        Some(t @ ("dark" | "light")) => Some(t.to_string()),
        _ => None, // absent, or a hand-edited junk value = no stored choice
    }
}

#[tauri::command]
fn set_theme(theme: String) {
    if theme != "dark" && theme != "light" {
        return; // never let a typo'd mode into the file: it would read back as "no choice"
    }
    cfg_set("theme", serde_json::json!(theme));
}

/* THE PALETTE AXIS IS GONE (themeone item 8 / R2). It used to live here as
   get_palette/set_palette over a "palette" key in ~/.opensidian.json, a SECOND
   theme axis beside the mode. The operator asked for one axis and one axis
   only, and the colours it selected now ship as real theme FILES
   (src-tauri/themes/, seeded by builtins.rs), chosen through Obsidian's own
   cssTheme picker — so a Rust table of palette ids would be a second, private
   list of themes that the vault's themes/ directory could not extend.

   AN EXISTING ~/.opensidian.json IS NOT REWRITTEN. cfg_value() parses the whole
   object and every writer round-trips it, so a "palette" key left by an
   older build stays in the file, unread, and can never read back as a choice:
   nothing looks it up, so there is no dead palette to apply. It is not deleted
   either — a downgrade keeps working, and unknown keys are the user's, not
   ours. settings::CONFIG_KEYS drops the row with the readers, which is what
   `config_keys_are_all_read_or_written_by_main` checks.

   The MODE axis above (set_theme/get_theme, dark|light) keeps its whole
   contract, including "absent = prefers-color-scheme decides" (R6). */
/* ---- themefs R3 (snippets): thin commands over src-tauri/src/themefs.rs ----
   The vault-CSS axis lives in the VAULT's own .obsidian/appearance.json
   (Obsidian's file, byte-wise round-trip — themefs.rs), never in ~/.opensidian.json:
   pointing opensidian at a vault must find the choice Obsidian already made.
   Every refusal string is user-visible (the frontend puts it on the notice
   banner) and names the file — R6: loud where Obsidian is silent. */


/// what the frontend injects for one snippet or theme: the sanitized bytes
/// plus the R4X.4 strip message when mask declarations were cut (None = none).
/// `bridge` is the item-8 R4 alias sheet (themefs::bridge_css), GENERATED from
/// the theme's sanitized css — themes only (None for snippets: one bridge per
/// PAINTING theme, snippets compose on top and never re-alias the chrome).
#[derive(serde::Serialize)]
struct VaultCss {
    css: String,
    message: Option<String>,
    bridge: Option<String>,
    /// goal overlaytheme: the derived-default sheet (themefs::derived_defaults_css),
    /// themes only — theme properties derived from theme properties (#vault-derivdef)
    derivdef: Option<String>,
}

#[tauri::command]
fn snippets_scan(v: State<Vault>, otel: Option<perf::Ctx>) -> Result<Vec<String>, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    Ok(span_timed!(otel => "snippets_scan", themefs::list_snippets(&root)))
}

#[tauri::command]
fn snippets_enabled(v: State<Vault>) -> Result<Vec<String>, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    Ok(themefs::enabled_snippets(&root))
}

#[tauri::command]
fn snippet_css(v: State<Vault>, label: String, otel: Option<perf::Ctx>) -> Result<VaultCss, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    let (css, message) =
        span_timed!(otel => "snippet_css", themefs::load_snippet(&root, &label))?;
    Ok(VaultCss { css, message, bridge: None, derivdef: None })
}

#[tauri::command]
fn set_snippet_enabled(v: State<Vault>, label: String, on: bool) -> Result<(), String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    themefs::set_snippet_enabled(&root, &label, on)
}

/* ---- plugin-loader item 3: the three commands ui/plugins/loader.js calls ----
   Thin over src-tauri/src/plugins.rs (confinement + format live there, tested
   there). Trust (restricted mode OFF) is ~/.opensidian.json "plugins_trusted"
   keyed by the CANONICAL vault path, so a vault cannot ship itself trusted. */

/* cp-unrestricted (operator ruling 2026-10-18, stock parity): the page CSP
   follows the vault's trust state, per window. One vault per process, so the
   window's pages are this process's vault's pages.
     restricted (default, or no vault yet): the config CSP, byte for byte — no
       'unsafe-eval', no blob: anywhere, media = default-src 'self' (the negative
       control; pinned by csp_is_exactly_this_string_and_no_remote_image_origin).
     trusted: script-src gains 'unsafe-eval' blob:, and worker-src 'self' blob:
       is added — community plugins eval, new Function and spawn blob workers,
       as in stock. Never set in the config: a global unsafe-eval is refused.
       af-fix 1a: media-src 'self' blob: is added too (canvas media cards play
       from a media_read blob); #196: a restricted page plays them CLICK-TO-PLAY (canvas-cards.js mediaLazy).
   Tauri builds the header per page response; page_csp rewrites it after, from
   the trust flag in ~/.opensidian.json (outside the vault). A page already
   loaded keeps its header, so PAGE_EVAL says which one it got and the loader
   reloads once when the flag and the page disagree. */
static PAGE_EVAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn csp_by_trust(header: &str, trusted: bool) -> String {
    if !trusted {
        // #139 (operator 2026-11-16): a restricted page plays audio embeds CLICK-TO-PLAY (editor.js audioFill:
        // preload none, media_read + blob: only after the user presses play), and WebKitGTK plays only from a
        // blob: URL — so the restricted header gains media-src 'self' blob: and NOTHING else: no 'unsafe-eval',
        // no blob: in script-src / worker-src, every other directive byte-identical to the config CSP
        let mut out: Vec<String> = Vec::new();
        let mut media = false;
        for d in header.split(';').map(str::trim).filter(|d| !d.is_empty()) {
            if d.split_whitespace().next() == Some("media-src") {
                media = true;
                out.push(if d.split_whitespace().any(|t| t == "blob:") { d.to_string() } else { format!("{d} blob:") });
            } else {
                out.push(d.to_string());
            }
        }
        if !media {
            out.push("media-src 'self' blob:".into());
        }
        return out.join("; ");
    }
    let mut out: Vec<String> = Vec::new();
    let (mut worker, mut media) = (false, false);
    for d in header.split(';').map(str::trim).filter(|d| !d.is_empty()) {
        match d.split_whitespace().next().unwrap_or("") {
            "script-src" => out.push(format!("{d} 'unsafe-eval' blob:")),
            "worker-src" => {
                worker = true;
                out.push(format!("{d} blob:"));
            }
            // af-fix 1a: canvas media cards play from a blob: (media_read) on a trusted page only
            "media-src" => {
                media = true;
                out.push(format!("{d} blob:"));
            }
            // the synchronous fs route (vfs_sync) is same-origin
            "connect-src" => out.push(format!("{d} 'self'")),
            _ => out.push(d.to_string()),
        }
    }
    if !worker {
        out.push("worker-src 'self' blob:".into());
    }
    // af-fix 1a (operator ruling 2026-10-26): the config CSP has no media-src (media = default-src
    // 'self', no blob:); both branches add media-src 'self' blob: (#139: the restricted one ONLY that)
    if !media {
        out.push("media-src 'self' blob:".into());
    }
    out.join("; ")
}

/// #144 toggle 1 layer 1, per render call: the renderer mints a remote element only
/// when THIS page's CSP carries https: (security::PAGE_REMOTE, set in page_csp from the
/// effective value). Renderer and CSP therefore always agree, and a render costs no
/// config read; a change of the setting reloads the page (ui/security.js), which
/// re-runs page_csp.
fn remote_media_now() -> bool {
    security::PAGE_REMOTE.load(std::sync::atomic::Ordering::SeqCst)
}

/// #144 toggle 4, per render call: vault media elements are minted only while THIS page's
/// CSP still carries opensidian-img: / blob: (security::PAGE_MEDIA, set in page_csp)
fn vault_media_now() -> bool {
    security::PAGE_MEDIA.load(std::sync::atomic::Ordering::SeqCst)
}

/// a render under THIS page's toggle 1 + toggle 4 state (the render commands' one wrapper)
fn with_page_sec<T>(f: impl FnOnce() -> T) -> T {
    security::with_remote(remote_media_now(), || security::with_media(vault_media_now(), f))
}

/// #144 toggle 5 (docs §1 "5 — WebGL"): set the page webview's WebKitSettings enable-webgl.
/// Called at window creation and from security_set when the effective value moves; with it
/// off getContext("webgl" | "webgl2" | "experimental-webgl") is null for app and plugins.
#[cfg(target_os = "linux")]
fn sec_webgl<R: tauri::Runtime>(w: &tauri::WebviewWindow<R>, on: bool) {
    // recorded first: the report security_set returns right after says what was asked for
    security::PAGE_WEBGL.store(on, std::sync::atomic::Ordering::SeqCst);
    let r = w.with_webview(move |pw| {
        use webkit2gtk::{SettingsExt, WebViewExt};
        if let Some(st) = WebViewExt::settings(&pw.inner()) {
            st.set_enable_webgl(on);
            eprintln!("[sec] webgl={} (WebKitSettings enable-webgl)", if on { "on" } else { "off" });
        }
    });
    if let Err(e) = r {
        eprintln!("[sec] webgl={on} not applied: {e}");
    }
}
/// macOS: WKPreferences' WebGL switch (WebKit SPI `_setWebGLEnabled:`) on the live page webview
#[cfg(target_os = "macos")]
fn sec_webgl<R: tauri::Runtime>(w: &tauri::WebviewWindow<R>, on: bool) {
    security::PAGE_WEBGL.store(on, std::sync::atomic::Ordering::SeqCst);
    let r = w.with_webview(move |pw| match macos::webview_pref(pw.inner(), "_setWebGLEnabled:", "_webGLEnabled", on) {
        Ok(_) => eprintln!("[sec] webgl={} (WKPreferences _webGLEnabled)", if on { "on" } else { "off" }),
        Err(e) => eprintln!("[sec] webgl={on} not applied: {e}"),
    });
    if let Err(e) = r {
        eprintln!("[sec] webgl={on} not applied: {e}");
    }
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn sec_webgl<R: tauri::Runtime>(_w: &tauri::WebviewWindow<R>, on: bool) {
    eprintln!("[sec] webgl={on}: no WebKitSettings on this platform, not enforced");
}

/// #144 toggle 6 (docs §1 "6 — HTML canvas"), the LIVE half: canvas turned off after the window
/// was built adds OUR UserScript (all frames, document start) to the page webview's content
/// manager; back on removes exactly that script (never remove_all_scripts: Tauri's own IPC init
/// scripts live there too). Either applies at the next page load (security.js reloads while
/// pageCanvas disagrees). The script object stays on the GTK main thread (with_webview).
#[cfg(target_os = "linux")]
fn sec_canvas<R: tauri::Runtime>(w: &tauri::WebviewWindow<R>, add: bool) {
    // recorded first (like PAGE_WEBGL): a load that starts right after security_set already counts it
    security::CANVAS_LIVE.store(add, std::sync::atomic::Ordering::SeqCst);
    let r = w.with_webview(move |pw| {
        use webkit2gtk::{UserContentManagerExt, WebViewExt};
        thread_local! {
            static OURS: std::cell::RefCell<Option<webkit2gtk::UserScript>> = const { std::cell::RefCell::new(None) };
        }
        let Some(ucm) = WebViewExt::user_content_manager(&pw.inner()) else {
            eprintln!("[sec] canvas: the page webview has no content manager, not applied");
            return;
        };
        OURS.with(|o| {
            let mut o = o.borrow_mut();
            if let Some(old) = o.take() {
                ucm.remove_script(&old);
            }
            if add {
                let us = webkit2gtk::UserScript::new(
                    &security::canvas_script(),
                    webkit2gtk::UserContentInjectedFrames::AllFrames,
                    webkit2gtk::UserScriptInjectionTime::Start,
                    &[],
                    &[],
                );
                ucm.add_script(&us);
                *o = Some(us);
            }
        });
        eprintln!("[sec] canvas={} (live user script {}, next page load)", if add { "off" } else { "on" }, if add { "added" } else { "removed" });
    });
    if let Err(e) = r {
        eprintln!("[sec] canvas live change not applied: {e}");
    }
}
/// macOS: OUR WKUserScript (all frames, document start) added to / removed from the page's
/// WKUserContentController (macos::user_script keeps tauri's own scripts); next page load
#[cfg(target_os = "macos")]
fn sec_canvas<R: tauri::Runtime>(w: &tauri::WebviewWindow<R>, add: bool) {
    security::CANVAS_LIVE.store(add, std::sync::atomic::Ordering::SeqCst);
    let src = add.then(security::canvas_script);
    let r = w.with_webview(move |pw| match macos::user_script(pw.controller(), src.as_deref()) {
        Ok(()) => eprintln!("[sec] canvas={} (live user script {}, next page load)", if add { "off" } else { "on" }, if add { "added" } else { "removed" }),
        Err(e) => eprintln!("[sec] canvas live change not applied: {e}"),
    });
    if let Err(e) = r {
        eprintln!("[sec] canvas live change not applied: {e}");
    }
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn sec_canvas<R: tauri::Runtime>(_w: &tauri::WebviewWindow<R>, add: bool) {
    eprintln!("[sec] canvas off={add}: no user content manager on this platform, applies at the next start");
}

/// #144 toggle 9 (docs §1 "8 + 9"): what the page webview enforces natively. Off: WebKitSettings
/// javascript-can-access-clipboard = false (execCommand copy/cut/paste refuse); on: the value the
/// webview had before we first touched it (wry's choice, today's behaviour). The key / middle-click
/// gate (sec_clip_gate) reads security::PAGE_APPCLIP at each event, so it follows at once.
#[cfg(target_os = "linux")]
fn sec_clip<R: tauri::Runtime>(w: &tauri::WebviewWindow<R>, on: bool) {
    security::PAGE_APPCLIP.store(on, std::sync::atomic::Ordering::SeqCst);
    let r = w.with_webview(move |pw| {
        use webkit2gtk::{SettingsExt, WebViewExt};
        static ORIG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if let Some(st) = WebViewExt::settings(&pw.inner()) {
            let orig = *ORIG.get_or_init(|| st.is_javascript_can_access_clipboard());
            st.set_javascript_can_access_clipboard(on && orig);
            eprintln!("[sec] appClipboard={} (javascript-can-access-clipboard={}, clipboard keys {})", if on { "on" } else { "off" }, on && orig, if on { "pass" } else { "swallowed" });
        }
    });
    if let Err(e) = r {
        eprintln!("[sec] appClipboard={on} not applied: {e}");
    }
}
/// macOS: WKPreferences' JS clipboard access (SPI `_setJavaScriptCanAccessClipboard:`): off = false,
/// on = the value the webview had before we first touched it; the key gate (sec_clip_gate) reads
/// PAGE_APPCLIP at each key press
#[cfg(target_os = "macos")]
fn sec_clip<R: tauri::Runtime>(w: &tauri::WebviewWindow<R>, on: bool) {
    security::PAGE_APPCLIP.store(on, std::sync::atomic::Ordering::SeqCst);
    let r = w.with_webview(move |pw| {
        static ORIG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let set = |v: bool| macos::webview_pref(pw.inner(), "_setJavaScriptCanAccessClipboard:", "_javaScriptCanAccessClipboard", v);
        let orig = match ORIG.get() {
            Some(o) => *o,
            None => match set(false) {
                Ok(b) => *ORIG.get_or_init(|| b.unwrap_or(false)),
                Err(e) => return eprintln!("[sec] appClipboard={on} not applied: {e}"),
            },
        };
        match set(on && orig) {
            Ok(_) => eprintln!("[sec] appClipboard={} (javascript-can-access-clipboard={}, clipboard keys {})", if on { "on" } else { "off" }, on && orig, if on { "pass" } else { "swallowed" }),
            Err(e) => eprintln!("[sec] appClipboard={on} not applied: {e}"),
        }
    });
    if let Err(e) = r {
        eprintln!("[sec] appClipboard={on} not applied: {e}");
    }
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn sec_clip<R: tauri::Runtime>(_w: &tauri::WebviewWindow<R>, on: bool) {
    security::PAGE_APPCLIP.store(on, std::sync::atomic::Ordering::SeqCst);
    eprintln!("[sec] appClipboard={on}: no native key gate on this platform, commands still refuse");
}

/// #144 toggle 9: GTK handlers on the page webview, connected once. GTK runs these BEFORE
/// WebKit's own key-press / button-press class handlers (both signals are RUN_LAST), and no
/// page script can reach them. While PAGE_APPCLIP is off a clipboard binding (security::clip_key)
/// and a middle-click (PRIMARY paste) are swallowed and the page is told why ("security-clip",
/// shown as a notice naming the toggle). On: every event passes untouched.
#[cfg(target_os = "linux")]
fn sec_clip_gate(w: &tauri::WebviewWindow) {
    let win = w.clone();
    let r = w.with_webview(move |pw| {
        use gtk::glib::translate::IntoGlib;
        use gtk::prelude::*;
        let wv: gtk::Widget = pw.inner().upcast();
        let off = || !security::PAGE_APPCLIP.load(std::sync::atomic::Ordering::SeqCst);
        let say = move |w: &tauri::WebviewWindow, what: &str| {
            use tauri::Emitter;
            eprintln!("[sec] refused {what}: {}", security::clip_key_text());
            let _ = w.emit("security-clip", security::clip_key_text());
        };
        {
            let win = win.clone();
            wv.connect_key_press_event(move |_, e| {
                let m = e.state();
                let k = e.keyval().into_glib();
                if off() && security::clip_key(k, m.contains(gdk::ModifierType::CONTROL_MASK), m.contains(gdk::ModifierType::SHIFT_MASK)) {
                    say(&win, &format!("clipboard key {k:#x}"));
                    return gtk::glib::Propagation::Stop;
                }
                gtk::glib::Propagation::Proceed
            });
        }
        wv.connect_button_press_event(move |_, e| {
            if off() && e.button() == 2 {
                say(&win, "middle-click paste");
                return gtk::glib::Propagation::Stop;
            }
            gtk::glib::Propagation::Proceed
        });
    });
    if let Err(e) = r {
        eprintln!("[sec] could not wire the clipboard key gate: {e}");
    }
}
/// macOS: an NSEvent key-down monitor (macos::clip_key_monitor) — AppKit runs it before the Edit
/// menu's key equivalents and before WebKit, and no page script can reach it. While PAGE_APPCLIP
/// is off, Cmd+C/X/V for this window are swallowed and the page told why ("security-clip").
#[cfg(target_os = "macos")]
fn sec_clip_gate(w: &tauri::WebviewWindow) {
    let nsw = match w.ns_window() {
        Ok(p) => p as usize,
        Err(e) => return eprintln!("[sec] could not wire the clipboard key gate: {e}"),
    };
    let win = w.clone();
    let r = w.run_on_main_thread(move || {
        macos::clip_key_monitor(
            nsw,
            || !security::PAGE_APPCLIP.load(std::sync::atomic::Ordering::SeqCst),
            move |what| {
                use tauri::Emitter;
                eprintln!("[sec] refused {what}: {}", security::clip_key_text());
                let _ = win.emit("security-clip", security::clip_key_text());
            },
        )
    });
    if let Err(e) = r {
        eprintln!("[sec] could not wire the clipboard key gate: {e}");
    }
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn sec_clip_gate(_w: &tauri::WebviewWindow) {}

/// R33 (T2 099 wmframe, #448): tauri-runtime-wry 2.13 hooks every Linux page webview with an
/// "undecorated resizing" inset (undecorated_resizing.rs, gtk mod): a 5 px border where its
/// motion-notify handler sets a resize cursor and its button-press handler calls
/// gdk begin_resize_drag and returns Propagation::Stop. 2.11.4 returned Proceed, so the page still
/// got the press; since 2.13 a press on the window edge never reaches WebKit, the R33 grips in
/// ui/main.js (wfBegin -> win_rect + win_gesture) never start, and on a WM-less display GDK's
/// emulated move-resize sizes the window instead (wmframe: "resize e ... win_gesture count stuck").
/// The frame is this app's job (R33, both paths: our geometry, or the WM handover in wfBegin), so
/// that inset is switched off: on each of the two signals the NEWEST handler present right after
/// build is blocked. Handler ids grow with every connect, and attach_resize_handler is the last
/// connect inside tauri's build (after wry's synthetic back/forward press handler, which stays).
/// Runs as the first with_webview after build, i.e. before sec_clip_gate adds its press handler.
#[cfg(target_os = "linux")]
fn wframe_own_inset(w: &tauri::WebviewWindow) {
    let r = w.with_webview(move |pw| {
        use gtk::glib::gobject_ffi as gf;
        use gtk::glib::object::ObjectType;
        use gtk::glib::translate::IntoGlib;
        use gtk::prelude::*;
        let wv: gtk::Widget = pw.inner().upcast();
        let inst = wv.as_ptr() as *mut gf::GObject;
        let ty = gtk::Widget::static_type().into_glib();
        for sig in [&b"button-press-event\0"[..], &b"motion-notify-event\0"[..]] {
            let name = String::from_utf8_lossy(&sig[..sig.len() - 1]).into_owned();
            // SAFETY: GTK main thread (with_webview); `inst` is the live page webview, `sig` is
            // NUL-terminated; only handlers found on this instance are blocked/unblocked.
            let ids = unsafe {
                let id = gf::g_signal_lookup(sig.as_ptr() as *const std::os::raw::c_char, ty);
                let mut ids: Vec<std::os::raw::c_ulong> = Vec::new();
                while id != 0 && ids.len() < 16 {
                    let h = gf::g_signal_handler_find(
                        inst,
                        gf::G_SIGNAL_MATCH_ID | gf::G_SIGNAL_MATCH_UNBLOCKED,
                        id,
                        0,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                    if h == 0 {
                        break;
                    }
                    gf::g_signal_handler_block(inst, h);
                    ids.push(h);
                }
                // keep only the newest blocked (tauri's inset); everything older runs as before
                let newest = ids.iter().copied().max();
                for &h in &ids {
                    if Some(h) != newest {
                        gf::g_signal_handler_unblock(inst, h);
                    }
                }
                ids
            };
            eprintln!("[wframe] {name}: {} handler(s) at build, newest {:?} blocked (tauri resize inset)", ids.len(), ids.iter().max());
        }
    });
    if let Err(e) = r {
        eprintln!("[wframe] could not switch off the tauri resize inset: {e}");
    }
}
#[cfg(not(target_os = "linux"))]
fn wframe_own_inset(_w: &tauri::WebviewWindow) {}

/// #444 "resize mouse appears even when maximized": ui/main.js hides its eight resize grips while
/// the window is maximized or fullscreen (wrzPaint, from win_rect's GDK state). The page must hear
/// EVERY state change, whoever made it (our button, a double-click on the strip, a keyboard chord,
/// the WM's own keys or menu): GDK's window-state-event is that one place. A maximize that keeps
/// the size (a window already as big as the screen) fires no DOM resize, so this is not optional.
/// No payload: the page re-asks win_rect (the state it paints from stays one source).
#[cfg(target_os = "linux")]
fn win_state_events(w: &tauri::WebviewWindow) {
    let w2 = w.clone();
    let r = w.run_on_main_thread(move || {
        use gtk::prelude::WidgetExt;
        let Ok(gw) = w2.gtk_window() else {
            eprintln!("[win_state] no GTK window: state changes reach the page only through resize/focus");
            return;
        };
        let w3 = w2.clone();
        gw.connect_window_state_event(move |_, e| {
            use tauri::Emitter;
            eprintln!("[win_state] changed={:?} now={:?}", e.changed_mask(), e.new_window_state());
            let _ = w3.emit("win-state", ());
            gtk::glib::Propagation::Proceed
        });
    });
    if let Err(e) = r {
        eprintln!("[win_state] could not wire window-state-event: {e}");
    }
}
#[cfg(not(target_os = "linux"))]
fn win_state_events(_w: &tauri::WebviewWindow) {}

/// the response hook of the page window: an HTML page (the only responses
/// Tauri gives a CSP header) gets the header of the vault's trust state
fn page_csp(h: &tauri::AppHandle, res: &mut tauri::http::Response<std::borrow::Cow<'static, [u8]>>) {
    use tauri::Manager;
    let Some(base) = res.headers().get("Content-Security-Policy").and_then(|v| v.to_str().ok()).map(str::to_owned) else {
        return;
    };
    let trusted = cur_vault(&h.state::<Vault>()).is_some_and(|r| plugins::is_trusted(&cfg_value(), &r));
    // #144 toggle 1 layer 2: https: in img-src / media-src only while the EFFECTIVE value is on
    // (offline and lockdown force it off in security::effective_with)
    let eff = security::effective(&cfg_value());
    let remote = eff.sec.remote_media;
    // #144 toggle 4 layer 2: off drops opensidian-img: (img-src) and blob: (media-src)
    let media = eff.sec.vault_media;
    // #144 toggle 6 CSP layer: off drops blob: from worker-src
    // #144 toggle 12: lockdown (trusted is already false there: plugins::is_trusted_key) also
    // drops 'wasm-unsafe-eval' from the restricted header
    let csp = security::csp_lockdown(
        &security::csp_canvas(&security::csp_media(&security::csp_remote(&csp_by_trust(&base, trusted), remote), media), eff.sec.canvas),
        eff.lockdown,
    );
    match tauri::http::HeaderValue::from_str(&csp) {
        Ok(v) => {
            res.headers_mut().insert("Content-Security-Policy", v);
            PAGE_EVAL.store(trusted, std::sync::atomic::Ordering::SeqCst);
            security::PAGE_REMOTE.store(remote, std::sync::atomic::Ordering::SeqCst);
            security::PAGE_MEDIA.store(media, std::sync::atomic::Ordering::SeqCst);
        }
        // keep Tauri's (restricted) header: never widen on a failure
        Err(_) => {
            PAGE_EVAL.store(false, std::sync::atomic::Ordering::SeqCst);
            security::PAGE_REMOTE.store(false, std::sync::atomic::Ordering::SeqCst);
            security::PAGE_MEDIA.store(media, std::sync::atomic::Ordering::SeqCst);
        }
    }
    eprintln!("[csp] page trusted={trusted} Content-Security-Policy: {}", res.headers()["Content-Security-Policy"].to_str().unwrap_or("?"));
    eprintln!("[sec] page remoteMedia={remote}");
    eprintln!("[sec] page vaultMedia={media}");
    eprintln!("[sec] page lockdown={}", eff.lockdown);
}

/* ---- cp-unrestricted: synchronous fs for plugins (fs.existsSync, readFileSync, ...).
   Stock plugins call Node's *Sync fs at load; an invoke is always async, so the page
   reaches the SAME confined core as plugin_vfs (vaultfs::plugin_op) through a
   same-origin synchronous XHR on the app's own scheme. The request never reaches the
   asset resolver's answer: this hook replaces it. Gated on the vault's trust flip
   exactly like plugin_vfs; connect-src 'self' is only in a trusted page's CSP. */
const VFS_SYNC_PATH: &str = "/__os_vfs_sync";

type PageResponse = tauri::http::Response<std::borrow::Cow<'static, [u8]>>;

fn vfs_sync_answer(root: Option<&Path>, trusted: bool, post: bool, body: &[u8]) -> (u16, serde_json::Value) {
    use serde_json::json;
    let Some(root) = root else { return (403, json!({ "err": "EPERM: no vault open" })) };
    if !trusted {
        return (403, json!({ "err": "EPERM: restricted mode, plugin file access is off" }));
    }
    if !post {
        return (405, json!({ "err": "EINVAL: POST only" }));
    }
    let Ok(a) = serde_json::from_slice::<serde_json::Value>(body) else { return (400, json!({ "err": "EINVAL: bad request" })) };
    let s = |k: &str| a.get(k).and_then(|v| v.as_str());
    let (Some(op), Some(path)) = (s("op"), s("path")) else { return (400, json!({ "err": "EINVAL: op and path are required" })) };
    let recursive = a.get("recursive").and_then(|v| v.as_bool()).unwrap_or(false);
    // git-chmod: fs.chmod / chmodSync / promises.chmod (node-desktop.js) — only here, on the
    // trusted sync route; vaultfs::plugin_chmod re-checks trust, confines and masks the mode
    if op == "chmod" {
        let Some(mode) = a.get("mode").and_then(|v| v.as_u64()) else { return (400, json!({ "err": "EINVAL: chmod needs an integer mode" })) };
        return match vaultfs::plugin_chmod(root, trusted, path, (mode & u64::from(vaultfs::PLUGIN_MODE_MASK)) as u32) {
            Ok(v) => (200, json!({ "ok": v })),
            Err(e) => (200, json!({ "err": e })),
        };
    }
    match vaultfs::plugin_op(root, op, path, s("to"), s("data"), recursive) {
        Ok(v) => (200, json!({ "ok": v })),
        Err(e) => (200, json!({ "err": e })),
    }
}

/* #296: the sync frame. A page's CSP is fixed when it loads, so the page that was open when the
   vault became trusted (the community-plugins switch) still has the restricted connect-src, and
   a plugin enabled there (obsidian-git: fs.statSync at load) had its first *Sync call refused by
   the CSP: the plugin failed with EIO "A network error occurred", then loader.js reloaded the page
   into the trusted CSP and the plugin ran a SECOND time (its programs asked again; stock loads it
   once, without an error). loader.js now loads this empty document in a hidden frame while the
   vault is trusted and the page is not, and node-desktop.js takes the synchronous XHR from that
   frame: the frame's own header decides the connection. Its CSP is the narrowest there is: nothing
   at all may load or run in it, plus connect-src 'self' only while the vault is trusted (the same
   condition as vfs_sync itself, which still refuses a restricted vault on its own). Served here,
   not by page_csp: it is no page, so it must not move PAGE_EVAL / PAGE_REMOTE / PAGE_MEDIA. */
const VFS_FRAME_PATH: &str = "/__os_vfs_frame";

fn vfs_frame_csp(trusted: bool) -> &'static str {
    if trusted {
        "default-src 'none'; connect-src 'self'"
    } else {
        "default-src 'none'"
    }
}

fn vfs_frame(h: &tauri::AppHandle) -> PageResponse {
    use tauri::Manager;
    let trusted = cur_vault(&h.state::<Vault>()).is_some_and(|r| plugins::is_trusted(&cfg_value(), &r));
    tauri::http::Response::builder()
        .status(200)
        .header("Content-Type", "text/html; charset=utf-8")
        .header("Content-Security-Policy", vfs_frame_csp(trusted))
        .header("Cache-Control", "no-store")
        .header("X-Content-Type-Options", "nosniff")
        .body(std::borrow::Cow::Borrowed(&b"<!doctype html><meta charset=\"utf-8\"><title></title>"[..]))
        .expect("vfs frame response")
}

fn vfs_sync(h: &tauri::AppHandle, req: &tauri::http::Request<Vec<u8>>) -> PageResponse {
    use tauri::Manager;
    let root = cur_vault(&h.state::<Vault>());
    let trusted = root.as_deref().is_some_and(|r| plugins::is_trusted(&cfg_value(), r));
    let (status, v) = vfs_sync_answer(root.as_deref(), trusted, req.method() == tauri::http::Method::POST, req.body());
    if status == 403 {
        eprintln!("[plugin] refused {VFS_SYNC_PATH}: restricted mode (403)");
    }
    tauri::http::Response::builder()
        .status(status)
        .header("Content-Type", "application/json")
        .header("Cache-Control", "no-store")
        .header("X-Content-Type-Options", "nosniff")
        .body(std::borrow::Cow::Owned(v.to_string().into_bytes()))
        .expect("vfs sync response")
}

/// #144 toggle 11: the answer for an engine's bytes while its switch is off
fn engine_off_response(why: &str) -> PageResponse {
    tauri::http::Response::builder()
        .status(403)
        .header("Content-Type", "text/plain; charset=utf-8")
        .header("Cache-Control", "no-store")
        .header("X-Content-Type-Options", "nosniff")
        .body(std::borrow::Cow::Owned(format!("403: {why}\n").into_bytes()))
        .expect("engine off response")
}

/// the app window, from the config entry, with page_csp on its responses
fn page_window(app: &tauri::AppHandle, wc: &tauri::utils::config::WindowConfig) -> tauri::Result<()> {
    let h = app.clone();
    let b = tauri::WebviewWindowBuilder::from_config(app, wc)?;
    // #220: translations are ready before the first script runs (ui/i18n.js)
    let b = b.initialization_script(&i18n_init_js());
    // #281: the boot theme is on <html> before the first paint (style.css keys the pre-JS palette on it)
    let b = b.initialization_script(&theme_init_js(get_theme().as_deref()));
    // census-gate: the title census exists only when opted in (census.rs); off = no script, no flag
    let b = if census::on() { b.initialization_script(census::INIT_JS) } else { b };
    #[cfg(feature = "devui")]
    let b = if devui::root().is_some() { b.initialization_script(devui::INIT_JS) } else { b };
    // #51: Tauri's own handler claims EVERY drag offering text/uri-list — a browser link drag
    // too — so the link never reached the editor (attach_drop: Refused::Remote). xdnd owns the
    // transport instead: a drop naming a local file still goes drop-files -> attach_drop, the rest
    // is WebKit's (the DOM drop -> Ed.htmlDrop converts its text/html, like stock)
    let b = b.disable_drag_drop_handler();
    // 06-W6-3: no download, ever. Without a handler WebView2 saves any `<a download>` / blob into
    // %USERPROFILE%\Downloads with no consent and no vault rule (and there is no OS sandbox
    // backstop on Windows); false on Requested cancels it.
    #[cfg(windows)]
    let b = b.on_download(|_, _| false);
    // macOS port: the native traffic lights over the app's top-left corner (title bar overlaid on
    // the webview, no title text); the app's own min/max/close and resize strips are hidden by
    // ui/style.css html.os-mac. AppKit also gives the window its native resize edges back.
    #[cfg(target_os = "macos")]
    let b = b.decorations(true).title_bar_style(tauri::TitleBarStyle::Overlay).hidden_title(true);
    // #439 window corners: on Linux the frameless window is TRANSPARENT (RGBA visual + transparent
    // webview background), the precondition for Settings > Appearance > Window corners = Round. A
    // visual cannot change after creation, so it is always on and the setting itself is pure CSS
    // (ui/main.js wcApply, style.css html.os-wround). Square (Edgy / maximized / no compositor) is
    // the old picture: html has no background, so body's --bg-base propagates to the canvas and
    // fills every pixel. macOS / Windows round natively and are not touched.
    #[cfg(target_os = "linux")]
    let b = b.transparent(true);
    // #144 toggle 6: canvas off at creation = the stubs as an ALL-FRAMES initialization script,
    // guaranteed before the first document (it lives as long as the window: back on = restart)
    let b = if security::effective(&cfg_value()).sec.canvas {
        b
    } else {
        security::CANVAS_FIXED.store(true, std::sync::atomic::Ordering::SeqCst);
        eprintln!("[sec] canvas=off (all-frames user script at window creation)");
        b.initialization_script_for_all_frames(security::canvas_script())
    };
    let w = b.on_web_resource_request(move |req, res| {
        if req.uri().path() == VFS_SYNC_PATH {
            *res = vfs_sync(&h, &req);
        } else if req.uri().path() == VFS_FRAME_PATH {
            *res = vfs_frame(&h);
        // (the config is read only for an engine path, not for every asset)
        } else if let Some(why) = security::engine_of(req.uri().path())
            .and_then(|_| security::engine_refusal(&security::effective(&cfg_value()), req.uri().path()))
        {
            // #144 toggle 11: the engine's parser bytes never reach the page (403, whoever asks)
            eprintln!("[sec] refused {}: {why} (403)", req.uri().path());
            *res = engine_off_response(&why);
        } else {
            // #144 toggle 11: an engine's bytes are never cached, so a reload after its switch
            // went off cannot be fed the parser from WebKit's memory cache
            if security::engine_of(req.uri().path()).is_some() {
                res.headers_mut().insert("Cache-Control", tauri::http::HeaderValue::from_static("no-store"));
            }
            #[cfg(feature = "devui")]
            devui::serve(req.uri().path(), res);
            page_csp(&h, res)
        }
    })
    // #116: a (re)load voids the old page's recorder token and any arm
    // (#136: and ends a recording the old page started: its recorder webview is closed)
    .on_page_load(|w, p| {
        // #281: a page load (started / finished) is a boot step for the fail-open reveal timer
        BOOT_GATE.progress();
        if p.event() == tauri::webview::PageLoadEvent::Started {
            // goal ftree-fast: the hidden vault-boot window is mapped when its page STARTS loading,
            // like stock (~270 ms after launch); ui/boot.js covers the page in one colour until the
            // workspace is in, so the user still sees it arrive in one step (#281). Only the first
            // load of an armed boot (the gate is taken once); boot.js / enterVault's boot_reveal are
            // then no-ops.
            if BOOT_GATE.armed() {
                use tauri::Manager;
                let app = w.app_handle().clone();
                reveal::ready(&BOOT_GATE, |why| boot_show(&app, why));
            }
            audiorec::page_started(w.label());
            use tauri::Manager;
            rec_close(w.app_handle(), w.label());
            // #144 toggles 8 + 9: a MAIN-FRAME load = a fresh realm, no community code in it
            // yet. Not page_csp: that also runs for an iframe's HTML, which a plugin could load
            // to wash the taint; load-changed is the webview's main frame only.
            security::REALM_PLUGIN.store(false, std::sync::atomic::Ordering::SeqCst);
            eprintln!("[sec] realm clean (page load started)");
            // #144 toggle 6: this document gets the canvas stubs iff they are in the content manager now
            let cv = !security::canvas_installed();
            security::PAGE_CANVAS.store(cv, std::sync::atomic::Ordering::SeqCst);
            eprintln!("[sec] page canvas={}", if cv { "on" } else { "off" });
        }
    })
    .build()?;
    // R33 (T2 099 wmframe): the frame's resize grips are ours, not tauri's 5 px inset. FIRST
    // with_webview after build: it must run before sec_clip_gate connects its own press handler.
    wframe_own_inset(&w);
    // #444: every WM state change (maximize / fullscreen / restore) reaches the page (resize grips)
    win_state_events(&w);
    // #116: the microphone gate (audio-only, armed by the core recorder; audiorec.rs)
    audiorec::install(&w);
    // 09-F1: audiorec has no WebView2 hook; this gate answers every permission request
    #[cfg(windows)]
    wv2perm::install_then(&w, || {});
    xdnd::attach(&w);
    // #144 toggle 5: WebGL as the effective value says, before the page's first script runs
    // (the setting is read by getContext, not at load, so a later security_set applies live too)
    sec_webgl(&w, security::effective(&cfg_value()).sec.webgl);
    // #144 toggle 9: the native clipboard gate (always wired; it passes everything while on)
    // and javascript-can-access-clipboard as the effective value says
    sec_clip_gate(&w);
    sec_clip(&w, security::effective(&cfg_value()).sec.app_clipboard);
    Ok(())
}

fn plugins_state_of(root: &Path) -> serde_json::Value {
    serde_json::json!({
        // which CSP the loaded page got (page_csp): eval allowed or not
        "pageEval": PAGE_EVAL.load(std::sync::atomic::Ordering::SeqCst),
        "trusted": plugins::is_trusted(&cfg_value(), root),
        // #144 toggle 12: why a trusted vault reads restricted right now
        "lockdown": security::trust_blocked(),
        "enabled": plugins::enabled_ids(root),
        "installed": plugins::installed(root),
        // #251: per installed plugin "ok" | "new" | "changed" | "damaged" | "unreadable" (plugin_pins::Status)
        "pins": pins_state_of(root),
    })
}

/// #251: {status: {id: word}, changed: {id: [file]}, error: null | text} — re-measured from disk
fn pins_state_of(root: &Path) -> serde_json::Value {
    let cfg = cfg_value();
    let vid = plugins::trust_key(root).id;
    let mut status = serde_json::Map::new();
    let mut changed = serde_json::Map::new();
    for p in plugins::installed(root) {
        let Some(id) = p["id"].as_str() else { continue };
        let s = plugin_pins::status(&cfg, vid.as_deref(), root, id);
        if let plugin_pins::Status::Changed(d) = &s {
            changed.insert(id.into(), serde_json::json!(d));
        }
        status.insert(id.into(), serde_json::json!(s.word()));
    }
    let error = match (plugin_pins::table(&cfg, vid.as_deref()), &vid) {
        (Err(e), _) => serde_json::json!(e),
        (Ok(_), None) => serde_json::json!(plugin_pins::NO_IDENTITY),
        _ => serde_json::Value::Null,
    };
    serde_json::json!({ "status": status, "changed": changed, "error": error })
}

/// #251: of `ids`, those installed in this vault whose files do not match a pin now (new / changed /
/// damaged store), measured from disk (at most plugin_pins::MAX_ACK, each once). What a native
/// question lists and, on its Allow / Trust, exactly what is pinned.
fn pin_ack_items(cfg: &serde_json::Value, vid: &str, root: &Path, ids: Vec<String>) -> Vec<plugin_pins::AckItem> {
    let installed: Vec<String> = plugins::installed(root).iter().filter_map(|p| p["id"].as_str().map(String::from)).collect();
    let mut items: Vec<plugin_pins::AckItem> = Vec::new();
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    for id in ids {
        if items.len() >= plugin_pins::MAX_ACK || !installed.contains(&id) || items.iter().any(|i| i.id == id) {
            continue;
        }
        let Ok(f) = plugin_pins::read_files(root, &id) else { continue };
        let was = plugin_pins::status_of(cfg, Some(vid), &id, &f);
        if was == plugin_pins::Status::Ok {
            continue;
        }
        let old_version = plugin_pins::pin(cfg, Some(vid), &id).ok().flatten().map(|p| p.version);
        items.push(plugin_pins::AckItem { pin: plugin_pins::pin_of(&f, "ack", at), id, was, old_version });
    }
    items
}

/* #251 (F-40): the page-reachable way to pin a plugin found on disk in a vault that is already
   trusted (the other: plugins_set's trust question, which lists the same measurement). The page names ids;
   Rust keeps those that are installed in this vault and not matching a pin now (new / changed /
   damaged store), measures their files, and asks ONE native question listing all of them (on the
   first start after the upgrade that is every enabled plugin of a trusted vault, in one dialog).
   Allow = exactly the measured pins are written (cfgstore Op::PluginPinSet); a file that changes
   after the measurement does not match and stays refused. Cancel / any failure = nothing written.
   Restricted mode and lockdown: refused before anything is asked (no plugin runs there anyway). */
#[tauri::command]
async fn plugins_pin_ack(win: tauri::Window, v: State<'_, Vault>, ids: Vec<String>) -> Result<serde_json::Value, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    if !plugins::is_trusted(&cfg_value(), &root) {
        return Err("restricted mode is on: no plugin code runs in this vault, nothing to allow".into());
    }
    let slot = consent::admit()?;
    let tk = plugins::trust_key(&root);
    let vid = tk.id.clone().ok_or(plugins::NO_IDENTITY)?;
    let cfg = cfg_value();
    let damaged = plugin_pins::table(&cfg, Some(&vid)).is_err();
    let items = pin_ack_items(&cfg, &vid, &root, ids);
    if items.is_empty() {
        return Ok(plugins_state_of(&root));
    }
    let text = plugin_pins::ack_text(&tk.path, &items, damaged);
    if !consent::ask(slot, win, consent::Kind::PluginAck, consent::plugin_ack_question(text)).await? {
        eprintln!("[plugin-pins] {} plugin(s) not allowed (cancelled), nothing written", items.len());
        return Ok(plugins_state_of(&root));
    }
    let ops: Vec<cfgstore::Op> =
        items.iter().map(|i| cfgstore::Op::PluginPinSet { vault: vid.clone(), plugin: i.id.clone(), pin: i.pin.clone() }).collect();
    cfg_update(&ops);
    for i in &items {
        eprintln!("[plugin-pins] allowed {} {} (main.js {})", i.id, i.pin.version, &i.pin.main[..16]);
    }
    Ok(plugins_state_of(&root))
}

/// {trusted, enabled:[id], installed:[{id, manifest, hasMain, hasStyles}]}
#[tauri::command]
fn plugins_state(v: State<Vault>, otel: Option<perf::Ctx>) -> Result<serde_json::Value, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    // #127 migration: a trust entry from before the identity binding is bound to the directory
    // this boot finds at its path (plugins::bind_legacy); every later boot compares against it.
    // InsertIn (review #129): written only if still absent under the config lock, so this stale
    // snapshot never overwrites an identity a concurrent trust-ON recorded
    if let Some((p, k, id)) = plugins::bind_legacy(&cfg_value(), &plugins::trust_key(&root)) {
        eprintln!("[plugins] trust {k:?}: bound to directory {id}");
        cfg_update(&[cfgstore::Op::InsertIn(p, k, id)]);
    }
    Ok(span_timed!(otel => "plugins_state", plugins_state_of(&root)))
}

/// restricted mode (trusted) and/or one enable toggle; answers the new state.
/// spawn-consent (a): any page script can invoke this, so turning trust ON
/// for a vault that is not trusted yet is asked natively first
/// (consent::TRUST_TITLE, the canonical vault path from Rust). Cancel = this
/// call writes NOTHING (neither the flag nor an enable toggle in the same
/// call) and answers the unchanged state. Turning trust OFF is never asked.
/// G1 (PR #41): the trust epoch is read before the dialog opens and checked under the
/// lifecycle lock the flag is written under — a Trust answer from a dialog that was open
/// across another flip (a trust-OFF: kill_all + close_all) is discarded with an
/// error, nothing written (desk_proc::trust_write).
/// async: tauri runs it off the main thread, which the open dialog needs.
#[tauri::command]
async fn plugins_set(
    win: tauri::Window,
    v: State<'_, Vault>,
    trusted: Option<bool>,
    id: Option<String>,
    on: Option<bool>,
    otel: Option<perf::Ctx>,
) -> Result<serde_json::Value, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    // G1: the epoch before anything is read or asked (the guard is dropped before the await)
    let seen = {
        let life = desk_proc::lifecycle();
        desk_proc::trust_epoch(&life)
    };
    // #144 toggle 12: under lockdown every vault is restricted (plugins::is_trusted_key); a trust-ON
    // would only be written and not apply, so it is refused before anything is asked or written
    if trusted == Some(true) && security::trust_blocked() {
        return Err(format!("turning restricted mode off: every vault is restricted while lockdown is on {}", security::named("lockdown")));
    }
    // P1 (PR #42): every ON write carries `seen`, also when the vault was already trusted and
    // nothing is asked — a trust-OFF landing after the is_trusted read makes it EAGAIN
    let (ask, carries) = desk_proc::trust_plan(trusted == Some(true), seen, || plugins::is_trusted(&cfg_value(), &root));
    // #251 + plgsettings (0.9.7 T2): the pins the trust question below listed (vault identity, items)
    let mut trust_pins: Option<(String, Vec<plugin_pins::AckItem>)> = None;
    if ask {
        // BB2 (PR #42 round 11): the place in the question queue before trust_key (a lookup)
        let slot = consent::admit()?;
        let key = plugins::trust_key(&root);
        // #127 (review #129): a root without an identity cannot be trusted — say so, do not ask
        if trusted == Some(true) && key.id.is_none() {
            return Err(plugins::NO_IDENTITY.into());
        }
        // #251: the enabled plugins this flip would run that are not allowed as they are on disk are
        // measured now and listed IN the trust question (one native question, like stock's one
        // confirm); Trust pins exactly that measurement with the flag. Code that changes after the
        // measurement does not match its pin and stays refused (serve_pinned), fail closed.
        let mut q = consent::trust_question(&key);
        if let Some(vid) = key.id.clone() {
            let cfg = cfg_value();
            let damaged = plugin_pins::table(&cfg, Some(&vid)).is_err();
            let items = pin_ack_items(&cfg, &vid, &root, plugins::enabled_ids(&root));
            if !items.is_empty() {
                q = consent::trust_question_with_plugins(&key, &plugin_pins::ack_text(&key.path, &items, damaged));
                trust_pins = Some((vid, items));
            }
        }
        if !consent::ask(slot, win, consent::Kind::Trust, q).await? {
            eprintln!("[consent] trust {key:?}: cancelled, nothing written");
            return Ok(plugins_state_of(&root));
        }
    }
    let asked = carries;
    span_timed!(otel => "plugins_set", (|| -> Result<serde_json::Value, String> {
        if let Some(t) = trusted {
            // F5/N5: held across (flag write, kill_all, close_all), the lock desk_proc_spawn holds
            // across (trust recheck, start, register) and desk_net_listen across (check, bind, register) — no spawn can land between the write and the kill
            // CC1 (PR #42 round 12): the trust key (canonicalize of the vault root, a path lookup)
            // before the lock, so a stalled vault mount cannot hold up the lock this write takes
            let key = plugins::trust_key(&root);
            // #127: ON binds the entry to this directory (plugins::trust_bind: the identity written with
            // the flag, one update); a root without an identity is refused here, before the lock, nothing written
            let bind = plugins::trust_bind(&key, t)?;
            let life = desk_proc::lifecycle();
            // G1: a Trust answer that went stale while its dialog was open writes nothing
            if let Err(e) = desk_proc::trust_write(asked, &life) {
                eprintln!("[consent] trust {key:?}: answer from before another flip, discarded, nothing written");
                return Err(e);
            }
            let mut ops = vec![cfgstore::Op::SetIn(plugins::TRUST_KEY.into(), key.path.clone(), serde_json::json!(t))];
            if let Some(id) = bind {
                ops.push(cfgstore::Op::SetIn(plugins::TRUST_ID_KEY.into(), key.path.clone(), serde_json::json!(id)));
            }
            // #251: the pins the Trust answer covered, in the same update as the flag; only for the
            // folder identity that was asked about (a folder swapped in meanwhile gets none: fail closed)
            let mut pinned = Vec::new();
            if let Some((vid, items)) = trust_pins.as_ref().filter(|(vid, _)| t && key.id.as_deref() == Some(vid.as_str())) {
                for i in items {
                    ops.push(cfgstore::Op::PluginPinSet { vault: vid.clone(), plugin: i.id.clone(), pin: i.pin.clone() });
                    pinned.push(i);
                }
            }
            cfg_update(&ops);
            for i in pinned {
                eprintln!("[plugin-pins] allowed {} {} (main.js {}) with the trust answer", i.id, i.pin.version, &i.pin.main[..16]);
            }
            if !t {
                desk_proc::kill_all(&life); // flip OFF: what plugins started stops with them
                desk_net::close_all(&life); // N5: so do its listeners, under the lock desk_net_listen binds under
            }
        }
        if let (Some(id), Some(on)) = (id.as_deref(), on) {
            plugins::set_enabled(&root, id, on)?;
        }
        Ok(plugins_state_of(&root))
    })())
}

/// op "load" -> data.json (null if absent) | "save" (data) -> null | "styles" -> css or null
#[tauri::command]
fn plugin_io(
    v: State<Vault>,
    id: String,
    op: String,
    data: Option<serde_json::Value>,
    otel: Option<perf::Ctx>,
) -> Result<serde_json::Value, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    span_timed!(otel => "plugin_io", match op.as_str() {
        "load" => plugins::read_data(&root, &id),
        "save" => plugins::write_data(&root, &id, data.as_ref().unwrap_or(&serde_json::Value::Null))
            .map(|_| serde_json::Value::Null),
        // #251: a plugin's css is applied only while the plugin matches its pin
        "styles" => plugins::read_styles_pinned(&root, &id, &cfg_value(), plugins::trust_key(&root).id.as_deref())
            .map(|s| s.map_or(serde_json::Value::Null, serde_json::Value::String)),
        _ => Err(format!("plugin_io: unknown op {op:?}")),
    })
}


/* ---- td-vault-io: the plugin `fs` / DataAdapter command. One op per call,
   all confinement in vaultfs::plugin_op (tested there). Plugin code only runs
   in a trusted vault, so an untrusted vault answers nothing. */
#[tauri::command]
fn plugin_vfs(
    v: State<Vault>,
    op: String,
    path: String,
    to: Option<String>,
    data: Option<String>,
    recursive: Option<bool>,
    otel: Option<perf::Ctx>,
) -> Result<serde_json::Value, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    if !plugins::is_trusted(&cfg_value(), &root) {
        return Err("EPERM: restricted mode, plugin file access is off".into());
    }
    span_timed!(otel => "plugin_vfs", vaultfs::plugin_op(&root, &op, &path, to.as_deref(), data.as_deref(), recursive.unwrap_or(false)))
}

/* ---- cp-unrestricted: child_process for plugins (desk_proc.rs). Stock lets a
   plugin spawn with the user's rights once community plugins are on; the gate
   here is the same flip, checked on every spawn: an untrusted vault starts
   nothing. read/write/end/kill act only on ids a spawn handed out.
   spawn-consent (b): on top of the flip, EVERY spawn is asked natively
   (consent::SPAWN_TITLE) with the Spec desk_proc::start will run — program,
   args after map_arg, cwd after map_cwd, env keys. Deny = EPERM, nothing
   forked. #74: the one exception is a spawn the user answered "Always allow this
   program" for earlier — same vault, same plugin with the same main.js + manifest.json
   on disk, same program with the same bytes (spawn_want, spawn_allow.rs); the grant
   is written only by the Remember.grant closure built here, after that button.
   scripts/consent-nobypass.sh fails the build if any path reaches
   desk_proc::start without that question. */
/// #74: what a plugin's spawn is, measured HERE (never taken from the page beyond the plugin
/// id): the canonical vault, the plugin id (a valid id, enabled in this vault) with the sha256
/// of its main.js + manifest.json on disk, the absolute program and the sha256 of the pinned
/// file the exec will run. None = no "Always" offered (the reason is logged).
fn spawn_want(root: &Path, plugin: Option<&str>, sp: &desk_proc::Spec) -> Option<spawn_allow::Want> {
    let id = plugin?;
    let why = |e: String| eprintln!("[desk] spawn {}: no Always offered for plugin {id:?}: {e}", sp.file);
    if !plugins::valid_id(id) || !plugins::enabled_ids(root).iter().any(|e| e == id) {
        why("not an enabled plugin of this vault".into());
        return None;
    }
    let (plugin_sha256, plugin_version) = spawn_allow::plugin_fingerprint(root, id).map_err(why).ok()?;
    let prog = sp.prog.as_ref()?;
    let program_sha256 = spawn_allow::program_sha256(prog.stat_key(), || prog.open_read()).map_err(why).ok()?;
    Some(spawn_allow::Want { vault: plugins::trust_key(root).path, plugin: id.to_string(), plugin_sha256, plugin_version, program: sp.file.clone(), program_sha256 })
}

/* #74 Settings > Allowed programs. The webview may LIST and REVOKE grants, never add one:
   these two commands are the only spawnAllow surface it can reach (a grant is written only by
   the Always answer of a native spawn dialog, desk_proc_spawn -> consent::ask). The list is
   every grant in ~/.opensidian.json with its status re-measured from disk ("ok" | "outdated"
   | "unknown": spawn_allow::status) and the ALWAYS_NOTE the pane shows above it.
   async: status() reads plugin files and may hash a program; not on the main thread. */
#[tauri::command]
async fn spawn_allow_list() -> Result<serde_json::Value, String> {
    let rows: Vec<serde_json::Value> = spawn_allow::grants(&cfg_value())
        .iter()
        .map(|g| {
            let mut x = serde_json::to_value(g).unwrap_or(serde_json::Value::Null);
            x["status"] = serde_json::Value::from(spawn_allow::status(g));
            x
        })
        .collect();
    Ok(serde_json::json!({ "note": consent::ALWAYS_NOTE, "grants": rows }))
}

/// #74: drop the grant for (vault, plugin, program); the next spawn asks again. Revoking a
/// grant that is not there is not an error. Answers the list as it is after the revoke.
#[tauri::command]
async fn spawn_allow_revoke(vault: String, plugin: String, program: String) -> Result<serde_json::Value, String> {
    cfg_update(&[cfgstore::Op::SpawnAllowRevoke { vault, plugin, program }]);
    spawn_allow_list().await
}

/* #144 Settings › Security (security.rs, docs/security-section.md §0/§2). security_get answers
   the stored + effective values, what forces a row and which restart-bound fields wait for a
   restart. security_set changes ONE known boolean field: a change that LOWERS a protection
   (security::weakens) is asked in a native dialog first (consent Kind::Security) — plugin code
   shares this page and this command, and page script cannot answer that window. A change that
   raises a protection is written at once. Only Op::SecuritySet writes the key. */
#[tauri::command]
fn security_get() -> serde_json::Value {
    let mut r = security::report(&cfg_value());
    // #293: the sandbox state of THIS process (off / enforced / not-enforced), shown read-only
    r["sandbox"] = sandbox::state_json();
    r
}

/* #144 toggle 12 "Restart now" (also JIT / canvas "Applies after restart"): a switch onto THIS
   window's own vault. The UI has flushed every buffer (leaveVault) before calling. The child
   gets this window's rect and a restart token naming this pid (spawn::restart_token): the
   spawner's lock probe lets it through and the child waits for our lock (bind_vault_boot_after)
   — so this process exits as soon as the child exists, not after it is ready. Refused while
   nothing waits for a restart: page code cannot bounce the app at will. */
#[tauri::command]
async fn security_restart(app: tauri::AppHandle, win: tauri::Window, v: State<'_, Vault>) -> Result<u32, String> {
    let pending = security::report(&cfg_value())["restartPending"].as_array().map_or(0, Vec::len);
    if pending == 0 {
        return Err("no Security setting is waiting for a restart".into());
    }
    let p = cur_vault(&v).ok_or("no vault is open in this window")?;
    let r = switch_rect(&win)?;
    let mut sw = switch_of(&win)?;
    sw.token = spawn::restart_token();
    sw.check()?;
    let (p2, sw2) = (p.clone(), sw.clone());
    let pid = tauri::async_runtime::spawn_blocking(move || match spawner::client() {
        Some(c) => c.open(&p2, Some(&sw2)),
        None => spawn_checked(&p2, Some(&sw2)),
    })
    .await
    .map_err(|e| e.to_string())??;
    eprintln!("[sec] restart: pid={} hands {} to pid={pid} token={}", std::process::id(), p.display(), sw.token);
    // app.exit fires no CloseRequested: save this vault's rect here (as await_switch does)
    winsize_save(&win, r, "restart");
    app.exit(0);
    Ok(pid)
}

/* agent access (MCP), Settings › Agent access: the stored state for this window's vault.
   gate: trust — read only; the vault id is derived in Rust from the window's own vault
   (filehist::vault_id of cur_vault), never taken from page args. */
#[tauri::command]
fn agent_get(v: tauri::State<'_, Vault>) -> Result<serde_json::Value, String> {
    let p = cur_vault(&v).ok_or("no vault is open in this window")?;
    let mut r = agent_report(&mcp::cfg::Key::of(&p), &p);
    // for the connect snippets: this vault (--vault) and how this copy was installed
    r["path"] = serde_json::json!(p.to_string_lossy());
    r["install"] = serde_json::json!(if cfg!(target_os = "macos") {
        "macos"
    } else if std::env::var_os("FLATPAK_ID").is_some() {
        "flatpak"
    } else {
        "linux"
    });
    Ok(r)
}

/// the stored state as this folder sees it (an entry made for another folder at the same
/// path reads as the defaults) + what the runtime serves now (running, sockets, clients)
/// "fileRecovery": whether File recovery is on for this vault (agent edits need it; the
/// page says so next to the Edit mode)
fn agent_report(key: &mcp::cfg::Key, root: &Path) -> serde_json::Value {
    let mut r = mcp::cfg::report(&mcp::cfg::Access::from_cfg(&cfg_value()).view(key), &key.id);
    r["fileRecovery"] = serde_json::json!(recovery_switched_on(root));
    #[cfg(unix)]
    if let Some(rt) = mcp::server::RUNTIME.get() {
        r["running"] = serde_json::json!(rt.is_on());
        r["sockets"] = serde_json::json!(rt.sockets());
        r["clients"] = serde_json::json!(rt.clients());
        r["tcpAddrs"] = serde_json::json!(rt.tcp_addrs().iter().map(|a| a.to_string()).collect::<Vec<_>>());
    }
    if r.get("running").is_none() {
        r["running"] = serde_json::json!(false);
        r["clients"] = serde_json::json!([]);
    }
    if r.get("tcpAddrs").is_none() {
        r["tcpAddrs"] = serde_json::json!([]);
    }
    r
}

/* agent access: Settings › Agent access › Show token. The token is shown in a NATIVE window
   (consent::show_token: the token once, a native Copy button writing the system clipboard);
   the command returns nothing, so the token never reaches the page. Bounded by the page gate
   like agent_set (one window at a time, the per-minute cap).
   gate: the vault is the window's own (Rust), never a page arg; an entry made for another
   folder at the same path has no token. Never logged. */
#[tauri::command]
async fn agent_token_show(win: tauri::Window, v: tauri::State<'_, Vault>) -> Result<(), String> {
    let p = cur_vault(&v).ok_or("no vault is open in this window")?;
    let key = mcp::cfg::Key::of(&p);
    let token = mcp::cfg::native_token(&mcp::cfg::Access::from_cfg(&cfg_value()).view(&key), &key.id)
        .ok_or("agent access: this vault has no token yet (switch the TCP port on first)")?;
    let mut ticket = mcp::cfg::PageTicket::take()?;
    let path = p.to_string_lossy().into_owned();
    tauri::async_runtime::spawn_blocking(move || {
        let r = consent::show_token(&win, &path, token);
        // closing the token window is not a Cancel: no cooldown
        ticket.allowed();
        drop(ticket);
        r
    })
    .await
    .map_err(|e| e.to_string())?
}

/* agent access: bring this process's agent socket server (mcp/server.rs) in line with the
   stored settings — called once the vault is bound (boot, picker, create) and after every
   agent_set. Not a command. The runtime is made the first time access is on (then the claim
   spool is read); off stops it at once (sessions closed, sockets removed). The connect
   question goes to this window through consent::ask_sync; nothing else answers it. */
#[cfg(unix)]
fn agent_sync(app: &tauri::AppHandle) {
    use tauri::{Emitter, Manager};
    let Some(root) = cur_vault(&app.state::<Vault>()) else { return };
    let key = mcp::cfg::Key::of(&root);
    let mut access = mcp::cfg::Access::from_cfg(&cfg_value());
    // an entry written before per-vault access is tied to this folder on its first boot
    // here, so a different folder later put at the same path inherits nothing
    if let Some(b) = mcp::cfg::bind_legacy(&access, &key) {
        match cfg_try_update(&[cfgstore::Op::Agent(b)]) {
            Ok(()) => access = mcp::cfg::Access::from_cfg(&cfg_value()),
            Err(e) => eprintln!("[agent] binding the entry to this folder: {e}"),
        }
    }
    // only this vault's own switch (and the master switch) serves it
    if mcp::server::RUNTIME.get().is_none() && !access.served(&key) {
        return;
    }
    let mut made = false;
    let rt = mcp::server::RUNTIME.get_or_init(|| {
        made = true;
        let (ha, he, hu, hd, hp) = (app.clone(), app.clone(), app.clone(), app.clone(), app.clone());
        let env = mcp::sock::Env::current();
        let vault_id = key.id.clone();
        let (persist_id, persist_folder) = (key.id.clone(), key.folder.clone());
        let conf = mcp::server::Conf {
            // next to File recovery's <app data>/history/<vault id>/, outside the vault
            state_dir: Some(mcp::server::state_dir(&Path::new(&user_home()).join(migrate::NEW_DATA), &vault_id)),
            vault_id,
            folder: key.folder.clone(),
            root: root.canonicalize().unwrap_or_else(|_| root.clone()),
            sock_dir: mcp::sock::dir_for(&env),
            uid: env.uid,
            ask: Arc::new(move |k, q| match ha.webview_windows().values().next() {
                Some(w) => consent::ask_sync(&w.as_ref().window(), k, q),
                None => false, // no window to ask in: no
            }),
            // a refused call (mcp::denied): the same window, never queued behind another question
            ask_denied: Arc::new(move |q| match hd.webview_windows().values().next() {
                Some(w) => consent::ask_denied_sync(&w.as_ref().window(), q),
                None => mcp::denied::Reply::NotShown,
            }),
            // what the user's answer stores (Allow always / Always deny): validated changes,
            // written to this folder's entry through the one config writer, then in force
            persist: Arc::new(move |changes: Vec<mcp::cfg::Change>| {
                let mut ops = Vec::new();
                if let Some(folder) = persist_folder.clone() {
                    ops.push(cfgstore::Op::Agent(mcp::cfg::Change::Bind { vault: persist_id.clone(), folder }));
                }
                ops.extend(changes.iter().cloned().map(cfgstore::Op::Agent));
                cfg_try_update(&ops)?;
                eprintln!("[agent] set from a denied-call answer {changes:?}");
                agent_sync(&hp);
                Ok(())
            }),
            events: Arc::new(move |name: &str, payload: &serde_json::Value| {
                // the title suffix follows the session table: on while >= 1 agent is connected
                if name == mcp::server::EV_SESSIONS {
                    let on = payload["clients"].as_array().is_some_and(|c| !c.is_empty());
                    if audiorec::agent_set_on(on) {
                        agent_indicator(&he);
                    }
                }
                let _ = he.emit(name, payload.clone());
            }),
        };
        let shared = Arc::new(mcp::host::Shared::default());
        // ui_show / command_run: a typed agent:intent event, never text the page evaluates
        *shared.ui.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(move |ev: &serde_json::Value| {
            !hu.webview_windows().is_empty() && hu.emit("agent:intent", ev.clone()).is_ok()
        }));
        let v = app.state::<Vault>();
        mcp::server::Runtime::new(conf, Arc::clone(&v.index), shared)
    });
    if made {
        let n = rt.ingest_spool(&mcp::bridge::spool_dir(Path::new(&user_home())));
        if n > 0 {
            eprintln!("[agent] {n} spooled claim(s) submitted");
        }
    }
    if let Err(e) = rt.apply(&access) {
        eprintln!("[agent] {e}");
    }
}
#[cfg(not(unix))]
fn agent_sync(_app: &tauri::AppHandle) {}

/* agent access: the window title suffix (audiorec::AGENT_MARK, "… — ● Agent connected") while an
   agent is connected, set from Rust like the recording mark (rec_indicator): Linux = a GTK
   notify::title hook per app window re-applies it on every title change, so the page's own
   setTitle cannot drop it; removed with the mark when the last session ends. macOS / other = a
   thread re-applies it every REC_MARK_TICK while connected. Not a command. */
#[cfg(target_os = "linux")]
thread_local! {
    static AGENT_TITLE_HOOK: std::cell::RefCell<std::collections::HashMap<String, gtk::glib::SignalHandlerId>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

#[cfg(target_os = "linux")]
fn agent_indicator(app: &tauri::AppHandle) {
    use tauri::Manager;
    for w in app.webview_windows().into_values() {
        let w2 = w.clone();
        let r = w.run_on_main_thread(move || {
            use gtk::glib::prelude::ObjectExt;
            use gtk::prelude::GtkWindowExt;
            let Ok(gw) = w2.gtk_window() else { return };
            let lab = w2.label().to_string();
            let l2 = lab.clone();
            // title_with = all three marks in one order (recording, camera, agent suffix)
            let fix = move |gw: &gtk::ApplicationWindow| {
                let cur = gw.title().map(|t| t.to_string()).unwrap_or_default();
                if let Some(t) = audiorec::title_with(&cur, audiorec::indicator_on(&l2), audiorec::cam_on(&l2)) {
                    gw.set_title(&t);
                }
            };
            let on = audiorec::agent_on();
            AGENT_TITLE_HOOK.with(|h| {
                let mut h = h.borrow_mut();
                if let Some(id) = h.remove(&lab) {
                    gw.disconnect(id);
                }
                fix(&gw);
                if on {
                    let id = gw.connect_notify_local(Some("title"), move |gw, _| fix(gw));
                    h.insert(lab, id);
                }
            });
        });
        if let Err(e) = r {
            eprintln!("[agent] title suffix not applied: {e}");
        }
    }
    eprintln!("[agent] title suffix {}", if audiorec::agent_on() { "on" } else { "off" });
}

#[cfg(all(unix, not(target_os = "linux")))]
fn agent_indicator(app: &tauri::AppHandle) {
    use tauri::Manager;
    let fix = |app: &tauri::AppHandle| {
        for w in app.webview_windows().into_values() {
            if let Ok(cur) = w.title() {
                if let Some(t) = audiorec::title_with(&cur, audiorec::indicator_on(w.label()), audiorec::cam_on(w.label())) {
                    let _ = w.set_title(&t); // reason: a window being destroyed takes its title with it
                }
            }
        }
    };
    fix(app);
    if audiorec::agent_on() {
        let a = app.clone();
        std::thread::spawn(move || {
            while audiorec::agent_on() {
                fix(&a);
                std::thread::sleep(audiorec::REC_MARK_TICK);
            }
            fix(&a); // the last session ended: take the suffix down
        });
    }
    eprintln!("[agent] title suffix {}", if audiorec::agent_on() { "on" } else { "off" });
}

/* agent access: end one connected agent session (Settings › Agent access › Connected clients).
   gate: trust — it only takes access away; the id names a session in Rust's own table of this
   process's vault (nothing from the page reaches a path or a socket). */
#[tauri::command]
fn agent_revoke(id: u64) -> bool {
    #[cfg(unix)]
    if let Some(rt) = mcp::server::RUNTIME.get() {
        return rt.revoke(id);
    }
    let _ = id;
    false
}

/* agent access: the activity feed (every agent call of this process's vault, oldest first).
   gate: trust — read only, Rust's own in-memory log; no page args. */
#[tauri::command]
fn agent_activity() -> Vec<serde_json::Value> {
    #[cfg(unix)]
    if let Some(rt) = mcp::server::RUNTIME.get() {
        return rt.activity();
    }
    Vec::new()
}

/* agent access (MCP): one settings change, or one Save of several ({"batch": [...]}).
   gate: consent — EVERY change asked for by a page (the Settings page, a plugin, the devtools:
   switching on AND off, mode up AND down, tools, commands, folders, the TCP port, its address,
   names and token, the Read all / Write all switches) is written only after the native Agent
   dialog's Allow, which shows the vault and each change as before -> after (mcp::cfg::
   page_question). One request = one dialog. The page gate (mcp::cfg::PAGE_GATE: one open, a
   cooldown after Cancel, a per-minute cap) bounds the requests instead of the shared consent
   queue. Cancel is the default and writes nothing; nothing answers it for the user. The vault
   is the window's own (Rust), never a page arg; the state goes to cfgstore, never .obsidian/. */
#[tauri::command]
async fn agent_set(win: tauri::Window, v: tauri::State<'_, Vault>, change: serde_json::Value) -> Result<serde_json::Value, String> {
    let p = cur_vault(&v).ok_or("no vault is open in this window")?;
    let key = mcp::cfg::Key::of(&p);
    let id = key.id.clone();
    let changes = mcp::cfg::changes_from_page(&change, &id)?;
    for c in &changes {
        mcp::cfg::require_identity(&key, c)?;
    }
    // decided against this folder's view: an entry of another folder at this path counts
    // as absent (off)
    let stored = mcp::cfg::Access::from_cfg(&cfg_value()).view(&key);
    let token_missing = stored.vault(&id).tcp.token.is_empty();
    let path = p.to_string_lossy().into_owned();
    let Some((changes, q)) = mcp::cfg::page_question(&stored, changes, &path, &id)? else {
        // nothing would change: nothing asked, nothing written
        return Ok(agent_report(&key, &p));
    };
    // a second request while one is open, one during the cooldown or over the cap: refused
    let mut ticket = mcp::cfg::PageTicket::take()?;
    let app = tauri::Manager::app_handle(&win).clone();
    let (yes, ticket) = tauri::async_runtime::spawn_blocking(move || {
        let yes = consent::ask_page_sync(&win, &ticket, q);
        if yes {
            ticket.allowed();
        }
        (yes, ticket)
    })
    .await
    .map_err(|e| e.to_string())?;
    drop(ticket);
    if yes {
        let mut ops = Vec::new();
        // every per-vault change is written to an entry bound to THIS folder (a Bind
        // replaces an entry of another folder with a fresh, off one)
        if let Some(folder) = key.folder.clone() {
            if changes.iter().any(|c| c.vault().is_some()) {
                ops.push(cfgstore::Op::Agent(mcp::cfg::Change::Bind { vault: id.clone(), folder }));
            }
        }
        let tcp_on = changes.iter().any(|c| matches!(c, mcp::cfg::Change::TcpOn { on: true, .. }));
        let token_given = changes.iter().any(|c| matches!(c, mcp::cfg::Change::TcpToken { .. }));
        ops.extend(changes.iter().cloned().map(cfgstore::Op::Agent));
        // the first time TCP goes on, the vault gets its token (OS RNG, config only)
        if tcp_on && token_missing && !token_given {
            let token = mcp::cfg::new_token();
            if token.is_empty() {
                return Err("agent access: no OS randomness for a token; TCP stays off".into());
            }
            ops.push(cfgstore::Op::Agent(mcp::cfg::Change::TcpToken { vault: id.clone(), token }));
        }
        cfg_try_update(&ops)?;
        eprintln!("[agent] set {changes:?}"); // a token prints redacted (cfg::Secret)
    } else {
        eprintln!("[agent] set: cancelled in the confirm, nothing written");
    }
    // in force now: on binds, off closes every session and removes the socket, a policy
    // change reaches every live session (mcp/server.rs)
    agent_sync(&app);
    Ok(agent_report(&key, &p))
}

#[tauri::command]
async fn security_set(win: tauri::Window, field: String, on: bool) -> Result<serde_json::Value, String> {
    let (field, on) = security::validate(&field, on)?;
    let stored = security::Sec::from_cfg(&cfg_value());
    if security::weakens(stored, field, on) {
        let slot = consent::admit()?;
        if !consent::ask(slot, win.clone(), consent::Kind::Security, consent::security_question(field, on)).await? {
            eprintln!("[sec] set {field}={on}: cancelled in the confirm, nothing written");
            return Ok(security::report(&cfg_value()));
        }
    }
    cfg_update(&[cfgstore::Op::SecuritySet(field.into(), on)]);
    eprintln!("[sec] set {field}={on}");
    // toggle 11 (and the plugin-visible snapshot): the page re-reads security_get whoever called
    // this; ui/security.js unloads an engine that just went off while it is in the page
    {
        use tauri::Emitter;
        let _ = win.emit("security-changed", field);
    }
    // toggle 5 live: WebGL itself, HTML canvas (forces it off) — the webview follows at once
    let applied = security::PAGE_WEBGL.load(std::sync::atomic::Ordering::SeqCst);
    if let Some(gl) = security::webgl_change(&security::effective(&cfg_value()), applied) {
        use tauri::{Emitter, Manager};
        match win.app_handle().get_webview_window(win.label()) {
            Some(w) => sec_webgl(&w, gl),
            None => eprintln!("[sec] webgl={gl}: no webview window {}", win.label()),
        }
        // whoever moved it (the pane, or a script calling the command): the page's graphs follow
        let _ = win.emit("security-webgl", gl);
    }
    // toggle 6 live: add / remove OUR canvas user script (next page load; security.js reloads)
    let fixed = security::CANVAS_FIXED.load(std::sync::atomic::Ordering::SeqCst);
    let live = security::CANVAS_LIVE.load(std::sync::atomic::Ordering::SeqCst);
    if let Some(add) = security::canvas_change(&security::effective(&cfg_value()), fixed, live) {
        use tauri::Manager;
        match win.app_handle().get_webview_window(win.label()) {
            Some(w) => sec_canvas(&w, add),
            None => eprintln!("[sec] canvas off={add}: no webview window {}", win.label()),
        }
    }
    // toggle 9 live: the native gate + the WebKit setting follow the effective value at once
    let clip = security::effective(&cfg_value()).sec.app_clipboard;
    if clip != security::PAGE_APPCLIP.load(std::sync::atomic::Ordering::SeqCst) {
        use tauri::Manager;
        match win.app_handle().get_webview_window(win.label()) {
            Some(w) => sec_clip(&w, clip),
            None => eprintln!("[sec] appClipboard={clip}: no webview window {}", win.label()),
        }
    }
    Ok(security::report(&cfg_value()))
}

/// #295 Settings › Security › Microphone = "ask" | "always" | "off": validated; a change that lowers
/// a protection (off -> ask, off / ask -> always) asks the native Security confirm first and is
/// written only after Lower protection (security::mic_decide); a revoke (always -> ask / off,
/// ask -> off) is written at once with no dialog; only Op::SecurityMic writes it
#[tauri::command]
async fn security_mic_set(win: tauri::Window, value: String) -> Result<serde_json::Value, String> {
    let m = security::mic_validate(&value)?;
    let stored = security::mic_stored(&cfg_value());
    let mut confirmed = false;
    if security::mic_weakens(stored, m) {
        let slot = consent::admit()?;
        confirmed = consent::ask(slot, win.clone(), consent::Kind::Security, consent::security_mic_question(m)).await?;
    }
    let Some(m) = security::mic_decide(stored, m, confirmed) else {
        eprintln!("[sec] set microphone={}: cancelled in the confirm, nothing written", m.as_str());
        return Ok(security::report(&cfg_value()));
    };
    cfg_update(&[cfgstore::Op::SecurityMic(m.as_str().into())]);
    eprintln!("[sec] set microphone={}", m.as_str());
    {
        use tauri::Emitter;
        let _ = win.emit("security-changed", security::MIC_FIELD);
    }
    Ok(security::report(&cfg_value()))
}

/// devaccess: one Settings › Security › Device access row (security::DEV_ROWS) = "ask" | "always" |
/// "off": validated (known row, known value); a weakening change (off -> ask, off / ask -> always)
/// asks the native Security confirm first and is written only after Lower protection
/// (security::dev_decide); a revoke is written at once with no dialog; only Op::SecurityDev writes it.
/// Keyed by the row alone: nothing the page reports (plugin id, vault, origin) enters the decision.
#[tauri::command]
async fn security_dev_set(win: tauri::Window, field: String, value: String) -> Result<serde_json::Value, String> {
    let (f, m) = security::dev_validate(&field, &value)?;
    let stored = security::dev_stored(&cfg_value(), f);
    let mut confirmed = false;
    if security::mic_weakens(stored, m) {
        let slot = consent::admit()?;
        confirmed = consent::ask(slot, win.clone(), consent::Kind::Security, consent::security_dev_question(f, m)).await?;
    }
    let Some(m) = security::dev_decide(stored, m, confirmed) else {
        eprintln!("[sec] set {f}={}: cancelled in the confirm, nothing written", m.as_str());
        return Ok(security::report(&cfg_value()));
    };
    cfg_update(&[cfgstore::Op::SecurityDev(f.into(), m.as_str().into())]);
    eprintln!("[sec] set {f}={}", m.as_str());
    {
        use tauri::Emitter;
        let _ = win.emit("security-changed", f);
    }
    Ok(security::report(&cfg_value()))
}

#[tauri::command]
async fn desk_proc_spawn(
    win: tauri::Window,
    v: State<'_, Vault>,
    file: String,
    args: Option<Vec<String>>,
    cwd: Option<String>,
    env: Option<std::collections::BTreeMap<String, String>>,
    plugin: Option<String>,
    verbatim: Option<bool>,
) -> Result<serde_json::Value, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    if !plugins::is_trusted(&cfg_value(), &root) {
        return Err("EPERM: restricted mode, plugins cannot start programs".into());
    }
    spawn_allowed("spawn", plugin.as_deref())?;
    // Windows only (Spec::verbatim): Node ignores windowsVerbatimArguments elsewhere, so do we
    let verbatim = cfg!(windows) && verbatim.unwrap_or(false); // #144 toggle 10: before admit = no dialog
    // BB2 (PR #42 round 11): the place in the question queue FIRST — beyond MAX_IN_FLIGHT this is
    // EBUSY before any lookup or pin (resolve), no fs work, no fd opened; ask demands the slot
    let slot = consent::admit()?;
    let args: Vec<String> = args.unwrap_or_default().iter().map(|a| desk_proc::map_arg(&root, a)).collect();
    let sp = desk_proc::Spec { file, args, cwd: desk_proc::map_cwd(&root, cwd.as_deref()), root: root.clone(), env: env.unwrap_or_default().into_iter().collect(), argv0: None, verbatim, path: None, prog: None, dir: None };
    consent::check_env(&sp)?; // F6 + Q4: an env, or program + args + cwd, over the cap is refused, nothing asked
    let sp = consent::resolve(sp)?; // F1: file = the absolute path the dialog names and exec runs
    // #74: "Always allow this program" is offered only when the spawn names an enabled plugin of
    // this vault whose main.js + manifest.json fingerprint from disk, and the pinned program
    // hashes. Anything less = the question is asked as before, Deny / Allow once only.
    let q = match spawn_want(&root, plugin.as_deref(), &sp) {
        Some(want) => {
            let (w1, w2) = (want.clone(), want.clone());
            let remember = consent::Remember {
                granted: Box::new(move || spawn_allow::granted(&cfg_value(), &w1)),
                grant: Box::new(move || {
                    let added = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                    eprintln!("[desk] spawn {}: always allowed for plugin {} (vault {})", w2.program, w2.plugin, w2.vault);
                    cfg_update(&[cfgstore::Op::SpawnAllowAdd(w2.grant(added))]);
                }),
            };
            consent::spawn_question_always(&sp, &want.plugin, &want.plugin_version, remember)
        }
        None => consent::spawn_question(&sp),
    };
    if !consent::ask(slot, win, consent::Kind::Spawn, q).await? {
        eprintln!("[desk] spawn {} {:?} cwd={}: denied by the user", sp.file, sp.args, sp.cwd.display());
        return Err(format!("EPERM: spawn {} denied by the user", sp.file));
    }
    // Q1 (PR #42 round 4): every filesystem lookup of a PATH entry (the child PATH is
    // canonicalized entry by entry) happens HERE, before the lock: a stalled mount in a
    // plugin's PATH cannot hold up a trust-OFF waiting on the lifecycle lock
    let sp = desk_proc::prepare(sp, std::env::var_os("PATH"));
    // CC1 (PR #42 round 12): so is the vault's trust key (canonicalize of the root). DD1 (round 13):
    // the trust epoch is read BEFORE that key; a trust write since (a trust-OFF for a root retargeted
    // in between, its kill_all already run) makes this EAGAIN under the lock, nothing started
    let seen = desk_proc::trust_epoch_now();
    let key = plugins::trust_key(&root);
    // F5: (recheck, start, register) under the lock plugins_set holds across a trust-OFF
    // (flag write, kill_all): the flip may have gone OFF while the question was open
    let life = desk_proc::lifecycle();
    seen.unmoved(&life)?;
    if !plugins::is_trusted_key(&cfg_value(), &key) {
        return Err("EPERM: restricted mode, plugins cannot start programs".into());
    }
    eprintln!("[desk] spawn {} {:?} cwd={}", sp.file, sp.args, sp.cwd.display());
    let run = span_timed!("desk_proc_spawn", desk_proc::start(sp, &life))?;
    let pid = run.pid();
    let id = desk_proc::register(run, &life);
    drop(life);
    Ok(serde_json::json!({ "id": id, "pid": pid }))
}

#[tauri::command]
async fn desk_proc_read(id: u64, wait_ms: Option<u64>) -> Result<desk_proc::Chunk, String> {
    let run = desk_proc::get(id)?;
    let wait = std::time::Duration::from_millis(wait_ms.unwrap_or(250).min(2000));
    let c = tauri::async_runtime::spawn_blocking(move || run.read(wait)).await.map_err(|e| e.to_string())?;
    if c.done {
        desk_proc::forget(id);
    }
    Ok(c)
}

#[tauri::command]
fn desk_proc_write(id: u64, data: String) -> Result<(), String> {
    span_timed!("desk_proc_write", desk_proc::get(id)?.write(&desk_proc::latin1_to_bytes(&data)))
}

#[tauri::command]
fn desk_proc_end(id: u64) -> Result<(), String> {
    span_timed!("desk_proc_end", desk_proc::get(id)?.end());
    Ok(())
}

#[tauri::command]
fn desk_proc_kill(id: u64, signal: Option<String>) -> Result<bool, String> {
    let sig = desk_proc::sig_num(signal.as_deref().unwrap_or("SIGTERM")).ok_or("ERR_UNKNOWN_SIGNAL")?;
    Ok(span_timed!("desk_proc_kill", desk_proc::get(id)?.kill(sig)))
}

/* ---- cp-unrestricted: TCP listeners for plugins (desk_net.rs) — node net /
   http servers (slides preview, local-rest-api). Same gate as child_process:
   the vault's trust flip, checked on every listen; socket ops act only on ids
   a listener of this app handed out. N5 (PR #41): the check, the bind and the
   register run under the lifecycle lock plugins_set holds across a trust-OFF
   (flag write, close_all), so a listen that passed its check cannot register
   after close_all and stay bound (desk_net::listen_trusted). */
#[tauri::command]
fn desk_net_listen(v: State<Vault>, host: Option<String>, port: u16, plugin: Option<String>) -> Result<serde_json::Value, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    plugin_net_allowed("net.createServer", plugin.as_deref())?; // #144 toggles 3+2: a listener is a network surface too
    // CC1 (PR #42 round 12, CodeAnt): listen_trusted calls `trusted` a second time UNDER the
    // lifecycle lock (desk_net::listen_trusted_via). The trust key canonicalizes the vault root (a
    // path lookup: a stalled FUSE/NFS vault stands still in it), so it is computed HERE, before
    // listen_trusted; the closure only reads the config and compares keys — the lock walks no path.
    // DD1 (round 13): the trust epoch read BEFORE the key; listen_trusted refuses under the lock
    // (EAGAIN, nothing bound) when a trust write landed since — e.g. a trust-OFF for a retargeted root
    let seen = desk_proc::trust_epoch_now();
    let key = plugins::trust_key(&root);
    let trusted = || plugins::is_trusted_key(&cfg_value(), &key);
    let (id, s) = span_timed!("desk_net_listen", desk_net::listen_trusted(seen, trusted, host.as_deref().unwrap_or(""), port))?;
    eprintln!("[desk] listen {}:{} id={id}", s.address, s.port);
    Ok(serde_json::json!({ "id": id, "port": s.port, "address": s.address }))
}

#[tauri::command]
async fn desk_net_accept(id: u64, wait_ms: Option<u64>) -> Result<desk_net::Batch, String> {
    let s = desk_net::srv(id)?;
    let wait = std::time::Duration::from_millis(wait_ms.unwrap_or(250).min(2000));
    let b = tauri::async_runtime::spawn_blocking(move || s.accept(wait)).await.map_err(|e| e.to_string())?;
    if b.closed {
        desk_net::close_srv(id);
    }
    Ok(b)
}

#[tauri::command]
fn desk_net_close(id: u64) -> Result<(), String> {
    span_timed!("desk_net_close", desk_net::close_srv(id));
    Ok(())
}

#[tauri::command]
async fn desk_sock_read(id: u64, wait_ms: Option<u64>) -> Result<desk_net::Data, String> {
    let c = desk_net::conn(id)?;
    let wait = std::time::Duration::from_millis(wait_ms.unwrap_or(250).min(2000));
    tauri::async_runtime::spawn_blocking(move || c.read(wait)).await.map_err(|e| e.to_string())
}

#[tauri::command]
fn desk_sock_write(id: u64, data: String) -> Result<(), String> {
    span_timed!("desk_sock_write", desk_net::conn(id)?.write(&desk_proc::latin1_to_bytes(&data)))
}

#[tauri::command]
fn desk_sock_end(id: u64) -> Result<(), String> {
    span_timed!("desk_sock_end", desk_net::conn(id)?.end());
    Ok(())
}

#[tauri::command]
fn desk_sock_destroy(id: u64) -> Result<(), String> {
    span_timed!("desk_sock_destroy", desk_net::forget_conn(id));
    Ok(())
}

/* ---- cp-unrestricted: obsidian request / requestUrl for plugins (desk_http.rs).
   Same gate as child_process and listeners: the vault's trust flip, checked on
   every request. Stock requestUrl reaches any host without CORS; ours does that
   for http://, https:// is refused until a TLS client is a pinned dependency. */
#[tauri::command]
async fn desk_http_request(v: State<'_, Vault>, req: desk_http::Req, plugin: Option<String>) -> Result<desk_http::Resp, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    if !plugins::is_trusted(&cfg_value(), &root) {
        return Err("EPERM: restricted mode, plugins cannot make requests".into());
    }
    plugin_net_allowed("requestUrl", plugin.as_deref())?; // #144 toggles 3+2
    let what = format!("{} {}", req.method.as_deref().unwrap_or("GET"), req.url.split('?').next().unwrap_or(""));
    let r = tauri::async_runtime::spawn_blocking(move || desk_http::request(&req)).await.map_err(|e| e.to_string())?;
    match &r {
        Ok(x) => eprintln!("[desk] http {what} -> {}", x.status),
        Err(e) => eprintln!("[desk] http {what} -> {e}"),
    }
    r
}

/* ---- cp-unrestricted: electron shell for plugins (openExternal / openPath /
   showItemInFolder), trust-gated like the rest. Stock hands these to the OS
   opener with the user's rights; so does this (xdg-open, no shell). "/vault/x"
   is the vault's real path (getBasePath), as for child_process cwd. op "vault"
   (top5-func: app.openWithDefaultApp) takes a vault path and is confined to the
   vault (desk_proc::vault_open_target). G3 (PR #41): xdg-open runs whatever a local
   target maps to (.desktop Exec=, scripts, executables, custom scheme handlers), so every
   target but an http(s)/mailto URL is asked first through the spawn dialog — program
   xdg-open (resolved like any spawn), the target in full, asked every time — and Deny is
   EPERM with nothing started (desk_proc::shell_target says which). async: the dialog.
   P4 (PR #42): the dialog shows the target's final path (symlinks resolved), its identity
   (dev/ino/mode/size/mtime/ctime) is recorded before asking, and desk_proc::shell_open re-checks
   it right before the exec: a file replaced or swapped for a symlink while the dialog was
   open is refused (EPERM), not opened. RESIDUAL WINDOW: from that recheck to xdg-open's own
   open of the path (fork/exec of xdg-open, then its handler opens by name) a swap is still
   possible — xdg-open has no open-by-fd interface; see desk_proc::ShellOpen.
   R1: a directory target is the same directory while (dev, ino, mode) are — a sibling saved
   meanwhile does not refuse it. R4: xdg-open (asked or not) runs in "/" with PATH cut to its
   absolute entries (desk_proc::Launch). R5: the question is consent::open_question — it names
   the target, says opening it may run it, and does not claim a plugin asks. */
#[tauri::command]
async fn desk_shell(win: tauri::Window, v: State<'_, Vault>, op: String, target: String) -> Result<(), String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    if !plugins::is_trusted(&cfg_value(), &root) {
        return Err("EPERM: restricted mode, plugins cannot use the shell".into());
    }
    spawn_allowed(&format!("shell {}", security::plugin_label(&op)), None)?; // #144 toggle 10: every op execs xdg-open
    if ext_ok(&target, false) {
        net_allowed("openExternal")?; // #144 toggle 3: a plugin's URL open is the browser's network; no confirm path from a plugin
    }
    // 06-W6-1/2/5: Windows decides on the plugin's own string first: no UNC/WebDAV name reaches a
    // filesystem call (shell_prepare canonicalizes), no scheme but http(s)/mailto, no type that runs
    #[cfg(windows)]
    win_shell_gate(&root, &op, &target)?;
    // BB2 (PR #42 round 11): the place in the question queue FIRST, then the target and the
    // opener (resolved + pinned) — beyond MAX_IN_FLIGHT, EBUSY with no lookup and no fd opened
    let desk_proc::ShellPrep { slot, opener, target: t, ask } = desk_proc::shell_prepare(&root, &op, &target)?;
    if ask {
        // Y1/AA1: resolve pinned xdg-open; it is exec'd through THAT open file (its fd), never the
        // pathname again — a file swapped in at the path during the dialog is never run (EPERM)
        // R5: the open question (names the target, says it may run it; neutral about who asks)
        if !consent::ask(slot, win, consent::Kind::Spawn, consent::open_question(&opener, &t.arg)).await? {
            eprintln!("[desk] shell {op} {:?}: denied by the user", t.arg);
            return Err(format!("EPERM: open {} denied by the user", t.arg));
        }
    } else {
        drop(slot); // an http(s)/mailto URL: nothing asked, the place is given back
    }
    // Q1 (PR #42 round 4): the opener's cleaned PATH (canonicalize of every entry) before the lock;
    // BB1: so is the vault's trust key (canonicalize of the root) — the lock walks no path
    let opener_path = desk_proc::opener_path(std::env::var_os("PATH"), &root);
    // DD1 (round 13): the trust epoch BEFORE the key; shell_open refuses under the lock (EAGAIN,
    // nothing opened) when a trust write landed since
    let seen = desk_proc::trust_epoch_now();
    let key = plugins::trust_key(&root);
    eprintln!("[desk] shell {op} {}", t.arg);
    // BB1: shell_open = the target's identity recheck (a path lookup) BEFORE the lifecycle lock,
    // then under it the trust recheck (the flip may have gone OFF while the question was open, F5),
    // the opener's fd-only check and the exec. P4: R4: cwd "/", PATH absolute entries only.
    // AA1: the opener is exec'd by its held fd (l.program()), rechecked in pre_exec (l.apply)
    #[cfg(windows)]
    let r = desk_proc::shell_open(seen, &t, &opener, opener_path, || plugins::is_trusted_key(&cfg_value(), &key), |_l| {
        // ShellExecuteW: the approved target is ONE LPCWSTR, never cmd.exe (the opener the question named
        // is explorer.exe, pinned and rechecked above; the shell, not that file, performs the open)
        win_exec_target_ok(&t.arg)?; // 06-W6-2/5: the exact string ShellExecute gets, once more
        win_shell_execute(std::ffi::OsStr::new(&t.arg), "open")
    });
    #[cfg(unix)]
    let r = desk_proc::shell_open(seen, &t, &opener, opener_path, || plugins::is_trusted_key(&cfg_value(), &key), |l| {
        let mut cmd = std::process::Command::new(l.program());
        l.apply(&mut cmd).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        cmd.spawn().map_err(|e| desk_proc::opener_err(&opener.file, &e))
    })
    .map(|mut c| {
        std::thread::spawn(move || {
            let _ = c.wait();   // reap it, no zombie
        });
    });
    if let Err(e) = &r {
        eprintln!("[desk] shell {op} {}: {e}", t.arg);
    }
    r
}

/* ---- themefs R5 (themes): the listing predicate is the oracle's, verbatim
   (the recon-themes probe §3 — themefs::themes_scan). themes_scan/theme_css
   are INSTRUMENTED (a directory walk that grows with the user's installed
   themes; a user-sized CSS file through the R4X.4 sanitizer); get_css_theme/
   set_css_theme are the get_theme class homed in vault config — one scalar in
   the small appearance.json (byte-wise round-trip), OUT_OF_SCOPE_CMD with
   reasons in perf-coverage.sh. */

#[tauri::command]
fn themes_scan(v: State<Vault>, otel: Option<perf::Ctx>) -> Result<themefs::ThemesScan, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    Ok(span_timed!(otel => "themes_scan", themefs::themes_scan(&root)))
}

#[tauri::command]
fn theme_css(v: State<Vault>, name: String, otel: Option<perf::Ctx>) -> Result<VaultCss, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    let (css, message) =
        span_timed!(otel => "theme_css", themefs::load_theme(&root, &name))?;
    // item 8: the R4 alias bridge rides the same response — generated from
    // the SAME sanitized bytes the frontend is about to inject, so the bridge
    // can never describe a different file than the one painting
    let bridge = Some(themefs::bridge_css(&css));
    // goal overlaytheme: derived defaults ride the same response, same bytes
    let derivdef = Some(themefs::derived_defaults_css(&css));
    Ok(VaultCss { css, message, bridge, derivdef })
}

#[tauri::command]
fn get_css_theme(v: State<Vault>) -> Result<String, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    Ok(themefs::css_theme(&root))
}

#[tauri::command]
fn set_css_theme(v: State<Vault>, name: String) -> Result<(), String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    themefs::set_css_theme(&root, &name)
}

/* ---- goal fontwheel: Obsidian "Quick font size adjustment" (recon.md REQ-14).
   Two scalars in the vault's small appearance.json — the get_theme/set_theme
   class, OUT_OF_SCOPE_CMD in perf-coverage.sh like get_css_theme. */
#[derive(serde::Serialize)]
struct QuickFont {
    size: f64,
    action: bool,
}

#[tauri::command]
fn get_quickfont(v: State<Vault>) -> Result<QuickFont, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    let (size, action) = themefs::quickfont(&root);
    Ok(QuickFont { size, action })
}

#[tauri::command]
fn set_quickfont(v: State<Vault>, size: Option<i64>, action: Option<bool>) -> Result<(), String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    themefs::set_quickfont(&root, size, action)
}

/* ---- goal fontset: Obsidian's Interface / Text / Monospace font rows
   (docs/fontset/recon.md REQ-8..15). get_fonts/set_font: three strings in the
   vault's small appearance.json — the get_quickfont class, OUT_OF_SCOPE_CMD in
   perf-coverage.sh. font_families shells out to fc-list (fixed argv, no
   shell, D2) and grows with the installed fonts, so it is span-timed.
   #439: the same pair carries Appearance > Window corners, kind "corners" =
   appearance.json "opensidianWindowCorners" (themefs::window_corners: "round" |
   "square", absent = round) — one more small string of the same file, so no new
   command (the command surface and its perf-coverage pin stay as they are). */
#[tauri::command]
fn get_fonts(v: State<Vault>) -> Result<std::collections::BTreeMap<String, String>, String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    let mut m: std::collections::BTreeMap<String, String> = themefs::fonts(&root).into_iter().map(|(k, s)| (k.to_string(), s)).collect();
    m.insert("corners".into(), themefs::window_corners(&root).into());
    Ok(m)
}

#[tauri::command]
fn set_font(v: State<Vault>, kind: String, value: String) -> Result<(), String> {
    let root = cur_vault(&v).ok_or("no vault open")?;
    if kind == "corners" {
        return themefs::set_window_corners(&root, &value);
    }
    themefs::set_font(&root, &kind, &value)
}

#[tauri::command]
fn font_families() -> Vec<String> {
    span_timed!("font_families", {
        let out = std::process::Command::new("fc-list")
            .args([":", "family"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        themefs::parse_fc_families(&out)
    })
}

/// themeone item 4 (C3): what the LAST seeding pass decided, for the
/// `[bseed:w<n>k<n>f<n>]` census token. Read-only and side-effect free —
/// seeding happens at boot / on the vault switch, never because something
/// asked about it. A phase reads the decision off the window title; it then
/// still has to prove the bytes on disk itself (the Rust tests do the mtime).
#[tauri::command]
fn theme_seed_report() -> builtins::SeedReport {
    builtins::last_seed()
}

/* ---- themefs item 6: hot reload (DESIGN §8, criterion 4) ----------------
   The R11 vault watcher ticks at 1000 ms — it cannot meet the sub-second
   repaint bar (T4) — so the APPLIED vault CSS gets its own
   poller: at most the painting theme.css + the enabled snippet files
   (themefs::watch_set), one (mtime, len) stat each per RELOAD_TICK_MS,
   ALIVE ONLY while that set is non-empty. On a fingerprint move it emits
   `vault-css-changed` {kind, name}; the frontend re-reads through the same
   sanitizing commands (theme_css / snippet_css) and re-injects that ONE
   element. Nothing on this path writes — criterion 4 asserts
   appearance.json's bytes across an edit — and NEW files are not live
   (Obsidian's asymmetry): the set is re-derived only when vault_css_watch says
   the applied state moved, never by scanning on a tick.

   vault_css_watch is the frontend declaring what is APPLIED — it owns the
   listed/painting decision (an unlisted or empty cssTheme paints the
   default theme, which is what gets watched), so the backend does not re-guess it. The command itself
   touches memory only (OUT_OF_SCOPE_CMD, reason in perf-coverage.sh); the
   derivation and the stats happen on the poller thread. */
struct CssReloadCfg {
    theme: String,
    snippets: Vec<String>,
    gen: u64,
    alive: bool,
}
static CSS_RELOAD: Mutex<CssReloadCfg> = Mutex::new(CssReloadCfg {
    theme: String::new(),
    snippets: Vec::new(),
    gen: 0,
    alive: false,
});

#[tauri::command]
fn vault_css_watch(
    app: tauri::AppHandle,
    v: State<Vault>,
    theme: String,
    snippets: Vec<String>,
) -> Result<(), String> {
    let have_vault = cur_vault(&v).is_some();
    let mut st = CSS_RELOAD.lock().unwrap();
    st.theme = theme;
    st.snippets = snippets;
    st.gen += 1;
    // spawn-on-demand, under the SAME lock the poller dies under: while
    // anything is applied a poller exists, and never two of them
    if have_vault && !(st.theme.is_empty() && st.snippets.is_empty()) && !st.alive {
        st.alive = true;
        spawn_css_reload(app);
    }
    Ok(())
}

fn spawn_css_reload(app: tauri::AppHandle) {
    use tauri::{Emitter, Manager};
    std::thread::spawn(move || {
        let mut gen = 0u64; // != any bumped gen, so the first tick derives
        let mut watched: Vec<(themefs::WatchedFile, themefs::ReloadFp)> = Vec::new();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(themefs::RELOAD_TICK_MS));
            let (g, theme, snippets) = {
                let st = CSS_RELOAD.lock().unwrap();
                (st.gen, st.theme.clone(), st.snippets.clone())
            };
            if g != gen {
                gen = g;
                // a config move is a USER action the frontend already
                // applied — reseed the fingerprints silently, emit nothing
                let root = cur_vault(&app.state::<Vault>());
                watched = match &root {
                    Some(r) => themefs::watch_set(r, &theme, &snippets)
                        .into_iter()
                        .map(|w| {
                            let fp = themefs::reload_fp(&w.path);
                            (w, fp)
                        })
                        .collect(),
                    None => Vec::new(),
                };
            }
            if watched.is_empty() {
                // nothing to watch: die — UNLESS the config moved again
                // while we looked (checked under the spawn lock above)
                let mut st = CSS_RELOAD.lock().unwrap();
                if st.gen == gen {
                    st.alive = false;
                    return;
                }
                continue;
            }
            for (w, fp) in watched.iter_mut() {
                let now = themefs::reload_fp(&w.path);
                if now != *fp {
                    *fp = now;
                    let _ = app.emit("vault-css-changed", &*w);
                }
            }
        }
    });
}

/* R14: custom hotkeys, persisted as "hotkeys" in ~/.opensidian.json in Obsidian's
   shape {"<cmd id>":[{"modifiers":["Mod","Shift"],"key":"G"}]}:
   [] = default removed, absent id = Obsidian default. The frontend registry
   (ui/main.js CMDS) is the single source of truth for ids + defaults. */
#[tauri::command]
fn get_hotkeys() -> serde_json::Value {
    hotkeys_clean(cfg_value()["hotkeys"].clone())
}

#[tauri::command]
fn set_hotkeys(map: serde_json::Value) {
    cfg_set("hotkeys", hotkeys_clean(map));
}

/// keep only well-formed entries (id -> [{modifiers:[str], key:str}]) so a
/// hand-edited config can never wedge the dispatcher; [] survives (= removed)
fn hotkeys_clean(map: serde_json::Value) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    if let Some(o) = map.as_object() {
        for (id, chords) in o {
            let Some(arr) = chords.as_array() else { continue };
            let ok: Vec<serde_json::Value> = arr
                .iter()
                .filter(|c| {
                    c["key"].as_str().map_or(false, |k| !k.is_empty())
                        && c["modifiers"].as_array().map_or(false, |m| m.iter().all(|x| x.is_string()))
                })
                .cloned()
                .collect();
            if ok.len() == arr.len() {
                out.insert(id.clone(), serde_json::Value::Array(ok));
            }
        }
    }
    serde_json::Value::Object(out)
}

#[tauri::command]
fn graph(v: State<Vault>, otel: Option<perf::Ctx>) -> Graph {
    span_timed!(otel => "graph", graph_inner(&v), serde_json::json!({}))
}

fn graph_inner(v: &State<Vault>) -> Graph {
    // R19: served from the index graph cache (built once per edge change)
    v.index.lock().unwrap().graph().graph.clone()
}

/// R19 (feedback #5): local-graph neighbourhood cut in Rust from the cached
/// adjacency — the UI no longer pulls the whole vault graph per recentre.
#[tauri::command]
/// `interlinks` absent = every edge among the kept nodes (the pre-graphctx answer).
fn graph_local(v: State<Vault>, center: String, depth: usize, inc: bool, out: bool, interlinks: Option<bool>, otel: Option<perf::Ctx>) -> Graph {
    span_timed!(otel => "graph_fetch",
        v.index.lock().unwrap().graph().local(&center, depth.min(5), inc, out, interlinks.unwrap_or(true)),
        serde_json::json!({ "depth": depth }))
}

/// graphctx: the graph a view DRAWS — Filters (search, tags, attachments,
/// existing-only, orphans; local depth + link directions + neighbour links)
/// applied in Rust over the cached graph, plus per node the index of the first
/// matching colour group (-1 none). docs/graphctx-requirements.md GC4-GC20.
#[derive(serde::Serialize)]
struct GraphView {
    #[serde(flatten)]
    g: index::Graph,
    col: Vec<i32>,
}

#[tauri::command]
fn graph_view(v: State<Vault>, opts: graphq::ViewOpts, otel: Option<perf::Ctx>) -> GraphView {
    span_timed!(otel => "graph_view", graph_view_in(&v, &opts), serde_json::json!({ "local": opts.center.is_some() }))
}

fn graph_view_in(v: &Vault, o: &graphq::ViewOpts) -> GraphView {
    let root = cur_vault(v);
    let mut ix = v.index.lock().unwrap();
    ix.graph();
    let ix = &*ix;
    let g = &ix.graph.as_ref().expect("graph cache built above").graph;
    // the vault walk for attachments only when one can be on screen: the toggle is
    // on, or some unresolved target names a file with an extension (an embed)
    let atts = match &root {
        Some(r) if o.show_attachments || g.nodes.iter().any(|n| !n.resolved && n.name.contains('.')) => index::attachments_of(r),
        _ => Vec::new(),
    };
    let names = ix.names();
    let doc = |i: usize| (ix.content(&names[i]).unwrap_or(""), ix.tags(&names[i]));
    let (g, col) = graphq::view(g, &doc, &atts, o, o.center.as_deref());
    GraphView { g, col }
}

#[derive(serde::Serialize, Debug, PartialEq)]
struct SearchHit {
    note: String,
    line: u32, // 0-based source line; 0 with snippet==note means a NAME match
    snippet: String,
    /// R25.13m: a hit is an ABSOLUTE OFFSET into the file AS INDEXED, not a
    /// line number — measured against Obsidian in docs/recon-srclick/README.md
    /// C12, where deleting lines above a match moved the jump by exactly the
    /// characters removed and never re-found the text. The frontend jumps by
    /// this, so it must be in the SAME unit a JS string is indexed in: UTF-16
    /// CODE UNITS, not bytes and not chars. `"é".length === 1` but 2 bytes;
    /// `"𝄞".length === 2` but 1 char — a byte offset would land mid-character
    /// and a char offset would drift one unit per astral character.
    offset: u32,
    /// match length in the same unit; 0 = nothing to highlight (a NAME match,
    /// or a tag-only line hit, which points at a line, not at a span).
    len: u32,
}

/// UTF-16 code units in `s` — the unit `offset`/`len` are counted in, so that
/// `editor.value.slice(offset, offset + len)` on the frontend is the match.
fn u16len(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

/// R9.4: case-insensitive substring over note names + bodies. Hits ordered by
/// note (docs arrive sorted) then line; snippet = the matching line trimmed to
/// ~200 chars around the first hit; capped at 500 hits total.
/// query grammar: whitespace tokens; `tag:foo` / `tag:#foo` tokens restrict
/// hits to notes carrying that tag (nested match by prefix: tag:a hits a/b;
/// case-insensitive); the remaining tokens are the substring query. A
/// tag-only query yields the lines holding the #tag, else one name hit.
fn split_query(query: &str) -> (Vec<String>, String) {
    let (mut tags, mut text) = (Vec::new(), Vec::new());
    for tok in query.split_whitespace() {
        match tok.strip_prefix("tag:") {
            Some(t) => {
                let t = t.trim_start_matches('#').trim_end_matches('/').to_lowercase();
                if !t.is_empty() {
                    tags.push(t);
                }
            }
            None => text.push(tok),
        }
    }
    (tags, text.join(" "))
}

fn has_tag(tags: &[String], want: &str) -> bool {
    tags.iter().any(|t| {
        let t = t.to_lowercase();
        t == want || (t.starts_with(want) && t[want.len()..].starts_with('/'))
    })
}

/// `content.lines()` paired with each line's absolute UTF-16 offset in
/// `content`. Reproduces `lines()` EXACTLY — `split_inclusive('\n')` yields
/// the same pieces (no phantom trailing line when the file ends in \n, nothing
/// for an empty file) and the same text once the terminator is stripped, \r\n
/// included — while counting the terminators `lines()` throws away, because
/// R25.13m's offset is into the FILE, not into the line.
fn lines_with_offsets(content: &str) -> impl Iterator<Item = (usize, &str, u32)> {
    let mut base: u32 = 0;
    content.split_inclusive('\n').enumerate().map(move |(i, raw)| {
        let here = base;
        base += u16len(raw);
        let l = raw.strip_suffix('\n').unwrap_or(raw);
        (i, l.strip_suffix('\r').unwrap_or(l), here)
    })
}

fn search_docs<'a>(docs: impl IntoIterator<Item = (&'a str, &'a str, &'a [String])>, query: &str) -> Vec<SearchHit> {
    // #119: `[key]` / `[key:value]` (stock's property search; the Properties view's click)
    // -> one hit per note on its frontmatter line for the key
    if let Some((key, val)) = props::prop_query(query) {
        let mut out = Vec::new();
        for (name, content, _) in docs {
            let Some(ln) = props::prop_hit(content, &key, val.as_deref()) else { continue };
            let Some((_, l, base)) = lines_with_offsets(content).nth(ln) else { continue };
            out.push(SearchHit { note: name.to_string(), line: ln as u32, snippet: l.trim().chars().take(200).collect(), offset: base, len: 0 });
            if out.len() >= 500 {
                break;
            }
        }
        return out;
    }
    let (want, text) = split_query(query);
    let q = text.to_lowercase();
    let mut out = Vec::new();
    if q.is_empty() && want.is_empty() {
        return out;
    }
    'docs: for (name, content, tags) in docs {
        if !want.iter().all(|w| has_tag(tags, w)) {
            continue;
        }
        if q.is_empty() {
            // tag-only: show the lines carrying the tag inline (frontmatter-
            // only notes get a name hit so they still show up)
            let n0 = out.len();
            for (i, l, base) in lines_with_offsets(content) {
                let lower = l.to_lowercase();
                if tag_spans(&lower).iter().any(|&(a, b)| want.iter().any(|w| has_tag(&[lower[a + 1..b].to_string()], w))) {
                    // a tag-only hit points at a LINE, not at a span: offset =
                    // the line start, len = 0, so R25.13d paints nothing and
                    // the jump still lands on the line. Pointing at the matched
                    // #tag span itself is LATER — unmeasured (Obsidian has no
                    // tag: grammar to measure against), never guessed.
                    out.push(SearchHit { note: name.to_string(), line: i as u32, snippet: l.trim().chars().take(200).collect(), offset: base, len: 0 });
                }
            }
            if out.len() == n0 {
                out.push(SearchHit { note: name.to_string(), line: 0, snippet: name.to_string(), offset: 0, len: 0 });
            }
            if out.len() >= 500 {
                break;
            }
            continue;
        }
        if name.to_lowercase().contains(&q) {
            // a NAME match has no span in the body: offset 0, len 0 — open the
            // note at the top, highlight nothing (R25.13a/d).
            out.push(SearchHit { note: name.to_string(), line: 0, snippet: name.to_string(), offset: 0, len: 0 });
        }
        for (i, l, base) in lines_with_offsets(content) {
            let lower = l.to_lowercase();
            let Some(bpos) = lower.find(&q) else { continue };
            let t = l.trim();
            // cpos: the match start as a CHAR index into the original line.
            // `bpos` is a byte index into the LOWERCASED line, so this inherits
            // the assumption the snippet window already makes — that
            // to_lowercase() preserves char COUNT. It does for every script
            // this app is shipped with; the pathological cases (İ -> i̇, one
            // char to two) would shift the highlight within the line, never
            // outside it, and never panic: the slicing below is by char index
            // into a Vec<char>, clamped to its own length.
            let chars: Vec<char> = l.chars().collect();
            let cpos = lower[..bpos].chars().count().min(chars.len());
            let qlen = q.chars().count().min(chars.len() - cpos);
            let snippet = if t.len() <= 200 {
                t.to_string()
            } else {
                // char-safe ~200-char window around the first hit
                let start = cpos.saturating_sub(80).min(chars.len());
                let end = (cpos + 120).min(chars.len());
                chars[start..end].iter().collect()
            };
            // R25.13m: absolute UTF-16 offset of the match in the FILE, and its
            // length, so the frontend jumps by the offset the backend found
            // instead of re-finding the match itself — two searches that can
            // disagree is exactly what the brief forbids.
            let in_line: String = chars[..cpos].iter().collect();
            let matched: String = chars[cpos..cpos + qlen].iter().collect();
            out.push(SearchHit {
                note: name.to_string(),
                line: i as u32,
                snippet,
                offset: base + u16len(&in_line),
                len: u16len(&matched),
            });
            if out.len() >= 500 {
                break 'docs;
            }
        }
        if out.len() >= 500 {
            break;
        }
    }
    out
}

#[tauri::command]
fn search(v: State<Vault>, query: String, otel: Option<perf::Ctx>) -> Vec<SearchHit> {
    span_timed!(otel => "search", search_inner(&v, &query))
}

fn search_inner(v: &State<Vault>, query: &str) -> Vec<SearchHit> {
    // perf-index: contents are resident; no per-call vault read
    search_docs(v.index.lock().unwrap().docs(), query)
}

/* R9.4 bookmarks live in vault/.obsidian/bookmarks.json — Obsidian's OWN
   file, read and written in Obsidian 1.13.7's schema, because opensidian is a
   drop-in replacement (operator decision 2026-09-19, goal bmcompat). The
   shape is MEASURED, not remembered — docs/recon-bmcompat/README.md, every
   claim named after its capture:

     { "items": [ ... ] }                          top level: an OBJECT
     { "type": "file",  "ctime": N, "path": "Projects/Roadmap.md" }
     { "type": "file",  ..., "title": "Zet" }      title LAST, only when typed
     { "type": "group", "ctime": N, "items": [...], "title": "Work" }

   2-space indent, NO trailing newline (last byte `}`), key order per TYPE,
   nesting is `items` and nothing else. Obsidian's `path` is our R9.4 name +
   ".md" (recon §6): the name stays the model, the ".md" is spelled only at
   this file boundary. A file entry whose path is NOT *.md, and any entry of
   a type we do not model (Obsidian's `search`, a future 1.14 type) rides
   through read -> edit -> write as an OPAQUE value, content-equal. UNKNOWN
   KEYS ROUND-TRIP (criterion 4): Obsidian itself preserves per-entry keys it
   does not recognise and drops top-level ones (recon §5, 32-editdone); we
   preserve BOTH — never the app that lost someone's future 1.14 key.

   The old v0.12/v1 dotfile is IGNORED whenever Obsidian's file exists: never
   read, never written, never deleted (criterion 5's one sentence, as
   behaviour — r4x_a_pre_existing_opensidian_bookmarks_file_is_ignored).
   AMENDED by goal opensidian (2026-09-30, rename migration): in a vault with
   NO .obsidian/bookmarks.json yet, the old .rustidian-bookmarks is copied to
   .opensidian-bookmarks (migrate.rs) and READ in its v0.12 grammar, so a
   v0.15 user's bookmarks survive the upgrade. read_bm_tree, below. */
const BM_FILE: &str = ".obsidian/bookmarks.json";
/// Obsidian's default for a freshly created group, MEASURED, not remembered
/// (docs/recon-bmfolder/README.md, `03-newgroup.png`).
const BM_NEW_GROUP: &str = "Untitled group";

/// what a node carries that our model does not AUTHOR: Obsidian's ctime
/// (preserved verbatim; minted only for nodes we create) and every key a
/// newer Obsidian wrote that we do not know — kept in FILE order
/// (serde_json's preserve_order) and re-emitted after the keys we do author,
/// which is where Obsidian itself re-serialises them (32-editdone).
#[derive(Debug, Clone, PartialEq, Default)]
struct BmExtra {
    ctime: Option<serde_json::Number>,
    keys: Vec<(String, serde_json::Value)>,
}

impl BmExtra {
    /// a node we create gets its ctime exactly as Obsidian mints one: unix
    /// millis (26-moved.bookmarks.json).
    fn now() -> Self {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        BmExtra { ctime: Some(serde_json::Number::from(ms)), keys: Vec::new() }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum BmNode {
    /// a bookmarked note: `name` is the R9.4 vault-relative NAME; on disk it
    /// is Obsidian's `path` = name + ".md". `title` is Obsidian's optional display
    /// alias — we never author one, we never lose one.
    File { name: String, title: Option<String>, x: BmExtra },
    /// issue #44: a bookmarked PDF. `path` is Obsidian's `path` verbatim (it
    /// keeps its extension). Painted, and a click opens it in the PDF view; it
    /// is never a note NAME, so list_bookmarks and the rename walk skip it.
    /// issue #31: every other FILE path stock bookmarks the same way — a canvas, a base, any
    /// plugin file (docs/recon-bm31 D3). One variant: a PDF is the `.pdf` case of it.
    Path { path: String, title: Option<String>, x: BmExtra },
    /// issue #31: stock's `{"type":"graph","ctime","title","options"}` (D1), plus our `local`
    /// key for a local graph (D2). `options`/`local` ride in `x.keys`, in file order, so a
    /// stock item is re-emitted byte-for-byte; the pane reads them off `graph_spec`.
    Graph { title: Option<String>, x: BmExtra },
    Group { title: String, items: Vec<BmNode>, x: BmExtra },
    /// an entry our model cannot express — Obsidian's `search`, a non-.md path,
    /// a future type. Not painted, not addressable, written back verbatim.
    Opaque(serde_json::Value),
}

impl BmNode {
    fn file(name: impl Into<String>) -> Self {
        BmNode::File { name: name.into(), title: None, x: BmExtra::now() }
    }
    fn group(title: impl Into<String>, items: Vec<BmNode>) -> Self {
        BmNode::Group { title: title.into(), items, x: BmExtra::now() }
    }
}

/* one PAINTED ROW. The pane renders this vector top to bottom and indents by
   `depth`, so the UI never walks a tree and cannot invent an order the file
   does not have; `kind` is "f" or "g" and R4X.5 `[bmt:]` publishes exactly
   this pair per row. */
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize)]
struct BmRow {
    kind: String,
    depth: usize,
    name: String,
    /// the TEXT the row paints — Obsidian's measured rule (R4X.17, recon-bmcompat
    /// §5 shot 30-afterinject.png): a file row is labelled by its `title` when
    /// it has one, by the basename of the name when it has none; a group row
    /// by its title. `name` stays the click/open key; `label` is only paint.
    label: String,
    /// treefold: a GROUP's ctime as text, so the UI can key its fold record
    /// "item-<ctime>" like stock's `<vaultId>-bookmarks-folds`. None for files and
    /// for a group without a numeric ctime (folds in memory only, not persisted).
    #[serde(skip_serializing_if = "Option::is_none")]
    ctime: Option<String>,
    /// issue #44: a PDF bookmark (`name` = its vault path, extension kept)
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pdf: bool,
    /// issue #31: a non-note FILE row (canvas, base, plugin file; a PDF too): `name` is its vault
    /// path, extension kept, and the click opens it in its own view
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    path: bool,
    /// issue #31: a GRAPH row — `{options, local}` off the item, what the click reopens
    #[serde(skip_serializing_if = "Option::is_none")]
    graph: Option<serde_json::Value>,
}

/* the ONE parser, and it is TOLERANT by construction: a body that is not
   JSON, or whose `items` is not an array, reads as the EMPTY tree; an entry
   we cannot model reads as Opaque and is CARRIED, never dropped. There is no
   version branch — the only format this parser has ever read is Obsidian's. */
fn parse_bm_tree(body: &str) -> Vec<BmNode> {
    let v: serde_json::Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    match v.get("items").and_then(|i| i.as_array()) {
        Some(a) => a.iter().map(bm_node_of).collect(),
        None => Vec::new(),
    }
}

/// one JSON entry -> one node. Keys our model AUTHORS are lifted out; every
/// other key lands in `x.keys` unchanged, in file order. A `ctime`/`title`
/// of the wrong JSON type is NOT lifted — it stays an unknown key, because
/// re-typing someone's value is as much data loss as dropping it.
fn bm_node_of(v: &serde_json::Value) -> BmNode {
    let obj = match v.as_object() {
        Some(o) => o,
        None => return BmNode::Opaque(v.clone()),
    };
    let ctime = obj.get("ctime").and_then(|c| c.as_number()).cloned();
    match obj.get("type").and_then(|t| t.as_str()).unwrap_or("") {
        "file" => {
            // Obsidian's `path` is our name + ".md" (recon §6); any other path
            // (canvas, bare) is not expressible as an R9.4 name -> opaque; a
            // `.pdf` path is a Pdf node (issue #44)
            let path = obj.get("path").and_then(|p| p.as_str()).unwrap_or("");
            let name = path.strip_suffix(".md").filter(|n| !n.is_empty());
            if name.is_none() && !bm_is_file_path(path) {
                return BmNode::Opaque(v.clone());
            }
            let title = obj.get("title").and_then(|t| t.as_str()).map(str::to_string);
            let keys = obj
                .iter()
                .filter(|(k, _)| {
                    !(k.as_str() == "type"
                        || k.as_str() == "path"
                        || (k.as_str() == "ctime" && ctime.is_some())
                        || (k.as_str() == "title" && title.is_some()))
                })
                .map(|(k, val)| (k.clone(), val.clone()))
                .collect();
            let x = BmExtra { ctime, keys };
            match name {
                Some(n) => BmNode::File { name: n.to_string(), title, x },
                None => BmNode::Path { path: path.to_string(), title, x },
            }
        }
        "group" => {
            // a group whose title is not a string or whose items is not an
            // array is not ours to reshape: carry it whole
            let title = match obj.get("title").and_then(|t| t.as_str()) {
                Some(t) => t.to_string(),
                None => return BmNode::Opaque(v.clone()),
            };
            let items: Vec<BmNode> = match obj.get("items").and_then(|i| i.as_array()) {
                Some(a) => a.iter().map(bm_node_of).collect(),
                None => return BmNode::Opaque(v.clone()),
            };
            let keys = obj
                .iter()
                .filter(|(k, _)| {
                    !(k.as_str() == "type"
                        || k.as_str() == "items"
                        || k.as_str() == "title"
                        || (k.as_str() == "ctime" && ctime.is_some()))
                })
                .map(|(k, val)| (k.clone(), val.clone()))
                .collect();
            BmNode::Group { title, items, x: BmExtra { ctime, keys } }
        }
        "graph" => {
            // a non-string title or a non-object options/local is not ours to reshape
            let title = match obj.get("title") {
                None => None,
                Some(serde_json::Value::String(t)) => Some(t.clone()),
                Some(_) => return BmNode::Opaque(v.clone()),
            };
            if ["options", "local"].iter().any(|k| obj.get(*k).is_some_and(|o| !o.is_object())) {
                return BmNode::Opaque(v.clone());
            }
            let keys = obj
                .iter()
                .filter(|(k, _)| {
                    !(k.as_str() == "type" || k.as_str() == "title" || (k.as_str() == "ctime" && ctime.is_some()))
                })
                .map(|(k, val)| (k.clone(), val.clone()))
                .collect();
            BmNode::Graph { title, x: BmExtra { ctime, keys } }
        }
        _ => BmNode::Opaque(v.clone()),
    }
}

/// issue #31: a file path stock bookmarks as `{"type":"file","path"}` that is not a note:
/// a basename with a stem and an extension (`Board.canvas`, `Notes.base`, `a/Paper.pdf`).
/// A bare `.pdf` or an extensionless path stays opaque, as before.
fn bm_is_file_path(path: &str) -> bool {
    let base = path.rsplit('/').next().unwrap_or(path);
    matches!(base.rfind('.'), Some(i) if i > 0 && i + 1 < base.len()) && !path.ends_with(".md")
}

/// issue #31: the default label stock gives a graph bookmark (recon-bmactive Q4, s1-bookmarks.json)
const BM_GRAPH_TITLE: &str = "Untitled Graph";

/// the graph item's `options` + `local` as the pane needs them to reopen it, plus the item's own
/// `ctime` + `title` as read (null when absent): issue #118's write-back key (bm_graph_patch)
fn bm_graph_spec(title: Option<&str>, x: &BmExtra) -> serde_json::Value {
    let get = |k: &str| x.keys.iter().find(|(kk, _)| kk == k).map(|(_, v)| v.clone());
    serde_json::json!({
        "options": get("options").unwrap_or_else(|| serde_json::json!({})),
        "local": get("local").unwrap_or(serde_json::Value::Null),
        "ctime": x.ctime.clone(),
        "title": title,
    })
}

fn read_bm_tree(root: &Path) -> Vec<BmNode> {
    match vaultfs::read_string(root, Path::new(BM_FILE), vaultfs::CFG_MAX) {
        // Obsidian's file exists: it is THE store, and every dotfile is ignored
        Ok(body) => parse_bm_tree(&body),
        // no Obsidian file yet: a vault that only ever saw v0.12..v0.15 bookmarks
        // may carry them in the old dotfile. Rename migration (migrate.rs):
        // .rustidian-bookmarks is copied to .opensidian-bookmarks if the new
        // one is absent, and the new one is READ in the v0.12 line grammar.
        // Nothing is written to .obsidian/ here — the first bookmark EDIT
        // writes Obsidian's file, and from then on Obsidian's file wins.
        Err(_) => migrate::vault_bookmarks(root)
            .and_then(|p| vaultfs::rel_of(root, &p).ok())
            .and_then(|r| vaultfs::read_string(root, &r, vaultfs::CFG_MAX).ok())
            .map(|b| parse_legacy_bm(&b))
            .unwrap_or_default(),
    }
}

/* the v0.12 LINE grammar of the old dotfile (read-only now; its writer is
   gone since goal bmcompat): one entry per line in pre-order, one TAB per
   depth, ":g:"+title opens a group, ":f:" escapes a file name that starts
   with ':'. TOLERANT: a depth deeper than previous+1 is clamped, a depth with
   no group open is top level, blank lines are skipped. */
fn parse_legacy_bm(body: &str) -> Vec<BmNode> {
    fn push(root: &mut Vec<BmNode>, open: &mut [(String, Vec<BmNode>)], n: BmNode) {
        match open.last_mut() {
            Some(top) => top.1.push(n),
            None => root.push(n),
        }
    }
    fn close(root: &mut Vec<BmNode>, open: &mut Vec<(String, Vec<BmNode>)>) {
        if let Some((title, items)) = open.pop() {
            push(root, open, BmNode::group(title, items));
        }
    }
    let (mut root, mut open): (Vec<BmNode>, Vec<(String, Vec<BmNode>)>) = (Vec::new(), Vec::new());
    let (mut prev, mut first) = (0usize, true);
    for line in body.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let want = line.bytes().take_while(|b| *b == b'\t').count();
        let rest = &line[want..];
        let mut d = want.min(if first { 0 } else { prev + 1 });
        while open.len() > d {
            close(&mut root, &mut open);
        }
        d = d.min(open.len());
        match rest.strip_prefix(":g:") {
            Some(t) => open.push((t.to_string(), Vec::new())),
            None => push(&mut root, &mut open, BmNode::file(rest.strip_prefix(":f:").unwrap_or(rest))),
        }
        prev = d;
        first = false;
    }
    while !open.is_empty() {
        close(&mut root, &mut open);
    }
    root
}

/* the ONE serializer. bm_value_of spells the KEY ORDER Obsidian writes — per
   type: file = type,ctime,path[,title]; group = type,ctime,items,title;
   unknown keys AFTER the authored ones, in file order, which is where Obsidian
   itself re-serialises them (32-editdone.bookmarks.json) — and serde_json's
   pretty printer spells the layout Obsidian uses: 2-space indent, ": "
   separator, NO trailing newline (32-editdone.bookmarks.json, last byte `}`
   — od -c verified at fixture-commit time).
   Nothing else may turn a tree into bytes. */
fn bm_value_of(n: &BmNode) -> serde_json::Value {
    use serde_json::{Map, Value};
    match n {
        BmNode::Opaque(v) => v.clone(),
        BmNode::File { title, x, .. } | BmNode::Path { title, x, .. } => {
            let path = match n {
                BmNode::File { name, .. } => format!("{name}.md"),
                BmNode::Path { path, .. } => path.clone(),
                _ => unreachable!(),
            };
            let mut m = Map::new();
            m.insert("type".into(), Value::String("file".into()));
            if let Some(c) = &x.ctime {
                m.insert("ctime".into(), Value::Number(c.clone()));
            }
            m.insert("path".into(), Value::String(path));
            if let Some(t) = title {
                m.insert("title".into(), Value::String(t.clone()));
            }
            for (k, v) in &x.keys {
                m.insert(k.clone(), v.clone());
            }
            Value::Object(m)
        }
        BmNode::Graph { title, x } => {
            // stock's key order: type, ctime, title, options (s1-bookmarks.json), then ours/unknown keys as read
            let mut m = Map::new();
            m.insert("type".into(), Value::String("graph".into()));
            if let Some(c) = &x.ctime {
                m.insert("ctime".into(), Value::Number(c.clone()));
            }
            if let Some(t) = title {
                m.insert("title".into(), Value::String(t.clone()));
            }
            for (k, v) in &x.keys {
                m.insert(k.clone(), v.clone());
            }
            Value::Object(m)
        }
        BmNode::Group { title, items, x } => {
            let mut m = Map::new();
            m.insert("type".into(), Value::String("group".into()));
            if let Some(c) = &x.ctime {
                m.insert("ctime".into(), Value::Number(c.clone()));
            }
            m.insert("items".into(), Value::Array(items.iter().map(bm_value_of).collect()));
            m.insert("title".into(), Value::String(title.clone()));
            for (k, v) in &x.keys {
                m.insert(k.clone(), v.clone());
            }
            Value::Object(m)
        }
    }
}

fn bm_emit(tree: &[BmNode], top: &[(String, serde_json::Value)]) -> String {
    let mut root = serde_json::Map::new();
    root.insert("items".into(), serde_json::Value::Array(tree.iter().map(bm_value_of).collect()));
    for (k, v) in top {
        if k != "items" {
            root.insert(k.clone(), v.clone());
        }
    }
    serde_json::to_string_pretty(&serde_json::Value::Object(root))
        .unwrap_or_else(|_| "{\n  \"items\": []\n}".to_string())
}

/// the TOP-LEVEL keys we do not author, read back off the current file so a
/// write preserves them. Obsidian DROPS these (recon §5); we keep them — the
/// strictly more conservative choice — re-emitted after `items`.
fn bm_top_extra(root: &Path) -> Vec<(String, serde_json::Value)> {
    let body = vcfg_read(root, BM_FILE).unwrap_or_default();
    match serde_json::from_str::<serde_json::Value>(&body) {
        Ok(serde_json::Value::Object(o)) => o.into_iter().filter(|(k, _)| k != "items").collect(),
        _ => Vec::new(),
    }
}

fn write_bm_tree(root: &Path, tree: &[BmNode]) -> Result<(), String> {
    let top = bm_top_extra(root); // preserved BEFORE the file is replaced
    let body = bm_emit(tree, &top);
    // audit #5: vault-dir-fd relative, `.obsidian` never followed as a symlink
    vaultfs::write_atomic(root, Path::new(BM_FILE), body.as_bytes()).map_err(|e| e.to_string())
}

/* DERIVED VIEW: the `f` payloads in pre-order — exactly what list_bookmarks
   has always returned, and what every r9_8_* test asserts against unedited. */
fn bm_names(nodes: &[BmNode], out: &mut Vec<String>) {
    for n in nodes {
        match n {
            BmNode::File { name, .. } => out.push(name.clone()),
            BmNode::Group { items, .. } => bm_names(items, out),
            BmNode::Opaque(_) | BmNode::Path { .. } | BmNode::Graph { .. } => {} // not a name — carried, not listed
        }
    }
}

fn read_bookmarks(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    bm_names(&read_bm_tree(root), &mut out);
    out
}

/* the FLAT convenience, for seeds and tests. A FLAT WRITE IS A
   STRUCTURE-DESTROYING WRITE: every group in the file is gone afterwards.
   Production paths that must preserve structure call write_bm_tree — which
   this delegates to, so there is still exactly ONE serializer. */
fn write_bookmarks(root: &Path, list: &[String]) -> Result<(), String> {
    let tree: Vec<BmNode> = list.iter().map(|n| BmNode::file(n.clone())).collect();
    write_bm_tree(root, &tree)
}

fn bm_rows_in(nodes: &[BmNode], depth: usize, out: &mut Vec<BmRow>) {
    for n in nodes {
        match n {
            BmNode::File { name, title, .. } => {
                // R4X.17 (recon-bmcompat §5, 30-afterinject.png): title when
                // typed, else basename minus ".md" — never the full path.
                // issue #101: an empty title (stock writes `"title": ""`) is no title
                let label = title
                    .clone()
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| name.rsplit('/').next().unwrap_or(name).to_string());
                out.push(BmRow { kind: "f".into(), depth, name: name.clone(), label, ..Default::default() });
            }
            BmNode::Path { path, title, .. } => {
                // issue #44: `name` is the vault path the click opens in the PDF view
                // PR #57 review: stock writes `"title": ""` (STOCK.md) — an empty title paints the basename
                let label = title
                    .clone()
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path).to_string());
                out.push(BmRow { kind: "f".into(), depth, name: path.clone(), label, pdf: is_pdf_target(path), path: true, ..Default::default() });
            }
            BmNode::Group { title, items, x } => {
                let ctime = x.ctime.as_ref().map(|c| c.to_string());
                out.push(BmRow { kind: "g".into(), depth, name: title.clone(), label: title.clone(), ctime, ..Default::default() });
                bm_rows_in(items, depth + 1, out);
            }
            BmNode::Graph { title, x } => {
                // issue #31: stock paints the title; "Untitled Graph" is stock's default (D1)
                let label = title.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| BM_GRAPH_TITLE.to_string());
                out.push(BmRow { kind: "f".into(), depth, name: label.clone(), label, graph: Some(bm_graph_spec(title.as_deref(), x)), ..Default::default() });
            }
            BmNode::Opaque(_) => {} // preserved on disk, never painted
        }
    }
}

fn bm_rows_of(tree: &[BmNode]) -> Vec<BmRow> {
    let mut out = Vec::new();
    bm_rows_in(tree, 0, &mut out);
    out
}

/* Rows are addressed by INDEX into that pre-order vector, never by title: two
   sibling groups may carry the same title — measured on Obsidian, `05-nest.png` —
   so a title is not a key. bm_path_of turns a row index into the chain of
   child indices that reaches it. */
fn bm_path_of(tree: &[BmNode], ix: usize) -> Option<Vec<usize>> {
    fn walk(nodes: &[BmNode], target: usize, seen: &mut usize, path: &mut Vec<usize>) -> bool {
        for (i, n) in nodes.iter().enumerate() {
            if matches!(n, BmNode::Opaque(_)) {
                continue; // never painted, so never numbered — but `i` still
                          // counts it: paths stay RAW child indices
            }
            path.push(i);
            if *seen == target {
                return true;
            }
            *seen += 1;
            if let BmNode::Group { items, .. } = n {
                if walk(items, target, seen, path) {
                    return true;
                }
            }
            path.pop();
        }
        false
    }
    let mut path = Vec::new();
    let mut seen = 0usize;
    walk(tree, ix, &mut seen, &mut path).then_some(path)
}

fn bm_at<'a>(tree: &'a [BmNode], path: &[usize]) -> Option<&'a BmNode> {
    let (last, rest) = path.split_last()?;
    let mut cur = tree;
    for &i in rest {
        cur = match cur.get(i)? {
            BmNode::Group { items, .. } => items,
            _ => return None,
        };
    }
    cur.get(*last)
}

fn bm_at_mut<'a>(tree: &'a mut Vec<BmNode>, path: &[usize]) -> Option<&'a mut BmNode> {
    let (last, rest) = path.split_last()?;
    let mut cur: &mut Vec<BmNode> = tree;
    for &i in rest {
        cur = match cur.get_mut(i)? {
            BmNode::Group { items, .. } => items,
            _ => return None,
        };
    }
    cur.get_mut(*last)
}

fn bm_take(tree: &mut Vec<BmNode>, path: &[usize]) -> Option<BmNode> {
    let (last, rest) = path.split_last()?;
    let mut cur: &mut Vec<BmNode> = tree;
    for &i in rest {
        cur = match cur.get_mut(i)? {
            BmNode::Group { items, .. } => items,
            _ => return None,
        };
    }
    (*last < cur.len()).then(|| cur.remove(*last))
}

/* ---- the four STRUCTURAL operations, pure so the tests drive them directly.
   NONE of them takes a vault path, calls the Index, fs::rename, create_note_in
   or delete_note_in: a group organises NAMES and never touches a .md on disk
   (R4X.2, criterion 6 — which the phase proves with a byte comparison). ---- */

fn bm_group_new_in(tree: &mut Vec<BmNode>, parent: Option<usize>) -> Result<(), String> {
    let node = BmNode::group(BM_NEW_GROUP, Vec::new());
    match parent {
        None => {
            tree.push(node);
            Ok(())
        }
        Some(ix) => {
            let p = bm_path_of(tree, ix).ok_or("no such row")?;
            match bm_at_mut(tree, &p) {
                Some(BmNode::Group { items, .. }) => {
                    items.push(node);
                    Ok(())
                }
                _ => Err("parent row is not a group".to_string()),
            }
        }
    }
}

fn bm_group_rename_in(tree: &mut Vec<BmNode>, ix: usize, title: &str) -> Result<(), String> {
    let p = bm_path_of(tree, ix).ok_or("no such row")?;
    match bm_at_mut(tree, &p) {
        Some(BmNode::Group { title: t, .. }) => {
            *t = title.to_string();
            Ok(())
        }
        _ => Err("that row is not a group".to_string()),
    }
}


/* issue #101 — a FILE bookmark's "Rename" (stock 1.13.7, docs/recon-bmmenu 06..08):
   it edits the bookmark's DISPLAY TITLE in bookmarks.json — the file on disk and
   every tab on it are untouched. Addressed by ROW INDEX, like the group verbs.
   An empty (or all-blank) title CLEARS the key, so the row paints the basename
   again (R4X.17) instead of an empty label. A group row is bm_group_rename's. */
fn bm_title_in(tree: &mut Vec<BmNode>, ix: usize, title: &str) -> Result<(), String> {
    let p = bm_path_of(tree, ix).ok_or("no such row")?;
    let t = title.trim();
    let new = if t.is_empty() { None } else { Some(t.to_string()) };
    match bm_at_mut(tree, &p) {
        Some(BmNode::File { title: tt, .. }) | Some(BmNode::Path { title: tt, .. }) | Some(BmNode::Graph { title: tt, .. }) => {
            *tt = new;
            Ok(())
        }
        Some(BmNode::Group { .. }) => Err("that row is a group (bm_group_rename)".to_string()),
        _ => Err("that row has no title".to_string()),
    }
}

/* R4X.3 — delete takes the SUBTREE and re-parents nothing, copied from Obsidian
   deliberately (`23-del-menu.png` -> `24-deleted.png`), and it deletes NAMES:
   the notes behind them are still on disk afterwards. */
fn bm_group_delete_in(tree: &mut Vec<BmNode>, ix: usize) -> Result<(), String> {
    let p = bm_path_of(tree, ix).ok_or("no such row")?;
    match bm_at(tree, &p) {
        Some(BmNode::Group { .. }) => {}
        _ => return Err("that row is not a group".to_string()),
    }
    bm_take(tree, &p).map(|_| ()).ok_or_else(|| "no such row".to_string())
}

/* `into: None` is the SUPERSET over Obsidian (doc §4): move back out, to the end
   of the top level. Both endpoints are resolved BEFORE the detach, because
   removing a row renumbers its siblings. */
fn bm_move_in_tree(tree: &mut Vec<BmNode>, ix: usize, into: Option<usize>) -> Result<(), String> {
    let src = bm_path_of(tree, ix).ok_or("no such row")?;
    let dst = match into {
        None => None,
        Some(d) => {
            let p = bm_path_of(tree, d).ok_or("no such group")?;
            match bm_at(tree, &p) {
                Some(BmNode::Group { .. }) => {}
                _ => return Err("target row is not a group".to_string()),
            }
            if p.len() >= src.len() && p[..src.len()] == src[..] {
                return Err("cannot move a row into itself".to_string());
            }
            Some(p)
        }
    };
    let node = bm_take(tree, &src).ok_or("no such row")?;
    match dst {
        None => tree.push(node),
        Some(mut p) => {
            let lvl = src.len() - 1; // the detach shifted src's later siblings
            if p.len() > lvl && p[..lvl] == src[..lvl] && p[lvl] > src[lvl] {
                p[lvl] -= 1;
            }
            match bm_at_mut(tree, &p) {
                Some(BmNode::Group { items, .. }) => items.push(node),
                _ => {
                    tree.push(node); // never lose the row we detached
                    return Err("target group vanished".to_string());
                }
            }
        }
    }
    Ok(())
}

/* bmactive — "Bookmark the active tab..." on a GROUP row (recon-bmactive F2/F3):
   a NEW file item, appended as the LAST child of the target group (after any
   nested group), fresh ctime, `title` only when the user typed one. An already
   bookmarked note is DUPLICATED, never moved (F3: Obsidian does exactly that, in
   the same group, another group and from the top level). `into: None` is the
   R4X.7 chooser's "(top level)" superset: the end of the top level. */
fn bm_add_in(tree: &mut Vec<BmNode>, into: Option<usize>, name: &str, title: Option<&str>) -> Result<(), String> {
    if name.is_empty() {
        return Err("no active note to bookmark".to_string());
    }
    let mut node = BmNode::file(name);
    if let (BmNode::File { title: t, .. }, Some(s)) = (&mut node, title.filter(|s| !s.is_empty())) {
        *t = Some(s.to_string());
    }
    match into {
        None => {
            tree.push(node);
            Ok(())
        }
        Some(ix) => {
            let p = bm_path_of(tree, ix).ok_or("no such group")?;
            match bm_at_mut(tree, &p) {
                Some(BmNode::Group { items, .. }) => {
                    items.push(node);
                    Ok(())
                }
                _ => Err("target row is not a group".to_string()),
            }
        }
    }
}

/* bmdrag — the two painted<->raw maps the drag commit needs. Rows and slots in
   the PANE number only painted nodes, but bm_path_of's paths and the items
   vecs are RAW: an Opaque node (the Obsidian-written fixture's search entry, anything the
   model cannot express) occupies a raw index the pane never shows. A drop
   names a PAINTED slot, so it must be translated before Vec::insert or a
   fixture carrying opaques lands the row one off. */
fn bm_painted_ix(list: &[BmNode], raw: usize) -> usize {
    list[..raw].iter().filter(|n| !matches!(n, BmNode::Opaque(_))).count()
}
fn bm_raw_slot(list: &[BmNode], pos: usize) -> usize {
    let mut painted = 0usize;
    for (i, n) in list.iter().enumerate() {
        if matches!(n, BmNode::Opaque(_)) {
            continue;
        }
        if painted == pos {
            return i; // insert BEFORE the painted node currently in slot pos
        }
        painted += 1;
    }
    list.len() // pos == painted len: append after everything, opaques included
}

/* bmdrag — the drag gesture's commit: a POSITIONAL insert. bm_move_in_tree can
   only PUSH (the Edit modal's semantics, doc §4); a drop names an exact slot,
   so this fn shares its helpers and its refusal predicate and inserts at
   `pos`, a PAINTED slot among `parent`'s children (parent None = top level).
   A refusal Err returns BEFORE bm_apply ever writes: the file is not touched,
   not even rewritten with identical bytes — recon-bmdrag case 6 measured Obsidian
   bumping mtime on a refused drop, so the phase asserts BYTES and both pass.
   Both endpoints are resolved BEFORE the detach, then two fixups, because
   removing the source renumbers (a) a destination group sitting after it at
   the same level (raw path component) and (b) the slot itself on a
   same-parent move — fixup (b) is the one-line break negctl-bmdrag deletes. */
fn bm_drag_in_tree(tree: &mut Vec<BmNode>, ix: usize, parent: Option<usize>, mut pos: usize) -> Result<(), String> {
    let src = bm_path_of(tree, ix).ok_or("no such row")?;
    let dst = match parent {
        None => None,
        Some(g) => {
            let p = bm_path_of(tree, g).ok_or("no such group")?;
            match bm_at(tree, &p) {
                Some(BmNode::Group { .. }) => {}
                _ => return Err("target row is not a group".to_string()),
            }
            if p.len() >= src.len() && p[..src.len()] == src[..] {
                return Err("cannot move a row into itself".to_string());
            }
            Some(p)
        }
    };
    let lvl = src.len() - 1;
    // src's painted index among its own siblings, read BEFORE the detach
    let src_painted = {
        let sib: &[BmNode] = if lvl == 0 {
            tree
        } else {
            match bm_at(tree, &src[..lvl]) {
                Some(BmNode::Group { items, .. }) => items,
                _ => return Err("no such row".to_string()),
            }
        };
        bm_painted_ix(sib, src[lvl])
    };
    let node = bm_take(tree, &src).ok_or("no such row")?;
    let dstp = dst.map(|mut p| {
        if p.len() > lvl && p[..lvl] == src[..lvl] && p[lvl] > src[lvl] {
            p[lvl] -= 1; // fixup (a): the detach shifted src's later siblings
        }
        p
    });
    let same_list = match &dstp {
        None => lvl == 0,
        Some(p) => p.len() == lvl && p[..] == src[..lvl],
    };
    if same_list && src_painted < pos {
        pos -= 1; // fixup (b): the slot was numbered against the pre-detach list
    }
    let items: &mut Vec<BmNode> = match &dstp {
        None => tree,
        Some(p) => match bm_at_mut(tree, p) {
            Some(BmNode::Group { items, .. }) => items,
            _ => {
                tree.push(node); // never lose the row we detached
                return Err("target group vanished".to_string());
            }
        },
    };
    let raw = bm_raw_slot(items, pos); // never exceeds items.len() by construction
    items.insert(raw, node);
    Ok(())
}

/* tab-bookmark — a TAB dropped on the bookmarks pane: a NEW file item at an
   exact PAINTED slot, the drop vocabulary bm_drag_in_tree speaks (parent None
   = top level, `pos` a painted slot among parent's children, translated by
   bm_raw_slot so an Opaque sibling never shifts the landing by one). Unlike
   bm_add_in (the group menu, which DUPLICATES per recon-bmactive F3), a drag
   of a note that is already bookmarked anywhere in the tree is REFUSED: the
   gesture means "remember this tab", and a second identical row adds nothing.
   The Err returns before bm_apply writes, so the refusal is byte-level. */
fn bm_add_at_in(tree: &mut Vec<BmNode>, parent: Option<usize>, pos: usize, name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("no note to bookmark".to_string());
    }
    let mut have = Vec::new();
    bm_names(tree, &mut have);
    if have.iter().any(|n| n == name) {
        return Err("already bookmarked".to_string());
    }
    let items: &mut Vec<BmNode> = match parent {
        None => tree,
        Some(g) => {
            let p = bm_path_of(tree, g).ok_or("no such group")?;
            match bm_at_mut(tree, &p) {
                Some(BmNode::Group { items, .. }) => items,
                _ => return Err("target row is not a group".to_string()),
            }
        }
    };
    let raw = bm_raw_slot(items, pos); // past the end = append, opaques included
    items.insert(raw, BmNode::file(name));
    Ok(())
}

/* issue #31 — a VIEW bookmark: the item the UI built for a tab ({"type":"graph","options",
   "local"?} for a graph, {"type":"file","path"} for a canvas / plugin file / note) as ONE
   node, through the one parser so it is exactly what a read of the same bytes gives. Keys
   come out in stock's order (type, ctime, title, then the rest as sent); the ctime is
   minted here. A graph always carries a title (stock D1: "Untitled Graph" when none typed);
   anything the model would carry as Opaque is refused — the pane could not paint it. */
/// #250 (audit F-3 B): a graph bookmark's `options` / `local` keep only the
/// graph option keys (graph.json's own: GRAPH_NUM_KEYS, GRAPH_BOOL_KEYS,
/// scale, search, colorGroups; plus the local graph's depth / link toggles,
/// and the local graph's `file`). The UI builds `options` from the whole
/// graph_settings() object, so without this any foreign key in graph.json
/// would be copied into bookmarks.json, a file that leaves with the next sync.
const BM_GRAPH_LOCAL_KEYS: [&str; 4] = ["localJumps", "localBacklinks", "localForelinks", "localInterlinks"];
fn bm_graph_keep(k: &str, v: &serde_json::Value) -> serde_json::Value {
    let known = |x: &str| {
        GRAPH_NUM_KEYS.contains(&x) || GRAPH_BOOL_KEYS.contains(&x) || BM_GRAPH_LOCAL_KEYS.contains(&x) || matches!(x, "scale" | "search" | "colorGroups")
    };
    let keep = |o: &serde_json::Map<String, serde_json::Value>, file: bool| {
        serde_json::Value::Object(o.iter().filter(|(x, _)| known(x) || (file && *x == "file")).map(|(x, y)| (x.clone(), y.clone())).collect())
    };
    match (k, v) {
        ("options", serde_json::Value::Object(o)) => keep(o, false),
        ("local", serde_json::Value::Object(o)) => keep(o, true),
        _ => v.clone(),
    }
}

fn bm_view_node(item: &serde_json::Value, title: Option<&str>) -> Result<BmNode, String> {
    use serde_json::{Map, Value};
    let o = item.as_object().ok_or("a bookmark item is an object")?;
    let ty = o.get("type").and_then(Value::as_str).unwrap_or("");
    if ty != "graph" && ty != "file" {
        return Err(format!("cannot bookmark a {ty:?} item"));
    }
    let mut m = Map::new();
    m.insert("type".into(), Value::String(ty.into()));
    if let Some(c) = BmExtra::now().ctime {
        m.insert("ctime".into(), Value::Number(c));
    }
    let typed = title.filter(|t| !t.is_empty()).map(str::to_string);
    let t = typed.or_else(|| o.get("title").and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_string));
    match (ty, t) {
        ("graph", t) => {
            m.insert("title".into(), Value::String(t.unwrap_or_else(|| BM_GRAPH_TITLE.to_string())));
        }
        (_, Some(t)) => {
            m.insert("title".into(), Value::String(t));
        }
        _ => {}
    }
    for (k, v) in o {
        if !matches!(k.as_str(), "type" | "ctime" | "title") {
            m.insert(k.clone(), if ty == "graph" { bm_graph_keep(k, v) } else { v.clone() });
        }
    }
    let n = bm_node_of(&Value::Object(m));
    if matches!(n, BmNode::Opaque(_) | BmNode::Group { .. }) {
        return Err("this item cannot be shown in the bookmarks pane".to_string());
    }
    Ok(n)
}

/// the vault path a node's file item names (a note -> name + ".md"), for the drag's dup refusal
fn bm_node_path(n: &BmNode) -> Option<String> {
    match n {
        BmNode::File { name, .. } => Some(format!("{name}.md")),
        BmNode::Path { path, .. } => Some(path.clone()),
        _ => None,
    }
}
fn bm_has_path(nodes: &[BmNode], p: &str) -> bool {
    nodes.iter().any(|n| match n {
        BmNode::Group { items, .. } => bm_has_path(items, p),
        _ => bm_node_path(n).as_deref() == Some(p),
    })
}

/* issue #31: the Add bookmark modal's Save for a view (bm_add_in's placement: the end of
   the top level, or the LAST child of group row `into`). */
fn bm_add_view_in(tree: &mut Vec<BmNode>, into: Option<usize>, item: &serde_json::Value, title: Option<&str>) -> Result<(), String> {
    let node = bm_view_node(item, title)?;
    match into {
        None => {
            tree.push(node);
            Ok(())
        }
        Some(ix) => {
            let p = bm_path_of(tree, ix).ok_or("no such group")?;
            match bm_at_mut(tree, &p) {
                Some(BmNode::Group { items, .. }) => {
                    items.push(node);
                    Ok(())
                }
                _ => Err("target row is not a group".to_string()),
            }
        }
    }
}

/* issue #31: a VIEW tab dropped on the pane (bm_add_at_in's slot vocabulary). A file item
   already bookmarked anywhere is refused like a note (the drag means "remember this tab");
   a graph item never is — two graph bookmarks with different settings are two views. */
fn bm_add_view_at_in(tree: &mut Vec<BmNode>, parent: Option<usize>, pos: usize, item: &serde_json::Value) -> Result<(), String> {
    let node = bm_view_node(item, None)?;
    if let Some(p) = bm_node_path(&node) {
        if bm_has_path(tree, &p) {
            return Err("already bookmarked".to_string());
        }
    }
    let items: &mut Vec<BmNode> = match parent {
        None => tree,
        Some(g) => {
            let p = bm_path_of(tree, g).ok_or("no such group")?;
            match bm_at_mut(tree, &p) {
                Some(BmNode::Group { items, .. }) => items,
                _ => return Err("target row is not a group".to_string()),
            }
        }
    };
    let raw = bm_raw_slot(items, pos);
    items.insert(raw, node);
    Ok(())
}

/* issue #118 (operator ruling 2026-11-15): a graph tab OPENED FROM a graph bookmark writes its
   parameter edits back to THAT item. The item is addressed by what the row carried when it
   was clicked — ctime + title + global/local — never by row index (a drag moves it, the
   index shifts; the item is still the same one). Exactly one match or nothing: a deleted,
   renamed or re-created bookmark refuses, and the UI stops writing back (never re-creates).
   `opts` merges into `options`, `lopts` (only stock's four local keys) into `local`, each key
   overwritten in place; every other key, the title and the position are kept. */
const BM_LG_KEYS: [&str; 4] = ["localJumps", "localBacklinks", "localForelinks", "localInterlinks"];
fn bm_graph_find(nodes: &[BmNode], ctime: Option<&serde_json::Number>, title: Option<&str>, local: bool, at: &mut Vec<usize>, hits: &mut Vec<Vec<usize>>) {
    for (i, n) in nodes.iter().enumerate() {
        at.push(i);
        match n {
            BmNode::Group { items, .. } => bm_graph_find(items, ctime, title, local, at, hits),
            BmNode::Graph { title: t, x } => {
                let is_local = x.keys.iter().any(|(k, v)| k == "local" && v.is_object());
                if x.ctime.as_ref() == ctime && t.as_deref() == title && is_local == local {
                    hits.push(at.clone());
                }
            }
            _ => {}
        }
        at.pop();
    }
}
fn bm_merge_key(x: &mut BmExtra, key: &str, patch: &serde_json::Map<String, serde_json::Value>) {
    if patch.is_empty() {
        return;
    }
    match x.keys.iter_mut().find(|(k, _)| k == key) {
        Some((_, serde_json::Value::Object(m))) => {
            for (k, v) in patch {
                m.insert(k.clone(), v.clone()); // preserve_order: an existing key keeps its slot
            }
        }
        Some((_, v)) => *v = serde_json::Value::Object(patch.clone()),
        None => x.keys.push((key.to_string(), serde_json::Value::Object(patch.clone()))),
    }
}
fn bm_graph_patch_in(
    tree: &mut Vec<BmNode>,
    ctime: Option<&serde_json::Number>,
    title: Option<&str>,
    local: bool,
    opts: &serde_json::Map<String, serde_json::Value>,
    lopts: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), String> {
    if let Some(k) = lopts.keys().find(|k| !BM_LG_KEYS.contains(&k.as_str())) {
        return Err(format!("not a local graph key: {k:?}"));
    }
    if let Some(k) = opts.keys().find(|k| BM_LG_KEYS.contains(&k.as_str())) {
        return Err(format!("{k:?} belongs in local"));
    }
    if !local && !lopts.is_empty() {
        return Err("a global graph bookmark has no local keys".to_string());
    }
    let mut hits = Vec::new();
    bm_graph_find(tree, ctime, title, local, &mut Vec::new(), &mut hits);
    if hits.len() != 1 {
        return Err("the graph bookmark is gone".to_string());
    }
    match bm_at_mut(tree, &hits[0]) {
        Some(BmNode::Graph { x, .. }) => {
            bm_merge_key(x, "options", opts);
            bm_merge_key(x, "local", lopts);
            Ok(())
        }
        _ => Err("the graph bookmark is gone".to_string()),
    }
}

/* issue #31: the canvas / plugin-file toggle (tab menu, explorer menu): OFF drops the first
   node with that path at any depth, ON appends a Path node at the top level. */
fn bm_toggle_path_in(tree: &mut Vec<BmNode>, path: &str) -> Result<(), String> {
    if bm_drop_first_path(tree, path) {
        return Ok(());
    }
    if !bm_is_file_path(path) {
        return Err("not a file path".to_string());
    }
    tree.push(BmNode::Path { path: path.to_string(), title: None, x: BmExtra::now() });
    Ok(())
}

/* R9.8 — a bookmark IS a vault-relative name, so the note that changes its
   name takes its bookmark with it. Called from move_note_in and nowhere else:
   that is the one function that knows both ends, and it is the function BOTH
   the rename path (rename_in) and the move path (the move_note command) go
   through, so a moved note keeps its bookmark by the same code that a renamed
   one does. Duplicating this into the two callers is how the two drift apart.

   Rules, each one a test in `mod tests`:
   - the entry keeps its INDEX. Order is insertion order and that is the order
     the pane paints, so a bookmark must not fall to the bottom because its
     note was renamed. Hence the rebuild-in-place rather than remove+push.
   - a note that was NOT bookmarked gains nothing, and the file is not even
     rewritten — nothing to follow means no write at all.
   - NO bookmarks file means no bookmarks: we do not materialise an empty one
     as a side effect of a rename.
   - renaming onto a name that is ALREADY bookmarked (possible: the target
     name may be a stale bookmark with no file, so the kernel does not refuse
     the rename) collapses to ONE entry, at the old entry's position.
   - best-effort by design: the note is already moved when we get here. A
     bookmarks file we cannot write is not a reason to report the rename as
     failed — that would be a lie about the note, which is the thing that
     matters. It is also why the call sits AFTER fs::rename: a rename refused
     by create_new(2) returns before this line, so the file is untouched. */
fn rename_bookmark_in(root: &Path, old: &str, new: &str) {
    if old == new {
        return;
    }
    let p = root.join(BM_FILE);
    if !p.is_file() {
        return; // no bookmarks file: nothing to follow, nothing to create
    }
    let mut tree = read_bm_tree(root);
    if !bm_rename_walk(&mut tree, old, new) {
        return; // this note was not bookmarked — do not touch the file
    }
    let _ = write_bm_tree(root, &tree);
}

/* R4X.4 (criterion 5) — IN PLACE, wherever the entry SITS: the payload of the
   matching `f` node is replaced and the node does not move, so a bookmark
   inside a group keeps its GROUP and its index within that group. Rebuilding a
   flat list here (what this function used to do) would silently flatten the
   whole tree on the next rename — exactly the bug the clause exists to forbid.
   Any OTHER entry equal to `old` or to `new`, at any depth, is dropped: that
   is the stale-bookmark collapse R9.8 already required. Returns whether the
   old name was found at all, because "not bookmarked" means NO write. */
fn bm_rename_walk(tree: &mut Vec<BmNode>, old: &str, new: &str) -> bool {
    fn walk(nodes: &mut Vec<BmNode>, old: &str, new: &str, done: &mut bool, moved: &mut bool) {
        let mut i = 0;
        while i < nodes.len() {
            let mut drop = false;
            match &mut nodes[i] {
                BmNode::File { name: n, .. } => {
                    if !*done && n == old {
                        *n = new.to_string();
                        *done = true;
                    } else if n == old || n == new {
                        drop = true;
                    }
                }
                BmNode::Group { items, .. } => walk(items, old, new, done, moved),
                // issue #31 (D2): a local-graph bookmark follows its renamed CENTRE note; every one
                // of them does (stock keeps no second rule), and none is ever dropped
                BmNode::Graph { x, .. } => {
                    let (o, n) = (format!("{old}.md"), format!("{new}.md"));
                    for (k, v) in x.keys.iter_mut() {
                        if k == "local" && v.get("file").and_then(|f| f.as_str()) == Some(o.as_str()) {
                            v["file"] = serde_json::Value::String(n.clone());
                            *moved = true;
                        }
                    }
                }
                BmNode::Opaque(_) | BmNode::Path { .. } => {} // not a name; never followed, never dropped
            }
            if drop {
                nodes.remove(i);
            } else {
                i += 1;
            }
        }
    }
    let (mut done, mut moved) = (false, false);
    walk(tree, old, new, &mut done, &mut moved);
    done || moved
}

/* issue #31 — a non-note FILE that changes its path (a canvas renamed or moved through
   canvas_io) takes its bookmarks with it, IN PLACE, every match at any depth: stock
   follows the rename (FINDINGS rename). No match = no write, as rename_bookmark_in. */
fn bm_rename_path_walk(nodes: &mut [BmNode], old: &str, new: &str) -> bool {
    let mut hit = false;
    for n in nodes.iter_mut() {
        match n {
            BmNode::Path { path, .. } if path == old => {
                *path = new.to_string();
                hit = true;
            }
            BmNode::Group { items, .. } => hit |= bm_rename_path_walk(items, old, new),
            _ => {}
        }
    }
    hit
}
fn rename_bookmark_path_in(root: &Path, old: &str, new: &str) {
    if old == new || !root.join(BM_FILE).is_file() {
        return;
    }
    let mut tree = read_bm_tree(root);
    if bm_rename_path_walk(&mut tree, old, new) {
        let _ = write_bm_tree(root, &tree); // best-effort: the file is already moved (R9.8 rationale)
    }
}

/* toggle_bookmark keeps its by-NAME signature (R9.4/R20.4): toggling ON
   appends at the TOP level, toggling OFF removes the first pre-order match AT
   WHATEVER DEPTH IT SITS — a bookmark inside a group is un-bookmarked from
   inside that group, and the group stays. */
fn bm_toggle_in(tree: &mut Vec<BmNode>, name: &str) {
    // issue #44 (PR #57 review): a PDF row's "Remove" toggles its vault PATH. A note bookmark of
    // that name still wins (unchanged behaviour); only when there is none is a Pdf node with that
    // exact path dropped — never appended as a bogus "x.pdf.md" note bookmark.
    if !bm_drop_first_name(tree, name) && !(is_pdf_target(name) && bm_drop_first_path(tree, name)) {
        tree.push(BmNode::file(name));
    }
}

fn bm_drop_first_path(nodes: &mut Vec<BmNode>, path: &str) -> bool {
    for i in 0..nodes.len() {
        if matches!(&nodes[i], BmNode::Path { path: p, .. } if p == path) {
            nodes.remove(i);
            return true;
        }
        if let BmNode::Group { items, .. } = &mut nodes[i] {
            if bm_drop_first_path(items, path) {
                return true;
            }
        }
    }
    false
}

fn bm_drop_first_name(nodes: &mut Vec<BmNode>, name: &str) -> bool {
    for i in 0..nodes.len() {
        if matches!(&nodes[i], BmNode::File { name: n, .. } if n == name) {
            nodes.remove(i);
            return true;
        }
        if let BmNode::Group { items, .. } = &mut nodes[i] {
            if bm_drop_first_name(items, name) {
                return true;
            }
        }
    }
    false
}

#[tauri::command]
fn list_bookmarks(v: State<Vault>) -> Vec<String> {
    span_timed!("list_bookmarks", cur_vault(&v).map(|r| read_bookmarks(&r)).unwrap_or_default())
}

/// the pane's own source: one painted row per entry, in file order.
#[tauri::command]
fn bookmark_rows(v: State<Vault>) -> Vec<BmRow> {
    span_timed!("bookmark_rows", cur_vault(&v).map(|r| bm_rows_of(&read_bm_tree(&r))).unwrap_or_default())
}

#[tauri::command]
fn toggle_bookmark(v: State<Vault>, name: String, pdf: Option<bool>, path: Option<bool>) -> Result<Vec<String>, String> {
    span_timed!("toggle_bookmark", {
        let root = cur_vault(&v).ok_or("no vault open")?;
        let mut tree = read_bm_tree(&root);
        // issue #44 (PR #57 review, qodo High on 340c2fb): a PDF row's Remove says so explicitly
        // (`pdf: true`) and drops ONLY the Pdf node with that path — a note bookmark of the same
        // logical name (note "x.pdf.md" = File{name:"x.pdf"}) is never touched. Every other caller
        // omits the flag and keeps the by-NAME toggle unchanged.
        if path == Some(true) {
            // issue #31: a canvas / plugin file toggles by its vault PATH (Path node, never a note name)
            bm_toggle_path_in(&mut tree, &name)?;
        } else if pdf == Some(true) {
            bm_drop_first_path(&mut tree, &name);
        } else {
            bm_toggle_in(&mut tree, &name);
        }
        write_bm_tree(&root, &tree)?;
        let mut out = Vec::new();
        bm_names(&tree, &mut out);
        Ok(out)
    })
}

/* every structural command is the same three steps — read the tree, mutate it
   BY ROW INDEX, write it through the one serializer — and each returns the new
   painted vector, so the UI repaints what the FILE says instead of its own
   guess about what its click did. */
fn bm_apply(v: &State<Vault>, f: impl FnOnce(&mut Vec<BmNode>) -> Result<(), String>) -> Result<Vec<BmRow>, String> {
    let root = cur_vault(v).ok_or("no vault open")?;
    let mut tree = read_bm_tree(&root);
    f(&mut tree)?;
    write_bm_tree(&root, &tree)?;
    Ok(bm_rows_of(&tree))
}

#[tauri::command]
fn bm_group_new(v: State<Vault>, parent: Option<usize>) -> Result<Vec<BmRow>, String> {
    span_timed!("bm_group_new", bm_apply(&v, |t| bm_group_new_in(t, parent)))
}

#[tauri::command]
fn bm_group_rename(v: State<Vault>, ix: usize, title: String) -> Result<Vec<BmRow>, String> {
    span_timed!("bm_group_rename", bm_apply(&v, |t| bm_group_rename_in(t, ix, &title)))
}

/* issue #101: the FILE row's Rename — the bookmark title, never the file (bm_title_in). */
#[tauri::command]
fn bm_title(v: State<Vault>, ix: usize, title: String) -> Result<Vec<BmRow>, String> {
    span_timed!("bm_title", bm_apply(&v, |t| bm_title_in(t, ix, &title)))
}

#[tauri::command]
fn bm_group_delete(v: State<Vault>, ix: usize) -> Result<Vec<BmRow>, String> {
    span_timed!("bm_group_delete", bm_apply(&v, |t| bm_group_delete_in(t, ix)))
}

#[tauri::command]
fn bm_move(v: State<Vault>, ix: usize, into: Option<usize>) -> Result<Vec<BmRow>, String> {
    span_timed!("bm_move", bm_apply(&v, |t| bm_move_in_tree(t, ix, into)))
}

/* bmactive: the group menu's "Bookmark the active tab..." Save (bm_add_in). */
#[tauri::command]
fn bm_add(v: State<Vault>, into: Option<usize>, name: String, title: Option<String>) -> Result<Vec<BmRow>, String> {
    span_timed!("bm_add", bm_apply(&v, |t| bm_add_in(t, into, &name, title.as_deref())))
}

/* bmdrag — the drop's commit route: same bm_apply three-step as every other
   structural command, so the pane repaints what the FILE says. A refused drop
   (own descendant) is an Err out of f() and bm_apply never reaches
   write_bm_tree: the refusal is byte-level by construction. */
#[tauri::command]
fn bm_drag(v: State<Vault>, ix: usize, parent: Option<usize>, pos: usize) -> Result<Vec<BmRow>, String> {
    span_timed!("bm_drag", bm_apply(&v, |t| bm_drag_in_tree(t, ix, parent, pos)))
}

/* tab-bookmark — a tab dropped on the bookmarks pane (bm_add_at_in). */
#[tauri::command]
fn bm_add_at(v: State<Vault>, parent: Option<usize>, pos: usize, name: String) -> Result<Vec<BmRow>, String> {
    span_timed!("bm_add_at", bm_apply(&v, |t| bm_add_at_in(t, parent, pos, &name)))
}

/* issue #31: the Add bookmark modal's Save for a graph / local graph (bm_add_view_in). */
#[tauri::command]
fn bm_add_view(v: State<Vault>, into: Option<usize>, item: serde_json::Value, title: Option<String>) -> Result<Vec<BmRow>, String> {
    span_timed!("bm_add_view", bm_apply(&v, |t| bm_add_view_in(t, into, &item, title.as_deref())))
}

/* issue #31: a graph / canvas / plugin-view tab dropped on the pane (bm_add_view_at_in). */
#[tauri::command]
fn bm_add_view_at(v: State<Vault>, parent: Option<usize>, pos: usize, item: serde_json::Value) -> Result<Vec<BmRow>, String> {
    span_timed!("bm_add_view_at", bm_apply(&v, |t| bm_add_view_at_in(t, parent, pos, &item)))
}

/* issue #118: the write-back of a bookmark-opened graph tab's edits (bm_graph_patch_in) */
#[tauri::command]
fn bm_graph_patch(
    v: State<Vault>,
    ctime: Option<serde_json::Number>,
    title: Option<String>,
    lg: bool,
    opts: serde_json::Map<String, serde_json::Value>,
    lopts: serde_json::Map<String, serde_json::Value>,
) -> Result<Vec<BmRow>, String> {
    span_timed!("bm_graph_patch", bm_apply(&v, |t| bm_graph_patch_in(t, ctime.as_ref(), title.as_deref(), lg, &opts, &lopts)))
}

/* issue #31: the row menu's Remove for a row that has no NAME to toggle (a graph item; a
   canvas / plugin-file path): THAT row's node leaves, wherever it sits. A group row is refused
   here (bm_group_delete owns it, with its subtree). */
fn bm_remove_in(tree: &mut Vec<BmNode>, ix: usize) -> Result<(), String> {
    let p = bm_path_of(tree, ix).ok_or("no such row")?;
    if matches!(bm_at(tree, &p), Some(BmNode::Group { .. })) {
        return Err("a group row is deleted with Delete".to_string());
    }
    bm_take(tree, &p).map(|_| ()).ok_or_else(|| "no such row".to_string())
}

#[tauri::command]
fn bm_remove(v: State<Vault>, ix: usize) -> Result<Vec<BmRow>, String> {
    span_timed!("bm_remove", bm_apply(&v, |t| bm_remove_in(t, ix)))
}

/* R11 watcher thread: every TICK_MS walk the vault (stat only), diff against
   the last snapshot, reconcile candidates with the Index under its lock
   (src/watcher.rs), emit `vault-changed` when anything external happened.
   The root is bound once (bind_vault); the first tick after the picker binds
   it just seeds the snapshot silently.
   Idle cost = one read_dir walk + one stat per note per tick, no reads. */
fn spawn_watcher(app: tauri::AppHandle) {
    use tauri::{Emitter, Manager};
    std::thread::spawn(move || {
        let mut prev: Option<(PathBuf, watcher::Snapshot)> = None;
        loop {
            std::thread::sleep(std::time::Duration::from_millis(watcher::TICK_MS));
            let change = watch_tick(&app.state::<Vault>(), &mut prev);
            if !change.is_empty() {
                let _ = app.emit("vault-changed", &change);
            }
        }
    });
}

/// One watcher tick, Tauri-free so cargo tests can drive it against a real
/// Vault (vaultbleed). Returns what the UI is told; `prev` is the baseline.
fn watch_tick(v: &Vault, prev: &mut Option<(PathBuf, watcher::Snapshot)>) -> watcher::Change {
    let Some(root) = cur_vault(v) else {
        *prev = None;
        return watcher::Change::default();
    };
    if !matches!(&*prev, Some((r, _)) if *r == root) {
        if let Some(s) = v.seed.lock().unwrap().take() {
            *prev = Some((root.clone(), s)); // bind's pre-index walk, not this tick's
        }
    }
    // pf-index (#474): no vault event since the last walk -> no walk (watcher.rs, THE WALK GATE).
    // The gate is asked on every tick: it watches before its first walk and drains its queue.
    if !watcher::gate_wants_walk(&root) && matches!(&*prev, Some((r, _)) if *r == root) {
        FILEHIST.ensure_open(&root, &hist_locate);
        FILEHIST.tick(&root);
        return watcher::Change::default();
    }
    let mut cur = watcher::snapshot(&root);
    let mut hist_oversized: Vec<String> = Vec::new(); // FR-STORE-33, see watcher::healed_changed
    let change = match &*prev {
        Some((r, s)) if *r == root => {
            let mut d = watcher::diff(s, &cur);
            /* THE S1 GUARD (goal/tabclose). A removal is the only
               change class that DESTROYS state the user cannot get
               back from the event: the UI closes those tabs (R11.4)
               and whatever was inside the save debounce goes with
               them. A walk that came back short produces exactly the
               same Diff as a mass delete, so a claimed removal is
               CONFIRMED before it is believed — a second walk, then an
               lstat per name still claimed gone. Both cost nothing on
               a tick that claims no removal, which is every idle
               tick. */
            if !d.removed.is_empty() {
                let claimed = d.removed.len();
                let mut c2 = watcher::snapshot(&root);
                let mut d2 = watcher::diff(s, &c2);
                let healed = watcher::heal_short_walk(&root, s, &mut c2, &mut d2);
                hist_oversized = watcher::healed_changed(s, &c2, &healed);
                if d2.removed.len() < claimed {
                    eprintln!(
                        "[tabclose] SHORT WALK REJECTED claimed={claimed} confirmed={} restat_healed={:?} kept={:?}",
                        d2.removed.len(),
                        healed,
                        d2.removed
                    );
                }
                cur = c2;
                d = d2;
            }
            let mut c = if d.added.is_empty() && d.removed.is_empty() && d.modified.is_empty() {
                watcher::Change::default()
            } else {
                vault_hook("watch_tick:pre_lock");
                let feed = agent_feed_on(); // decided before the index lock: it takes no lock under it
                let mut ix = v.index.lock().unwrap();
                let c = span_timed!("watcher_reconcile", watcher::reconcile_with(&root, &d, &mut ix, feed));
                // #289 review: an added note whose read failed is retried next tick (no log:
                // a note that stays unreadable would print on every tick)
                watcher::forget_unread(&d, &ix, &mut cur);
                c
            };
            // GHOSTS (media CVR-B-063): our own create that an outside delete
            // removed before any walk listed it is in no Diff; ask the Index.
            let ghosts = {
                let mut ix = v.index.lock().unwrap();
                watcher::sweep_ghosts(&root, &cur, &mut ix)
            };
            if !ghosts.is_empty() {
                eprintln!("[watch] GHOSTS removed={ghosts:?} (created here, deleted outside before a walk)");
                c.removed.extend(ghosts);
            }
            c
        }
        _ => watcher::Change::default(),
    };
    // File recovery (stock A8): external edits, then the deferred captures
    // whose interval has passed. NO index lock held here (lock order).
    // The store opens with the vault, not with the first note: its load prune
    // must run even when nothing is opened (FR-STORE-20, FR-TRIG-01 empty tab).
    FILEHIST.ensure_open(&root, &hist_locate);
    hist_external(&root, &change);
    for n in &hist_oversized {
        if let Some(rel) = note_rel(n) {
            FILEHIST.external(&root, &hist_locate, &rel);
        }
    }
    FILEHIST.tick(&root);
    agent_observe(&change);
    *prev = Some((root, cur));
    change
}

/* agent access provenance feed (mcp-design §11.6 / §11.9): the watcher hands its external
   note changes, with the index's text from before each one, to the agent runtime while
   access is on. Called with NO index lock held (the runtime's vault state lock is taken
   by tool calls that then write through the index). */
#[cfg(unix)]
fn agent_feed_on() -> bool {
    mcp::server::RUNTIME.get().is_some_and(|rt| rt.is_on())
}
#[cfg(not(unix))]
fn agent_feed_on() -> bool {
    false
}
#[cfg(unix)]
fn agent_observe(c: &watcher::Change) {
    if let Some(rt) = mcp::server::RUNTIME.get() {
        rt.observe(c);
    }
}
#[cfg(not(unix))]
fn agent_observe(_c: &watcher::Change) {}

/* File recovery external-edit capture: what the watcher reports as external
   (our own writes never reach a Change — reconcile drops them by content).
   A removal journals an internal tombstone (no visible row, stock A9). */
fn hist_external(root: &Path, c: &watcher::Change) {
    for n in c.added.iter().chain(&c.modified).chain(&c.removed) {
        if let Some(rel) = note_rel(n) {
            FILEHIST.external(root, &hist_locate, &rel);
        }
    }
    for (o, n) in &c.renamed {
        if let (Some(a), Some(b)) = (note_rel(o), note_rel(n)) {
            FILEHIST.renamed(root, &hist_locate, &a, &b);
        }
    }
}

/* ---------- R33 frameless window: the app draws its own frame ----------
   The window ships with `decorations: false` (tauri.conf.json), so there is no
   WM titlebar AND no WM resize border: every affordance the frame used to
   provide has to come from here, driven by #wframe / the resize handles in
   ui/. Obsidian does the same (recon: its window reports
   _NET_FRAME_EXTENTS 0,0,0,0 under openbox while showing its own strip).

   WHY WE MOVE AND RESIZE THE WINDOW OURSELVES instead of handing the gesture
   to the WM (start_dragging / start_resize_dragging, i.e.
   _NET_WM_MOVERESIZE): the gesture must also work where there is NO window
   manager at all — our Xvfb rigs have none, and an undecorated window there
   has no other way to be moved or resized. So the UI sends the anchor rect
   plus the pointer delta and we apply the resulting outer geometry. Cost: the
   window follows the cursor one frame late. Deliberate divergence, recorded
   in docs/requirements.md R33. */
// The floor our own gesture enforces. It is R22's smallest supported window
// (the fuzz phase drives the app down to 320x240 and asserts the chrome still
// fits), NOT a tauri.conf minWidth: a config minimum would make GTK refuse the
// fuzz phase's own resizes and turn an R22 census into a false failure.
const WIN_MIN_W: f64 = 320.0;
const WIN_MIN_H: f64 = 240.0;

/// The outer rect a drag in direction `dir` produces, from the rect the
/// gesture started on (`r` = x, y, w, h) and the cursor delta since then.
/// `dir`: "move", or an edge/corner as n/s/e/w ("n", "se", ...). `None` = an
/// unknown direction: a typo must be an error, never a silent no-op.
/// The edge OPPOSITE the one being dragged never moves, including when the
/// clamp bites (drag the west edge right past the minimum and x stops, it
/// does not keep walking).
fn gesture_rect(dir: &str, r: (f64, f64, f64, f64), dx: f64, dy: f64) -> Option<(f64, f64, f64, f64)> {
    let (x, y, w, h) = r;
    if dir == "move" {
        return Some(((x + dx).round(), (y + dy).round(), w, h));
    }
    let (n, s, e, we) = match dir {
        "n" => (true, false, false, false),
        "s" => (false, true, false, false),
        "e" => (false, false, true, false),
        "w" => (false, false, false, true),
        "ne" => (true, false, true, false),
        "nw" => (true, false, false, true),
        "se" => (false, true, true, false),
        "sw" => (false, true, false, true),
        _ => return None,
    };
    let (mut nx, mut ny, mut nw, mut nh) = (x, y, w, h);
    if e {
        nw = w + dx;
    }
    if we {
        nw = w - dx;
        nx = x + dx;
    }
    if s {
        nh = h + dy;
    }
    if n {
        nh = h - dy;
        ny = y + dy;
    }
    if nw < WIN_MIN_W {
        nw = WIN_MIN_W;
        if we {
            nx = x + w - WIN_MIN_W;
        }
    }
    if nh < WIN_MIN_H {
        nh = WIN_MIN_H;
        if n {
            ny = y + h - WIN_MIN_H;
        }
    }
    Some((nx.round(), ny.round(), nw.round(), nh.round()))
}

#[derive(serde::Serialize)]
struct WinRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    max: bool,
    dec: bool,
    /// #439: fullscreen / tiled (GDK window state) and "the screen is composited" — the three
    /// facts besides `max` that decide whether ui/main.js wcApply may round the corners
    full: bool,
    tiled: bool,
    comp: bool,
}

/// The window's OUTER geometry in logical px, plus the two facts the frame UI
/// needs: maximised, and decorated (`dec: false` is the whole point of R33 —
/// it is also the config-level oracle for the WM-less displays, where no
/// screenshot can tell a decorated window from an undecorated one).
/// #439: plus fullscreen / tiled / composited (win_state) for the window-corners setting —
/// carried HERE rather than in a new command (one IPC per resize, the command surface unchanged).
/// `reshape: true` (ui/main.js wcPaint, only when the corners just turned round live) also
/// re-creates the window's surface (win_reshape) so the corners' old opaque pixels are dropped.
#[tauri::command]
fn win_rect(win: tauri::Window, reshape: Option<bool>) -> Result<WinRect, String> {
    if reshape == Some(true) {
        win_reshape(&win);
    }
    let r = win_rect_base(&win)?;
    let (max, full, tiled, comp) = win_state(&win);
    Ok(WinRect { max: r.max || max, full, tiled, comp, ..r })
}

/* #439 window corners: a LIVE square -> round switch (Edgy -> Round, leaving fullscreen /
   maximized) left the corners opaque until the window's size next changed, while a window that
   starts Round is transparent there (box run wcbr10: the clip-path is computed, the corner pixels
   keep the old opaque paint; after a resize they are transparent). The paint target keeps
   what the square frame drew where the new frame draws nothing; a size change re-creates it.
   So: grow the window by one pixel and give it back 150 ms later (one WM round trip each; the
   extra row shows for 150 ms, once per switch). Main thread (GTK); fire and forget. */
#[cfg(target_os = "linux")]
fn win_reshape(win: &tauri::Window) {
    let w2 = win.clone();
    let _ = win.run_on_main_thread(move || {
        use gtk::prelude::GtkWindowExt;
        let Ok(gw) = w2.gtk_window() else { return };
        let (w, h) = gw.size();
        if w < 2 || h < 2 {
            return;
        }
        gw.resize(w, h + 1);
        gdk::glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || gw.resize(w, h));
    });
}

#[cfg(not(target_os = "linux"))]
fn win_reshape(_win: &tauri::Window) {}

fn win_rect_base(win: &tauri::Window) -> Result<WinRect, String> {
    let sf = win.scale_factor().map_err(|e| e.to_string())?;
    let p = win.outer_position().map_err(|e| e.to_string())?.to_logical::<f64>(sf);
    let s = win.outer_size().map_err(|e| e.to_string())?.to_logical::<f64>(sf);
    Ok(WinRect {
        x: p.x,
        y: p.y,
        w: s.width,
        h: s.height,
        max: win.is_maximized().map_err(|e| e.to_string())?,
        dec: win.is_decorated().map_err(|e| e.to_string())?,
        full: false,
        tiled: false,
        comp: false,
    })
}

/* #439 window corners: (maximized, fullscreen, tiled, composited) read LIVE off GDK — the window
   state the WM last told GDK (_NET_WM_STATE / xdg_toplevel states: a WM-side maximise, Super+arrow
   tiling, a fullscreen request all land here, unlike the app's own wfMax) and
   gdk_screen_is_composited (a compositing manager owns _NET_WM_CM_S<n>; Wayland: always). GDK is
   main-thread only: posted like live_rect (inline when already on the main thread), 2 s bound,
   anything unreadable = all false = square corners (the safe picture). */
#[cfg(target_os = "linux")]
fn win_state(win: &tauri::Window) -> (bool, bool, bool, bool) {
    let (tx, rx) = std::sync::mpsc::channel();
    let w2 = win.clone();
    if win
        .run_on_main_thread(move || {
            let r = (|| {
                use gdk::glib::prelude::ObjectExt;
                use gdk::prelude::*;
                use gtk::prelude::WidgetExt;
                let gw = w2.gtk_window().ok()?;
                let comp = gw.screen().is_some_and(|s| s.is_composited());
                let st = gw
                    .property::<Option<gdk::Window>>("window")
                    .map(|g| g.state())
                    .unwrap_or_else(gdk::WindowState::empty);
                // GDK_WINDOW_STATE_TILED (1<<8, 3.10) and the per-edge TOP/RIGHT/BOTTOM/LEFT_TILED
                // (1<<9, 1<<11, 1<<13, 1<<15, 3.22: what GNOME's half-screen tiling sets) by value,
                // so no gdk-rs version feature is needed for the per-edge names
                const TILED_ANY: u32 = (1 << 8) | (1 << 9) | (1 << 11) | (1 << 13) | (1 << 15);
                let tiled = st.bits() & TILED_ANY != 0;
                Some((
                    st.contains(gdk::WindowState::MAXIMIZED),
                    st.contains(gdk::WindowState::FULLSCREEN),
                    tiled,
                    comp,
                ))
            })();
            let _ = tx.send(r);
        })
        .is_err()
    {
        return (false, false, false, false);
    }
    let r = rx.recv_timeout(std::time::Duration::from_secs(2)).ok().flatten();
    let r = r.unwrap_or((false, false, false, false));
    let full = r.1 || win.is_fullscreen().unwrap_or(false);
    (r.0, full, r.2, r.3)
}

/// macOS / Windows round their windows natively: the setting is Linux-only (settings.rs), so the
/// state is never composited here and ui/main.js never adds html.os-wround
#[cfg(not(target_os = "linux"))]
fn win_state(win: &tauri::Window) -> (bool, bool, bool, bool) {
    (false, win.is_fullscreen().unwrap_or(false), false, false)
}

/// The rect a switch hands the new window. tao caches the OUTER rect from
/// GdkWindow::frame_extents at each configure event; a configure that lands
/// while the window is not yet mapped stores frame_extents = 1x1@0,0 and, if
/// no later configure comes, that sticks (measured on the box: switch #5 of the
/// vaultbleed phase, a switch-started window, rect=1x1@0,0). The INNER rect
/// comes from the configure event itself and is always real. This app's window
/// is undecorated (R33: outer == inner), so the inner rect is exact here; for a
/// decorated window it is off by the frame, still far better than 1x1.
///
/// vbgeom: BOTH caches can be poisoned, and the inner one is not "always real".
/// openbox manages a window by reparenting it into a NEW frame created at
/// 1x1@0,0 and only then sizing and placing that frame; GDK turns a
/// ConfigureNotify into root coordinates with a live XTranslateCoordinates and
/// tao reads frame_extents live at that moment. A configure handled inside that
/// gap caches outer 1x1@0,0 AND inner @0,0; when the placement keeps the
/// position the client asked for, openbox sends no synthetic ConfigureNotify, so
/// nothing ever corrects it (release gate 835dff70: "outer rect 1x1@0,0 is not a
/// window; using the inner rect 1000x760@0,0" -> the child opened at 0,0). So
/// the rect is read LIVE from the X server first (live_rect) — by switch time
/// the frame is long placed — and the caches are only the fallback.
fn switch_rect(win: &tauri::Window) -> Result<WinRect, String> {
    let r = win_rect_base(win)?;
    if let Some((x, y, w, h)) = live_rect(win) {
        if spawn::plausible_size(w, h) {
            if (x, y, w, h) != (r.x, r.y, r.w, r.h) {
                eprintln!("[vaultwin] switch: live rect {w}x{h}@{x},{y} (cached outer {}x{}@{},{})", r.w, r.h, r.x, r.y);
            }
            return Ok(WinRect { x, y, w, h, ..r });
        }
    }
    if spawn::plausible_size(r.w, r.h) {
        return Ok(r);
    }
    let sf = win.scale_factor().map_err(|e| e.to_string())?;
    let p = win.inner_position().map_err(|e| e.to_string())?.to_logical::<f64>(sf);
    let s = win.inner_size().map_err(|e| e.to_string())?.to_logical::<f64>(sf);
    eprintln!("[vaultwin] switch: outer rect {}x{}@{},{} is not a window; using the inner rect {}x{}@{},{}", r.w, r.h, r.x, r.y, s.width, s.height, p.x, p.y);
    Ok(WinRect { x: p.x, y: p.y, w: s.width, h: s.height, ..r })
}

/// vbgeom: the window's outer rect in logical px, asked of the X server NOW
/// (gdk_window_get_frame_extents queries the frame chain live; GDK divides by
/// its window scale, which is tauri's scale factor). GDK is main-thread only and
/// the switch runs on an async worker, so the read is posted to the main thread
/// and awaited; None (no GdkWindow, main thread busy past 2 s) -> the caller
/// falls back to tao's cached rects.
#[cfg(target_os = "linux")]
fn live_rect(win: &tauri::Window) -> Option<(f64, f64, f64, f64)> {
    let (tx, rx) = std::sync::mpsc::channel();
    let w2 = win.clone();
    win.run_on_main_thread(move || {
        let r = (|| {
            use gdk::glib::prelude::ObjectExt;
            use gdk::prelude::*;
            let gw = w2.gtk_window().ok()?;
            let gdkw = gw.property::<Option<gdk::Window>>("window")?;
            let f = gdkw.frame_extents();
            Some((f.x() as f64, f.y() as f64, f.width() as f64, f.height() as f64))
        })();
        let _ = tx.send(r);
    })
    .ok()?;
    rx.recv_timeout(std::time::Duration::from_secs(2)).ok().flatten()
}

#[cfg(not(target_os = "linux"))]
fn live_rect(_win: &tauri::Window) -> Option<(f64, f64, f64, f64)> {
    None
}

/// Apply one step of a move/resize gesture. The UI sends the ANCHOR rect
/// (win_rect at pointerdown) and the cumulative delta, so the geometry is
/// absolute at every step and a dropped event cannot make the window drift.
/// TABCLOSE INSTRUMENTATION — the one place a tab removal cannot lie.
///
/// The operator reported "when I'm editing a note, it randomly closes". There
/// was no way to answer WHY from any artifact: the census is a title that only
/// carries the CURRENT state, and a tab that is gone leaves nothing behind. So
/// every path that removes a tab (ui/main.js dropTab / closeTab /
/// collapseGroup / enterVault) calls this, and the line lands in the app log
/// (`$OUT/app-*.log` under the smoke rig, stderr for a real user) where a
/// reviewer can grep it long after the window is closed.
///
/// `cause` is CLOSED, exactly four values — an unknown one is an error, never a
/// silent pass-through, because "some other path removed it" is precisely the
/// diagnosis that was missing:
///   user-close       the user asked: close glyph, ctrl+w, middle click, the
///                    delete dialog's own tidy-up
///   external-delete  the watcher saw the file vanish from the vault
///   external-rename  the watcher paired the vanished file with a new name
///   pane-collapse    the group went with its last tab (R6.5)
/// `dirty` and `flushed` are the F-class half: a removal with dirty=1
/// flushed=0 IS the data loss, stated in the log at the moment it happens.
#[tauri::command]
fn tab_removed(
    cause: String,
    note: String,
    dirty: bool,
    flushed: bool,
    preserved: bool,
    via: String,
    seq: u32,
    tabs_left: usize,
    groups: usize,
) -> Result<(), String> {
    if !TAB_REMOVAL_CAUSES.contains(&cause.as_str()) {
        // Loud, and still logged: a caller that invents a cause is a bug in the
        // instrumentation, and swallowing it would rebuild the blind spot.
        eprintln!("[tabgone] BAD-CAUSE cause={cause} note={note} seq={seq}");
        return Err(format!("unknown tab-removal cause: {cause}"));
    }
    eprintln!(
        "[tabgone] seq={seq} cause={cause} note={note} dirty={} flushed={} preserved={} via={via} tabs_left={tabs_left} groups={groups}",
        u8::from(dirty),
        u8::from(flushed),
        u8::from(preserved)
    );
    Ok(())
}

/// The closed set, shared by the command above and the UI (ui/main.js keeps the
/// same four strings in TAB_CAUSES; a test in this file pins them together so
/// the two lists cannot drift apart unnoticed).
const TAB_REMOVAL_CAUSES: [&str; 5] =
    ["user-close", "external-delete", "external-rename", "pane-collapse", "plugin-detach"]; // vaultbleed: session-replace died with the in-process vault switch

#[tauri::command]
fn win_gesture(
    win: tauri::Window,
    proto: tauri::State<'_, DragProto>,
    dir: String,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    dx: f64,
    dy: f64,
) -> Result<(), String> {
    // THE ONE PLACE A GESTURE CANNOT LIE. The census ([wfg:]/[wfl:]) is published
    // through the window TITLE, and a title that stops updating looks exactly like a
    // gesture that never happened — an iteration was spent on that ambiguity, with
    // four resizes landing pixel-perfect while the census still showed the previous
    // one. This line is written by the process that actually moves the window.
    // #444: never resize a maximized / fullscreen window (the page hides its grips then; this is the
    // native backstop for a press that raced the state change). Its own line, so [win_gesture] stays the
    // witness of a gesture that WAS applied.
    if resize_refused(&win, &dir) {
        return Ok(());
    }
    eprintln!("[win_gesture] dir={dir} anchor={x},{y},{w}x{h} d={dx},{dy}");
    let (nx, ny, nw, nh) =
        gesture_rect(&dir, (x, y, w, h), dx, dy).ok_or_else(|| format!("unknown gesture direction: {dir}"))?;
    if nw != w || nh != h {
        win.set_size(tauri::LogicalSize::new(nw, nh)).map_err(|e| e.to_string())?;
    }
    if nx != x || ny != y {
        win.set_position(tauri::LogicalPosition::new(nx, ny)).map_err(|e| e.to_string())?;
    }
    // ---- R33.6b THE MEASUREMENT THAT CHOOSES THE PATH (see drag_path) --------
    // Everything above is unchanged, on purpose: the geometry path runs FIRST and
    // in full, so a session that honours it behaves exactly as it does today and
    // phase panedrag passes for the reason it passes now. What follows only LOOKS.
    //
    // Why not at the first step: set_position on X11 is a request, and the reply
    // (ConfigureNotify) arrives later — reading back immediately would call a
    // healthy WM a liar and hand the press over on the one desktop where our
    // arithmetic is exact (openbox, E1). So the verdict waits for a gesture that
    // has been asking for a real displacement for a real amount of time, and asks
    // the only question that cannot be faked: did the window leave the anchor?
    if (nx != x || ny != y) && win_gesture_should_probe(&proto) {
        let settle = std::time::Duration::from_millis(250);
        let mut st = proto.pos.lock().map_err(|e| e.to_string())?;
        match st.anchor {
            // a different anchor = a different gesture: restart the clock.
            Some(a) if a == (x, y) => {}
            _ => {
                st.anchor = Some((x, y));
                st.t0 = Some(std::time::Instant::now());
            }
        }
        let old_enough = st.t0.map(|t| t.elapsed() >= settle).unwrap_or(false);
        // 8 px: below that a WM's own snapping could legitimately eat the delta,
        // and a verdict off a 1 px request would be noise.
        if old_enough && dx.abs().max(dy.abs()) >= 8.0 {
            let sf = win.scale_factor().map_err(|e| e.to_string())?;
            let p = win.outer_position().map_err(|e| e.to_string())?.to_logical::<f64>(sf);
            let moved = (p.x - x).abs().max((p.y - y).abs()) >= 3.0;
            st.honoured = Some(moved);
            drop(st); // start_dragging re-enters nothing, but never hold a lock across it
            eprintln!(
                "[win_drag] position probe: anchor={x},{y} requested={nx},{ny} actual={},{} honoured={moved}",
                p.x, p.y
            );
            if !moved {
                // The press is STILL DOWN — this is the same gesture. Handing over
                // now rescues the very first drag of the session instead of making
                // the user drag twice; every later press takes the "wm"/"wayland"
                // branch in wfBegin without any of this running again.
                eprintln!("[win_drag] the session ignores client positioning — handing this press over mid-gesture");
                hand_over(&win, &dir)?;
            }
        }
    }
    Ok(())
}

/// Is the empirical probe worth running at all? Only where a verdict could
/// CHANGE the path: an X11 display, a WM that advertises the move protocol, and
/// no verdict yet. On the WM-less rigs this is false at boot and stays false, so
/// the gate's gesture path runs exactly the code it ran before R33.6b.
fn win_gesture_should_probe(proto: &tauri::State<'_, DragProto>) -> bool {
    proto.x11 && proto.moveresize && proto.pos.lock().map(|p| p.honoured.is_none()).unwrap_or(false)
}

/* ---------- R33.6b TWO-PATH DRAG: who is allowed to move this window? -------
   MEASURED, not assumed — docs/recon-hdrdrag/README.md carries the transcripts:
     E1  X11 + openbox 3.6.1 on Xvfb :118: our anchor+delta client-set geometry
         SURVIVES exactly (no snap, no frame offset, no late revert). R33.6's
         suspicion that a real WM "fights" us is FALSE there.
     E2  a Wayland session with the app as an XWAYLAND client (sway 1.9 /
         Xwayland 23.2.6): our whole path runs — win_gesture 0->2->4, four
         [win_gesture] lines in the app log — and the window moves 0 px. The
         control settles it: an external `xdotool windowmove` is ignored too,
         while the compositor's own `move position` works. The compositor owns
         the position, so NO X11-side position request is honoured, ever.
     E3  no WM at all (every Xvfb gate rig): our path works and is the ONLY
         mechanism that can — there is nobody to hand the press to.
   So the fix is not arithmetic, it is WHO MOVES THE WINDOW, chosen per session.

   THE TEST IS POSITIVE AND ABOUT THE LIVE SESSION, never a platform string:
   `gdk_x11_screen_supports_net_wm_hint(_NET_WM_MOVERESIZE)` asks the running
   root window's `_NET_SUPPORTED` (behind a live `_NET_SUPPORTING_WM_CHECK`),
   i.e. "is there a window manager here, right now, that implements the move
   protocol?" — openbox YES, sway's XWayland YES, the WM-less rig NO. A display
   that does not downcast to an X11 display is a native Wayland display, where a
   client cannot position itself at all and `start_dragging` (xdg_toplevel.move)
   is the only mechanism that exists.
   WHEN THE DETECTION IS WRONG, each direction: a false "wm" hands the press to
   a WM that ignores _NET_WM_MOVERESIZE -> the window does not move (no drift,
   no damage, and the [wfp:] census token says which path was taken); a false
   "none" falls back to today's geometry path, which is correct wherever the
   client may position itself and a 0 px no-op where it may not — exactly the
   bug being fixed, never worse than it. The startup half is probed ONCE on the
   GTK main thread: a WM started mid-session keeps the old answer until restart,
   which is stated here because it is real and is the reason [wfp:] is published.
   AND THE RULE ITSELF WAS MEASURED WRONG ONCE, WHICH IS WHY IT IS THIS SHAPE.
   The first cut handed the press over whenever a WM advertised the protocol.
   Under openbox that SHIPS A REGRESSION: docs/recon-hdrdrag/B-ALT.log drives
   five consecutive header drags and gets MOVED, DEAD, MOVED, DEAD, MOVED — the
   WM's move loop takes an X pointer grab, the webview never sees the release,
   and every other press is swallowed. E1 says our own geometry path is EXACT
   there. So "a move protocol exists" is NOT a reason to hand over; "this window
   cannot position itself" is. Those two are the same thing only on Wayland.
   THE DISCRIMINATOR IS THEREFORE EMPIRICAL, and it is the most positive test
   available: request a position, then look at where the window actually IS.
   A session that honours client positioning (X11, WM or not) keeps today's
   anchor+delta path byte-for-byte; a session that drops the request on the floor
   (XWayland under a compositor) is detected BY THAT and the press is handed over
   — mid-gesture the first time, at press time thereafter. */
fn drag_path(is_x11: bool, moveresize_advertised: bool, position_honoured: Option<bool>) -> &'static str {
    match (is_x11, moveresize_advertised, position_honoured) {
        // not an X11 display => native Wayland: a client cannot position itself at
        // all, so there is nothing to measure and no second path to choose from.
        (false, _, _) => "wayland",
        // an X server where no WM advertises the move protocol: the app's own
        // absolute geometry is the only thing that CAN move this window (E3, every
        // Xvfb gate rig). This arm is the belt on the braces — even a wrong
        // empirical verdict cannot take the gate off its measured path.
        (true, false, _) => "none",
        // MEASURED: a position request was issued and the window did not move.
        // Someone else owns the position; hand the press to them (E2).
        (true, true, Some(false)) => "wm",
        // honoured, or not yet measured: the path this repo has evidence for.
        (true, true, _) => "none",
    }
}

/// What this session lets us do, probed once at setup + refined by measurement.
struct DragProto {
    /// is the live GdkDisplay an X11 one (a real X server OR XWayland)?
    x11: bool,
    /// does a WM advertise `_NET_WM_MOVERESIZE` on the root window right now?
    moveresize: bool,
    /// the empirical half — `Some(false)` once a move request has been measured
    /// to do nothing. Written by win_gesture, read by win_move_proto.
    pos: Mutex<PosProbe>,
}

/// State for the one measurement that decides the path (see win_gesture).
#[derive(Default)]
struct PosProbe {
    /// the anchor of the gesture currently being watched — a new anchor is a new
    /// gesture, which is how the probe knows to restart its clock.
    anchor: Option<(f64, f64)>,
    /// when that gesture's first step was applied.
    t0: Option<std::time::Instant>,
    /// None = not measured yet; Some(true) = the window moved when asked.
    honoured: Option<bool>,
}

/* #144 toggle 7 (security.rs JIT_OFF_ENV has the why): apply the latched effective JIT value
   to this process's env BEFORE the first webview (the web process inherits it, JSC reads it
   at its start). Runs in main() right after security::boot(), single-threaded like
   present_dmabuf_scope's set_var. The only env reader of toggle 7. */
fn sec_jit_env(jit: bool) {
    let (set, rm) = security::jit_plan(jit, std::env::var_os(security::JIT_MARK).is_some());
    for (k, v) in set {
        std::env::set_var(k, v);
    }
    for k in rm {
        std::env::remove_var(k);
    }
    eprintln!("{}", security::jit_log(jit));
}

/* #79 (E3, scoped): WebKitGTK's DMA-BUF renderer is kept ON (WebKit's default) everywhere except an X11
   display with NO compositing manager (no owner of _NET_WM_CM_S<n>; gdk_screen_is_composited reads exactly
   that). There the box measured the bug: the Excalidraw canvas is painted in the page but the window keeps
   the old frame until the next event (develop 23/60 opens). UI-side redraws (E1/E1b/E1c) and page-side
   trailing frames (E2/E2b) did not bring it to 0, so only on that display the renderer falls back to WebKit's
   non-DMA-BUF path. Wayland (always composited) and composited X11 keep DMA-BUF. An explicit
   WEBKIT_DISABLE_DMABUF_RENDERER (any value, also =0) is the user's choice and is never overridden.
   Runs before Tauri creates the first webview (WebKit reads the variable then; the web process inherits it). */
#[cfg(target_os = "linux")]
fn present_dmabuf_scope() {
    use gdk::prelude::*;
    const VAR: &str = "WEBKIT_DISABLE_DMABUF_RENDERER";
    if std::env::var_os(VAR).is_some() || gtk::init().is_err() {
        return;
    }
    let Some(display) = gdk::Display::default() else { return };
    let screen = display.default_screen();
    if screen.downcast_ref::<gdkx11::X11Screen>().is_none() || screen.is_composited() {
        return; // Wayland, or X11 with a compositor: DMA-BUF on
    }
    eprintln!("[present] #79: X11 without a compositing manager -> {VAR}=1 for this window (DMA-BUF stays on elsewhere)");
    std::env::set_var(VAR, "1");
}

#[cfg(target_os = "linux")]
fn probe_drag_proto() -> DragProto {
    use gdk::prelude::*;
    let Some(display) = gdk::Display::default() else {
        // no GdkDisplay at all: nothing to hand a press to.
        return DragProto { x11: true, moveresize: false, pos: Mutex::new(PosProbe::default()) };
    };
    // The downcast IS the session test: GDK hands back a GdkX11Screen on a real
    // X server AND under XWayland, and a GdkWaylandScreen on a native Wayland
    // session — the live object the app is drawing on, not $XDG_SESSION_TYPE,
    // which is a login-time string a launcher can set to anything.
    match display.default_screen().downcast::<gdkx11::X11Screen>() {
        // gdk_x11_screen_supports_net_wm_hint re-reads `_NET_SUPPORTED` off the
        // root window behind a live `_NET_SUPPORTING_WM_CHECK`, so this is "is a
        // WM running here NOW and does it implement the move protocol", not "was
        // one running when someone built this".
        Ok(xs) => DragProto {
            x11: true,
            moveresize: xs.supports_net_wm_hint(&gdk::Atom::intern("_NET_WM_MOVERESIZE")),
            pos: Mutex::new(PosProbe::default()),
        },
        Err(_) => DragProto { x11: false, moveresize: false, pos: Mutex::new(PosProbe::default()) },
    }
}

#[cfg(not(target_os = "linux"))]
fn probe_drag_proto() -> DragProto {
    // Nothing is measured off this platform, so claim nothing: the geometry path
    // is the one this repo has evidence for.
    DragProto { x11: true, moveresize: false, pos: Mutex::new(PosProbe::default()) }
}

/// Which mechanism will move this window — "wm" | "wayland" | "none".
/// Read-only; the UI caches it and publishes it as the `[wfp:]` census token, so
/// a test never has to infer the path from whether the window moved. It is
/// re-read after each drag because the empirical half can flip it mid-session.
#[tauri::command]
fn win_move_proto(proto: tauri::State<'_, DragProto>) -> String {
    let honoured = proto.pos.lock().map(|p| p.honoured).unwrap_or(None);
    drag_path_here(drag_path(proto.x11, proto.moveresize, honoured)).to_string()
}

/// macOS port: AppKit owns the window move (NSWindow performWindowDragWithEvent behind
/// tauri's start_dragging), so every press is handed over: "wm".
/// Windows: the same. start_dragging hands the press to the system's own move loop
/// (WM_NCLBUTTONDOWN on the caption), which is what gives Aero Snap, Snap Layouts and
/// drag-to-top-maximises; moving the window ourselves (the "none" path, what the Linux
/// probe's defaults pick off Linux) works but offers none of them. Nothing is measured
/// there: a top-level window is always moved by the system.
/// Elsewhere (Linux) the measured path.
fn drag_path_here(measured: &'static str) -> &'static str {
    if cfg!(any(target_os = "macos", windows)) {
        "wm"
    } else {
        measured
    }
}

/// #444: a RESIZE gesture is meaningless on a maximized or fullscreen window (it has no free edge;
/// stock shows no resize cursor there). Pure, so the rule is unit-tested; a "move" is never blocked.
fn resize_blocked(dir: &str, max: bool, full: bool) -> bool {
    dir != "move" && (max || full)
}

/// #444: the native backstop of ui/main.js wrzPaint/wfBegin — true (and logged as
/// `[win_resize] refused`) when `dir` would resize a maximized / fullscreen window.
fn resize_refused(win: &tauri::Window, dir: &str) -> bool {
    let (max, full) = (win.is_maximized().unwrap_or(false), win.is_fullscreen().unwrap_or(false));
    if !resize_blocked(dir, max, full) {
        return false;
    }
    eprintln!("[win_resize] refused dir={dir} max={max} full={full} (#444)");
    true
}

/// winedge: give the press to the WM/compositor — a "move", or a resize from the edge/corner
/// `dir` (the same n/s/e/w names as gesture_rect). Resizes take the SAME path as moves: where
/// the window cannot position itself (native Wayland, XWayland), our own geometry can only
/// grow it to the right and down, so every zone that moves the top or left edge was dead.
/// tauri 2.13 does not re-export ResizeDirection; its Deserialize is the public way to build one.
fn hand_over(win: &tauri::Window, dir: &str) -> Result<(), String> {
    let edge = match dir {
        "move" => return win.start_dragging().map_err(|e| e.to_string()),
        "n" => "North",
        "s" => "South",
        "e" => "East",
        "w" => "West",
        "ne" => "NorthEast",
        "nw" => "NorthWest",
        "se" => "SouthEast",
        "sw" => "SouthWest",
        _ => return Err(format!("unknown gesture direction: {dir}")),
    };
    let edge = serde_json::from_value(serde_json::Value::from(edge)).map_err(|e| e.to_string())?;
    win.start_resize_dragging(edge).map_err(|e| e.to_string())
}

/// R33.6b: hand the press to the WM/compositor when this session will not let the
/// window position itself. Returns the path actually taken, so the UI can log it
/// and a smoke phase can assert on it; "none" means the caller must run today's
/// anchor+delta gesture.
///
/// TIMED, under its own name, and it is NOT the same case as win_minimize /
/// win_toggle_max / win_rect (all declared out of scope in
/// scripts/perf-coverage.sh because the WM owns the time and a screenshot phase
/// is the only honest clock for it). This command sits at the START of a user
/// gesture: the user has the button down and is already moving the mouse, so
/// every millisecond spent here is latency the user feels as a window that does
/// not follow the pointer yet. What the span measures is OURS, not the WM's —
/// take the PosProbe mutex (contended with win_gesture, which writes it from the
/// motion stream), decide the path, and dispatch. `start_dragging()` posts
/// _NET_WM_MOVERESIZE and returns; the WM's own move loop happens afterwards and
/// is not inside this region. If this ever crosses the ceiling the cause is a
/// lock we hold or a round trip we added, both of which are this app's to fix,
/// and an op that emits no span renders as fast BY BEING ABSENT.
#[tauri::command]
fn win_drag_start(win: tauri::Window, proto: tauri::State<'_, DragProto>, dir: String) -> Result<String, String> {
    // the path the gesture actually took, lifted out of the timed region so the
    // span carries it: "wm" and "none" are different code paths with different
    // costs, and a span that cannot tell them apart is a number without a unit.
    let mut taken = "none";
    span_timed!(
        "win_drag_start",
        {
            let honoured = proto.pos.lock().map(|p| p.honoured).unwrap_or(None);
            let p = drag_path_here(drag_path(proto.x11, proto.moveresize, honoured));
            taken = p;
            // #444: a maximized / fullscreen window is never handed to the WM for a RESIZE
            // (start_resize_dragging); a move is unchanged. The PATH is still returned as
            // measured: the page stores it (wfProto), so a refusal must not rewrite it.
            let refused = p != "none" && resize_refused(&win, &dir);
            // Written by the process that actually asks, for the same reason
            // win_gesture logs: a title census that stops updating looks exactly
            // like a handover that never happened.
            if !refused {
                eprintln!("[win_drag] proto={p} dir={dir} handover={}", p != "none");
            }
            // no `?` inside the timed region on purpose: an early return would
            // jump over the measurement, so the FAILING handover — the slow one
            // worth seeing — would be the one case that emits no span.
            if p != "none" && !refused {
                let r = hand_over(&win, &dir).map(|()| p.to_string());
                if r.is_ok() {
                    drag_release_guard(&win);
                }
                r
            } else {
                Ok(p.to_string())
            }
        },
        serde_json::json!({"path": taken})
    )
}

/// #71 "when dragging window not working all of the time" — on native Wayland
/// EVERY OTHER header drag was dead (wldrag, native sway: A=ynynynynyn; stock
/// Obsidian on the same rig: 10/10).
///
/// MECHANISM. ui/main.js wfBegin hands the press over: win_drag_start ->
/// start_dragging -> tao begin_move_drag -> xdg_toplevel.move. The compositor's
/// move grab owns the pointer from then on and CONSUMES the button release, so
/// the webview never gets a release for a press it already delivered to the page.
/// WebCore keeps that pointer "pressed" (PointerCaptureController pointerIsPressed,
/// set by mousedown, cleared ONLY by mouseup). The next real press is then a second
/// press of an already-pressed pointer, which the Pointer Events chord rule turns
/// into a pointermove (buttons=1), not a pointerdown — ui/main.js never sees the
/// press, wfBegin never runs, the window does not move. That press's release IS
/// delivered (no grab is active), un-sticking the pointer, so the drag after it
/// works: the alternation. Measured in the [wfd:dn,up,..,mvb] census: after 15
/// drags dn=8 up=7 — every dead drag produced a pointerup with no pointerdown.
/// (GDK's own event state is clean: stripping BUTTON1_MASK from the next press,
/// 822212f, changed nothing — the stale bit lives in the web process.)
///
/// FIX. Give the webview the release the compositor ate: right after a
/// successful handover, synthesize a button-1 release at the pointer's position
/// on the WebKitWebView (widget.event -> WebKit's own release handler -> WebCore
/// mouseup), which clears the pressed state before any later press arrives. It is
/// a GTK widget event only — the compositor never sees it, its move grab is
/// untouched. The page sees one pointerup for the handed-over press (wfEnd is a
/// no-op without a gesture). Only sessions that hand over (wm / wayland) reach
/// this; the X11 "none" path is untouched.
#[cfg(target_os = "linux")]
fn drag_release_guard(win: &tauri::Window) {
    let w2 = win.clone();
    let _ = win.run_on_main_thread(move || {
        use gtk::glib::translate::{ToGlibPtr, ToGlibPtrMut};
        use gtk::prelude::*;
        thread_local! { static WV: std::cell::RefCell<Option<gtk::Widget>> = const { std::cell::RefCell::new(None) }; }
        fn find(w: &gtk::Widget) -> Option<gtk::Widget> {
            if w.type_().name() == "WebKitWebView" {
                return Some(w.clone());
            }
            let c = w.downcast_ref::<gtk::Container>()?;
            c.children().iter().find_map(find)
        }
        let wv = WV.with(|c| {
            let mut c = c.borrow_mut();
            if c.is_none() {
                *c = w2.gtk_window().ok().and_then(|g| find(g.upcast_ref::<gtk::Widget>()));
            }
            c.clone()
        });
        let Some(wv) = wv else {
            eprintln!("[win_drag] release-guard: no WebKitWebView under the window");
            return;
        };
        let Some(gw) = wv.window() else {
            eprintln!("[win_drag] release-guard: webview not realized");
            return;
        };
        let Some(dev) = gw.display().default_seat().and_then(|s| s.pointer()) else {
            eprintln!("[win_drag] release-guard: no seat pointer");
            return;
        };
        let (_, x, y, _) = gw.device_position(&dev);
        let (rx, ry) = gw.root_coords(x, y);
        let mut ev = gdk::Event::new(gdk::EventType::ButtonRelease);
        ev.set_device(Some(&dev));
        {
            let p: *mut gdk::ffi::GdkEvent = ev.to_glib_none_mut().0;
            // SAFETY: gdk_event_new(GDK_BUTTON_RELEASE) allocated a GdkEventButton;
            // every field written is a plain member of it, and `window` takes a
            // full reference that gdk_event_free drops with the event.
            unsafe {
                let b = p as *mut gdk::ffi::GdkEventButton;
                (*b).window = gw.to_glib_full();
                (*b).send_event = 1;
                (*b).time = 0; // GDK_CURRENT_TIME
                (*b).x = x as f64;
                (*b).y = y as f64;
                (*b).x_root = rx as f64;
                (*b).y_root = ry as f64;
                (*b).state = gdk::ffi::GDK_BUTTON1_MASK as _;
                (*b).button = 1;
            }
        }
        let handled = wv.event(&ev);
        eprintln!("[win_drag] release-guard: synthetic release at {x},{y} handled={handled}");
    });
}

#[cfg(not(target_os = "linux"))]
fn drag_release_guard(_win: &tauri::Window) {}

#[tauri::command]
fn win_minimize(win: tauri::Window) -> Result<(), String> {
    win.minimize().map_err(|e| e.to_string())
}

/// maximise <-> restore; returns the state it left the window in
#[tauri::command]
fn win_toggle_max(win: tauri::Window) -> Result<bool, String> {
    let m = win.is_maximized().map_err(|e| e.to_string())?;
    if m {
        win.unmaximize().map_err(|e| e.to_string())?;
    } else {
        win.maximize().map_err(|e| e.to_string())?;
    }
    Ok(!m)
}

/// F1: closing the window is the app's own affordance, not the WM's — with
/// decorations off there is no frame button, and on a bare X server there is
/// no WM to ask. `close()` runs the normal close path (window events fire).
#[tauri::command]
fn win_close(win: tauri::Window) -> Result<(), String> {
    win.close().map_err(|e| e.to_string())
}

/* ---------- tab-dataloss: QUIT FLUSHES (window close + SIGTERM) -------------
   Root cause (progress.md): the editor's last <=250 ms of typing (<= 2 s in a
   burst) lives in the webview's debounce timer, and nothing ran it on a quit —
   the close button destroyed the window and SIGTERM took its default
   disposition with the timer still armed. Now both paths ASK the webview:
     1. CloseRequested (the frameless close button -> win_close, Alt+F4, a WM
        close) is prevented and SIGTERM is caught;
     2. the UI gets QUIT_EVENT, flushes every group, awaits every write still
        in flight (a tab close a moment earlier), then calls `quit_ready`;
     3. `quit_ready` exits. BOUNDED: QUIT_GRACE after the request the process
        exits anyway, so a wedged webview never makes the app unkillable, and a
        second SIGTERM exits at once (the usual "TERM twice = I mean it").
   Armed only once the UI has its listener up (`quit_arm`): a window whose page
   never loaded (boot failure) closes and dies exactly as before. kill -9 / OOM
   / power cut still lose the unflushed tail — that is what R28.3's
   write-while-running rule is for; this covers the COMMON quit. */
const QUIT_EVENT: &str = "app-quit";
const QUIT_GRACE: std::time::Duration = std::time::Duration::from_secs(5);
static QUIT_ARMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static QUIT_ASKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static QUIT_T0: OnceLock<std::time::Instant> = OnceLock::new();
/// write end of the SIGTERM self-pipe (-1 = no handler installed)
#[cfg(unix)]
static TERM_FD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

#[derive(Debug, PartialEq, Eq)]
enum QuitStep {
    /// the UI cannot flush (not armed): today's behaviour, no wait
    Now,
    /// first request: ask the UI, start the grace timer
    Ask,
    /// a request while the UI is already flushing: window -> ignore, TERM -> exit now
    Repeat,
}
fn quit_step(armed: bool, already_asked: bool) -> QuitStep {
    match (armed, already_asked) {
        (false, _) => QuitStep::Now,
        (true, false) => QuitStep::Ask,
        (true, true) => QuitStep::Repeat,
    }
}

/// SIGTERM back to its default disposition and re-raised: the exit status a
/// TERM'd process has always had
#[cfg(unix)]
fn term_default() -> ! {
    // not a signal handler (the self-pipe thread / quit_request): File recovery's pending
    // captures are stored before the default TERM ends the process (FR-STORE-16)
    FILEHIST.flush_all();
    unsafe {
        libc::signal(libc::SIGTERM, libc::SIG_DFL);
        libc::raise(libc::SIGTERM);
    }
    std::process::exit(143)
}

/// Windows has no SIGTERM to re-raise: the status a TERM'd process has on unix, as a plain exit
#[cfg(windows)]
fn term_default() -> ! {
    std::process::exit(143)
}

/// -> true when the caller must let the close proceed (not armed)
fn quit_request(app: &tauri::AppHandle, why: &str) -> bool {
    use std::sync::atomic::Ordering::SeqCst;
    use tauri::Emitter;
    let armed = QUIT_ARMED.load(SeqCst);
    let asked = if armed { QUIT_ASKED.swap(true, SeqCst) } else { false };
    match quit_step(armed, asked) {
        QuitStep::Now => {
            eprintln!("[quit] {why}: UI not armed, no flush to wait for");
            if why == "SIGTERM" {
                term_default();
            }
            true
        }
        QuitStep::Repeat => {
            if why == "SIGTERM" {
                eprintln!("[quit] second SIGTERM while flushing: exiting now");
                term_default();
            }
            eprintln!("[quit] {why} while flushing: already quitting");
            false
        }
        QuitStep::Ask => {
            let _ = QUIT_T0.set(std::time::Instant::now());
            eprintln!("[quit] {why}: asking the UI to flush (grace {QUIT_GRACE:?})");
            let _ = app.emit(QUIT_EVENT, why);
            let h = app.clone();
            std::thread::spawn(move || {
                std::thread::sleep(QUIT_GRACE);
                eprintln!("[quit] UI did not report flushed within {QUIT_GRACE:?}: exiting anyway");
                h.exit(0);
            });
            false
        }
    }
}

/// macOS port: the app menu's predefined Quit is NSApp terminate:, which tao turns into a final
/// exit (no CloseRequested, no preventable ExitRequested): the editor's debounced tail would be
/// lost. Swap it for our own "Quit Opensidian" (Cmd+Q) that goes through quit_request.
#[cfg(target_os = "macos")]
const MAC_QUIT: &str = "os-quit";
#[cfg(target_os = "macos")]
fn mac_menu(app: &tauri::AppHandle) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem, MenuItemKind, PredefinedMenuItem, Submenu};
    // the macOS-facing name is "Opensidian" (bundle.macOS.bundleName: the menu bar, Dock, About);
    // productName stays "opensidian" for the binary and the Linux packages
    const NAME: &str = "Opensidian";
    let menu = Menu::default(app)?;
    if let Some(MenuItemKind::Submenu(old)) = menu.items()?.into_iter().next() {
        let quit = MenuItem::with_id(app, MAC_QUIT, format!("Quit {NAME}"), true, Some("CmdOrCtrl+Q"))?;
        let appm = Submenu::with_items(
            app,
            NAME,
            true,
            &[
                &PredefinedMenuItem::about(app, Some(&format!("About {NAME}")), None)?,
                &PredefinedMenuItem::separator(app)?,
                &PredefinedMenuItem::services(app, None)?,
                &PredefinedMenuItem::separator(app)?,
                &PredefinedMenuItem::hide(app, Some(&format!("Hide {NAME}")))?,
                &PredefinedMenuItem::hide_others(app, None)?,
                &PredefinedMenuItem::show_all(app, None)?,
                &PredefinedMenuItem::separator(app)?,
                &quit,
            ],
        )?;
        menu.remove(&old)?;
        menu.insert(&appm, 0)?;
    }
    app.set_menu(menu)?;
    Ok(())
}

/// CloseRequested (close button -> win_close, Alt+F4, a WM close): held while the UI flushes
fn quit_event(w: &tauri::Window, e: &tauri::WindowEvent) {
    use tauri::Manager;
    if let tauri::WindowEvent::CloseRequested { api, .. } = e {
        if !quit_request(w.app_handle(), "window close") {
            api.prevent_close();
        }
    }
}

/// the UI's listener is up: from now on a quit waits for its flush
#[tauri::command]
fn quit_arm() {
    QUIT_ARMED.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// every group flushed and every write in flight settled: exit
#[tauri::command]
fn quit_ready(app: tauri::AppHandle, dirty: Option<u32>) {
    let ms = QUIT_T0.get().map(|t| t.elapsed().as_millis()).unwrap_or(0);
    eprintln!("[quit] flushed in {ms}ms dirty={}; exiting", dirty.unwrap_or(0));
    // the UI's last saves are on disk now: File recovery stores its pending captures (FR-TRIG-21)
    FILEHIST.flush_all();
    app.exit(0);
}

#[cfg(unix)]
extern "C" fn on_term(_: libc::c_int) {
    // async-signal-safe: one write(2) to the self-pipe, nothing else
    let fd = TERM_FD.load(std::sync::atomic::Ordering::SeqCst);
    if fd >= 0 {
        let b = 1u8;
        unsafe { libc::write(fd, &b as *const u8 as *const libc::c_void, 1) };
    }
}

/// SIGTERM -> self-pipe -> a plain thread -> quit_request. The handler itself
/// only writes one byte; a caught disposition resets to default across exec, so
/// processes we spawn (desk_proc) keep the stock SIGTERM.
#[cfg(unix)]
fn install_term(app: tauri::AppHandle) {
    let mut fds = [0 as libc::c_int; 2];
    #[cfg(target_os = "linux")]
    let failed = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0;
    // no pipe2 on macOS: pipe, then FD_CLOEXEC on both ends (single-threaded at this point)
    #[cfg(not(target_os = "linux"))]
    let failed = unsafe {
        libc::pipe(fds.as_mut_ptr()) != 0
            || libc::fcntl(fds[0], libc::F_SETFD, libc::FD_CLOEXEC) != 0
            || libc::fcntl(fds[1], libc::F_SETFD, libc::FD_CLOEXEC) != 0
    };
    if failed {
        eprintln!("[quit] SIGTERM flush unavailable: pipe2 failed");
        return;
    }
    TERM_FD.store(fds[1], std::sync::atomic::Ordering::SeqCst);
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = on_term as extern "C" fn(libc::c_int) as usize;
        sa.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut sa.sa_mask);
        if libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut()) != 0 {
            eprintln!("[quit] SIGTERM flush unavailable: sigaction failed");
            return;
        }
    }
    let rd = fds[0];
    std::thread::spawn(move || loop {
        let mut b = 0u8;
        let n = unsafe { libc::read(rd, &mut b as *mut u8 as *mut libc::c_void, 1) };
        if n == 1 {
            quit_request(&app, "SIGTERM");
        } else if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        } else {
            return;
        }
    });
}

/// Windows: no SIGTERM; the window close (CloseRequested) is the quit path that flushes
#[cfg(windows)]
fn install_term(_app: tauri::AppHandle) {}

/* ---------- R36 INTERFACE ZOOM (operator, 2026-09-14: "interface wide zoom,
   not only text") ----------------------------------------------------------
   Ctrl+= / Ctrl+- / Ctrl+0, and the three palette commands behind them.
   The scale is applied by exactly ONE call — tauri `Webview::set_zoom` ->
   wry-0.55.1 `WebView::zoom` -> `webkit_web_view_set_zoom_level` — which
   scales the CSS PIXEL for the whole page. The window is frameless (R33), so
   everything the user can see is inside that webview: ribbon, sidebar, tab
   bar, icons and text move together, by construction, because they are all
   measured in the unit that changed.
   NOT a CSS font-size/rem scale. That moves the text and leaves every fixed-px
   chrome dimension (sidebar width, ribbon width, tab height) where it was —
   the text-only outcome the operator explicitly rejected. It is not merely
   discouraged here: negative control N1 in docs/negctl-zoom/ implements it,
   and `scripts/smoke.sh fast zoom` measures three NON-TEXT boundaries, so N1
   is RED.

   EVERY CONSTANT BELOW FOLLOWS OBSIDIAN'S OBSERVABLE ZOOM, BLACK-BOX, NOT
   CHOSEN (the recon-zoom notes and drive script hold the method):
     STEP   one press = HALF an Electron zoom level, factor 1.2^level —
            not 10%, not 20%.
     CEILING +6 presses = level +3.0; further presses change nothing.
     FLOOR  -5 presses = level -2.5; further presses change nothing. The
            range is ASYMMETRIC on purpose, matching Obsidian.
     RESET  Ctrl+0 after the ceiling returned the screen to a frame that is
            PIXEL-IDENTICAL to the baseline (diff 0), so reset means the
            original value, not "some neutral value" (negative control N3). */
/// Electron's zoom base — Obsidian scales by this per whole level (recon-zoom).
const ZOOM_BASE: f64 = 1.2;
/// one keypress = half a level.
const ZOOM_STEP: f64 = 0.5;
/// measured ceiling: 6 presses in, then Obsidian stops (recon-zoom/clamps.log).
const ZOOM_MAX: f64 = 3.0;
/// measured floor: 5 presses out, then Obsidian stops (same log).
const ZOOM_MIN: f64 = -2.5;

/// zoom level -> the scale factor webkit is asked for.
fn zoom_factor(level: f64) -> f64 {
    ZOOM_BASE.powf(level)
}

/// `action` -> the level it lands on, clamped to the measured range.
/// Pure on purpose: the clamp is the part that can silently be wrong, and this
/// way it is unit-testable without a webview or a display.
fn zoom_next(level: f64, action: &str) -> Option<f64> {
    let l = match action {
        "in" => level + ZOOM_STEP,
        "out" => level - ZOOM_STEP,
        "reset" => 0.0,
        _ => return None,
    };
    Some(l.clamp(ZOOM_MIN, ZOOM_MAX))
}

#[derive(serde::Serialize)]
struct ZoomOut {
    level: f64,
    factor: f64,
    /// at a clamp — the UI can say so instead of the user pressing into silence
    clamped: bool,
}

/// the current zoom level of this app run (one webview; see R36.3 in docs)
struct ZoomLevel(Mutex<f64>);

/// R36.1 the ONE zoom entry point: "in" | "out" | "reset".
/// The step, the clamps and the level->factor math live in Rust (above), so
/// the palette command, the hotkey and any future settings row cannot drift
/// apart — they all land here.
#[tauri::command]
fn zoom(webview: tauri::Webview, z: State<ZoomLevel>, action: String) -> Result<ZoomOut, String> {
    let mut cur = z.0.lock().unwrap();
    let want = zoom_next(*cur, &action).ok_or_else(|| format!("unknown zoom action: {action}"))?;
    let f = zoom_factor(want);
    webview.set_zoom(f).map_err(|e| e.to_string())?;
    let clamped = want == *cur && action != "reset";
    *cur = want;
    set_zoom_cfg(want);
    Ok(ZoomOut { level: want, factor: f, clamped })
}

/// the level this app run STARTS at — persisted (R36.4), clamped on read so a
/// hand-edited config cannot park the UI outside the range the keys can leave.
/// Returns the SAME shape as `zoom` so the frontend never re-derives
/// level->factor: the base 1.2 and the 0.5 step exist in exactly one file.
#[tauri::command]
fn zoom_get() -> ZoomOut {
    let l = read_zoom_cfg();
    // `clamped` is false even when the restored level IS a clamp: nothing was
    // pressed into anything, and the census marker `!` means "that press did
    // nothing", which is a statement about a keypress, not about a value.
    ZoomOut { level: l, factor: zoom_factor(l), clamped: false }
}

fn read_zoom_cfg() -> f64 {
    cfg_value()["zoom"].as_f64().unwrap_or(0.0).clamp(ZOOM_MIN, ZOOM_MAX)
}

fn set_zoom_cfg(level: f64) {
    cfg_set("zoom", serde_json::json!(level));
}

/* #220 Language. ~/.opensidian.json "language" = "auto" (absent = auto) or a
   locales/ code. The webview formats its own text (ui/i18n.js) from the .ftl this
   hands over; Rust-side text calls i18n::tr(ui_lang(), ..) on the same bytes. */
fn lang_setting() -> String {
    cfg_value()["language"].as_str().filter(|s| i18n::valid_setting(s)).unwrap_or(i18n::AUTO).to_string()
}

/// the language native (Rust-side) text renders in right now
#[allow(dead_code)]
fn ui_lang() -> &'static str {
    i18n::resolve(&lang_setting())
}

#[derive(serde::Serialize)]
struct I18nState {
    /// the persisted setting: "auto" or a language code
    setting: String,
    /// what LC_ALL > LC_MESSAGES > LANG of this process maps to
    system: &'static str,
    /// [code, native name] in list order
    langs: Vec<[&'static str; 2]>,
}

#[tauri::command]
fn i18n_state() -> I18nState {
    I18nState {
        setting: lang_setting(),
        system: i18n::system_lang(),
        langs: i18n::LANGS.iter().map(|l| [l.0, l.1]).collect(),
    }
}

/// the .ftl source of `lang` plus the English one (the fallback bundle)
#[tauri::command]
fn i18n_load(lang: String) -> Result<serde_json::Value, String> {
    let src = i18n::source(&lang).ok_or_else(|| format!("unknown language {lang:?}"))?;
    Ok(serde_json::json!({ "lang": lang, "ftl": src, "en": i18n::ftl("en") }))
}

#[tauri::command]
fn i18n_set(setting: String) -> Result<(), String> {
    if !i18n::valid_setting(&setting) {
        return Err(format!("unknown language {setting:?}"));
    }
    cfg_set("language", serde_json::json!(setting));
    Ok(())
}

/* #281 (startup flicker): style.css paints body DARK until main.js applyTheme() adds
   body.theme-light, and main.js is the LAST of ~45 scripts at the end of <body>, so on a
   light desktop a launch painted a dark shell first (frame timeline vs boot marks: see the
   #281 PR). This init script runs at document start, before any stylesheet or page script,
   and puts the SAME decision bootTheme() makes onto <html data-theme>: the stored choice
   when there is one, else prefers-color-scheme. style.css paints the light palette from that
   attribute until body carries its own class. `stored` is matched against a closed set
   (get_theme: "dark" | "light" | None), so no file text ever reaches the script. */
fn theme_init_js(stored: Option<&str>) -> String {
    let s = match stored {
        Some("dark") => "\"dark\"",
        Some("light") => "\"light\"",
        _ => "null",
    };
    format!(
        "(function(){{var s={s};var t=s||(window.matchMedia&&matchMedia(\"(prefers-color-scheme: dark)\").matches?\"dark\":\"light\");document.documentElement.setAttribute(\"data-theme\",t);}})();"
    )
}

/// #220: the window's i18n boot data, run before any page script (ui/i18n.js): the
/// setting, the env's language, the list, and the English + resolved .ftl sources,
/// so the first paint is already translated without an IPC round trip.
fn i18n_init_js() -> String {
    let setting = lang_setting();
    let lang = i18n::resolve(&setting);
    let v = serde_json::json!({
        "setting": setting,
        "system": i18n::system_lang(),
        "lang": lang,
        "langs": i18n::LANGS.iter().map(|l| [l.0, l.1]).collect::<Vec<_>>(),
        "en": i18n::ftl("en"),
        "ftl": i18n::source(lang),
    });
    format!("window.__OS_I18N={v};")
}

/// S1: the one origin the window may navigate to. Tauri v2 on Linux serves
/// frontendDist as `tauri://localhost` — exact scheme, exact host, no port.
/// Matching on the host alone admitted http(s)://tauri.localhost:<any port>
/// (any local server answering that name), and matching on the scheme alone
/// admitted tauri://<any host>. The image scheme is a subresource (<img src>),
/// never a navigation target, so it is not listed.
///
/// Windows (WebView2): the app origin is http://tauri.localhost, and refusing it left a blank
/// document because the first load was blocked. 06-W6-4: ONLY that scheme, the one tauri.conf.json
/// configures (no useHttpsScheme): WebView2 intercepts just http://tauri.localhost, while
/// https://tauri.localhost goes to loopback:443 (any local user's server) and Tauri would still
/// count it as a local origin (full IPC). tauri://localhost is served by nothing there (an unknown
/// scheme is an external-protocol launch), so that arm is not(windows). Elsewhere *.localhost is
/// loopback and would admit any local server answering that name on 80/443.
#[cfg(any(windows, test))]
const WIN_APP_SCHEME: &str = "http";
fn nav_allowed(u: &tauri::Url) -> bool {
    if u.port().is_some() {
        return false;
    }
    match (u.scheme(), u.host_str()) {
        #[cfg(not(windows))]
        ("tauri", Some("localhost")) => true,
        #[cfg(windows)]
        (s, Some("tauri.localhost")) if s == WIN_APP_SCHEME => true,
        _ => false,
    }
}

/// 06-W6-7: the env var WebView2 appends to the browser command line
#[cfg(any(windows, test))]
const WV2_ARGS_VAR: &str = "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS";

/// 06-W6-7: may this WebView2 argument line stand? Not when it opens a DevTools protocol
/// endpoint (`--remote-debugging-port`, `--remote-debugging-pipe`, `--remote-allow-origins`),
/// in any case or spelling of the switch prefix. HKLM policy keys are admin-set and out of reach.
#[cfg(any(windows, test))]
fn wv2_args_ok(v: &str) -> bool {
    let l = v.to_ascii_lowercase();
    !["remote-debugging", "remote-allow-origins"].iter().any(|k| l.contains(k))
}

fn main() {
    // FIRST STATEMENT IN THE PROCESS, deliberately: the warm-up window (perf.rs,
    // WARMUP_MS) is measured from here, so anything that runs before this stamp
    // would be judged against a start time it predates.
    perf::mark_start();
    // vaultbleed D: `opensidian --opensidian-spawner` is the unconfined helper a
    // confined window started (spawner.rs) — it serves fd 0 and is nothing else
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(spawner::ARG)) {
        std::process::exit(spawner::run(&LiveSpawner));
    }
    // Agent access (MCP): `opensidian --mcp` (the stdio <-> socket byte relay) and
    // `opensidian claim PATH` return HERE, before any tauri / GTK / AppKit setup: no
    // window, no Dock icon, no webview, no migration, no banner (mcp/bridge.rs)
    #[cfg(unix)]
    {
        let argv: Vec<std::ffi::OsString> = std::env::args_os().collect();
        match argv.get(1).and_then(|a| a.to_str()) {
            Some("--mcp") => std::process::exit(mcp::bridge::main_mcp(&cfg_value(), &argv[2..])),
            Some("claim") => std::process::exit(mcp::bridge::main_claim(Path::new(&user_home()), &argv[2..])),
            _ => {}
        }
    }
    // perf-console: state the rule on the console BEFORE anything can breach it.
    // ONE line, printed unconditionally (breach or not), so "unusually long" is a
    // number you can read off the console instead of a promise in a comment. It is
    // also the whole quiet-case output of the feature: healthy run = this line, no
    // warnings. The ceiling itself is pinned in perf.rs; env can only tighten it.
    eprintln!("{}", perf::slow_banner());
    // 06-W6-7: a CDP port binds loopback with no per-user ACL, so no inherited WebView2
    // browser-argument line may open one; dropped before any webview environment exists
    #[cfg(windows)]
    if std::env::var_os(WV2_ARGS_VAR).is_some_and(|v| !wv2_args_ok(&v.to_string_lossy())) {
        std::env::remove_var(WV2_ARGS_VAR);
        eprintln!("[webview2] {WV2_ARGS_VAR} asked for a remote debugging port: ignored");
    }
    // wmclass: Wayland app_id + X11 WM_CLASS instance = com.madewithtea.opensidian, set
    // BEFORE GTK starts, so GNOME groups every window under the launcher; the X11
    // class follows after gtk_init via appid::plugin() (appid.rs).
    appid::apply();
    // #79 (E3): DMA-BUF stays on, except where it is proven to drop frames — see present_dmabuf_scope.
    #[cfg(target_os = "linux")]
    present_dmabuf_scope();
    // RENAME MIGRATION (goal opensidian): old -> new table in migrate.rs —
    //   ~/.rustidian.json -> ~/.opensidian.json,
    //   <vault>/.rustidian-bookmarks -> <vault>/.opensidian-bookmarks (per vault, read_bm_tree),
    //   ~/.local/share/<rustidian id> -> ~/.local/share/<APP_ID>; and (goal app-id) every per-OS
    //   dir of the pre-0.9.9 app id -> the same dir under APP_ID (migrate::home_rows).
    // New wins; else the old is COPIED (never moved/deleted). BEFORE the first
    // cfg read (the vault list below) and before Landlock closes.
    // ENV VARS are a CLEAN rename — the old names are NOT read. Old -> new:
    //   RUSTIDIAN_LANDLOCK          -> OPENSIDIAN_LANDLOCK
    //   RUSTIDIAN_NO_LANDLOCK       -> OPENSIDIAN_NO_LANDLOCK
    //   RUSTIDIAN_OTEL              -> OPENSIDIAN_OTEL
    //   RUSTIDIAN_PERF              -> OPENSIDIAN_PERF
    //   RUSTIDIAN_SAVE_MS           -> OPENSIDIAN_SAVE_MS
    //   RUSTIDIAN_SLOW_MS           -> OPENSIDIAN_SLOW_MS
    //   RUSTIDIAN_SLOW_INJECT       -> OPENSIDIAN_SLOW_INJECT
    //   RUSTIDIAN_GRAPH_RENDERER    -> OPENSIDIAN_GRAPH_RENDERER
    //   RUSTIDIAN_GRAPH_LOSE_CTX    -> OPENSIDIAN_GRAPH_LOSE_CTX
    //   RUSTIDIAN_TYPEPROBE         -> OPENSIDIAN_TYPEPROBE
    //   RUSTIDIAN_SMOKE_CSS         -> OPENSIDIAN_SMOKE_CSS
    //   RUSTIDIAN_TEST_PARTIAL_WALK -> OPENSIDIAN_TEST_PARTIAL_WALK
    //   RUSTIDIAN_LL_ALONE          -> OPENSIDIAN_LL_ALONE (test only)
    //   RUSTIDIAN_OTELSINK_CHILD    -> OPENSIDIAN_OTELSINK_CHILD (test only)
    //   localStorage rustidian.graphRenderer -> opensidian.graphRenderer (hidden dev knob)
    migrate::run_home(&PathBuf::from(user_home()));
    // #144: latch the restart-bound Security fields (JIT, lockdown) once, before any window
    // exists and before the sandbox closes: the running process keeps these values
    let sec_cfg = cfg_value();
    let sec_boot = security::boot(&sec_cfg);
    eprintln!("[sec] boot jit={} lockdown={} lockdownClipboard={}", sec_boot.jit, sec_boot.lockdown, sec_boot.lockdown_clipboard);
    sec_jit_env(security::effective(&sec_cfg).sec.jit);
    // VAULT_DIR (probes/tests) wins; else the argv vault (vaultarg, README §2) —
    // resolved HERE, before sandbox::enforce below; else last persisted vault if
    // still a dir (R1.6)
    let env_vault = std::env::var("VAULT_DIR").ok().map(PathBuf::from);
    // item 14: a switch-started window carries the old window's rect + token
    // (spawn::Switch); it is split out here so argv_pick never sees the flag
    let (switched, args, sw_err) = spawn::take_switch(std::env::args_os().skip(1).collect());
    if let Some(e) = sw_err {
        eprintln!("opensidian: {e} — ignored, the window opens normally");
    }
    let arg_vault = argv_vault(&args, env_vault.is_some());
    let init = env_vault
        .or(arg_vault)
        .or_else(|| read_cfg().0.map(PathBuf::from).filter(|p| p.is_dir()));
    // R18.1: open the telemetry sink BEFORE the sandbox closes. Landlock filters
    // path lookups, not open descriptors, and OPENSIDIAN_OTEL routinely names a
    // file outside the write roots (the gate's $OUT). Opening it after enforce()
    // is EACCES on every span, swallowed — see perf::SINK.
    perf::open_sink();
    // landlock: OPT-IN since 2026-09-30 (operator). OPENSIDIAN_LANDLOCK=1 confines
    // the whole process tree to the vault before webkit spawns;
    // OPENSIDIAN_NO_LANDLOCK wins. Both switches are named ONCE, in sandbox.rs.
    if sandbox::landlock_enabled() {
        if let Some(p) = &init {
            // vaultbleed D: the unconfined spawner, started BEFORE the ruleset
            // closes (an exec after enforce() is confined for life)
            let helper = spawner::start();
            // #293: the answer is published (sandbox::outcome) and decides the bind below
            let o = sandbox::record(sandbox::enforce(p));
            eprintln!("{}", o.log_line());
            if let sandbox::Outcome::Partial { dropped } = o {
                eprintln!("[sandbox] partially enforced: this kernel lacks {dropped:?}");
            }
            match helper {
                // only a CONFINED window routes through it; otherwise the
                // Client drops here, the spawner reads EOF and exits
                Ok(c) if sandbox::confined_to().is_some() => spawner::install(c),
                Ok(_) => {}
                Err(e) => eprintln!("[spawner] not started ({e}) — this confined window cannot open another vault or write the config"),
            }
        }
    } else {
        eprintln!("{}", sandbox::OFF_LINE);
    }
    // R3 (item 4): the built-ins are FILES, and this is where a vault with no
    // `.obsidian/themes/` gets them — AFTER landlock, deliberately: seeding
    // writes inside the vault, so it must survive the same confinement a
    // user's own write does. If it does not, the failure is on the console and
    // in the [bseed:] census token, and the vault still opens.
    // perf-index: one walk + read at boot, so the first note_open is already warm.
    // issue #106: on a worker thread (bind_vault_boot), overlapped with the
    // webview start; every reader blocks on the index lock until it is in.
    // vaultbleed: the argv/last-vault boot binds through the SAME set-once
    // bind_vault the picker uses (seed + index build happen inside it).
    let vault = Vault { root: OnceLock::new(), index: Arc::new(Mutex::new(Index::default())), lock: OnceLock::new(), seed: Arc::new(Mutex::new(None)) };
    if let Some(p) = &init {
        // vaultbleed B: a vault already open in another process is refused —
        // no second backend, no window; the other window stays the only one.
        let restart = switched.as_ref().and_then(|s| spawn::restart_of(&s.token));
        // #293 (audit F-7): fail closed. The sandbox was asked for and is not in force => the
        // vault is NOT bound: a native dialog says why, the process exits non-zero.
        if let sandbox::BootBind::Refuse(why) = sandbox::boot_may_bind(sandbox::landlock_enabled(), sandbox::outcome()) {
            sandbox::refuse_and_exit(&why, p);
        }
        match bind_vault_boot_after(&vault, p, &vaultlock::env_lock_dir(), restart) {
            Ok(()) => {}
            Err(BindErr::Lock(e @ vaultlock::LockErr::Busy(_))) => {
                eprintln!("opensidian: {e}; not starting a second backend on it (exit {})", vaultlock::DUP_EXIT);
                std::process::exit(vaultlock::DUP_EXIT);
            }
            Err(e) => {
                eprintln!("opensidian: cannot open vault {}: {e}", p.display());
                std::process::exit(1);
            }
        }
    }
    // item 14: the window is created HIDDEN at the old window's rect (no frame
    // at the config default); switch_show/switch_ready reveal it once the UI
    // has entered the vault, SWITCH_FALLBACK reveals it if the UI never does.
    // Only a window that actually holds its vault takes part in a switch.
    let mut ctx = tauri::generate_context!();
    if let (Some(sw), Some(_)) = (switched, &init) {
        if let Some(wc) = ctx.config_mut().app.windows.first_mut() {
            wc.visible = false;
            wc.x = Some(sw.x as f64);
            wc.y = Some(sw.y as f64);
            wc.width = sw.w as f64;
            wc.height = sw.h as f64;
        }
        eprintln!("[vaultwin] switch: pid={} starts hidden at {}x{}@{},{} max={}", std::process::id(), sw.w, sw.h, sw.x, sw.y, sw.max);
        let _ = SWITCHED.set(sw);
    } else if let Some(p) = &init {
        // goal winsize: a saved record for this vault => start hidden, setup
        // places it (winsize_restore). No record => the config default, as before.
        // #281: hidden in EITHER case — the window is shown once, when the UI is in
        // (boot_reveal) or at reveal::FALLBACK (setup arms the timer), never filling in on screen.
        let rec = cfg_value()[winsize::KEY].get(winsize_key(p)).cloned();
        if let Some(wc) = ctx.config_mut().app.windows.first_mut() {
            wc.visible = false;
            BOOT_GATE.arm();
            if let Some(rec) = rec {
                let _ = WIN_REC.set((rec, (wc.width, wc.height)));
            }
        }
    }
    // cp-unrestricted: the window is built in setup (page_window), not by Tauri
    // from the config, so its pages pass through page_csp (CSP by trust state).
    let page_conf = ctx.config_mut().app.windows.first_mut().map(|wc| {
        wc.create = false;
        wc.clone()
    });
    tauri::Builder::default()
        .plugin(appid::plugin())
        .manage(vault)
        .manage(ZoomLevel(Mutex::new(read_zoom_cfg())))
        .on_menu_event(|_app, _ev| {
            // macOS port: our Quit (mac_menu) asks the UI to flush like a window close
            #[cfg(target_os = "macos")]
            if _ev.id().as_ref() == MAC_QUIT && quit_request(_app, "app quit") {
                _app.exit(0); // not armed: nothing to wait for
            }
        })
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            mac_menu(app.handle())?;
            if let Some(wc) = &page_conf {
                page_window(app.handle(), wc)?;
            }
            spawn_watcher(app.handle().clone());
            agent_sync(app.handle()); // agent access: serve the socket when it is on (mcp/server.rs)
            #[cfg(feature = "devui")]
            devui::start(app.handle().clone()); // goal devui: no-op without OPENSIDIAN_DEV_UI
            install_term(app.handle().clone()); // tab-dataloss: SIGTERM flushes, bounded
            // item 14: a switch-started window whose UI never calls switch_ready
            // is still shown (and frees the old window) after SWITCH_FALLBACK
            // #281: the vault-boot window is hidden until boot_reveal; fail open after
            // reveal::FALLBACK so a hung plugin / a stalled UI can never keep it blank
            if BOOT_GATE.armed() {
                let h = app.handle().clone();
                reveal::arm_fallback(&BOOT_GATE, reveal::FALLBACK, move |why| boot_show(&h, why));
            }
            if SWITCHED.get().is_some() {
                let h = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(SWITCH_FALLBACK);
                    if !SWITCH_DONE.load(std::sync::atomic::Ordering::SeqCst) {
                        eprintln!("[vaultwin] switch: UI did not report ready in {SWITCH_FALLBACK:?}; showing anyway");
                        use tauri::Manager;
                        let st = h.state::<Vault>();
                        switch_ready(h.clone(), st);
                    }
                });
            }
            // R33.6b: probe the LIVE session once, HERE — setup runs on the GTK
            // main thread with the display already open, and GDK may not be
            // touched from the command threads where win_drag_start runs.
            {
                use tauri::Manager;
                let proto = probe_drag_proto();
                eprintln!(
                    "[win_drag] session: x11={} _NET_WM_MOVERESIZE={} -> path {}",
                    proto.x11,
                    proto.moveresize,
                    drag_path_here(drag_path(proto.x11, proto.moveresize, None))
                );
                let wayland = !proto.x11;
                app.manage(proto);
                // goal winsize: before the first show (the window was created hidden)
                if let (None, Some((rec, default))) = (SWITCHED.get(), WIN_REC.get()) {
                    if let Some(w) = app.webview_windows().values().next() {
                        winsize_restore(w, rec, *default, wayland);
                    }
                }
            }
            // R36.4 the persisted zoom is applied HERE, before the first paint the
            // user sees, and not from JS: a webview that boots at 100% and is
            // rescaled after the UI script runs shows one frame at the wrong size
            // on every start. Obsidian persists it too, as a LEVEL
            // (recon-zoom), which also confirms one press is half a level.
            let lvl = read_zoom_cfg();
            if lvl != 0.0 {
                use tauri::Manager;
                if let Some(w) = app.webview_windows().values().next() {
                    let _ = w.set_zoom(zoom_factor(lvl));
                }
            }
            Ok(())
        })
        // R31.1 THE DROP TRANSPORT lives in xdnd.rs since #51 (page_window disables
        // Tauri's own drag-drop handler, so WindowEvent::DragDrop never fires here).
        // Proven end to end by gate phase `osdrop` (a real XDND drag, real pointer)
        // and, for the link drag Tauri's handler used to swallow, `droplink`.
        // A file drop still re-emits [paths, x, y] under ONE name the UI owns
        // (`drop-files`) and stops: every rule — source checks, name checks, the
        // cap, containment, no-overwrite — lives in `attach_drop`, reached through
        // `attach_files`. Caveat, stated because it is real: `emit` serializes to
        // JSON, so a source path whose bytes are not UTF-8 cannot be carried; such
        // a file is never attached, never half-attached; R31.10.
        .on_window_event(|w, e| {
            // #136: the hidden recorder webview is no app window (no size to keep, no quit flow);
            // an app window that is gone takes its recorder webview (and the mic) with it
            if audiorec::is_rec(w.label()) {
                return;
            }
            if let tauri::WindowEvent::Destroyed = e {
                use tauri::Manager;
                rec_close(w.app_handle(), w.label());
            }
            winsize_event(w, e); // goal winsize: track + save on close (not the drop)
            quit_event(w, e); // tab-dataloss: a close waits (bounded) for the UI flush
        })
        // S1: the window is the app, never a browser — every navigation off the
        // app origin (remote http(s), javascript:, file:, ...) is denied here.
        // Config-created windows have no builder hook; an inline plugin's
        // on_navigation applies to every webview of the app.
        .plugin(
            tauri::plugin::Builder::<tauri::Wry, ()>::new("navguard")
                .on_navigation(|_, u| nav_allowed(u))
                .build(),
        )
        // R29: image bytes reach the webview on our own scheme, so the
        // containment rule is a function we can unit-test (img_path_in) rather
        // than a runtime scope config. Out-of-vault targets get a bodiless 404 —
        // the renderer paints R29.4's "could not be found" banner either way, so
        // an escape is indistinguishable from a typo (R29.5).
        //
        // pdfembed: the SAME scheme carries PDF pages as PNG
        // (`<path>.pdf?page=N&w=PX`, pdf.rs). Asynchronous so a page render runs
        // on the one pdf-render worker, never on this (the UI) thread; images
        // still answer inline exactly as before.
        .register_asynchronous_uri_scheme_protocol(IMG_SCHEME, |ctx, req, responder| {
            use tauri::Manager;
            // #144 toggle 4: off = a bodiless 403 for every vault image and PDF page,
            // before the vault is resolved or the pdf worker queued (nothing is decoded)
            if let Err(why) = media_allowed(IMG_SCHEME) {
                eprintln!("[sec] refused {IMG_SCHEME}:{}: {why}", req.uri().path());
                return responder.respond(tauri::http::Response::builder().status(403).body(Vec::new()).expect("img 403"));
            }
            let root = cur_vault(&ctx.app_handle().state::<Vault>());
            let target = req.uri().path().trim_start_matches('/').to_string();
            if is_pdf_target(&target) {
                let not_found = || tauri::http::Response::builder().status(404).body(Vec::new()).expect("pdf 404");
                let q = pdf::parse_query(req.uri().query());
                let p = root.as_deref().and_then(|r| pdf_open_in(r, &target));
                let (Some((page, w)), Some(p)) = (q, p) else {
                    return responder.respond(not_found());
                };
                return pdf::queue_render_file(p, page, w, Box::new(move |png| {
                    responder.respond(match png {
                        Some(b) => tauri::http::Response::builder()
                            .status(200)
                            .header("Content-Type", "image/png")
                            .header("X-Content-Type-Options", "nosniff")
                            .header("Cache-Control", "no-store")
                            .body(b.to_vec())
                            .expect("pdf png response"),
                        None => not_found(),
                    })
                }));
            }
            let res = match root.as_deref().and_then(|r| serve_image(r, &target)) {
                Some((mime, body)) => {
                    // an SVG is a document format: inert even if opened as one (img_headers)
                    let mut b = tauri::http::Response::builder().status(200);
                    for (k, v) in img_headers(mime) {
                        b = b.header(k, v);
                    }
                    b.body(body)
                }
                None => tauri::http::Response::builder().status(404).body(Vec::new()),
            }
            .expect("img response");
            responder.respond(res)
        })
        // plugin-loader (recon M1): community plugin main.js, CJS-wrapped and
        // confined by plugins::serve (rules 1-5 in plugins.rs). Every refusal is
        // a bodiless 403 — restricted mode, not enabled, escape attempt alike.
        .register_uri_scheme_protocol(plugins::SCHEME, |ctx, req| {
            use tauri::Manager;
            let root = cur_vault(&ctx.app_handle().state::<Vault>());
            // #251: ONE config read for the trust flag and the pins; the folder identity keys the pins
            let cfg = cfg_value();
            let trusted = root.as_deref().is_some_and(|r| plugins::is_trusted(&cfg, r));
            let vid = root.as_deref().and_then(|r| plugins::trust_key(r).id);
            let b = tauri::http::Response::builder();
            let served = plugins::serve_pinned(root.as_deref(), req.uri().path(), trusted, &cfg, vid.as_deref());
            // #144 toggles 8 + 9: community code is about to enter this page's realm — tainted
            // until the next HTML page (page_csp clears it); set BEFORE the body leaves
            if matches!(served, plugins::Served::Js(_)) && !security::REALM_PLUGIN.swap(true, std::sync::atomic::Ordering::SeqCst) {
                eprintln!("[sec] realm has community code ({})", req.uri().path());
            }
            match served {
                plugins::Served::Js(body) => b
                    .status(200)
                    .header("Content-Type", "text/javascript; charset=utf-8")
                    .header("X-Content-Type-Options", "nosniff")
                    .header("Cache-Control", "no-store")
                    .body(body),
                plugins::Served::Missing => b.status(404).body(Vec::new()),
                plugins::Served::Refused(why) => {
                    eprintln!("[plugin] refused {}: {why}", req.uri().path());
                    b.status(403).body(Vec::new())
                }
            }
            .expect("plugin response")
            .map(std::borrow::Cow::Owned)
        })
        .invoke_handler(tauri::generate_handler![
            list_notes, list_images, canvas_io, excal_io, excal_net_get, excal_net_set, canvas_attach, paste_image, audio_token, audio_rec_start, audio_rec_go, audio_rec_log, audio_rec_started, audio_rec_data, audio_rec_stop, read_note, write_note, create_note, render, render_blocks, block_lines, render_view, highlight_blocks, graph, graph_local, graph_view, vault_get, pick_vault,
            create_vault, create_vault_dir, open_vault_window, switch_show, switch_ready, boot_reveal, boot_progress, boot_notice, home_dir, pick_folder, list_dirs, list_folders, create_dir, backlinks, search,
            list_bookmarks, toggle_bookmark, bookmark_rows, bm_group_new, bm_group_rename, bm_title, bm_group_delete, bm_move, bm_add, bm_drag, bm_add_at, bm_add_view, bm_add_view_at, bm_remove, bm_graph_patch, recent_vaults, rename_note, media_rename, media_read, move_note, update_links, move_file, tree_extra_files, delete_note, filehist_opened, qs_files, filehist_files, filehist_versions, filehist_read, filehist_diff, filehist_restore, filehist_clear, link_consent, set_link_consent, strict_line_breaks, set_strict_line_breaks, qs_new_name, readable_line_length, graph_settings, set_graph_settings, tags, tag_counts, props_index, props_mode, props_notes, props_types, set_prop_type, set_props_mode,
            get_sidebar_w, set_sidebar_w, log_spans, graph_renderer_pref, type_probe, nob_probe, psg_probe, vb_probe, smoke_css,
            read_workspace, write_workspace, wsm_list, wsm_get, wsm_op,
            outline, outgoing, backlinks_ctx, unlinked_mentions, link_mention, get_rside_tab, set_rside_tab, vault_id, ls_get, ls_set, get_theme, set_theme,
            snippets_scan, snippets_enabled, snippet_css, set_snippet_enabled,
            plugins_state, plugins_set, plugins_pin_ack, plugin_io, plugin_vfs, desk_proc_spawn, spawn_allow_list, spawn_allow_revoke, security_get, security_set, security_restart, agent_get, agent_set, agent_token_show, agent_revoke, agent_activity, security_mic_set, security_dev_set, desk_proc_read, desk_proc_write, desk_proc_end, desk_proc_kill,
            desk_net_listen, desk_net_accept, desk_net_close, desk_sock_read, desk_sock_write, desk_sock_end, desk_sock_destroy,
            desk_http_request, desk_shell,
            plugin_store::store_list, plugin_store::store_detail, plugin_store::store_install, plugin_store::store_uninstall,
            updates::update_check,
            themes_scan, theme_css, get_css_theme, set_css_theme, theme_seed_report, vault_css_watch,
            get_quickfont, set_quickfont, get_fonts, set_font, font_families,
            get_hotkeys, set_hotkeys, open_external, save_debounce_ms, attach_files, attach_typed, clip::clip_text, clip::clip_has_text, clip::clip_set_text, mdtable::table_op,
            win_rect, win_gesture, win_move_proto, win_drag_start, win_minimize, win_toggle_max, win_close, quit_arm, quit_ready,
            tab_removed, insert_datetime,
            zoom, zoom_get, i18n_state, i18n_load, i18n_set, pdf_info,
            // cp-secrets
            secrets::secrets_op,
            settings::settings_model
        ])
        .build(ctx)
        .expect("tauri build")
        .run(|_app, _ev| {
            // #275: the launched app's Dock image = the gray-tile icon (tauri's cfg(dev) Ready
            // hook has just set it to the bare window logo; see macos::dock_icon)
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Ready = &_ev {
                if !macos::dock_icon(macos::DOCK_ICON_PNG) {
                    eprintln!("[dock] gray-tile Dock icon not set");
                }
            }
            // macOS port: the app menu's Quit (Cmd+Q) is NSApp terminate:, which closes no window —
            // CloseRequested never fires, so without this the debounced tail of the typing is lost.
            // A USER exit (code None) asks the UI to flush exactly like a window close; quit_ready's
            // own app.exit(0) (code Some) and the grace exit pass through.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::ExitRequested { code: None, api, .. } = &_ev {
                if !quit_request(_app, "app quit") {
                    api.prevent_exit();
                }
            }
            // 098 file history (FR-TRIG-21 / FR-STORE-16, DEVIATE-SAFER): every orderly exit
            // (quit_ready after the UI flush, the grace exit, an unarmed close) ends here — the
            // history captures still deferred by the snapshot interval are stored now, after
            // the UI's last writes, instead of dying with the process.
            if let tauri::RunEvent::Exit = &_ev {
                #[cfg(unix)]
                if let Some(rt) = mcp::server::RUNTIME.get() {
                    rt.flush_state(); // an agent state save paced for later is written now
                }
                let n = FILEHIST.flush();
                if n > 0 {
                    eprintln!("[history] exit: {n} deferred capture(s) stored");
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows: a PDF card's frame fills the card instead of following its width, or the
    /// 15 px WebView2 scrollbar makes it loop between two sizes (the card flickers). The
    /// rule is added only where navigator.platform says Win: Linux keeps its layout.
    #[test]
    fn windows_pdf_card_fills_the_card_and_only_there() {
        let js = include_str!("../../ui/plugins/canvas-files.js");
        let rule = "(/Win/.test(navigator.platform) ? \".canvas-node-container > .canvas-file-pdf { height: 100% !important }\\n\" : \"\")";
        assert!(js.contains(rule), "the Windows-only PDF card rule is missing");
        assert_eq!(js.matches(".canvas-file-pdf { height: 100% !important }").count(), 1, "only the Windows branch sets it");
    }

    /* CC1 (PR #42 round 12, CodeAnt): the trust key is canonicalize(vault root) — a path lookup
       that stands still on a stalled FUSE/NFS vault. Whatever runs while the lifecycle lock is
       held (the trust recheck under it in desk_net::listen_trusted_via and desk_proc::shell_open,
       the tail of desk_proc_spawn and of plugins_set's write after `lifecycle()`) must not do it,
       or that mount holds up every trust-OFF, kill_all, close_all and spawn. The commands take a
       tauri State and open native dialogs, so this reads their source: (a) desk_net_listen and
       desk_shell compute the key before the call that takes the lock, and the closure handed to
       it only compares keys (is_trusted_key); (b) desk_proc_spawn and plugins_set do no lookup
       from their last `lifecycle()` to the end of the command. Comments are not code. */
    #[test]
    fn cc1_no_trust_key_path_lookup_under_the_lifecycle_lock() {
        let src = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs")).unwrap();
        let code = |l: &str| -> String {
            let t = l.trim_start();
            if t.starts_with("//") || t.starts_with("/*") || t.starts_with('*') {
                return String::new();
            }
            match l.find(" // ") { Some(i) => l[..i].to_string(), None => l.to_string() }
        };
        let body = |name: &str| -> Vec<String> {
            let lines: Vec<&str> = src.lines().collect();
            let head = format!("fn {name}(");
            let i = lines.iter().position(|l| l.contains(&head) && !l.trim_start().starts_with("//")).unwrap_or_else(|| panic!("no fn {name}"));
            let j = i + lines[i..].iter().position(|l| *l == "}").unwrap_or_else(|| panic!("fn {name} unterminated"));
            lines[i..=j].iter().map(|l| code(l)).collect()
        };
        const LOOKUP: [&str; 3] = ["plugins::is_trusted(", "trust_key(", "canonicalize"];
        let looks_up = |l: &str| LOOKUP.iter().find(|p| l.contains(*p)).copied();
        // (a) the lock is taken inside the callee; the closure runs under it
        for (name, call) in [("desk_net_listen", "desk_net::listen_trusted("), ("desk_shell", "desk_proc::shell_open(")] {
            let b = body(name);
            let k = b.iter().position(|l| l.contains("let key = plugins::trust_key(&root);")).unwrap_or_else(|| panic!("{name}: the trust key is not computed up front"));
            let c = b.iter().position(|l| l.contains(call)).unwrap_or_else(|| panic!("{name}: no {call}"));
            assert!(k < c, "{name}: the trust key is computed after {call} (under the lock it takes)");
            assert!(b.iter().any(|l| l.contains("|| plugins::is_trusted_key(&cfg_value(), &key)")), "{name}: the trust closure does not compare the precomputed key");
            for l in b.iter().filter(|l| l.contains("||")) {
                assert!(looks_up(l).is_none(), "{name}: a closure does a path lookup ({:?}): {}", looks_up(l), l.trim());
            }
        }
        // (b) the lock is taken in the command itself: nothing after it looks a path up
        for name in ["desk_proc_spawn", "plugins_set"] {
            let b = body(name);
            let at = b.iter().rposition(|l| l.contains("desk_proc::lifecycle()")).unwrap_or_else(|| panic!("{name}: takes no lifecycle lock"));
            for l in &b[at..] {
                assert!(looks_up(l).is_none(), "{name}: a path lookup ({:?}) after the lifecycle lock: {}", looks_up(l), l.trim());
            }
        }
    }

    fn nav(s: &str) -> bool {
        nav_allowed(&tauri::Url::parse(s).unwrap())
    }

    /* #74: the webview can LIST and REVOKE grants, never add one. Read the source: the only
       code line that builds Op::SpawnAllowAdd is inside desk_proc_spawn (the grant closure run
       after the native dialog's Always), and the two Settings commands are registered while no
       other spawn_allow_* command exists. Comments are not code. */
    #[test]
    fn a74_only_the_spawn_dialog_adds_a_grant() {
        let src = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs")).unwrap();
        let tests_at = src.find("#[cfg(test)]\nmod tests").expect("tests module");
        let lines: Vec<&str> = src[..tests_at].lines().collect();
        let is_code = |l: &str| {
            let t = l.trim_start();
            !(t.starts_with("//") || t.starts_with("/*") || t.starts_with('*'))
        };
        let head = lines.iter().position(|l| l.starts_with("async fn desk_proc_spawn(")).expect("fn desk_proc_spawn");
        let end = head + lines[head..].iter().position(|l| *l == "}").expect("desk_proc_spawn unterminated");
        let adds: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| is_code(l) && l.contains("SpawnAllowAdd")).map(|(i, _)| i).collect();
        assert_eq!(adds.len(), 1, "expected exactly one SpawnAllowAdd in main.rs, found {adds:?}");
        assert!(adds.iter().all(|i| (head..=end).contains(i)), "SpawnAllowAdd outside desk_proc_spawn at {adds:?}");
        let cmds: Vec<&str> = lines.iter().filter(|l| l.contains("fn spawn_allow_")).copied().collect();
        assert_eq!(cmds.len(), 2, "spawn_allow commands: {cmds:?}");
        assert!(cmds.iter().any(|l| l.contains("fn spawn_allow_list(")) && cmds.iter().any(|l| l.contains("fn spawn_allow_revoke(")));
        let reg = &src[src.find("generate_handler![").unwrap()..];
        assert!(reg.contains("spawn_allow_list, spawn_allow_revoke"), "the Settings commands are not registered");
    }

    // tab-dataloss: the slow-write hook is inert unless set to a sane value
    #[test]
    fn tabdl_write_delay_inert_unless_set() {
        assert_eq!(write_delay_ms(None), 0);
        assert_eq!(write_delay_ms(Some("")), 0);
        assert_eq!(write_delay_ms(Some("abc")), 0);
        assert_eq!(write_delay_ms(Some("0")), 0);
        assert_eq!(write_delay_ms(Some("30001")), 0);
        assert_eq!(write_delay_ms(Some("1500")), 1500);
    }

    #[test]
    fn tabdl_quit_step_waits_only_when_armed() {
        // no listener yet: a quit is today's quit, nothing to wait for
        assert_eq!(quit_step(false, false), QuitStep::Now);
        assert_eq!(quit_step(false, true), QuitStep::Now);
        assert_eq!(quit_step(true, false), QuitStep::Ask);
        assert_eq!(quit_step(true, true), QuitStep::Repeat);
        // bounded: a wedged webview can delay a quit, never cancel it
        assert!(QUIT_GRACE <= std::time::Duration::from_secs(5));
    }

    /// Windows folder picker: the command is registered, the page reaches it from ONE place
    /// (winBrowse) and enters that mode only on Windows; Linux and macOS keep the in-app list.
    /// The dialog only fills the path: opening still goes through pickerGo -> pick_vault.
    #[test]
    fn windows_folder_dialog_is_wired_on_windows_only() {
        let src = include_str!("main.rs");
        let reg = &src[src.find("generate_handler![").unwrap()..];
        assert!(reg.contains("home_dir, pick_folder, list_dirs,"), "pick_folder is not registered");
        let ui = include_str!("../../ui/main.js");
        assert!(ui.contains("const OS_WIN = /Win/.test(navigator.platform);"));
        assert_eq!(ui.matches("inv(\"pick_folder\"").count(), 1, "the dialog is opened from one place");
        let wb = &ui[ui.find("async function winBrowse() {").expect("winBrowse")..];
        let wb = &wb[..wb.find("\n}\n").unwrap()];
        assert!(wb.contains("inv(\"pick_folder\""), "pick_folder is called outside winBrowse");
        assert!(!wb.contains("pick_vault") && !wb.contains("create_vault"), "the dialog must only fill the path");
        assert_eq!(ui.matches("winFolderMode(").count(), 2, "one definition, one call");
        assert!(ui.contains("  if (OS_WIN) return winFolderMode(m);\n"), "winFolderMode only on Windows");
    }

    #[test]
    fn tabdl_quit_is_wired() {
        // both quit paths reach quit_request, and the UI side answers it
        let src = include_str!("main.rs");
        assert!(src.contains("quit_event(w, e); // tab-dataloss"));
        assert!(src.contains("api.prevent_close()"));
        assert!(src.contains("install_term(app.handle().clone())"));
        assert!(src.contains("quit_arm, quit_ready,"));
        let ui = include_str!("../../ui/main.js");
        assert!(ui.contains("TAURI.event.listen(\"app-quit\""));
        assert!(ui.contains("inv(\"quit_ready\""));
        assert!(ui.contains("savesInFlight.add("));
    }

    #[test]
    fn appguard_nav_app_origin_allowed() {
        // http://tauri.localhost is the Windows/WebView2 origin only (gated in nav_allowed);
        // 06-W6-4: https://tauri.localhost (loopback:443 there) and tauri:// are refused on Windows
        if cfg!(windows) {
            assert!(nav("http://tauri.localhost"));
            assert!(nav("http://tauri.localhost/index.html"));
            assert!(!nav("https://tauri.localhost"));
            assert!(!nav("https://tauri.localhost/index.html"));
            assert!(!nav("tauri://localhost"));
        } else {
            assert!(nav("tauri://localhost"));
            assert!(nav("tauri://localhost/index.html"));
            assert!(nav("tauri://localhost/#/note"));
            assert!(!nav("http://tauri.localhost"));
            assert!(!nav("https://tauri.localhost"));
        }
        // the scheme admitted on Windows is the one the config serves: no useHttpsScheme anywhere
        assert_eq!(WIN_APP_SCHEME, "http");
        for conf in [include_str!("../tauri.conf.json"), include_str!("../tauri.windows.conf.json")] {
            assert!(!conf.contains("useHttpsScheme"), "useHttpsScheme changes the WebView2 origin: change WIN_APP_SCHEME with it");
        }
    }

    #[test]
    fn appguard_nav_lookalikes_refused() {
        for u in [
            "https://tauri.localhost:1234",
            "http://tauri.localhost:8080",
            "tauri://evil",
            "tauri://localhost:8080",
            "tauri://localhost.evil",
            "http://localhost:8080",
            "http://localhost",
            "https://example.com",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "opensidian-img://localhost/a.png",
        ] {
            assert!(!nav(u), "{u} must be refused");
        }
    }

    /* R36: the numbers the keys land on. These tests are not decoration — the
       step and the two clamps are the whole behavioural content of zoom, and
       all three are MEASURED values (recon-zoom/clamps.log) that a later
       "tidy-up" could round off without any phase noticing until a user hits
       the ceiling. */
    #[test]
    fn zoom_step_is_half_an_electron_level() {
        // one press in or out = half an Electron level
        assert!((zoom_factor(zoom_next(0.0, "in").unwrap()) - 1.0954).abs() < 0.0005);
        assert!((zoom_factor(zoom_next(0.0, "out").unwrap()) - 0.9129).abs() < 0.0005);
        // two presses in = exactly one Electron level = 1.2
        assert!((zoom_factor(zoom_next(zoom_next(0.0, "in").unwrap(), "in").unwrap()) - 1.2).abs() < 1e-9);
        assert_eq!(zoom_factor(0.0), 1.0);
    }

    #[test]
    fn zoom_clamps_match_the_measured_range() {
        // ceiling: 6 presses in (level +3.0, 1.728x)
        let mut l = 0.0;
        for _ in 0..12 {
            l = zoom_next(l, "in").unwrap();
        }
        assert_eq!(l, 3.0);
        assert!((zoom_factor(l) - 1.728).abs() < 1e-9);
        // floor: 5 presses out (level -2.5, 0.6339x)
        let mut l = 0.0;
        for _ in 0..12 {
            l = zoom_next(l, "out").unwrap();
        }
        assert_eq!(l, -2.5);
        assert!((zoom_factor(l) - 0.63387).abs() < 0.0001);
    }

    #[test]
    fn zoom_reset_is_the_original_value_not_a_third_one() {
        // N3's shape: reset must land on 1.0 from either side, and from a clamp
        assert_eq!(zoom_next(3.0, "reset").unwrap(), 0.0);
        assert_eq!(zoom_next(-2.5, "reset").unwrap(), 0.0);
        assert_eq!(zoom_factor(zoom_next(1.5, "reset").unwrap()), 1.0);
    }

    #[test]
    fn zoom_rejects_an_unknown_action() {
        assert!(zoom_next(0.0, "bigger").is_none());
        assert!(zoom_next(0.0, "").is_none());
    }

    #[test]
    fn block_lines_maps_every_top_level_block_to_its_source_line() {
        // one of each shape the scroll fixture uses. The mapping is what the
        // reading view scrolls by, so it is asserted as EXACT line numbers,
        // and its LENGTH must equal the number of top-level elements the
        // renderer emits — one slot per #preview child, or the index mapping
        // in ui/main.js silently points at the wrong block.
        let md = "# H1\n\npara one\nstill one\n\n## H2\n\n- a\n- b\n\n> quote\n\n```\ncode\n```\n\n| a | b |\n| --- | --- |\n| 1 | 2 |\n\ntail\n";
        assert_eq!(block_lines_of(md), vec![1, 3, 6, 8, 11, 13, 17, 21]);
        let html = render_md(md, &[]);
        let tops = ["<h1", "<p>", "<h2", "<ul>", "<blockquote>", "<pre>", "<table>"];
        for t in tops {
            assert!(html.contains(t), "renderer no longer emits {t}: {html}");
        }
        // frontmatter renders to nothing and must not consume a slot
        let fm = "---\ntitle: x\n---\n\npara\n";
        assert_eq!(block_lines_of(fm), vec![5]);
        // a line-1 start is line 1, not line 0 (1-based, like the fixture markers)
        assert_eq!(block_lines_of("only\n"), vec![1]);
        assert_eq!(block_lines_of(""), Vec::<u32>::new());
        // the reading map skips a %%comment%% the reading render drops (both reading entrypoints use it)
        assert_eq!(reading_block_lines("%%hidden%%\n# Visible\n"), vec![2]);
        assert_eq!(reading_block_lines("a\n\n%%x\ny%%\n\nb\n"), vec![1, 6]);
        assert!(!render_with("%%hidden%%\n# Visible\n", &[], &[], true).contains("<p>"));
    }

    #[test]
    fn hotkeys_clean_keeps_shape_drops_garbage() {
        let v = serde_json::json!({
            "graph:open-local": [{"modifiers": ["Mod"], "key": "G"}],
            "editor:delete-paragraph": [],
            "bad-chord": [{"modifiers": "Mod", "key": "X"}],
            "no-key": [{"modifiers": []}],
            "not-array": "ctrl+x"
        });
        let c = hotkeys_clean(v);
        let o = c.as_object().unwrap();
        assert_eq!(o.len(), 2);
        assert_eq!(o["graph:open-local"][0]["key"], "G");
        assert_eq!(o["editor:delete-paragraph"].as_array().unwrap().len(), 0);
        assert_eq!(hotkeys_clean(serde_json::json!(null)), serde_json::json!({}));
    }

    /// (name, content) docs -> the (name, content, tags) stream search wants;
    /// tags empty here — tag queries are tested through a real Index
    fn docs_ref(d: &[(String, String)]) -> Vec<(&str, &str, &[String])> {
        d.iter().map(|(n, c)| (n.as_str(), c.as_str(), &[][..])).collect()
    }

    /// graph from (name, content) docs — what the index feeds build_graph
    fn graph_of(d: &[(String, String)]) -> Graph {
        let names: Vec<String> = d.iter().map(|(n, _)| n.clone()).collect();
        let links: Vec<Vec<String>> = d.iter().map(|(_, c)| links_in(c)).collect();
        let refs: Vec<&[String]> = links.iter().map(|l| l.as_slice()).collect();
        index::build_graph(&names, &refs)
    }

    /// cp-unrestricted: the synchronous fs route answers only a trusted vault, POST only,
    /// through the same confined core as plugin_vfs (an escape stays refused)
    #[test]
    fn vfs_sync_route_is_trust_gated_and_confined() {
        let root = tmp_vault("vfssync");
        fs::write(root.join("a.md"), "hi").unwrap();
        let q = |op: &str, p: &str| format!("{{\"op\":\"{op}\",\"path\":\"{p}\"}}").into_bytes();
        assert_eq!(vfs_sync_answer(Some(&root), false, true, &q("exists", "a.md")).0, 403);
        assert_eq!(vfs_sync_answer(None, true, true, &q("exists", "a.md")).0, 403);
        assert_eq!(vfs_sync_answer(Some(&root), true, false, &q("exists", "a.md")).0, 405);
        assert_eq!(vfs_sync_answer(Some(&root), true, true, b"nope").0, 400);
        assert_eq!(vfs_sync_answer(Some(&root), true, true, &q("exists", "a.md")), (200, serde_json::json!({ "ok": true })));
        assert_eq!(vfs_sync_answer(Some(&root), true, true, &q("exists", "zz.md")), (200, serde_json::json!({ "ok": false })));
        let (s, v) = vfs_sync_answer(Some(&root), true, true, &q("read", "a.md"));
        assert_eq!((s, v["ok"].as_str()), (200, Some("aGk=")));
        // an absolute host path: unix "/etc/passwd", on Windows a drive-letter path (a leading "/" is
        // vault-relative there, see vaultfs::plugin_rel)
        let host = if cfg!(windows) { "C:/Windows/win.ini" } else { "/etc/passwd" };
        let (s, v) = vfs_sync_answer(Some(&root), true, true, &q("read", host));
        assert_eq!(s, 200);
        assert!(v["err"].as_str().is_some_and(|e| e.starts_with("EPERM")), "{v}");
        let _ = fs::remove_dir_all(&root);
    }

    /// #296: the sync frame's header lets nothing load or run in it; the only thing it adds is
    /// connect-src 'self', and only while the vault is trusted (vfs_sync's own condition)
    #[test]
    fn vfs_frame_csp_is_empty_but_for_the_trusted_sync_connection() {
        let dirs = |c: &str| c.split(';').map(str::trim).map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(dirs(vfs_frame_csp(false)), ["default-src 'none'"]);
        assert_eq!(dirs(vfs_frame_csp(true)), ["default-src 'none'", "connect-src 'self'"]);
        for t in [false, true] {
            let c = vfs_frame_csp(t);
            for d in ["script-src", "worker-src", "img-src", "media-src", "style-src", "frame-src", "unsafe", "blob:", "http"] {
                assert!(!c.contains(d), "the sync frame CSP gained {d} (trusted={t}): {c}");
            }
        }
        assert_ne!(VFS_FRAME_PATH, VFS_SYNC_PATH);
    }

    /// git-chmod: chmod rides the trusted sync route only, mode masked to 0o777
    #[cfg(unix)]
    #[test]
    fn vfs_sync_chmod_is_trusted_masked_and_confined() {
        use std::os::unix::fs::PermissionsExt;
        let root = tmp_vault("vfssync-chmod");
        fs::write(root.join("h.sh"), "#!/bin/sh\n").unwrap();
        fs::set_permissions(root.join("h.sh"), fs::Permissions::from_mode(0o644)).unwrap();
        let q = |p: &str, m: &str| format!("{{\"op\":\"chmod\",\"path\":\"{p}\",\"mode\":{m}}}").into_bytes();
        let mode = || fs::metadata(root.join("h.sh")).unwrap().permissions().mode() & 0o7777;
        assert_eq!(vfs_sync_answer(Some(&root), false, true, &q("h.sh", "493")).0, 403);
        assert_eq!(mode(), 0o644);
        assert_eq!(vfs_sync_answer(Some(&root), true, true, &q("h.sh", "\"755\"")).0, 400, "mode must be a number");
        assert_eq!(vfs_sync_answer(Some(&root), true, true, &q("h.sh", "2541")), (200, serde_json::json!({ "ok": null })));
        assert_eq!(mode(), 0o755, "0o4755 -> setuid stripped");
        let (s, v) = vfs_sync_answer(Some(&root), true, true, &q("../x", "493"));
        assert_eq!(s, 200);
        assert!(v["err"].as_str().is_some_and(|e| e.starts_with("EPERM")), "{v}");
        let _ = fs::remove_dir_all(&root);
    }

    fn tmp_vault(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("opensidian-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sub")).unwrap();
        root
    }

    /* FR-TYPES-11: the quick switcher's file rows = every regular file that is not a note / canvas, no dot entry,
       no symlink, no non-UTF-8 name; the switcher wires them (picking one never creates a note). */
    #[test]
    fn filehist_qs_files_lists_the_other_files_only() {
        let root = tmp_vault("qsfiles");
        for f in ["N.md", "Up.MD", "Data.base", "B.canvas", "C.CANVAS", "pic.png", "notes.txt", "sub/deep.pdf", ".Dot.md", ".dotfile.txt"] {
            fs::write(root.join(f), "x").unwrap();
        }
        fs::create_dir_all(root.join(".hidden")).unwrap();
        fs::write(root.join(".hidden/h.txt"), "x").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let out = std::env::temp_dir().join(format!("opensidian-qsfiles-out-{}", std::process::id()));
            fs::create_dir_all(&out).unwrap();
            fs::write(out.join("o.txt"), "x").unwrap();
            std::os::unix::fs::symlink(out.join("o.txt"), root.join("link.txt")).unwrap();
            std::os::unix::fs::symlink(&out, root.join("linkdir")).unwrap();
            match fs::write(root.join(std::ffi::OsStr::from_bytes(b"bad\xff.txt")), "x") {
                Ok(()) => {}
                // macOS APFS refuses a non-UTF-8 name outright (EILSEQ, "Illegal byte
                // sequence"): such a file cannot exist there, so there is nothing to
                // skip; any other error, or this one off macOS, still fails the test
                Err(e) if cfg!(target_os = "macos") && e.raw_os_error() == Some(libc::EILSEQ) => {}
                Err(e) => panic!("creating the non-UTF-8 name failed: {e}"),
            }
        }
        assert_eq!(qs_files_in(&root), ["Data.base", "Up.MD", "notes.txt", "pic.png", "sub/deep.pdf"]);
        let js = include_str!("../../ui/main.js");
        assert!(js.contains("qsFiles = await inv(\"qs_files\")"), "the switcher reads its file rows");
        assert!(js.contains("concat(qsFiles.map("), "file rows are switcher rows");
        let _ = fs::remove_dir_all(&root);
    }

    /* File recovery wiring: the real note writers feed the history with the
       stock-visible policy (interval 0 = every save is a row), a delete adds
       no row (A9), a rename does not carry history (A11), the watcher's
       external edit is a row (A8), and the core plugin switch turns it off. */
    #[test]
    fn filehist_writers_feed_the_file_recovery_store() {
        let root = tmp_vault("filehist-wire");
        let data = std::env::temp_dir().join(format!("opensidian-filehist-wire-data-{}", std::process::id()));
        let _ = fs::remove_dir_all(&data);
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::write(root.join(".obsidian/file-recovery.json"), r#"{"intervalMinutes":0,"keepDays":7}"#).unwrap();
        HIST_TEST_DATA.with(|d| *d.borrow_mut() = Some(data.clone()));
        FILEHIST.reset();
        let rows = |p: &str| FILEHIST.with(&root, &hist_locate, |h| filehist::visible_versions(&h.store, p).len()).unwrap();
        let mut ix = Index::build(&root);
        create_note_in(&root, &mut ix, "sub/N", "one").unwrap();
        write_note_in(&root, &mut ix, "sub/N", "two").unwrap();
        assert_eq!(rows("sub/N.md"), 2);
        // external edit through the watcher path
        fs::write(root.join("sub/N.md"), "three").unwrap();
        hist_external(&root, &watcher::Change { modified: vec!["sub/N".into()], ..Default::default() });
        assert_eq!(rows("sub/N.md"), 3);
        // rename: old path keeps its rows, the new one has none (A11)
        move_note_in(&root, &mut ix, "sub/N", "sub/M").unwrap();
        assert_eq!(rows("sub/N.md"), 3);
        assert_eq!(rows("sub/M.md"), 0);
        // delete: no new row; the file stays listed (A9)
        delete_note_in(&root, &mut ix, "sub/M").unwrap();
        assert_eq!(rows("sub/M.md"), 0);
        let files = FILEHIST.with(&root, &hist_locate, |h| filehist::visible_files(&h.store)).unwrap();
        assert_eq!(files, vec!["sub/N.md".to_string()]);
        // the diff of the newest row is against the next older one (A12)
        let d = FILEHIST
            .with(&root, &hist_locate, |h| {
                let s = filehist::visible_versions(&h.store, "sub/N.md")[0].seq;
                filehist::diff_prev(&h.store, s).unwrap()
            })
            .unwrap();
        assert_eq!(d.iter().map(|l| (l.op, l.text.as_str())).collect::<Vec<_>>(), [("del", "two"), ("ins", "three")]);
        // Clear history (A19)
        FILEHIST.with(&root, &hist_locate, |h| h.clear().unwrap()).unwrap();
        assert!(FILEHIST.with(&root, &hist_locate, |h| filehist::visible_files(&h.store)).unwrap().is_empty());
        HIST_TEST_DATA.with(|d| *d.borrow_mut() = None);
        FILEHIST.reset();
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&data);
    }

    /* goal insdate REQ-3/REQ-4: templates.json is read per key, never written. */
    #[test]
    fn templates_json_is_read_per_key_and_never_written() {
        let root = tmp_vault("insdate");
        let t = datefmt::Tm { y: 2026, mo: 10, d: 2, h: 8, mi: 14, s: 5, ms: 0, off: 0, epoch_ms: 1790928845000 };
        let both = |r: &Path| {
            (
                datefmt::render(templates_format(r, "dateFormat").as_deref(), "YYYY-MM-DD", &t),
                datefmt::render(templates_format(r, "timeFormat").as_deref(), "HH:mm", &t),
            )
        };
        // no .obsidian at all: defaults, and nothing gets created
        assert_eq!(both(&root), ("2026-10-02".into(), "08:14".into()));
        assert!(!root.join(".obsidian").exists(), "a read created .obsidian");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        let p = root.join(".obsidian").join("templates.json");
        let cases: [(&str, (&str, &str)); 6] = [
            (r#"{"dateFormat":"DD/MM/YYYY"}"#, ("02/10/2026", "08:14")),
            (r#"{"dateFormat":"","timeFormat":""}"#, ("2026-10-02", "08:14")),
            (r#"{"dateFormat":"dddd, MMMM Do YYYY","timeFormat":"h:mm A"}"#, ("Friday, October 2nd 2026", "8:14 AM")),
            (r#"{"dateFormat":7,"timeFormat":null}"#, ("2026-10-02", "08:14")),
            ("{not json", ("2026-10-02", "08:14")),
            (r#"{"folder":"tpl","timeFormat":"[at] HH"}"#, ("2026-10-02", "at 08")),
        ];
        for (body, (d, tt)) in cases {
            fs::write(&p, body).unwrap();
            let m0 = fs::metadata(&p).unwrap().modified().unwrap();
            assert_eq!(both(&root), (d.to_string(), tt.to_string()), "{body}");
            assert_eq!(fs::read_to_string(&p).unwrap(), body, "templates.json changed");
            assert_eq!(fs::metadata(&p).unwrap().modified().unwrap(), m0, "templates.json touched");
        }
        let _ = fs::remove_dir_all(&root);
    }

    fn ix_graph(ix: &Index) -> Graph {
        index::build_graph(ix.names(), &ix.link_lists())
    }

    /* R28.1/R28.2 — THE TWO FILES. This is the only place the layout PATH is
       pinned in Rust; the phase asserts the same thing from outside on a real
       vault, because a unit test cannot tell you which path the running app
       used. */
    #[test]
    fn the_layout_file_is_the_obsidian_path_inside_the_vault() {
        let root = tmp_vault("wspath");
        assert_eq!(workspace_path(&root), root.join(".obsidian").join("workspace.json"));
        // a hidden component => never a note, never watched, never indexed
        assert!(safe_rel(".obsidian/workspace.json").is_none());
    }

    #[test]
    fn a_layout_write_is_atomic_and_leaves_no_json_temp_behind() {
        let root = tmp_vault("wsatomic");
        let p = workspace_path(&root);
        write_layout_in(&root, "{\"main\":{}}").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "{\"main\":{}}");
        // the temp is gone, and it never was a .json a reader could pick up
        let names: Vec<_> = fs::read_dir(p.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, ["workspace.json"], "no temp left beside the layout");
        // a second write replaces rather than appends
        write_layout_in(&root, "{\"main\":{\"type\":\"split\"}}").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "{\"main\":{\"type\":\"split\"}}");
    }

    /// W5 + audit #5: a write that FAILS must leave the previous layout
    /// byte-identical. The failure is forced by a symlinked `.obsidian`: the
    /// no-follow walk refuses it, so the layout it points at is never touched.
    #[cfg(unix)]
    #[test]
    fn w5_a_failed_layout_write_leaves_the_old_file_intact() {
        use std::os::unix::fs::symlink;
        let root = tmp_vault("wsfail");
        let outside = std::env::temp_dir().join(format!("opensidian-wsfail-out-{}", std::process::id()));
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("workspace.json"), "{\"old\":1}").unwrap();
        symlink(&outside, root.join(".obsidian")).unwrap();
        assert!(write_layout_in(&root, "{\"new\":2}").is_err());
        assert_eq!(fs::read_to_string(outside.join("workspace.json")).unwrap(), "{\"old\":1}");
        let names: Vec<_> = fs::read_dir(&outside).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, ["workspace.json"], "no temp created through the symlink");
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    /// W5 + audit #2: a leftover `workspace.json.tmp` (the old fixed temp name,
    /// e.g. from a crash, or PLANTED as a symlink) neither blocks the next
    /// write nor is followed: the temp name is random and O_EXCL.
    #[cfg(unix)]
    #[test]
    fn w5_a_stale_temp_from_a_crash_is_replaced_not_obeyed() {
        use std::os::unix::fs::symlink;
        let root = tmp_vault("wsstale");
        let p = workspace_path(&root);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        let victim = root.join("Victim.md");
        fs::write(&victim, "keep").unwrap();
        symlink(&victim, p.with_extension("json.tmp")).unwrap();
        write_layout_in(&root, "{\"main\":{}}").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "{\"main\":{}}");
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep", "planted temp symlink not followed");
    }

    /// W5: the first write into a vault with no .obsidian yet — the directory
    /// is created (mkdirat) and fsynced by the write itself.
    #[test]
    fn w5_first_layout_write_into_a_fresh_dir_is_durable_and_readable() {
        let root = tmp_vault("wsfresh");
        let p = workspace_path(&root);
        assert!(!p.parent().unwrap().exists());
        write_layout_in(&root, "{}").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "{}");
    }

    fn edge_names(g: &Graph) -> Vec<(String, String)> {
        let mut e: Vec<(String, String)> = g
            .edges
            .iter()
            .map(|&(a, b)| (g.nodes[a].name.clone(), g.nodes[b].name.clone()))
            .collect();
        e.sort();
        e
    }

    #[test]
    fn link_parts_split_note_anchor_alias() {
        use index::link_parts;
        assert_eq!(link_parts("Note"), ("Note", "", ""));
        assert_eq!(link_parts("Note#Heading"), ("Note", "#Heading", ""));
        assert_eq!(link_parts("Note#^blk1"), ("Note", "#^blk1", ""));
        assert_eq!(link_parts("Note|nick"), ("Note", "", "nick"));
        assert_eq!(link_parts("Note#H|nick"), ("Note", "#H", "nick"));
        assert_eq!(link_parts("#Local"), ("", "#Local", ""));
        assert_eq!(link_parts("sub/N#a|b|c"), ("sub/N", "#a", "b|c"));
        let notes = ["A".to_string(), "sub/B".to_string()];
        assert_eq!(resolve(&notes, "A#h"), Some(0));
        assert_eq!(resolve(&notes, "B#^id|alias"), Some(1));
        assert_eq!(resolve(&notes, "A|alias"), Some(0));
        assert_eq!(resolve(&notes, "#h"), None);
        assert_eq!(resolve(&notes, "Ghost#h"), None);
    }

    #[test]
    fn backlinks_and_graph_resolve_through_suffixes() {
        let root = tmp_vault("sfx");
        fs::write(root.join("T.md"), "# H\ntext ^blk").unwrap();
        fs::write(root.join("A.md"), "[[T#H]] [[T#^blk|nick]] [[#Own]]").unwrap();
        fs::write(root.join("sub/B.md"), "[[T|alias]] [[Ghost#H]] [[Ghost|g]]").unwrap();
        let ix = Index::build(&root);
        assert_eq!(ix.backlinks("T"), ["A", "sub/B"]);
        let g = ix_graph(&ix);
        // one ghost node "Ghost" (note part), no node for [[#Own]]
        assert_eq!(g.nodes.len(), 4);
        assert!(!g.nodes[3].resolved && g.nodes[3].name == "Ghost");
        let e = edge_names(&g);
        assert!(e.contains(&("A".to_string(), "T".to_string())));
        assert_eq!(e.iter().filter(|(s, _)| s == "A").count(), 1);
        assert_eq!(e.iter().filter(|(s, _)| s == "sub/B").count(), 2);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rename_rewrites_anchor_and_alias_links() {
        use index::rewrite_links;
        assert_eq!(
            rewrite_links("[[Old#h|alias]] [[Old#^b]] [[Old|a|b]] [[Older]]", "Old", "New", true),
            ("[[New#h|alias]] [[New#^b]] [[New|a|b]] [[Older]]".to_string(), true)
        );
        let root = tmp_vault("ra");
        fs::write(root.join("Old.md"), "# h").unwrap();
        fs::write(root.join("L.md"), "x [[Old#h|alias]] y").unwrap();
        let mut ix = Index::build(&root);
        rename_in(&root, &mut ix, "Old", "New").unwrap();
        assert_eq!(fs::read_to_string(root.join("L.md")).unwrap(), "x [[New#h|alias]] y");
        assert_eq!(ix.backlinks("New"), ["L"]);
        let _ = fs::remove_dir_all(&root);
        // [[Old.md]] is the note Old: counted in the blast radius and rewritten keeping its .md
        assert_eq!(
            rewrite_links("[[Old.md]] [[Old.md#h|a]] [[sub/Old.md]] [[Older.md]]", "sub/Old", "sub/New", true),
            ("[[New.md]] [[New.md#h|a]] [[sub/New.md]] [[Older.md]]".to_string(), true)
        );
        let root = tmp_vault("ramd");
        fs::write(root.join("sub/Old.md"), "# h").unwrap();
        fs::write(root.join("L.md"), "x [[Old.md]] [[sub/Old.md|o]] y").unwrap();
        let mut ix = Index::build(&root);
        assert_eq!(ix.rename_blast("sub/Old", "sub/New"), (2, 1));
        rename_in(&root, &mut ix, "sub/Old", "sub/New").unwrap();
        assert_eq!(fs::read_to_string(root.join("L.md")).unwrap(), "x [[New.md]] [[sub/New.md|o]] y");
        let _ = fs::remove_dir_all(&root);
        // a note whose basename IS "Old.md" owns [[Old.md]]: left alone
        let root = tmp_vault("ramd2");
        fs::write(root.join("Old.md"), "").unwrap();
        fs::write(root.join("Old.md.md"), "").unwrap();
        fs::write(root.join("L.md"), "[[Old.md]] [[Old]]").unwrap();
        let mut ix = Index::build(&root);
        assert_eq!(ix.rename_blast("Old", "New"), (1, 1));
        rename_in(&root, &mut ix, "Old", "New").unwrap();
        assert_eq!(fs::read_to_string(root.join("L.md")).unwrap(), "[[Old.md]] [[New]]");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn index_builds_from_temp_vault() {
        let root = tmp_vault("ix");
        fs::write(root.join("A.md"), "[[B]] and [[Nested]] and [[Ghost]]").unwrap();
        fs::write(root.join("B.md"), "back to [[A]] self [[B]]").unwrap();
        fs::write(root.join("sub/Nested.md"), "[[A]] twice [[A]]").unwrap();
        fs::write(root.join(".hidden.md"), "[[A]]").unwrap(); // dotfiles never indexed
        let ix = Index::build(&root);
        assert_eq!(ix.names(), ["A", "B", "sub/Nested"]);
        assert_eq!(ix.content("B"), Some("back to [[A]] self [[B]]"));
        assert_eq!(ix.links("A"), ["B", "Nested", "Ghost"]);
        // raw tokens are kept in links(); resolve() strips #anchor / |alias (R10)
        assert_eq!(ix.backlinks("A"), ["B", "sub/Nested"]);
        assert_eq!(ix.backlinks("B"), ["A"]); // B's self-link excluded
        assert_eq!(ix.backlinks("sub/Nested"), ["A"]); // basename resolve
        assert!(ix.backlinks("Ghost").is_empty());
        // graph: unresolved [[Ghost]] stays a ghost node
        let g = ix_graph(&ix);
        assert_eq!(g.nodes.len(), 4);
        assert!(!g.nodes[3].resolved && g.nodes[3].name == "Ghost");
        // search sees every body without touching disk: mutate disk behind it
        fs::write(root.join("B.md"), "changed on disk").unwrap();
        let hits = search_docs(ix.docs(), "back to");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].note, "B");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn graph_cache_invalidates_and_local_bfs() {  // R19
        let root = tmp_vault("gc");
        fs::write(root.join("A.md"), "[[B]] [[Ghost]]").unwrap();
        fs::write(root.join("B.md"), "[[C]]").unwrap();
        fs::write(root.join("C.md"), "[[A]]").unwrap();
        fs::write(root.join("D.md"), "[[C]]").unwrap();
        let mut ix = Index::build(&root);
        // cached graph == the from-scratch build
        let fresh = ix_graph(&ix);
        assert_eq!(ix.graph().graph, fresh);
        assert_eq!(ix.graph().out[0], [1, 4]); // A -> B, Ghost
        assert_eq!(ix.graph().inc[2], [1, 3]); // B, D -> C
        // local: depth 1 out+in around B = B, C, A; edges among them keep every direction
        let l = ix.graph().local("B", 1, true, true, true);
        // neighbour links off: C->A joins two depth-1 nodes and is dropped
        assert_eq!(edge_names(&ix.graph().local("B", 1, true, true, false)).len(), 2);
        assert_eq!(l.nodes.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["B", "C", "A"]);
        assert_eq!(edge_names(&l).len(), 3); // A->B, B->C, C->A
        let l = ix.graph().local("B", 1, false, true, true); // outgoing only
        assert_eq!(l.nodes.len(), 2);
        let l = ix.graph().local("B", 2, true, true, true); // 2 hops reach D + Ghost
        assert_eq!(l.nodes.len(), 5);
        assert!(ix.graph().local("Nope", 1, true, true, true).nodes.is_empty());
        // plain save (links unchanged) keeps the cache; a link edit / new note / remove rebuilds it
        ix.upsert("D", "[[C]] more text");
        assert!(ix.graph.is_some());
        ix.upsert("D", "[[A]]");
        assert!(ix.graph.is_none());
        assert_eq!(ix.graph().inc[0], [2, 3]);
        ix.upsert("Ghost", "");
        assert!(ix.graph().graph.nodes.iter().all(|n| n.resolved));
        ix.remove("Ghost");
        assert!(!ix.graph().graph.nodes.iter().all(|n| n.resolved));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn write_updates_search_backlinks_graph() {
        let root = tmp_vault("ixw");
        fs::write(root.join("A.md"), "[[B]] [[Ghost]]").unwrap();
        fs::write(root.join("B.md"), "plain").unwrap();
        let mut ix = Index::build(&root);
        assert_eq!(ix.backlinks("B"), ["A"]);
        // edit A: drop the B link, add a C link (C absent -> unresolved)
        ix.upsert("A", "now [[C]] only, needle here");
        assert!(ix.backlinks("B").is_empty());
        assert_eq!(search_docs(ix.docs(), "needle").len(), 1);
        assert!(search_docs(ix.docs(), "ghost").is_empty());
        let g = ix_graph(&ix);
        assert_eq!(edge_names(&g), [("A".to_string(), "C".to_string())]);
        assert!(g.nodes.iter().any(|n| n.name == "C" && !n.resolved));
        // new note C appears: A's dangling link now resolves, ghost node gone
        ix.upsert("C", "[[A]]");
        assert_eq!(ix.names(), ["A", "B", "C"]);
        assert_eq!(ix.backlinks("C"), ["A"]);
        assert_eq!(ix.backlinks("A"), ["C"]);
        let g = ix_graph(&ix);
        assert!(g.nodes.iter().all(|n| n.resolved));
        assert_eq!(
            edge_names(&g),
            [("A".to_string(), "C".to_string()), ("C".to_string(), "A".to_string())]
        );
        // B links to C too: edge list stays sorted + deduped
        ix.upsert("B", "[[C]] [[C]]");
        assert_eq!(ix.backlinks("C"), ["A", "B"]);
        ix.upsert("B", "");
        assert_eq!(ix.backlinks("C"), ["A"]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rename_moves_keys_edges_and_targets() {
        let root = tmp_vault("ixr");
        fs::write(root.join("Old.md"), "[[B]]").unwrap();
        fs::write(root.join("B.md"), "see [[Old]] and [[Old|nick]]").unwrap();
        fs::write(root.join("sub/C.md"), "[[Old]] [[Ghost]]").unwrap();
        let mut ix = Index::build(&root);
        assert_eq!(ix.backlinks("Old"), ["B", "sub/C"]);
        rename_in(&root, &mut ix, "Old", "sub/New").unwrap();
        // keys moved
        assert_eq!(ix.names(), ["B", "sub/C", "sub/New"]);
        assert!(ix.content("Old").is_none());
        assert_eq!(ix.content("sub/New"), Some("[[B]]"));
        // link targets rewritten in memory AND on disk (exact-path links get
        // the full new path — same rewrite_links rule as before)
        assert_eq!(ix.content("B"), Some("see [[sub/New]] and [[sub/New|nick]]"));
        assert_eq!(fs::read_to_string(root.join("B.md")).unwrap(), "see [[sub/New]] and [[sub/New|nick]]");
        assert_eq!(ix.content("sub/C"), Some("[[sub/New]] [[Ghost]]"));
        assert_eq!(ix.links("sub/C"), ["sub/New", "Ghost"]);
        // edges follow the new key
        assert!(ix.backlinks("Old").is_empty());
        assert_eq!(ix.backlinks("sub/New"), ["B", "sub/C"]);
        assert_eq!(ix.backlinks("B"), ["sub/New"]);
        // unresolved stays unresolved in the graph
        let g = ix_graph(&ix);
        assert!(g.nodes.iter().any(|n| n.name == "Ghost" && !n.resolved));
        assert!(!g.nodes.iter().any(|n| n.name == "Old"));
        // index == disk after the whole dance
        let fresh = Index::build(&root);
        assert_eq!(fresh.names(), ix.names());
        for n in ix.names() {
            assert_eq!(fresh.content(n), ix.content(n), "{n}");
            assert_eq!(fresh.backlinks(n), ix.backlinks(n), "{n}");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rename_resyncs_externally_added_notes() {
        // smoke.sh fast ux seeds a linker note ON DISK after boot and expects
        // the rename to rewrite it: rename resyncs the index from disk first
        let root = tmp_vault("ixx");
        fs::write(root.join("Old.md"), "# Old").unwrap();
        let mut ix = Index::build(&root);
        assert_eq!(ix.names(), ["Old"]);
        fs::write(root.join("Linker.md"), "see [[Old]] and [[Old|nick]] here").unwrap();
        assert!(ix.content("Linker").is_none()); // invisible until the resync
        rename_in(&root, &mut ix, "Old", "New").unwrap();
        assert_eq!(ix.names(), ["Linker", "New"]);
        assert_eq!(
            fs::read_to_string(root.join("Linker.md")).unwrap(),
            "see [[New]] and [[New|nick]] here"
        );
        assert_eq!(ix.backlinks("New"), ["Linker"]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn render_link_forms_and_block_ids() {
        let notes = ["T".to_string()];
        // LP: raw target keeps '#', alias-only, [[#H]] drops '#'; data-note = note part
        let h = render_md("[[T#Gamma]] [[T#^b1|nick]] [[#Local]] [[Ghost#H]]", &notes);
        assert!(h.contains(r#"class="wiki" data-note="T" data-anchor="Gamma">T#Gamma</a>"#), "{h}");
        assert!(h.contains(r#"class="wiki" data-note="T" data-anchor="^b1">nick</a>"#), "{h}");
        assert!(h.contains(r#"class="wiki" data-note="" data-anchor="Local">Local</a>"#), "{h}");
        assert!(h.contains(r#"class="wiki wiki-unresolved" data-note="Ghost" data-anchor="H">Ghost#H</a>"#), "{h}");
        // reading: " > " separator, alias unchanged
        let r = render_with("[[T#Gamma]] [[T#^b1|nick]] [[#Local]]", &notes, &[], true);
        assert!(r.contains(">T &gt; Gamma</a>"), "{r}");
        assert!(r.contains(">nick</a>") && r.contains(">Local</a>"), "{r}");
        // block ids: paragraph / list item / heading tails become span.blockid;
        // mid-line ^x and code stay literal
        let b = render_md("para text ^blk1\n\n- item ^i-2\n\n# Head ^h3\n\nnot ^mid here\n\n`code ^c`", &notes);
        assert!(b.contains(r#"para text<span class="blockid" data-bid="blk1">^blk1</span></p>"#), "{b}");
        assert!(b.contains(r#"item<span class="blockid" data-bid="i-2">^i-2</span></li>"#), "{b}");
        assert!(b.contains(r#"Head<span class="blockid" data-bid="h3">^h3</span></h1>"#), "{b}");
        assert!(b.contains("not ^mid here</p>") && b.contains("code ^c</code>"), "{b}");
        assert_eq!(split_block_id("x ^bad id"), None);
        assert_eq!(split_block_id("x ^ok-1  "), Some(("x", "ok-1")));
    }

    /* goal editordos #12 (audit: unlinked mentions quadratic in occurrences).
       The SAME hostile shape as scripts/fixtures/editordos-seed.sh `mentions`:
       100000 occurrences of the title — 50000 on ONE line where every other one
       sits inside a [[..]] span (the per-hit span check), plus 50000 one-hit
       lines (the per-hit line lookup). Time bounds are for a DEBUG test build. */
    fn editordos_hostile_mentions() -> String {
        let mut c = String::from("# ED Mentions\n\n");
        for _ in 0..25_000 {
            c.push_str("EdTarget [[EdTarget]] ");
        }
        c.push('\n');
        for i in 0..50_000 {
            c.push_str(&format!("line {i} EdTarget\n"));
        }
        c
    }

    #[test]
    fn editordos_mentions_in_hostile_note() {
        let c = editordos_hostile_mentions();
        let t = std::time::Instant::now();
        let hits = index::mentions_in(&c, "EdTarget");
        let ms = t.elapsed().as_millis();
        eprintln!("[editordos] mentions_in: 100000 occurrences -> {} hits in {ms} ms", hits.len());
        assert!(ms < 1000, "mentions_in took {ms} ms on the hostile note");
        assert_eq!(hits.len(), 75_000);
        assert_eq!(hits[0], (2, 0, 8));
        assert_eq!(hits[1], (2, 22, 8)); // the one at col 11 is inside [[EdTarget]]
        assert_eq!(*hits.last().unwrap(), (3 + 49_999, 11, 8));
    }

    #[test]
    fn editordos_unlinked_in_hostile_note() {
        let mut ix = Index::default();
        ix.upsert("EdTarget", "# EdTarget\n");
        ix.upsert("ED-Mentions", &editordos_hostile_mentions());
        let t = std::time::Instant::now();
        let out = unlinked_in(&ix, "EdTarget");
        let ms = t.elapsed().as_millis();
        eprintln!("[editordos] unlinked_in: {} mentions in {ms} ms", out.len());
        assert!(ms < 2000, "unlinked_in took {ms} ms on the hostile note");
        assert!(!out.is_empty());
        assert!(out.iter().all(|m| m.note == "ED-Mentions"));
        let last = out.last().unwrap();
        assert_eq!(last.text, format!("line {} EdTarget", last.line - 3));
    }

    #[test]
    fn unlinked_mentions_detected_and_linked() {
        use index::{link_mention, mentions_in};
        let c = "Link Target once, link target twice\nalready [[Link Target]] here but Link Target too\n```\nLink Target in code\n```\nno hit\n";
        assert_eq!(
            mentions_in(c, "Link Target"),
            [(0, 0, 11), (0, 18, 11), (1, 33, 11)]
        );
        assert!(mentions_in(c, "").is_empty());
        // Link button: wrap exactly the matched text, case preserved
        let nc = link_mention(c, "Link Target", 0, 18, 11).unwrap();
        assert!(nc.starts_with("Link Target once, [[link target]] twice\n"), "{nc}");
        assert_eq!(mentions_in(&nc, "Link Target").len(), 2);
        assert!(link_mention(c, "Link Target", 0, 5, 11).is_none()); // stale offsets
        // through the index (basename of a nested note)
        let root = tmp_vault("um");
        fs::write(root.join("sub/Deep Note.md"), "# t").unwrap();
        fs::write(root.join("A.md"), "see deep note and [[Deep Note]]").unwrap();
        let ix = Index::build(&root);
        let hits: Vec<_> = ix.docs().flat_map(|(n, c, _)| mentions_in(c, "Deep Note").into_iter().map(move |h| (n.to_string(), h))).collect();
        assert_eq!(hits, [("A".to_string(), (0, 4, 9))]);
        let _ = fs::remove_dir_all(&root);
    }

    /// issue #178: each unlinked-mention row carries ITS hit inside the trimmed pane text (UTF-16), so
    /// row 2 of "Fooz one, then Fooz two" marks the 2nd Fooz and "[[Fooz]] and Fooz" marks the plain one
    #[test]
    fn unlinked_mention_rows_mark_their_own_occurrence() {
        let root = tmp_vault("um178");
        fs::write(root.join("Fooz.md"), "# f").unwrap();
        fs::write(root.join("U1.md"), "[[Fooz]] and Fooz").unwrap();
        fs::write(root.join("U2.md"), "   Fooz one, then Fooz two").unwrap();
        fs::write(root.join("U3.md"), "äé fooz").unwrap();
        let ix = Index::build(&root);
        let mut got: Vec<_> = unlinked_in(&ix, "Fooz")
            .into_iter()
            .map(|m| {
                let u: Vec<u16> = m.text.encode_utf16().collect();
                let a = m.mcol.unwrap() as usize;
                (m.note, m.mcol.unwrap(), String::from_utf16(&u[a..a + m.mlen as usize]).unwrap())
            })
            .collect();
        got.sort();
        let w = |n: &str, c: u32, s: &str| (n.to_string(), c, s.to_string());
        assert_eq!(got, [w("U1", 13, "Fooz"), w("U2", 0, "Fooz"), w("U2", 15, "Fooz"), w("U3", 3, "fooz")]);
        let _ = fs::remove_dir_all(&root);
    }

    /// perfhunt P7: the parallel read in Index::build (above its 256-note
    /// threshold) yields the same names, contents, links and backlinks as a
    /// serial read of the same files — including an unreadable note (empty).
    #[test]
    fn index_build_parallel_matches_serial() {
        let root = tmp_vault("ixpar");
        for i in 0..600 {
            let d = if i % 3 == 0 { "sub/" } else { "" };
            let body = format!("n{i} [[n{}]] [[n{}|x]] #t{}\n", (i * 7) % 600, (i + 1) % 600, i % 5);
            fs::write(root.join(format!("{d}n{i}.md")), body).unwrap();
        }
        fs::create_dir_all(root.join("bad.md")).unwrap(); // a dir, not a note
        let ix = Index::build(&root);
        let names = index::notes_of(&root);
        assert_eq!(ix.names(), names.as_slice());
        let mut want_bl: std::collections::HashMap<String, Vec<String>> = Default::default();
        for n in &names {
            let c = fs::read_to_string(root.join(format!("{n}.md"))).unwrap_or_default();
            assert_eq!(ix.content(n), Some(c.as_str()), "{n}");
            let m = index::parse(c);
            assert_eq!(ix.links(n), m.links.as_slice(), "{n}");
            for l in &m.links {
                if let Some(j) = resolve(&names, l) {
                    if names[j] != *n {
                        want_bl.entry(names[j].clone()).or_default().push(n.clone());
                    }
                }
            }
        }
        for n in &names {
            let mut w = want_bl.remove(n).unwrap_or_default();
            w.sort();
            w.dedup();
            assert_eq!(ix.backlinks(n), w, "{n}");
        }
        let _ = fs::remove_dir_all(&root);
    }

    /// perfhunt P5: the cached suffix map answers exactly what resolve()'s
    /// scan answers, for every probe — exact names, basenames, deeper
    /// suffixes, the first-sorted tie-break, empty / doubled-slash oddities.
    #[test]
    fn suffix_map_matches_resolve_scan() {
        let mut notes: Vec<String> = [
            "A", "a/b/c", "b/c", "c", "x/c", "x//c", "café/Ünï", "Ünï", "d/e/f/g", "e/f/g",
            "B", "b", "z/B", "deep/a/b/c",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        notes.sort();
        let m = index::suffix_map(&notes);
        let probes = [
            "A", "B", "b", "c", "b/c", "a/b/c", "/c", "//c", "x/c", "Ünï", "café/Ünï", "g",
            "f/g", "e/f/g", "d/e/f/g", "/g", "Ghost", "a/b", "deep", "a", "c/", "",
        ];
        for p in probes {
            let want = resolve(&notes, p);
            let got = if p.is_empty() { None } else { m.get(p).copied() };
            assert_eq!(got, want, "probe {p:?}");
        }
    }

    /// perfhunt P4: the whole-note ASCII prefilter answers exactly what the
    /// per-line scan answers — misses, case-folded hits at both ends of the
    /// note, and the non-ASCII notes it must leave to the exact path.
    #[test]
    fn mentions_in_prefilter_is_exact() {
        use index::mentions_in;
        assert!(mentions_in("nothing here\nat all", "Link Target").is_empty());
        assert_eq!(mentions_in("LINK TARGET", "Link Target"), [(0, 0, 11)]);
        assert_eq!(mentions_in("x\nyy link targeT", "Link Target"), [(1, 3, 11)]);
        assert!(mentions_in("Link Targe", "Link Target").is_empty());
        // non-ASCII note: the exact path, unchanged — a length-changing fold
        // (U+212A KELVIN SIGN -> 'k') keeps the case-sensitive line match
        assert!(mentions_in("\u{212A}ey", "key").is_empty());
        assert!(mentions_in("\u{212A} key", "Key").is_empty());
        assert_eq!(mentions_in("\u{212A} Key", "Key"), [(0, 4, 3)]);
        assert_eq!(mentions_in("café key", "Key"), [(0, 6, 3)]);
        // non-ASCII needle: exact path
        assert_eq!(mentions_in("a Café b", "café"), [(0, 2, 5)]);
    }

    /// rvtask R2 / A3: every reading-view task box carries the 0-based FILE line
    /// of its "[" — duplicates by position, nested / quoted / callout / numbered
    /// by their own line; custom statuses are checked tasks (Q2); LP unchanged.
    #[test]
    fn render_task_data_line() {
        let md = "# T\n\
                  \n\
                  - [ ] same\n\
                  - [ ] same\n\
                  - [x] done\n\
                  - [X] caps\n\
                  \x20   - [ ] nested4\n\
                  \x20       - [x] nested8\n\
                  \n\
                  > - [ ] quoted\n\
                  \n\
                  > [!note]\n\
                  > - [ ] callout\n\
                  \n\
                  1. [ ] one\n\
                  2. [x] two\n\
                  \n\
                  - [/] half\n\
                  - [-] cancel\n\
                  - [>] fwd\n\
                  - [?] q\n";
        let h = render_with(md, &[], &[], true);
        let lines: Vec<&str> = h.split("data-line=\"").skip(1).map(|s| &s[..s.find('"').unwrap()]).collect();
        assert_eq!(lines, ["2", "3", "4", "5", "6", "7", "9", "12", "14", "15", "17", "18", "19", "20"], "{h}");
        // line N really holds a task marker in the source (the click target)
        let src: Vec<&str> = md.lines().collect();
        for l in &lines {
            let s = src[l.parse::<usize>().unwrap()];
            assert!(s.contains("] "), "line {l} = {s:?}");
        }
        // duplicates: two distinct boxes, two distinct lines, same text
        assert!(h.contains(r#"<input type="checkbox" data-line="2"/>same"#), "{h}");
        assert!(h.contains(r#"<input type="checkbox" data-line="3"/>same"#), "{h}");
        // status byte from the SOURCE: x vs X distinguishable, both checked
        assert!(h.contains(r#"<li class="task-list-item is-checked" data-task="x"><input type="checkbox" checked="" data-line="4"/>done"#), "{h}");
        assert!(h.contains(r#"data-task="X"><input type="checkbox" checked="" data-line="5"/>caps"#), "{h}");
        assert!(h.contains(r#"<li class="task-list-item" data-task=""><input type="checkbox" data-line="6"/>nested4"#), "{h}");
        // numbered
        assert!(h.contains(r#"<ol>"#) && h.contains(r#"data-line="14"/>one"#) && h.contains(r#"checked="" data-line="15"/>two"#), "{h}");
        // custom statuses: checked, marker stripped from the text
        assert!(h.contains(r#"data-task="/"><input type="checkbox" checked="" data-line="17"/>half"#), "{h}");
        assert!(h.contains(r#"data-task="&gt;"><input type="checkbox" checked="" data-line="19"/>fwd"#), "{h}");
        assert!(!h.contains("[/]") && !h.contains("[-]") && !h.contains("[?]"), "{h}");
        // R1: reading-view boxes are ENABLED (clickable); every box, none disabled
        assert!(!h.contains("disabled"), "{h}");
        // not tasks: a wikilink or a word in brackets without a following space
        let n = render_with("- [[Ideas]] x\n- [ab] y\n- [a]b\n", &["Ideas".to_string()], &[], true);
        assert!(!n.contains("checkbox"), "{n}");
        // LP (reading=false) is unchanged: no data-line, custom status stays text
        let lp = render_with("- [ ] a\n- [/] b\n", &[], &[], false);
        assert!(lp.contains(r#"<li><input disabled="" type="checkbox"/>a</li>"#) && lp.contains("[/] b") && !lp.contains("data-line"), "{lp}");
        // a block id after a custom marker still splits
        let b = render_with("- [/] part ^b1\n", &[], &[], true);
        assert!(b.contains(r#"data-line="0"/>part<span class="blockid" data-bid="b1">"#), "{b}");
    }

    #[test]
    fn render_math_spans_for_the_math_renderer() {
        // #185: the m185 stock fixture. $..$ -> span.math-inline, $$..$$ -> span.math-display (TeX
        // escaped as text; ui/mathview.js typesets them); "$ a$", "\$5" and code stay text
        let h = render_with("Inline $e^{i\\pi}+1=0$ and $ a$ and \\$5 and `$x$`.\n\n$$\n\\int_0^1 x^2\\,dx = \\frac13\n$$\n", &[], &[], true);
        assert!(h.contains(r#"<span class="math math-inline">e^{i\pi}+1=0</span>"#), "{h}");
        assert!(h.contains(r#"<span class="math math-display">"#) && h.contains(r"\frac13"), "{h}");
        assert!(h.contains("and $ a$ and $5 and <code>$x$</code>"), "{h}");
        assert_eq!(h.matches("class=\"math ").count(), 2, "{h}");
        // hostile TeX is escaped text inside the span, never markup
        let x = render_with("$<img src=x onerror=alert(1)>$", &[], &[], true);
        assert!(!x.contains("<img") && x.contains("&lt;img"), "{x}");
    }

    #[test]
    fn render_marks_unresolved() {
        let notes = vec!["Ideas".to_string(), "sub/Nested".to_string()];
        let h = render_md("[[Ideas]] [[Nested]] [[Nope]]", &notes);
        assert!(h.contains(r#"class="wiki" data-note="Ideas""#));
        assert!(h.contains(r#"class="wiki" data-note="Nested""#)); // basename resolve
        assert!(h.contains(r#"class="wiki wiki-unresolved" data-note="Nope""#));
    }

    #[test]
    fn render_resolves_md_suffixed_link() {
        // plug-top5: dataview renders its file links as [[Projects/Alpha.md|Alpha]]; Obsidian resolves
        // a target written with its .md extension to that note
        let notes = vec!["Projects/Alpha".to_string()];
        let h = render_md("[[Projects/Alpha.md|Alpha]] [[Alpha.md]] [[Nope.md]] [[.md]]", &notes);
        assert!(h.contains(r#"class="wiki" data-note="Projects/Alpha.md""#), "{h}");
        assert!(h.contains(r#"class="wiki" data-note="Alpha.md""#), "{h}");
        assert!(h.contains(r#"class="wiki wiki-unresolved" data-note="Nope.md""#), "{h}");
        assert_eq!(index::resolve(&notes, "Projects/Alpha.md"), Some(0));
        assert_eq!(index::resolve(&notes, ".md"), None);
    }

    #[test]
    fn render_neutralizes_raw_html() {
        // H1 (docs/security-review.md): raw/inline HTML must render inert
        let h = render_md("hi <img src=x onerror=alert(1)> there", &[]);
        assert!(!h.contains("<img"), "raw inline html leaked: {h}");
        assert!(h.contains("&lt;img"));
        let h = render_md("<script>alert(1)</script>", &[]);
        assert!(!h.contains("<script"), "html block leaked: {h}");
        // ...but code blocks still render their (escaped) content normally
        let h = render_md("```\n<b>code</b>\n```", &[]);
        assert!(h.contains("<pre><code>") && h.contains("&lt;b&gt;"));
    }

    #[test]
    fn render_keeps_http_mailto_anchors() {
        // S1: allowed schemes -> our own anchor: class ext, rel noopener
        let h = render_md("[ext](https://example.com/a?b=1&c=2) [m](mailto:a@b.c) [h](HTTP://x.y)", &[]);
        assert!(h.contains(r#"<a href="https://example.com/a?b=1&amp;c=2" class="ext" rel="noopener">ext</a>"#), "{h}");
        assert!(h.contains(r#"<a href="mailto:a@b.c" class="ext" rel="noopener">m</a>"#), "{h}");
        assert!(h.contains(r#"<a href="HTTP://x.y" class="ext" rel="noopener">h</a>"#), "{h}");
        // autolink + title survive too
        let h = render_md(r#"<https://a.b> [t](https://c.d "Ti")"#, &[]);
        assert!(h.contains(r#"class="ext" rel="noopener">https://a.b</a>"#), "{h}");
        assert!(h.contains(r#"rel="noopener" title="Ti">t</a>"#), "{h}");
        // reading mode identical
        assert!(render_with("[x](https://q)", &[], &[], true).contains(r#"class="ext""#));
        // R29.10 (operator decision, 2026-09-12): a REMOTE image mints NOTHING.
        // The same URL as a LINK still works — that is the point of scoping the
        // refusal to images, and extlink asserts it end to end. The <img> that
        // used to be asserted here is now the mutation of
        // docs/negctl-remote-img/; the rule lives in
        // remote_images_never_mint_an_img_element.
        let h = render_md("![pic](https://img.x/a.png)", &[]);
        assert!(!h.contains("<img"), "a remote image minted an element: {h}");
        assert!(!h.contains("img.x"), "a remote URL reached the DOM: {h}");
        assert!(!h.contains(IMG_SCHEME), "remote image must not ride our scheme: {h}");
    }

    /// R29.6 — what the index calls a vault image. This list is what BOTH
    /// renderers resolve against, so anything wrongly in it is a URL the
    /// webview will ask for: hidden dirs, symlinks and non-image extensions
    /// must stay out, and the extension set must match the byte server's.
    #[cfg(unix)]
    #[test]
    fn index_lists_vault_images_only() {
        use std::os::unix::fs::symlink;
        // the renderer's allowlist and the byte server's table cannot drift:
        // a name the index resolves but serve_image refuses is a broken image
        let served: Vec<&str> = IMG_TYPES.iter().map(|(e, _)| *e).collect();
        assert_eq!(served, index::IMG_EXTS.to_vec(), "IMG_TYPES vs index::IMG_EXTS");
        let root = tmp_vault("imgidx");
        let outside = std::env::temp_dir().join(format!("opensidian-imgout-{}", std::process::id()));
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.png"), b"out").unwrap();
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::create_dir_all(root.join(".hidden")).unwrap();
        for (p, b) in [
            ("A.md", "note"),
            ("pic.png", "x"),
            ("UP.JPG", "x"),
            ("sub/nested.webp", "x"),
            (".hidden/h.png", "x"),
            ("doc.svg", "x"),
            ("notes.txt", "x"),
        ] {
            fs::write(root.join(p), b).unwrap();
        }
        symlink(outside.join("secret.png"), root.join("link.png")).unwrap();
        let ix = Index::build(&root);
        assert_eq!(ix.images(), ["UP.JPG", "doc.svg", "pic.png", "sub/nested.webp"], "{:?}", ix.images());
        assert_eq!(ix.names(), ["A"], "images must never become notes");
        let _ = fs::remove_dir_all(&outside);
    }

    /// the two halves must MEET: whatever url the renderer emits, the byte
    /// server must serve — and only that. A pct_encode/pct_decode mismatch
    /// would show up here as a broken image in the app and nowhere else.
    #[test]
    fn rendered_img_url_round_trips_through_the_byte_server() {
        let root = tmp_vault("imgtrip");
        fs::create_dir_all(root.join("sub")).unwrap();
        let png = b"\x89PNG\r\n\x1a\n-solid";
        for p in ["pic.png", "my pic.png", "sub/nested.webp"] {
            fs::write(root.join(p), png).unwrap();
        }
        let ix = Index::build(&root);
        for md in ["![](pic.png)", "![[pic.png]]", "![](my%20pic.png)", "![[my pic.png]]", "![[nested.webp]]"] {
            let h = render_with(md, &[], ix.images(), true);
            let i = h.find("src=\"").unwrap_or_else(|| panic!("no img for {md}: {h}")) + 5;
            let url = h[i..].split('"').next().unwrap();
            let target = url.strip_prefix(&custom_scheme_url(IMG_SCHEME, "")).expect(url);
            // exactly the path the protocol handler passes to serve_image
            let (mime, bytes) = serve_image(&root, target).unwrap_or_else(|| panic!("{md} -> {url} served nothing"));
            assert_eq!(bytes, png, "{md}");
            assert!(mime.starts_with("image/"), "{md}: {mime}");
        }
    }

    /// R29.1/R29.2/R29.3/R29.4/R29.5 — the READING-MODE renderer. Both syntaxes
    /// go through ONE resolver (index::resolve over the index's image list), so
    /// what they cannot resolve they cannot emit a URL for.
    #[test]
    fn render_images_resolve_through_the_index() {
        let imgs: Vec<String> = ["pic.png", "sub/nested.png", "my pic.png", "q\"t.png", "up.JPG"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let src = |h: &str| -> String {
            let i = h.find("src=\"").expect("no src") + 5;
            h[i..].split('"').next().unwrap().to_string()
        };
        // images resolve against the INDEX IMAGE LIST, not the note list
        let rmd = |c: &str| render_with(c, &[], &imgs, false);
        // R29.2 relative path, alt preserved and escaped
        let h = rmd("![a pic](pic.png)");
        assert_eq!(src(&h), custom_scheme_url(IMG_SCHEME, "pic.png"), "{h}");
        assert!(h.contains(r#"alt="a pic""#), "{h}");
        // subfolder: full path AND bare basename resolve to the same file
        let full = rmd("![](sub/nested.png)");
        let bare = rmd("![](nested.png)");
        assert_eq!(src(&full), custom_scheme_url(IMG_SCHEME, "sub/nested.png"), "{full}");
        assert_eq!(src(&bare), src(&full), "basename must resolve like the path");
        // R29.1: the wikilink embed form agrees with the markdown form, exactly
        assert_eq!(src(&rmd("![[pic.png]]")), src(&rmd("![](pic.png)")));
        assert_eq!(src(&rmd("![[nested.png]]")), src(&full));
        assert!(!rmd("![[pic.png]]").contains('!'), "bang leaked as text");
        // R29.3: %20 resolves and comes back percent-ENCODED in the url
        let h = rmd("![](my%20pic.png)");
        assert_eq!(src(&h), custom_scheme_url(IMG_SCHEME, "my%20pic.png"), "{h}");
        // R29.3 second half: a RAW space is not an image at all (pulldown), text
        let h = rmd("![](my pic.png)");
        assert!(!h.contains("<img") && h.contains("![](my pic.png)"), "{h}");
        // case-insensitive extension is still an embed target
        assert!(rmd("![[up.JPG]]").contains("<img"), "ext case");
        // a quote in a vault filename cannot break out of the src attribute
        assert!(src(&rmd("![[q\"t.png]]")).ends_with("q%22t.png"));
        // R29.5: an ESCAPE is indistinguishable from a typo, and serves no url
        for t in [
            "../../../etc/passwd",
            "../outside.png",
            "/etc/passwd",
            "..%2f..%2fpic.png",
            "%2e%2e%2fpic.png",
            ".hidden/pic.png",
            "sub/../../pic.png",
        ] {
            for h in [rmd(&format!("![]({t})")), rmd(&format!("![[{t}]]"))] {
                assert!(!h.contains("<img"), "{t} produced an image: {h}");
                assert!(!h.contains(IMG_SCHEME), "{t} produced a url: {h}");
            }
        }
        // R29.4: missing -> Obsidian's banner, verbatim, and NO element to load
        for m in ["![](nope.png)", "![[nope.png]]"] {
            let h = rmd(m);
            assert!(h.contains("\u{201c}nope.png\u{201d} could not be found."), "{m}: {h}");
            assert!(!h.contains("<img") && !h.contains(IMG_SCHEME), "{m}: {h}");
        }
        // the banner escapes the target it echoes back
        let h = rmd(r#"![[x" onerror="alert(1).png]]"#);
        assert!(!h.contains("onerror=\"alert") && h.contains("&quot;"), "{h}");
        // note embeds are NOT image embeds (requirements.md:410): still a link
        let h = render_md("![[Second Note]]", &["Second Note".to_string()]);
        assert!(h.contains(r#"class="wiki""#) && !h.contains("<img"), "{h}");
        // both Rust modes (reading view, live-preview block batch) agree
        let note = "![[pic.png]] ![](sub/nested.png) ![](nope.png)";
        assert_eq!(
            render_with(note, &[], &imgs, true),
            render_with(note, &[], &imgs, false),
            "reading view and block render disagree"
        );
    }

    #[test]
    fn render_drops_bad_schemes_to_text() {
        // S1: javascript:/data:/file:/vbscript:/relative -> literal text, no anchor at all
        // (listlinks REQ-3: an in-vault note target `[x](Note.md)` / `[x](#h)` is now an
        // INTERNAL wiki anchor with href="#" — see md_links_render_internal; `..` stays literal)
        for src in [
            "[js](javascript:alert(1))",
            "[d](data:text/html,<b>x</b>)",
            "[f](file:///etc/passwd)",
            "[v](vbscript:msgbox)",
            "[r](../../etc/passwd)",
            "[sp]( javascript:alert(1))",
            "[tab](java\tscript:alert(1))",
            "<javascript:alert(1)>",
        ] {
            let h = render_md(src, &[]);
            assert!(!h.contains("<a "), "anchor leaked for {src}: {h}");
            assert!(!h.contains("href"), "href leaked for {src}: {h}");
        }
        let h = render_md("[js](javascript:alert(1))", &[]);
        assert!(h.contains("[js](javascript:alert(1))"), "literal expected: {h}");
        let h = render_md("![x](file:///etc/hostname) ![y](javascript:alert(1)) ![z](data:image/png;base64,AAAA)", &[]);
        assert!(!h.contains("<img"), "img leaked: {h}");
        assert!(h.contains("![x](file:///etc/hostname)"), "{h}");
        // label text still escaped (push_html Text), url text too
        let h = render_md("[<b>](javascript:'<s>')", &[]);
        assert!(!h.contains("<b>") && !h.contains("<s>"), "{h}");
        // wikilinks / tags unaffected
        let h = render_md("[[Ideas]] #tag [x](javascript:1)", &["Ideas".into()]);
        assert!(h.contains(r#"class="wiki""#) && h.contains(r#"class="tag""#), "{h}");
    }


    /// listlinks REQ-3: `[label](Note.md)` renders as the SAME anchor a wikilink
    /// gets — class wiki, href="#", target only in data-note. MUTATE TO CHECK:
    /// drop the `md_link_internal_ok` branch in render_with_br -> raw text, RED.
    #[test]
    fn md_links_render_internal() {
        let notes = vec!["Alpha".to_string(), "sub/My Note".to_string()];
        let h = render_with("- [md alpha](Alpha.md)", &notes, &[], true);
        assert!(h.contains(r##"<a href="#" class="wiki" data-note="Alpha" data-anchor="">md alpha</a>"##), "{h}");
        let h = render_with("[n](sub/My%20Note.md#Head)", &notes, &[], true);
        assert!(h.contains(r##"class="wiki" data-note="sub/My Note" data-anchor="Head">n</a>"##), "{h}");
        let h = render_with("[g](Ghost.md)", &notes, &[], true);
        assert!(h.contains(r#"class="wiki wiki-unresolved" data-note="Ghost""#), "{h}");
        let h = render_with("[here](#Top)", &notes, &[], true);
        assert!(h.contains(r##"class="wiki" data-note="" data-anchor="Top">here</a>"##), "{h}");
        // never an href to the target, never a traversal
        for src in ["[r](../../etc/passwd)", "[r](/etc/passwd)", "[r](a/../../b.md)", "[c](a%3Ab.md)"] {
            let h = render_with(src, &notes, &[], true);
            assert!(!h.contains("<a "), "anchor for {src}: {h}");
        }
        let h = render_with(r#"[<b>](x"><s>.md)"#, &notes, &[], true);
        assert!(!h.contains("<b>") && !h.contains("<s>"), "{h}");
    }

    /// listlinks REQ-4: bare http(s) URLs in text are external links (Obsidian
    /// autolinks them); not in code, not inside another link's label, trailing
    /// punctuation is not part of the URL. MUTATE TO CHECK: pass urls=false
    /// everywhere -> plain text, RED.
    #[test]
    fn bare_urls_autolink() {
        let h = render_with("- https://example.com", &[], &[], true);
        assert!(h.contains(r#"<a href="https://example.com" class="ext" rel="noopener">https://example.com</a>"#), "{h}");
        let h = render_with("see http://a.b/c?d=1&e=2. then (https://x.y/z_(w)) end", &[], &[], true);
        assert!(h.contains(r#"href="http://a.b/c?d=1&amp;e=2""#), "{h}");
        assert!(h.contains(r#">http://a.b/c?d=1&amp;e=2</a>. then"#), "{h}");
        assert!(h.contains(r#"href="https://x.y/z_(w)""#), "{h}");
        let h = render_with("`https://code.example` and\n\n```\nhttps://block.example\n```", &[], &[], true);
        assert!(!h.contains("<a "), "code autolinked: {h}");
        let h = render_with("[label https://in.label](https://dest.example)", &[], &[], true);
        assert_eq!(h.matches("<a ").count(), 1, "nested anchor: {h}");
        let h = render_with("xhttps://no.example and https:// and #tag https://t.example/#frag", &[], &[], true);
        assert_eq!(h.matches("class=\"ext\"").count(), 1, "{h}");
        assert!(h.contains(r#"class="tag" data-tag="tag""#), "{h}");
        assert!(h.contains(r#"href="https://t.example/#frag""#), "{h}");
        let h = render_with(r#"https://e.example/"><script>"#, &[], &[], true);
        assert!(!h.contains("<script>"), "{h}");
    }
    /* #144 toggle 3: "any new network feature must go through the same choke point", as a test.
       (a) a network constructor appears ONLY in the three allow-listed functions; (b) each of
       those is reached only through a caller that asks net_allowed first. */
    #[test]
    fn every_outbound_path_goes_through_the_choke_point() {
        // production code only: drop every top-level `#[cfg(test)] mod x { … }` block (and `mod x;` lines)
        fn code(s: &str) -> String {
            let (mut out, mut skip, mut prev_test) = (String::new(), false, false);
            for l in s.lines() {
                if skip {
                    if l == "}" {
                        skip = false;
                    }
                } else if prev_test && (l.starts_with("mod ") || l.starts_with("pub mod ")) {
                    skip = !l.trim_end().ends_with(';');
                } else if l.trim() != "#[cfg(test)]" {
                    out.push_str(l);
                    out.push('\n');
                }
                prev_test = l.trim() == "#[cfg(test)]";
            }
            out
        }
        fn body<'a>(s: &'a str, head: &str) -> &'a str {
            let a = s.find(head).unwrap_or_else(|| panic!("{head} not found"));
            let e = s[a..].find("\n}\n").map(|e| a + e).unwrap_or(s.len());
            &s[a..e]
        }
        // WinHttpConnect: the Windows client (http_win.rs), reached only from plugin_store::http_get
        let net = ["soup::Session::", "TcpStream::connect", "TcpListener::bind", "UdpSocket::", "WinHttpConnect("];
        let allowed = [("plugin_store.rs", "pub fn http_get("), ("http_win.rs", "pub fn get("), ("http_win.rs", "fn get_by("), ("desk_http.rs", "fn connect("), ("desk_net.rs", "fn listen(")];
        let dir = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src"));
        let mut files = 0;
        for ent in fs::read_dir(dir).unwrap().flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if !name.ends_with(".rs") {
                continue;
            }
            files += 1;
            let c = code(&fs::read_to_string(ent.path()).unwrap());
            // the byte ranges of the allow-listed function bodies in this file
            let ok: Vec<(usize, usize)> = allowed
                .iter()
                .filter(|(f, _)| *f == name)
                .flat_map(|(_, h)| c.match_indices(h).map(|(a, _)| (a, c[a..].find("\n}\n").map(|e| a + e).unwrap_or(c.len()))).collect::<Vec<_>>())
                .collect();
            let mut at = 0;
            for l in c.lines() {
                let t = l.trim_start();
                let comment = t.starts_with("//") || t.starts_with('*') || t.starts_with("/*");
                if !comment && net.iter().any(|n| l.contains(n)) {
                    assert!(ok.iter().any(|(a, e)| (*a..*e).contains(&at)), "{name}: a network constructor outside the choke-point functions: {l}");
                }
                at += l.len() + 1;
            }
        }
        assert!(files > 20, "the source scan found {files} files");
        // plugin_store::http_get (every cfg variant) asks before it builds a session
        let ps = code(include_str!("plugin_store.rs"));
        assert!(ps.matches("pub fn http_get(").count() >= 1);
        for (a, _) in ps.match_indices("pub fn http_get(") {
            let b = &ps[a..a + ps[a..].find("\n}\n").unwrap()];
            let chk = b.find("crate::net_allowed(what)?").expect("http_get without the choke point");
            if let Some(s) = b.find("Session::new") {
                assert!(chk < s, "http_get builds its session before the check");
            }
        }
        // the other two are reached only from their commands, which ask first
        let m = code(include_str!("main.rs"));
        for (call, cmd) in [("desk_http::request(", "async fn desk_http_request("), ("desk_net::listen_trusted(", "fn desk_net_listen(")] {
            let b = body(&m, cmd);
            let at = b.find(call).unwrap_or_else(|| panic!("{cmd} does not call {call}"));
            assert!(b[..at].contains("net_allowed("), "{cmd} calls {call} before net_allowed");
            assert!(b[..at].contains("plugin_net_allowed("), "{cmd} calls {call} before plugin_net_allowed (#144 toggle 2)");
            assert_eq!(m.matches(call).count(), 1, "{call} has another caller in main.rs");
        }
        for ent in fs::read_dir(dir).unwrap().flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name.ends_with(".rs") && name != "main.rs" && name != "desk_http.rs" && name != "desk_net.rs" {
                let c = code(&fs::read_to_string(ent.path()).unwrap());
                assert!(!c.contains("desk_http::request(") && !c.contains("listen_trusted("), "{name} reaches a plugin network path directly");
            }
        }
        // the browser: open_external confirms while offline, desk_shell refuses plugin URL opens
        assert!(body(&m, "async fn open_external(").contains("net_allowed("));
        let sh = body(&m, "async fn desk_shell(");
        assert!(sh.find("net_allowed(").unwrap() < sh.find("shell_open(").unwrap());
    }

    #[test]
    fn open_external_rejects_non_http() {
        for u in ["javascript:alert(1)", "file:///etc/passwd", "data:text/html,x", "vbscript:x", "../x", "#h", "", "ftp://a.b"] {
            assert!(check_external(u).is_err(), "accepted {u}");
            assert!(open_external_now(u.to_string()).is_err(), "command accepted {u}");
        }
        for u in ["https://example.com", "http://a.b/c", "mailto:x@y.z", "HTTPS://A.B"] {
            assert!(check_external(u).is_ok(), "rejected {u}");
        }
        assert_eq!(url_scheme("javascript:x").as_deref(), Some("javascript"));
        assert_eq!(url_scheme("no-scheme/path"), None);
        assert_eq!(url_scheme("1http://x"), None);
        assert!(!ext_ok("mailto:a@b", true)); // images: no scheme at all (R29.10)
        for u in ["https://example.com/x.png", "http://example.com/y.png", "HTTPS://A.B/z.png"] {
            assert!(!ext_ok(u, true), "an image was allowed a remote src: {u}");
            assert!(ext_ok(u, false), "the same url must still open as a LINK: {u}");
        }
    }

    /// R29.10 layer 1 (the renderer). The CSP is layer 2 and is pinned by
    /// csp_is_exactly_this_string_and_no_remote_image_origin — neither test
    /// knows about the other, which is the whole point of two layers.
    ///
    /// MUTATE TO CHECK: restore the remote branch in `ext_ok`
    /// (`matches!(url_scheme(url).as_deref(), Some("http" | "https")) || …`)
    /// and this goes red on `<img src="https://example.com/x.png">`.
    #[test]
    fn remote_images_never_mint_an_img_element() {
        let md = "![a](https://example.com/x.png)\n\n![b](http://example.com/y.png)\n\n\
                  ![c](HTTPS://EXAMPLE.COM/z.png)\n";
        for reading in [true, false] {
            // the vault DOES hold an x.png: a remote target must not be able to
            // borrow a local file's bytes either (resolve is never reached).
            let h = render_with(md, &[], &["x.png".to_string()], reading);
            let lo = h.to_ascii_lowercase(); // the third target is UPPERCASE on purpose
            assert!(!h.contains("<img"), "reading={reading}: a remote target minted an <img>: {h}");
            assert!(!lo.contains("http"), "reading={reading}: a remote URL reached the DOM: {h}");
            assert!(!lo.contains("example.com"), "reading={reading}: the host leaked: {h}");
            assert_eq!(
                h.matches("class=\"imgmiss\"").count(),
                3,
                "reading={reading}: want R29.4's banner for each remote image: {h}"
            );
            assert!(
                h.contains("\u{201c}remote image\u{201d} was blocked.") && !h.contains("could not be found"),
                "reading={reading}: a remote image is BLOCKED, not missing (PR #193 review): {h}"
            );
            // S4/extlink is NOT affected: the same url is still a working link.
            let l = render_with("[text](https://example.com/x.png)", &[], &[], reading);
            assert!(
                l.contains("<a href=\"https://example.com/x.png\" class=\"ext\""),
                "reading={reading}: a non-image external link stopped working: {l}"
            );
        }
        // S1 unchanged: any other scheme is still literal text, not a banner
        // (smoke `imgsec`/ZJ-File asserts the census publishes no [xi:] token).
        let f = render_with("![d](file:///etc/passwd)", &[], &[], true);
        assert!(!f.contains("imgmiss") && !f.contains("<img"), "file:// image changed shape: {f}");
        assert!(f.contains("![d](file:///etc/passwd)"), "file:// image is no longer literal text: {f}");
    }

    /// #144 toggle 1 (Load external resources), layer 1. Off (the default, every
    /// test above): R29.10 unchanged plus the banner names the toggle. On: an https
    /// target mints ONE element carrying the URL (img / audio / video by extension),
    /// http:// stays a banner, and a link / a non-http scheme is unaffected.
    #[test]
    fn remote_media_toggle_mints_https_only_when_on() {
        let md = "![a](https://example.com/x.png)\n\n![b](http://example.com/y.png)\n\n\
                  ![c](https://example.com/s.mp3)\n\n![d](https://example.com/v.mp4?t=1)\n";
        for reading in [true, false] {
            let off = render_with(md, &[], &[], reading);
            assert!(!off.contains("example.com"), "reading={reading}: off leaked the host: {off}");
            assert_eq!(off.matches("data-sec=\"remoteMedia\"").count(), 4, "{off}");
            assert!(off.contains("Load external resources is off"), "off banner does not name the toggle: {off}");
            // PR #193 review: the target was refused on purpose — say so, never "could not be found"
            assert_eq!(off.matches("\u{201c}remote image\u{201d} was blocked.").count(), 4, "{off}");
            assert!(!off.contains("could not be found"), "off banner calls a blocked image missing: {off}");
            let on = security::with_remote(true, || render_with(md, &[], &[], reading));
            assert!(on.contains("\u{201c}remote image\u{201d} was blocked.") && !on.contains("could not be found"), "{on}");
            assert!(on.contains(r#"<img class="rimg" src="https://example.com/x.png" alt="a" loading="lazy" referrerpolicy="no-referrer">"#), "{on}");
            assert!(on.contains(r#"<audio class="rmedia" controls preload="none" src="https://example.com/s.mp3""#), "{on}");
            assert!(on.contains(r#"<video class="rmedia" controls preload="none" src="https://example.com/v.mp4?t=1""#), "{on}");
            assert!(!on.contains("http://example.com"), "http:// minted or leaked: {on}");
            assert_eq!(on.matches("only https:// addresses load").count(), 1, "{on}");
        }
        // an attribute break-out in the URL is escaped, never a second attribute
        let h = security::with_remote(true, || render_with("![x](https://e.x/a\"onerror=\"x.png)", &[], &[], true));
        assert!(!h.contains("\"onerror="), "{h}");
        // other schemes are S1's business either way
        let f = security::with_remote(true, || render_with("![d](file:///etc/passwd)", &[], &[], true));
        assert!(!f.contains("<img") && !f.contains("data-sec"), "{f}");
    }

    /// #144 toggle 4 (Render media). On (default, every test above): unchanged. Off: each
    /// resolved image / PDF / audio embed — both syntaxes, both renderers — is ONE placeholder
    /// naming the file and the toggle, with no opensidian-img: URL, no data-pdf, no audio span;
    /// an unresolved target keeps R29.4's banner (off reveals nothing a typo would not).
    /// And the backend refusals sit FIRST in media_read, pdf_info and the scheme handler.
    #[test]
    fn vault_media_toggle_paints_placeholders_and_refuses_first() {
        let imgs = vec!["pic.png".to_string(), "sub/doc.pdf".to_string()];
        let md = "![[pic.png]]\n\n![x](sub/doc.pdf#page=2)\n\n![[rec.mp3]]\n\n![](a%20b.webm)\n\n![[gone.png]]\n";
        for reading in [true, false] {
            let on = render_with(md, &[], &imgs, reading);
            assert!(on.contains(&custom_scheme_url(IMG_SCHEME, "pic.png")) && on.contains("data-pdf=\"sub/doc.pdf\""), "{on}");
            assert!(!on.contains("vaultMedia"), "{on}");
            let off = security::with_media(false, || render_with(md, &[], &imgs, reading));
            assert!(!off.contains(IMG_SCHEME) && !off.contains("data-pdf") && !off.contains("audio-embed"), "reading={reading}: {off}");
            assert_eq!(off.matches("data-sec=\"vaultMedia\"").count(), 4, "{off}");
            for n in ["pic.png \u{2014} ", "doc.pdf \u{2014} ", "rec.mp3 \u{2014} ", "a b.webm \u{2014} "] {
                assert!(off.contains(n), "{n} missing: {off}");
            }
            assert!(!off.contains("sub/doc.pdf"), "the folder path reached the DOM: {off}");
            assert_eq!(off.matches("media rendering is off").count(), 4, "{off}");
            assert!(off.contains("(Settings › Security › Render media)"), "{off}");
            assert!(off.contains("\u{201c}gone.png\u{201d} could not be found."), "{off}");
        }
        // a name is escaped, never markup
        let h = security::with_media(false, || audio_html("<b>x.mp3", ""));
        assert!(!h.contains("<b>") && h.contains("&lt;b&gt;x.mp3"), "{h}");
        // refusal first: before the vault is resolved / a byte read / the worker queued
        let src = include_str!("main.rs");
        for (head, ask) in [
            ("fn media_read(", "media_allowed(\"media_read\")?"),
            ("async fn pdf_info(", "media_allowed(\"pdf_info\")?"),
            (".register_asynchronous_uri_scheme_protocol(IMG_SCHEME", "media_allowed(IMG_SCHEME)"),
        ] {
            let a = src.find(head).unwrap_or_else(|| panic!("{head}"));
            let b = &src[a..];
            let q = b.find(ask).unwrap_or_else(|| panic!("{head} does not ask {ask}"));
            for later in ["cur_vault(", "pdf::queue", "serve_image("] {
                if let Some(l) = b.find(later) {
                    assert!(q < l, "{head}: {later} runs before the toggle 4 check");
                }
            }
        }
    }

    /// #281: the boot theme decision is on <html> before the first paint
    #[test]
    fn theme_init_js_puts_the_boot_theme_on_html() {
        let d = theme_init_js(Some("dark"));
        assert!(d.contains("var s=\"dark\";"), "{d}");
        let l = theme_init_js(Some("light"));
        assert!(l.contains("var s=\"light\";"), "{l}");
        // no stored choice -> the system signal decides, exactly as bootTheme()/systemTheme()
        let n = theme_init_js(None);
        assert!(n.contains("var s=null;"), "{n}");
        assert!(n.contains("matchMedia(\"(prefers-color-scheme: dark)\").matches?\"dark\":\"light\""), "{n}");
        for js in [&d, &l, &n] {
            assert!(js.contains("document.documentElement.setAttribute(\"data-theme\",t)"), "{js}");
            assert!(js.starts_with("(function(){") && js.ends_with("})();"), "not one self-contained statement: {js}");
            assert!(!js.contains("document.body"), "body does not exist at document start: {js}");
        }
    }

    /// #281 negative: junk / hostile stored values never reach the script text (closed set)
    #[test]
    fn theme_init_js_ignores_non_mode_values() {
        let none = theme_init_js(None);
        for junk in ["", "Dark", "LIGHT", "system", "\"};alert(1);//", "</script><script>x()</script>", "light ", " dark"] {
            let js = theme_init_js(Some(junk));
            assert_eq!(js, none, "stored {junk:?} was not treated as 'no choice'");
            // the equality above is the guarantee; this names a leak directly. Skip values that
            // are already text of the no-choice script (" dark" is in "prefers-color-scheme: dark").
            assert!(junk.is_empty() || none.contains(junk) || !js.contains(junk), "stored {junk:?} leaked into the init script");
        }
    }

    /// #281 startup reveal, the wiring around reveal.rs (whose own tests prove the gate + timer):
    /// a vault boot starts hidden AND arms the fail-open timer; the UI reveals after the tabs are
    /// in and BEFORE the community plugins load, unawaited — so a hung plugin cannot hold it.
    #[test]
    fn boot_reveal_wiring_fails_open_and_precedes_plugins() {
        let src = include_str!("main.rs");
        let m = &src[src.find(concat!("} else if let Some(p) = ", "&init {")).expect("vault-boot branch")..];
        let m = &m[..m.find("\n    }\n").expect("end")];
        assert!(m.contains("wc.visible = false;") && m.contains("BOOT_GATE.arm();"), "a vault boot window is not created hidden + armed");
        assert!(src.contains(concat!("reveal::arm_fallback(&BOOT_GATE, reveal::", "FALLBACK,")), "no fail-open timer armed in setup");
        let wr = &src[src.find("fn winsize_restore(").expect("winsize_restore")..];
        let wr = &wr[..wr.find("\n}\n").expect("end")];
        assert!(!wr.contains(concat!("w.sh", "ow()")), "winsize_restore maps the window before the UI is in");
        let ui = include_str!("../../ui/main.js");
        let ev = &ui[ui.find("async function enterVault()").expect("enterVault")..];
        let ev = &ev[..ev.find("\n}\n").expect("end")];
        let r = ev.find(concat!("inv(\"boot_", "reveal\").catch(")).expect("enterVault never reveals (unawaited)");
        assert!(!ev[..r].trim_end().ends_with("await"), "the reveal is awaited");
        let tabs = ev.find("await wsApply(").expect("restore");
        let plg = ev.find("__osPluginHost.boot(").expect("plugin boot");
        assert!(tabs < r && r < plg, "reveal must come after the restored tabs and before plugins load");
        assert!(!ev[..r].contains("__osPluginHost"), "plugin code runs before the reveal");
        // the boot layout is measured while the window is hidden: a resize (the map at the real
        // size) must re-measure the #rtoggle rect, or the census keeps the unmapped viewport's rect
        let rs = &ui[ui.find(concat!("addEventListener(\"re", "size\", () => {")).expect("resize handler")..];
        let rs = &rs[..rs.find("\n});\n").expect("end")];
        assert!(rs.contains(concat!("placeRTo", "ggle();")), "resize does not re-measure #rtoggle after the hidden boot");
    }

    /// #281 progress-based fail open (reveal.rs): the UI reports each boot stage, the page load
    /// counts as one, so the timer measures a STALL, not a wall-clock deadline
    #[test]
    fn boot_progress_wiring_feeds_the_fail_open_timer() {
        let src = include_str!("main.rs");
        let f = &src[src.find(concat!("fn boot_", "progress() {")).expect("no boot_progress command")..];
        assert!(f[..f.find("\n}\n").expect("end")].contains("BOOT_GATE.progress();"), "boot_progress does not feed the gate");
        assert!(src.contains(concat!("boot_reveal, boot_", "progress, ")), "boot_progress is not registered");
        let pw = &src[src.find(concat!(".on_page_", "load(|w, p| {")).expect("on_page_load")..];
        assert!(pw[..200].contains("BOOT_GATE.progress();"), "a page load is not a boot step");
        // goal ftree-fast: an armed boot window is mapped when its page starts loading (once)
        let st = &pw[pw.find("PageLoadEvent::Started").expect("Started")..];
        let st = &st[..st.find("audiorec::page_started(").expect("page_started")];
        assert!(st.contains("BOOT_GATE.armed()") && st.contains(concat!("reveal::ready(&BOOT_", "GATE, |why| boot_show(&app, why))")), "the boot window is not shown at page start");
        let ui = include_str!("../../ui/main.js");
        assert!(ui.contains(concat!("invoke(\"boot_", "progress\").catch(")), "the UI never reports progress (unawaited)");
        let ev = &ui[ui.find("async function enterVault()").expect("enterVault")..];
        let ev = &ev[..ev.find("\n}\n").expect("end")];
        let r = ev.find(concat!("inv(\"boot_", "reveal\")")).expect("reveal");
        assert!(ev[..r].matches("bootStep();").count() >= 4, "enterVault reports too few boot stages before the reveal");
    }

    /// #281: page_window adds the theme init script at creation, from the stored choice
    #[test]
    fn page_window_adds_theme_init_before_build() {
        let src = include_str!("main.rs");
        let a = src.find("fn page_window(").expect("page_window");
        let pw = &src[a..a + src[a..].find("\n}\n").expect("end")];
        let init = pw.find(concat!("initialization_script(&theme_init_", "js(get_theme().as_deref()))")).expect("no theme init script at creation");
        assert!(init < pw.find(".build()?").expect("build"), "the theme init script is added after the window is built");
    }

    /// #439 window corners: the Linux window is created transparent (before build), win_rect
    /// carries the GDK state, the row's control and its write are wired, and the CSS only acts
    /// under html.os-wcomp (composited screen) and Round is only the radius (html.os-wround)
    #[test]
    fn window_corners_are_wired_end_to_end() {
        let src = include_str!("main.rs");
        let a = src.find("fn page_window(").expect("page_window");
        let pw = &src[a..a + src[a..].find("\n}\n").expect("end")];
        let t = pw.find(concat!("#[cfg(target_os = \"linux\")]\n    let b = b.", "transparent(true);")).expect("the Linux window is not created transparent");
        assert!(t < pw.find(".build()?").expect("build"), "transparency must be set before the window is built");
        let wr = &src[src.find("fn win_rect(win: tauri::Window, reshape: Option<bool>)").expect("win_rect")..];
        assert!(wr[..wr.find("\n}\n").unwrap()].contains("win_state(&win)"), "win_rect does not report the window state");
        let gf = &src[src.find("fn set_font(v: State<Vault>").expect("set_font")..];
        assert!(gf[..gf.find("\n}\n").unwrap()].contains("themefs::set_window_corners("), "set_font does not route kind corners");
        let js = include_str!("../../ui/main.js");
        assert!(js.contains("if (r.key === \"opensidianWindowCorners\") return wcCtl();"), "the row has no live control");
        assert!(js.contains("inv(\"set_font\", { kind: \"corners\", value: k })"), "a pick is not written");
        assert!(js.contains("wcLoad(wc);"), "the vault's choice is not loaded on entry");
        assert!(include_str!("../../ui/census.js").contains("CENSUS.push(() => wcTok());"), "no [wcr:] census");
        let css = include_str!("../../ui/style.css");
        for r in ["html.os-wcomp, html.os-wcomp body { background: transparent }", "html.os-wcomp body { clip-path: inset(0 round var(--os-wr, 0px)); will-change: opacity }", ":root { --os-win-radius: 8px }", "html.os-wround { --os-wr: var(--os-win-radius) }"] {
            assert!(css.contains(r), "style.css lacks {r}");
        }
    }

    /// #281: style.css paints the light palette in the BOOT state (html data-theme=light, no
    /// body mode class yet) and keeps the explicit-class precedence (0,0,1)
    #[test]
    fn style_css_light_palette_covers_the_boot_state() {
        let css = include_str!("../../ui/style.css");
        let sel = "body:where(.theme-light, :root[data-theme=\"light\"] > :not(.theme-dark)) {";
        assert_eq!(css.matches(sel).count(), 1, "the light palette block does not cover the boot state");
        let blk = &css[css.find(sel).unwrap()..];
        assert!(blk[..blk.find('}').unwrap()].contains("--background-primary: var(--color-base-00, #ffffff);"), "the boot branch is not on the light palette block");
        // a stored DARK choice on a light desktop: html says dark -> the light branch cannot match
        assert!(!sel.contains("data-theme=\"dark\""), "{sel}");
    }

    /// #144 toggle 6: canvas off at creation = an ALL-FRAMES init script added before the
    /// window is built; each main-frame load records whether its document got the stubs; the
    /// live half adds / removes only OUR script (never remove_all_scripts: Tauri's IPC init
    /// lives there too); security_set applies it after the write; the CSP drops blob: workers
    #[test]
    fn canvas_stubs_reach_every_frame_before_any_script() {
        let src = include_str!("main.rs");
        let body = |head: &str| {
            let a = src.find(head).unwrap_or_else(|| panic!("{head}"));
            &src[a..a + src[a..].find("\n}\n").expect("end")]
        };
        let pw = body("fn page_window(");
        let init = pw.find(concat!("initialization_script_for_all_frames(", "security::canvas_script())")).expect("no all-frames canvas script at creation");
        assert!(init < pw.find(".build()?").expect("build"), "the canvas script is added after the window is built");
        assert!(pw.contains(concat!("security::PAGE_CANVAS.", "store(cv")), "a page load does not record its canvas state");
        let lv = body("fn sec_canvas<R: tauri::Runtime>(w:");
        for k in ["UserContentInjectedFrames::AllFrames", "UserScriptInjectionTime::Start", "ucm.remove_script(&old)", "ucm.add_script(&us)"] {
            assert!(lv.contains(k), "sec_canvas lacks {k}");
        }
        assert!(!lv.contains(concat!("remove_all", "_scripts")), "sec_canvas would drop Tauri's own init scripts");
        let set = body("async fn security_set(");
        let c = set.find(concat!("security::canvas_", "change(")).expect("security_set does not apply canvas live");
        assert!(set.find("cfg_update(").expect("write") < c && set[c..].contains("sec_canvas(&w, add)"));
        assert!(body("fn page_csp(").contains(concat!("security::csp_", "canvas(")), "no worker-src layer");
    }

    /// R33 (T2 099 wmframe): tauri's Linux resize inset is switched off on the page window, as the
    /// first webview hook after build (before sec_clip_gate's press handler, which must stay live)
    #[test]
    fn wframe_inset_off_before_other_press_handlers() {
        let src = include_str!("main.rs");
        let b = src.find("audiorec::install(&w);").expect("page window");
        let head = &src[..b];
        let built = head.rfind(".build()?;").expect("build");
        assert!(head[built..].contains("wframe_own_inset(&w);"), "inset not switched off right after build");
        let tail = &src[b..];
        assert!(tail[..tail.find("Ok(())").expect("end")].contains("sec_clip_gate(&w);"), "clip gate moved");
        let f = src.find("fn wframe_own_inset(w: &tauri::WebviewWindow) {").expect("fn");
        let body = &src[f..f + src[f..].find("\n}\n").expect("end")];
        for s in ["button-press-event", "motion-notify-event", "g_signal_handler_block", "g_signal_handler_unblock", "max()"] {
            assert!(body.contains(s), "{s}");
        }
    }

    /// #144 toggle 5: the webview's enable-webgl is set at window creation from the effective
    /// value, security_set re-applies it when the effective value moves, and the graph's
    /// renderer preference names the toggle while it is off
    #[test]
    fn webgl_toggle_is_applied_at_creation_and_live() {
        let src = include_str!("main.rs");
        let build = src.find("audiorec::install(&w);").expect("page window");
        let tail = &src[build..];
        let ok = tail.find("Ok(())").expect("end of the page window fn");
        assert!(tail[..ok].contains("sec_webgl(&w, security::effective(&cfg_value()).sec.webgl)"), "not set at creation");
        let set = src.find("async fn security_set(").expect("security_set");
        let body = &src[set..set + src[set..].find("\n}\n").expect("end")];
        let w = body.find("security::webgl_change(").expect("security_set does not re-apply WebGL");
        assert!(body.find("cfg_update(").expect("write") < w, "re-applied before the value is written");
        assert!(body[w..].contains("sec_webgl(&w, gl)") && body[w..].contains("win.emit(\"security-webgl\", gl)"), "no live webview change / graph event");
        let pref = src.find("fn graph_renderer_pref()").expect("pref");
        let pb = &src[pref..pref + src[pref..].find("\n}\n").expect("end")];
        assert!(pb.contains("security::webgl_off_text()") && pb.contains("Some(\"2d\".to_string())"), "{pb}");
    }

    /// #144 toggle 10: both plugin program-start commands ask the toggle after the restricted
    /// check and BEFORE a consent slot is taken (no question queued, no dialog, no lookup)
    #[test]
    fn spawn_toggle_refuses_before_any_dialog() {
        let src = include_str!("main.rs");
        for (head, ask, admit) in [
            ("async fn desk_proc_spawn(", "spawn_allowed(\"spawn\", plugin.as_deref())?", "consent::admit()"),
            ("async fn desk_shell(", "spawn_allowed(&format!(\"shell {}\"", "desk_proc::shell_prepare("),
        ] {
            let a = src.find(head).unwrap_or_else(|| panic!("{head}"));
            let b = &src[a..a + src[a..].find("\n}\n").expect("end")];
            let q = b.find(ask).unwrap_or_else(|| panic!("{head} does not ask toggle 10"));
            assert!(b.find("plugins::is_trusted(").expect("restricted check") < q, "{head}: toggle 10 before the restricted check");
            for later in [admit, "consent::ask(", "net_allowed(", "consent::resolve("] {
                if let Some(l) = b.find(later) {
                    assert!(q < l, "{head}: {later} runs before the toggle 10 check");
                }
            }
        }
        assert_eq!(src.matches(concat!("security::", "spawn_check(")).count(), 1, "toggle 10 has one reader");
    }

    /// #295 (audit F-8): audio_rec_start decides natively before it builds the recorder webview —
    /// token, then Microphone off refuses (before any dialog), then the native Kind::Mic consent,
    /// then the grant (only after a yes), then start_check consumes it; the grant is minted
    /// nowhere else; the indicator goes on with the recording and off in rec_close
    #[test]
    fn mic295_audio_rec_start_asks_natively_before_the_recorder_exists() {
        let src = include_str!("main.rs");
        let a = src.find("async fn audio_rec_start(").expect("audio_rec_start");
        let b = &src[a..a + src[a..].find("\n}\n").expect("end")];
        let at = |s: &str| b.find(s).unwrap_or_else(|| panic!("audio_rec_start lacks {s}"));
        let order = [
            "audiorec::authorized(&parent, &token)?",
            "security::mic_check(security::mic_effective(&cfg_value())).inspect_err(",
            "consent::admit()?",
            concat!("consent::Kind::", "Mic, consent::mic_question(&vault)"),
            "return Err(audiorec::NO_GRANT.into())",
            concat!("audiorec::", "grant(&parent,"),
            "audiorec::start_check(&parent, &token,",
            "rec_close(&app, &parent);",
            "tauri::WebviewWindowBuilder::new(",
            "rec_indicator(&win, true)",
        ];
        for w in order.windows(2) {
            assert!(at(w[0]) < at(w[1]), "audio_rec_start: {} must come before {}", w[0], w[1]);
        }
        assert_eq!(src.matches(concat!("audiorec::", "grant(")).count(), 1, "a grant is minted only after the native consent");
        assert_eq!(src.matches(concat!("consent::Kind::", "Mic")).count(), 1, "one mic question");
        let rc = src.find("fn rec_close(").expect("rec_close");
        assert!(src[rc..rc + src[rc..].find("\n}\n").expect("end")].contains("rec_indicator(&w, false)"), "the indicator outlives the recording");
        assert!(src[src.find("generate_handler![").unwrap()..].contains("security_mic_set,"), "not registered");
        let ms = src.find("async fn security_mic_set(").expect("security_mic_set");
        let mb = &src[ms..ms + src[ms..].find("\n}\n").expect("end")];
        let (w, c) = (mb.find("security::mic_weakens(").expect("weakens"), mb.find(concat!("cfgstore::Op::", "SecurityMic(")).expect("write"));
        assert!(w < c && mb[w..c].contains("consent::Kind::Security"), "off -> ask written without the native confirm");
        assert_eq!(src.matches(concat!("cfgstore::Op::", "SecurityMic(")).count(), 1, "one writer of the microphone");
    }

    /// #295 follow-up, Microphone = always allow: it skips ONLY the per-start question. The token
    /// check and the off/lockdown refusal come before the branch, the grant / start_check (token +
    /// setting again) / recorder / indicator after it, outside it: an always-allow start still
    /// needs the token and still turns the native indicator on. The setting is written only by
    /// security_mic_set, behind mic_decide (a weakening change needs the native confirm's yes).
    #[test]
    fn mic295_always_allow_skips_only_the_question() {
        let src = include_str!("main.rs");
        let a = src.find("async fn audio_rec_start(").expect("audio_rec_start");
        let b = &src[a..a + src[a..].find("\n}\n").expect("end")];
        let at = |s: &str| b.find(s).unwrap_or_else(|| panic!("audio_rec_start lacks {s}"));
        let branch = at(concat!("if security::mic_", "asks(security::mic_effective(&cfg_value())) {"));
        let other = at("} else {\n        eprintln!(\"[audiorec] start: Microphone = always allow");
        let join = branch + b[branch..].find("\n    }\n").expect("branch end");
        assert!(at("audiorec::authorized(&parent, &token)?") < branch, "the token check must come before the always branch");
        assert!(at("security::mic_check(security::mic_effective(&cfg_value())).inspect_err(") < branch, "off / lockdown must refuse before the always branch");
        assert!(branch < at(concat!("consent::Kind::", "Mic,")) && at(concat!("consent::Kind::", "Mic,")) < other, "the question sits in the ask branch");
        assert!(other < join, "branch shape");
        for after in [concat!("audiorec::", "grant(&parent,"), "audiorec::start_check(&parent, &token,", "tauri::WebviewWindowBuilder::new(", "rec_indicator(&win, true)"] {
            assert!(at(after) > join, "{after} must run for EVERY start (after the always branch), not inside it");
        }
        assert!(!b[branch..join].contains("rec_indicator") && !b[branch..join].contains("audiorec::start_check"), "the branch must not hold the token / indicator steps");
        assert_eq!(b.matches("rec_indicator(&win, true)").count(), 1, "one indicator-on, for every recording");
        let ms = src.find("async fn security_mic_set(").expect("security_mic_set");
        let mb = &src[ms..ms + src[ms..].find("\n}\n").expect("end")];
        let (d, c) = (mb.find("security::mic_decide(stored, m, confirmed)").expect("decide"), mb.find(concat!("cfgstore::Op::", "SecurityMic(")).expect("write"));
        assert!(d < c && mb[..d].contains("confirmed = consent::ask(") && mb[d..c].contains("else {") && mb[d..c].contains("return Ok("), "the write is not behind mic_decide + the native confirm");
        assert!(mb.contains("let mut confirmed = false;"), "confirmed must default to NO");
    }

    /// devaccess: the app page's getUserMedia rejector (ui/main.js) forwards ONLY a rebuilt
    /// { video } request to the native gate (devperm::decide); anything carrying audio, or with no
    /// video, is still refused in the page. The audio key is never copied into the forwarded object.
    #[test]
    fn devacc_page_forwards_only_video_to_the_native_gate() {
        let ui = include_str!("../../ui/main.js");
        let a = ui.find("const deny = function getUserMedia(c) {").expect("rejector");
        let body = &ui[a..a + ui[a..].find("\n  };").expect("rejector end")];
        assert!(body.contains("!c.audio) v = c.video;"), "audio must exclude the forward: {body}");
        assert!(body.contains("const ask = { video: (typeof v === \"object\" ? v : true) }; return gum(ask);"), "forward must be a rebuilt video-only object");
        assert_eq!(body.matches("gum(").count(), 1, "one forward only");
        assert!(!body.contains("gum(c"), "the caller's constraints object must never reach WebKit");
        assert!(!body.contains("audio:"), "no audio key in the forwarded request");
        assert!(body.contains("reserved for the Audio recorder core plugin.\", \"NotAllowedError\""), "everything else refused");
        // both bindings still the rejector, non-writable
        assert!(ui.contains("Object.defineProperty(md, \"getUserMedia\", { value: deny, writable: false, configurable: false"));
        assert!(ui.contains("Object.defineProperty(MediaDevices.prototype, \"getUserMedia\", { value: deny, writable: false, configurable: false"));
    }

    /// devaccess: a Device access row is written only by security_dev_set, behind dev_decide and
    /// the native Security confirm (confirmed defaults to NO); the setter takes only (field, value),
    /// nothing page-reported (no plugin id / vault / origin) enters it; one writer of Op::SecurityDev
    #[test]
    fn devacc_row_written_only_behind_the_native_confirm() {
        let src = include_str!("main.rs");
        assert!(src[src.find("generate_handler![").unwrap()..].contains("security_dev_set,"), "not registered");
        let ms = src.find("async fn security_dev_set(").expect("security_dev_set");
        let mb = &src[ms..ms + src[ms..].find("\n}\n").expect("end")];
        assert!(mb.starts_with("async fn security_dev_set(win: tauri::Window, field: String, value: String) ->"), "the setter must take only the row and the value");
        let at = |s: &str| mb.find(s).unwrap_or_else(|| panic!("security_dev_set lacks {s}"));
        assert!(at("security::dev_validate(&field, &value)?") < at("security::mic_weakens(stored, m)"));
        assert!(at("security::mic_weakens(stored, m)") < at("consent::Kind::Security, consent::security_dev_question(f, m)"));
        let (d, c) = (at("security::dev_decide(stored, m, confirmed)"), at(concat!("cfgstore::Op::", "SecurityDev(")));
        assert!(d < c && mb[d..c].contains("else {") && mb[d..c].contains("return Ok("), "the write is not behind dev_decide");
        assert!(mb.contains("let mut confirmed = false;"), "confirmed must default to NO");
        for page in ["plugin", "vault", "origin"] {
            assert!(!mb.contains(page), "security_dev_set must not be keyed by page-reported {page}");
        }
        assert_eq!(src.matches(concat!("cfgstore::Op::", "SecurityDev(")).count(), 1, "one writer of the Device access rows");
    }

    /// #144 toggle 7: the JIT env is applied in main() right after the boot latch, BEFORE the
    /// spawner starts (it would inherit the old env), the sandbox closes and the Builder makes
    /// the first webview; one reader of the plan
    #[test]
    fn jit_env_is_applied_before_any_child_or_webview() {
        let src = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs")).unwrap();
        let m = src.find("\nfn main() {").expect("main");
        let mb = &src[m..m + src[m..].find("\n}\n").expect("end")];
        let boot = mb.find("security::boot(&sec_cfg)").expect("boot latch");
        let jit = mb.find("sec_jit_env(security::effective(&sec_cfg).sec.jit)").expect("jit env in main");
        assert!(boot < jit, "the JIT env follows the latch");
        for later in ["spawner::start()", "sandbox::enforce(", "tauri::Builder::default()"] {
            assert!(jit < mb.find(later).unwrap_or_else(|| panic!("{later}")), "{later} runs before the JIT env");
        }
        assert_eq!(src.matches(concat!("security::", "jit_plan(")).count(), 1, "toggle 7 has one reader");
    }

    /// #144 toggle 11: the engine gate sits in the app scheme's resource hook, right after the
    /// vfs route and BEFORE the served answer can leave (page_csp / devui), with one reader;
    /// the loaders name the toggle and check it before window.<lib> is touched
    #[test]
    fn engine_switches_gate_the_resource_hook_and_the_loaders() {
        let src = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs")).unwrap();
        let w = src.find("fn page_window(").expect("page_window");
        let wb = &src[w..w + src[w..].find("\n}\n").expect("end")];
        let hook = wb.find("on_web_resource_request(").expect("resource hook");
        let gate = wb.find(concat!("security::", "engine_refusal(")).expect("engine gate in the hook");
        assert!(hook < gate && gate < wb.find("page_csp(&h, res)").expect("page_csp"), "gate before the answer leaves");
        assert!(wb[gate..].find("engine_off_response(").expect("403") < wb[gate..].find("} else {").expect("else"));
        assert_eq!(src.matches(concat!("security::", "engine_refusal(")).count(), 1, "toggle 11 has one reader");
        let js = include_str!("../../ui/plugins/api-functions.js");
        for (load, f, lib) in [("function loadMathJax()", "mathjax", "window.MathJax ="), ("function loadPrism()", "prism", "window.Prism =")] {
            let b = &js[js.find(load).expect(load)..];
            let ask = b.find(&format!("engineOff(\"{f}\")")).unwrap_or_else(|| panic!("{load} does not ask its switch"));
            assert!(ask < b.find(lib).expect(lib), "{load}: the switch is asked before {lib}");
        }
        // #187 (3477e8b, #232) replaced the "not bundled" stub `loadMermaid: () => engineOff("mermaid") || ...`
        // with the vendored loader: it must still name its switch FIRST, before any fetch, global or
        // config, and every Mermaid entry (plugin API, __osLibs, the app's renderMermaid) is that one loader
        let m = js.find("function loadMermaid() {").expect("loadMermaid");
        let mb = &js[m..m + js[m..].find("\n    }\n").expect("loadMermaid end")];
        let ask = mb.find("const off = engineOff(\"mermaid\"); if (off) return off;").expect("loadMermaid names its switch when off");
        for later in ["loadOnce(", "mermaidReady()", "loadScript(\"mermaid/mermaid.min.js\"", "window.mermaid", "configureMermaid("] {
            assert!(ask < mb.find(later).unwrap_or_else(|| panic!("loadMermaid: {later}")), "loadMermaid: {later} runs before the switch");
        }
        assert_eq!(js.matches("loadScript(\"mermaid/").count(), 1, "Mermaid is fetched only inside the gated loader");
        assert_eq!(js.matches("function loadMermaid(").count(), 1, "one Mermaid loader");
        let r = js.find("function renderMermaid(").expect("renderMermaid");
        let rb = &js[r..r + js[r..].find("\n    }\n").expect("renderMermaid end")];
        assert!(rb.contains("return loadMermaid().then(") && !rb.contains("window.mermaid"), "renderMermaid reaches Mermaid only through the gated loader");
        let g = js.find("const GATED = {").expect("GATED");
        let gb = &js[g..g + js[g..].find("};").expect("GATED end")];
        assert!(gb.contains("\n      loadMermaid,\n") && !gb.contains("loadMermaid:"), "the plugin API exports the gated loader itself");
        assert!(js.contains("Object.freeze({ loadPrism, loadMermaid, renderMermaid })"), "__osLibs hands out the gated loader");
        let set = src.find("async fn security_set(").expect("security_set");
        let sb = &src[set..set + src[set..].find("\n}\n").expect("end")];
        assert!(sb.contains("win.emit(\"security-changed\", field)"), "security_set tells the page whoever called it");
        let ui = include_str!("../../ui/security.js");
        assert!(ui.contains("T.event.listen(\"security-changed\"") && ui.contains("if (engineStale().length) cspAgree();"), "an engine that went off is unloaded");
    }

    /// #144 toggles 8 + 9: every clip_* command asks the gate before any GTK call; the plugin
    /// scheme handler taints the realm before the body leaves; only a main-frame page load
    /// (not page_csp, which iframes reach too) clears it; the native gate is wired with the window
    #[test]
    fn clipboard_toggles_gate_every_command_and_the_realm_taint() {
        let clip = include_str!("clip.rs");
        for (head, ask) in [
            ("pub async fn clip_text(", "crate::clip_allowed(\"clip_text\")?"),
            ("pub async fn clip_has_text(", "crate::clip_allowed(\"clip_has_text\")?"),
            ("pub fn clip_set_text(", "crate::clip_allowed(\"clip_set_text\")?"),
        ] {
            let a = clip.find(head).unwrap_or_else(|| panic!("{head}"));
            let b = &clip[a..a + clip[a..].find("\n}\n").expect("end")];
            let q = b.find(ask).unwrap_or_else(|| panic!("{head} does not ask toggles 8 + 9"));
            for later in ["read(", "board()", "MAX_CLIP_TEXT"] {
                if let Some(l) = b.find(later) {
                    assert!(q < l, "{head}: {later} runs before the clipboard gate");
                }
            }
        }
        assert_eq!(clip.matches("#[tauri::command]").count(), 3, "a new clip command must be gated too");
        let src = include_str!("main.rs");
        let h = src.find("register_uri_scheme_protocol(plugins::SCHEME").expect("plugin scheme");
        let hb = &src[h..h + src[h..].find(".invoke_handler(").expect("end")];
        let taint = hb.find(concat!("REALM_PLUGIN", ".swap(true")).expect("served plugin code taints the realm");
        assert!(taint < hb.find("text/javascript").expect("body"), "taint before the body leaves");
        let c = src.find("fn page_csp(").expect("page_csp");
        let cb = &src[c..c + src[c..].find("\n}\n").expect("end")];
        assert!(!cb.contains("REALM_PLUGIN"), "page_csp runs for iframes too: it must not clear the taint");
        let w = src.find("fn page_window(").expect("page_window");
        let wb = &src[w..w + src[w..].find("\n}\n").expect("end")];
        let started = wb.find("PageLoadEvent::Started").expect("page load hook");
        assert!(wb[started..].contains(concat!("REALM_PLUGIN", ".store(false")), "main-frame load clears the taint");
        assert!(wb.contains("sec_clip_gate(&w)") && wb.contains("sec_clip(&w, security::effective"), "native gate wired at creation");
        assert_eq!(src.matches(concat!("security::", "clip_check(")).count(), 1, "toggles 8 + 9 have one reader");
    }

    /// #251 + plgsettings (0.9.7 T2): turning restricted mode off pins plugin code ONLY through the
    /// native trust question that listed it: measured before the question, written after a Trust
    /// answer and after the stale-answer check, in the flag's own update, for the asked identity only
    #[test]
    fn the_trust_flip_pins_only_what_its_question_listed() {
        let src = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs")).unwrap();
        let a = src.find("async fn plugins_set(").expect("plugins_set");
        let ps = &src[a..a + src[a..].find("\n}\n").expect("end")];
        let measure = ps.find("pin_ack_items(").expect("not measured");
        let listed = ps.find("consent::trust_question_with_plugins(").expect("not listed in the question");
        let asked = ps.find("consent::ask(slot, win, consent::Kind::Trust, q)").expect("not asked");
        let cancel = ps.find("cancelled, nothing written").expect("cancel path");
        let stale = ps.find("desk_proc::trust_write(asked, &life)").expect("stale check");
        let pin = ps.find("cfgstore::Op::PluginPinSet").expect("no pin write");
        let write = ps.rfind("cfg_update(&ops)").expect("write");
        assert!(measure < listed && listed < asked && asked < cancel && cancel < stale && stale < pin && pin < write);
        assert_eq!(ps.matches("cfgstore::Op::PluginPinSet").count(), 1);
        assert!(ps.contains("t && key.id.as_deref() == Some(vid.as_str())"), "pins only on ON, for the asked identity");
    }

    /// #144 toggle 12: lockdown's pieces outside the overlay are wired — every trust check reads
    /// restricted (is_trusted_key asks first), a trust-ON is refused, the page CSP drops wasm,
    /// "Restart now" is registered, refused while nothing waits for a restart, and only a
    /// restart token lets the child past the lock probe / wait for the old window's lock
    #[test]
    fn lockdown_is_wired_through_trust_csp_and_restart() {
        let src = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs")).unwrap();
        let body = |head: &str| -> String {
            let a = src.find(head).unwrap_or_else(|| panic!("{head}"));
            src[a..a + src[a..].find("\n}\n").expect("end")].to_string()
        };
        let pl = include_str!("plugins.rs");
        let k = pl.find("pub fn is_trusted_key(").expect("is_trusted_key");
        let kb = &pl[k..k + pl[k..].find("\n}\n").expect("end")];
        assert!(kb.find("crate::security::trust_blocked()").expect("no lockdown check") < kb.find("TRUST_KEY").expect("flag read"), "lockdown after the flag");
        let ps = body("async fn plugins_set(");
        assert!(ps.find("security::trust_blocked()").expect("trust-ON not refused") < ps.find("consent::admit()").expect("admit"));
        assert!(body("fn page_csp(").contains("eff.lockdown,"), "page CSP ignores lockdown");
        let rs = body("async fn security_restart(");
        assert!(rs.find("restartPending").expect("pending gate") < rs.find(concat!("spawn::restart_", "token()")).expect("token"));
        assert!(src[src.find("generate_handler![").unwrap()..].contains("security_set, security_restart,"), "not registered");
        assert!(body("fn spawn_checked(").contains("spawn::restart_of(&s.token)).is_some_and(spawn::alive)"));
        let m = body("\nfn main() {");
        assert!(m.contains("bind_vault_boot_after(&vault, p, &vaultlock::env_lock_dir(), restart)"), "boot does not wait for a restart");
        assert_eq!(src.matches(concat!("spawn::restart_", "token()")).count(), 1, "restart tokens are minted by security_restart only");
    }

    #[test]
    fn render_escapes_wikilink_attr() {
        // attribute breakout: [[x" onmouseover=...]] must stay inside data-note
        let h = render_md(r#"[[x" onmouseover="alert(1)]]"#, &[]);
        assert!(!h.contains(r#"" onmouseover="#), "attr breakout: {h}");
        assert!(h.contains("data-note=\"x&quot; onmouseover=&quot;alert(1)\""));
        // wikilinks inside code blocks are NOT linkified
        let h = render_md("```\n[[Ideas]]\n```", &["Ideas".to_string()]);
        assert!(!h.contains("class=\"wiki\""));
    }

    #[test]
    fn render_tags_become_pills() {
        let h = render_md("see #alpha and #beta/gamma here", &[]);
        assert!(h.contains(r##"<a href="#" class="tag" data-tag="alpha">#alpha</a>"##), "{h}");
        assert!(h.contains(r##"<a href="#" class="tag" data-tag="beta/gamma">#beta/gamma</a>"##), "{h}");
        // tag next to a wikilink: both anchors, text between preserved
        let h = render_md("[[Ideas]] #x", &["Ideas".to_string()]);
        assert!(h.contains("class=\"wiki\"") && h.contains("data-tag=\"x\""), "{h}");
        // never inside fenced blocks, code spans or frontmatter
        let h = render_md("```\n#code\n```\n`#span`\n\n---\ntags: [fm]\n---\n", &[]);
        assert!(!h.contains("class=\"tag\""), "{h}");
        let h = render_md("---\ntags: #fm\n---\nbody", &[]);
        assert!(!h.contains("class=\"tag\""), "{h}");
        // URL fragments and headings are not tags
        let h = render_md("https://x/y#frag and <https://x/y#frag>\n\n# Heading", &[]);
        assert!(!h.contains("class=\"tag\""), "{h}");
        // no raw html leak via tags: '#' followed by '<' is not a tag, and
        // the '<img>' is escaped by push_html like any text
        let h = render_md("#<img src=x onerror=alert(1)> #a<img>", &[]);
        assert!(!h.contains("<img"), "raw html leaked: {h}");
        assert!(h.contains("data-tag=\"a\">#a</a>&lt;img&gt;"), "{h}");
    }

    #[test]
    fn tags_extraction_edge_cases() {
        use index::tags_in;
        assert_eq!(tags_in("plain #alpha text"), ["alpha"]);
        assert_eq!(tags_in("#nested/tag and #nested/tag again"), ["nested/tag"]);
        assert_eq!(tags_in("#a #b\n#a"), ["a", "b"]);
        assert_eq!(tags_in("#_under #dash-ed #digits2 #ünï"), ["_under", "dash-ed", "digits2", "ünï"]);
        // must start with a letter or '_'; punctuation/headings/bare '#'
        assert!(tags_in("#1 #123 # Heading\n# H1\n## H2 #").is_empty());
        // trailing '/' trimmed, trailing punctuation not part of the tag
        assert_eq!(tags_in("#a/ (#b), #c."), ["a", "c"]);
        // fenced code (both fences) and inline code spans
        assert_eq!(tags_in("```\n#no\n```\n#yes\n~~~\n#no2\n~~~\n  ```rust\n  #no3\n  ```\n"), ["yes"]);
        assert_eq!(tags_in("`#no` #yes `x #no2 y`"), ["yes"]);
        // URL fragments / mid-word '#' / wikilink anchors
        assert!(tags_in("https://x/y#frag foo#bar [[Note#head]] [[#head]]").is_empty());
        // frontmatter: YAML list, comma string, inline list, block list, tag: key
        assert_eq!(tags_in("---\ntags: [one, \"two\", '#three']\n---\n"), ["one", "three", "two"]);
        assert_eq!(tags_in("---\ntags: one, two/sub\n---\nbody"), ["one", "two/sub"]);
        assert_eq!(tags_in("---\ntitle: x\ntags:\n  - one\n  - two\nother: y\n---\n#body"), ["body", "one", "two"]);
        assert_eq!(tags_in("---\ntag: solo\n---\n"), ["solo"]);
        // frontmatter must open on line 1 and close; unclosed = plain body
        assert!(tags_in("text\n---\ntags: [x]\n---\n").is_empty());
        assert!(tags_in("---\ntags: [x]\n").is_empty());
    }

    #[test]
    fn index_tags_counts_search_and_sync() {
        let root = tmp_vault("ixt");
        fs::write(root.join("A.md"), "---\ntags: [fm, shared]\n---\n#alpha #beta/gamma").unwrap();
        fs::write(root.join("B.md"), "#shared and #beta/delta").unwrap();
        fs::write(root.join("sub/C.md"), "no tags").unwrap();
        let mut ix = Index::build(&root);
        assert_eq!(ix.tags("A"), ["alpha", "beta/gamma", "fm", "shared"]);
        assert_eq!(ix.tags("B"), ["beta/delta", "shared"]);
        assert!(ix.tags("sub/C").is_empty() && ix.tags("Nope").is_empty());
        let tc = ix.tag_counts();
        let got: Vec<(&str, usize)> = tc.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        assert_eq!(got, [("alpha", 1), ("beta/delta", 1), ("beta/gamma", 1), ("fm", 1), ("shared", 2)]);
        // search: tag: filter, with/without '#', case-insensitive, nested prefix
        let notes = |ix: &Index, q: &str| {
            let mut v: Vec<String> = search_docs(ix.docs(), q).into_iter().map(|h| h.note).collect();
            v.dedup();
            v
        };
        assert_eq!(notes(&ix, "tag:shared"), ["A", "B"]);
        assert_eq!(notes(&ix, "tag:#alpha"), ["A"]);
        assert_eq!(notes(&ix, "tag:ALPHA"), ["A"]);
        assert_eq!(notes(&ix, "tag:beta"), ["A", "B"]);          // prefix hits both nested tags
        assert_eq!(notes(&ix, "tag:beta/gamma"), ["A"]);
        assert!(notes(&ix, "tag:bet").is_empty());               // prefix is per segment
        assert_eq!(notes(&ix, "tag:fm"), ["A"]);                 // frontmatter-only -> name hit
        assert_eq!(notes(&ix, "tag:shared delta"), ["B"]);       // tag filter + text
        let h = search_docs(ix.docs(), "tag:alpha");
        assert_eq!((h[0].line, h[0].snippet.as_str()), (3, "#alpha #beta/gamma"));
        // upsert keeps tags + counts in sync (existing key and new key)
        ix.upsert("B", "#shared only");
        assert_eq!(ix.tags("B"), ["shared"]);
        assert!(!ix.tag_counts().contains_key("beta/delta"));
        ix.upsert("D", "#fresh");
        assert_eq!(ix.tag_counts()["fresh"], 1);
        assert_eq!(notes(&ix, "tag:fresh"), ["D"]);
        // rename moves the tags with the key
        ix.rename("A", "sub/Z", None);
        assert!(ix.tags("A").is_empty());
        assert_eq!(ix.tags("sub/Z"), ["alpha", "beta/gamma", "fm", "shared"]);
        assert_eq!(ix.tag_counts()["shared"], 2);
        assert_eq!(notes(&ix, "tag:alpha"), ["sub/Z"]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn graph_emits_unresolved_nodes() {
        let docs = vec![
            ("A".to_string(), "[[B]] [[Ghost]] [[Ghost]]".to_string()),
            ("B".to_string(), "[[Ghost]] [[sub/C]]".to_string()),
            ("sub/C".to_string(), String::new()),
        ];
        let g = graph_of(&docs);
        // 3 real notes + 1 deduped unresolved
        assert_eq!(g.nodes.len(), 4);
        assert!(g.nodes[..3].iter().all(|n| n.resolved));
        assert_eq!(g.nodes[3].name, "Ghost");
        assert!(!g.nodes[3].resolved);
        // A->B, A->Ghost (deduped), B->Ghost, B->sub/C
        assert_eq!(g.edges, vec![(0, 1), (0, 3), (1, 3), (1, 2)]);
        // [[C.md]] / [[sub/C.md]] are the note sub/C (as the renderer and backlinks resolve them), not a ghost
        let docs = vec![("A".to_string(), "[[C.md]] [[sub/C.md]] [[Nope.md]]".to_string()), ("sub/C".to_string(), String::new())];
        let g = graph_of(&docs);
        assert_eq!(g.nodes.iter().map(|n| (n.name.as_str(), n.resolved)).collect::<Vec<_>>(), vec![("A", true), ("sub/C", true), ("Nope.md", false)]);
        assert_eq!(g.edges, vec![(0, 1), (0, 2)]);
    }

    #[test]
    fn search_property_query_hits_the_key_line() {
        let docs = vec![
            ("A".to_string(), "---\ntitle: t\nstatus: done\n---\nstatus in the body\n".to_string()),
            ("B".to_string(), "---\nstatus: open\n---\n".to_string()),
            ("C".to_string(), "status: not frontmatter\n".to_string()),
        ];
        let h = search_docs(docs_ref(&docs), "[status]");
        assert_eq!(h.iter().map(|x| (x.note.as_str(), x.line, x.snippet.as_str())).collect::<Vec<_>>(),
                   vec![("A", 2, "status: done"), ("B", 1, "status: open")]);
        assert_eq!(h[0].offset, 13, "the offset is the key line's start in the file (4 + 9 bytes)");
        let h = search_docs(docs_ref(&docs), "[status:OPEN]");
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].note, "B");
        // not a bracket term: the plain text search as before
        assert_eq!(search_docs(docs_ref(&docs), "status").len(), 4);
    }

    #[test]
    fn search_finds_case_insensitive_hits() {
        let docs = vec![
            ("Alpha".to_string(), "first LINE here\nsecond alpha line".to_string()),
            ("Beta".to_string(), "nothing\nAlPhA again".to_string()),
        ];
        let hits = search_docs(docs_ref(&docs), "alpha");
        // name hit (Alpha@0) + body hit in Alpha line 1 + body hit in Beta line 1
        assert_eq!(hits.len(), 3);
        assert_eq!((hits[0].note.as_str(), hits[0].line, hits[0].snippet.as_str()),
                   ("Alpha", 0, "Alpha"));
        assert_eq!((hits[1].note.as_str(), hits[1].line, hits[1].snippet.as_str()),
                   ("Alpha", 1, "second alpha line"));
        assert_eq!((hits[2].note.as_str(), hits[2].line, hits[2].snippet.as_str()),
                   ("Beta", 1, "AlPhA again"));
        assert!(search_docs(docs_ref(&docs), "").is_empty());
        assert!(search_docs(docs_ref(&docs), "zzz").is_empty());
        // long line trims to a window around the hit
        let long = ("L".to_string(), format!("{}needle{}", "x".repeat(300), "y".repeat(300)));
        let h = search_docs(docs_ref(&[long]), "needle");
        assert_eq!(h.len(), 1);
        assert!(h[0].snippet.contains("needle") && h[0].snippet.len() <= 210);
    }

    /// R25.13m: every hit carries the ABSOLUTE UTF-16 offset of the match in
    /// the file as indexed, plus its length, and `content[offset..offset+len]`
    /// IS the match. Measured against Obsidian in docs/recon-srclick C12, where
    /// the jump moved by exactly the characters deleted above it and never
    /// re-found the text — so the frontend must jump by this number and never
    /// search again. The unit is UTF-16 code units because that is how the
    /// frontend indexes the buffer; this test is what makes the difference
    /// between "chars" and "code units" a failure rather than a drift.
    #[test]
    fn search_hits_carry_absolute_utf16_offsets() {
        // the slice a JS `String.prototype.slice(offset, offset+len)` would
        // take, computed in Rust over the same UTF-16 units.
        fn u16slice(s: &str, off: u32, len: u32) -> String {
            let u: Vec<u16> = s.encode_utf16().collect();
            String::from_utf16_lossy(&u[off as usize..(off + len) as usize])
        }

        // ASCII, three lines: the offsets are the byte offsets here, which is
        // exactly why the astral case below is the one that matters.
        let body = "zero\nneedle here\ntail needle\n".to_string();
        let docs = vec![("N".to_string(), body.clone())];
        let h = search_docs(docs_ref(&docs), "needle");
        assert_eq!(h.len(), 2);
        assert_eq!((h[0].line, h[0].offset, h[0].len), (1, 5, 6));
        assert_eq!((h[1].line, h[1].offset, h[1].len), (2, 22, 6));
        for x in &h {
            assert_eq!(u16slice(&body, x.offset, x.len), "needle", "offset must land ON the match");
        }

        // CRLF: lines() drops \r\n, the offset must still count both units.
        let crlf = "zero\r\nneedle\r\n".to_string();
        let h = search_docs(docs_ref(&[("C".to_string(), crlf.clone())]), "needle");
        assert_eq!((h[0].line, h[0].offset, h[0].len), (1, 6, 6));
        assert_eq!(u16slice(&crlf, h[0].offset, h[0].len), "needle");

        // non-ASCII: "é" is 2 BYTES and 1 unit, "𝄞" is 4 bytes, 1 char and
        // 2 UNITS. A byte offset lands mid-character; a char offset drifts by
        // one per astral char. Only the UTF-16 count round-trips.
        let uni = "é𝄞x\nplain é𝄞 needle\n".to_string();
        let h = search_docs(docs_ref(&[("U".to_string(), uni.clone())]), "needle");
        assert_eq!(h.len(), 1);
        assert_eq!((h[0].line, h[0].len), (1, 6));
        // line 0 = é(1) + 𝄞(2) + x(1) + \n(1) = 5; then the line-1 prefix
        // "plain é𝄞 " = p,l,a,i,n,SPACE(6) + é(1) + 𝄞(2) + SPACE(1) = 10 units.
        // 5 + 10 = 15. The literal was 14 until 2026-09-19: the count dropped
        // the space between 𝄞 and the match, and the ONLY reason it was ever
        // believable is that it is a hand-count — which is why the u16slice
        // round-trip below is the assertion that actually decides the rule.
        // It disagreed with the literal (it reads " needl" at 14), and the
        // gate's cargo test is where that disagreement surfaced.
        assert_eq!(h[0].offset, 15);
        assert_eq!(u16slice(&uni, h[0].offset, h[0].len), "needle");

        // case-insensitive match: the offset points at the ORIGINAL text, and
        // len is the matched text's length, not the query's.
        let mixed = "say NeEdLe now\n".to_string();
        let h = search_docs(docs_ref(&[("M".to_string(), mixed.clone())]), "needle");
        assert_eq!((h[0].offset, h[0].len), (4, 6));
        assert_eq!(u16slice(&mixed, h[0].offset, h[0].len), "NeEdLe");

        // a NAME hit has no span in the body: offset 0, len 0 -> open, do not
        // highlight (R25.13a/d). "needle" is in the name AND the body here.
        let named = "needle body\n".to_string();
        let h = search_docs(docs_ref(&[("needle".to_string(), named.clone())]), "needle");
        assert_eq!((h[0].line, h[0].offset, h[0].len), (0, 0, 0), "name hit highlights nothing");
        assert_eq!((h[1].line, h[1].offset, h[1].len), (0, 0, 6), "the body hit still carries its span");

        // a tag-only hit points at the LINE start with len 0 (see search_docs).
        let tagged = "intro\nline with #alpha on it\n".to_string();
        let h = search_docs(
            vec![("T", tagged.as_str(), &["alpha".to_string()][..])],
            "tag:alpha",
        );
        assert_eq!((h[0].line, h[0].offset, h[0].len), (1, 6, 0));

        // the last line without a terminator, and an empty file, do not panic
        // and do not invent a line.
        let tailless = "a\nneedle".to_string();
        let h = search_docs(docs_ref(&[("E".to_string(), tailless.clone())]), "needle");
        assert_eq!((h[0].line, h[0].offset, h[0].len), (1, 2, 6));
        assert_eq!(u16slice(&tailless, h[0].offset, h[0].len), "needle");
        assert!(search_docs(docs_ref(&[("Z".to_string(), String::new())]), "needle").is_empty());
    }

    /// names of the `f` nodes, pre-order — the flat view every older
    /// assertion in this file is written against.
    fn bm_flat(tree: &[BmNode]) -> Vec<String> {
        let mut out = Vec::new();
        bm_names(tree, &mut out);
        out
    }

    #[test]
    fn bookmark_toggle_adds_then_removes() {
        let mut t: Vec<BmNode> = vec![];
        bm_toggle_in(&mut t, "A");
        assert_eq!(bm_flat(&t), vec!["A"]);
        bm_toggle_in(&mut t, "sub/B");           // append keeps insertion order
        assert_eq!(bm_flat(&t), vec!["A", "sub/B"]);
        bm_toggle_in(&mut t, "A");               // second toggle removes
        assert_eq!(bm_flat(&t), vec!["sub/B"]);
        bm_toggle_in(&mut t, "sub/B");
        assert!(bm_flat(&t).is_empty());
        // ...and toggling OFF reaches INSIDE a group, leaving the group there
        let mut g = vec![BmNode::group("Work", vec![BmNode::file("Ideas")])];
        bm_toggle_in(&mut g, "Ideas");
        assert!(bm_flat(&g).is_empty(), "toggled OFF inside the group");
        assert_eq!(bm_rows_of(&g).iter().map(|r| (r.kind.as_str(), r.depth)).collect::<Vec<_>>(),
                   vec![("g", 0)], "...and the group stays");
        bm_toggle_in(&mut g, "Ideas");           // ...and back ON at the TOP level
        assert_eq!(bm_rows_of(&g).iter().map(|r| (r.kind.as_str(), r.depth)).collect::<Vec<_>>(),
                   vec![("g", 0), ("f", 0)]);
    }

    /* ---- R9.8: a renamed or MOVED note takes its bookmark with it ----
       Every test below drives the real functions against a real vault on
       disk, because the thing under test is a FILE (.obsidian/bookmarks.json)
       and half the cases are about bytes that must NOT change. */

    /// seed a vault with a bookmarks file, in toggle_bookmark's exact format
    fn bm_seed(root: &Path, names: &[&str]) {
        let list: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        write_bookmarks(root, &list).unwrap();
    }

    fn bm_bytes(root: &Path) -> Vec<u8> {
        fs::read(root.join(BM_FILE)).unwrap()
    }

    /// R9.8 criterion 1: the new name is there, the old one is gone, and the
    /// entry holds the SAME INDEX — the pane renders insertion order, so a
    /// bookmark that fell to the bottom would be a visible regression.
    #[test]
    fn r9_8_rename_keeps_the_bookmark_at_its_index() {
        let root = tmp_vault("bm-idx");
        fs::write(root.join("A.md"), "a").unwrap();
        fs::write(root.join("Old.md"), "self [[Old]]").unwrap();
        fs::write(root.join("Z.md"), "z").unwrap();
        bm_seed(&root, &["A", "Old", "Z"]);
        assert_eq!(read_bookmarks(&root).iter().position(|b| b == "Old"), Some(1));
        let mut ix = Index::build(&root);
        rename_in(&root, &mut ix, "Old", "New").unwrap();
        let after = read_bookmarks(&root);
        assert!(after.contains(&"New".to_string()), "new name bookmarked: {after:?}");
        assert!(!after.contains(&"Old".to_string()), "old name gone: {after:?}");
        assert_eq!(after.iter().position(|b| b == "New"), Some(1), "same index: {after:?}");
        assert_eq!(after, vec!["A", "New", "Z"]);
        let _ = fs::remove_dir_all(&root);
    }

    /// R9.8 criterion 2: a MOVE into another folder changes the
    /// vault-relative name too, and it goes through move_note_in — the
    /// command's own path, asserted here rather than assumed from the source.
    #[test]
    fn r9_8_move_to_another_folder_keeps_the_bookmark() {
        let root = tmp_vault("bm-move");
        fs::write(root.join("Note.md"), "n").unwrap();
        fs::write(root.join("Keep.md"), "k").unwrap();
        bm_seed(&root, &["Note", "Keep"]);
        let mut ix = Index::build(&root);
        // move_note_in DIRECTLY: this is what the move_note command calls,
        // without rename_in's link rewrite
        move_note_in(&root, &mut ix, "Note", "sub/Note").unwrap();
        assert!(root.join("sub/Note.md").is_file());
        assert_eq!(read_bookmarks(&root), vec!["sub/Note", "Keep"]);
        let _ = fs::remove_dir_all(&root);
    }

    /// R9.8: a note that was NOT bookmarked gains no bookmark.
    #[test]
    fn r9_8_unbookmarked_note_gains_no_bookmark() {
        let root = tmp_vault("bm-none");
        fs::write(root.join("Plain.md"), "p").unwrap();
        fs::write(root.join("Fav.md"), "f").unwrap();
        bm_seed(&root, &["Fav"]);
        let before = bm_bytes(&root);
        let mut ix = Index::build(&root);
        rename_in(&root, &mut ix, "Plain", "Plain2").unwrap();
        assert_eq!(read_bookmarks(&root), vec!["Fav"]);
        assert_eq!(bm_bytes(&root), before, "file not even rewritten");
        let _ = fs::remove_dir_all(&root);
    }

    /// R9.8: renaming onto a name that is ALREADY bookmarked leaves ONE
    /// entry, not two. Reachable because a bookmark can be stale (its note
    /// deleted), so the kernel does not refuse the rename.
    #[test]
    fn r9_8_rename_onto_a_bookmarked_name_leaves_no_duplicate() {
        let root = tmp_vault("bm-dup");
        fs::write(root.join("Old.md"), "o").unwrap();
        // "New" is bookmarked but has NO file — a stale bookmark
        bm_seed(&root, &["Old", "New", "Tail"]);
        let mut ix = Index::build(&root);
        rename_in(&root, &mut ix, "Old", "New").unwrap();
        let after = read_bookmarks(&root);
        assert_eq!(after.iter().filter(|b| *b == "New").count(), 1, "one entry: {after:?}");
        assert_eq!(after, vec!["New", "Tail"], "kept the old entry's position");
        let _ = fs::remove_dir_all(&root);
    }

    /// R9.8: a case-only rename is a rename like any other.
    #[test]
    fn r9_8_case_only_rename_is_followed() {
        let root = tmp_vault("bm-case");
        fs::write(root.join("Note.md"), "n").unwrap();
        bm_seed(&root, &["Note"]);
        let mut ix = Index::build(&root);
        rename_in(&root, &mut ix, "Note", "note").unwrap();
        assert_eq!(read_bookmarks(&root), vec!["note"]);
        let _ = fs::remove_dir_all(&root);
    }

    /// R9.8: every OTHER note's bookmark survives byte for byte.
    #[test]
    fn r9_8_other_bookmarks_are_byte_for_byte_unchanged() {
        let root = tmp_vault("bm-others");
        fs::write(root.join("A.md"), "a").unwrap();
        fs::write(root.join("Old.md"), "o").unwrap();
        fs::write(root.join("sub/Z.md"), "z").unwrap();
        bm_seed(&root, &["A", "Old", "sub/Z"]);
        let before = bm_bytes(&root);
        let mut ix = Index::build(&root);
        rename_in(&root, &mut ix, "Old", "New").unwrap();
        let after = bm_bytes(&root);
        // the ONLY difference is the renamed entry's path value (Obsidian schema:
        // the entry is a JSON object now, not a bare line)
        assert_eq!(
            String::from_utf8(before).unwrap().replace("\"path\": \"Old.md\"", "\"path\": \"New.md\""),
            String::from_utf8(after).unwrap()
        );
        assert_eq!(read_bookmarks(&root), vec!["A", "New", "sub/Z"]);
        let _ = fs::remove_dir_all(&root);
    }

    /// R9.8: a vault with NO bookmarks file does not grow one as a side
    /// effect of a rename. An empty file is a different state from no file —
    /// it is what the pane would read, and it is litter in someone's vault.
    #[test]
    fn r9_8_vault_without_bookmarks_file_gains_none() {
        let root = tmp_vault("bm-absent");
        fs::write(root.join("Old.md"), "o").unwrap();
        assert!(!root.join(BM_FILE).exists());
        let mut ix = Index::build(&root);
        rename_in(&root, &mut ix, "Old", "New").unwrap();
        assert!(!root.join(BM_FILE).exists(), "no bookmarks file materialised");
        let _ = fs::remove_dir_all(&root);
    }

    /// R9.8 criterion 4: a rename REFUSED by the kernel (create_new(2) on a
    /// target that exists) leaves the bookmarks file byte for byte unchanged.
    /// Asserted with a genuinely failed rename, not by reading the source.
    #[test]
    fn r9_8_refused_rename_leaves_bookmarks_unchanged() {
        let root = tmp_vault("bm-refused");
        fs::write(root.join("Old.md"), "o").unwrap();
        fs::write(root.join("Taken.md"), "t").unwrap(); // the collision
        bm_seed(&root, &["Old", "Taken"]);
        let before = bm_bytes(&root);
        let mut ix = Index::build(&root);
        let e = rename_in(&root, &mut ix, "Old", "Taken").unwrap_err();
        assert_eq!(e, "target exists", "the rename really was refused");
        assert!(root.join("Old.md").is_file(), "the note did not move");
        assert_eq!(bm_bytes(&root), before, "bookmarks untouched after a failed rename");
        let _ = fs::remove_dir_all(&root);
    }

    /* ---- R4X: bookmark GROUPS (goal bmfolder, docs/bookmark-groups.md),
       stored in Obsidian's schema since goal bmcompat. The file is the contract:
       the tests below assert on the BYTES or on the painted row vector,
       because criterion 3's smoke phase asserts on the same file from
       shell. */

    /// seed a TREE and read the file straight back: Obsidian 1.13.7's schema
    /// round-trips through the one serializer — key order per type, 2-space
    /// indent, no trailing newline — byte-deterministic under fixed ctimes.
    #[test]
    fn r4x_tree_round_trips_through_the_one_serializer() {
        let root = tmp_vault("bm-tree");
        let x = |ms: u64| BmExtra { ctime: Some(serde_json::Number::from(ms)), keys: Vec::new() };
        let tree = vec![
            BmNode::Group {
                title: "Work".into(),
                items: vec![
                    BmNode::File { name: "Ideas".into(), title: None, x: x(2) },
                    BmNode::Group {
                        title: "Inner".into(),
                        items: vec![BmNode::File { name: "Deep".into(), title: None, x: x(3) }],
                        x: x(4),
                    },
                ],
                x: x(1),
            },
            BmNode::File { name: "Second Note".into(), title: None, x: x(5) },
        ];
        write_bm_tree(&root, &tree).unwrap();
        assert_eq!(
            String::from_utf8(bm_bytes(&root)).unwrap(),
            concat!(
                "{\n",
                "  \"items\": [\n",
                "    {\n",
                "      \"type\": \"group\",\n",
                "      \"ctime\": 1,\n",
                "      \"items\": [\n",
                "        {\n",
                "          \"type\": \"file\",\n",
                "          \"ctime\": 2,\n",
                "          \"path\": \"Ideas.md\"\n",
                "        },\n",
                "        {\n",
                "          \"type\": \"group\",\n",
                "          \"ctime\": 4,\n",
                "          \"items\": [\n",
                "            {\n",
                "              \"type\": \"file\",\n",
                "              \"ctime\": 3,\n",
                "              \"path\": \"Deep.md\"\n",
                "            }\n",
                "          ],\n",
                "          \"title\": \"Inner\"\n",
                "        }\n",
                "      ],\n",
                "      \"title\": \"Work\"\n",
                "    },\n",
                "    {\n",
                "      \"type\": \"file\",\n",
                "      \"ctime\": 5,\n",
                "      \"path\": \"Second Note.md\"\n",
                "    }\n",
                "  ]\n",
                "}"
            ),
            "Obsidian's exact layout: docs/recon-bmcompat captures 26-moved/32-editdone"
        );
        assert_eq!(read_bm_tree(&root), tree, "read(write(t)) == t, ctime included");
        // the derived flat view is the `f` payloads in pre-order, and that is
        // what list_bookmarks returns
        assert_eq!(read_bookmarks(&root), vec!["Ideas", "Deep", "Second Note"]);
        // ...and the painted vector is the same sequence, with depths
        let rows: Vec<(String, usize, String)> =
            bm_rows_of(&tree).into_iter().map(|r| (r.kind, r.depth, r.name)).collect();
        assert_eq!(
            rows,
            vec![
                ("g".to_string(), 0, "Work".to_string()),
                ("f".to_string(), 1, "Ideas".to_string()),
                ("g".to_string(), 1, "Inner".to_string()),
                ("f".to_string(), 2, "Deep".to_string()),
                ("f".to_string(), 0, "Second Note".to_string()),
            ]
        );
        // names the old LINE format had to escape or flatten round-trip
        // VERBATIM now: JSON escaping is not lossy.
        let odd = vec![BmNode::file(":g:not a group"), BmNode::file("tab\there"), BmNode::file("nl\nthere")];
        write_bm_tree(&root, &odd).unwrap();
        assert_eq!(read_bookmarks(&root), vec![":g:not a group", "tab\there", "nl\nthere"]);
        let _ = fs::remove_dir_all(&root);
    }

    /// criterion 5's one sentence, as behaviour: once Obsidian's
    /// .obsidian/bookmarks.json exists, a dotfile (old OR new name) is
    /// IGNORED — never read, never written, never deleted.
    #[test]
    fn r4x_a_pre_existing_opensidian_bookmarks_file_is_ignored() {
        let root = tmp_vault("bm-old-dotfile");
        let v012 = b"Ideas\n:g:Work\n\tA-LP\n";
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::write(root.join(BM_FILE), "{\n  \"items\": []\n}").unwrap();
        fs::write(root.join(".opensidian-bookmarks"), v012).unwrap();
        fs::write(root.join(".rustidian-bookmarks"), v012).unwrap();
        assert!(read_bookmarks(&root).is_empty(), "Obsidian's file wins; the dotfiles are not read");
        let mut t = read_bm_tree(&root);
        bm_toggle_in(&mut t, "Ideas");
        write_bm_tree(&root, &t).unwrap();
        assert_eq!(read_bookmarks(&root), vec!["Ideas"], "bookmarks live in Obsidian's file");
        for f in [".opensidian-bookmarks", ".rustidian-bookmarks"] {
            assert_eq!(fs::read(root.join(f)).unwrap(), v012.to_vec(), "{f} byte-for-byte untouched");
        }
        let _ = fs::remove_dir_all(&root);
    }

    /// rename migration (goal opensidian): a v0.15 vault with ONLY the old
    /// .rustidian-bookmarks and no Obsidian file — the dotfile is copied to
    /// .opensidian-bookmarks, read in the v0.12 grammar (groups, depth), the
    /// old file stays byte-identical, and the first EDIT writes Obsidian's file.
    #[test]
    fn rename_old_bookmarks_dotfile_carries_over_then_the_vault_file_takes_over() {
        let root = tmp_vault("bm-rename");
        let v012 = b"Ideas\n:g:Work\n\tA-LP\n\t:f::colon\nTop\n";
        fs::write(root.join(".rustidian-bookmarks"), v012).unwrap();
        assert_eq!(read_bookmarks(&root), vec!["Ideas", "A-LP", ":colon", "Top"]);
        assert_eq!(fs::read(root.join(".opensidian-bookmarks")).unwrap(), v012.to_vec(), "new written = old bytes");
        assert!(!root.join(BM_FILE).exists(), "a read writes nothing into .obsidian/");
        let t = read_bm_tree(&root);
        assert!(matches!(&t[1], BmNode::Group { title, items, .. } if title == "Work" && items.len() == 2));
        let mut t = t;
        bm_toggle_in(&mut t, "Top");
        write_bm_tree(&root, &t).unwrap();
        assert_eq!(read_bookmarks(&root), vec!["Ideas", "A-LP", ":colon"], "edit lands in Obsidian's file");
        assert_eq!(fs::read(root.join(".rustidian-bookmarks")).unwrap(), v012.to_vec(), "old untouched");
        let _ = fs::remove_dir_all(&root);
    }

    /// both dotfiles, no Obsidian file: the NEW one wins.
    #[test]
    fn rename_both_bookmark_dotfiles_new_wins() {
        let root = tmp_vault("bm-both");
        fs::write(root.join(".rustidian-bookmarks"), b"OldOne\n").unwrap();
        fs::write(root.join(".opensidian-bookmarks"), b"NewOne\n").unwrap();
        assert_eq!(read_bookmarks(&root), vec!["NewOne"]);
        assert_eq!(fs::read(root.join(".opensidian-bookmarks")).unwrap(), b"NewOne\n".to_vec());
        let _ = fs::remove_dir_all(&root);
    }

    /// entries our model cannot express — Obsidian's `search`, a non-.md path —
    /// ride through read -> edit -> write VERBATIM, invisible to the pane
    /// (recon §5: dropping someone else's entry is data loss in their app).
    #[test]
    fn r4x_unmodelled_entries_ride_through_a_write_verbatim() {
        let root = tmp_vault("bm-opaque");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::write(
            root.join(BM_FILE),
            r#"{"items": [
                {"type": "search", "ctime": 1789851600000, "query": "tag:#recon"},
                {"type": "file", "ctime": 7, "path": "Diagram.canvas"},
                {"type": "file", "ctime": 9, "path": "Plain.md"}
            ]}"#,
        )
        .unwrap();
        let t = read_bm_tree(&root);
        // the pane paints ONLY what we model — issue #31: a canvas path is modelled now
        // (D3, painted by its basename), the search entry still is not...
        assert_eq!(bm_rows_of(&t).iter().map(|r| r.name.clone()).collect::<Vec<_>>(), vec!["Diagram.canvas", "Plain"]);
        // ...row 1 is "Plain" even though an opaque entry precedes the canvas on
        // disk: rows never number an opaque, paths stay raw child indices
        assert_eq!(bm_path_of(&t, 1), Some(vec![2]));
        // ...and an edit does not cost the vault the other two entries
        let mut t = t;
        bm_toggle_in(&mut t, "Plain"); // remove the only modelled entry
        write_bm_tree(&root, &t).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bm_bytes(&root)).unwrap();
        let items = v["items"].as_array().unwrap();
        assert_eq!(items.len(), 2, "search + canvas survived: {items:?}");
        assert_eq!(items[0]["query"], "tag:#recon");
        assert_eq!(items[0]["ctime"], serde_json::json!(1789851600000u64), "ctime included");
        assert_eq!(items[1]["path"], "Diagram.canvas");
        let _ = fs::remove_dir_all(&root);
    }

    /// issue #44: a `.pdf` file bookmark (stock writes them) is a painted row
    /// flagged `pdf`, named by its full vault path; it is no note name, and a
    /// write gives it back byte-for-byte in stock's key order.
    #[test]
    fn issue44_pdf_bookmark_is_painted_and_rides_through() {
        let body = r#"{"items": [
                {"type": "file", "ctime": 7, "path": "docs/Paper.PDF"},
                {"type": "file", "ctime": 8, "path": "Spec.pdf", "title": "The spec"},
                {"type": "file", "ctime": 9, "path": ".pdf"},
                {"type": "file", "ctime": 10, "path": "Plain.md"}
            ]}"#;
        let t = parse_bm_tree(body);
        let rows = bm_rows_of(&t);
        assert_eq!(rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), vec!["docs/Paper.PDF", "Spec.pdf", "Plain"]);
        assert_eq!(rows.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), vec!["Paper.PDF", "The spec", "Plain"]);
        assert_eq!(rows.iter().map(|r| r.pdf).collect::<Vec<_>>(), vec![true, true, false]);
        assert_eq!(bm_path_of(&t, 2), Some(vec![3]), "the bare .pdf stays opaque");
        let mut names = Vec::new();
        bm_names(&t, &mut names);
        assert_eq!(names, vec!["Plain"]);
        let v: serde_json::Value = serde_json::from_str(&bm_emit(&t, &[])).unwrap();
        assert_eq!(v["items"][0], serde_json::json!({"type": "file", "ctime": 7, "path": "docs/Paper.PDF"}));
        assert_eq!(v["items"][1], serde_json::json!({"type": "file", "ctime": 8, "path": "Spec.pdf", "title": "The spec"}));
        assert_eq!(v["items"][3]["path"], "Plain.md");
    }

    /// issue #31 (docs/recon-bm31 D1-D3): stock's graph item, our local-graph item and a canvas
    /// / base file item are PAINTED rows, and a write gives every one back byte-for-byte per item
    /// (stock layout, key order, unknown keys); search + folder stay opaque and unpainted.
    #[test]
    fn issue31_graph_canvas_items_paint_and_round_trip() {
        let body = r#"{"items": [
                {"type": "graph", "ctime": 1, "title": "Untitled Graph", "options": {"search": "path:F", "repelStrength": 13, "zz": [1]}},
                {"type": "graph", "ctime": 2, "title": "B (local)", "options": {"search": ""}, "local": {"file": "B.md", "localJumps": 2}},
                {"type": "file", "ctime": 3, "path": "Board.canvas"},
                {"type": "file", "ctime": 4, "path": "Notes.base"},
                {"type": "search", "ctime": 5, "query": "alpha"},
                {"type": "folder", "ctime": 6, "path": "F"},
                {"type": "graph", "ctime": 7, "title": 3},
                {"type": "file", "ctime": 8, "path": "P.md"}
            ]}"#;
        let t = parse_bm_tree(body);
        let rows = bm_rows_of(&t);
        assert_eq!(rows.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(),
                   vec!["Untitled Graph", "B (local)", "Board.canvas", "Notes.base", "P"]);
        assert_eq!(rows[0].graph.as_ref().unwrap()["options"]["repelStrength"], 13);
        assert_eq!(rows[0].graph.as_ref().unwrap()["local"], serde_json::Value::Null);
        assert_eq!(rows[1].graph.as_ref().unwrap()["local"]["file"], "B.md");
        assert_eq!(rows.iter().map(|r| (r.path, r.pdf)).collect::<Vec<_>>(),
                   vec![(false, false), (false, false), (true, false), (true, false), (false, false)]);
        let mut names = Vec::new();
        bm_names(&t, &mut names);
        assert_eq!(names, vec!["P"], "a graph / canvas row is no note name");
        let src: serde_json::Value = serde_json::from_str(body).unwrap();
        let out: serde_json::Value = serde_json::from_str(&bm_emit(&t, &[])).unwrap();
        for i in 0..8 {
            assert_eq!(serde_json::to_string(&out["items"][i]).unwrap(), serde_json::to_string(&src["items"][i]).unwrap(), "item {i}");
        }
    }

    /// issue #118: a bookmark-opened graph's edits land in THAT item only — options merged in
    /// place (unknown keys, title, ctime, key order, position kept), the four local keys in
    /// `local`; a renamed / deleted / ambiguous item refuses, nothing is ever created.
    #[test]
    fn issue118_graph_bookmark_write_back() {
        let body = r#"{"items": [
                {"type": "file", "ctime": 1, "path": "Home.md"},
                {"type": "group", "ctime": 2, "items": [
                    {"type": "graph", "ctime": 3, "title": "Untitled Graph", "options": {"search": "q", "repelStrength": 13, "zz": [1]}, "mine": 1}
                ], "title": "G"},
                {"type": "graph", "ctime": 4, "title": "B (local)", "options": {"search": ""}, "local": {"file": "B.md", "localJumps": 1, "localBacklinks": true}},
                {"type": "graph", "ctime": 5, "title": "Dup"},
                {"type": "graph", "ctime": 5, "title": "Dup"}
            ]}"#;
        let m = |v: serde_json::Value| v.as_object().unwrap().clone();
        let none = serde_json::Map::new();
        let n = |c: u64| serde_json::Number::from(c);
        let mut t = parse_bm_tree(body);
        let rows = bm_rows_of(&t);
        let gs = rows.iter().find(|r| r.label == "Untitled Graph").unwrap().graph.clone().unwrap();
        assert_eq!((gs["ctime"].clone(), gs["title"].clone()), (serde_json::json!(3), serde_json::json!("Untitled Graph")), "the row carries its key");
        bm_graph_patch_in(&mut t, Some(&n(3)), Some("Untitled Graph"), false,
                          &m(serde_json::json!({"repelStrength": 7.5, "showOrphans": false})), &none).unwrap();
        bm_graph_patch_in(&mut t, Some(&n(4)), Some("B (local)"), true,
                          &m(serde_json::json!({"search": "x"})), &m(serde_json::json!({"localJumps": 3}))).unwrap();
        let v: serde_json::Value = serde_json::from_str(&bm_emit(&t, &[])).unwrap();
        let g = &v["items"][1]["items"][0];
        assert_eq!(g, &serde_json::json!({"type": "graph", "ctime": 3, "title": "Untitled Graph",
            "options": {"search": "q", "repelStrength": 7.5, "zz": [1], "showOrphans": false}, "mine": 1}));
        assert_eq!(g["options"].as_object().unwrap().keys().collect::<Vec<_>>(), vec!["search", "repelStrength", "zz", "showOrphans"]);
        assert_eq!(v["items"][2]["local"], serde_json::json!({"file": "B.md", "localJumps": 3, "localBacklinks": true}));
        assert_eq!(v["items"][2]["options"], serde_json::json!({"search": "x"}));
        let before = bm_emit(&t, &[]);
        for (c, ti, lg) in [(3, "Renamed", false), (9, "Untitled Graph", false), (3, "Untitled Graph", true), (5, "Dup", false)] {
            assert!(bm_graph_patch_in(&mut t, Some(&n(c)), Some(ti), lg, &m(serde_json::json!({"scale": 2})), &none).is_err(), "{c} {ti} {lg}");
        }
        assert!(bm_graph_patch_in(&mut t, Some(&n(4)), Some("B (local)"), true, &m(serde_json::json!({"localJumps": 2})), &none).is_err(), "local key in options");
        assert!(bm_graph_patch_in(&mut t, Some(&n(4)), Some("B (local)"), true, &none, &m(serde_json::json!({"file": "Z.md"}))).is_err(), "centre is not patched");
        assert!(bm_graph_patch_in(&mut t, Some(&n(3)), Some("Untitled Graph"), false, &none, &m(serde_json::json!({"localJumps": 2}))).is_err());
        assert_eq!(bm_emit(&t, &[]), before, "a refused write-back changes nothing");
    }

    /// issue #31: a view node is built in stock's key order with a minted ctime and stock's default
    /// graph title; a dragged file item already bookmarked is refused, a second graph never is.
    #[test]
    fn issue31_add_view_order_title_and_dup_rules() {
        let mut t = parse_bm_tree(r#"{"items": [{"type": "file", "ctime": 1, "path": "Home.md"}]}"#);
        let g = serde_json::json!({"type": "graph", "options": {"search": "q"}});
        bm_add_view_at_in(&mut t, None, 1, &g).unwrap();
        bm_add_view_at_in(&mut t, None, 1, &g).unwrap();
        let c = serde_json::json!({"type": "file", "path": "Board.canvas"});
        bm_add_view_at_in(&mut t, None, 1, &c).unwrap();
        assert!(bm_add_view_at_in(&mut t, None, 0, &c).is_err(), "canvas dup refused");
        assert!(bm_add_view_at_in(&mut t, None, 0, &serde_json::json!({"type": "file", "path": "Home.md"})).is_err());
        assert!(bm_add_view_at_in(&mut t, None, 0, &serde_json::json!({"type": "search", "query": "x"})).is_err());
        assert!(bm_add_view_at_in(&mut t, None, 0, &serde_json::json!({"type": "graph", "options": 3})).is_err());
        bm_add_view_in(&mut t, None, &serde_json::json!({"type": "graph", "title": "B (local)", "options": {}, "local": {"file": "B.md"}}), Some("")).unwrap();
        let v: serde_json::Value = serde_json::from_str(&bm_emit(&t, &[])).unwrap();
        let it = v["items"].as_array().unwrap();
        assert_eq!(it.len(), 5);
        assert_eq!(it[1]["path"], "Board.canvas");
        let keys = |o: &serde_json::Value| o.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(keys(&it[2]), vec!["type", "ctime", "title", "options"]);
        assert_eq!(it[2]["title"], "Untitled Graph");
        assert_eq!(keys(&it[4]), vec!["type", "ctime", "title", "options", "local"]);
        assert_eq!(it[4]["title"], "B (local)");
        let mut t2 = parse_bm_tree(r#"{"items": []}"#);
        bm_add_view_in(&mut t2, None, &g, Some("Mine")).unwrap();
        assert_eq!(bm_rows_of(&t2)[0].label, "Mine", "a typed title wins");
        assert!(bm_toggle_path_in(&mut t2, "Board.canvas").is_ok());
        assert_eq!(bm_rows_of(&t2)[1].name, "Board.canvas");
        assert!(bm_toggle_path_in(&mut t2, "Board.canvas").is_ok());
        assert_eq!(bm_rows_of(&t2).len(), 1, "toggled off");
        assert!(bm_toggle_path_in(&mut t2, "noext").is_err());
        bm_group_new_in(&mut t2, None).unwrap();
        assert!(bm_remove_in(&mut t2, 1).is_err(), "a group is not removed by row");
        bm_remove_in(&mut t2, 0).unwrap();
        assert_eq!(bm_rows_of(&t2).iter().map(|r| r.kind.as_str()).collect::<Vec<_>>(), vec!["g"]);
    }

    /// issue #31 (D2/D3): every local-graph bookmark follows its renamed centre (none dropped),
    /// a canvas bookmark follows the canvas path, and nothing else is touched.
    #[test]
    fn issue31_rename_follows_local_centre_and_canvas() {
        let mut t = parse_bm_tree(r#"{"items": [
                {"type": "graph", "ctime": 1, "title": "B (local)", "options": {}, "local": {"file": "B.md", "localJumps": 2}},
                {"type": "group", "ctime": 2, "title": "G", "items": [{"type": "graph", "ctime": 3, "title": "B (local)", "local": {"file": "B.md"}}]},
                {"type": "graph", "ctime": 4, "title": "Untitled Graph", "options": {"search": "B.md"}},
                {"type": "file", "ctime": 5, "path": "Board.canvas"}
            ]}"#);
        assert!(bm_rename_walk(&mut t, "B", "B2"));
        assert!(!bm_rename_walk(&mut t, "Q", "Q2"), "nothing to follow");
        assert!(bm_rename_path_walk(&mut t, "Board.canvas", "sub/Board2.canvas"));
        assert!(!bm_rename_path_walk(&mut t, "Other.canvas", "x.canvas"));
        let v: serde_json::Value = serde_json::from_str(&bm_emit(&t, &[])).unwrap();
        assert_eq!(v["items"][0]["local"], serde_json::json!({"file": "B2.md", "localJumps": 2}));
        assert_eq!(v["items"][1]["items"][0]["local"]["file"], "B2.md");
        assert_eq!(v["items"][2]["options"]["search"], "B.md", "a global graph's options are not a centre");
        assert_eq!(v["items"][3]["path"], "sub/Board2.canvas");
    }

    /// PR #57 review: stock's `"title": ""` paints the basename (not a blank row), and the PDF row's
    /// "Remove" (toggle by its path) drops THAT Pdf node — at any depth, nothing appended, the note
    /// bookmarks around it untouched; a note bookmark of the same name still wins.
    #[test]
    fn issue44_pdf_bookmark_empty_title_and_remove() {
        let body = r#"{"items": [
                {"type": "file", "ctime": 7, "path": "Paper.pdf", "title": ""},
                {"type": "group", "ctime": 8, "title": "G", "items": [{"type": "file", "ctime": 9, "path": "sub/In.pdf"}]},
                {"type": "file", "ctime": 10, "path": "Alpha.md"}
            ]}"#;
        let mut t = parse_bm_tree(body);
        let rows = bm_rows_of(&t);
        assert_eq!(rows.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), vec!["Paper.pdf", "G", "In.pdf", "Alpha"]);
        bm_toggle_in(&mut t, "Paper.pdf");
        bm_toggle_in(&mut t, "sub/In.pdf");
        let v: serde_json::Value = serde_json::from_str(&bm_emit(&t, &[])).unwrap();
        assert_eq!(v["items"].as_array().unwrap().len(), 2, "{v}");
        assert_eq!(v["items"][0]["title"], "G");
        assert_eq!(v["items"][0]["items"].as_array().unwrap().len(), 0);
        assert_eq!(v["items"][1]["path"], "Alpha.md");
        let mut t2 = parse_bm_tree(r#"{"items": [{"type": "file", "path": "x.pdf"}, {"type": "file", "path": "x.pdf.md"}]}"#);
        bm_toggle_in(&mut t2, "x.pdf");
        let v2: serde_json::Value = serde_json::from_str(&bm_emit(&t2, &[])).unwrap();
        assert_eq!(v2["items"], serde_json::json!([{"type": "file", "path": "x.pdf"}]), "the note bookmark x.pdf wins");
        // the PDF row's explicit remove (toggle_bookmark pdf:true) drops the Pdf node, never the note
        let mut t3 = parse_bm_tree(r#"{"items": [{"type": "file", "path": "x.pdf"}, {"type": "file", "path": "x.pdf.md"}]}"#);
        assert!(bm_drop_first_path(&mut t3, "x.pdf"));
        let v3: serde_json::Value = serde_json::from_str(&bm_emit(&t3, &[])).unwrap();
        assert_eq!(v3["items"], serde_json::json!([{"type": "file", "path": "x.pdf.md"}]), "only the pdf entry leaves");
    }

    /// R4X.17 — the painted LABEL follows Obsidian's measured rule
    /// (docs/recon-bmcompat/README.md §5, shots/30-afterinject.png): a file
    /// row is labelled by its `title` when it has one (`ZettelAlpha`, not
    /// `Atomic Notes`), by the basename of the name when it has none
    /// (`Roadmap`, not `Projects/Roadmap`); a group by its title. The input
    /// is the committed pure fixture Obsidian itself wrote, and `name` — the
    /// key a click opens by — keeps the full extensionless path throughout.
    #[test]
    fn r4x_row_labels_follow_the_measured_rule() {
        let orig: &str =
            include_str!("../tests/fixtures/bmcompat/obsidian-format-pure.bookmarks.json");
        let t = parse_bm_tree(orig);
        let rows = bm_rows_of(&t);
        assert_eq!(
            rows.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(),
            vec!["Roadmap", "Work", "ZettelAlpha", "Untitled group"],
            "labels must be what Obsidian paints (30-afterinject.png)"
        );
        assert_eq!(
            rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            vec!["Projects/Roadmap", "Work", "Zettel/Atomic Notes", "Untitled group"],
            "names keep the full extensionless path — the label is only paint"
        );
    }

    /// treefold: a group row carries its ctime as text (the UI's fold id is
    /// "item-<ctime>", stock's `<vaultId>-bookmarks-folds` id); a file row and a
    /// group without a numeric ctime carry none and the JSON omits the key.
    #[test]
    fn treefold_group_rows_carry_their_ctime() {
        let t = parse_bm_tree(
            r#"{"items":[{"type":"group","ctime":1789000000010,"title":"G1","items":[
                {"type":"file","ctime":1789000000011,"path":"a.md"},
                {"type":"group","ctime":1789000000020,"title":"G2","items":[]}]},
              {"type":"group","title":"Bare","items":[]},
              {"type":"group","ctime":"x","title":"Odd","items":[]}]}"#,
        );
        let rows = bm_rows_of(&t);
        assert_eq!(
            rows.iter().map(|r| r.ctime.as_deref()).collect::<Vec<_>>(),
            vec![Some("1789000000010"), None, Some("1789000000020"), None, None]
        );
        let j = serde_json::to_value(&rows).unwrap();
        assert_eq!(j[0]["ctime"], "1789000000010");
        assert!(j[1].get("ctime").is_none(), "a file row has no ctime key");
        assert!(j[3].get("ctime").is_none(), "a ctime-less group has no ctime key");
    }

    /// criterion 4, and it is BYTE-WISE: the input is the committed fixture
    /// Obsidian 1.13.7 itself wrote while CARRYING keys it does not recognise
    /// (docs/fixtures/bmcompat/README.md — capture 32-editdone, sha ea9f2f6e…).
    /// Read it, apply ONE edit through the model, write it back: the file on
    /// disk is the fixture with exactly ONE line changed — the edited title —
    /// so every key the fixture had that our model does not author
    /// (`zzUnknownFile`, `zzUnknownGroup`, the whole `search` entry, and every
    /// `ctime`) is proved present and unchanged by byte equality, not by a
    /// checklist of the keys we DO author.
    #[test]
    fn r4x_criterion4_fixture_unknown_keys_round_trip_byte_wise() {
        let orig: &str =
            include_str!("../tests/fixtures/bmcompat/obsidian-format-unknown-keys.bookmarks.json");
        let root = tmp_vault("bm-c4-fixture");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::write(root.join(BM_FILE), orig).unwrap();

        // read -> write with NO edit first: the output is byte-identical to
        // what Obsidian wrote, layout included (2-space indent, no trailing
        // newline, key order per type, unknowns after authored keys)
        let t = read_bm_tree(&root);
        write_bm_tree(&root, &t).unwrap();
        let unedited = String::from_utf8(bm_bytes(&root)).unwrap();
        assert_eq!(unedited, orig, "an edit-free round trip must not change one byte");

        // the ONE edit: rename the group `Work` (row 1: rows are Roadmap=0,
        // Work=1 — the `search` entry paints no row)
        let mut t = read_bm_tree(&root);
        assert_eq!(bm_rows_of(&t)[1].name, "Work", "the edit target is the measured row");
        bm_group_rename_in(&mut t, 1, "Work Renamed").unwrap();
        write_bm_tree(&root, &t).unwrap();
        let edited = String::from_utf8(bm_bytes(&root)).unwrap();

        // byte-wise: the result IS the fixture with that one line swapped —
        // `"title": "Work",` appears exactly once in the fixture
        assert_eq!(orig.matches("\"title\": \"Work\",").count(), 1);
        let want = orig.replacen("\"title\": \"Work\",", "\"title\": \"Work Renamed\",", 1);
        assert_eq!(edited, want, "one edit changes one line and nothing else");

        // the same facts spelled key by key, so a failure names the loss:
        let o: serde_json::Value = serde_json::from_str(orig).unwrap();
        let e: serde_json::Value = serde_json::from_str(&edited).unwrap();
        assert_eq!(e["items"][0]["zzUnknownFile"], serde_json::json!(42));
        assert_eq!(e["items"][1]["zzUnknownGroup"], o["items"][1]["zzUnknownGroup"]);
        assert_eq!(e["items"][2], o["items"][2], "the whole search entry, verbatim");
        for i in 0..4 {
            assert_eq!(e["items"][i]["ctime"], o["items"][i]["ctime"], "ctime included (item {i})");
        }
        assert_eq!(
            e["items"][1]["items"][0]["ctime"], o["items"][1]["items"][0]["ctime"],
            "nested ctime too"
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// R4X.n (bmdrag, criterion 4) — the r4x_criterion4 pattern applied to a
    /// MOVE: the input is the same fixture Obsidian 1.13.7 wrote while carrying
    /// keys it does not recognise, and the edit is `bm_drag_in_tree` — the
    /// drop path — not a field edit. Three drags, each proved BYTE-WISE by
    /// string surgery on the fixture itself (relocate the entry's text block,
    /// touch nothing else), so `zzUnknownFile` rides with its entry,
    /// `zzUnknownGroup`, the whole `search` entry and every `ctime` are
    /// proved unchanged by byte equality, not by a checklist:
    ///   1. row 0 -> end of top level (parent=None): the block lands AFTER
    ///      the search entry the pane never numbers — the painted-slot ->
    ///      raw-index mapping on the write path, on disk;
    ///   2. inverse drag: the file is byte-identical to the fixture again —
    ///      a move away and back destroys nothing;
    ///   3. row 0 -> first child of the group (recon case 2's prepend): the
    ///      same block re-indented into `Work`'s items, everything else
    ///      byte-for-byte the fixture.
    #[test]
    fn r4x_criterion4_move_through_the_drop_path_round_trips_byte_wise() {
        let orig: &str =
            include_str!("../tests/fixtures/bmcompat/obsidian-format-unknown-keys.bookmarks.json");
        let root = tmp_vault("bm-c4-move");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::write(root.join(BM_FILE), orig).unwrap();

        // the entry we move, exactly as the fixture spells it (top level,
        // 4-space indent) — present exactly once
        let block = "    {\n      \"type\": \"file\",\n      \"ctime\": 1789851379753,\n      \"path\": \"Projects/Roadmap.md\",\n      \"zzUnknownFile\": 42\n    },\n";
        assert_eq!(orig.matches(block).count(), 1, "surgery anchor: the moved block");

        // drag 1: row 0 (Roadmap) to the end of the top level. Painted
        // top-level rows pre-detach: Roadmap=0, Work=1, Untitled group=2 —
        // pos 3 is the below-everything slot recon case 3 measured (append
        // to END of top level).
        let mut t = read_bm_tree(&root);
        assert_eq!(bm_rows_of(&t)[0].name, "Projects/Roadmap", "the drag source is the measured row");
        bm_drag_in_tree(&mut t, 0, None, 3).unwrap();
        write_bm_tree(&root, &t).unwrap();
        let moved = String::from_utf8(bm_bytes(&root)).unwrap();
        // expected bytes: the fixture minus the block, with the block (comma
        // dropped) re-attached after the LAST entry — i.e. after the search
        // entry, which paints no row: the raw slot is proved on disk
        let tail_old = "      \"title\": \"Untitled group\"\n    }\n  ]\n}";
        let tail_new = "      \"title\": \"Untitled group\"\n    },\n    {\n      \"type\": \"file\",\n      \"ctime\": 1789851379753,\n      \"path\": \"Projects/Roadmap.md\",\n      \"zzUnknownFile\": 42\n    }\n  ]\n}";
        assert!(orig.ends_with(tail_old), "surgery anchor: the fixture's tail");
        let want = orig.replacen(block, "", 1).replacen(tail_old, tail_new, 1);
        assert_eq!(moved, want, "the move relocates one block and changes nothing else");

        // drag 2: the inverse — back to painted slot 0 at the top level.
        // Painted rows now: Work=0, Untitled group=1, Roadmap=2.
        let mut t = read_bm_tree(&root);
        assert_eq!(bm_rows_of(&t)[4].name, "Projects/Roadmap");
        bm_drag_in_tree(&mut t, 4, None, 0).unwrap();
        write_bm_tree(&root, &t).unwrap();
        let restored = String::from_utf8(bm_bytes(&root)).unwrap();
        assert_eq!(restored, orig, "a move away and back is byte-identity");

        // drag 3: row 0 INTO the group `Work` as its first child (recon case
        // 2: a drop onto a group PREPENDS). The block re-indents to 8 spaces;
        // everything else is the fixture, byte for byte.
        let mut t = read_bm_tree(&root);
        bm_drag_in_tree(&mut t, 0, Some(1), 0).unwrap();
        write_bm_tree(&root, &t).unwrap();
        let nested = String::from_utf8(bm_bytes(&root)).unwrap();
        let open_old = "      \"items\": [\n        {\n          \"type\": \"file\",\n          \"ctime\": 1789851462235,";
        let open_new = "      \"items\": [\n        {\n          \"type\": \"file\",\n          \"ctime\": 1789851379753,\n          \"path\": \"Projects/Roadmap.md\",\n          \"zzUnknownFile\": 42\n        },\n        {\n          \"type\": \"file\",\n          \"ctime\": 1789851462235,";
        assert_eq!(orig.matches(open_old).count(), 1, "surgery anchor: Work's items open");
        let want = orig.replacen(block, "", 1).replacen(open_old, open_new, 1);
        assert_eq!(nested, want, "into-group prepends the same bytes, re-indented");
        let _ = fs::remove_dir_all(&root);
    }

    /// the refusal is byte-level BY CONSTRUCTION (recon case 6): a group
    /// dragged into itself or its own descendant returns Err BEFORE the tree
    /// is touched, so bm_apply never reaches the write and the file keeps its
    /// bytes — asserted here on the tree, on disk by phase_bmdrag.
    #[test]
    fn r4x_drag_refuses_self_and_descendant_without_touching_the_tree() {
        // rows: A=0(f), B=1(f), Work=2(g), inner=3(g, Work's child)
        let mut t: Vec<BmNode> = vec![BmNode::file("A"), BmNode::file("B")];
        bm_group_new_in(&mut t, None).unwrap();
        bm_group_rename_in(&mut t, 2, "Work").unwrap();
        bm_group_new_in(&mut t, Some(2)).unwrap();
        let snap = |t: &Vec<BmNode>| {
            bm_rows_of(t).iter().map(|r| format!("{}{}:{}", r.kind, r.depth, r.name)).collect::<Vec<_>>()
        };
        let before = snap(&t);
        let wk = before.iter().position(|s| s.ends_with(":Work")).unwrap();
        let inner = wk + 1; // its child paints directly under it
        assert!(bm_drag_in_tree(&mut t, wk, Some(wk), 0).is_err(), "into itself: refused");
        assert_eq!(snap(&t), before, "…and the tree is untouched");
        assert!(bm_drag_in_tree(&mut t, wk, Some(inner), 0).is_err(), "into own descendant: refused");
        assert_eq!(snap(&t), before, "…and the tree is untouched");
        // a file row is not a drop target
        assert!(bm_drag_in_tree(&mut t, wk, Some(0), 0).is_err(), "a file row is not a group");
        assert_eq!(snap(&t), before);
    }

    /// criterion 4's decision beyond Obsidian: a TOP-LEVEL key we do not author
    /// survives our write even though Obsidian itself would drop it (recon §5 —
    /// we are strictly more conservative than the app we replace).
    #[test]
    fn r4x_top_level_unknown_keys_survive_a_write() {
        let root = tmp_vault("bm-c4-toplevel");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::write(
            root.join(BM_FILE),
            r#"{"items": [{"type": "file", "ctime": 5, "path": "A.md"}], "zzTop": {"v": 1}}"#,
        )
        .unwrap();
        let mut t = read_bm_tree(&root);
        bm_toggle_in(&mut t, "B"); // one edit: add a bookmark
        write_bm_tree(&root, &t).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bm_bytes(&root)).unwrap();
        assert_eq!(v["zzTop"], serde_json::json!({"v": 1}), "top-level unknown kept");
        assert_eq!(v["items"][0]["ctime"], serde_json::json!(5));
        assert_eq!(v["items"][1]["path"], "B.md");
        let _ = fs::remove_dir_all(&root);
    }

    /// the parser is TOLERANT: not-JSON reads as the empty tree, an entry it
    /// cannot model reads as OPAQUE, and nothing panics.
    #[test]
    fn r4x_the_parser_tolerates_what_it_cannot_model() {
        assert!(parse_bm_tree("").is_empty());
        assert!(parse_bm_tree("\n\n").is_empty());
        assert!(parse_bm_tree("A\nsub/B\nC\n").is_empty(), "a v0.12 body is not JSON: ignored");
        assert!(parse_bm_tree("[]").is_empty(), "top level must be an object");
        assert!(parse_bm_tree(r#"{"items": 3}"#).is_empty(), "items must be an array");
        let t = parse_bm_tree(
            r#"{"items": [7, {"type": "zz"}, {"type": "group", "title": 5, "items": []},
                          {"type": "file", "ctime": 1, "path": "A.md"}]}"#,
        );
        assert_eq!(t.len(), 4, "nothing dropped");
        assert!(matches!(&t[0], BmNode::Opaque(_)), "a non-object entry is opaque");
        assert!(matches!(&t[1], BmNode::Opaque(_)), "an unknown type is opaque");
        assert!(matches!(&t[2], BmNode::Opaque(_)), "a non-string title is not ours to reshape");
        assert_eq!(
            bm_rows_of(&t).into_iter().map(|r| (r.kind, r.depth, r.name)).collect::<Vec<_>>(),
            vec![("f".to_string(), 0, "A".to_string())]
        );
    }

    /// bmactive F2/F3/F5 (docs/recon-bmactive): the group menu's add appends a
    /// FILE item as the LAST child (after a nested group), writes `title` only
    /// when typed, duplicates an already-bookmarked note, lands in a nested
    /// group, and the bytes are Obsidian's 14-saved.json modulo ctime.
    #[test]
    fn bmactive_add_appends_last_child_duplicates_and_nests() {
        let seed = r#"{"items":[{"type":"file","ctime":1789000000002,"path":"Second Note.md"},{"type":"group","ctime":1789000000010,"items":[{"type":"file","ctime":1789000000001,"path":"Ideas.md"},{"type":"group","ctime":1789000000011,"items":[],"title":"Inner"}],"title":"Work"}]}"#;
        let mut t = parse_bm_tree(seed);
        bm_add_in(&mut t, Some(1), "Edit Recon", None).unwrap(); // Work = painted row 1
        let out = bm_emit(&t, &[]);
        let ct = |s: &str| {
            let mut o = String::new();
            let mut it = s.split("\"ctime\": ");
            o.push_str(it.next().unwrap());
            for p in it { o.push_str("\"ctime\": N"); o.push_str(&p[p.find(|c: char| !c.is_ascii_digit()).unwrap()..]); }
            o
        };
        let want = "{\n  \"items\": [\n    {\n      \"type\": \"file\",\n      \"ctime\": 1789000000002,\n      \"path\": \"Second Note.md\"\n    },\n    {\n      \"type\": \"group\",\n      \"ctime\": 1789000000010,\n      \"items\": [\n        {\n          \"type\": \"file\",\n          \"ctime\": 1789000000001,\n          \"path\": \"Ideas.md\"\n        },\n        {\n          \"type\": \"group\",\n          \"ctime\": 1789000000011,\n          \"items\": [],\n          \"title\": \"Inner\"\n        },\n        {\n          \"type\": \"file\",\n          \"ctime\": 1790400709390,\n          \"path\": \"Edit Recon.md\"\n        }\n      ],\n      \"title\": \"Work\"\n    }\n  ]\n}";
        assert_eq!(ct(&out), ct(want), "14-saved.json modulo ctime");
        // nested: Inner is painted row 3 -> lands INSIDE Inner (F5)
        bm_add_in(&mut t, Some(3), "Welcome", None).unwrap();
        // duplicate into Work, with a typed title (F3 + F2 title key after path)
        bm_add_in(&mut t, Some(1), "Welcome", Some("W")).unwrap();
        // empty typed title == no title key
        bm_add_in(&mut t, None, "Second Note", Some("")).unwrap();
        assert_eq!(
            bm_rows_of(&t).iter().map(|r| format!("{}{}:{}", r.kind, r.depth, r.label)).collect::<Vec<_>>(),
            vec!["f0:Second Note", "g0:Work", "f1:Ideas", "g1:Inner", "f2:Welcome", "f1:Edit Recon", "f1:W", "f0:Second Note"]
        );
        let out = bm_emit(&t, &[]);
        assert!(out.contains("\"path\": \"Welcome.md\",\n          \"title\": \"W\"\n"), "{out}");
        assert_eq!(out.matches("\"title\"").count(), 3, "Work, Inner, W — no empty title: {out}");
        assert!(bm_add_in(&mut t, Some(0), "X", None).is_err(), "a file row is not a group");
        assert!(bm_add_in(&mut t, Some(1), "", None).is_err());
    }

    /// tab-bookmark — a tab dropped on the bookmarks pane: bm_add_at_in puts a
    /// NEW file item at an exact PAINTED slot, on the Obsidian-written fixture
    /// carrying unknown keys, proved byte-wise by string surgery (the one new
    /// block spliced in, every other byte — zzUnknownFile, zzUnknownGroup, the
    /// search entry, every ctime — the fixture's own; the new ctime is
    /// normalised). Then the refusals: an already-bookmarked note (top level
    /// AND nested) and a file row as parent return Err with the tree unchanged.
    #[test]
    fn bm_add_at_painted_slot_round_trips_byte_wise() {
        let orig: &str =
            include_str!("../tests/fixtures/bmcompat/obsidian-format-unknown-keys.bookmarks.json");
        let ct = |s: &str| {
            let mut o = String::new();
            let mut it = s.split("\"ctime\": ");
            o.push_str(it.next().unwrap());
            for p in it { o.push_str("\"ctime\": N"); o.push_str(&p[p.find(|c: char| !c.is_ascii_digit()).unwrap()..]); }
            o
        };
        let root = tmp_vault("bm-tabbm");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        // 1. top level, painted slot 2 (Roadmap=0, Work=1, Untitled group=2):
        //    lands before the painted Untitled group, i.e. AFTER the search
        //    entry the pane never numbers — the raw-slot mapping on disk.
        fs::write(root.join(BM_FILE), orig).unwrap();
        let mut t = read_bm_tree(&root);
        bm_add_at_in(&mut t, None, 2, "Alpha").unwrap();
        write_bm_tree(&root, &t).unwrap();
        let got = String::from_utf8(bm_bytes(&root)).unwrap();
        let anchor = "    {\n      \"type\": \"group\",\n      \"ctime\": 1789851665418,";
        assert_eq!(orig.matches(anchor).count(), 1, "surgery anchor: last group");
        let block = "    {\n      \"type\": \"file\",\n      \"ctime\": 1,\n      \"path\": \"Alpha.md\"\n    },\n";
        let want = orig.replacen(anchor, &format!("{block}{anchor}"), 1);
        assert_eq!(ct(&got), ct(&want), "one block spliced at the slot, nothing else touched");
        assert_eq!(
            bm_rows_of(&t).iter().map(|r| format!("{}{}:{}", r.kind, r.depth, r.name)).collect::<Vec<_>>()[4],
            "f0:Alpha"
        );

        // 2. onto the group row Work (painted row 1), pos 0 = PREPEND.
        fs::write(root.join(BM_FILE), orig).unwrap();
        let mut t = read_bm_tree(&root);
        bm_add_at_in(&mut t, Some(1), 0, "Alpha").unwrap();
        write_bm_tree(&root, &t).unwrap();
        let got = String::from_utf8(bm_bytes(&root)).unwrap();
        let open_old = "      \"items\": [\n        {\n          \"type\": \"file\",\n          \"ctime\": 1789851462235,";
        let open_new = "      \"items\": [\n        {\n          \"type\": \"file\",\n          \"ctime\": 1,\n          \"path\": \"Alpha.md\"\n        },\n        {\n          \"type\": \"file\",\n          \"ctime\": 1789851462235,";
        assert_eq!(orig.matches(open_old).count(), 1, "surgery anchor: Work's items open");
        assert_eq!(ct(&got), ct(&orig.replacen(open_old, open_new, 1)), "prepended into the group");

        // 3. a slot past the end appends after everything, opaques included
        let mut t = parse_bm_tree(orig);
        bm_add_at_in(&mut t, None, 99, "Alpha").unwrap();
        assert!(matches!(t.last(), Some(BmNode::File { name, .. }) if name == "Alpha"));

        // 4. refusals leave the tree (hence the bytes) untouched
        let t0 = parse_bm_tree(orig);
        let mut t = parse_bm_tree(orig);
        assert_eq!(bm_add_at_in(&mut t, None, 0, "Projects/Roadmap"), Err("already bookmarked".to_string()));
        assert_eq!(bm_add_at_in(&mut t, Some(1), 0, "Zettel/Atomic Notes"), Err("already bookmarked".to_string()));
        assert!(bm_add_at_in(&mut t, Some(0), 0, "Beta").is_err(), "a file row is not a group");
        assert!(bm_add_at_in(&mut t, None, 0, "").is_err());
        assert_eq!(bm_emit(&t, &[]), bm_emit(&t0, &[]), "refused: nothing changed");
        assert_eq!(bm_emit(&t0, &[]), orig, "fixture emits byte-identically");
        let _ = fs::remove_dir_all(&root);
    }

    /// the four structural operations, addressed by ROW INDEX (titles are not
    /// keys: Obsidian allows two sibling groups with the same title).
    #[test]
    fn r4x_group_new_rename_delete_and_move_by_row_index() {
        let mut t: Vec<BmNode> = vec![BmNode::file("A"), BmNode::file("B")];
        // new group at the top level, with Obsidian's default name
        bm_group_new_in(&mut t, None).unwrap();
        assert_eq!(bm_rows_of(&t)[2].name, "Untitled group");
        // ...and a second one, nested in the first — two groups, same title
        bm_group_new_in(&mut t, Some(2)).unwrap();
        assert_eq!(
            bm_rows_of(&t).iter().map(|r| format!("{}{}", r.kind, r.depth)).collect::<Vec<_>>(),
            vec!["f0", "f0", "g0", "g1"]
        );
        bm_group_rename_in(&mut t, 2, "Work").unwrap();
        assert_eq!(bm_rows_of(&t)[2].name, "Work");
        assert!(bm_group_rename_in(&mut t, 0, "nope").is_err(), "a file row is not a group");
        // issue #101: a FILE row's Rename sets its display title, in place; the name (the file) is untouched
        bm_title_in(&mut t, 0, "  Alpha X ").unwrap();
        assert_eq!((bm_rows_of(&t)[0].name.as_str(), bm_rows_of(&t)[0].label.as_str()), ("A", "Alpha X"));
        assert_eq!(bm_value_of(&t[0])["title"], "Alpha X");
        assert_eq!(bm_value_of(&t[0])["path"], "A.md");
        bm_title_in(&mut t, 0, "   ").unwrap();
        assert_eq!(bm_rows_of(&t)[0].label, "A", "a blank title clears it: the basename paints again");
        assert!(bm_value_of(&t[0]).get("title").is_none(), "a cleared title writes no key");
        assert!(bm_title_in(&mut t, 2, "x").is_err(), "a group row is bm_group_rename's");
        assert!(bm_title_in(&mut t, 99, "x").is_err());
        // move a file IN, then back OUT to the top level (the superset route)
        bm_move_in_tree(&mut t, 0, Some(2)).unwrap();
        assert_eq!(
            bm_rows_of(&t).iter().map(|r| format!("{}{}:{}", r.kind, r.depth, r.name)).collect::<Vec<_>>(),
            vec!["f0:B", "g0:Work", "g1:Untitled group", "f1:A"]
        );
        bm_move_in_tree(&mut t, 3, None).unwrap();
        assert_eq!(
            bm_rows_of(&t).iter().map(|r| format!("{}{}:{}", r.kind, r.depth, r.name)).collect::<Vec<_>>(),
            vec!["f0:B", "g0:Work", "g1:Untitled group", "f0:A"]
        );
        assert!(bm_move_in_tree(&mut t, 1, Some(2)).is_err(), "a group cannot move into its own child");
        // R4X.3: delete takes the SUBTREE, children are not re-parented
        bm_move_in_tree(&mut t, 0, Some(2)).unwrap(); // B into the nested group
        bm_group_delete_in(&mut t, 0).unwrap();       // delete Work, holding it
        assert!(bm_rows_of(&t).iter().map(|r| r.name.clone()).collect::<Vec<_>>() == vec!["A"],
                "the whole subtree went, nothing re-parented: {:?}", bm_rows_of(&t));
    }

    /// criterion 5, half 1 — a bookmarked note RENAMED while it lives inside a
    /// group keeps that group. The assertion NAMES the group and its line,
    /// rather than counting survivors: a flat rebuild would leave the same
    /// number of bookmarks and lose every group.
    #[test]
    fn r4x_grouped_bookmark_keeps_group_on_rename() {
        let root = tmp_vault("bm-grp-ren");
        fs::write(root.join("Ideas.md"), "i").unwrap();
        fs::write(root.join("Loose.md"), "l").unwrap();
        write_bm_tree(
            &root,
            &[
                BmNode::group("Work", vec![BmNode::file("Ideas")]),
                BmNode::file("Loose"),
            ],
        )
        .unwrap();
        let rows = |root: &Path| -> Vec<String> {
            bm_rows_of(&read_bm_tree(root))
                .into_iter()
                .map(|r| format!("{}{}:{}", r.kind, r.depth, r.name))
                .collect()
        };
        let mut ix = Index::build(&root);
        rename_in(&root, &mut ix, "Ideas", "Plans").unwrap();
        assert_eq!(
            rows(&root),
            vec!["g0:Work", "f1:Plans", "f0:Loose"],
            "the renamed bookmark is still INSIDE Work, at its index"
        );
        // and a MOVE to another folder goes through the same code (R9.8)
        move_note_in(&root, &mut ix, "Plans", "sub/Plans").unwrap();
        assert_eq!(
            rows(&root),
            vec!["g0:Work", "f1:sub/Plans", "f0:Loose"],
            "a moved note keeps its group too"
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// criterion 5, half 2 — a bookmarked note DELETED while it lives inside a
    /// group keeps that group: delete_note_in does not touch the bookmarks
    /// file at all, so the entry stays where it sits and goes stale, which is
    /// a state R9.8 already treats as reachable.
    #[test]
    fn r4x_grouped_bookmark_keeps_group_on_delete() {
        let root = tmp_vault("bm-grp-del");
        fs::write(root.join("Ideas.md"), "i").unwrap();
        write_bm_tree(&root, &[BmNode::group("Work", vec![BmNode::file("Ideas")])]).unwrap();
        let before = bm_bytes(&root);
        let mut ix = Index::build(&root);
        delete_note_in(&root, &mut ix, "Ideas").unwrap();
        assert!(!root.join("Ideas.md").exists(), "the note really was deleted");
        assert_eq!(bm_bytes(&root), before, "a delete rewrote .obsidian/bookmarks.json");
        let v: serde_json::Value = serde_json::from_slice(&bm_bytes(&root)).unwrap();
        assert_eq!(v["items"][0]["title"], "Work");
        assert_eq!(
            v["items"][0]["items"][0]["path"], "Ideas.md",
            "the stale bookmark is still inside Work"
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// R4X.2 / criterion 6 at the unit level — no structural operation may
    /// touch a .md. The phase proves it again against the real app; this
    /// proves the MODEL cannot even express it: the vault's bytes and mtimes
    /// are identical across a create/rename/move/delete sequence.
    #[test]
    fn r4x_no_group_operation_touches_a_note_on_disk() {
        let root = tmp_vault("bm-nomd");
        fs::write(root.join("Ideas.md"), "i").unwrap();
        fs::write(root.join("Other.md"), "o").unwrap();
        bm_seed(&root, &["Ideas", "Other"]);
        let snap = |r: &Path| -> Vec<(String, Vec<u8>, std::time::SystemTime)> {
            let mut v: Vec<_> = fs::read_dir(r)
                .unwrap()
                .filter_map(|e| e.ok())
                .filter(|e| e.path().extension().map(|x| x == "md").unwrap_or(false))
                .map(|e| {
                    (
                        e.file_name().to_string_lossy().to_string(),
                        fs::read(e.path()).unwrap(),
                        e.metadata().unwrap().modified().unwrap(),
                    )
                })
                .collect();
            v.sort();
            v
        };
        let before = snap(&root);
        let mut t = read_bm_tree(&root);
        bm_group_new_in(&mut t, None).unwrap();
        bm_group_rename_in(&mut t, 2, "Work").unwrap();
        bm_move_in_tree(&mut t, 0, Some(2)).unwrap();
        bm_group_delete_in(&mut t, 1).unwrap();
        write_bm_tree(&root, &t).unwrap();
        assert_eq!(bm_flat(&t), vec!["Other"], "the NAME went with the group");
        assert!(root.join("Ideas.md").is_file(), "the NOTE did not");
        assert_eq!(snap(&root), before, "a group operation rewrote a .md");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rename_updates_links_vault_wide() {
        let root = std::env::temp_dir().join(format!("opensidian-rl-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("Old.md"), "self [[Old]]").unwrap();
        fs::write(
            root.join("B.md"),
            "see [[Old]] and [[Old|nick]] plus [[Old#h2]] and [[Other]]",
        )
        .unwrap();
        fs::write(root.join("sub/C.md"), "[[Old|x]] deep").unwrap();
        let mut ix = Index::build(&root);
        rename_in(&root, &mut ix, "Old", "New").unwrap();
        assert_eq!(
            fs::read_to_string(root.join("B.md")).unwrap(),
            "see [[New]] and [[New|nick]] plus [[New#h2]] and [[Other]]"
        );
        assert_eq!(fs::read_to_string(root.join("sub/C.md")).unwrap(), "[[New|x]] deep");
        assert_eq!(fs::read_to_string(root.join("New.md")).unwrap(), "self [[New]]");
        // full-path links track a move into a folder; basename links keep basename
        fs::write(root.join("D.md"), "[[New]] and [[sub/C]]").unwrap();
        ix.upsert("D", "[[New]] and [[sub/C]]");
        rename_in(&root, &mut ix, "sub/C", "sub/C2").unwrap();
        assert_eq!(
            fs::read_to_string(root.join("D.md")).unwrap(),
            "[[New]] and [[sub/C2]]"
        );
        // ambiguity guard: renaming sub/C2 -> sub/C while a top-level C.md
        // exists — basename rewrite would make [[C2]] capture the decoy, so
        // only the full-path link updates
        fs::write(root.join("C.md"), "decoy").unwrap();
        fs::write(root.join("E.md"), "[[C2]] and [[sub/C2]]").unwrap();
        ix.upsert("C", "decoy");
        ix.upsert("E", "[[C2]] and [[sub/C2]]");
        rename_in(&root, &mut ix, "sub/C2", "sub/C").unwrap();
        assert_eq!(
            fs::read_to_string(root.join("E.md")).unwrap(),
            "[[C2]] and [[sub/C]]"
        );
        let _ = fs::remove_dir_all(&root);
    }

    /* ---- R34: rename-from-title splits the move from the link rewrite ---- */

    /// scratch vault under a per-test name (tests share the process)
    fn r34_vault(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("opensidian-r34-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    // ---- R24.7/R24.8 DELETE ------------------------------------------------

    /// R24.8, asserted BY BYTES, which is the only way it can be asserted: every
    /// note that links to the target is hashed before the delete and compared
    /// after it. "We did not intend to write them" is not evidence; a byte
    /// comparison over all six link forms is.
    #[test]
    fn delete_leaves_every_linking_note_byte_identical() {
        let root = r34_vault("del-bytes");
        fs::write(root.join("Target.md"), "# Target\nbody\n").unwrap();
        fs::write(root.join("B.md"), "[[Target]] and [[Target|alias]] and [[Target#anchor]]\n").unwrap();
        fs::write(root.join("C.md"), "embed ![[Target]] and block [[Target#^id]]\n").unwrap();
        fs::write(root.join("D.md"), "markdown [t](Target.md)\n").unwrap();
        fs::write(root.join("E.md"), "links nowhere near it\n").unwrap();
        let mut ix = Index::build(&root);
        let before: Vec<Vec<u8>> = ["B", "C", "D", "E"]
            .iter()
            .map(|n| fs::read(root.join(format!("{n}.md"))).unwrap())
            .collect();

        let dest = delete_note_in(&root, &mut ix, "Target").unwrap();

        // the file is GONE from the vault, and recoverable from the trash with
        // its own bytes intact
        assert!(!root.join("Target.md").exists(), "the note is still where it was");
        assert_eq!(dest, ".trash/Target.md");
        assert_eq!(fs::read_to_string(root.join(&dest)).unwrap(), "# Target\nbody\n");
        // R24.8: not one linking note changed by a single byte
        for (n, b0) in ["B", "C", "D", "E"].iter().zip(before) {
            assert_eq!(fs::read(root.join(format!("{n}.md"))).unwrap(), b0, "{n} was rewritten by a DELETE");
        }
        // R24.9's precondition: the key left the index, so those links no longer
        // resolve — which is what makes them render faded
        assert_eq!(ix.names(), ["B", "C", "D", "E"]);
        assert!(ix.content("Target").is_none());
        assert_eq!(resolve(ix.names(), "Target"), None, "a deleted note must not resolve");
    }

    /// The trashed copy must be gone from the VAULT as the app walks it —
    /// otherwise "deleted" means "moved to a folder the explorer still lists".
    #[test]
    fn a_deleted_note_never_walks_back_into_the_index() {
        let root = r34_vault("del-walk");
        fs::write(root.join("Gone.md"), "x\n").unwrap();
        fs::write(root.join("Keep.md"), "[[Gone]]\n").unwrap();
        let mut ix = Index::build(&root);
        delete_note_in(&root, &mut ix, "Gone").unwrap();
        assert!(root.join(".trash/Gone.md").is_file(), "nothing was preserved");
        // a FRESH walk of the vault, i.e. what the next boot / watcher tick sees
        assert_eq!(Index::build(&root).names(), ["Keep"]);
        assert!(!index::notes_of(&root).iter().any(|n| n.contains("trash")));
    }

    /// Two notes with the same basename in different folders: the second delete
    /// must not overwrite the first one's only remaining copy.
    #[test]
    fn deleting_two_notes_that_share_a_basename_keeps_both_copies() {
        let root = r34_vault("del-collide");
        fs::create_dir_all(root.join("a")).unwrap();
        fs::create_dir_all(root.join("b")).unwrap();
        fs::write(root.join("a/Note.md"), "first\n").unwrap();
        fs::write(root.join("b/Note.md"), "second\n").unwrap();
        let mut ix = Index::build(&root);
        assert_eq!(delete_note_in(&root, &mut ix, "a/Note").unwrap(), ".trash/Note.md");
        assert_eq!(delete_note_in(&root, &mut ix, "b/Note").unwrap(), ".trash/Note.1.md");
        assert_eq!(fs::read_to_string(root.join(".trash/Note.md")).unwrap(), "first\n");
        assert_eq!(fs::read_to_string(root.join(".trash/Note.1.md")).unwrap(), "second\n");
    }

    /// A refused delete changes NOTHING: no trash directory materialises, no
    /// note moves, and the index still holds every key.
    #[test]
    fn a_refused_delete_touches_nothing() {
        let root = r34_vault("del-refuse");
        fs::write(root.join("A.md"), "a\n").unwrap();
        let mut ix = Index::build(&root);
        for bad in ["../escape", "Missing", ".obsidian/app", ""] {
            assert!(delete_note_in(&root, &mut ix, bad).is_err(), "delete accepted {bad:?}");
        }
        assert!(!root.join(".trash").exists(), "a refused delete created the trash dir");
        assert_eq!(fs::read_to_string(root.join("A.md")).unwrap(), "a\n");
        assert_eq!(ix.names(), ["A"]);
    }

    /// R24.8 taken literally: a delete writes the deleted note's path and no
    /// other file — including the user's bookmarks file, which this codebase
    /// already tolerates holding an entry with no file behind it.
    #[test]
    fn delete_does_not_touch_the_bookmarks_file() {
        let root = r34_vault("del-bm");
        fs::write(root.join("A.md"), "a\n").unwrap();
        fs::write(root.join("B.md"), "[[A]]\n").unwrap();
        write_bookmarks(&root, &["A".to_string(), "B".to_string()]).unwrap();
        let bm0 = fs::read(root.join(BM_FILE)).unwrap();
        let mut ix = Index::build(&root);
        delete_note_in(&root, &mut ix, "A").unwrap();
        assert_eq!(fs::read(root.join(BM_FILE)).unwrap(), bm0, "a delete rewrote .obsidian/bookmarks.json");
    }

    /// R34.1 + R34.2: the move renames the FILE and NOT ONE inbound link.
    /// This is the backend shape of "never rewrite links without the prompt":
    /// after move_note_in the vault is in Obsidian's answer-was-no state.
    #[test]
    fn move_note_renames_the_file_and_rewrites_no_link() {
        let root = r34_vault("move");
        fs::write(root.join("Old.md"), "# Heading\nbody [[Other]]\n").unwrap();
        fs::write(root.join("B.md"), "[[Old]] and [[Old|alias]] and [[Old#anchor]]").unwrap();
        fs::write(root.join("C.md"), "embed ![[Old]]").unwrap();
        fs::write(root.join("D.md"), "unrelated").unwrap();
        let mut ix = Index::build(&root);
        let (b0, c0, d0) = (
            fs::read(root.join("B.md")).unwrap(),
            fs::read(root.join("C.md")).unwrap(),
            fs::read(root.join("D.md")).unwrap(),
        );

        let (links, files) = move_note_in(&root, &mut ix, "Old", "New").unwrap();
        // 3 links in B + 1 embed in C, in 2 files — links are counted per
        // OCCURRENCE, so this can never be read off a backlink list (which
        // would say "2")
        assert_eq!((links, files), (4, 2), "blast radius the modal states");

        // the file moved, byte-for-byte, body untouched (R34.1)
        assert!(!root.join("Old.md").exists());
        assert_eq!(
            fs::read_to_string(root.join("New.md")).unwrap(),
            "# Heading\nbody [[Other]]\n",
            "the move must not touch the note's own text"
        );
        // and NOT ONE inbound link moved with it
        assert_eq!(fs::read(root.join("B.md")).unwrap(), b0, "B was rewritten without consent");
        assert_eq!(fs::read(root.join("C.md")).unwrap(), c0, "C was rewritten without consent");
        assert_eq!(fs::read(root.join("D.md")).unwrap(), d0);
        assert_eq!(ix.names(), ["B", "C", "D", "New"]);

        // ...and the consented half preserves alias, #anchor and embed form
        let wrote = update_links_in(&root, &mut ix, "Old", "New");
        assert_eq!(wrote, 2);
        assert_eq!(
            fs::read_to_string(root.join("B.md")).unwrap(),
            "[[New]] and [[New|alias]] and [[New#anchor]]"
        );
        assert_eq!(fs::read_to_string(root.join("C.md")).unwrap(), "embed ![[New]]");
        assert_eq!(fs::read(root.join("D.md")).unwrap(), d0, "an unlinked note is never rewritten");
        assert_eq!(ix.backlinks("New"), ["B", "C"]);
        let _ = fs::remove_dir_all(&root);
    }

    /// R34.11: collision NEVER overwrites. create_new(2) is the kernel's
    /// atomic exists-check — the refusal does not depend on a stat that a
    /// racing writer could invalidate, and the victim's bytes are the proof.
    #[test]
    fn move_note_never_overwrites_on_collision() {
        let root = r34_vault("collide");
        fs::write(root.join("A.md"), "the note being renamed").unwrap();
        fs::write(root.join("X.md"), "PRECIOUS — must survive").unwrap();
        fs::create_dir_all(root.join("Dir.md")).unwrap(); // a DIRECTORY in the way
        let mut ix = Index::build(&root);

        assert_eq!(move_note_in(&root, &mut ix, "A", "X").unwrap_err(), "target exists");
        assert_eq!(
            fs::read_to_string(root.join("X.md")).unwrap(),
            "PRECIOUS — must survive",
            "the target was clobbered"
        );
        assert_eq!(fs::read_to_string(root.join("A.md")).unwrap(), "the note being renamed");
        assert!(move_note_in(&root, &mut ix, "A", "Dir").is_err());
        assert!(root.join("Dir.md").is_dir());
        // a refused move leaves NO zero-byte claim behind anywhere
        let mut names: Vec<String> = fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["A.md", "Dir.md", "X.md"]);
        // rename onto ITSELF is a collision too, and must not truncate
        assert!(move_note_in(&root, &mut ix, "A", "A").is_err());
        assert_eq!(fs::read_to_string(root.join("A.md")).unwrap(), "the note being renamed");
        let _ = fs::remove_dir_all(&root);
    }

    /// R34.3: zero inbound links => (0, 0) => Obsidian shows NO modal. The
    /// count is what suppresses the prompt, so it gets its own assertion.
    #[test]
    fn move_note_blast_radius_is_zero_when_nothing_links_in() {
        let root = r34_vault("zero");
        fs::write(root.join("Lonely.md"), "nobody links here").unwrap();
        fs::write(root.join("Other.md"), "[[Somewhere]] else").unwrap();
        let mut ix = Index::build(&root);
        assert_eq!(ix.rename_blast("Lonely", "Renamed"), (0, 0));
        assert_eq!(move_note_in(&root, &mut ix, "Lonely", "Renamed").unwrap(), (0, 0));
        let _ = fs::remove_dir_all(&root);
    }

    /// the count is a PROMISE: whatever rename_blast says before the move,
    /// update_links delivers exactly that many rewritten links after it.
    #[test]
    fn blast_radius_equals_what_the_rewrite_actually_changes() {
        let root = r34_vault("promise");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("sub/Target.md"), "x").unwrap();
        fs::write(root.join("P.md"), "[[Target]] [[sub/Target]] [[Target|a]]").unwrap();
        fs::write(root.join("Q.md"), "![[sub/Target#h]]").unwrap();
        let mut ix = Index::build(&root);
        let before = ix.rename_blast("sub/Target", "sub/Moved");
        assert_eq!(before, (4, 2));
        let after = move_note_in(&root, &mut ix, "sub/Target", "sub/Moved").unwrap();
        assert_eq!(after, before);
        update_links_in(&root, &mut ix, "sub/Target", "sub/Moved");
        let (p, q) = (
            fs::read_to_string(root.join("P.md")).unwrap(),
            fs::read_to_string(root.join("Q.md")).unwrap(),
        );
        assert_eq!(p, "[[Moved]] [[sub/Moved]] [[Moved|a]]");
        assert_eq!(q, "![[sub/Moved#h]]");
        // exactly `links` occurrences changed, not one more
        assert_eq!(p.matches("Moved").count() + q.matches("Moved").count(), before.0);
        let _ = fs::remove_dir_all(&root);
    }

    /// R34.8: the consent flag round-trips through `.obsidian/app.json`, and
    /// the MERGE is the point — a vault that already configures
    /// attachmentFolderPath (R31.3) must still configure it afterwards. A
    /// remembered checkbox that eats the rest of someone's config is a worse
    /// bug than the modal it suppresses.
    #[test]
    fn link_consent_round_trips_and_preserves_other_config() {
        let root = r34_vault("consent");
        assert!(!link_consent_in(&root), "a fresh vault has no consent on record");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::write(root.join(".obsidian/app.json"), r#"{"attachmentFolderPath":"files"}"#).unwrap();
        assert!(!link_consent_in(&root), "an unrelated config is not consent");
        set_link_consent_in(&root, true).unwrap();
        assert!(link_consent_in(&root));
        let v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(root.join(".obsidian/app.json")).unwrap()).unwrap();
        assert_eq!(v["attachmentFolderPath"], "files", "the merge kept the key we do not own");
        assert_eq!(v["alwaysUpdateLinks"], true);
        // and it can be revoked without dropping the neighbour key either
        set_link_consent_in(&root, false).unwrap();
        assert!(!link_consent_in(&root));
        let v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(root.join(".obsidian/app.json")).unwrap()).unwrap();
        assert_eq!(v["attachmentFolderPath"], "files");
        let names: Vec<_> = fs::read_dir(root.join(".obsidian")).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, ["app.json"], "no stray temp left behind");
        let _ = fs::remove_dir_all(&root);
    }

    /// ...and an app.json we cannot parse is REFUSED, byte-for-byte intact.
    /// Same rule as the collision: data loss outranks the feature.
    #[test]
    fn set_link_consent_never_overwrites_an_unparseable_config() {
        let root = r34_vault("badcfg");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        let junk = "{ this is not json, but it IS someone's config\n";
        fs::write(root.join(".obsidian/app.json"), junk).unwrap();
        assert!(set_link_consent_in(&root, true).is_err());
        assert_eq!(fs::read_to_string(root.join(".obsidian/app.json")).unwrap(), junk);
        assert!(!link_consent_in(&root), "unparseable is never read as consent");
        // a JSON document that is not an object is refused too, not wrapped
        fs::write(root.join(".obsidian/app.json"), "[1,2,3]").unwrap();
        assert!(set_link_consent_in(&root, true).is_err());
        assert_eq!(fs::read_to_string(root.join(".obsidian/app.json")).unwrap(), "[1,2,3]");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rename_moves_refuses_overwrite() {
        let root = std::env::temp_dir().join(format!("opensidian-rn-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("A.md"), "body").unwrap();
        fs::write(root.join("B.md"), "other").unwrap();
        let mut ix = Index::build(&root);
        rename_in(&root, &mut ix, "A", "sub/A2").unwrap(); // parents created
        assert!(!root.join("A.md").exists());
        assert_eq!(fs::read_to_string(root.join("sub/A2.md")).unwrap(), "body");
        assert_eq!(ix.names(), ["B", "sub/A2"]); // index key moved with the file
        assert!(rename_in(&root, &mut ix, "sub/A2", "B").is_err()); // refuse overwrite
        assert!(rename_in(&root, &mut ix, "Ghost", "X").is_err()); // missing source
        assert!(rename_in(&root, &mut ix, "B", "../esc").is_err()); // traversal blocked
        let _ = fs::remove_dir_all(&root);
    }

    /// deep-tasks QE16: %%comments%% vanish from the reading render (inline and across
    /// lines, newlines kept), code keeps them, an unclosed %% stays text.
    #[test]
    fn reading_render_drops_obsidian_comments() {
        assert_eq!(strip_comments("%%3%%Normal priority"), "Normal priority");
        assert_eq!(strip_comments("a %%x%% b %%y%%c"), "a  b c");
        assert_eq!(strip_comments("a\n%%\nhid\nden\n%%\nb\n"), "a\n\n\n\n\nb\n");
        assert_eq!(strip_comments("`%%k%%` %%x%%z"), "`%%k%%` z");
        assert_eq!(strip_comments("```\n%%k%%\n```\n%%x%%y"), "```\n%%k%%\n```\ny");
        assert_eq!(strip_comments("50%% off"), "50%% off");
        assert_eq!(strip_comments("é%%ü%%ß"), "éß");
        let h = render_with("## %%3%%Normal priority", &[], &[], true);
        assert!(h.contains(">Normal priority</h2>") && !h.contains("%%"), "{h}");
        // live preview blocks are source-faithful: untouched
        assert!(render_with("%%3%%x", &[], &[], false).contains("%%3%%x"));
        // task checkbox line numbers survive a multi-line comment above
        let t = render_with("%%\na\n%%\n- [ ] t\n", &[], &[], true);
        assert!(t.contains("data-line=\"3\""), "{t}");
    }

    /// goal/linebreak REQ-3..16: a soft break is a `<br>` in the non-strict
    /// reading render and nothing else changes; strict (and live preview's
    /// `render_with`) is byte-identical to CommonMark.
    #[test]
    fn soft_break_renders_br_unless_strict() {
        let notes = vec!["Alpha".to_string(), "Beta".to_string()];
        let br = |s: &str| render_with_br(s, &notes, &[], true, true);
        let st = |s: &str| render_with_br(s, &notes, &[], true, false);
        // links / text / list continuation / quote / emphasis: one <br> per soft break
        for s in [
            "[[Alpha]]\n[[Beta]]",
            "[Alpha](https://example.com/a)\n[Beta](https://example.com/b)",
            "Alpha line\nBeta line",
            "- Alpha item\n  Beta continued\n- third item",
            "- Alpha item\nBeta lazy",
            "> Alpha quote\n> Beta quote",
            "*Alpha emph\nBeta emph*",
        ] {
            assert_eq!(br(s).matches("<br />").count(), 1, "{s:?} -> {}", br(s));
            assert_eq!(st(s).matches("<br />").count(), 0, "strict {s:?} -> {}", st(s));
            assert_eq!(br(s).replace("<br />\n", "\n"), st(s), "{s:?}: only the break may differ");
        }
        // hard breaks: <br> in both, exactly once
        for s in ["Alpha hard  \nBeta hard", "Alpha bs\\\nBeta bs"] {
            assert_eq!(br(s), st(s), "{s:?}");
            assert_eq!(st(s).matches("<br />").count(), 1, "{s:?}");
        }
        // REQ-16: code, table, math, heading, blank-line paragraphs untouched
        for s in [
            "```\nAlpha code\nBeta code\n```",
            "| col |\n| --- |\n| Alpha cell |\n| Beta cell |",
            "$$\n\\begin{aligned}a&=1\\\\\nb&=2\\end{aligned}\n$$",
            "# Alpha head\nBeta after",
            "Alpha para\n\nBeta para",
        ] {
            assert_eq!(br(s), st(s), "{s:?} must not react to the setting");
            assert!(!br(s).contains("<br"), "{s:?} -> {}", br(s));
        }
        // live preview's entry point is the strict (CommonMark) render
        assert_eq!(render_with("Alpha\nBeta", &notes, &[], false), render_with_br("Alpha\nBeta", &notes, &[], false, false));
    }

    /// goal graphparity: graph.json Forces keys MERGE into a stock-written file (foreign
    /// keys and their types survive), the file is created with `.obsidian` when absent
    #[test]
    fn graphforces_merge_preserves_foreign_keys() {
        let root = r34_vault("graphforces-merge");
        assert_eq!(graph_settings_in(&root), serde_json::json!({}), "absent file reads as {{}}");
        let _ = fs::remove_dir_all(root.join(".obsidian"));
        set_graph_settings_in(&root, &serde_json::json!({"linkDistance": 30, "close": false})).unwrap();
        assert_eq!(graph_settings_in(&root)["linkDistance"], serde_json::json!(30));
        fs::write(root.join(GRAPH_REL), r#"{"search":"tag:#x","showTags":true,"colorGroups":[{"query":"a"}],"scale":0.8,"repelStrength":10}"#).unwrap();
        set_graph_settings_in(&root, &serde_json::json!({"repelStrength": 20, "centerStrength": 0.25, "collapse-forces": false})).unwrap();
        let v = graph_settings_in(&root);
        assert_eq!(v["repelStrength"], serde_json::json!(20));
        assert_eq!(v["centerStrength"], serde_json::json!(0.25));
        assert_eq!(v["collapse-forces"], serde_json::json!(false));
        assert_eq!(v["search"], serde_json::json!("tag:#x"));
        assert_eq!(v["showTags"], serde_json::json!(true));
        assert_eq!(v["colorGroups"], serde_json::json!([{"query":"a"}]));
        assert_eq!(v["scale"], serde_json::json!(0.8));
        // graphctx: the Filters / Groups / Display keys are ours now
        let g = serde_json::json!([{"query": "tag:#a", "color": {"a": 1, "rgb": 16711680}}]);
        set_graph_settings_in(&root, &serde_json::json!({"search": "x", "showOrphans": false, "colorGroups": g, "nodeSizeMultiplier": 2.5, "collapse-filter": false})).unwrap();
        let v = graph_settings_in(&root);
        assert_eq!((v["search"].clone(), v["showOrphans"].clone(), v["colorGroups"].clone()), (serde_json::json!("x"), serde_json::json!(false), g));
        assert_eq!((v["nodeSizeMultiplier"].clone(), v["scale"].clone()), (serde_json::json!(2.5), serde_json::json!(0.8)));
        // ggkeep: the zoom is ours too, and merges like the rest
        set_graph_settings_in(&root, &serde_json::json!({"scale": 2.25})).unwrap();
        let v = graph_settings_in(&root);
        assert_eq!((v["scale"].clone(), v["search"].clone(), v["nodeSizeMultiplier"].clone()), (serde_json::json!(2.25), serde_json::json!("x"), serde_json::json!(2.5)));
    }

    /// an unparsable or non-object graph.json is refused, not replaced; foreign
    /// keys and wrongly typed values are refused before anything is written
    #[test]
    fn graphforces_refuses_bad_file_and_bad_patch() {
        let root = r34_vault("graphforces-refuse");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        for bad in ["{not json", "[1,2]"] {
            fs::write(root.join(GRAPH_REL), bad).unwrap();
            assert!(set_graph_settings_in(&root, &serde_json::json!({"linkStrength": 0.5})).is_err());
            assert_eq!(fs::read_to_string(root.join(GRAPH_REL)).unwrap(), bad, "file untouched");
            assert_eq!(graph_settings_in(&root), serde_json::json!({}));
        }
        fs::write(root.join(GRAPH_REL), "{}").unwrap();
        assert!(set_graph_settings_in(&root, &serde_json::json!({"frobnicate": 1})).is_err(), "not our key");
        for bad in [serde_json::json!(0), serde_json::json!(-1.5), serde_json::json!("2")] {
            assert!(set_graph_settings_in(&root, &serde_json::json!({"scale": bad})).is_err(), "scale must be a positive number");
        }
        assert!(set_graph_settings_in(&root, &serde_json::json!({"search": 1})).is_err(), "search not a string");
        assert!(set_graph_settings_in(&root, &serde_json::json!({"colorGroups": [{"query": "a"}]})).is_err(), "group without colour");
        assert!(set_graph_settings_in(&root, &serde_json::json!({"colorGroups": [{"query": "a", "color": {"a": 1, "rgb": 16777216}}]})).is_err(), "rgb past 24 bits");
        assert!(set_graph_settings_in(&root, &serde_json::json!({"linkDistance": "250"})).is_err(), "number as string");
        assert!(set_graph_settings_in(&root, &serde_json::json!({"close": 1})).is_err(), "bool as number");
        assert_eq!(fs::read_to_string(root.join(GRAPH_REL)).unwrap(), "{}");
    }

    /// goal/linebreak REQ-1: strictLineBreaks lives in app.json, default false,
    /// and writing it MERGES (other keys survive, the key stays on false)
    #[test]
    fn strict_line_breaks_round_trips_in_app_json() {
        let root = r34_vault("strictlb");
        assert!(!app_bool_in(&root, "strictLineBreaks"), "Obsidian default is OFF");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::write(root.join(".obsidian/app.json"), r#"{"alwaysUpdateLinks":true}"#).unwrap();
        set_app_bool_in(&root, "strictLineBreaks", true).unwrap();
        assert!(app_bool_in(&root, "strictLineBreaks"));
        assert!(link_consent_in(&root), "the other key survived");
        set_app_bool_in(&root, "strictLineBreaks", false).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(root.join(".obsidian/app.json")).unwrap()).unwrap();
        assert_eq!(v["strictLineBreaks"], serde_json::Value::Bool(false), "Obsidian keeps the key on false");
        assert_eq!(v["alwaysUpdateLinks"], serde_json::Value::Bool(true));
    }

    /// issue #119: "Properties in document" lives in app.json, default visible, written by
    /// merge; an unknown mode and an unparsable app.json are refused (the file is untouched)
    #[test]
    fn props_mode_round_trips_in_app_json() {
        let root = r34_vault("propsmode");
        assert_eq!(props_mode_in(&root), "visible", "Obsidian default is Visible");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::write(root.join(".obsidian/app.json"), r#"{"alwaysUpdateLinks":true}"#).unwrap();
        set_props_mode_in(&root, "hidden").unwrap();
        assert_eq!(props_mode_in(&root), "hidden");
        assert!(link_consent_in(&root), "the other key survived");
        set_props_mode_in(&root, "source").unwrap();
        assert_eq!(props_mode_in(&root), "source");
        assert!(set_props_mode_in(&root, "bogus").is_err());
        assert_eq!(props_mode_in(&root), "source");
        fs::write(root.join(".obsidian/app.json"), "{nope").unwrap();
        assert!(set_props_mode_in(&root, "visible").is_err());
        assert_eq!(fs::read_to_string(root.join(".obsidian/app.json")).unwrap(), "{nope", "never overwritten");
        assert_eq!(props_mode_in(&root), "visible");
    }

    /// goal/minimalmargin: readableLineLength defaults ON (absent key, absent or
    /// unparsable app.json) and follows an explicit bool either way
    #[test]
    fn readable_line_length_defaults_on() {
        let root = r34_vault("rlw");
        assert!(readable_line_length_in(&root), "no app.json = Obsidian default ON");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::write(root.join(".obsidian/app.json"), "{}").unwrap();
        assert!(readable_line_length_in(&root), "absent key = ON");
        fs::write(root.join(".obsidian/app.json"), r#"{"readableLineLength":false}"#).unwrap();
        assert!(!readable_line_length_in(&root));
        fs::write(root.join(".obsidian/app.json"), r#"{"readableLineLength":true}"#).unwrap();
        assert!(readable_line_length_in(&root));
        fs::write(root.join(".obsidian/app.json"), "not json").unwrap();
        assert!(readable_line_length_in(&root), "unparsable = default ON");
    }

    #[test]
    fn render_blocks_matches_per_block_render() {
        let notes = vec!["Ideas".to_string(), "sub/Nested".to_string()];
        let blocks: Vec<String> = [
            "# Title [[Ideas]]",
            "plain para with [[Nested]] and [[Nope]]",
            "- a\n- b [[Ideas|alias]]",
            "```\n[[Ideas]]\n```",
            "",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let batch = render_blocks_with(&blocks, &notes, &[]);
        assert_eq!(batch.len(), blocks.len());
        for (b, out) in blocks.iter().zip(&batch) {
            assert_eq!(*out, render_md(b, &notes), "block {b:?} diverged");
        }
        assert!(render_blocks_with(&[], &notes, &[]).is_empty());
    }

    #[test]
    fn recent_list_dedups_newest_first_capped() {
        let l = push_recent(vec![], "/a");
        let l = push_recent(l, "/b");
        assert_eq!(l, vec!["/b", "/a"]); // newest first
        let l = push_recent(l, "/a");    // re-open dedups + promotes
        assert_eq!(l, vec!["/a", "/b"]);
        let mut l = l;
        for i in 0..10 { l = push_recent(l, &format!("/v{i}")); }
        assert_eq!(l.len(), 8);          // capped
        assert_eq!(l[0], "/v9");
    }

    /// audit #1: the consented link rewrite writes fd-relative and skips a
    /// note that became a symlink after the index saw it
    #[cfg(unix)]
    #[test]
    fn vaultfs_link_rewrite_skips_a_note_swapped_for_a_symlink() {
        use std::os::unix::fs::symlink;
        let root = tmp_vault("vfs-links");
        let outside = std::env::temp_dir().join(format!("opensidian-vfs-links-out-{}", std::process::id()));
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("Victim.md"), "untouched [[Old]]").unwrap();
        fs::write(root.join("Old.md"), "o").unwrap();
        fs::write(root.join("A.md"), "[[Old]]").unwrap();
        fs::write(root.join("sub/B.md"), "[[Old|b]]").unwrap();
        fs::write(root.join("C.md"), "[[Old]] c").unwrap();
        let mut ix = Index::build(&root);
        move_note_in(&root, &mut ix, "Old", "New").unwrap();
        // after the index saw C as a real note, C becomes a symlink outward
        fs::remove_file(root.join("C.md")).unwrap();
        symlink(outside.join("Victim.md"), root.join("C.md")).unwrap();
        let wrote = update_links_in(&root, &mut ix, "Old", "New");
        assert_eq!(wrote, 2, "only the two real notes are rewritten");
        assert_eq!(fs::read_to_string(root.join("A.md")).unwrap(), "[[New]]");
        assert_eq!(fs::read_to_string(root.join("sub/B.md")).unwrap(), "[[New|b]]");
        assert_eq!(fs::read_to_string(outside.join("Victim.md")).unwrap(), "untouched [[Old]]");
        assert!(fs::symlink_metadata(root.join("C.md")).unwrap().file_type().is_symlink());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    /// pf-save: write_note's stamp precondition. The stamp it returns is accepted back
    /// while the disk is untouched; ANY other writer (an in-place edit, an atomic
    /// replace, a delete) makes it refuse with STALE and leave the disk as it is.
    #[test]
    fn write_note_expect_refuses_a_disk_it_did_not_write() {
        let root = tmp_vault("pfsave-stamp");
        fs::write(root.join("S.md"), "base").unwrap();
        let mut ix = Index::build(&root);
        let s1 = write_note_expect(&root, &mut ix, "S", "one", None).unwrap();
        assert!(!s1.is_empty());
        let s2 = write_note_expect(&root, &mut ix, "S", "two", Some(&s1)).unwrap();
        assert_eq!(fs::read_to_string(root.join("S.md")).unwrap(), "two");
        assert_ne!(s1, s2, "an atomic replace is a new stamp");
        assert_eq!(write_note_expect(&root, &mut ix, "S", "x", Some(&s1)).unwrap_err(), STALE);
        // external in-place append, same inode
        use std::io::Write as _;
        std::fs::OpenOptions::new().append(true).open(root.join("S.md")).unwrap().write_all(b"\next").unwrap();
        assert_eq!(write_note_expect(&root, &mut ix, "S", "three", Some(&s2)).unwrap_err(), STALE);
        assert_eq!(fs::read_to_string(root.join("S.md")).unwrap(), "two\next", "a refused save writes nothing");
        assert_eq!(ix.content("S"), Some("two"), "and leaves the index alone");
        let s3 = write_note_expect(&root, &mut ix, "S", "three", None).unwrap();
        fs::remove_file(root.join("S.md")).unwrap();
        assert_eq!(write_note_expect(&root, &mut ix, "S", "four", Some(&s3)).unwrap_err(), STALE);
        assert!(!root.join("S.md").exists(), "a deleted note is not resurrected by the fast path");
        let _ = fs::remove_dir_all(&root);
    }

    /// as-encode (#474): the save result carries the UTF-8 size of what landed on disk, so the UI's
    /// census [svq:n,bytes] needs no whole-note TextEncoder pass per save. Same number the UI used to
    /// compute (TextEncoder = UTF-8 = the file's size), for empty / multibyte+emoji / CRLF / 5k / 50k.
    #[test]
    fn write_res_bytes_is_the_utf8_size_on_disk() {
        let root = tmp_vault("asenc-bytes");
        let mut ix = Index::build(&root);
        let big = |n: usize| (0..n).map(|i| format!("line {i} lorem ipsum dolor ü 🙂\n")).collect::<String>();
        let cases: Vec<(&str, String)> = vec![
            ("empty", String::new()),
            ("emoji", "héllo wörld 🙂 👨‍👩‍👧 日本語 \u{200b}x\n".to_string()),
            ("crlf", "a\r\nb  c\r\n\r\nd".to_string()),
            ("n5k", big(5_000)),
            ("n50k", big(50_000)),
        ];
        for (name, c) in &cases {
            let stamp = write_note_expect(&root, &mut ix, name, c, None).unwrap();
            let r = write_res(stamp.clone(), c);
            let disk = fs::metadata(root.join(format!("{name}.md"))).unwrap().len() as usize;
            assert_eq!(r.bytes, disk, "{name}: bytes == file size on disk");
            assert_eq!(r.bytes, fs::read(root.join(format!("{name}.md"))).unwrap().len(), "{name}");
            assert_eq!(serde_json::to_value(&r).unwrap(), serde_json::json!({"stamp": stamp, "bytes": disk}), "{name}: IPC shape");
        }
        // a multibyte note: UTF-8 bytes, not UTF-16 units (what String.length would have said)
        let e = &cases[1].1;
        assert!(write_res(String::new(), e).bytes > e.encode_utf16().count());
        let _ = fs::remove_dir_all(&root);
    }

    /// audit #2/#4 at the command core: save + new note never follow a planted
    /// temp symlink or a symlinked parent
    #[cfg(unix)]
    #[test]
    fn vaultfs_note_save_and_create_refuse_symlinks() {
        use std::os::unix::fs::symlink;
        let root = tmp_vault("vfs-save");
        let outside = std::env::temp_dir().join(format!("opensidian-vfs-save-out-{}", std::process::id()));
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("target"), "OUT").unwrap();
        fs::write(root.join("X.md"), "x").unwrap();
        symlink(outside.join("target"), root.join("X.md.tmp")).unwrap();
        symlink(&outside, root.join("link")).unwrap();
        let mut ix = Index::build(&root);
        write_note_in(&root, &mut ix, "X", "SAVED").unwrap();
        assert_eq!(fs::read_to_string(root.join("X.md")).unwrap(), "SAVED");
        assert_eq!(fs::read_to_string(outside.join("target")).unwrap(), "OUT");
        assert!(write_note_in(&root, &mut ix, "link/N", "n").is_err());
        assert!(create_note_in(&root, &mut ix, "link/M", "m").is_err());
        assert!(create_note_in(&root, &mut ix, "link/deep/M", "m").is_err());
        assert!(ix.content("link/N").is_none() && ix.content("link/M").is_none());
        let names: Vec<_> = fs::read_dir(&outside).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, ["target"], "nothing created outside the vault");
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    /// audit #5 at the command core: with `.obsidian` swapped for a symlink
    /// out of the vault, EVERY config writer refuses — app.json, the layout,
    /// bookmarks, appearance.json and the built-in theme seed — and nothing
    /// is created or changed behind the link
    #[cfg(unix)]
    #[test]
    fn vaultfs_symlinked_obsidian_refuses_every_config_write() {
        use std::os::unix::fs::symlink;
        let root = tmp_vault("vfs-obs");
        let outside = std::env::temp_dir().join(format!("opensidian-vfs-obs-out-{}", std::process::id()));
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("app.json"), "{}").unwrap();
        symlink(&outside, root.join(".obsidian")).unwrap();
        assert!(set_app_bool_in(&root, "alwaysUpdateLinks", true).is_err(), "app.json");
        assert!(write_layout_in(&root, "{}").is_err(), "workspace.json");
        assert!(write_bm_tree(&root, &[]).is_err(), "bookmarks.json");
        assert!(themefs::set_css_theme(&root, "Minimal").is_err(), "appearance.json");
        let rep = builtins::seed_builtin_themes(&root);
        assert!(rep.wrote.is_empty() && rep.kept.is_empty(), "theme seed: {rep:?}");
        let names: Vec<_> = fs::read_dir(&outside).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, ["app.json"], "nothing created behind the symlink");
        assert_eq!(fs::read_to_string(outside.join("app.json")).unwrap(), "{}");
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    /// audit #6: delete-to-trash, move, mkdir and attachment drop refuse a
    /// symlinked directory in the vault and create NOTHING behind it.
    #[cfg(unix)]
    #[test]
    fn vaultfs_trash_move_mkdir_drop_refuse_symlinked_dirs() {
        use std::os::unix::fs::symlink;
        let root = tmp_vault("vfs-mv");
        let outside = std::env::temp_dir().join(format!("opensidian-vfs-mv-out-{}", std::process::id()));
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&outside).unwrap();
        fs::write(root.join("N.md"), "trash me").unwrap();
        fs::write(root.join("M.md"), "move me").unwrap();
        symlink(&outside, root.join(".trash")).unwrap();
        symlink(&outside, root.join("out")).unwrap();
        let mut ix = Index::build(&root);
        assert!(delete_note_in(&root, &mut ix, "N").is_err(), "symlinked .trash");
        assert_eq!(fs::read_to_string(root.join("N.md")).unwrap(), "trash me");
        assert!(ix.content("N").is_some(), "a refused delete keeps the index key");
        assert!(move_note_in(&root, &mut ix, "M", "out/M").is_err(), "symlinked move target dir");
        assert!(move_note_in(&root, &mut ix, "M", "out/deep/M").is_err(), "symlinked ancestor");
        assert_eq!(fs::read_to_string(root.join("M.md")).unwrap(), "move me");
        assert!(vaultfs::mkdir_p(&root, Path::new("out/x")).is_err(), "create_dir");
        assert!(note_path_in(&root, "out/x/N", true).is_none());
        let names: Vec<_> = fs::read_dir(&outside).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert!(names.is_empty(), "created behind a symlink: {names:?}");
        // positive control: real dirs work through the same calls
        fs::remove_file(root.join(".trash")).unwrap();
        assert_eq!(delete_note_in(&root, &mut ix, "N").unwrap(), ".trash/N.md");
        assert_eq!(fs::read_to_string(root.join(".trash/N.md")).unwrap(), "trash me");
        fs::write(root.join("N.md"), "second").unwrap();
        let mut ix = Index::build(&root);
        assert_eq!(delete_note_in(&root, &mut ix, "N").unwrap(), ".trash/N.1.md", "never overwrites");
        move_note_in(&root, &mut ix, "M", "real/deep/M").unwrap();
        assert_eq!(fs::read_to_string(root.join("real/deep/M.md")).unwrap(), "move me");
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    /// audit #9: the sidebar folder walk never descends a symlinked dir
    #[cfg(unix)]
    #[test]
    fn vaultfs_list_folders_skips_symlinked_dirs_and_cycles() {
        use std::os::unix::fs::symlink;
        let root = tmp_vault("vfs-lf");
        let outside = std::env::temp_dir().join(format!("opensidian-vfs-lf-out-{}", std::process::id()));
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(outside.join("secret")).unwrap();
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::create_dir_all(root.join(".hidden/x")).unwrap();
        symlink(&root, root.join("a/loop")).unwrap(); // a/loop -> vault root: a cycle
        symlink(root.join("a"), root.join("a/b/up")).unwrap(); // a/b/up -> a
        symlink(&outside, root.join("out")).unwrap(); // a link out of the vault
        // tmp_vault pre-creates sub/; no loop, up, out, .hidden
        assert_eq!(list_folders_in(&root), vec!["a".to_string(), "a/b".to_string(), "sub".to_string()]);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    /// audit #6, the race: the trash dir (and a move's target dir) is swapped
    /// for a symlink AFTER it was resolved. The rename goes through the held
    /// dir fd, so the note lands in the moved real dir — never outside.
    #[cfg(unix)]
    #[test]
    fn vaultfs_dir_swapped_mid_trash_and_move_never_leaves_the_vault() {
        use std::os::unix::fs::symlink;
        let root = tmp_vault("vfs-race");
        let outside = std::env::temp_dir().join(format!("opensidian-vfs-race-out-{}", std::process::id()));
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&outside).unwrap();
        fs::write(root.join("N.md"), "trash me").unwrap();
        fs::write(root.join("M.md"), "move me").unwrap();
        fs::create_dir_all(root.join(".trash")).unwrap();
        let swap = |at: &'static str, dir: &'static str| {
            let (r, o) = (root.clone(), outside.clone());
            let mut done = false;
            vaultfs::set_hook(Some(Box::new(move |p| {
                if p == at && !done {
                    done = true;
                    fs::rename(r.join(dir), r.join(format!("{dir}-moved"))).unwrap();
                    symlink(&o, r.join(dir)).unwrap();
                }
            })));
        };
        let mut ix = Index::build(&root);
        swap("trash:resolved", ".trash");
        let r = delete_note_in(&root, &mut ix, "N");
        swap("move_file:claimed", "sub");
        let m = move_note_in(&root, &mut ix, "M", "sub/M");
        vaultfs::set_hook(None);
        assert!(r.is_ok() && m.is_ok(), "{r:?} {m:?}");
        let names: Vec<_> = fs::read_dir(&outside).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert!(names.is_empty(), "a byte landed OUTSIDE the vault: {names:?}");
        assert_eq!(fs::read_to_string(root.join(".trash-moved/N.md")).unwrap(), "trash me");
        assert_eq!(fs::read_to_string(root.join("sub-moved/M.md")).unwrap(), "move me");
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    /// S2: symlinked dir + file inside the vault are invisible: not indexed,
    /// not snapshotted, not readable, not writable, not creatable-through
    #[cfg(unix)]
    #[test]
    fn symlinks_are_not_part_of_the_vault() {
        use std::os::unix::fs::symlink;
        let root = tmp_vault("sym");
        let outside = std::env::temp_dir().join(format!("opensidian-sym-out-{}", std::process::id()));
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("Secret.md"), "secret").unwrap();
        fs::write(root.join("A.md"), "[[L]] [[link/Secret]]").unwrap();
        symlink(&outside, root.join("link")).unwrap(); // dir link
        symlink(outside.join("Secret.md"), root.join("L.md")).unwrap(); // file link
        // not listed (Index::build + watcher::snapshot share the walk)
        let ix = Index::build(&root);
        assert_eq!(ix.names(), ["A"]);
        assert_eq!(watcher::snapshot(&root).keys().cloned().collect::<Vec<_>>(), ["A"]);
        // not readable
        assert_eq!(note_path_in(&root, "L", false), None);
        assert_eq!(note_path_in(&root, "link/Secret", false), None);
        assert_eq!(note_path_in(&root, "A", false), Some(root.canonicalize().unwrap().join("A.md")));
        // not writable: create=true must not mkdir through the link either
        assert_eq!(note_path_in(&root, "L", true), None);
        assert_eq!(note_path_in(&root, "link/New", true), None);
        assert_eq!(note_path_in(&root, "link/deep/er/New", true), None);
        assert!(!outside.join("New.md").exists());
        assert!(!outside.join("deep").exists());
        assert_eq!(fs::read_to_string(outside.join("Secret.md")).unwrap(), "secret");
        // rename refuses both directions
        let mut ix = Index::build(&root);
        assert!(rename_in(&root, &mut ix, "A", "link/A").is_err());
        assert!(rename_in(&root, &mut ix, "L", "X").is_err());
        assert!(root.join("A.md").is_file());
        assert!(!outside.join("A.md").exists());
        // a plain note still round-trips through create=true (parents made)
        let p = note_path_in(&root, "sub/deep/N", true).unwrap();
        assert!(p.parent().unwrap().is_dir());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    /// SVG is served on one condition (IMG_TYPES): it is only ever shown as an
    /// image. Pinned here: the embed is an <img>, nothing else; and the policy the
    /// response carries runs no script, opens no connection and sandboxes it.
    #[test]
    fn svg_embeds_are_images_and_their_response_policy_is_inert() {
        let root = tmp_vault("svg-embed");
        fs::write(root.join("logo.svg"), "<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>").unwrap();
        let ix = Index::build(&root);
        assert_eq!(ix.images(), ["logo.svg"]);
        let h = image_html(ix.images(), "logo.svg", "");
        assert!(h.starts_with("<img ") && h.contains(&format!("src=\"{}\"", custom_scheme_url(IMG_SCHEME, "logo.svg"))), "{h}");
        for tag in ["<object", "<iframe", "<embed", "<svg", "<script"] {
            assert!(!h.contains(tag), "{tag} in {h}");
        }
        let d: Vec<&str> = SVG_CSP.split(';').map(str::trim).collect();
        assert!(d.contains(&"default-src 'none'") && d.contains(&"sandbox"), "{SVG_CSP}");
        assert!(!SVG_CSP.contains("script-src") && !SVG_CSP.contains("connect-src") && !SVG_CSP.contains("http"), "{SVG_CSP}");
        let _ = fs::remove_dir_all(&root);
    }

    /// #276: both stock embed syntaxes of a vault SVG render as ONE <img> on our
    /// scheme, in reading view and in the editing render, and the URL round-trips
    /// to the SVG bytes with Content-Type image/svg+xml. Case of the extension
    /// does not matter (as for png); a sizing suffix keeps it an <img>.
    #[test]
    fn svg_embeds_render_as_img_in_both_syntaxes_and_round_trip() {
        let root = tmp_vault("svg276");
        fs::create_dir_all(root.join("art")).unwrap();
        let svg = b"<svg xmlns='http://www.w3.org/2000/svg' width='200' height='100'><rect width='100' height='100' fill='#1971c2'/></svg>";
        for p in ["logo.svg", "art/UP.SVG"] {
            fs::write(root.join(p), svg).unwrap();
        }
        let ix = Index::build(&root);
        assert_eq!(ix.images(), ["art/UP.SVG", "logo.svg"], "{:?}", ix.images());
        for reading in [true, false] {
            for md in ["![[logo.svg]]", "![](logo.svg)", "![[logo.svg|120]]", "![[UP.SVG]]", "![](art/UP.SVG)"] {
                let h = render_with(md, &[], ix.images(), reading);
                assert_eq!(h.matches("<img ").count(), 1, "{md} reading={reading}: {h}");
                assert!(!h.contains("could not be found"), "{md}: {h}");
                for tag in ["<svg", "<object", "<iframe", "<embed", "<script"] {
                    assert!(!h.contains(tag), "{md}: {tag} in {h}");
                }
                let i = h.find("src=\"").unwrap() + 5;
                let url = h[i..].split('"').next().unwrap();
                let target = url.strip_prefix(&custom_scheme_url(IMG_SCHEME, "")).expect(url);
                let (mime, bytes) = serve_image(&root, target).unwrap_or_else(|| panic!("{md} -> {url} served nothing"));
                assert_eq!((mime, bytes.as_slice()), ("image/svg+xml", &svg[..]), "{md}");
            }
        }
        let _ = fs::remove_dir_all(&root);
    }

    /// #276 negative half: an SVG is served only as a vault member. A missing
    /// one is R29.4's banner (no URL); traversal, a symlink out of the vault and
    /// look-alike extensions (svgz, svg.html, a note named x.svg.md) serve nothing.
    #[test]
    #[cfg(unix)] // symlinks, FIFOs or mode bits
    fn svg_serving_stays_vault_confined_and_exact() {
        use std::os::unix::fs::symlink;
        let root = tmp_vault("svg276neg");
        let outside = std::env::temp_dir().join(format!("opensidian-svgout-{}", std::process::id()));
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.svg"), b"<svg/>").unwrap();
        symlink(outside.join("secret.svg"), root.join("link.svg")).unwrap();
        for p in ["z.svgz", "page.svg.html", "n.svg.md"] {
            fs::write(root.join(p), b"<svg/>").unwrap();
        }
        let ix = Index::build(&root);
        assert!(ix.images().is_empty(), "{:?}", ix.images());
        let h = image_html(ix.images(), "missing.svg", "");
        assert!(h.contains("could not be found") && !h.contains(IMG_SCHEME), "{h}");
        for t in ["link.svg", "z.svgz", "page.svg.html", "n.svg.md", "../secret.svg", "%2e%2e/secret.svg", "missing.svg"] {
            assert!(serve_image(&root, t).is_none(), "{t} was served");
        }
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    /// #276: the response headers. Every image gets its exact type + nosniff +
    /// no-store; an SVG additionally gets SVG_CSP (no script, no network, sandbox).
    /// Raster types keep exactly the three headers they had.
    #[test]
    fn img_headers_make_svg_inert_and_leave_raster_unchanged() {
        let svg = img_headers("image/svg+xml");
        assert!(svg.contains(&("Content-Type", "image/svg+xml")) && svg.contains(&("X-Content-Type-Options", "nosniff")), "{svg:?}");
        assert!(svg.contains(&("Content-Security-Policy", SVG_CSP)), "{svg:?}");
        for (_, mime) in IMG_TYPES.iter().filter(|(e, _)| *e != "svg") {
            assert_eq!(
                img_headers(mime),
                vec![("Content-Type", *mime), ("X-Content-Type-Options", "nosniff"), ("Cache-Control", "no-store")]
            );
        }
        let d: Vec<&str> = SVG_CSP.split(';').map(str::trim).collect();
        for need in ["default-src 'none'", "sandbox"] {
            assert!(d.contains(&need), "{need} missing: {SVG_CSP}");
        }
        for bad in ["script", "connect", "http", "*", "'self'", "unsafe-eval", "frame", "object"] {
            assert!(!SVG_CSP.contains(bad), "{bad} in {SVG_CSP}");
        }
    }

    /// #276 root cause guard: live preview (ui/editor.js Ed.IMG_EXTS) and the
    /// reading view / byte server (index::IMG_EXTS) must name the SAME image set,
    /// or one view draws an embed the other calls missing.
    #[test]
    fn live_preview_image_exts_match_the_index() {
        let js = include_str!("../../ui/editor.js");
        let line = js.lines().find(|l| l.trim_start().starts_with("IMG_EXTS: [")).expect("Ed.IMG_EXTS");
        let inner = line.split('[').nth(1).and_then(|s| s.split(']').next()).expect(line);
        let exts: Vec<&str> = inner.split(',').map(|s| s.trim().trim_matches('"')).filter(|s| !s.is_empty()).collect();
        assert_eq!(exts, index::IMG_EXTS.to_vec(), "ui/editor.js Ed.IMG_EXTS vs index::IMG_EXTS");
        assert!(exts.contains(&"svg"));
    }

    /// CodeAnt #262 (ui/editor.js:478): `![[https://host/logo.svg]]` is a REMOTE
    /// image in reading view (image_html checks url_scheme before any vault
    /// lookup), so it is the remote banner, never "<url> could not be found" —
    /// for svg exactly as for png. Live preview must take the same decision: its
    /// wikilink image branch hands imgEl the remote flag (as the `![](…)` branch
    /// does), and imgEl mirrors image_html's other-scheme banner. Phase svgrender
    /// pins the painted result in both views on the box.
    #[test]
    fn remote_wikilink_image_embed_is_the_remote_banner_in_both_views() {
        for t in ["https://host/logo.svg", "https://host/logo.png", "HTTPS://HOST/LOGO.SVG", "http://host/logo.svg"] {
            for reading in [true, false] {
                let h = render_with(&format!("![[{t}]]"), &[], &["logo.svg".into(), "logo.png".into()], reading);
                assert!(h.contains("data-sec=\"remoteMedia\"") && h.contains("\u{201c}remote image\u{201d} was blocked."), "{t} reading={reading}: {h}");
                assert!(!h.contains("could not be found") && !h.contains("<img") && !h.contains("host/"), "{t} reading={reading}: {h}");
            }
        }
        let h = render_with("![[ftp://host/logo.svg]]", &[], &["logo.svg".into()], true);
        assert!(h.contains("\u{201c}remote image\u{201d} could not be found.") && !h.contains("<img"), "{h}");
        let js = include_str!("../../ui/editor.js");
        let wl = js.lines().find(|l| l.contains("eadd(Ed.imgEl(target,")).expect("live preview wikilink image branch");
        assert!(wl.contains("/^https?:/i.test(target)"), "live preview ![[url]] does not pass image_html's remote decision: {wl}");
        let body = js.split("  imgEl(target, alt, remote) {").nth(1).and_then(|s| s.split("\n  },").next()).expect("Ed.imgEl");
        let (sch, src) = (body.find("/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(target)"), body.find("Ed.imgSrc(target)"));
        assert!(sch.is_some() && sch < src, "Ed.imgEl looks a scheme target up in the vault before image_html's banner");
    }

    /// R29 images, POSITIVE half: the shapes that MUST serve bytes. Kept next
    /// to the traversal test because a containment check that refuses
    /// everything also passes the negative one.
    #[test]
    fn img_serves_contained_vault_images_only() {
        let root = tmp_vault("img-ok");
        let px = b"\x89PNG\r\n\x1a\nfake-but-bytes";
        for f in ["pic.png", "my pic.png", "UPPER.PNG", "sub/nested.jpeg", "doc.md", "vec.svg"] {
            fs::write(root.join(f), px).unwrap();
        }
        let croot = root.canonicalize().unwrap();
        // R29.2 relative + subfolder; R29.3 percent-decoded space
        assert_eq!(img_path_in(&root, "pic.png"), Some(croot.join("pic.png")));
        assert_eq!(img_path_in(&root, "sub/nested.jpeg"), Some(croot.join("sub/nested.jpeg")));
        assert_eq!(img_path_in(&root, "my%20pic.png"), Some(croot.join("my pic.png")));
        assert_eq!(img_path_in(&root, "my pic.png"), Some(croot.join("my pic.png")));
        // extension match is case-insensitive, the Content-Type comes from OUR table
        assert_eq!(serve_image(&root, "UPPER.PNG").unwrap().0, "image/png");
        assert_eq!(serve_image(&root, "sub/nested.jpeg").unwrap().0, "image/jpeg");
        assert_eq!(serve_image(&root, "pic.png").unwrap().1, px.to_vec());
        // R29.8: svg is served, as svg (IMG_TYPES says why that is safe); non-images never
        assert_eq!(img_path_in(&root, "vec.svg"), Some(croot.join("vec.svg")));
        assert_eq!(serve_image(&root, "vec.svg").unwrap().0, "image/svg+xml");
        assert_eq!(img_path_in(&root, "doc.md"), None);
        assert_eq!(img_path_in(&root, "pic"), None);
        // R29.4: a missing file serves nothing — same None as an escape, no leak
        assert_eq!(img_path_in(&root, "nope.png"), None);
        // S5-style cap: an oversized image is not part of the vault either
        let big = root.join("big.png");
        fs::write(&big, px).unwrap();
        assert!(img_path_in(&root, "big.png").is_some());
        let f = fs::OpenOptions::new().write(true).open(&big).unwrap();
        f.set_len(MAX_IMG_BYTES + 1).unwrap();
        assert_eq!(img_path_in(&root, "big.png"), None);
        let _ = fs::remove_dir_all(&root);
    }

    /// R29.5 + S2: every escape serves NO bytes, in both directions —
    /// a target that walks out, and a symlink inside the vault that points out.
    /// The positive control (a genuinely SYMLINKED VAULT still serves) is in
    /// the same test on purpose: canonicalizing only one side passes one half
    /// and fails the other, which is the likely failure mode.
    #[cfg(unix)]
    #[test]
    fn img_traversal_and_symlink_escapes_serve_no_bytes() {
        use std::os::unix::fs::symlink;
        let root = tmp_vault("img-esc");
        let outside = std::env::temp_dir().join(format!("opensidian-img-out-{}", std::process::id()));
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&outside).unwrap();
        let px = b"\x89PNG\r\n\x1a\nsecret-bytes";
        fs::write(outside.join("outside.png"), px).unwrap();
        fs::write(root.join("pic.png"), b"\x89PNG\r\n\x1a\nin-vault").unwrap();
        // a HIDDEN component is not a vault member (same rule as notes, safe_rel).
        // The file is created on purpose: without it the `.hidden/pic.png` case
        // below would be refused by a failed canonicalize instead of by the
        // check, and deleting safe_rel would not turn this test red.
        fs::create_dir_all(root.join(".hidden")).unwrap();
        fs::write(root.join(".hidden/pic.png"), px).unwrap();
        // the out-of-vault file EXISTS — refusing it must not depend on a stat miss
        assert!(outside.join("outside.png").is_file());
        for t in [
            "../../../etc/passwd",
            "../outside.png",
            "sub/../../outside.png",
            "..%2foutside.png",
            "%2e%2e%2foutside.png",
            "%2e%2e/outside.png",
            "/etc/passwd",
            "/tmp/opensidian-img-out.png",
            "file:///etc/passwd",
            "pic.png\0.txt",
            "pic.png%00.txt",
            ".hidden/pic.png",
            "%zz.png",
            "%2",
        ] {
            assert_eq!(img_path_in(&root, t), None, "escaped the vault: {t:?}");
            assert!(serve_image(&root, t).is_none(), "served bytes for {t:?}");
        }
        // a symlink INSIDE the vault pointing OUT of it: leaf link and dir link
        symlink(outside.join("outside.png"), root.join("link.png")).unwrap();
        symlink(&outside, root.join("out")).unwrap();
        assert_eq!(img_path_in(&root, "link.png"), None);
        assert_eq!(img_path_in(&root, "out/outside.png"), None);
        assert!(serve_image(&root, "link.png").is_none());
        assert!(serve_image(&root, "out/outside.png").is_none());
        // POSITIVE CONTROL (req S2): a vault reached THROUGH a symlink still
        // serves its own images — this is what canonicalizing the root buys.
        let vlink = std::env::temp_dir().join(format!("opensidian-img-vlink-{}", std::process::id()));
        let _ = fs::remove_file(&vlink);
        symlink(&root, &vlink).unwrap();
        assert_eq!(serve_image(&vlink, "pic.png").unwrap().1, b"\x89PNG\r\n\x1a\nin-vault".to_vec());
        assert_eq!(img_path_in(&vlink, "link.png"), None); // still refused through the link
        let _ = fs::remove_file(&vlink);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    /* cvf-mediasrv: a vault with media files and an outside dir. */
    fn media_vault(tag: &str) -> (PathBuf, PathBuf) {
        let root = tmp_vault(tag);
        let outside = std::env::temp_dir().join(format!("opensidian-{tag}-out-{}", std::process::id()));
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.mp3"), b"OUTSIDE").unwrap();
        fs::write(root.join("tone.mp3"), b"0123456789").unwrap();
        fs::write(root.join("sub/clip.MP4"), b"vid").unwrap();
        (root, outside)
    }

    /* cvf-mediasrv ruling 1.2: media_rename */
    #[test]
    fn media_rename_happy_path_moves_the_file() {
        let (root, outside) = media_vault("mren-ok");
        assert_eq!(media_rename_in(&root, "tone.mp3", "song.mp3"), Ok(()));
        assert!(!root.join("tone.mp3").exists());
        assert_eq!(fs::read(root.join("song.mp3")).unwrap(), b"0123456789");
        // case of the extension may differ, a vault folder is fine
        assert_eq!(media_rename_in(&root, "sub/clip.MP4", "sub/new clip.mp4"), Ok(()));
        assert!(root.join("sub/new clip.mp4").is_file());
        // the image card has the same menu (963-cvfmenus renames media/pic.png)
        fs::write(root.join("sub/pic.png"), b"png").unwrap();
        assert_eq!(media_rename_in(&root, "sub/pic.png", "sub/pic2.png"), Ok(()));
        assert!(root.join("sub/pic2.png").is_file() && !root.join("sub/pic.png").exists());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn media_rename_refuses_an_extension_change_or_non_media() {
        let (root, outside) = media_vault("mren-ext");
        fs::write(root.join("n.md"), b"#").unwrap();
        fs::write(root.join("v.html"), b"<html/>").unwrap();
        fs::write(root.join("pic.png"), b"png").unwrap();
        for (a, b) in [("tone.mp3", "tone.wav"), ("tone.mp3", "tone.md"), ("tone.mp3", "tone"), ("n.md", "n.mp3"), ("n.md", "m.md"), ("pic.png", "pic.jpg"), ("v.html", "w.html"), ("pic.png", "pic.svg")] {
            assert!(media_rename_in(&root, a, b).is_err(), "{a} -> {b}");
        }
        assert!(root.join("tone.mp3").is_file() && root.join("n.md").is_file());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn media_rename_refuses_overwrite() {
        let (root, outside) = media_vault("mren-ow");
        fs::write(root.join("other.mp3"), b"keep").unwrap();
        assert_eq!(media_rename_in(&root, "tone.mp3", "other.mp3"), Err("target exists".to_string()));
        assert_eq!(fs::read(root.join("other.mp3")).unwrap(), b"keep");
        assert!(root.join("tone.mp3").is_file());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn media_rename_refuses_traversal_absolute_nul_hidden() {
        let (root, outside) = media_vault("mren-trav");
        let o = outside.file_name().unwrap().to_string_lossy().to_string();
        for (a, b) in [
            ("tone.mp3".to_string(), format!("../{o}/x.mp3")),
            (format!("../{o}/secret.mp3"), "stolen.mp3".to_string()),
            ("tone.mp3".to_string(), format!("{}/x.mp3", outside.display())),
            ("tone.mp3".to_string(), "sub/../../x.mp3".to_string()),
            ("tone.mp3".to_string(), "a\0.mp3".to_string()),
            ("tone.mp3".to_string(), ".obsidian/x.mp3".to_string()),
        ] {
            assert!(media_rename_in(&root, &a, &b).is_err(), "{a:?} -> {b:?}");
        }
        assert!(root.join("tone.mp3").is_file() && outside.join("secret.mp3").is_file());
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[cfg(unix)]
    #[test]
    fn media_rename_refuses_symlinks() {
        use std::os::unix::fs::symlink;
        let (root, outside) = media_vault("mren-link");
        symlink("/etc/hostname", root.join("evil.mp3")).unwrap();
        symlink(&outside, root.join("outdir")).unwrap();
        // a symlinked source is not moved; a symlinked target dir is not walked
        assert!(media_rename_in(&root, "evil.mp3", "fine.mp3").is_err());
        assert!(fs::symlink_metadata(root.join("evil.mp3")).unwrap().is_symlink());
        assert!(media_rename_in(&root, "tone.mp3", "outdir/x.mp3").is_err());
        assert!(media_rename_in(&root, "outdir/secret.mp3", "s.mp3").is_err());
        assert!(!outside.join("x.mp3").exists() && outside.join("secret.mp3").is_file() && root.join("tone.mp3").is_file());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    /* cvf-mediasrv ruling 2: media_read */
    #[test]
    fn media_read_returns_bounded_slices_with_the_size() {
        let (root, outside) = media_vault("mread-ok");
        assert_eq!(media_read_in(&root, "tone.mp3", 0).unwrap(), (10, b"0123456789".to_vec()));
        assert_eq!(media_read_in(&root, "tone.mp3", 7).unwrap(), (10, b"789".to_vec()));
        assert_eq!(media_read_in(&root, "sub/clip.MP4", 0).unwrap().1, b"vid");
        fs::write(root.join("my song.mp3"), b"x").unwrap();
        assert_eq!(media_read_in(&root, "my song.mp3", 0).unwrap(), (1, b"x".to_vec()));
        // a big file comes back one MEDIA_CHUNK at a time (sparse)
        fs::File::create(root.join("big.webm")).unwrap().set_len(MEDIA_CHUNK + 5).unwrap();
        let (n, b) = media_read_in(&root, "big.webm", 0).unwrap();
        assert_eq!((n, b.len() as u64), (MEDIA_CHUNK + 5, MEDIA_CHUNK));
        assert_eq!(media_read_in(&root, "big.webm", MEDIA_CHUNK).unwrap().1.len(), 5);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn media_read_offset_at_or_past_eof_is_empty_or_err_never_a_panic() {
        let (root, outside) = media_vault("mread-eof");
        assert_eq!(media_read_in(&root, "tone.mp3", 10).unwrap(), (10, Vec::new()));
        for off in [11, 4096, MEDIA_CHUNK, u64::MAX / 2, u64::MAX] {
            assert!(media_read_in(&root, "tone.mp3", off).is_err(), "offset {off}");
        }
        fs::write(root.join("empty.mp3"), b"").unwrap();
        assert_eq!(media_read_in(&root, "empty.mp3", 0).unwrap(), (0, Vec::new()));
        assert!(media_read_in(&root, "empty.mp3", 1).is_err());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn media_read_enforces_the_256_mib_cap() {
        let (root, outside) = media_vault("mread-cap");
        assert_eq!(MEDIA_BLOB_MAX, 256 * 1024 * 1024);
        // exactly the cap is read; one byte over is refused at every offset (sparse files)
        fs::File::create(root.join("edge.mp4")).unwrap().set_len(MEDIA_BLOB_MAX).unwrap();
        assert_eq!(media_read_in(&root, "edge.mp4", MEDIA_BLOB_MAX - 3).unwrap(), (MEDIA_BLOB_MAX, vec![0; 3]));
        fs::File::create(root.join("huge.mp4")).unwrap().set_len(MEDIA_BLOB_MAX + 1).unwrap();
        fs::File::create(root.join("tone300.mp3")).unwrap().set_len(300 * 1024 * 1024).unwrap();
        for (p, off) in [("huge.mp4", 0), ("huge.mp4", MEDIA_CHUNK), ("tone300.mp3", 0)] {
            assert_eq!(media_read_in(&root, p, off).unwrap_err(), "too large", "{p}@{off}");
        }
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[cfg(unix)]
    #[test]
    fn media_read_refuses_non_whitelisted_types() {
        let (root, outside) = media_vault("mread-ext");
        for (p, b) in [("note.md", "#"), ("pic.png", "png"), ("a.svg", "<svg/>"), ("a.html", "<script>"), ("a.pdf", "%PDF-"),
                       ("a.canvas", "{}"), ("mp3", "x"), ("a.mp3.exe", "x"), ("noext", "x")] {
            fs::write(root.join(p), b).unwrap();
            assert!(media_read_in(&root, p, 0).is_err(), "{p} was read");
        }
        for (e, m) in [("mp3", "audio/mpeg"), ("MP4", "video/mp4"), ("wav", "audio/wav"), ("webm", "video/webm"), ("opus", "audio/ogg"), ("3gp", "audio/3gpp")] {
            assert_eq!(media_mime(e), Some(m));
        }
        // a directory or a FIFO named like media is not a regular file (and must not hang)
        fs::create_dir_all(root.join("dir.mp3")).unwrap();
        let fifo = std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(root.join("pipe.mp3").as_os_str())).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        for p in ["dir.mp3", "pipe.mp3", "sub", "missing.mp3"] {
            assert!(media_read_in(&root, p, 0).is_err(), "{p} was read");
        }
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[cfg(unix)]
    #[test]
    fn media_read_refuses_every_symlink_component() {
        use std::os::unix::fs::symlink;
        let (root, outside) = media_vault("mread-link");
        // leaf link out of the vault (the gate's evil.mp3 -> /etc/hostname), leaf link
        // INSIDE the vault, a dir link out and a dir link pointing back inside
        symlink("/etc/hostname", root.join("evil.mp3")).unwrap();
        symlink(outside.join("secret.mp3"), root.join("out.mp3")).unwrap();
        symlink(root.join("tone.mp3"), root.join("alias.mp3")).unwrap();
        symlink(root.join("sub"), root.join("sublink")).unwrap();
        symlink(&outside, root.join("outdir")).unwrap();
        for p in ["evil.mp3", "out.mp3", "alias.mp3", "sublink/clip.MP4", "outdir/secret.mp3"] {
            assert!(media_read_in(&root, p, 0).is_err(), "followed a symlink: {p}");
        }
        // POSITIVE CONTROL: a vault reached through a symlink still reads
        let vlink = std::env::temp_dir().join(format!("opensidian-mread-vlink-{}", std::process::id()));
        let _ = fs::remove_file(&vlink);
        symlink(&root, &vlink).unwrap();
        assert_eq!(media_read_in(&vlink, "tone.mp3", 0).unwrap().1, b"0123456789");
        let _ = fs::remove_file(&vlink);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    #[test]
    fn media_read_refuses_traversal_absolute_nul_and_hidden() {
        let (root, outside) = media_vault("mread-trav");
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        fs::write(root.join(".obsidian/x.mp3"), b"h").unwrap();
        let o = outside.file_name().unwrap().to_string_lossy().to_string();
        for p in [
            format!("../{o}/secret.mp3"),
            format!("sub/../../{o}/secret.mp3"),
            format!("{}/secret.mp3", outside.display()),
            "/etc/hostname.mp3".to_string(),
            "tone.mp3\0".to_string(),
            "tone.mp3\0.txt".to_string(),
            ".obsidian/x.mp3".to_string(),
            "./../tone.mp3".to_string(),
        ] {
            assert!(media_read_in(&root, &p, 0).is_err(), "{p:?} was read");
        }
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    /// Windows: tauri.windows.conf.json is merged over tauri.conf.json on Windows only, and
    /// the one thing it changes is the CSP. A boundary kept in two files drifts unless something
    /// ties them: the Windows policy is the base policy with each custom scheme followed by the
    /// origin WebView2 serves it from (http://<scheme>.localhost), and nothing else. So Linux and
    /// macOS keep the exact string above, and Windows widens by those two origins only.
    #[test]
    fn windows_csp_is_the_base_csp_plus_the_two_webview2_origins() {
        let csp = |c: &str| serde_json::from_str::<serde_json::Value>(c).unwrap()["app"]["security"]["csp"].as_str().unwrap().to_string();
        let base = csp(include_str!("../tauri.conf.json"));
        let win = csp(include_str!("../tauri.windows.conf.json"));
        let want = base
            .replace(&format!("{}: ", plugins::SCHEME), &format!("{s}: http://{s}.localhost ", s = plugins::SCHEME))
            .replace(&format!("{IMG_SCHEME}:;"), &format!("{IMG_SCHEME}: http://{IMG_SCHEME}.localhost;"));
        assert_eq!(want.matches(".localhost").count(), base.matches(".localhost").count() + 2, "the base CSP no longer names both schemes: {base}");
        assert_eq!(win, want);
        // and the Windows file overrides nothing else
        let v: serde_json::Value = serde_json::from_str(include_str!("../tauri.windows.conf.json")).unwrap();
        assert_eq!(v, serde_json::json!({ "app": { "security": { "csp": win } } }));
    }

    /// R29 + S1: the CSP is a security boundary, so it is asserted as an EXACT
    /// string. A future widening (`img-src *`, an http origin, a stray
    /// 'unsafe-inline' in script-src) then fails a test instead of shipping
    /// silently. tauri.conf.json IS a cargo input, so editing it rebuilds this.
    #[test]
    fn csp_is_exactly_this_string_and_no_remote_image_origin() {
        const CONF: &str = include_str!("../tauri.conf.json");
        let csp = serde_json::from_str::<serde_json::Value>(CONF).unwrap()["app"]["security"]["csp"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(
            csp,
            "default-src 'self'; script-src 'self' opensidian-plugin: 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; \
             img-src 'self' data: opensidian-img:; font-src 'self'; \
             connect-src ipc: http://ipc.localhost",
            "the CSP changed — if that was deliberate, say why in the commit message"
        );
        // af-fix 1a: the config (= a restricted page) names no media-src: media is default-src 'self',
        // and blob: appears nowhere (csp_by_trust adds media-src 'self' blob: per page: trusted af-fix 1a, restricted #139)
        assert!(!csp.contains("media-src"), "media-src in the config CSP: {csp}");
        assert!(!csp.contains("blob:"), "blob: in the config (restricted) CSP: {csp}");
        // R29: the image widening is ONE scheme token, and it is ours
        let img = csp.split("; ").find(|d| d.starts_with("img-src ")).unwrap();
        assert_eq!(img, format!("img-src 'self' data: {IMG_SCHEME}:"));
        // R29.10: remote images stay closed pending an operator decision —
        // no wildcard, no http(s) origin anywhere in the image directive
        assert!(!img.contains('*'), "img-src wildcard re-enables remote beacons: {img}");
        assert!(!img.contains("http"), "img-src names a remote origin: {img}");
        // plugin-loader: script-src widens by ONE scheme token, ours, plus
        // 'wasm-unsafe-eval' (WebAssembly compile/instantiate only; Templater's
        // template parser is wasm). JS eval, new Function and string timers stay
        // blocked: no 'unsafe-eval' token, no 'unsafe-inline', no blob:/data:.
        let script = csp.split("; ").find(|d| d.starts_with("script-src ")).unwrap();
        assert_eq!(script, format!("script-src 'self' {}: 'wasm-unsafe-eval'", plugins::SCHEME));
        for d in csp.split("; ") {
            for tok in d.split_whitespace() {
                assert_ne!(tok, "'unsafe-eval'", "JS eval re-enabled in {d}");
                assert!(!tok.starts_with("blob:"), "blob: source in {d}");
            }
        }
        assert!(!script.contains("unsafe-inline") && !script.contains("data:") && !script.contains('*'), "{script}");
    }

    /// cp-unrestricted: restricted = the config CSP + media-src 'self' blob: ONLY (#139 click-to-play
    /// audio: no eval, no blob: script / worker); trusted = eval + blob: scripts and workers + blob: media
    #[test]
    fn csp_by_trust_widens_only_a_trusted_vaults_scripts_and_workers() {
        const CONF: &str = include_str!("../tauri.conf.json");
        let base = serde_json::from_str::<serde_json::Value>(CONF).unwrap()["app"]["security"]["csp"]
            .as_str()
            .unwrap()
            .to_string();
        let r = csp_by_trust(&base, false);
        // restricted (#139, operator 2026-11-16): EXACTLY the config CSP plus "; media-src 'self' blob:"
        assert_eq!(r, format!("{base}; media-src 'self' blob:"));
        assert_eq!(
            r,
            "default-src 'self'; script-src 'self' opensidian-plugin: 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; \
             img-src 'self' data: opensidian-img:; font-src 'self'; connect-src ipc: http://ipc.localhost; media-src 'self' blob:"
        );
        // no 'unsafe-eval' anywhere; blob: ONLY in media-src (never script-src / worker-src / anything else)
        assert!(!r.split_whitespace().any(|t| t == "'unsafe-eval'"), "{r}");
        for d in r.split("; ") {
            if !d.starts_with("media-src") {
                assert!(!d.split_whitespace().any(|t| t.starts_with("blob:")), "blob: outside media-src in {d}");
            }
        }
        assert!(!r.split("; ").any(|d| d.starts_with("worker-src")), "restricted names a worker-src: {r}");
        let ms = |c: &str| c.split("; ").find(|d| d.starts_with("media-src")).map(str::to_owned);
        assert_eq!(ms(&r).as_deref(), Some("media-src 'self' blob:"));
        // every directive other than media-src is byte-identical to the config's
        let nm = |c: &str| c.split("; ").filter(|d| !d.starts_with("media-src")).map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(nm(&r), nm(&base));
        // an existing restricted media-src gains blob: once (not duplicated); scripts / workers untouched
        assert_eq!(
            csp_by_trust("script-src 'self' 'sha256-abc'; worker-src 'self'; media-src 'self'", false),
            "script-src 'self' 'sha256-abc'; worker-src 'self'; media-src 'self' blob:"
        );
        assert_eq!(csp_by_trust("media-src 'self' blob:", false), "media-src 'self' blob:");
        // trusted: media-src 'self' blob: (the canvas media card Blob, cvf-mediasrv) — self + blob: only,
        // no wildcard, no remote origin, no data:, no scheme
        assert_eq!(ms(&csp_by_trust(&base, true)).as_deref(), Some("media-src 'self' blob:"));
        let t = csp_by_trust(&base, true);
        assert_eq!(
            t,
            "default-src 'self'; script-src 'self' opensidian-plugin: 'wasm-unsafe-eval' 'unsafe-eval' blob:; \
             style-src 'self' 'unsafe-inline'; img-src 'self' data: opensidian-img:; font-src 'self'; \
             connect-src ipc: http://ipc.localhost 'self'; worker-src 'self' blob:; media-src 'self' blob:"
        );
        // every directive other than script-src / worker-src / connect-src / media-src is byte-identical
        let other = |c: &str| c.split("; ").filter(|d| !d.starts_with("script-src") && !d.starts_with("worker-src") && !d.starts_with("connect-src") && !d.starts_with("media-src")).map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(other(&t), other(&base));
        // an existing worker-src / media-src is extended, not duplicated; Tauri's own hash tokens survive
        let w = csp_by_trust("script-src 'self' 'sha256-abc'; worker-src 'self'; media-src 'self'", true);
        assert_eq!(w, "script-src 'self' 'sha256-abc' 'unsafe-eval' blob:; worker-src 'self' blob:; media-src 'self' blob:");
    }

    /// #144 toggle 2: page fetch / XHR / WebSocket to a remote host are refused by connect-src,
    /// whatever toggle 2 says — no trust state and no toggle-1 value ever adds a remote / ws origin
    #[test]
    fn connect_src_never_names_a_remote_origin() {
        const CONF: &str = include_str!("../tauri.conf.json");
        let base = serde_json::from_str::<serde_json::Value>(CONF).unwrap()["app"]["security"]["csp"].as_str().unwrap().to_string();
        for trusted in [false, true] {
            for remote in [false, true] {
                let c = security::csp_remote(&csp_by_trust(&base, trusted), remote);
                let cs = c.split("; ").find(|d| d.starts_with("connect-src")).expect("connect-src").to_string();
                for tok in cs.split_whitespace().skip(1) {
                    assert!(matches!(tok, "ipc:" | "http://ipc.localhost" | "'self'"), "connect-src gained {tok} (trusted={trusted} remote={remote}): {cs}");
                }
            }
        }
    }

    /// S4: picker commands refuse system trees and dot-components, keep the
    /// roots the folder picker offers
    #[cfg(unix)]
    #[test]
    fn picker_denies_system_paths_allows_user_roots() {
        for p in ["/etc", "/proc", "/etc/ssh", "/proc/self", "/sys", "/dev", "/usr/bin", "/boot", "/root", "/var/log",
                  "/home/u/.ssh", "/tmp/../etc", "/tmp/.hidden", "tmp", ""] {
            assert!(!picker_allows(Path::new(p)), "{p} must be denied");
        }
        for p in ["/", "/workspace", "/workspace/vault", "/tmp", "/tmp/opensidian-smoke97/vault", "/mnt", "/media", "/run/media", "/home", "/home/u/notes"] {
            assert!(picker_allows(Path::new(p)), "{p} must be allowed");
        }
        assert_eq!(list_dirs("/etc".into()), Vec::<String>::new());
        assert_eq!(list_dirs("/proc".into()), Vec::<String>::new());
        assert!(list_dirs("/".into()).iter().any(|d| d == "tmp"));
    }

    /// Windows twin of the picker test: the system trees are the Windows ones (case-insensitive, with or
    /// without canonicalize's `\\?\` form), the user's own folders and other drives stay browsable.
    #[cfg(windows)]
    #[test]
    fn picker_denies_windows_system_paths_allows_user_roots() {
        for p in [r"C:\Windows", r"c:\windows\system32", r"C:\Program Files\App", r"C:\Program Files (x86)", r"C:\ProgramData", r"\\?\C:\Windows\System32", r"C:\Users\u\.ssh", r"C:\Users\u\..\..\Windows", r"relative", ""] {
            assert!(!picker_allows(Path::new(p)), "{p} must be denied");
        }
        for p in [r"C:\", r"D:\vaults", r"D:\Code\notes", r"\\?\D:\vault", r"C:\Users\u\Documents\notes"] {
            assert!(picker_allows(Path::new(p)), "{p} must be allowed");
        }
    }

    /// 09-F4: the deny-list holds against every spelling of a system tree: `/` separators, the
    /// device and GLOBALROOT namespaces, admin shares and UNC (refused before any filesystem call),
    /// 8.3 aliases (canonicalized), alternate streams, and the system drive wherever it is.
    #[cfg(windows)]
    #[test]
    fn picker_deny_list_survives_respelling() {
        for p in [r"C:/Windows", r"c:/WINDOWS/system32", r"C:\Windows/System32", r"\\.\C:\Windows", r"\\?\GLOBALROOT\Device\HarddiskVolume1\Windows",
                  r"\\localhost\C$\Users", r"\\203.0.113.7\share\vault", r"\\?\UNC\host\share\vault", r"\\host@80\dav\vault", r"C:\Users\u\notes:stream", r"C:notes"] {
            assert!(!picker_allows(Path::new(p)), "{p} must be denied");
        }
        for short in [r"C:\PROGRA~1", r"C:\PROGRA~2", r"C:\WINDOWS\SYSTEM~1"] {
            if Path::new(short).exists() {
                assert!(!picker_allows(Path::new(short)), "{short} (8.3 alias) must be denied");
            }
        }
        if let Some(root) = std::env::var_os("SystemRoot") {
            let root = PathBuf::from(root);
            assert!(!picker_allows(&root), "the system root {} must be denied", root.display());
            assert!(!picker_allows(&root.join("Temp")), "below the system root must be denied");
        }
        assert!(win_disk_path(Path::new(r"C:\x")) && win_disk_path(Path::new(r"\\?\D:\x")));
        for p in [r"\\host\s\x", r"\\?\UNC\h\s", r"\\.\C:\x", r"\\?\GLOBALROOT\x", r"C:x", r"\x"] {
            assert!(!win_disk_path(Path::new(p)), "{p} is not a plain drive path");
        }
    }

    /// 05-F1 / 08-F5: the folder dialog's start folder is a plain `X:\` path or nothing, judged
    /// lexically first (no filesystem call can reach a share), and its title is never the caller's.
    #[test]
    fn pick_folder_start_and_title_are_not_the_callers() {
        for ok in [r"C:\", r"C:\Users\u\Documents", r"d:\vaults\notes"] {
            assert!(pick_start_lexical(ok), "{ok} must pass the lexical check");
        }
        for bad in [r"\\203.0.113.7\s", r"\\?\C:\x", r"\\?\UNC\h\s", r"\\.\C:\x", r"C:\x\\host\s", "C:/x", r"C:\a:b", r"C:x", "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
                    "shell:Downloads", "file://host/share", "https://x.example/", "", "C:", "C:\\x\u{0}y", r"C:\*", "1:\\x"] {
            assert!(!pick_start_lexical(bad), "{bad:?} must be refused");
        }
        assert_eq!(pick_title(Some("Open folder as vault")), "Open folder as vault");
        assert_eq!(pick_title(Some("Choose where to create the vault")), "Choose where to create the vault");
        assert_eq!(pick_title(Some("Opensidian: re-select your vault to finish the update")), "Choose a folder");
        assert_eq!(pick_title(None), "Choose a folder");
        let src = include_str!("main.rs");
        let f = &src[src.find(concat!("async fn ", "pick_folder(")).unwrap()..];
        let f = &f[..f.find("\n}\n").unwrap()];
        assert!(f.contains("pick_title(title.as_deref())") && f.contains("!tainted && pick_start_ok(s)"), "pick_folder must not pass the caller's title/start through");
        assert!(include_str!("pick_win.rs").contains("start.filter(|s| crate::pick_start_lexical(s))"), "pick_win re-checks start before the shell parses it");
    }

    /// RC3 helpers: Windows path comparison is component-wise and case-blind
    #[test]
    fn win_norm_and_under_compare_components() {
        assert_eq!(win_norm(r"\\?\C:\Windows\"), r"c:\windows");
        assert_eq!(win_norm("C:/Program Files/"), r"c:\program files");
        assert_eq!(win_norm(r"C:\"), r"c:\");
        assert!(win_under(r"c:\windows\system32", r"c:\windows"));
        assert!(win_under(r"c:\windows", r"c:\windows"));
        assert!(!win_under(r"c:\windowsx", r"c:\windows"));
        assert!(win_under(r"c:\x", r"c:\"));
        assert!(!win_under(r"c:\x", ""));
    }

    /// 06-W6-3: every webview the app builds refuses downloads on Windows (WebView2 would save
    /// them into Downloads with no consent); one builder without the handler fails this
    #[test]
    fn every_window_builder_denies_downloads_on_windows() {
        let src = include_str!("main.rs");
        let code = &src[..src.find("\n#[cfg(test)]\nmod tests {").expect("tests module")];
        let builders: Vec<usize> = code.match_indices("tauri::WebviewWindowBuilder::").map(|(i, _)| i).collect();
        assert_eq!(builders.len(), 2, "a new window builder: give it the download handler and count it here");
        for at in builders {
            let rest = &code[at..];
            let end = rest.find(".build()").expect("builder without build");
            assert!(rest[..end].contains("#[cfg(windows)]\n    let b = b.on_download(|_, _| false);"), "a window builder at byte {at} lets WebView2 download");
        }
    }

    /// 09-F1: both webviews (page window, recorder) get the WebView2 permission gate on Windows,
    /// and the recorder page is released only from inside it
    #[test]
    fn every_webview_gets_the_webview2_permission_gate() {
        let src = include_str!("main.rs");
        let code = &src[..src.find("\n#[cfg(test)]\nmod tests {").expect("tests module")];
        assert!(code.contains("audiorec::install(&w);\n    // 09-F1: audiorec has no WebView2 hook; this gate answers every permission request\n    #[cfg(windows)]\n    wv2perm::install_then(&w, || {});"), "page window without the gate");
        assert!(code.contains("#[cfg(windows)]\n    let done = {\n        let rw2 = rw.clone();\n        move || wv2perm::install_then(&rw2, done)\n    };\n    audiorec::install_then(&rw, done);"), "recorder without the gate");
        assert_eq!(code.matches("wv2perm::install_then(&").count(), 2);
    }

    /// 09-F1: the WebView2 kinds map onto devperm kinds; an unknown kind is Unknown (denied), and
    /// only an Allow whose grant stays out of the profile is written as ALLOW
    #[cfg(windows)]
    #[test]
    fn wv2perm_kinds_and_states() {
        use devperm::{Decision, Kind};
        assert_eq!(wv2perm::kind(wv2perm::K_MICROPHONE), Kind::UserMedia { audio: true, video: false, display: false });
        assert_eq!(wv2perm::kind(wv2perm::K_CAMERA), Kind::UserMedia { audio: false, video: true, display: false });
        assert_eq!(wv2perm::kind(wv2perm::K_GEOLOCATION), Kind::Geolocation);
        assert_eq!(wv2perm::kind(wv2perm::K_NOTIFICATIONS), Kind::Notification);
        assert_eq!(wv2perm::kind(wv2perm::K_CLIPBOARD_READ), Kind::Clipboard);
        for k in [0, 5, 7, 8, 9, 10, 11, 12, 99, -1] {
            assert_eq!(wv2perm::kind(k), Kind::Unknown, "kind {k}");
        }
        assert_eq!(wv2perm::state(Decision::Allow, true), wv2perm::S_ALLOW);
        assert_eq!(wv2perm::state(Decision::Allow, false), wv2perm::S_DENY, "a grant WebView2 would save is refused");
        assert_eq!(wv2perm::state(Decision::Ask, true), wv2perm::S_DENY, "no native consent on Windows: Ask is Deny");
        assert_eq!(wv2perm::state(Decision::Deny, true), wv2perm::S_DENY);
        // the app window never gets the microphone, whatever the rows say
        let d = devperm::decide("main", wv2perm::kind(wv2perm::K_MICROPHONE), devperm::DEFAULT_ROWS, false, std::time::Instant::now());
        assert_eq!(d, Decision::Deny);
    }

    /// 09-F1: the hand-built COM handler: QueryInterface answers IUnknown and the handler IID only,
    /// and Invoke on a request writes DENY (unit tests boot no security latch = lockdown)
    #[cfg(windows)]
    #[test]
    fn wv2perm_handler_com_object_denies() {
        use std::ffi::c_void;
        use std::sync::atomic::{AtomicI32, Ordering};
        static STATE: AtomicI32 = AtomicI32::new(-1);
        static KIND: AtomicI32 = AtomicI32::new(0);
        unsafe extern "system" fn f_qi(_: *mut c_void, _: *const wv2perm::Guid, o: *mut *mut c_void) -> i32 {
            unsafe { *o = std::ptr::null_mut() };
            0x8000_4002_u32 as i32
        }
        unsafe extern "system" fn f_ref(_: *mut c_void) -> u32 { 1 }
        unsafe extern "system" fn f_unused(_: *mut c_void) -> i32 { 0x8000_4001_u32 as i32 }
        unsafe extern "system" fn f_kind(_: *mut c_void, k: *mut i32) -> i32 {
            unsafe { *k = KIND.load(Ordering::SeqCst) };
            0
        }
        unsafe extern "system" fn f_put(_: *mut c_void, s: i32) -> i32 {
            STATE.store(s, Ordering::SeqCst);
            0
        }
        let vt: [*const c_void; 9] = [f_qi as *const c_void, f_ref as *const c_void, f_ref as *const c_void, f_unused as *const c_void,
                                      f_kind as *const c_void, f_unused as *const c_void, f_unused as *const c_void, f_put as *const c_void, f_unused as *const c_void];
        let mut args: *const *const c_void = vt.as_ptr();
        let args_ptr: *mut c_void = (&mut args as *mut *const *const c_void).cast();

        let h = wv2perm::new("main");
        let hv: *mut c_void = h.cast();
        unsafe {
            type Qi = unsafe extern "system" fn(*mut c_void, *const wv2perm::Guid, *mut *mut c_void) -> i32;
            type Inv = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> i32;
            let tbl = *(hv as *const *const *const c_void);
            let qi: Qi = std::mem::transmute(*tbl);
            let inv: Inv = std::mem::transmute(*tbl.add(3));
            let mut o: *mut c_void = std::ptr::null_mut();
            assert_eq!(qi(hv, &wv2perm::IID_HANDLER, &mut o), 0);
            assert_eq!(o, hv);
            assert_eq!(wv2perm::put(h), 1, "QI took a reference");
            assert_eq!(qi(hv, &wv2perm::IID_IUNKNOWN, &mut o), 0);
            assert_eq!(wv2perm::put(h), 1);
            assert_ne!(qi(hv, &wv2perm::IID_ARGS3, &mut o), 0);
            assert!(o.is_null());
            for k in [wv2perm::K_MICROPHONE, wv2perm::K_CAMERA, wv2perm::K_GEOLOCATION, wv2perm::K_NOTIFICATIONS, 8, 0] {
                KIND.store(k, Ordering::SeqCst);
                STATE.store(-1, Ordering::SeqCst);
                assert_eq!(inv(hv, std::ptr::null_mut(), args_ptr), 0);
                assert_eq!(STATE.load(Ordering::SeqCst), wv2perm::S_DENY, "kind {k}");
            }
            assert_ne!(inv(hv, std::ptr::null_mut(), std::ptr::null_mut()), 0, "no args: no answer");
        }
        assert_eq!(wv2perm::put(h), 0, "the last reference frees the handler");
    }

    /// 06-W6-7: an inherited WebView2 argument line that opens a DevTools protocol endpoint is
    /// dropped at the top of main, before any webview environment exists; other lines stand
    #[test]
    fn webview2_env_cannot_open_a_debug_port() {
        assert!(wv2_args_ok("--disable-gpu --lang=de"));
        assert!(wv2_args_ok(""));
        for bad in ["--remote-debugging-port=9222", "--disable-gpu  --REMOTE-DEBUGGING-PORT=0", "--remote-debugging-pipe", "--remote-allow-origins=*", "/remote-debugging-port=1"] {
            assert!(!wv2_args_ok(bad), "{bad}");
        }
        let src = include_str!("main.rs");
        let m = src.find("\nfn main() {").expect("main");
        let mb = &src[m..m + src[m..].find("\n}\n").expect("end")];
        let scrub = mb.find("std::env::remove_var(WV2_ARGS_VAR)").expect("main scrubs the WebView2 args");
        assert!(scrub < mb.find("tauri::Builder").expect("builder"), "scrubbed before any webview");
    }

    /// 06-W6-6: ShellExecute runs on its own thread with COM initialised single-threaded
    #[test]
    fn win_shell_execute_runs_in_an_sta() {
        let src = include_str!("main.rs");
        let f = &src[src.find("\nfn win_shell_execute(").expect("fn")..];
        let f = &f[..f.find("\n}\n").expect("end")];
        assert!(f.contains("win_sta(move || unsafe { ShellExecuteW("), "ShellExecuteW only inside win_sta");
        assert_eq!(f.matches("ShellExecuteW(").count(), 2, "declaration + the one call");
        #[cfg(windows)]
        {
            #[link(name = "ole32")]
            extern "system" {
                fn CoInitializeEx(reserved: *mut core::ffi::c_void, coinit: u32) -> i32;
                fn CoUninitialize();
            }
            // on the STA thread a second STA init answers S_FALSE (1): already, and in that mode;
            // an MTA thread would answer RPC_E_CHANGED_MODE
            let hr = win_sta(|| {
                let hr = unsafe { CoInitializeEx(std::ptr::null_mut(), 0x2) };
                if hr >= 0 {
                    unsafe { CoUninitialize() };
                }
                (hr, std::thread::current().name().map(str::to_string))
            })
            .expect("sta thread");
            assert_eq!(hr, (1, Some("os-shell-sta".to_string())));
        }
    }

    /// 06-W6-2: types the "open" verb runs are refused, however the name is dressed up
    #[test]
    fn win_shell_refuses_types_that_run() {
        for bad in ["x.lnk", "X.LNK", "x.lnk.", "x.lnk. . ", "x.url", "a.hta", "a.cpl", "a.msc", "a.scr", "a.bat", "a.cmd", "a.js", "a.vbs", "a.ps1",
                    "a.settingcontent-ms", "a.appref-ms", "a.search-ms", "a.library-ms", "a.exe", "a.iso", "a.rdp", "a.theme", "a.txt:evil.exe"] {
            assert!(!win_shell_ext_ok_in(bad, ""), "{bad} must be refused");
        }
        for ok in ["note.md", "a.pdf", "img.PNG", "Makefile", "a.txt", "folder"] {
            assert!(win_shell_ext_ok_in(ok, ".COM;.EXE;.BAT"), "{ok} must open");
        }
        assert!(!win_shell_ext_ok_in("a.foo", ".COM;.EXE;.FOO"), "PATHEXT types are refused too");
        assert!(win_shell_ext_ok_in("a.foo", ""));
    }

    /// 06-W6-5: a URL that could end or split the handler's "%1" argument is refused
    #[test]
    fn win_url_clean_refuses_argument_splitters() {
        for ok in ["https://example.com/a?b=c&d=e", "http://x.example/", "mailto:a@b.example", "MAILTO:a@b.example?subject=x%20y"] {
            assert!(win_url_clean(ok), "{ok} must pass");
        }
        for bad in ["mailto:a\" /a \"C:\\Users\\v\\secret.txt", "https://x.example/\"a", "https://x.example/ a", "mailto:a@b\t", "https://x.example/\u{7}",
                    "https://", "search-ms:query=x", "file:////host/s", "", "ms-settings:"] {
            assert!(!win_url_clean(bad), "{bad:?} must be refused");
        }
    }

    /// 06-W6-1 / 06-W6-2: on Windows the shell ops refuse UNC/device names (before any filesystem
    /// call), every scheme but http(s)/mailto, and vault files of a type that runs
    #[cfg(windows)]
    #[test]
    fn win_shell_gate_refuses_unc_schemes_and_runners() {
        let d = std::env::temp_dir().join(format!("os-w6-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("x.lnk"), b"L").unwrap();
        fs::write(d.join("note.md"), b"# n").unwrap();
        let root = d.canonicalize().unwrap();
        for (op, t) in [("path", r"\\203.0.113.7\x\y"), ("reveal", r"\\203.0.113.7\x\y"), ("path", r"\\?\UNC\h\s\y"), ("path", r"\\.\pipe\x"), ("path", "//203.0.113.7/x/y"),
                        ("path", r"\\h@80\dav\y"), ("vault", r"\\h\s\y"), ("path", "x.lnk"), ("vault", "x.lnk"), ("path", "note.md:s"),
                        ("external", "search-ms:query=x&crumb=location:\\\\h\\s"), ("external", "ms-settings:"), ("external", "file:////203.0.113.7/x/y"),
                        ("external", r"C:\x\y.bat"), ("external", "mailto:a\" /a \"C:\\x")] {
            assert!(win_shell_gate(&root, op, t).is_err(), "{op} {t} must be refused");
        }
        for (op, t) in [("path", "note.md"), ("vault", "note.md"), ("reveal", "note.md"), ("external", "https://example.com/"), ("external", "mailto:a@b.example")] {
            assert!(win_shell_gate(&root, op, t).is_ok(), "{op} {t} must pass the gate");
        }
        assert!(win_exec_target_ok(&root.join("x.lnk").to_string_lossy()).is_err());
        assert!(win_exec_target_ok(r"\\h\s\note.md").is_err());
        assert!(win_exec_target_ok(&root.join("note.md").to_string_lossy()).is_ok());
        let _ = fs::remove_dir_all(&d);
        let src = include_str!("main.rs");
        let sh = &src[src.find(concat!("async fn ", "desk_shell(")).unwrap()..];
        let (g, p) = (sh.find("win_shell_gate(&root, &op, &target)?").expect("gate"), sh.find("desk_proc::shell_prepare(").expect("prepare"));
        assert!(g < p, "the Windows gate runs before shell_prepare canonicalizes anything");
        assert!(sh.contains("win_exec_target_ok(&t.arg)?;"), "re-checked at exec");
    }


    /// vaultarg README §1: flags skipped, first non-flag is the candidate,
    /// extra non-flags are noted, no args -> no candidate
    #[test]
    fn vaultarg_pick_first_non_flag() {
        use std::ffi::OsString;
        let o = |v: &[&str]| v.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(argv_pick(&o(&[])), (None, vec![]));
        let (c, n) = argv_pick(&o(&["--foo", "/a b", "-x", "/c"]));
        assert_eq!(c, Some(OsString::from("/a b")));
        assert_eq!(n, vec!["ignoring flag '--foo'", "ignoring flag '-x'", "ignoring extra argument '/c'"]);
        let (c, _) = argv_pick(&o(&["./-dash"]));
        assert_eq!(c, Some(OsString::from("./-dash")));
    }

    /// vaultarg README §3-§5: canonical dir ok (incl. spaces+unicode and `..`);
    /// missing / file / denied / empty / non-UTF-8 rejected and NOTHING created
    #[cfg(unix)]
    #[test]
    fn vaultarg_resolve_rules() {
        let mut root = tmp_vault("vaultarg");
        // a $TMPDIR under a dot directory (e.g. ~/.tmp) is itself not allowed as a vault (S4):
        // the rules under test need an allowed parent, so fall back to /tmp there
        if !picker_allows(&fs::canonicalize(&root).unwrap()) {
            let _ = fs::remove_dir_all(&root);
            root = PathBuf::from("/tmp").join(format!("opensidian-vaultarg-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
        }
        let sp = root.join("my vault ünï 🗒");
        fs::create_dir_all(&sp).unwrap();
        let canon = fs::canonicalize(&sp).unwrap();
        assert_eq!(resolve_vault_arg(sp.as_os_str()), Ok(canon.clone()));
        let dotted = sp.join("..").join("my vault ünï 🗒");
        assert_eq!(resolve_vault_arg(dotted.as_os_str()), Ok(canon));
        let missing = root.join("nope");
        assert_eq!(resolve_vault_arg(missing.as_os_str()), Err("does not exist".into()));
        assert!(!missing.exists(), "a missing vault argument must not be created");
        let file = root.join("f.md");
        fs::write(&file, "x").unwrap();
        let e = resolve_vault_arg(file.as_os_str()).unwrap_err();
        assert!(e.starts_with("not a directory"), "{e}");
        assert!(!file.join(".obsidian").exists());
        assert!(resolve_vault_arg(std::ffi::OsStr::new("/etc")).unwrap_err().starts_with("not allowed"));
        assert_eq!(resolve_vault_arg(std::ffi::OsStr::new("")), Err("empty path".into()));
        {
            use std::os::unix::ffi::OsStrExt;
            let bad = std::ffi::OsStr::from_bytes(b"/tmp/\xff\xfe");
            assert_eq!(resolve_vault_arg(bad), Err("not valid UTF-8".into()));
        }
        let _ = fs::remove_dir_all(&root);
    }

    /// Windows: an argv vault (open in new window, switch) is the canonical directory in its
    /// plain form, the form the picker records, so one vault is one recent entry; every key that
    /// canonicalizes on its own (trust, window record) is the same for both forms
    #[cfg(windows)]
    #[test]
    fn vaultarg_on_windows_is_canonical_without_the_verbatim_prefix() {
        let root = tmp_vault("vaultarg-win");
        let sp = root.join("my vault ünï");
        fs::create_dir_all(&sp).unwrap();
        let canon = fs::canonicalize(&sp).unwrap();
        assert!(canon.to_string_lossy().starts_with(r"\\?\"), "canonicalize is verbatim here: {}", canon.display());
        let got = resolve_vault_arg(sp.join("..").join("my vault ünï").as_os_str()).unwrap();
        assert!(!got.to_string_lossy().starts_with(r"\\?\"), "{}", got.display());
        assert_eq!(fs::canonicalize(&got).unwrap(), canon, "the same directory");
        assert_eq!(winsize_key(&got), winsize_key(&canon));
        assert_eq!(plugins::trust_key(&got).path, plugins::trust_key(&canon).path);
        let _ = fs::remove_dir_all(&root);
    }

    /// the recent list as shown: a vault an older build recorded in both forms is shown once,
    /// plain, at its newest place; other entries keep their order
    #[test]
    fn recent_list_shows_each_vault_once() {
        let l = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        #[cfg(windows)]
        assert_eq!(
            recent_shown(l(&[r"\\?\D:\notes", r"C:\Users\me\v", r"D:\notes", r"\\?\UNC\h\s\v"])),
            l(&[r"D:\notes", r"C:\Users\me\v", r"\\h\s\v"])
        );
        assert_eq!(recent_shown(l(&["/a", "/b", "/a"])), l(&["/a", "/b"]));
        assert_eq!(recent_shown(l(&["/a", "/b"])), l(&["/a", "/b"]), "an ordinary list is unchanged");
    }

    /// S5: a 33 MiB sparse note is skipped by the walk and unreadable
    #[test]
    fn oversized_note_is_skipped() {
        let root = tmp_vault("big");
        fs::write(root.join("A.md"), "small").unwrap();
        let big = root.join("Big.md");
        fs::File::create(&big).unwrap().set_len(33 * 1024 * 1024).unwrap();
        assert_eq!(Index::build(&root).names(), ["A"]);
        assert_eq!(watcher::snapshot(&root).keys().cloned().collect::<Vec<_>>(), ["A"]);
        assert_eq!(read_capped(&big), None); // read_note -> ""
        assert_eq!(read_capped(&root.join("A.md")).as_deref(), Some("small"));
        let _ = fs::remove_dir_all(&root);
    }

    /* ---------- dataloss-audit F1/F3/F4 regression tests ----------
       These bugs are invisible in normal operation: the product reports
       success while the bytes are gone. Each test fails without its fix. */

    /// F1 [audit src-tauri/src/main.rs:162]: a write that cannot land must
    /// RETURN the error and must NOT upsert the index — the old code dropped
    /// fs::write's Result inside an `if ... .is_ok()`, so the UI marked the
    /// buffer clean and every edit of the session died in RAM.
    #[test]
    fn f1_failed_write_returns_err_and_leaves_the_index_untouched() {
        let root = tmp_vault("f1");
        fs::write(root.join("Note.md"), "old body").unwrap();
        let mut ix = Index::build(&root);
        // EISDIR as a portable stand-in for the audit's ENOSPC/EROFS/EDQUOT:
        // a directory sitting exactly where the note file must be created.
        fs::create_dir(root.join("Blocked.md")).unwrap();
        let e = write_note_in(&root, &mut ix, "Blocked", "new body").unwrap_err();
        assert!(!e.is_empty(), "a failed save must carry a message to the UI");
        assert!(ix.content("Blocked").is_none(), "index upserted for bytes that never landed");
        // the happy path still succeeds, lands, and indexes
        assert_eq!(write_note_in(&root, &mut ix, "Note", "new body"), Ok(()));
        assert_eq!(fs::read_to_string(root.join("Note.md")).unwrap(), "new body");
        assert_eq!(ix.content("Note"), Some("new body"));
        let _ = fs::remove_dir_all(&root);
    }

    /// LW (lost-write): `link_mention` used to call write_note_inner and
    /// THROW THE RESULT AWAY, returning Ok(()) — the user clicked "link
    /// mention", the write was refused (ENOSPC/EROFS/sandbox), the UI said it
    /// worked and the edit was gone. A refused write must reach the caller.
    /// Read-only vault dir = a real refusal (write_atomic must create a
    /// sibling temp in it), not a deleted file, which is a different path.
    #[cfg(unix)]
    #[test]
    fn lw_link_mention_surfaces_a_refused_write() {
        use std::os::unix::fs::PermissionsExt;
        /// restores the mode even if an assert below panics — a test that
        /// dies with the fixture at 0555 poisons every later run
        struct RestoreMode(PathBuf, u32);
        impl Drop for RestoreMode {
            fn drop(&mut self) {
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(self.1));
            }
        }
        const BODY: &str = "see Link Target here\n";
        let root = tmp_vault("lw");
        fs::write(root.join("Link Target.md"), "target\n").unwrap();
        fs::write(root.join("Note.md"), BODY).unwrap();
        let mut ix = Index::build(&root);
        // control: while the vault is writable the same call lands
        link_mention_in(&root, &mut ix, "Note", "Link Target", 0, 4, 11).unwrap();
        assert_eq!(fs::read_to_string(root.join("Note.md")).unwrap(), "see [[Link Target]] here\n");

        fs::write(root.join("Note.md"), BODY).unwrap();
        let mut ix = Index::build(&root);
        let mode0 = fs::metadata(&root).unwrap().permissions().mode();
        let guard = RestoreMode(root.clone(), mode0);
        fs::set_permissions(&root, fs::Permissions::from_mode(0o555)).unwrap();
        // the setup must ACTUALLY refuse the write — root ignores 0555, and a
        // test whose failure injection silently did nothing proves nothing
        assert!(
            fs::File::create(root.join("probe.tmp")).is_err(),
            "vault still writable at 0555 (running as root?) — no refusal was injected"
        );
        let e = link_mention_in(&root, &mut ix, "Note", "Link Target", 0, 4, 11)
            .expect_err("a write that was REFUSED was reported to the user as a saved one");
        assert!(!e.is_empty(), "a failed save must carry a message to the UI");
        // nothing landed, and the index still == disk
        assert_eq!(fs::read_to_string(root.join("Note.md")).unwrap(), BODY);
        assert_eq!(ix.content("Note"), Some(BODY));
        drop(guard);
        let _ = fs::remove_dir_all(&root);
    }

    /// F3 [audit src-tauri/src/main.rs:162]: the note write must be
    /// sibling-temp + fsync + rename, not a truncating open. rename(2)
    /// installs a NEW inode over the name; a truncating write keeps the old
    /// one — that identity IS the window where a crash leaves a short file.
    #[cfg(unix)]
    #[test]
    fn f3_note_write_is_sibling_temp_rename_not_a_truncating_open() {
        use std::os::unix::fs::MetadataExt;
        let root = tmp_vault("f3");
        let p = root.join("Note.md");
        fs::write(&p, "OLD").unwrap();
        let ino0 = fs::metadata(&p).unwrap().ino();
        let mut ix = Index::build(&root);
        write_note_in(&root, &mut ix, "Note", "NEW").unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), "NEW");
        assert_ne!(
            fs::metadata(&p).unwrap().ino(),
            ino0,
            "note was written in place (O_TRUNC) — no rename barrier"
        );
        // no stray temp survives a successful save
        let stray: Vec<String> = fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp") || n.ends_with('~'))
            .collect();
        assert!(stray.is_empty(), "temp left behind: {stray:?}");
        // audit #2: the temp name is NOT predictable any more — something
        // squatting the old fixed `Keep.md.tmp` neither blocks the save nor
        // is touched by it
        fs::write(root.join("Keep.md"), "KEEP").unwrap();
        fs::create_dir(root.join("Keep.md.tmp")).unwrap();
        let mut ix2 = Index::build(&root);
        write_note_in(&root, &mut ix2, "Keep", "SAVED").unwrap();
        assert_eq!(fs::read_to_string(root.join("Keep.md")).unwrap(), "SAVED");
        assert!(root.join("Keep.md.tmp").is_dir());
        assert_eq!(ix2.content("Keep"), Some("SAVED"));
        let _ = fs::remove_dir_all(&root);
    }

    /// F4 [audit ui/main.js:606]: creation must refuse to clobber. create_new
    /// is the kernel's atomic exists-check, so the stale in-RAM index cannot
    /// turn a real note into a two-line stub between the check and the write.
    #[test]
    fn f4_create_note_refuses_to_clobber_an_existing_note() {
        let root = tmp_vault("f4");
        fs::write(root.join("Ghost.md"), "valuable\n").unwrap();
        let mut ix = Index::build(&root);
        let e = create_note_in(&root, &mut ix, "Ghost", "# Ghost\n\n").unwrap_err();
        assert_eq!(e, EXISTS, "the UI opens the existing note on this exact error");
        assert_eq!(fs::read_to_string(root.join("Ghost.md")).unwrap(), "valuable\n");
        assert_eq!(ix.content("Ghost"), Some("valuable\n"), "even the RAM copy must survive");
        // a genuinely new note is still created, on disk and in the index
        create_note_in(&root, &mut ix, "sub/New", "# New\n\n").unwrap();
        assert_eq!(fs::read_to_string(root.join("sub/New.md")).unwrap(), "# New\n\n");
        assert_eq!(ix.content("sub/New"), Some("# New\n\n"));
        let _ = fs::remove_dir_all(&root);
    }

    /* feedback #20 [acceptance 1]: a brand-new note materializes NOTHING.
       Recon Q1 against Obsidian 1.13.7: Ctrl+N produces `Untitled.md` whose
       `wc -c` is 0, and a second one `Untitled 1.md`, also 0. The big title
       the user sees is the INLINE TITLE — the FILENAME, rendered — so the
       bytes on disk are empty. Asserted on disk (metadata len) AND in the
       in-RAM index, which the UI reads back for search. */
    #[test]
    fn f20_a_new_note_is_zero_bytes_on_disk() {
        let root = tmp_vault("f20zero");
        let mut ix = Index::build(&root);
        create_note_in(&root, &mut ix, "Untitled", "").unwrap();
        let p = root.join("Untitled.md");
        assert_eq!(fs::metadata(&p).unwrap().len(), 0, "Obsidian's new note is ZERO bytes");
        assert_eq!(fs::read_to_string(&p).unwrap(), "");
        assert_eq!(ix.content("Untitled"), Some(""), "the index copy is empty too");
        // the path-qualified path is where the old code seeded the BASENAME
        create_note_in(&root, &mut ix, "sub/Deep Note", "").unwrap();
        assert_eq!(fs::metadata(root.join("sub/Deep Note.md")).unwrap().len(), 0);
        // an explicit body is still honoured — this is a DEFAULT, not a filter
        create_note_in(&root, &mut ix, "Seeded", "given\n").unwrap();
        assert_eq!(fs::read_to_string(root.join("Seeded.md")).unwrap(), "given\n");
        let _ = fs::remove_dir_all(&root);
    }

    /* feedback #20 [R32.6]: the NEW-VAULT seed is starter CONTENT, not note
       creation — it stays (R1.2) — but it must not re-mint the title as bytes.
       Recon, Obsidian 1.13.7, its own create-vault flow (shots5/E9): one file,
       `Welcome.md`, prose only — no heading anywhere in it; the big "Welcome"
       is the inline title drawn from the filename. This test pins our seed to that SHAPE: a non-empty starter
       note whose bytes contain no ATX heading at all, and in particular not
       the vault-name heading we used to write. */
    #[test]
    fn f20_new_vault_seed_carries_prose_not_a_heading() {
        let root = tmp_vault("f20seed");
        seed_new_vault(&root).unwrap();
        let p = root.join(NEW_VAULT_SEED_NAME);
        assert_eq!(p.file_name().unwrap(), "Welcome.md", "Obsidian seeds Welcome.md");
        let got = fs::read_to_string(&p).unwrap();
        assert_eq!(got, NEW_VAULT_SEED, "the seed on disk is the constant, byte for byte");
        // starter content is deliberate — this is NOT the zero-byte new-note path
        assert!(!got.is_empty(), "R1.2: a new vault still gets one starter note");
        // ...but nothing in it is a heading, and nothing repeats the filename
        for (i, line) in got.lines().enumerate() {
            assert!(
                !line.trim_start().starts_with('#'),
                "seed line {i} is a heading, the inline title already draws the name: {line:?}"
            );
        }
        assert!(!got.contains("# Welcome"), "the redundant `# Welcome` is gone");
        assert!(got.ends_with('\n'), "known delta from Obsidian: our seed ends with a newline");
        let _ = fs::remove_dir_all(&root);
    }

    /* feedback #20 [acceptance 1]: ...and NO code path may re-mint a heading.
       The fix is at the two seams every creation path funnels through —
       ui/main.js `createNote` (the shared helper for all four JS paths) and
       the rust `create_note` command's default — so this test reads the JS
       source and pins BOTH: the helper's default body is the empty string,
       and the `"# " + name` construction exists nowhere in main.js. A string
       strip in one caller would not satisfy either half. */
    #[test]
    fn f20_no_code_path_materializes_a_heading_at_creation() {
        const UI: &str = include_str!("../../ui/main.js");
        assert!(
            UI.contains(r#"  const body = content != null ? content : "";"#),
            "createNote's default body must be EMPTY — that is the shared seam"
        );
        assert!(
            !UI.contains(r##""# " + name"##),
            "no creation path may mint a heading from the note name"
        );
        // exactly one call site invokes the backend command, and it passes the
        // helper's body — so the default above is the only default there is.
        assert_eq!(
            UI.matches(r#"inv("create_note""#).count(),
            1,
            "creation must funnel through the single createNote helper"
        );
        assert!(UI.contains(r#"inv("create_note", { name, content: body })"#));
        // and the backend must not synthesise one from a name either. The
        // needle is ASSEMBLED AT RUNTIME on purpose: include_str!("main.rs")
        // contains THIS test, so a literal would match itself and the
        // assertion would fail no matter what the production code does (it
        // did, on the first run — the failure was the test, not the fix).
        const RS: &str = include_str!("main.rs");
        let minted = ["format!(\"#", " {}"].concat();
        assert!(
            !RS.contains(&minted),
            "the backend must not synthesise a heading from a name either"
        );
        // the rust command's own default is empty, mirroring the JS seam.
        assert!(RS.contains("let content = content.unwrap_or_default();"));
    }

    /* feedback #20 [acceptance 2]: an EXISTING note is NOT ours to tidy.
       Now that the big title is the filename, a note whose body still starts
       with `# Foo` shows the title twice — exactly what Obsidian does (recon Q6),
       and exactly what we must leave alone. The rule of order puts data loss
       above every fidelity argument: a "migration" that strips a redundant
       heading rewrites bytes the user typed, so none may exist.

       The cycle below is open -> render -> close at the PURE CORES the Tauri
       commands delegate to (read_capped for read_note, render_with for
       render, render_blocks_with for live preview, srcmode::highlight_block
       for source mode), plus Index::build for opening the vault itself — the
       only places that could plausibly rewrite a file. The oracle is the
       whole vault's bytes AND mtimes, so a rewrite that happened to produce
       identical content elsewhere would still be caught. */
    #[test]
    fn f20_an_existing_body_heading_survives_open_render_close_byte_for_byte() {
        let root = tmp_vault("f20keep");
        // written BEHIND the app's back: these are pre-existing user files
        let foo = "# Foo\n\nfirst paragraph\n\n# Foo\ntwo headings, both stay\n";
        let same = "# Same Name\n\nbody\n"; // Q6: the heading EQUALS the filename
        let odd = "# Keep\r\n\r\nCRLF, no trailing newline, trailing spaces   ";
        fs::write(root.join("Foo.md"), foo).unwrap();
        fs::write(root.join("Same Name.md"), same).unwrap();
        fs::write(root.join("Keep.md"), odd).unwrap();
        let files = ["Foo", "Same Name", "Keep"];
        let snap = |root: &Path| -> Vec<(Vec<u8>, std::time::SystemTime)> {
            files
                .iter()
                .map(|n| {
                    let p = root.join(format!("{n}.md"));
                    let m = fs::metadata(&p).unwrap();
                    (fs::read(&p).unwrap(), m.modified().unwrap())
                })
                .collect()
        };
        let before = snap(&root);

        // OPEN the vault, then per note: read, render (reading + LP + source)
        let ix = Index::build(&root);
        for n in files {
            let p = root.join(format!("{n}.md"));
            let text = read_capped(&p).expect("read_note's core must read it");
            let html = render_with(&text, ix.names(), ix.images(), true);
            let blocks: Vec<String> = text.split("\n\n").map(str::to_string).collect();
            let _ = render_blocks_with(&blocks, ix.names(), ix.images());
            let _: Vec<String> = blocks.iter().map(|b| srcmode::highlight_block(b)).collect();
            // the index must hold the file's bytes, not a cleaned-up copy
            assert_eq!(ix.content(n), Some(text.as_str()), "{n}: index != disk");
            if n == "Foo" {
                assert_eq!(
                    html.matches("<h1").count(),
                    2,
                    "both body headings must render — nothing is stripped: {html}"
                );
            }
            if n == "Same Name" {
                assert!(
                    html.contains("Same Name"),
                    "a heading equal to the filename is still the user's text (Q6): {html}"
                );
            }
        }
        drop(ix); // CLOSE the vault

        assert_eq!(before, snap(&root), "open+render+close rewrote a user file");
        // and re-opening the vault is not a second chance to rewrite anything
        let ix2 = Index::build(&root);
        assert_eq!(ix2.content("Foo"), Some(foo));
        drop(ix2);
        assert_eq!(before, snap(&root), "re-opening the vault rewrote a user file");

        // source level: no migration may exist, in either language. The note
        // OPEN path in the UI must not write — `setInlineTitle` publishes a
        // dataset attribute, it does not touch bytes.
        const UI: &str = include_str!("../../ui/main.js");
        let i = UI.find("async function loadActive(g) {").expect("loadActive moved");
        let end = UI[i..].find("\nasync function ").unwrap_or(UI.len() - i);
        let open_path = &UI[i..i + end];
        assert!(
            !open_path.contains("write_note"),
            "opening a note must never write it back"
        );
        assert!(open_path.contains("setInlineTitle"), "the open path draws the title");
        const RS2: &str = include_str!("main.rs");
        // needles ASSEMBLED AT RUNTIME: include_str!("main.rs") contains THIS
        // test, so a literal needle matches itself and the assertion fails no
        // matter what the production code does (it did, first run).
        for needle in [["fn mig", "rate"].concat(), ["strip_", "heading"].concat(), ["strip", "Title"].concat()] {
            assert!(!RS2.contains(&needle), "no migration may exist ({needle})");
            assert!(!UI.contains(&needle), "no migration may exist ({needle})");
        }
        let _ = fs::remove_dir_all(&root);
    }

    /* feedback #20 [acceptance 3]: the title left the bytes — FINDING must not
       have left with it. Before this goal the `# <name>` heading meant every
       note's own title was searchable as BODY TEXT; a zero-byte note has no
       body at all, so both find-by-title paths now rest on the FILENAME:

         search        -> search_docs' name arm (`name.contains(q)`), fed by
                          Index::docs(), which yields a name for every note
                          however empty its content is.
         quick switcher-> ui/main.js qsItems(), whose labels are notesCache =
                          the `list_notes` command = Index::names(); mdFilter
                          scores `it.label`, never a body.

       So the Rust half drives the REAL matcher over notes whose bodies cannot
       help (one zero-byte, one whose text never mentions its name), and the
       switcher half pins its data source + the field it matches on. */
    #[test]
    fn f20_a_note_is_findable_by_its_title_now_that_the_title_is_not_in_the_body() {
        let root = tmp_vault("f20find");
        let mut ix = Index::build(&root);
        // created the way the app creates them now: NOTHING on disk
        create_note_in(&root, &mut ix, "Project Ideas", "").unwrap();
        create_note_in(&root, &mut ix, "sub/Deep Thought", "").unwrap();
        // a note whose body never mentions its own name
        fs::write(root.join("Meeting Notes.md"), "agenda\ndiscussed the budget\n").unwrap();
        let ix = Index::build(&root);
        assert_eq!(fs::metadata(root.join("Project Ideas.md")).unwrap().len(), 0);

        // SEARCH: the query is title text and nothing else on disk carries it
        let hits = search_docs(ix.docs(), "project ideas");
        assert_eq!(hits.len(), 1, "a zero-byte note must still be findable by its title");
        assert_eq!(
            (hits[0].note.as_str(), hits[0].line, hits[0].snippet.as_str()),
            ("Project Ideas", 0, "Project Ideas"),
            "the hit is the NAME arm: line 0, snippet = the title itself"
        );
        // partial + case-insensitive + a nested note matched by its basename
        assert_eq!(search_docs(ix.docs(), "IDEAS")[0].note, "Project Ideas");
        assert_eq!(search_docs(ix.docs(), "thought")[0].note, "sub/Deep Thought");
        // ...and the body-less note is findable by title while its neighbour
        // is findable by body — the two arms are independent
        let m = search_docs(ix.docs(), "meeting");
        assert_eq!(m.len(), 1, "title hit only; the body never says 'meeting'");
        assert_eq!((m[0].note.as_str(), m[0].line), ("Meeting Notes", 0));
        let b = search_docs(ix.docs(), "budget");
        assert_eq!((b.len(), b[0].note.as_str(), b[0].line), (1, "Meeting Notes", 1));

        // and the name hit does NOT come from content: prove it on a doc stream
        // whose content is empty by construction.
        let docs = vec![("Only A Name".to_string(), String::new())];
        let h = search_docs(docs_ref(&docs), "only a name");
        assert_eq!((h.len(), h[0].snippet.as_str()), (1, "Only A Name"));

        // QUICK SWITCHER: its source is Index::names() via `list_notes`, which
        // lists a zero-byte note exactly like any other.
        assert_eq!(ix.names(), ["Meeting Notes", "Project Ideas", "sub/Deep Thought"]);
        assert_eq!(index::notes_of(&root), ix.names(), "the walk and the index agree");
        assert!(ix.content("Project Ideas").unwrap().is_empty(), "found by name, not by bytes");

        // the JS half: the switcher's items are FILENAMES and the filter scores
        // that label. A switcher that had matched on body text would need a
        // second source here; there is none.
        const UI: &str = include_str!("../../ui/main.js");
        let qs = {
            let i = UI.find("function qsItems() {").expect("qsItems moved");
            let end = UI[i..].find("\nfunction ").unwrap_or(UI.len() - i);
            &UI[i..i + end]
        };
        assert!(qs.contains("notesCache"), "the switcher lists the vault's NOTE NAMES");
        assert!(qs.contains("label: n,"), "each item's label IS the note name");
        assert!(!qs.contains("content") && !qs.contains("read_note"), "it never reads bodies");
        assert!(
            UI.contains(r#"mdItems = mdSrc().map((it, i) => [fuzzy(q, it.label), i, it])"#),
            "the filter scores the label"
        );
        assert!(
            UI.contains(r#"await Promise.all([inv("list_folders"), inv("list_notes"), inv("list_images")]);"#)
                && UI.contains("notesCache = notes;"),
            "notesCache is the list_notes command = Index::names()"
        );
        let _ = fs::remove_dir_all(&root);
    }

    /* ---- R31 drop-to-attach (feedback #18) -----------------------------
       These hammer `attach_drop`, the ONE function the drop handler wraps.
       The GTK -> xdnd.rs transport is NOT unit-testable (its decision, xdnd::claim, is: it
       needs a display and a second X client); the release-mandatory gate phase
       `osdrop` drags a real file from a real XDND source with real pointer
       input. Faking a DOM drag event here would test a path production lacks. */

    /// a 40x40-ish png-shaped blob; content is never sniffed (S4), the
    /// EXTENSION decides, so the bytes only have to be recognisable again.
    fn src_file(dir: &Path, name: &str, body: &[u8]) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let p = dir.join(name);
        fs::write(&p, body).unwrap();
        p
    }

    fn drop_vault(tag: &str) -> (PathBuf, PathBuf) {
        let root = tmp_vault(tag);
        fs::write(root.join("Note.md"), "# Note\n\nEND\n").unwrap();
        let src = std::env::temp_dir().join(format!("opensidian-{tag}-src-{}", std::process::id()));
        let _ = fs::remove_dir_all(&src);
        fs::create_dir_all(&src).unwrap();
        (root, src)
    }

    /// R31.1/R31.2/R31.3 + osdrop: one dropped png is MOVED into the
    /// vault root and the inserted text is Obsidian's wikilink embed, byte exact.
    #[test]
    fn drop_moves_the_file_and_returns_the_wikilink_embed() {
        let (root, srcd) = drop_vault("drop-happy");
        let s = src_file(&srcd, "cat.png", b"\x89PNG\r\n\x1a\nCAT");
        let a = attach_drop(&root, "Note", &[s.clone()]).unwrap();
        assert_eq!(a.text, "![[cat.png]]", "R31.2: Obsidian inserts ![[name]] and nothing else");
        assert_eq!(a.copied, vec!["cat.png".to_string()]);
        assert!(a.refused.is_empty());
        assert_eq!(fs::read(root.join("cat.png")).unwrap(), b"\x89PNG\r\n\x1a\nCAT");
        assert!(!s.exists(), "osdrop: the source is MOVED, its old name is gone");
        assert!(a.kept.is_empty(), "{:?}", a.kept);
        // and the byte server will serve exactly what we wrote (R29 reused)
        assert_eq!(serve_image(&root, "cat.png").unwrap().1, b"\x89PNG\r\n\x1a\nCAT".to_vec());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&srcd);
    }

    /// the vault's entries (names), sorted: "the attachment folder is unchanged"
    fn vault_names(root: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(root).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        v.sort();
        v
    }

    /// #280: attach_files no longer takes a path. A path the page names (no drop registered
    /// it) is refused: nothing lands in the vault and the source (an image, which a drop
    /// would MOVE) and a PDF (which a drop would copy) both stay exactly where they were.
    #[test]
    fn attach_ticket_refuses_a_raw_path_and_touches_nothing() {
        let (root, srcd) = drop_vault("tk-raw");
        let img = src_file(&srcd, "secret.png", b"\x89PNG\r\n\x1a\nSECRET");
        let pdf = src_file(&srcd, "secret.pdf", b"%PDF-1.4\nSECRET");
        let before = vault_names(&root);
        for raw in [img.to_string_lossy().to_string(), format!("file://{}", img.display()), pdf.to_string_lossy().to_string(), String::new()] {
            let e = attach_ticket(&root, "Note", "main", &raw).unwrap_err();
            assert!(e.contains("not a path"), "{raw:?} -> {e}");
        }
        assert_eq!(fs::read(&img).unwrap(), b"\x89PNG\r\n\x1a\nSECRET", "the image source must stay in place");
        assert_eq!(fs::read(&pdf).unwrap(), b"%PDF-1.4\nSECRET", "the pdf source must stay in place");
        assert_eq!(vault_names(&root), before, "the attachment folder (vault root) must be unchanged");
        assert_eq!(fs::read_to_string(root.join("Note.md")).unwrap(), "# Note\n\nEND\n");
        // an id-shaped string nobody minted is refused the same way
        let e = attach_ticket(&root, "Note", "main", &"0".repeat(32)).unwrap_err();
        assert!(e.contains("unknown"), "{e}");
        assert!(img.exists() && pdf.exists());
        assert_eq!(vault_names(&root), before);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&srcd);
    }

    /// #280: a REAL drop (what xdnd mints) still imports exactly as before — the image is
    /// MOVED, the pdf COPIED — and the same ticket is refused on its second use
    #[test]
    fn a_dropped_ticket_imports_once_and_is_refused_on_reuse() {
        let (root, srcd) = drop_vault("tk-real");
        let img = src_file(&srcd, "cat.png", b"\x89PNG\r\n\x1a\nCAT");
        let pdf = src_file(&srcd, "doc.pdf", b"%PDF-1.4\nDOC");
        let o = xdnd::offer("main", &[img.clone(), pdf.clone()]).expect("urandom");
        assert_eq!(o.names, vec!["cat.png", "doc.pdf"]);
        let a = attach_ticket(&root, "Note", "main", &o.ticket).unwrap();
        assert_eq!(a.text, "![[cat.png]]\n![[doc.pdf]]");
        assert_eq!(a.copied, vec!["cat.png".to_string(), "doc.pdf".to_string()]);
        assert!(!img.exists(), "osdrop: a dropped image is still MOVED");
        assert_eq!(fs::read(&pdf).unwrap(), b"%PDF-1.4\nDOC", "pdfdrop: a dropped pdf is still COPIED");
        assert_eq!(fs::read(root.join("cat.png")).unwrap(), b"\x89PNG\r\n\x1a\nCAT");
        // reuse: refused, nothing new in the vault, the (re-seeded) source untouched
        let img2 = src_file(&srcd, "cat.png", b"\x89PNG\r\n\x1a\nCAT2");
        let before = vault_names(&root);
        let e = attach_ticket(&root, "Note", "main", &o.ticket).unwrap_err();
        assert!(e.contains("already used"), "{e}");
        assert_eq!(vault_names(&root), before);
        assert_eq!(fs::read(&img2).unwrap(), b"\x89PNG\r\n\x1a\nCAT2");
        // another window cannot spend this window's drop
        let o2 = xdnd::offer("main", std::slice::from_ref(&img2)).expect("urandom");
        assert!(attach_ticket(&root, "Note", "other", &o2.ticket).unwrap_err().contains("another window"));
        assert!(img2.exists());
        assert_eq!(vault_names(&root), before);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&srcd);
    }

    /// #280: an expired ticket is refused and moves nothing (the table's own clock is
    /// unit-tested in dropticket.rs; here the refusal is checked end to end through
    /// attach_ticket with a ticket minted TTL ago)
    #[test]
    fn an_expired_ticket_is_refused_end_to_end() {
        let (root, srcd) = drop_vault("tk-exp");
        let img = src_file(&srcd, "old.png", b"\x89PNG\r\n\x1a\nOLD");
        let then = std::time::Instant::now().checked_sub(dropticket::TTL + std::time::Duration::from_secs(1));
        let Some(then) = then else { return }; // a monotonic clock younger than the TTL: nothing to test
        let k = dropticket::mint_at_for_test("main", std::slice::from_ref(&img), then);
        let before = vault_names(&root);
        let e = attach_ticket(&root, "Note", "main", &k).unwrap_err();
        assert!(e.contains("expired"), "{e}");
        assert_eq!(fs::read(&img).unwrap(), b"\x89PNG\r\n\x1a\nOLD");
        assert_eq!(vault_names(&root), before);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&srcd);
    }

    /// #280: the typed "Insert attachment" path asks natively first; the question names the
    /// path and the move, and its title is the one the harness finds the dialog by
    #[test]
    fn the_typed_attach_question_names_the_path_and_the_move() {
        let t = consent::attach_text("/home/u/Pictures/a.png", "Note");
        assert!(t.contains("\"/home/u/Pictures/a.png\""), "{t}");
        assert!(t.contains("MOVED"), "{t}");
        assert_eq!(consent::ATTACH_TITLE, "opensidian: attach file?");
        let src = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs")).unwrap();
        let i = src.find("async fn attach_typed(").expect("attach_typed");
        let body = &src[i..i + src[i..].find("\n}\n").unwrap()];
        let ask = body.find("consent::ask(").expect("attach_typed must ask natively");
        let att = body.find("attach_drop(").expect("attach_typed attaches");
        assert!(ask < att, "the question comes BEFORE the attach");
    }

    /// R31.4 + S5: three drops of the SAME name give `cat.png`, `cat 1.png`,
    /// `cat 2.png` (Obsidian's convention, verified against 1.13.7), and the
    /// earlier files are BYTE-IDENTICAL afterwards. A drop that overwrites a
    /// file the user already had is data loss, which outranks everything.
    #[test]
    fn drop_never_overwrites_and_renames_like_obsidian() {
        let (root, srcd) = drop_vault("drop-coll");
        fs::write(root.join("cat.png"), b"ALREADY-MINE").unwrap();
        // a move consumes the source, so each drop brings a fresh one
        let s = || src_file(&srcd, "cat.png", b"\x89PNGnew");
        let a1 = attach_drop(&root, "Note", &[s()]).unwrap();
        let a2 = attach_drop(&root, "Note", &[s()]).unwrap();
        let a3 = attach_drop(&root, "Note", &[s()]).unwrap();
        assert_eq!((a1.text.as_str(), a2.text.as_str(), a3.text.as_str()),
                   ("![[cat 1.png]]", "![[cat 2.png]]", "![[cat 3.png]]"));
        assert_eq!(fs::read(root.join("cat.png")).unwrap(), b"ALREADY-MINE",
                   "S5: the pre-existing file was CLOBBERED — that is the data-loss bug this test owns");
        for n in ["cat 1.png", "cat 2.png", "cat 3.png"] {
            assert_eq!(fs::read(root.join(n)).unwrap(), b"\x89PNGnew", "{n}");
        }
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&srcd);
    }

    /// S1: a file manager can hand us anything. A symlink is REFUSED, not
    /// followed (following it is how a drop reads /etc/shadow into the vault),
    /// and so is a directory, a fifo and a path that is simply gone.
    #[cfg(unix)]
    #[test]
    fn drop_refuses_symlink_dir_fifo_and_missing_sources() {
        use std::os::unix::fs::symlink;
        let (root, srcd) = drop_vault("drop-s1");
        let real = src_file(&srcd, "real.png", b"\x89PNGreal");
        let link = srcd.join("link.png");
        symlink(&real, &link).unwrap();
        let dir = srcd.join("dir.png");
        fs::create_dir_all(&dir).unwrap();
        let gone = srcd.join("gone.png");
        let a = attach_drop(&root, "Note", &[link, dir, gone]).unwrap();
        assert_eq!(a.text, "", "nothing may be inserted when everything was refused");
        assert!(a.copied.is_empty());
        assert_eq!(a.refused.len(), 3, "{:?}", a.refused);
        assert!(a.refused[0].contains("symlinks are not copied"), "{:?}", a.refused);
        assert!(a.refused[1].contains("not a regular file"), "{:?}", a.refused);
        assert!(a.refused[2].contains("not a regular file"), "{:?}", a.refused);
        assert_eq!(fs::read_dir(&root).unwrap().filter(|e| e.as_ref().unwrap().path().extension().is_some_and(|x| x == "png")).count(), 0);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&srcd);
    }

    /// the cap is MAX_IMG_BYTES, enforced on the SOURCE metadata before a byte
    /// is copied — an oversized image would not be served anyway (R29 S5), so
    /// copying it would only fill the user's disk.
    #[test]
    fn drop_refuses_an_oversized_source_before_copying() {
        let (root, srcd) = drop_vault("drop-big");
        let big = src_file(&srcd, "big.png", b"\x89PNG");
        let f = fs::OpenOptions::new().write(true).open(&big).unwrap();
        f.set_len(MAX_IMG_BYTES + 1).unwrap();
        let a = attach_drop(&root, "Note", &[big]).unwrap();
        assert_eq!(a.text, "");
        assert!(a.refused[0].contains("over the 32 MB limit"), "{:?}", a.refused);
        assert!(!root.join("big.png").exists(), "not one byte may land");
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&srcd);
    }

    /// S4: the EXTENSION allowlist (drop_rule) decides what is copied; images are
    /// never content-sniffed. svg included: Obsidian renders it after sanitizing,
    /// we have no sanitizer (R29.8). pdfdrop: .pdf IS attachable now, but only
    /// when the bytes start with %PDF- — this png-bodied doc.pdf is a mismatch.
    #[cfg(unix)]
    #[test]
    fn drop_refuses_everything_outside_img_types() {
        let (root, srcd) = drop_vault("drop-ext");
        let mut paths = Vec::new();
        for n in ["doc.pdf", "arch.zip", "page.html", "pic.bmp", "note.md", "noext", "script.png.sh"] {
            paths.push(src_file(&srcd, n, b"\x89PNGdisguised-as-an-image"));
        }
        let a = attach_drop(&root, "Note", &paths).unwrap();
        assert_eq!(a.text, "", "a disguised payload is still refused: the extension decides");
        assert_eq!(a.refused.len(), 7, "{:?}", a.refused);
        assert!(a.refused[0].contains("doc.pdf: not a .pdf file"), "{:?}", a.refused);
        assert!(a.refused[1].contains(".zip is not a file type Opensidian can attach"), "{:?}", a.refused);
        assert!(a.refused[5].contains("is not a file type Opensidian can attach"), "{:?}", a.refused);
        for p in &paths {
            assert!(p.exists(), "a refused source was touched: {}", p.display());
        }
        // ...and the PDF EMBED path accepts a contained .pdf that the IMAGE
        // byte server still refuses: the two allowlists stay disjoint, so a
        // .pdf is never served as raw bytes.
        fs::write(root.join("doc.pdf"), pdf::tests::mini_pdf(2)).unwrap();
        fs::create_dir_all(root.join("sub dir")).unwrap();
        fs::write(root.join("sub dir/In Sub.PDF"), pdf::tests::mini_pdf(1)).unwrap();
        let croot = root.canonicalize().unwrap();
        assert_eq!(pdf_path_in(&root, "doc.pdf"), Some(croot.join("doc.pdf")));
        assert_eq!(pdf_path_in(&root, "sub%20dir/In%20Sub.PDF"), Some(croot.join("sub dir/In Sub.PDF")));
        assert_eq!(img_path_in(&root, "doc.pdf"), None, "the image server never serves a pdf");
        assert_eq!(serve_image(&root, "doc.pdf"), None);
        assert_eq!(pdf_path_in(&root, "Note.md"), None, "the pdf path serves pdfs only");
        assert_eq!(pdf_path_in(&root, "nope.pdf"), None);
        // the index lists the pdf as an embeddable member, in its subfolder
        let ix = Index::build(&root);
        assert!(ix.images().contains(&"doc.pdf".to_string()), "{:?}", ix.images());
        assert!(ix.images().contains(&"sub dir/In Sub.PDF".to_string()), "{:?}", ix.images());
        // escapes: ../outside.pdf (raw and %-encoded), absolute, hidden, and a
        // symlinked .pdf leaf / dir pointing OUT of the vault -> nothing
        let outside = root.parent().unwrap().join(format!("outside-{}.pdf", std::process::id()));
        fs::write(&outside, pdf::tests::mini_pdf(1)).unwrap();
        let oname = outside.file_name().unwrap().to_str().unwrap().to_string();
        std::os::unix::fs::symlink(&outside, root.join("link.pdf")).unwrap();
        std::os::unix::fs::symlink(root.parent().unwrap(), root.join("up")).unwrap();
        for t in [
            format!("../{oname}"),
            format!("%2e%2e/{oname}"),
            format!("%2E%2E%2F{oname}"),
            outside.display().to_string(),
            format!("up/{oname}"),
            "link.pdf".to_string(),
            ".hidden.pdf".to_string(),
            "doc.pdf%00.png".to_string(),
        ] {
            assert_eq!(pdf_path_in(&root, &t), None, "escaped the vault: {t:?}");
        }
        assert!(!Index::build(&root).images().iter().any(|i| i.contains("link") || i.starts_with("up/")));
        // and the positive control in the same test: png/jpg/jpeg/gif/webp pass
        let ok: Vec<PathBuf> = IMG_TYPES.iter().map(|(e, _)| src_file(&srcd, &format!("ok.{e}"), b"\x89PNGok")).collect();
        let b = attach_drop(&root, "Note", &ok).unwrap();
        assert_eq!(b.copied.len(), IMG_TYPES.len(), "{:?}", b.refused);
        let _ = fs::remove_file(&outside);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&srcd);
    }

    /// S3: the basename is attacker-controlled TEXT. Traversal, NUL, control
    /// characters and a hidden leading dot are refused — safe_rel's rules,
    /// reused rather than re-invented.
    #[test]
    fn drop_refuses_unsafe_basenames() {
        let (root, srcd) = drop_vault("drop-name");
        let real = src_file(&srcd, "real.png", b"\x89PNGreal");
        // the OS cannot produce these as file_name(), a hostile drop source can
        let cases: Vec<PathBuf> = vec![
            srcd.join(".."),
            PathBuf::from(format!("{}/..%2f..%2fetc/../../evil.png", srcd.display())),
            PathBuf::from("/tmp/a\0b.png"),
            PathBuf::from("/tmp/bell\u{7}.png"),
            srcd.join(".hidden.png"),
        ];
        for c in &cases {
            let a = attach_drop(&root, "Note", std::slice::from_ref(c)).unwrap();
            assert_eq!(a.text, "", "{c:?} was ACCEPTED");
            assert_eq!(a.copied.len(), 0, "{c:?} was copied");
            assert_eq!(a.refused.len(), 1, "{c:?}: {:?}", a.refused);
        }
        // nothing landed, and the vault still has only the note + the control
        let a = attach_drop(&root, "Note", &[real]).unwrap();
        assert_eq!(a.copied, vec!["real.png".to_string()]);
        let pngs = fs::read_dir(&root).unwrap().filter_map(|e| e.ok()).filter(|e| e.path().extension().is_some_and(|x| x == "png")).count();
        assert_eq!(pngs, 1, "an unsafe basename created a file");
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&srcd);
    }

    /// S2 the destination half, which R29 never needed: `attachmentFolderPath`
    /// pointing at a SYMLINK out of the vault must refuse the whole drop.
    /// Threat: vault/attachments -> /home/user, and every drop writes there.
    /// The positive control (a real subfolder works, and the link is still the
    /// BASENAME, which resolves by suffix) is in the same test on purpose.
    #[cfg(unix)]
    #[test]
    fn drop_refuses_a_destination_that_leaves_the_vault() {
        use std::os::unix::fs::symlink;
        let (root, srcd) = drop_vault("drop-dest");
        let outside = std::env::temp_dir().join(format!("opensidian-drop-out-{}", std::process::id()));
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&outside).unwrap();
        let s = src_file(&srcd, "cat.png", b"\x89PNGcat");
        let again = || src_file(&srcd, "cat.png", b"\x89PNGcat");   // a move consumes it
        fs::create_dir_all(root.join(".obsidian")).unwrap();
        let set = |v: &str| fs::write(root.join(".obsidian/app.json"), format!("{{\"attachmentFolderPath\":\"{v}\"}}")).unwrap();
        // 1. a symlinked attachment dir: refused, and NOTHING is written outside
        symlink(&outside, root.join("att")).unwrap();
        set("att");
        assert_eq!(attach_drop(&root, "Note", &[s.clone()]), Err(DropErr::BadAttachDir));
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0, "a byte landed OUTSIDE the vault");
        assert!(s.exists(), "a refused drop must not touch the source");
        // 2. traversal in the config value: not supported -> vault root + a
        //    VISIBLE notice, never a silent write somewhere else
        set("../evil");
        let a = attach_drop(&root, "Note", &[s.clone()]).unwrap();
        assert_eq!(a.copied, vec!["cat.png".to_string()]);
        assert!(a.refused[0].contains("is not supported"), "{:?}", a.refused);
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        // 3. positive control: a plain subfolder is honoured and created
        set("files/img");
        let b = attach_drop(&root, "Note", &[again()]).unwrap();
        assert_eq!(b.text, "![[cat.png]]", "the LINK stays the basename (Obsidian)");
        assert_eq!(b.copied, vec!["files/img/cat.png".to_string()], "the INDEX key is the relative path");
        assert!(root.join("files/img/cat.png").is_file());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&srcd);
        let _ = fs::remove_dir_all(&outside);
    }

    /* ---- osdrop: MOVE, and what an interrupted move leaves behind -------
       Criterion: an injected failure before the final rename leaves the
       source intact and NO file (visible or hidden temp) in the vault, on the
       same-filesystem road (link(2)) AND the cross-filesystem road (copy +
       fsync + verify). The cross-fs case is a REAL second filesystem: the
       source lives on /dev/shm (tmpfs) and the vault in temp_dir; the test
       FAILS rather than skips if they share a device, because a cross-fs claim
       proven on one filesystem is not proven. */
    fn sha(p: &Path) -> Vec<u8> {
        use sha2::{Digest, Sha256};
        Sha256::digest(fs::read(p).unwrap()).to_vec()
    }
    fn listing(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        v.sort();
        v
    }
    #[cfg(unix)]
    fn dev_of(p: &Path) -> u64 {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(p).unwrap().dev()
    }
    fn shm_src(tag: &str) -> PathBuf {
        let d = PathBuf::from(format!("/dev/shm/opensidian-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }
    const BODY: &[u8] = b"\x89PNG\r\n\x1a\nosdrop-body-0123456789";

    /// the two roads, each proven by WHICH road it took, not just by the result
    #[test]
    #[cfg(target_os = "linux")] // the second filesystem is /dev/shm (tmpfs)
    fn osdrop_import_moves_by_link_on_one_fs_and_by_verified_copy_across() {
        let (root, srcd) = drop_vault("osd-roads");
        assert_eq!(dev_of(&root), dev_of(&srcd), "fixture: vault and source dir must share a filesystem");
        let vfs = vaultfs::Vault::open(&root).unwrap();
        let s = src_file(&srcd, "one.png", BODY);
        let want = sha(&s);
        let im = vfs.import_move(&s.canonicalize().unwrap(), Path::new(""), &mut cand_names("one.png"), MAX_IMG_BYTES, b"", false).unwrap();
        assert_eq!((im.name.as_str(), im.how, &im.src), ("one.png", "link", &vaultfs::SrcFate::Removed));
        assert!(!s.exists());
        assert_eq!(sha(&root.join("one.png")), want);
        // cross-fs: /dev/shm is tmpfs on every box this runs on
        let shm = shm_src("osd-roads");
        assert_ne!(dev_of(&shm), dev_of(&root), "/dev/shm and {} share a device — no second filesystem, cross-fs NOT proven", root.display());
        let s2 = src_file(&shm, "two.png", BODY);
        let im = vfs.import_move(&s2, Path::new(""), &mut cand_names("two.png"), MAX_IMG_BYTES, b"", false).unwrap();
        assert_eq!((im.name.as_str(), im.how, &im.src), ("two.png", "copy", &vaultfs::SrcFate::Removed));
        assert!(!s2.exists(), "cross-fs: the source must be gone after a committed move");
        assert_eq!(sha(&root.join("two.png")), want, "cross-fs: vault copy not byte-identical");
        assert_eq!(listing(&root), vec!["Note.md", "one.png", "sub", "two.png"], "no temp left behind");
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&srcd);
        let _ = fs::remove_dir_all(&shm);
    }

    /// THE crash-safety criterion: a fault before the final rename, on both roads
    #[test]
    #[cfg(target_os = "linux")] // the second filesystem is /dev/shm (tmpfs)
    fn osdrop_injected_failure_before_commit_leaves_source_intact_and_no_partial_file() {
        let shm = shm_src("osd-crash");
        // (road, fault point, source dir is another fs?, force the copy road on one fs?)
        let cases: [(&str, &'static str, bool, bool); 5] = [
            ("same-fs link", "import:staged", false, false),
            ("same-fs copy", "import:copying", false, true),
            ("same-fs copy", "import:staged", false, true),
            ("cross-fs copy", "import:copying", true, false),
            ("cross-fs copy", "import:staged", true, false),
        ];
        for (road, at, cross, force) in cases {
            let (root, srcd) = drop_vault("osd-crash");
            let sdir = if cross { shm.clone() } else { srcd.clone() };
            assert_eq!(dev_of(&sdir) != dev_of(&root), cross, "{road}: fixture filesystem layout is wrong");
            // a large-enough body that the copy road writes more than one chunk
            let mut big = BODY.to_vec();
            big.resize(200 * 1024, 0x5a);
            let s = src_file(&sdir, "cat photo ü.png", &big);
            let want = sha(&s);
            let before = listing(&root);
            vaultfs::set_force_copy(force);
            vaultfs::set_fault(Some(at));
            let a = attach_drop(&root, "Note", &[s.clone()]);
            vaultfs::set_fault(None);
            vaultfs::set_force_copy(false);
            let a = a.unwrap();
            assert_eq!(a.text, "", "{road}@{at}: an interrupted move inserted a link");
            assert!(a.copied.is_empty(), "{road}@{at}: {:?}", a.copied);
            assert_eq!(a.refused.len(), 1, "{road}@{at}: {:?}", a.refused);
            assert!(a.refused[0].contains("injected fault"), "{road}@{at}: {:?}", a.refused);
            assert!(s.exists(), "{road}@{at}: the SOURCE is gone after a failed move — data loss");
            assert_eq!(sha(&s), want, "{road}@{at}: the source bytes changed");
            assert_eq!(listing(&root), before, "{road}@{at}: a partial/temp file was left in the vault");
            // and the same file, un-faulted, then moves fine (the failure left no residue that blocks it)
            let ok = attach_drop(&root, "Note", &[s.clone()]).unwrap();
            assert_eq!(ok.text, "![[cat photo ü.png]]", "{road}: {:?}", ok.refused);
            assert!(!s.exists(), "{road}: retry did not move");
            assert_eq!(sha(&root.join("cat photo ü.png")), want, "{road}: retry not byte-identical");
            let _ = fs::remove_dir_all(&root);
            let _ = fs::remove_dir_all(&srcd);
        }
        let _ = fs::remove_dir_all(&shm);
    }

    /// after the commit the vault file is complete; a source that cannot be
    /// removed STAYS and the user is told — a duplicate, never a loss
    #[test]
    fn osdrop_unremovable_source_is_kept_and_reported() {
        let (root, srcd) = drop_vault("osd-kept");
        let s = src_file(&srcd, "k.png", BODY);
        vaultfs::set_fault(Some("import:unlink-src"));
        let a = attach_drop(&root, "Note", &[s.clone()]);
        vaultfs::set_fault(None);
        let a = a.unwrap();
        assert_eq!(a.text, "![[k.png]]");
        assert!(s.exists(), "the source could not be removed, so it must still be there");
        assert_eq!(fs::read(root.join("k.png")).unwrap(), BODY);
        assert_eq!(a.kept.len(), 1, "{:?}", a.kept);
        assert!(a.kept[0].contains("could not be removed"), "{:?}", a.kept);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&srcd);
    }

    /// a refused type is never touched, and a collision on the cross-fs road
    /// gets a new name without overwriting
    #[test]
    #[cfg(target_os = "linux")] // the second filesystem is /dev/shm (tmpfs)
    fn osdrop_refused_untouched_and_crossfs_collision_renames() {
        let (root, _srcd) = drop_vault("osd-ref");
        let shm = shm_src("osd-ref");
        let zip = src_file(&shm, "arch.zip", b"PK\x03\x04 not attachable");
        let zip_sha = sha(&zip);
        fs::write(root.join("dup.png"), b"MINE").unwrap();
        let png = src_file(&shm, "dup.png", BODY);
        let a = attach_drop(&root, "Note", &[zip.clone(), png.clone()]).unwrap();
        assert_eq!(a.text, "![[dup 1.png]]", "{:?}", a.refused);
        assert_eq!(a.refused.len(), 1);
        assert_eq!(sha(&zip), zip_sha, "a REFUSED file was modified");
        assert!(!png.exists());
        assert_eq!(fs::read(root.join("dup.png")).unwrap(), b"MINE", "collision overwrote");
        assert_eq!(fs::read(root.join("dup 1.png")).unwrap(), BODY);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&shm);
        let _ = fs::remove_dir_all(&_srcd);
    }

    /// pdfdrop: a real PDF dropped on a note is COPIED, as stock 1.13.7 does (an
    /// image is moved): the source stays, byte-identical and NOT hard-linked to the
    /// vault file (same filesystem too — a link would be one inode, not a copy);
    /// `![[x.pdf]]` inserted, indexed so the embed resolves; .PDF in caps is the
    /// same type; collisions take `stem N.pdf` (stock: `recon-a 1.pdf`) and never
    /// overwrite.
    #[test]
    #[cfg(target_os = "linux")] // the second filesystem is /dev/shm (tmpfs)
    fn pdfdrop_copies_a_pdf_on_both_filesystems_and_indexes_it() {
        let (root, srcd) = drop_vault("pdfd-ok");
        let body = pdf::tests::mini_pdf(2);
        let s = src_file(&srcd, "paper.pdf", &body);
        let want = sha(&s);
        let a = attach_drop(&root, "Note", &[s.clone()]).unwrap();
        assert!(a.refused.is_empty(), "{:?}", a.refused);
        assert_eq!(a.text, "![[paper.pdf]]");
        assert_eq!(a.copied, vec!["paper.pdf".to_string()]);
        assert!(s.exists(), "a PDF drop is a COPY (stock): the source must stay");
        assert_eq!(sha(&s), want, "the source was modified");
        assert_eq!(sha(&root.join("paper.pdf")), want);
        {
            use std::os::unix::fs::MetadataExt;
            let (ms, mv) = (fs::metadata(&s).unwrap(), fs::metadata(root.join("paper.pdf")).unwrap());
            assert_ne!((ms.dev(), ms.ino()), (mv.dev(), mv.ino()), "same-fs PDF copy is a hard link, not a copy");
            assert_eq!(ms.nlink(), 1, "the source gained a link");
        }
        assert_eq!(pdf_path_in(&root, "paper.pdf"), Some(root.canonicalize().unwrap().join("paper.pdf")));
        // cross-fs + collision + upper-case extension
        let shm = shm_src("pdfd-ok");
        let s2 = src_file(&shm, "paper.pdf", &body);
        let s3 = src_file(&shm, "SCAN.PDF", &body);
        let a = attach_drop(&root, "Note", &[s2.clone(), s3.clone()]).unwrap();
        assert!(a.refused.is_empty(), "{:?}", a.refused);
        assert_eq!(a.text, "![[paper 1.pdf]]\n![[SCAN.PDF]]");
        assert!(s2.exists() && s3.exists(), "cross-fs PDF drop removed a source");
        assert_eq!(sha(&root.join("paper.pdf")), want, "the collision overwrote the first pdf");
        assert_eq!(sha(&root.join("paper 1.pdf")), want);
        assert_eq!(sha(&root.join("SCAN.PDF")), want);
        let mut ix = Index::build(&root);
        ix.add_image("paper 1.pdf");
        assert!(ix.images().contains(&"paper 1.pdf".to_string()), "{:?}", ix.images());
        // one drop, both kinds: the image is MOVED, the PDF beside it COPIED
        let png = src_file(&srcd, "fig.png", BODY);
        let p4 = src_file(&srcd, "notes.pdf", &body);
        let a = attach_drop(&root, "Note", &[png.clone(), p4.clone()]).unwrap();
        assert_eq!(a.text, "![[fig.png]]\n![[notes.pdf]]", "{:?}", a.refused);
        assert!(!png.exists() && p4.exists(), "image must move, pdf must stay");
        assert!(a.kept.is_empty(), "a PDF copy is not a failed move: {:?}", a.kept);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&srcd);
        let _ = fs::remove_dir_all(&shm);
    }

    /// pdfdrop: the magic check is on the OPENED source and refuses before a
    /// byte is staged, on both roads; a refused source is untouched and the
    /// vault gains nothing (no temp either). A file shorter than the magic is a
    /// mismatch, not a read error.
    #[test]
    #[cfg(target_os = "linux")] // the second filesystem is /dev/shm (tmpfs)
    fn pdfdrop_refuses_a_pdf_whose_bytes_are_not_pdf() {
        let (root, srcd) = drop_vault("pdfd-magic");
        let shm = shm_src("pdfd-magic");
        let before = listing(&root);
        let srcs = [
            src_file(&srcd, "fake.pdf", b"\x89PNG\r\n\x1a\nnot a pdf"),
            src_file(&shm, "fake2.pdf", b"MZ\x90\x00 an exe"),
            src_file(&srcd, "short.pdf", b"%PD"),
            src_file(&srcd, "empty.pdf", b""),
            src_file(&srcd, "late.pdf", b" %PDF-1.7 header not at offset 0"),
        ];
        let shas: Vec<_> = srcs.iter().map(|p| sha(p)).collect();
        let a = attach_drop(&root, "Note", &srcs).unwrap();
        assert_eq!(a.text, "");
        assert!(a.copied.is_empty());
        assert_eq!(a.refused.len(), 5, "{:?}", a.refused);
        for r in &a.refused {
            assert!(r.contains("not a .pdf file"), "{:?}", a.refused);
        }
        for (p, h) in srcs.iter().zip(&shas) {
            assert_eq!(&sha(p), h, "a refused source was modified: {}", p.display());
        }
        assert_eq!(listing(&root), before, "a refused pdf left something in the vault");
        // the primitive itself: BadMagic, source intact
        let vfs = vaultfs::Vault::open(&root).unwrap();
        let r = vfs.import_move(&srcs[0], Path::new(""), &mut cand_names("fake.pdf"), pdf::MAX_PDF_BYTES, b"%PDF-", true);
        assert!(matches!(r, Err(vaultfs::ImportErr::BadMagic)), "{r:?}");
        assert!(srcs[0].exists());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&srcd);
        let _ = fs::remove_dir_all(&shm);
    }

    /// pdfdrop: the PDF cap is pdf::MAX_PDF_BYTES (256 MiB) — the embed renderer
    /// (pdf::load) refuses anything bigger, so importing it would move a file
    /// into the vault that can never be shown. Enforced on the source metadata
    /// (sparse file: no 256 MiB written) and in import_move on the fd. A PDF
    /// above the image cap but below its own is accepted: the cap is per type.
    #[test]
    fn pdfdrop_caps_pdfs_at_the_renderer_limit_not_the_image_limit() {
        let (root, srcd) = drop_vault("pdfd-cap");
        let big = src_file(&srcd, "big.pdf", b"%PDF-1.7\n");
        fs::OpenOptions::new().write(true).open(&big).unwrap().set_len(pdf::MAX_PDF_BYTES + 1).unwrap();
        let a = attach_drop(&root, "Note", &[big.clone()]).unwrap();
        assert_eq!(a.text, "");
        assert!(a.refused[0].contains("over the 256 MB limit"), "{:?}", a.refused);
        assert!(big.exists() && !root.join("big.pdf").exists());
        let vfs = vaultfs::Vault::open(&root).unwrap();
        let r = vfs.import_move(&big, Path::new(""), &mut cand_names("big.pdf"), pdf::MAX_PDF_BYTES, b"%PDF-", true);
        assert!(matches!(r, Err(vaultfs::ImportErr::TooBig(_))), "{r:?}");
        // 33 MiB: over MAX_IMG_BYTES, under MAX_PDF_BYTES -> moved
        let mid = src_file(&srcd, "mid.pdf", b"%PDF-1.7\n");
        fs::OpenOptions::new().write(true).open(&mid).unwrap().set_len(MAX_IMG_BYTES + 1024 * 1024).unwrap();
        let a = attach_drop(&root, "Note", &[mid.clone()]).unwrap();
        assert_eq!(a.text, "![[mid.pdf]]", "{:?}", a.refused);
        assert_eq!(fs::metadata(root.join("mid.pdf")).unwrap().len(), MAX_IMG_BYTES + 1024 * 1024);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&srcd);
    }

    /// a multi-file drop: every file copied, ORDER preserved, one link per
    /// line; and the two whole-drop failures (empty drop, no note open).
    /// pdfembed item 8: both syntaxes, every recon variant, through the real
    /// renderer. One element, data-* only, path from the INDEX; missing and
    /// escaping targets take the same banner; images and note embeds unchanged.
    #[test]
    fn pdf_embeds_render_one_frame_span_per_variant() {
        let imgs: Vec<String> =
            ["multipage.pdf", "with spaces.pdf", "sub/inner.pdf", "pic.png"].iter().map(|s| s.to_string()).collect();
        let r = |md: &str| render_with(md, &[], &imgs, true);
        let span = |p: &str, pg: usize, h: &str, alt: &str| format!(
            "<span class=\"internal-embed pdf-embed\" data-pdf=\"{p}\" data-page=\"{pg}\" data-height=\"{h}\" data-alt=\"{alt}\"></span>");
        assert!(r("![[multipage.pdf]]").contains(&span("multipage.pdf", 1, "", "multipage.pdf")));
        assert!(r("![[multipage.pdf#page=3]]").contains(&span("multipage.pdf", 3, "", "multipage.pdf")));
        assert!(r("![[multipage.pdf#height=400]]").contains(&span("multipage.pdf", 1, "400", "multipage.pdf")));
        assert!(r("![[multipage.pdf#page=4&height=300]]").contains(&span("multipage.pdf", 4, "300", "multipage.pdf")));
        assert!(r("![[multipage.pdf|my alias]]").contains(&span("multipage.pdf", 1, "", "my alias")));
        assert!(r("![](multipage.pdf)").contains(&span("multipage.pdf", 1, "", "")));
        assert!(r("![](multipage.pdf#page=3)").contains(&span("multipage.pdf", 3, "", "")));
        assert!(r("![[with spaces.pdf]]").contains(&span("with%20spaces.pdf", 1, "", "with spaces.pdf")));
        assert!(r("![](with%20spaces.pdf)").contains(&span("with%20spaces.pdf", 1, "", "")));
        assert!(r("![[inner.pdf]]").contains(&span("sub/inner.pdf", 1, "", "inner.pdf")));
        assert!(r("![[sub/inner.pdf]]").contains(&span("sub/inner.pdf", 1, "", "sub/inner.pdf")));
        // junk fragments fall back to page 1 / default height, never into the attribute
        assert!(r("![[multipage.pdf#page=x&height=4a0]]").contains(&span("multipage.pdf", 1, "", "multipage.pdf")));
        for (md, name) in [("![[nope.pdf]]", "nope.pdf"), ("![[../outside.pdf]]", "../outside.pdf"), ("![](nope.pdf#page=2)", "nope.pdf")] {
            let h = r(md);
            assert!(h.contains(&format!("<span class=\"imgmiss pdfmiss\">\u{201c}{name}\u{201d} could not be found.</span>")), "{md}: {h}");
            assert!(!h.contains("pdf-embed"), "{md}: {h}");
        }
        // a plain link to a pdf is a link, an image is still an image, https pdf is remote
        assert!(!r("[[multipage.pdf]]").contains("pdf-embed"));
        assert!(r("![[pic.png]]").contains("<img class=\"vimg\""));
        assert!(!r("![](https://x.test/a.pdf)").contains("pdf-embed"));
        assert_eq!(pdf_frag("#page=0&height=0"), (1, None));
        assert_eq!(pdf_frag("page=9999999"), (1, None));
    }

    /// #116: `![[x.webm]]` / `![](x.mp3)` -> ONE empty audio-embed span (the target escaped, never a
    /// minted path: ui/editor.js resolves it against the media list); anchors, plain links, remote
    /// URLs and non-audio extensions stay what they were.
    #[test]
    fn audio_embeds_render_one_empty_span_both_syntaxes() {
        let imgs: Vec<String> = ["pic.png"].iter().map(|s| s.to_string()).collect();
        let r = |md: &str| render_with(md, &[], &imgs, true);
        let span = |t: &str, alt: &str| format!(
            "<span class=\"internal-embed media-embed audio-embed\" data-target=\"{t}\" data-alt=\"{alt}\"></span>");
        assert!(r("![[Recording 20261115074400.webm]]").contains(&span("Recording 20261115074400.webm", "Recording 20261115074400.webm")), "{}", r("![[Recording 20261115074400.webm]]"));
        assert!(r("![[sub/a.MP3|my alias]]").contains(&span("sub/a.MP3", "my alias")));
        assert!(r("![](a.ogg)").contains(&span("a.ogg", "")));
        assert_eq!(audio_html("\"><img src=x>.flac", "a&b"), span("&quot;&gt;&lt;img src=x&gt;.flac", "a&amp;b"));
        for md in ["[[a.webm]]", "![[a.webm#t=3]]", "![](https://x.test/a.mp3)", "![[a.mp4]]", "![[.webm]]"] {
            assert!(!r(md).contains("audio-embed"), "{md}: {}", r(md));
        }
        assert!(r("![[pic.png]]").contains("<img class=\"vimg\""));
        assert!(is_audio_target("x.WAV") && is_audio_target("r.3gp") && !is_audio_target("x.webm.md"));
    }

    #[test]
    fn drop_handles_multi_file_empty_and_noteless_drops() {
        let (root, srcd) = drop_vault("drop-multi");
        let p: Vec<PathBuf> = ["a.png", "b.jpg", "c.gif"].iter().map(|n| src_file(&srcd, n, format!("PNG-{n}").as_bytes())).collect();
        let mut all = p.clone();
        all.insert(2, src_file(&srcd, "nope.exe", b"MZ"));       // mixed drop
        let a = attach_drop(&root, "Note", &all).unwrap();
        assert_eq!(a.text, "![[a.png]]\n![[b.jpg]]\n![[c.gif]]", "one link per line, drop order");
        assert_eq!(a.copied, vec!["a.png", "b.jpg", "c.gif"]);
        assert_eq!(a.refused.len(), 1, "the refusal is REPORTED, the rest still attach");
        for n in ["a.png", "b.jpg", "c.gif"] {
            assert_eq!(fs::read(root.join(n)).unwrap(), format!("PNG-{n}").into_bytes());
        }
        assert_eq!(attach_drop(&root, "Note", &[]), Err(DropErr::Empty));
        assert_eq!(attach_drop(&root, "", &p).unwrap_err(), DropErr::NoNote);
        assert_eq!(attach_drop(&root, "../outside", &p).unwrap_err(), DropErr::NoNote);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&srcd);
    }

    /// R31.8 / R29.10: a browser drag delivers a URL, not a file. Refused —
    /// and the refusal SAYS "remote images are disabled" instead of reusing
    /// R29.4's "could not be found", which is an error that misdescribes its
    /// own cause.
    #[test]
    fn drop_refuses_a_remote_drag_with_an_honest_reason() {
        let (root, srcd) = drop_vault("drop-remote");
        let urls = ["https://evil.test/cat.png", "http://evil.test/cat.png", "data:image/png;base64,AAAA"];
        for u in urls {
            let a = attach_drop(&root, "Note", &[PathBuf::from(u)]).unwrap();
            assert_eq!(a.text, "");
            assert_eq!(a.refused, vec!["remote images are disabled".to_string()], "{u}");
            assert!(!a.refused[0].contains("could not be found"), "{u}: the R29.4 wording misdescribes a remote drag");
        }
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&srcd);
    }

    /// R29.11 for the drop path: a file copied but not INDEXED is invisible to
    /// both renderers, so `Index::add_image` must produce exactly what a fresh
    /// walk would (sorted, deduped) — otherwise the link paints [xi:1/0/1].
    #[test]
    fn dropped_images_enter_the_index_like_a_fresh_walk() {
        let (root, srcd) = drop_vault("drop-index");
        let mut ix = Index::build(&root);
        assert_eq!(ix.images(), Vec::<String>::new().as_slice());
        let a = attach_drop(&root, "Note", &[src_file(&srcd, "zed.png", b"\x89PNGz"), src_file(&srcd, "abe.png", b"\x89PNGa")]).unwrap();
        for r in &a.copied {
            ix.add_image(r);
            ix.add_image(r); // idempotent: a double drop must not double the list
        }
        assert_eq!(ix.images(), ["abe.png", "zed.png"], "sorted, deduped");
        assert_eq!(ix.images(), Index::build(&root).images(), "== a fresh walk");
        // and the resolver the renderers use finds it
        assert!(image_html(ix.images(), "zed.png", "").contains(&custom_scheme_url(IMG_SCHEME, "zed.png")));
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&srcd);
    }

    /// R31.1 THE WIRING IS A STRING, and a string drifts. Rust emits
    /// DROP_EVENT from the window's drop transport (xdnd.rs since #51); ui/main.js
    /// listens for that exact name and calls `attach_files`. Rename either end and
    /// the feature dies in total silence — the build is still green, the tests are
    /// still green, and a drop simply does nothing. Nothing else in this repo
    /// would notice, because ui/ is not a cargo input (docs/features.md trap).
    ///
    /// It also pins the transport as a PASS-THROUGH, which is the structural
    /// claim the whole design rests on: the unit tests reach the behaviour
    /// (`attach_drop`, `xdnd::claim`) directly, and the transport is the gate
    /// phases' (osdrop, droplink), so no file I/O or policy may live in it.
    /// And #51: Tauri's own handler must stay OFF (it swallowed every link drag),
    /// so WindowEvent::DragDrop is not handled at all any more.
    #[test]
    fn the_drop_handler_is_a_pass_through_and_the_ui_listens_for_the_same_name() {
        let src = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs")).unwrap();
        let xd = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/xdnd.rs")).unwrap();
        let ui = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../ui/main.js")).unwrap();
        let lines: Vec<&str> = src.lines().collect();
        let i = lines.iter().position(|l| l.contains("fn page_window(")).expect("no app window builder");
        let j = i + lines[i..].iter().position(|l| l == &"}").expect("unterminated page_window");
        let pw = &lines[i..=j];
        assert!(pw.iter().any(|l| l.contains(".disable_drag_drop_handler()")), "#51: Tauri's drop handler must be off for the app window");
        assert!(pw.iter().any(|l| l.contains("xdnd::attach(&w)")), "the app window must get the xdnd transport");
        let i = lines.iter().position(|l| l.contains(".on_window_event(")).expect("no window event handler");
        let j = i + lines[i..].iter().position(|l| l.trim() == "})").expect("unterminated handler");
        assert!(!lines[i..=j].iter().any(|l| l.contains("DragDrop")), "#51: a WindowEvent::DragDrop handler is dead code (Tauri's handler is off)");
        let code: Vec<&str> = xd.split("#[cfg(test)]").next().unwrap().lines().filter(|l| !l.trim_start().starts_with("//")).collect();
        assert!(code.iter().any(|l| l.contains("emit(crate::DROP_EVENT")), "the transport must forward under the shared name");
        for forbidden in ["fs::", "File::", "copy(", "canonicalize", "invoke"] {
            assert!(!code.iter().any(|l| l.contains(forbidden)), "policy or I/O ({forbidden}) leaked into the drop transport");
        }
        assert_eq!(DROP_EVENT, "drop-files");
        assert!(ui.contains(&format!("listen(\"{DROP_EVENT}\"")), "ui/main.js must listen for the name Rust emits");
        assert!(ui.contains("inv(\"attach_files\""), "the UI reaches attach_drop through the attach_files command");
        assert!(ui.contains("function attachDrop("), "the UI half of the drop has a name to grep for");
    }

    // ---------- R33 frameless window ----------
    /// #444: maximized / fullscreen refuse every RESIZE direction, never a move; a
    /// restored window refuses nothing.
    #[test]
    fn a_maximized_or_fullscreen_window_refuses_resize_not_move() {
        for d in ["n", "s", "e", "w", "ne", "nw", "se", "sw"] {
            assert!(resize_blocked(d, true, false), "maximized must refuse {d}");
            assert!(resize_blocked(d, false, true), "fullscreen must refuse {d}");
            assert!(!resize_blocked(d, false, false), "restored must allow {d}");
        }
        for (m, f) in [(true, false), (false, true), (true, true), (false, false)] {
            assert!(!resize_blocked("move", m, f), "a move is never refused (max={m} full={f})");
        }
    }

    /// The gesture math is the whole resize/move behaviour, and it is pure:
    /// anchor rect + cursor delta -> new outer rect. Every edge and corner is
    /// here because "resizable from every edge and corner" is the acceptance
    /// criterion an undecorated window is most likely to quietly lose.
    #[test]
    fn a_gesture_moves_only_the_edges_it_grabbed() {
        let r = (100.0, 50.0, 1000.0, 700.0);
        assert_eq!(gesture_rect("move", r, 30.0, -20.0), Some((130.0, 30.0, 1000.0, 700.0)), "move: position only");
        assert_eq!(gesture_rect("e", r, 40.0, 999.0), Some((100.0, 50.0, 1040.0, 700.0)), "east: width only, dy ignored");
        assert_eq!(gesture_rect("w", r, -60.0, 0.0), Some((40.0, 50.0, 1060.0, 700.0)), "west: x AND width (the east edge holds)");
        assert_eq!(gesture_rect("s", r, 999.0, 30.0), Some((100.0, 50.0, 1000.0, 730.0)), "south: height only, dx ignored");
        assert_eq!(gesture_rect("n", r, 0.0, -25.0), Some((100.0, 25.0, 1000.0, 725.0)), "north: y AND height (the south edge holds)");
        assert_eq!(gesture_rect("se", r, 10.0, 20.0), Some((100.0, 50.0, 1010.0, 720.0)), "SE corner");
        assert_eq!(gesture_rect("sw", r, -10.0, 20.0), Some((90.0, 50.0, 1010.0, 720.0)), "SW corner");
        assert_eq!(gesture_rect("ne", r, 10.0, -20.0), Some((100.0, 30.0, 1010.0, 720.0)), "NE corner");
        assert_eq!(gesture_rect("nw", r, -10.0, -20.0), Some((90.0, 30.0, 1010.0, 720.0)), "NW corner");
    }

    /// The clamp must PIN the dragged edge, not keep walking: dragging the west
    /// edge far to the right is the classic "the window slides away instead of
    /// refusing to shrink" bug. The opposite edge is the invariant.
    #[test]
    fn the_minimum_pins_the_dragged_edge_and_holds_the_opposite_one() {
        let r = (100.0, 50.0, 1000.0, 700.0);
        let (x, y, w, h) = gesture_rect("nw", r, 5000.0, 5000.0).unwrap();
        assert_eq!((w, h), (WIN_MIN_W, WIN_MIN_H), "clamped to the R22 floor");
        assert_eq!(x + w, 1100.0, "the east edge never moved");
        assert_eq!(y + h, 750.0, "the south edge never moved");
        let c = gesture_rect("se", r, -5000.0, -5000.0).unwrap();
        assert_eq!(c, (100.0, 50.0, WIN_MIN_W, WIN_MIN_H), "an SE clamp leaves the origin alone");
    }

    /// macOS and Windows hand EVERY press to the system (Snap, Snap Layouts, drag-to-top
    /// maximise on Windows), whatever the Linux probe's defaults would pick there;
    /// Linux keeps exactly the measured path.
    #[test]
    fn macos_and_windows_hand_every_drag_to_the_system() {
        for measured in ["none", "wm", "wayland"] {
            let want = if cfg!(any(target_os = "macos", windows)) { "wm" } else { measured };
            assert_eq!(drag_path_here(measured), want, "measured {measured}");
        }
    }

    /// R33.6b THE PATH CHOICE, as a pure function so it is testable without a
    /// display: a probe needs a live GdkDisplay, a table of cases does not.
    /// Each row is one of the environments docs/recon-hdrdrag measured.
    #[test]
    fn the_drag_path_is_chosen_from_the_session_not_the_platform() {
        // E3, every Xvfb gate rig: no WM advertises the move protocol, so the
        // app's own geometry is the ONLY thing that can move the window. This is
        // the row that keeps phase panedrag passing for the reason it passes today
        // — and it holds whatever the empirical probe would say, which is the belt
        // on the braces: a wrong verdict cannot take the gate off its path.
        assert_eq!(drag_path(true, false, None), "none", "X11 with no WM: keep the anchor+delta path");
        assert_eq!(drag_path(true, false, Some(false)), "none", "no WM to hand to, whatever was measured");
        // E1, X11 + openbox: a WM offering _NET_WM_MOVERESIZE, and MEASURED to let
        // the window position itself exactly. Handing over there regresses it —
        // five consecutive handover drags went MOVED,DEAD,MOVED,DEAD,MOVED — so a
        // WM that merely EXISTS is not a reason to hand the press over.
        assert_eq!(drag_path(true, true, None), "none", "a WM exists, but nothing says our geometry fails");
        assert_eq!(drag_path(true, true, Some(true)), "none", "measured: the window moved when asked");
        // E2, the operator's bug: the request was issued and the window did not
        // move. Someone else owns the position — hand the press to them.
        assert_eq!(drag_path(true, true, Some(false)), "wm", "measured: client positioning is ignored");
        // Native Wayland: a client cannot position itself at all, whatever else is
        // advertised — there is no X11 root window to advertise it on.
        assert_eq!(drag_path(false, false, None), "wayland", "Wayland: only the compositor may move a toplevel");
        assert_eq!(drag_path(false, true, Some(true)), "wayland", "Wayland stays Wayland");
    }

    /// An unknown direction is an ERROR, never a silent no-op: win_gesture turns
    /// None into a rejected IPC call, so a renamed handle shows up as a broken
    /// gesture in the log instead of as a window that mysteriously will not move.
    #[test]
    fn an_unknown_gesture_direction_is_rejected() {
        let r = (0.0, 0.0, 800.0, 600.0);
        for bad in ["", "N", "en", "nn", "ns", "ew", "north", "resize", "moveto"] {
            assert_eq!(gesture_rect(bad, r, 10.0, 10.0), None, "{bad:?} must not be accepted as a direction");
        }
    }

    /// R33 THE CONFIG IS THE FEATURE, and on a display with no window manager it
    /// is the only thing that can prove it: without a WM every window renders
    /// undecorated, so no screenshot can tell `decorations: false` from the
    /// default. This pins the config, and the strip that has to replace the frame
    /// it removes — the DOM ids and the command names that move, resize, minimise
    /// and close the window. Delete any one of them and the window becomes
    /// unmovable or unclosable, which outranks every fidelity argument.
    #[test]
    fn the_window_is_undecorated_and_the_ui_replaces_every_affordance() {
        let conf = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tauri.conf.json")).unwrap();
        let v: serde_json::Value = serde_json::from_str(&conf).unwrap();
        assert_eq!(v["app"]["windows"][0]["decorations"], serde_json::json!(false), "R33: the window must ship undecorated");
        let html = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../ui/index.html")).unwrap();
        let js = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../ui/main.js")).unwrap();
        let src = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs")).unwrap();
        for id in ["wframe", "wf-min", "wf-max", "wf-close", "wrz"] {
            assert!(html.contains(&format!("id=\"{id}\"")), "ui/index.html lost #{id}");
        }
        for cmd in ["win_rect", "win_gesture", "win_move_proto", "win_drag_start", "win_minimize", "win_toggle_max", "win_close"] {
            assert!(js.contains(&format!("inv(\"{cmd}\"")), "ui/main.js no longer calls {cmd}");
            assert!(src.contains(&format!("fn {cmd}(")), "{cmd} is called by the UI but not implemented");
        }
        // all eight resize handles, or the undecorated window has lost an edge
        for d in ["n", "s", "e", "w", "ne", "nw", "se", "sw"] {
            assert!(html.contains(&format!("data-d=\"{d}\"")), "no resize handle for {d}");
        }
        // R33.9: the controls must be operable by KEYBOARD, not mouse only. Three
        // independent pieces, and losing any one of them makes the strip mouse-only:
        // real <button>s (Enter/Space activate them), a chord that REACHES the strip
        // from wherever focus is, and a focus ring so the user can see where they are.
        for id in ["wf-min", "wf-max", "wf-close"] {
            assert!(
                html.contains(&format!("<button id=\"{id}\"")),
                "#{id} is no longer a <button> — Enter/Space would stop activating it (R33.9)"
            );
            assert!(html.contains("aria-label"), "the window controls lost their aria-labels");
        }
        assert!(
            js.contains("ev.altKey") && js.contains("\"Spacebar\""),
            "ui/main.js lost the Alt+Space handler that focuses the frame strip — the controls would be mouse-only (R33.9)"
        );
        // and the SECOND chord, which is the one that survives a real desktop: openbox
        // (and most WMs) GRAB Alt+Space for their own client menu, so on a managed
        // display that chord never reaches the app. Losing F10 would make the strip
        // keyboard-operable only on a WM-less rig like our smoke display — i.e. green
        // here and mouse-only for the user (R33.9).
        assert!(
            js.contains("\"F10\""),
            "ui/main.js lost the F10 chord — Alt+Space alone is grabbed by the window manager, so the strip would be unreachable by keyboard on a real desktop (R33.9)"
        );
        assert!(
            js.contains("ArrowRight") && js.contains("#wframe button"),
            "ui/main.js lost the arrow-key roving focus between the window controls (R33.9)"
        );
        let css = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../ui/style.css")).unwrap();
        assert!(
            css.contains("#wframe button:focus"),
            "ui/style.css lost the focus ring on the window controls: keyboard focus nobody can see is not operable (R33.9)"
        );
    }

    // ---------- tabclose: the instrumentation cannot drift ----------
    /// The operator's report was "it randomly closes", and the reason that
    /// could not be answered is that a removed tab left NO record. The fix for
    /// that is only as good as its weakest call site: one path that removes a
    /// tab without naming a cause rebuilds the blind spot exactly, and it does
    /// so silently, because a missing log line looks like a quiet run.
    ///
    /// So this test pins the structure, not the behaviour:
    ///   1. the five causes are the SAME five in both languages, in the same
    ///      order (Rust `TAB_REMOVAL_CAUSES` <-> JS `TAB_CAUSES`). ui/ is not a
    ///      cargo input, so nothing else would notice them diverging;
    ///   2. each of the four removal functions records one — the body of
    ///      `closeTab`, `dropTab`, `collapseGroup` and `enterVault` contains a
    ///      `tabGone(` call;
    ///   3. a tab only ever leaves a group through `g.tabs.splice(`, and every
    ///      occurrence of that splice is inside `closeTab` or `dropTab`. A new
    ///      fifth remover would fail here instead of in a bug report.
    #[test]
    fn tabclose_every_removal_path_names_a_cause() {
        let ui = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../ui/main.js")).unwrap();

        // 1. the closed set, both sides, same order.
        let js_line = ui
            .lines()
            .find(|l| l.trim_start().starts_with("const TAB_CAUSES"))
            .expect("ui/main.js lost the TAB_CAUSES list — the causes are no longer a closed set");
        let js_causes: Vec<String> = js_line
            .split('"')
            .skip(1)
            .step_by(2)
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            js_causes,
            TAB_REMOVAL_CAUSES.to_vec(),
            "the JS and Rust cause lists have drifted: JS says {js_causes:?}, Rust says {TAB_REMOVAL_CAUSES:?} — a cause the backend rejects makes the log line disappear at the moment it matters"
        );

        // 2. every removal function records one. The body is taken from the
        //    function header to the next top-level `\n}` so a call in a
        //    NEIGHBOURING function cannot satisfy the assertion.
        let body_of = |header: &str| -> String {
            let at = ui
                .find(header)
                .unwrap_or_else(|| panic!("ui/main.js no longer contains `{header}`"));
            let rest = &ui[at..];
            let end = rest.find("\n}").unwrap_or(rest.len());
            rest[..end].to_string()
        };
        for header in [
            "async function closeTab(",
            "async function dropTab(",
            "async function collapseGroup(",
        ] {
            assert!(
                body_of(header).contains("tabGone("),
                "`{header}` removes tabs without recording a cause — that is the blind spot this instrumentation exists to close"
            );
        }
        // vaultbleed: enterVault used to throw a whole layout away (session-replace).
        // One vault per process now: it runs once and refuses a second entry, so it
        // removes no tab and there is no fifth cause to record.
        let ev = body_of("async function enterVault(");
        assert!(ev.contains("if (state) throw"), "enterVault must refuse a second entry (one vault per process)");
        assert!(!ev.contains("tabGone("), "enterVault removes no tab any more");

        // 3. and nothing else takes a tab out of a group. THREE splices, each
        //    accounted for by name: two destroy the tab (closeTab, dropTab)
        //    and one MOVES it to another group (tabDragStart) — the moved tab
        //    still exists, so it is not a removal cause, but the pane it left
        //    may collapse, and that collapse passes its own `via`.
        let splices = ui.matches("g.tabs.splice(").count();
        assert_eq!(
            splices, 3,
            "ui/main.js has {splices} `g.tabs.splice(` sites, not the 3 (closeTab, dropTab, tabDragStart) this test knows how to account for — a new one must name a cause before it ships"
        );
        for header in ["async function closeTab(", "async function dropTab("] {
            assert!(
                body_of(header).contains("g.tabs.splice("),
                "`{header}` no longer splices the tab out — the splice census above is measuring the wrong functions"
            );
        }
        let drag = body_of("function tabDragStart(");
        assert!(
            drag.contains("g.tabs.splice("),
            "the third splice is no longer the drag — re-derive the census above"
        );
        for via in ["\"tabdrag-strip\"", "\"tabdrag-edge\""] {
            assert!(
                drag.contains(&format!("collapseGroup(g, {via})")),
                "a drag that empties its source pane must say which drag did it ({via}) — 'the pane vanished' with no via is the report we could not answer"
            );
        }
    }

    /// The backend half: an unknown cause is an ERROR, never a shrug. A
    /// pass-through would log `cause=whatever` and read as evidence, which is
    /// worse than no line at all — the census would agree with a caller that
    /// invented its own vocabulary.
    #[test]
    fn tabclose_an_unknown_cause_is_rejected() {
        let ok = tab_removed(
            "external-delete".into(),
            "ZZ-Note".into(),
            true,
            false,
            true,   // preserved: the watcher path parks the bytes it may not write back
            "onVaultChanged#1".into(),
            1,
            0,
            1,
        );
        assert!(ok.is_ok(), "a legitimate cause must be accepted: {ok:?}");
        let bad = tab_removed(
            "mystery".into(),
            "ZZ-Note".into(),
            true,
            false,
            false,
            "?".into(),
            2,
            0,
            1,
        );
        assert!(
            bad.is_err(),
            "an unknown cause must be an error — 'something else removed it' is the diagnosis that was missing"
        );
        assert!(
            bad.unwrap_err().contains("mystery"),
            "the rejection must name the cause it refused, or the log cannot identify the bad caller"
        );
    }
}
/// vaultbleed item 7 — the [vbl:] census (ui/main.js vblTok) is a test-only
/// instrument, OFF unless OPENSIDIAN_VBPROBE=1 (same contract as nob_probe).
/// Returns None when off. When OPENSIDIAN_VBPROBE_PEEK=<dir> is set, it also
/// tries to list <dir> from THIS process and reports the errno (0 = readable)
/// — the phase points each window at the OTHER vault, so under
/// OPENSIDIAN_LANDLOCK=1 a confined window must answer 13 (EACCES).
#[tauri::command]
fn vb_probe() -> Option<String> {
    if std::env::var("OPENSIDIAN_VBPROBE").as_deref() != Ok("1") {
        return None;
    }
    let Some(dir) = std::env::var_os("OPENSIDIAN_VBPROBE_PEEK").filter(|d| !d.is_empty()) else {
        return Some("-".into());
    };
    let dir = std::path::PathBuf::from(dir);
    // vsfix: a directory read on the UI's census path; timed like list_dirs
    let errno = span_timed!("vb_probe", match std::fs::read_dir(&dir) {
        Ok(_) => 0,
        Err(e) => e.raw_os_error().unwrap_or(-1),
    });
    eprintln!(
        "[vbprobe] pid={} read_dir {}: errno {}{}",
        std::process::id(),
        dir.display(),
        errno,
        if errno == 13 { " (EACCES)" } else { "" }
    );
    Some(errno.to_string())
}
/// the reference-name goal, criterion 3 — the [nob:] user-facing-string census
/// (ui/main.js nobTok) is a test-only instrument, OFF unless
/// OPENSIDIAN_NOBPROBE=1. Same reason as type_probe: with it off no census
/// string changes and a shipped build never walks its DOM for the word.
#[tauri::command]
fn nob_probe() -> bool {
    std::env::var("OPENSIDIAN_NOBPROBE").as_deref() == Ok("1")
}
/// startscr — the [psg:] opening-screen geometry census (ui/main.js psgTok) is
/// a test-only instrument, OFF unless OPENSIDIAN_PSGPROBE=1 (same contract as
/// nob_probe): with it off the boot picker keeps its bare "opensidian" title.
#[tauri::command]
fn psg_probe() -> bool {
    std::env::var("OPENSIDIAN_PSGPROBE").as_deref() == Ok("1")
}

/// #293 (audit F-7): no bind without the fail-closed decision — SOURCE SHAPE, since the
/// refusal itself (a kernel that cannot enforce) is not reachable from a unit test
#[cfg(test)]
mod ll293_tests {
    /// main.rs without its #[cfg(test)] modules: what ships
    fn prod_src() -> String {
        let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/main.rs")).unwrap();
        let mut out = String::new();
        let mut rest = src.as_str();
        while let Some(i) = rest.find("#[cfg(test)]\nmod ") {
            let eol = i + rest[i + 13..].find('\n').expect("line end") + 13;
            if !rest[i..eol].ends_with('{') {
                // `mod x;` — a file module, nothing inline to cut
                out.push_str(&rest[..eol]);
                rest = &rest[eol..];
                continue;
            }
            out.push_str(&rest[..i]);
            let end = rest[i..].find("\n}\n").expect("test module end");
            rest = &rest[i + end + 3..];
        }
        out.push_str(rest);
        out
    }

    fn body<'a>(src: &'a str, sig: &str) -> &'a str {
        let i = src.find(sig).unwrap_or_else(|| panic!("{sig}"));
        &src[i..i + src[i..].find("\n}\n").expect("end")]
    }

    const DECIDE: &str = "sandbox::boot_may_bind(sandbox::landlock_enabled(), sandbox::outcome())";

    #[test]
    fn ll293_main_consults_the_decision_between_enforce_and_the_boot_bind() {
        let src = prod_src();
        let m = body(&src, "\nfn main() {");
        let enforce = m.find("sandbox::record(sandbox::enforce(p))").expect("enforce's answer is recorded");
        let decide = m.find(DECIDE).expect("main consults boot_may_bind");
        let refuse = m.find("sandbox::refuse_and_exit(&why, p)").expect("a refusal exits");
        let bind = m.find("bind_vault_boot_after(&vault, p, &vaultlock::env_lock_dir(), restart)").expect("boot bind");
        assert!(enforce < decide && decide < refuse && refuse < bind, "enforce -> decide -> refuse -> bind");
        assert_eq!(m.matches("bind_vault_boot_after(").count(), 1, "one boot bind");
        assert_eq!(m.matches("sandbox::enforce(").count(), 1, "one enforce, its answer recorded");
    }

    #[test]
    fn ll293_every_bind_goes_through_claim_vault_which_decides_first() {
        let src = prod_src();
        let c = body(&src, "\nfn claim_vault(");
        let decide = c.find(DECIDE).expect("claim_vault consults boot_may_bind");
        for later in ["vaultlock::acquire_in(", "v.root.set(", "builtins::seed_and_record(", "ensure_app_json("] {
            assert!(decide < c.find(later).unwrap_or_else(|| panic!("{later}")), "{later} before the sandbox decision");
        }
        let first = c.lines().skip(2).map(str::trim).find(|t| !t.is_empty() && !t.starts_with("//")).expect("a statement");
        assert!(first.starts_with("if let sandbox::BootBind::Refuse(why) = sandbox::boot_may_bind("), "the decision is the first statement: {first}");
        // the root is assigned in claim_vault only, and claim_vault is called by the two binders only
        assert_eq!(src.matches(".root.set(").count(), 1, "one place assigns a vault root");
        assert_eq!(src.matches("claim_vault(").count(), 3, "definition + bind_vault_locked + bind_vault_boot");
        assert!(body(&src, "\nfn bind_vault_locked(").contains("claim_vault(v, p, lock_dir)?;"));
        assert!(body(&src, "\nfn bind_vault_boot(").contains("claim_vault(v, p, lock_dir)?;"));
        // and nothing else in main.rs consults or skips it
        assert_eq!(src.matches("boot_may_bind(").count(), 2, "main() and claim_vault");
        for f in ["sandbox.rs", "spawn.rs", "spawner.rs", "security.rs"] {
            let s = std::fs::read_to_string(format!("{}/src/{f}", env!("CARGO_MANIFEST_DIR"))).unwrap();
            assert!(!s.contains(".root.set("), "{f} assigns a vault root");
        }
    }

    #[test]
    fn ll293_security_get_reports_the_sandbox_state() {
        let src = prod_src();
        assert!(body(&src, "\nfn security_get(").contains("r[\"sandbox\"] = sandbox::state_json();"));
    }
}

/* vaultbleed (operator 2026-10-03, SEVERE): "i see tags from another vault in
   my sidebar that has been opened before". These tests land a vault switch at
   the exact instant a root+index critical path is between "I read the root"
   and "I hold the index" (vault_hook), and assert the one invariant the bug
   breaks: the in-memory index of the vault that is OPEN equals that vault's
   disk — nothing that exists only in the other vault, in tag_counts, in the
   note list, or in search. */
#[cfg(test)]
mod vaultbleed_tests {
    use super::*;
    use std::sync::Arc;

    fn mk(tag: &str, files: &[(&str, &str)]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("opensidian-vb-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        for (n, c) in files {
            fs::write(root.join(format!("{n}.md")), c).unwrap();
        }
        root
    }
    fn vault_at(p: &Path) -> Arc<Vault> {
        let v = Arc::new(Vault { root: OnceLock::new(), index: Arc::new(Mutex::new(Index::default())), lock: OnceLock::new(), seed: Arc::new(Mutex::new(None)) });
        bind_vault(&v, p).unwrap();
        v
    }
    fn set_hook(f: impl FnMut(&'static str) + 'static) {
        VAULT_HOOK.with(|h| *h.borrow_mut() = Some(Box::new(f)));
    }
    fn clear_hook() {
        VAULT_HOOK.with(|h| *h.borrow_mut() = None);
    }
    /// TRY to re-root to `to` the FIRST time the path reaches `at` — exactly
    /// where c7479c7's open_vault swapped root+index under the watcher. Every
    /// attempt's result is pushed to `log`; set-once must make each one Err.
    fn try_switch_once_at(v: &Arc<Vault>, at: &'static str, to: &Path, log: &std::rc::Rc<std::cell::RefCell<Vec<Result<(), String>>>>) {
        let (v, to, log) = (v.clone(), to.to_path_buf(), log.clone());
        let mut fired = false;
        set_hook(move |p| {
            if p == at && !fired {
                fired = true;
                log.borrow_mut().push(bind_vault(&v, &to));
            }
        });
    }
    /// the invariant: open vault's index == its disk, and none of `foreign`
    /// (tags / note names / a search word that exist ONLY in the other vault)
    /// is visible through tag_counts, the note list or search.
    fn assert_clean(v: &Vault, want_root: &Path, foreign_tag: &str, foreign_notes: &[&str], ctx: &str) {
        let root = cur_vault(v).expect("a vault is open");
        assert_eq!(root, want_root, "{ctx}: wrong vault open");
        let ix = v.index.lock().unwrap();
        let disk = Index::build(&root);
        let tc = ix.tag_counts();
        assert!(!tc.contains_key(foreign_tag), "{ctx}: tag_counts of {} carries #{foreign_tag}: {tc:?}", root.display());
        for n in foreign_notes {
            assert!(!ix.names().iter().any(|x| x == n), "{ctx}: note list of {} carries {n}: {:?}", root.display(), ix.names());
        }
        let hits = search_docs(ix.docs(), foreign_tag);
        assert!(hits.is_empty(), "{ctx}: search '{foreign_tag}' in {} hit {:?}", root.display(), hits.iter().map(|h| &h.note).collect::<Vec<_>>());
        assert_eq!(ix.names(), disk.names(), "{ctx}: note list != disk");
        assert_eq!(tc, disk.tag_counts(), "{ctx}: tag_counts != disk");
    }

    /* set-once, the type-level guarantee: a second bind is Err and changes
       neither the root nor the index. */
    #[test]
    fn vaultbleed_root_is_set_once_second_bind_is_err() {
        let a = mk("so-a", &[("onlyA-note", "seed #onlyA\n")]);
        let b = mk("so-b", &[("onlyB-note", "seed #onlyB\n")]);
        let v = vault_at(&a);
        let e = bind_vault(&v, &b).expect_err("second bind must be Err");
        assert!(e.contains("already has a vault open"), "{e}");
        assert!(bind_vault(&v, &a).is_err(), "re-binding the SAME vault is Err too");
        assert_clean(&v, &a, "onlyB", &["onlyB-note"], "after refused bind");
        let _ = (fs::remove_dir_all(&a), fs::remove_dir_all(&b));
    }

    /* census C4: a fresh vault gets `.obsidian/app.json` = `{}`; an existing
       one (or a symlink in its place) is never rewritten or followed. */
    #[cfg(unix)]
    #[test]
    fn vault_init_creates_app_json_only_when_absent() {
        let a = mk("appjson-fresh", &[("n", "x\n")]);
        assert!(!a.join(".obsidian").exists());
        ensure_app_json(&a);
        assert_eq!(fs::read_to_string(a.join(".obsidian/app.json")).unwrap(), "{}");
        let b = mk("appjson-kept", &[("n", "x\n")]);
        fs::create_dir_all(b.join(".obsidian")).unwrap();
        fs::write(b.join(".obsidian/app.json"), "{\"strictLineBreaks\":true}").unwrap();
        ensure_app_json(&b);
        assert_eq!(fs::read_to_string(b.join(".obsidian/app.json")).unwrap(), "{\"strictLineBreaks\":true}");
        let c = mk("appjson-link", &[("n", "x\n")]);
        let outside = c.with_extension("outside.json");
        fs::create_dir_all(c.join(".obsidian")).unwrap();
        std::os::unix::fs::symlink(&outside, c.join(".obsidian/app.json")).unwrap();
        ensure_app_json(&c);
        assert!(!outside.exists(), "a dangling app.json symlink is not written through");
        let _ = (fs::remove_dir_all(&a), fs::remove_dir_all(&b), fs::remove_dir_all(&c));
    }

    #[test]
    fn vaultbleed_second_backend_on_an_open_vault_is_refused() {
        // B: two Vaults (= two processes' backends) on ONE directory. The
        // second bind is refused by the flock BEFORE it claims a root or builds
        // an index; a second spelling of the path keys the same lock.
        let a = mk("dup-a", &[("onlyA-note", "seed #onlyA\n")]);
        let locks = std::env::temp_dir().join(format!("opensidian-vb-locks-{}", std::process::id()));
        let v1 = Vault { root: OnceLock::new(), index: Arc::new(Mutex::new(Index::default())), lock: OnceLock::new(), seed: Arc::new(Mutex::new(None)) };
        bind_vault_locked(&v1, &a, &locks).expect("first backend binds");
        let v2 = Vault { root: OnceLock::new(), index: Arc::new(Mutex::new(Index::default())), lock: OnceLock::new(), seed: Arc::new(Mutex::new(None)) };
        let alias = a.join("..").join(a.file_name().unwrap());
        match bind_vault_locked(&v2, &alias, &locks) {
            Err(BindErr::Lock(vaultlock::LockErr::Busy(_))) => {}
            other => panic!("second backend on an open vault must be Busy, got {other:?}"),
        }
        assert!(cur_vault(&v2).is_none(), "refused bind claims no root");
        assert!(cur_notes(&v2).is_empty(), "refused bind builds no index");
        drop(v1); // the first window exits
        // RETRY THE BIND ITSELF, same 3 s / 25 ms budget as acquire_eventually.
        // The old probe-then-bind lost a race (gate rg-1791056354, bd724f7):
        // a sibling test forking while the PROBE held its flock gives the child
        // a copy of that open file description until its exec closes it
        // (CLOEXEC), so the bind right after the probe's drop read Busy. A
        // refused bind claims nothing (asserted above), so retrying is clean.
        let t0 = std::time::Instant::now();
        loop {
            match bind_vault_locked(&v2, &alias, &locks) {
                Err(BindErr::Lock(vaultlock::LockErr::Busy(_))) if t0.elapsed().as_secs() < 3 => {
                    std::thread::sleep(std::time::Duration::from_millis(25))
                }
                r => {
                    r.expect("free once the holder is gone");
                    break;
                }
            }
        }
        assert!(cur_vault(&v2).is_some(), "the second backend owns the vault once the first is gone");
        let _ = (fs::remove_dir_all(&a), fs::remove_dir_all(&locks));
    }

    #[test]
    fn boot_bind_builds_the_index_off_the_main_thread_with_the_same_answers() {
        // issue #106: bind_vault_boot hands the walk + index to a worker that
        // holds the index and seed locks before the bind returns, so a reader
        // right after it blocks until the build is in — never an empty or
        // partial index — and gets exactly what the synchronous bind builds.
        // 600 notes: above read_parse_all's 256-note threshold (parallel path).
        let files: Vec<(String, String)> = (0..600)
            .map(|i| (format!("n{i:03}"), format!("# n{i:03}\nsee [[n{:03}]] #t{}\n", (i + 1) % 600, i % 7)))
            .collect();
        let refs: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let a = mk("boot-a", &refs);
        let locks = std::env::temp_dir().join(format!("opensidian-vb-bootlocks-{}", std::process::id()));
        let sync = Vault { root: OnceLock::new(), index: Arc::new(Mutex::new(Index::default())), lock: OnceLock::new(), seed: Arc::new(Mutex::new(None)) };
        bind_vault_locked(&sync, &a, &locks).expect("sync bind");
        let want_notes = cur_notes(&sync);
        let want_bl = sync.index.lock().unwrap().backlinks("n005");
        let want_seed = sync.seed.lock().unwrap().clone().expect("sync seed");
        drop(sync); // free the vault's flock for the boot bind
        let boot = Vault { root: OnceLock::new(), index: Arc::new(Mutex::new(Index::default())), lock: OnceLock::new(), seed: Arc::new(Mutex::new(None)) };
        let t0 = std::time::Instant::now();
        loop {
            match bind_vault_boot(&boot, &a, &locks) {
                Err(BindErr::Lock(vaultlock::LockErr::Busy(_))) if t0.elapsed().as_secs() < 3 => {
                    std::thread::sleep(std::time::Duration::from_millis(25))
                }
                r => {
                    r.expect("boot bind");
                    break;
                }
            }
        }
        assert_eq!(cur_vault(&boot).as_deref(), Some(a.as_path()), "the root is claimed synchronously");
        assert_eq!(want_notes.len(), 600);
        assert_eq!(cur_notes(&boot), want_notes, "the first reader sees the whole index");
        assert_eq!(boot.index.lock().unwrap().backlinks("n005"), want_bl);
        assert_eq!(boot.seed.lock().unwrap().clone().expect("boot seed"), want_seed, "the watcher baseline is set too");
        // the claim stays synchronous: a second backend is still refused at bind time
        let other = Vault { root: OnceLock::new(), index: Arc::new(Mutex::new(Index::default())), lock: OnceLock::new(), seed: Arc::new(Mutex::new(None)) };
        match bind_vault_boot(&other, &a, &locks) {
            Err(BindErr::Lock(vaultlock::LockErr::Busy(_))) => {}
            r => panic!("second boot bind on an open vault must be Busy, got {r:?}"),
        }
        assert!(cur_vault(&other).is_none());
        drop(boot);
        let _ = (fs::remove_dir_all(&a), fs::remove_dir_all(&locks));
    }

    /* THE OPERATOR'S REPORT, the race c7479c7 lost (red on 2d05542, see
       progress.md): 20 rounds, A modified + an A-only note added each round,
       and a switch to B attempted between the watcher's walk of A and its
       index lock. Now every attempt is refused, and both the tick and a
       steady tick after it leave A's index == A's disk with nothing of B. */
    #[test]
    fn vaultbleed_watcher_tick_never_reconciles_the_old_vault_into_the_new() {
        let a = mk("wa", &[("onlyA-note", "seed #onlyA\n"), ("shared", "a side\n")]);
        let b = mk("wb", &[("onlyB-note", "seed #onlyB\n"), ("shared", "b side\n")]);
        let v = vault_at(&a);
        let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut prev = None;
        watch_tick(&v, &mut prev); // baseline A
        for i in 0..20 {
            fs::write(a.join("onlyA-note.md"), format!("edit {} #onlyA\n", "x".repeat(i + 1))).unwrap();
            fs::write(a.join(format!("onlyA-new{i}.md")), "#onlyA fresh\n").unwrap();
            fs::write(b.join("onlyB-note.md"), format!("edit {} #onlyB\n", "y".repeat(i + 1))).unwrap();
            try_switch_once_at(&v, "watch_tick:pre_lock", &b, &log);
            let ch = watch_tick(&v, &mut prev);
            clear_hook();
            let ctx = format!("round {i}");
            assert_clean(&v, &a, "onlyB", &["onlyB-note"], &ctx);
            assert!(!ch.modified.iter().chain(&ch.added).any(|n| n.starts_with("onlyB")), "{ctx}: vault-changed names B notes: {ch:?}");
            watch_tick(&v, &mut prev);
            assert_clean(&v, &a, "onlyB", &["onlyB-note"], &format!("{ctx} +1 tick"));
        }
        let log = log.borrow();
        assert_eq!(log.len(), 20, "the hook fired once per round");
        assert!(log.iter().all(|r| r.is_err()), "a live process was re-rooted: {log:?}");
        let _ = (fs::remove_dir_all(&a), fs::remove_dir_all(&b));
    }

    /* typing-srclong: a note created from outside AFTER bind_vault built the
       index but BEFORE the watcher's first tick. That tick used to seed its
       baseline silently from its own walk, which already held the new file,
       so the create was in neither the index nor any later diff: never
       reported, never in the tree (the typing phase's "external create of
       TYPEGATE not in the tree", 4/8 loaded runs at e1542275). The baseline
       is now the walk bind took before Index::build. */
    #[test]
    fn external_create_before_the_first_watcher_tick_is_reported() {
        let a = mk("seedrace", &[("A", "a\n")]);
        let v = vault_at(&a);
        fs::write(a.join("TYPEGATE.md"), "").unwrap(); // the phase's `: > TYPEGATE.md`, ahead of the watcher
        let mut prev = None;
        let ch = watch_tick(&v, &mut prev);
        assert_eq!(ch.added, ["TYPEGATE"], "the first tick after bind must report the create: {ch:?}");
        assert!(cur_notes(&v).iter().any(|n| n == "TYPEGATE"), "the index must hold it: {:?}", cur_notes(&v));
        let ch2 = watch_tick(&v, &mut prev);
        assert!(ch2.is_empty(), "a steady tick reports nothing: {ch2:?}");
        let _ = fs::remove_dir_all(&a);
    }

    /* media CVR-B-063 flake: the canvas "Create new note" button makes
       Nope/missing.md (create_note: disk + index), then the phase's
       `rm -rf Nope` runs before the next tick walked it. Both walks lack the
       file, so the tick used to report nothing and the note stayed in the
       index (and the UI) for good. */
    #[test]
    fn own_create_removed_outside_before_the_next_tick_is_reported() {
        let a = mk("ghost", &[("A", "a\n")]);
        let v = vault_at(&a);
        let mut prev = None;
        watch_tick(&v, &mut prev); // baseline
        {
            let mut ix = v.index.lock().unwrap();
            create_note_in(&a, &mut ix, "Nope/missing", "").unwrap();
        }
        fs::remove_dir_all(a.join("Nope")).unwrap();
        let ch = watch_tick(&v, &mut prev);
        assert_eq!(ch.removed, ["Nope/missing"], "the tick must report the vanished create: {ch:?}");
        assert!(!cur_notes(&v).iter().any(|n| n == "Nope/missing"), "index still holds it: {:?}", cur_notes(&v));
        let ch2 = watch_tick(&v, &mut prev);
        assert!(ch2.is_empty(), "a steady tick reports nothing: {ch2:?}");
        let _ = fs::remove_dir_all(&a);
    }

    /* The command side: write_note reads the root, then takes the index lock.
       A switch attempted in between is refused; A's write lands in A only. */
    #[test]
    fn vaultbleed_write_note_racing_a_switch_keeps_index_equal_to_disk() {
        let a = mk("na", &[("onlyA-note", "seed #onlyA\n")]);
        let b = mk("nb", &[("onlyB-note", "seed #onlyB\n")]);
        let v = vault_at(&a);
        let log = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        try_switch_once_at(&v, "write_note:pre_lock", &b, &log);
        write_note_inner(&v, "onlyA-note", "typed in A #onlyA\n", None).unwrap();
        clear_hook();
        assert_eq!(log.borrow().len(), 1, "hook fired");
        assert!(log.borrow()[0].is_err(), "write_note's switch window re-rooted the process");
        assert_clean(&v, &a, "onlyB", &["onlyB-note"], "write_note vs refused switch");
        assert_eq!(fs::read_to_string(a.join("onlyA-note.md")).unwrap(), "typed in A #onlyA\n");
        assert!(!b.join("onlyA-note.md").exists(), "write_note wrote A's note into B on disk");
        let _ = (fs::remove_dir_all(&a), fs::remove_dir_all(&b));
    }
}

/// as-unlinked (#474): the autosave (write_note) must never wait for the Backlinks
/// pane's unlinked-mentions scan. Deterministic, no timing: the scan is HELD at its
/// start (vault_hook "unlinked_mentions:scan") while another thread saves a note.
#[cfg(test)]
mod as_unlinked_tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::atomic::Ordering::SeqCst;
    use std::sync::{mpsc, Arc};

    fn vault(tag: &str, files: &[(&str, &str)]) -> (PathBuf, Arc<Vault>) {
        let root = std::env::temp_dir().join(format!("opensidian-asu-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        for (n, c) in files {
            fs::write(root.join(format!("{n}.md")), c).unwrap();
        }
        let v = Arc::new(Vault { root: OnceLock::new(), index: Arc::new(Mutex::new(Index::default())), lock: OnceLock::new(), seed: Arc::new(Mutex::new(None)) });
        bind_vault(&v, &root).unwrap();
        (root, v)
    }

    type Seen = Rc<RefCell<Option<(bool, Result<bool, mpsc::RecvTimeoutError>, std::thread::JoinHandle<()>)>>>;

    #[test]
    fn as_unlinked_write_note_does_not_wait_for_unlinked_scan() {
        let (root, v) = vault("wn", &[("Target", "# Target\n"), ("A", "mentions Target here\n"), ("W", "old\n")]);
        let w0 = UNLINKED_WAITS.load(SeqCst);
        let seen: Seen = Rc::new(RefCell::new(None));
        let (v2, seen2, mut fired) = (v.clone(), seen.clone(), false);
        VAULT_HOOK.with(|h| {
            *h.borrow_mut() = Some(Box::new(move |p| {
                if p != "unlinked_mentions:scan" || fired {
                    return;
                }
                fired = true;
                // the scan is in flight (held right here): does it hold the index lock?
                let holds = UNLINKED_HOLD.load(SeqCst);
                let (tx, rx) = mpsc::channel();
                let v3 = v2.clone();
                let h = std::thread::spawn(move || {
                    let r = write_note_inner(&v3, "W", "saved during the scan\n", None);
                    let _ = tx.send(r.is_ok());
                });
                // a save that needs the lock the scan holds can never finish while the
                // scan is held, however long we wait; a lock-free scan lets it through
                let done = rx.recv_timeout(std::time::Duration::from_secs(20));
                *seen2.borrow_mut() = Some((holds, done, h));
            }));
        });
        let out = unlinked_mentions_inner(&v, "Target");
        VAULT_HOOK.with(|h| *h.borrow_mut() = None);
        let (holds, done, h) = seen.borrow_mut().take().expect("the scan reached its hook");
        h.join().unwrap(); // the scan is over: a blocked save finishes now, nothing leaks
        let waits = UNLINKED_WAITS.load(SeqCst) - w0;
        eprintln!("[as-unlinked] scan held the index lock: {holds}; write_note during the scan: {done:?}; write_note lock waits behind the scan: {waits}");
        assert_eq!(out.len(), 1, "the held scan still answers");
        assert_eq!((out[0].note.as_str(), out[0].line, out[0].col, out[0].len), ("A", 0, 9, 6));
        assert_eq!(fs::read_to_string(root.join("W.md")).unwrap(), "saved during the scan\n");
        assert!(!holds, "the unlinked-mentions scan holds the index lock");
        assert_eq!(done, Ok(true), "write_note did not complete while an unlinked-mentions scan was in flight");
        let _ = fs::remove_dir_all(&root);
    }

    /* the answer must not change: a matrix of vaults (case, aliases, already-linked,
       code blocks, word edges, nested/unicode/punctuated names, leading space, long
       lines, CRLF, three vault sizes) through the command path. ASU_DUMP=<file>
       writes every answer as JSON lines, so the dump of the develop shape and the
       dump of the fix can be diffed byte for byte; the FNV digest is printed. */
    const ASU_NAMES: &[&str] = &["Target", "sub/Deep Note", "Ünïcode Straße", "C++", "a", "Aliased"];
    const ASU_FRAGS: &[&str] = &[
        "Target at the start",
        "lower target, UPPER TARGET, mixed tArGeT",
        "already [[Target]] linked, then Target plain",
        "[[Target|shown]] alias link and [[Target#H]] heading link",
        "```\nTarget inside a fence\n```",
        "inline `Target` code span and Target after",
        "Targets preTarget Target_x target.",
        "    indented Target line",
        "see deep note and [[Deep Note]] and [[sub/Deep Note]] and DEEP NOTE",
        "Ünïcode Straße once, ünïcode strasse never, ÜNÏCODE STRASSE?",
        "émoji 🦀 before Target and Ünïcode Straße",
        "C++ and c++ and [[C++]] and C+++",
        "a b a. (a) [[a]] aa",
        "TG is the alias of Aliased, aliased and [[TG]]",
        "---\naliases: [TG]\ntags: [x]\n---\nfront Aliased",
        "# Target heading\n## sub/Deep Note",
        "",
    ];

    fn asu_long() -> String {
        format!("{} Target {} target", "x".repeat(230), "é".repeat(40))
    }

    /// deterministic vault of n notes: each note = 1..6 fragments picked by an LCG
    fn asu_files(n: usize) -> Vec<(String, String)> {
        let mut s: u64 = 0x9e37_79b9_7f4a_7c15 ^ n as u64;
        let mut next = move || {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (s >> 33) as usize
        };
        let mut files: Vec<(String, String)> = ASU_NAMES.iter().filter(|t| **t != "Aliased").map(|t| (t.to_string(), format!("# {t}\n"))).collect();
        files.push(("Aliased".into(), "---\naliases: [TG]\n---\nbody\n".into()));
        for i in 0..n {
            let k = 1 + next() % 6;
            let mut c = String::new();
            for _ in 0..k {
                let f = next() % (ASU_FRAGS.len() + 1);
                c.push_str(if f == ASU_FRAGS.len() { asu_long() } else { ASU_FRAGS[f].to_string() }.as_str());
                c.push_str(if next() % 5 == 0 { "\r\n" } else { "\n" });
            }
            files.push((format!("n/{i:05}"), c));
        }
        files
    }

    #[test]
    fn as_unlinked_matrix_answer_unchanged() {
        let mut dump = String::new();
        for n in [1usize, 60, 1500] {
            let files = asu_files(n);
            let root = std::env::temp_dir().join(format!("opensidian-asu-mx{n}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            for (name, c) in &files {
                let p = root.join(format!("{name}.md"));
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(p, c).unwrap();
            }
            let v = Vault { root: OnceLock::new(), index: Arc::new(Mutex::new(Index::default())), lock: OnceLock::new(), seed: Arc::new(Mutex::new(None)) };
            bind_vault(&v, &root).unwrap();
            let mut total = 0;
            for name in ASU_NAMES.iter().chain(["n/00000", "TG", "nope"].iter()) {
                let got = unlinked_mentions_inner(&v, name);
                let want = unlinked_in(&v.index.lock().unwrap(), name);
                assert_eq!(serde_json::to_string(&got).unwrap(), serde_json::to_string(&want).unwrap(), "n={n} name={name}");
                total += got.len();
                dump.push_str(&format!("{n}\t{name}\t{}\n", serde_json::to_string(&got).unwrap()));
            }
            assert!(total > 0, "n={n}: the matrix finds mentions");
            let _ = fs::remove_dir_all(&root);
        }
        let fnv = dump.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
        eprintln!("[as-unlinked] matrix dump {} bytes, {} lines, fnv64 {fnv:016x}", dump.len(), dump.lines().count());
        if let Ok(p) = std::env::var("ASU_DUMP") {
            fs::write(p, &dump).unwrap();
        }
    }
}

/// goal devui — the release guard's in-tree half: the dev-only UI hot reload can
/// never ride along in a default (= release) build.
#[cfg(test)]
mod devui_guard {
    const CARGO_TOML: &str = include_str!("../Cargo.toml");
    const MAIN_RS: &str = include_str!("main.rs");

    /// `devui` is declared, and `[features] default` does not name it
    #[test]
    fn devui_guard_not_a_default_feature() {
        let feats = CARGO_TOML.split("\n[features]\n").nth(1).expect("[features] table").split("\n[").next().unwrap();
        let def = feats.lines().find(|l| l.trim_start().starts_with("default")).expect("default = [...]");
        assert!(!def.contains("devui"), "devui must not be a default feature: {def}");
        assert!(feats.lines().any(|l| l.trim() == "devui = []"), "devui feature declared without deps");
    }

    /// every main.rs line that reaches the devui module sits directly under a
    /// `#[cfg(feature = "devui")]`, so without the feature there is no code path into it
    #[test]
    fn devui_guard_every_call_site_is_gated() {
        let (gate, path, decl) = ("#[cfg(feature = \"devui\")]", concat!("devui", "::"), concat!("mod ", "devui;"));
        let lines: Vec<&str> = MAIN_RS.lines().collect();
        let mut n = 0;
        for (i, l) in lines.iter().enumerate() {
            let code = l.split("//").next().unwrap();
            if code.contains(path) || code.trim() == decl {
                n += 1;
                assert!(i > 0 && lines[i - 1].trim() == gate, "main.rs:{} reaches devui ungated: {l}", i + 1);
            }
        }
        assert_eq!(n, 4, "devui call sites (mod, init script, serve, start)");
    }

    /// the default build: no devui code path
    #[cfg(not(feature = "devui"))]
    #[test]
    fn devui_guard_default_build_has_no_devui() {
        assert!(!cfg!(feature = "devui"));
    }
}

/// #59 slice 1: Obsidian callouts in the reading render. Only `render_md` /
/// `render_with` / `block_lines_of` are used, so this module compiles on a tree
/// WITHOUT callouts too and fails there by assertion (RESULT.md: red on develop,
/// green on feat/59-callouts).
#[cfg(test)]
mod callout_render_tests {
    use super::*;

    fn has(h: &str, s: &str) {
        assert!(h.contains(s), "missing {s:?} in: {h}");
    }
    fn hasnt(h: &str, s: &str) {
        assert!(!h.contains(s), "unexpected {s:?} in: {h}");
    }

    #[test]
    fn callout_basic_dom_matches_obsidian() {
        let h = render_md("> [!note] A note callout\n> Callouts render as styled boxes.\n", &[]);
        has(&h, "data-callout=\"note\"");
        has(&h, "data-callout-fold=\"\"");
        has(&h, "class=\"callout\"");
        has(&h, "<div class=\"callout-title\" dir=\"auto\"><div class=\"callout-icon\"><svg");
        has(&h, "lucide-pencil");
        has(&h, "<div class=\"callout-title-inner\">A note callout</div></div>");
        has(&h, "<div class=\"callout-content\"><p>Callouts render as styled boxes.</p>");
        hasnt(&h, "<blockquote");
        hasnt(&h, "[!note]");
    }

    #[test]
    fn callout_types_aliases_and_case() {
        // (written type, data-callout, default title, icon) — Obsidian's built-in set
        let cases = [
            ("note", "note", "Note", "pencil"),
            ("abstract", "abstract", "Abstract", "clipboard-list"),
            ("summary", "summary", "Summary", "clipboard-list"),
            ("TLDR", "tldr", "Tldr", "clipboard-list"),
            ("info", "info", "Info", "info"),
            ("todo", "todo", "Todo", "check-circle-2"),
            ("tip", "tip", "Tip", "flame"),
            ("hint", "hint", "Hint", "flame"),
            ("important", "important", "Important", "flame"),
            ("success", "success", "Success", "check"),
            ("check", "check", "Check", "check"),
            ("done", "done", "Done", "check"),
            ("question", "question", "Question", "help-circle"),
            ("help", "help", "Help", "help-circle"),
            ("FAQ", "faq", "Faq", "help-circle"),
            ("Warning", "warning", "Warning", "alert-triangle"),
            ("caution", "caution", "Caution", "alert-triangle"),
            ("attention", "attention", "Attention", "alert-triangle"),
            ("failure", "failure", "Failure", "x"),
            ("fail", "fail", "Fail", "x"),
            ("missing", "missing", "Missing", "x"),
            ("danger", "danger", "Danger", "zap"),
            ("ERROR", "error", "Error", "zap"),
            ("bug", "bug", "Bug", "bug"),
            ("example", "example", "Example", "list"),
            ("quote", "quote", "Quote", "quote"),
            ("cite", "cite", "Cite", "quote"),
        ];
        for (w, dc, title, icon) in cases {
            let h = render_md(&format!("> [!{w}]\n> body\n"), &[]);
            has(&h, &format!("data-callout=\"{dc}\""));
            has(&h, &format!("<div class=\"callout-title-inner\">{title}</div>"));
            has(&h, &format!("lucide-{icon}\""));
            hasnt(&h, "markdown-alert"); // not pulldown's GFM alert
        }
    }

    #[test]
    fn callout_bare_gfm_types_are_callouts_not_alerts() {
        // with ENABLE_GFM pulldown ate a bare `> [!NOTE]` into blockquote.markdown-alert-note
        for t in ["NOTE", "tip", "Important", "warning", "CAUTION"] {
            let h = render_md(&format!("> [!{t}]\n> text\n"), &[]);
            has(&h, &format!("data-callout=\"{}\"", t.to_lowercase()));
            hasnt(&h, "markdown-alert");
            hasnt(&h, "<blockquote");
        }
    }

    #[test]
    fn callout_fold_markers() {
        let h = render_md("> [!faq]- Are callouts foldable?\n> Yes.\n", &[]);
        has(&h, "data-callout-fold=\"-\"");
        has(&h, "class=\"callout is-collapsible is-collapsed\"");
        has(&h, "<div class=\"callout-title-inner\">Are callouts foldable?</div><div class=\"callout-fold is-collapsed\"><svg");
        has(&h, "lucide-chevron-down");
        let h = render_md("> [!tip]+ Open by default\n> body\n", &[]);
        has(&h, "data-callout-fold=\"+\"");
        has(&h, "class=\"callout is-collapsible\"");
        has(&h, "<div class=\"callout-fold\"><svg");
        hasnt(&h, "is-collapsed");
        let h = render_md("> [!tip] plain\n> body\n", &[]);
        hasnt(&h, "callout-fold\"");
        hasnt(&h, "is-collapsible");
    }

    #[test]
    fn callout_nested() {
        let h = render_md("> [!note] Outer\n> outer body\n> > [!warning] Inner\n> > inner body\n", &[]);
        assert_eq!(h.matches("class=\"callout\"").count(), 2, "{h}");
        let outer = h.find("data-callout=\"note\"").expect("outer");
        let content = h.find("callout-content").expect("outer content");
        let inner = h.find("data-callout=\"warning\"").expect("inner");
        assert!(outer < content && content < inner, "inner callout must sit in the outer's content: {h}");
        has(&h, "<div class=\"callout-title-inner\">Inner</div>");
        has(&h, "<p>inner body</p>");
        hasnt(&h, "<blockquote");
        // a plain quote inside a callout stays a blockquote
        let h = render_md("> [!info]\n> > just a quote\n", &[]);
        has(&h, "data-callout=\"info\"");
        has(&h, "<blockquote>");
    }

    #[test]
    fn callout_custom_type_keeps_its_name() {
        let h = render_md("> [!my-Custom] Hello\n> x\n", &[]);
        has(&h, "data-callout=\"my-custom\"");
        has(&h, "lucide-pencil"); // unknown -> note's icon (and note's colour via CSS)
        has(&h, "<div class=\"callout-title-inner\">Hello</div>");
        let h = render_md("> [!kanban|wide] T\n> x\n", &[]);
        has(&h, "data-callout=\"kanban\"");
        has(&h, "data-callout-metadata=\"wide\"");
    }

    #[test]
    fn callout_title_only_and_inline_markdown() {
        let h = render_md("> [!info] Only a title\n", &[]);
        has(&h, "<div class=\"callout-title-inner\">Only a title</div>");
        hasnt(&h, "callout-content");
        let h = render_md("> [!tip] **Bold** and [[Plan]]\n> body\n", &["Plan".to_string()]);
        has(&h, "<strong>Bold</strong>");
        has(&h, "data-note=\"Plan\"");
        let title = &h[h.find("callout-title-inner").unwrap()..h.find("callout-content").unwrap()];
        assert!(title.contains("Bold") && !title.contains("body"), "title is the first line only: {title}");
    }

    #[test]
    fn callout_xss_title_body_type_and_meta_stay_inert() {
        let h = render_md("> [!note] <img src=x onerror=alert(1)>\n> <script>alert(2)</script>\n", &[]);
        has(&h, "data-callout=\"note\"");
        hasnt(&h, "<img");
        hasnt(&h, "<script");
        has(&h, "&lt;img src=x onerror=alert(1)&gt;");
        // a hostile type / metadata can only ever land in an escaped attribute value
        let h = render_md("> [!x\"onmouseover=\"alert(1)|<b>m</b>] t\n> b\n", &[]);
        hasnt(&h, "\"onmouseover=\"");
        hasnt(&h, "<b>");
        has(&h, "data-callout=\"x&quot;onmouseover=&quot;alert(1)\"");
        // javascript: links in a title stay text (S1 unchanged inside callouts)
        let h = render_md("> [!note] [x](javascript:alert(1))\n", &[]);
        hasnt(&h, "href=\"javascript");
    }

    #[test]
    fn callout_not_a_callout() {
        for src in ["> plain quote\n", "> \\[!note] escaped\n", "> [!note]x glued\n", "> [!] empty\n", "> [! note] spaced\n", "[!note] not quoted\n"] {
            let h = render_md(src, &[]);
            hasnt(&h, "class=\"callout");
        }
        has(&render_md("> plain quote\n", &[]), "<blockquote>");
    }

    #[test]
    fn callout_is_one_top_level_block_and_keeps_task_lines() {
        let md = "> [!todo] Tasks\n> - [ ] one\n> - [x] two\n\npara\n";
        assert_eq!(block_lines_of(md), vec![1, 5]);
        let h = render_with(md, &[], &[], true);
        assert!(h.starts_with("<div data-callout-metadata=\"\" data-callout-fold=\"\" data-callout=\"todo\""), "{h}");
        // reading-view task boxes inside a callout still carry their FILE line (rvtask)
        has(&h, "data-line=\"1\"");
        has(&h, "data-line=\"2\"");
    }

    /// #348: `==x==` renders as a bare <mark> in the reading view (stock DOM), with the
    /// live-preview scanner's rules (ui/editor.js): opener before a non-space, closer the
    /// first later `==` after a non-space, never empty; pairs nest well-formed.
    #[test]
    fn i348_reading_highlight_is_mark() {
        let r = |s: &str| render_with(s, &[], &[], true);
        assert_eq!(r("==hi=="), "<p><mark>hi</mark></p>\n");
        assert_eq!(r("a ==b c== d"), "<p>a <mark>b c</mark> d</p>\n");
        assert_eq!(r("==a== and ==b=="), "<p><mark>a</mark> and <mark>b</mark></p>\n");
        // inline markup inside the highlight
        assert_eq!(r("==a **b** c=="), "<p><mark>a <strong>b</strong> c</mark></p>\n");
        assert_eq!(r("**==b==**"), "<p><strong><mark>b</mark></strong></p>\n");
        assert!(r("==a `c` d==").contains("<mark>a <code>c</code> d</mark>"));
        // headings, list items, table cells
        assert!(r("# ==h==").contains("<mark>h</mark></h1>"));
        assert!(r("- ==li==").contains("<li><mark>li</mark></li>"));
        assert!(r("| a |\n|---|\n| ==c== |").contains("<mark>c</mark>"));
        // a tag / an external link inside the highlight stay whole
        let t = r("==x #tag==");
        assert!(t.contains("<mark>x <a href=\"#\" class=\"tag\" data-tag=\"tag\">#tag</a></mark>"), "{t}");
        let l = r("==[x](https://e.com)==");
        assert!(l.starts_with("<p><mark><a href=\"https://e.com\"") && l.contains("x</a></mark>"), "{l}");
        // `===a===`: same as live preview (first `==` opens, content "=a")
        assert_eq!(r("===a==="), "<p><mark>=a</mark>=</p>\n");
        // H1 still holds inside a highlight: raw html is escaped text
        let h = r("==<b>x</b>==");
        assert!(h.contains("<mark>&lt;b&gt;x&lt;/b&gt;</mark>") && !h.contains("<b>"), "{h}");
    }

    #[test]
    fn i348_negative_no_mark_in_code_or_unmatched() {
        let r = |s: &str| render_with(s, &[], &[], true);
        for s in [
            "`==c==`",                // code span
            "```\n==x==\n```",        // fenced code block
            "    ==x==",              // indented code block
            "---\nk: ==v==\n---\nbody", // frontmatter
            "a == b",                 // lone ==
            "==a",                    // unclosed
            "a==",                    // closer only
            "== a ==",                // space after opener
            "==a ==",                 // space before closer
            "====",                   // empty
            "==a\n\nb==",             // across paragraphs
            "**==a** b==",            // would cross the strong
            "[[n==m]]",               // inside a wikilink target/label
            "> [!note] ==a\n> b==",   // callout title -> body seam
        ] {
            let h = r(s);
            assert!(!h.contains("<mark>"), "`{s}` must not highlight: {h}");
        }
        assert!(r("`==c==`").contains("<code>==c==</code>"));
        assert!(r("```\n==x==\n```").contains("==x=="));
        assert!(r("a == b").contains("a == b"));
        assert!(r("====").contains("===="));
    }
}

/* #250: every READ of a vault path is fd-based and never follows a symlink
   (vaultfs::Vault::open_read / read). These tests plant, per call-site class,
   the hostile leaves the audit names (F-3 F-9 F-10 F-27 F-46 F-47): a symlink
   to a file outside the temp vault, a symlink to /dev/zero, a FIFO, a regular
   file one byte over the cap, a symlinked directory component, and a leaf
   swapped for a symlink between the check and the read (the vaultfs hook
   seam "open_read:checked"). Each reader must return its default / refuse,
   within a time bound, and still read a normal file. */
#[cfg(all(test, unix))] // symlinks to /dev/zero, FIFOs
mod read250_tests {
    use super::*;
    use std::os::unix::fs::symlink;

    const SECRET: &str = "LEAKED-SECRET-250";

    fn vault(tag: &str) -> (PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("opensidian-r250-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (root, out) = (base.join("vault"), base.join("outside"));
        fs::create_dir_all(root.join(".obsidian/snippets")).unwrap();
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::create_dir_all(&out).unwrap();
        (root, out)
    }

    fn fifo(p: &Path) {
        let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0, "mkfifo {}", p.display());
    }

    /// `f` on a worker, Err unless it returns within 5 s (a read that followed
    /// a FIFO blocks, one that followed /dev/zero runs until OOM)
    fn bounded<T: Send + 'static>(what: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap_or_else(|_| panic!("{what}: did not return within 5 s"))
    }

    #[derive(Clone, Copy, Debug)]
    enum Plant {
        Outside,
        DevZero,
        Fifo,
        OverCap,
        DirLink,
    }
    const PLANTS: [Plant; 5] = [Plant::Outside, Plant::DevZero, Plant::Fifo, Plant::OverCap, Plant::DirLink];

    /// the .obsidian files the config readers read, each with a body that
    /// would change the reader's answer (and carries SECRET) if it were read
    fn cfg_files() -> Vec<(&'static str, String)> {
        vec![
            ("app.json", format!(r#"{{"attachmentFolderPath":"{SECRET}","useMarkdownLinks":true,"readableLineLength":false,"strictLineBreaks":true,"propertiesInDocument":"hidden"}}"#)),
            ("graph.json", format!(r#"{{"search":"{SECRET}","auths":{{"token":"{SECRET}"}}}}"#)),
            ("templates.json", format!(r#"{{"dateFormat":"{SECRET}"}}"#)),
            ("bookmarks.json", format!(r#"{{"items":[{{"type":"file","ctime":1,"path":"{SECRET}.md"}}]}}"#)),
            ("types.json", format!(r#"{{"types":{{"{SECRET}":"text"}}}}"#)),
            ("appearance.json", format!(r#"{{"cssTheme":"{SECRET}"}}"#)),
            ("workspace.json", format!(r#"{{"main":{{"id":"{SECRET}"}}}}"#)),
            ("canvas.json", format!(r#"{{"snapToGrid":false,"x":"{SECRET}"}}"#)),
            ("community-plugins.json", r#"["leakedplugin"]"#.to_string()),
        ]
    }

    /// plant `how` at every cfg file of `root` (the outside copies live in `out`)
    fn plant_cfg(root: &Path, out: &Path, how: Plant) {
        let obs = root.join(".obsidian");
        if let Plant::DirLink = how {
            fs::remove_dir_all(&obs).unwrap();
            for (f, body) in cfg_files() {
                fs::write(out.join(f), body).unwrap();
            }
            symlink(out, &obs).unwrap();
            return;
        }
        for (f, body) in cfg_files() {
            let p = obs.join(f);
            let o = out.join(f);
            fs::write(&o, &body).unwrap();
            match how {
                Plant::Outside => symlink(&o, &p).unwrap(),
                Plant::DevZero => symlink("/dev/zero", &p).unwrap(),
                Plant::Fifo => fifo(&p),
                // a VALID document one byte over the largest config cap (trailing JSON whitespace)
                Plant::OverCap => {
                    let mut b = body.into_bytes();
                    b.resize(vaultfs::CFG_MAX as usize + 1, b' ');
                    fs::write(&p, b).unwrap();
                }
                Plant::DirLink => unreachable!(),
            }
        }
    }

    /// every config reader's answer, as one string (Debug of each result)
    fn cfg_answers(root: &Path) -> Vec<(&'static str, String)> {
        let vc = settings::VaultCfg { file: "canvas".into(), patch: None };
        vec![
            ("app_bool_in", format!("{:?}", app_bool_in(root, "strictLineBreaks"))),
            ("readable_line_length_in", format!("{:?}", readable_line_length_in(root))),
            ("app_value_in", format!("{:?}", app_value_in(root, "propertiesInDocument"))),
            ("attach_dir", format!("{:?}", attach_dir(root).ok().map(|d| d.0 == root.canonicalize().unwrap()))),
            ("graph_settings_in", format!("{:?}", graph_settings_in(root))),
            ("templates_format", format!("{:?}", templates_format(root, "dateFormat"))),
            ("read_bm_tree", bm_emit(&read_bm_tree(root), &[])),
            ("bm_top_extra", format!("{:?}", bm_top_extra(root))),
            ("read_workspace", format!("{:?}", vcfg_read(root, ".obsidian/workspace.json"))),
            ("pasteimg::app_cfg", format!("{:?}", pasteimg::app_cfg(root))),
            ("props::types_in", format!("{:?}", props::types_in(root))),
            ("themefs::read_appearance", format!("{:?}", themefs::read_appearance(root).ok())),
            ("settings::vcfg_in", format!("{:?}", settings::vcfg_in(root, &vc).ok())),
            ("plugins::enabled_ids", format!("{:?}", plugins::enabled_ids(root))),
        ]
    }

    /// F-3 / F-27: every .obsidian config reader returns its default for every
    /// hostile leaf, in bounded time, and nothing of the outside file reaches it
    #[test]
    fn read250_config_readers_return_defaults_for_hostile_leaves() {
        let (clean, _o) = vault("cfg-clean");
        let want = cfg_answers(&clean);
        for how in PLANTS {
            let (root, out) = vault(&format!("cfg-{how:?}"));
            plant_cfg(&root, &out, how);
            let r = root.clone();
            let got = bounded(&format!("{how:?}"), move || cfg_answers(&r));
            for ((name, g), (_, w)) in got.iter().zip(&want) {
                assert!(!g.contains(SECRET) && !g.contains("leakedplugin"), "{how:?} {name}: outside content reached the reader: {g}");
                // the readers whose caller WRITES the file back (appearance, the vcfg
                // merge) refuse (Err -> None) rather than default: an unreadable file is
                // never written over. Every other reader returns its default.
                let refuses = matches!(*name, "themefs::read_appearance" | "settings::vcfg_in") && g == "None";
                assert!(g == w || refuses, "{how:?} {name}: not the default (nor a refusal): {g} vs {w}");
            }
            // a read-MODIFY-write refuses rather than overwrite what it could not read
            assert!(set_app_bool_in(&root, "alwaysUpdateLinks", true).is_err(), "{how:?}: app.json merge");
            assert!(set_graph_settings_in(&root, &serde_json::json!({"scale": 2})).is_err(), "{how:?}: graph.json merge");
            if !matches!(how, Plant::DirLink) {
                assert_eq!(fs::read_to_string(out.join("graph.json")).unwrap(), cfg_files()[1].1, "{how:?}: outside file untouched");
            }
        }
        // POSITIVE control: the same bodies as regular files are read
        let (root, out) = vault("cfg-regular");
        for (f, body) in cfg_files() {
            fs::write(root.join(".obsidian").join(f), body).unwrap();
        }
        let _ = out;
        assert!(app_bool_in(&root, "strictLineBreaks"));
        assert!(!readable_line_length_in(&root));
        assert_eq!(templates_format(&root, "dateFormat").as_deref(), Some(SECRET));
        assert_eq!(graph_settings_in(&root)["search"], SECRET);
        assert_eq!(pasteimg::app_cfg(&root), (SECRET.to_string(), true));
        assert_eq!(plugins::enabled_ids(&root), vec!["leakedplugin".to_string()]);
        assert!(set_app_bool_in(&root, "alwaysUpdateLinks", true).is_ok());
    }

    /// F-3 B: a graph bookmark keeps only graph option keys
    #[test]
    fn read250_bm_view_node_keeps_only_graph_option_keys() {
        let item = serde_json::json!({"type": "graph",
            "options": {"auths": {"token": SECRET}, "scale": 2, "search": "q", "repelStrength": 3, "showTags": true, "colorGroups": []},
            "local": {"file": "B.md", "localJumps": 2, "secret": SECRET}});
        let n = bm_view_node(&item, None).unwrap();
        let v: serde_json::Value = serde_json::from_str(&bm_emit(&[n], &[])).unwrap();
        let g = &v["items"][0];
        assert_eq!(g["options"], serde_json::json!({"scale": 2, "search": "q", "repelStrength": 3, "showTags": true, "colorGroups": []}));
        assert_eq!(g["local"], serde_json::json!({"file": "B.md", "localJumps": 2}));
        assert!(!v.to_string().contains(SECRET), "{v}");
    }

    /// arm the vaultfs seam: when `leaf` (an absolute path) has just passed the
    /// leaf check, replace it with a symlink to `target` (once)
    fn swap_at_check(leaf: PathBuf, target: PathBuf) {
        let mut done = false;
        vaultfs::set_hook(Some(Box::new(move |at| {
            if at == "open_read:checked" && !done && fs::symlink_metadata(&leaf).is_ok_and(|m| m.is_file()) {
                done = true;
                fs::remove_file(&leaf).unwrap();
                symlink(&target, &leaf).unwrap();
            }
        })));
    }

    /// F-46: read_note's core (read_capped_in) for every hostile leaf + the swap
    #[test]
    fn read250_read_note_refuses_hostile_leaves_and_the_swap() {
        let (root, out) = vault("note");
        fs::write(out.join("id_ed25519"), SECRET).unwrap();
        fs::write(root.join("A.md"), "mine").unwrap();
        assert_eq!(read_capped_in(&root, Path::new("A.md")).as_deref(), Some("mine"));
        symlink(out.join("id_ed25519"), root.join("L.md")).unwrap();
        symlink("/dev/zero", root.join("Z.md")).unwrap();
        fifo(&root.join("F.md"));
        fs::File::create(root.join("Big.md")).unwrap().set_len(index::MAX_NOTE_BYTES + 1).unwrap();
        fs::write(out.join("n.md"), SECRET).unwrap();
        symlink(&out, root.join("dirlink")).unwrap();
        let r = root.clone();
        let got = bounded("read_note", move || {
            ["L.md", "Z.md", "F.md", "Big.md", "dirlink/n.md"].map(|n| read_capped_in(&r, Path::new(n)))
        });
        assert_eq!(got, [None, None, None, None, None]);
        // swapped for a symlink between the check and the open
        swap_at_check(root.join("A.md"), out.join("id_ed25519"));
        let r = read_capped_in(&root, Path::new("A.md"));
        vaultfs::set_hook(None);
        assert_eq!(r, None, "the swapped note must not be read");
    }

    /// F-9: the image server, for every hostile leaf + the swap; the PDF worker
    /// reads the inode that was checked, however the path changes while queued
    #[test]
    fn read250_image_server_and_pdf_worker_read_the_checked_fd() {
        let (root, out) = vault("img");
        let png = b"\x89PNG\r\n\x1a\nmine".to_vec();
        fs::write(out.join("secret.png"), SECRET).unwrap();
        fs::write(root.join("pic.png"), &png).unwrap();
        symlink(out.join("secret.png"), root.join("l.png")).unwrap();
        symlink("/dev/zero", root.join("z.png")).unwrap();
        fifo(&root.join("f.png"));
        fs::File::create(root.join("big.png")).unwrap().set_len(MAX_IMG_BYTES + 1).unwrap();
        fs::write(out.join("n.png"), SECRET).unwrap();
        symlink(&out, root.join("dl")).unwrap();
        let r = root.clone();
        let got = bounded("serve_image", move || ["l.png", "z.png", "f.png", "big.png", "dl/n.png"].map(|t| serve_image(&r, t).is_none()));
        assert_eq!(got, [true; 5]);
        assert_eq!(serve_image(&root, "pic.png").unwrap().1, png);
        swap_at_check(root.join("pic.png"), out.join("secret.png"));
        let s = serve_image(&root, "pic.png");
        vaultfs::set_hook(None);
        assert!(s.is_none(), "served the swapped leaf");
        // PDF: open (= check) now, swap the path for a link to another PDF, then queue
        fs::write(root.join("d.pdf"), pdf::tests::mini_pdf(2)).unwrap();
        fs::write(out.join("other.pdf"), pdf::tests::mini_pdf(3)).unwrap();
        let f = pdf_open_in(&root, "d.pdf").expect("a regular PDF opens");
        fs::remove_file(root.join("d.pdf")).unwrap();
        symlink(out.join("other.pdf"), root.join("d.pdf")).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        pdf::queue_info_file(f, Box::new(move |i| tx.send(i.map(|i| i.pages)).unwrap()));
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(20)).unwrap(), Some(2), "the queued job read the checked inode");
        assert!(pdf_open_in(&root, "d.pdf").is_none(), "the symlinked PDF itself is refused");
    }

    /// F-10: the index build and the watcher read through the fd primitive
    #[test]
    fn read250_index_build_and_watcher_never_read_a_swapped_note() {
        let (root, out) = vault("ix");
        fs::write(out.join("key"), SECRET).unwrap();
        fs::write(root.join("n.md"), "old").unwrap();
        fs::write(root.join("sub/m.md"), "m").unwrap();
        swap_at_check(root.join("n.md"), out.join("key"));
        let ix = Index::build(&root);
        vaultfs::set_hook(None);
        assert!(!ix.content("n").unwrap_or("").contains(SECRET), "the index read the swapped note");
        assert_eq!(ix.content("sub/m"), Some("m"));
        // the watcher: n.md changes on disk, then is swapped right at the read
        fs::remove_file(root.join("n.md")).unwrap();
        fs::write(root.join("n.md"), "old").unwrap();
        let mut ix = Index::build(&root);
        let before = watcher::snapshot(&root);
        fs::write(root.join("n.md"), "changed, longer").unwrap();
        let d = watcher::diff(&before, &watcher::snapshot(&root));
        assert_eq!(d.modified, vec!["n".to_string()]);
        swap_at_check(root.join("n.md"), out.join("key"));
        watcher::reconcile(&root, &d, &mut ix);
        vaultfs::set_hook(None);
        assert_eq!(ix.content("n"), Some("old"), "the watcher read the swapped note");
        // a FIFO note never hangs the build
        fifo(&root.join("p.md"));
        let r = root.clone();
        let names = bounded("Index::build with a FIFO", move || Index::build(&r).names().to_vec());
        assert!(!names.contains(&"p".to_string()));
    }

    /// F-47: plugin files are read from the checked fd (main.js / data.json /
    /// styles.css swapped between plugin_file_in and the read is refused)
    #[test]
    fn read250_plugin_files_refuse_the_swap() {
        let (root, out) = vault("plug");
        let pd = root.join(".obsidian/plugins/p");
        fs::create_dir_all(&pd).unwrap();
        fs::write(out.join("evil.js"), SECRET).unwrap();
        for f in ["main.js", "data.json", "styles.css", "manifest.json"] {
            fs::write(pd.join(f), if f.ends_with("json") { "{\"id\":\"p\",\"name\":\"p\"}" } else { "x" }).unwrap();
        }
        for f in ["main.js", "data.json", "styles.css", "manifest.json"] {
            assert!(plugins::plugin_read_in(&root, "p", f, 1 << 20).unwrap().is_some(), "{f}");
            swap_at_check(pd.join(f), out.join("evil.js"));
            let r = plugins::plugin_read_in(&root, "p", f, 1 << 20);
            vaultfs::set_hook(None);
            assert!(r.is_err(), "{f}: read the swapped file: {r:?}");
            fs::remove_file(pd.join(f)).unwrap();
            fs::write(pd.join(f), "{}").unwrap();
        }
        swap_at_check(pd.join("data.json"), out.join("evil.js"));
        let r = plugins::read_data(&root, "p");
        vaultfs::set_hook(None);
        assert!(r.is_err() || r.as_ref().is_ok_and(|v| !v.to_string().contains(SECRET)), "{r:?}");
    }

    /// F-27: a symlinked / FIFO / oversized snippet or theme is not listed / not loaded
    #[test]
    fn read250_snippets_and_themes_refuse_hostile_leaves() {
        let (root, out) = vault("css");
        let sn = root.join(".obsidian/snippets");
        fs::write(out.join("s.css"), format!("body{{color:red}} /* {SECRET} */")).unwrap();
        fs::write(sn.join("ok.css"), "body{color:blue}").unwrap();
        symlink(out.join("s.css"), sn.join("link.css")).unwrap();
        symlink("/dev/zero", sn.join("zero.css")).unwrap();
        fifo(&sn.join("fifo.css"));
        fs::File::create(sn.join("big.css")).unwrap().set_len(vaultfs::CSS_MAX + 1).unwrap();
        let r = root.clone();
        let (listed, loads) = bounded("snippets", move || {
            (themefs::list_snippets(&r), ["link", "zero", "fifo", "big"].map(|l| themefs::load_snippet(&r, l).is_err()))
        });
        assert_eq!(listed, vec!["big".to_string(), "ok".to_string()], "only regular files are listed");
        assert_eq!(loads, [true; 4]);
        assert!(themefs::load_snippet(&root, "ok").unwrap().0.contains("blue"));
        // a theme whose theme.css is a symlink out of the vault
        let td = root.join(".obsidian/themes/T");
        fs::create_dir_all(&td).unwrap();
        fs::write(td.join("manifest.json"), "{\"name\":\"T\"}").unwrap();
        symlink(out.join("s.css"), td.join("theme.css")).unwrap();
        let e = themefs::load_theme(&root, "T").unwrap_err();
        assert!(!e.contains(SECRET), "{e}");
        // a theme DIR that is a symlink is not a candidate
        fs::create_dir_all(out.join("U")).unwrap();
        fs::write(out.join("U/manifest.json"), "{\"name\":\"U\"}").unwrap();
        fs::write(out.join("U/theme.css"), "body{}").unwrap();
        symlink(out.join("U"), root.join(".obsidian/themes/U")).unwrap();
        let s = themefs::themes_scan(&root);
        assert!(!s.listed.contains(&"U".to_string()), "{:?}", s.listed);
        assert!(themefs::load_theme(&root, "U").is_err());
    }

    /// THE GUARD (#250), like every_outbound_path_goes_through_the_choke_point:
    /// outside vaultfs.rs, production code may not open, read or list a file by
    /// PATH (fs::read / read_to_string / File::open / read_dir / OpenOptions
    /// .read(true)), because a path re-resolves every symlink at the moment of
    /// use. Vault reads go through vaultfs (Vault::open_read / read / read_fd,
    /// walk_tree, p_list). The only exceptions are paths that are NOT in a vault,
    /// each listed with its reason; a stale entry fails too.
    #[test]
    fn vault_reads_go_through_vaultfs() {
        // production code only: drop every top-level `#[cfg(test)] mod x { … }` block
        fn code(s: &str) -> Vec<(usize, String)> {
            let (mut out, mut skip, mut prev_test) = (Vec::new(), false, false);
            for (i, l) in s.lines().enumerate() {
                let bare = l.split("//").next().unwrap_or("").trim_end();
                if skip {
                    if l == "}" {
                        skip = false;
                    }
                } else if prev_test && (bare.starts_with("mod ") || bare.starts_with("pub mod ") || bare.starts_with("pub(crate) mod ")) {
                    skip = !bare.ends_with(';');
                } else {
                    out.push((i + 1, l.to_string()));
                }
                // a platform-gated test module (#[cfg(all(test, unix))], ...) is test code too
                prev_test = l.trim() == "#[cfg(test)]" || l.trim().starts_with("#[cfg(all(test,");
            }
            out
        }
        let reads = ["fs::read(", "read_to_string(", "File::open(", "read_dir("];
        // (the kernel CSPRNG reads of audiorec.rs, main.rs and dropticket.rs go through
        // vaultfs::os_random on this branch: /dev/urandom on unix, the system RNG on Windows)
        let allowed: [(&str, &str, &str); 16] = [
            ("cfgstore.rs", ".open(lock_file(lock_dir, cfg))", "~/.opensidian.json lock file (user config dir)"),
            ("cfgstore.rs", "fs::read_to_string(cfg)", "~/.opensidian.json (user config)"),
            ("cfgstore.rs", "File::open(dir).and_then(|d| d.sync_all())", "fsync of the user config dir"),
            ("cfgstore.rs", "fs::read_to_string(&t)", "~/.opensidian.json (user config)"),
            ("vaultlock.rs", "fs::read_to_string(lock_file(dir, canon))", "vault lock files in the user config dir"),
            ("desk_proc.rs", "File::open(format!(\"/proc/self/fd/", "own process fd via /proc"),
            ("spawn.rs", "read_to_string(format!(\"/proc/{pid}/stat\"))", "/proc process status"),
            ("devui.rs", "std::fs::read(&f)", "DEV-ONLY UI hot reload from the source tree, never in a release build"),
            ("devui.rs", "std::fs::read_dir(&d)", "DEV-ONLY UI hot reload from the source tree"),
            ("i18n.rs", "std::fs::read_to_string(&p)", "UI translation override dir, not a vault"),
            ("main.rs", "std::fs::read_to_string(&path).ok()", "smoke_css: an operator-chosen absolute path from an env var (test rig)"),
            ("main.rs", "fs::read_dir(path)", "the vault picker lists folders BEFORE a vault exists (S4 picker_allows)"),
            ("main.rs", "std::fs::read_dir(&dir)", "vb_probe: test-rig probe of an env-named dir"),
            ("migrate.rs", "fs::read_dir(from)", "per-user config/data dir migration (home), not a vault"),
            ("plugin_store.rs", "s.read_to_string(&mut e)", "a child process's stderr pipe"),
            ("plugins.rs", ".custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(canon)", "Windows: a DIRECTORY handle for its file id (identity check), no content read"),
        ];
        let dir = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src"));
        let (mut files, mut bad, mut used) = (0, Vec::new(), vec![0usize; allowed.len()]);
        for ent in fs::read_dir(dir).unwrap().flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if !name.ends_with(".rs") || name == "vaultfs.rs" {
                continue;
            }
            files += 1;
            for (n, l) in code(&fs::read_to_string(ent.path()).unwrap()) {
                let t = l.trim_start();
                if t.starts_with("//") || t.starts_with('*') || t.starts_with("/*") || l.contains("vaultfs::") {
                    continue;
                }
                let hit = reads.iter().any(|r| l.contains(r)) || (l.contains("OpenOptions::new()") && l.contains(".read(true)"));
                if !hit {
                    continue;
                }
                match allowed.iter().position(|(f, needle, _)| *f == name && l.contains(needle)) {
                    Some(i) => used[i] += 1,
                    None => bad.push(format!("{name}:{n}: {}", l.trim())),
                }
            }
        }
        assert!(files > 30, "scanned {files} files");
        assert!(bad.is_empty(), "path-based reads outside vaultfs (route them through vaultfs::Vault::read / open_read, or allow-list a NON-vault path with a reason):\n{}", bad.join("\n"));
        for (i, (f, needle, why)) in allowed.iter().enumerate() {
            assert!(used[i] > 0, "stale allow-list entry {f}: {needle:?} ({why})");
        }
    }
}

#[cfg(test)]
mod agent_recovery_tests {
    use super::*;

    /// Settings › Agent access learns whether File recovery is on for this vault (agent
    /// edits are refused while it is off; the page says so next to the Edit mode)
    #[test]
    fn agent_settings_say_whether_file_recovery_is_on_for_the_vault() {
        let d = std::env::temp_dir().join(format!("agentfr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(".obsidian")).unwrap();
        let key = mcp::cfg::Key::of(&d);
        assert_eq!(agent_report(&key, &d)["fileRecovery"], serde_json::json!(true), "on by default");
        std::fs::write(d.join(settings::CORE_REL), r#"{"file-recovery":false}"#).unwrap();
        assert_eq!(agent_report(&key, &d)["fileRecovery"], serde_json::json!(false));
        std::fs::write(d.join(settings::CORE_REL), r#"{"file-recovery":true}"#).unwrap();
        assert_eq!(agent_report(&key, &d)["fileRecovery"], serde_json::json!(true));
        let _ = std::fs::remove_dir_all(&d);
    }
}
