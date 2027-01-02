// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* basescmd.rs — the host side of Bases P2 (SPEC §4.3, §4.5, §4.6): the vault
   IO the pure engine in bases/ may not do, plus the open-base handles and the
   windowed query the table view pulls rows from.

   - Dataset (BASES-SEM-1, 41, 42): one walk of the vault through vaultfs
     (fd-relative, O_NOFOLLOW: a symlinked file or directory is neither file
     nor dir, so it is never a row and never followed — at launch and live
     alike); dot segments (config dir included) are skipped. Notes (`.md`)
     are read (capped, invalid UTF-8 → U+FFFD in the engine, a UTF-16 or a
     zero-byte note is a row without properties); every other file is stat
     only (size from the stat, no bytes held).
   - The snapshot is refreshed incrementally: a rescan stats every file and
     re-reads only notes whose size or mtime moved (SPEC §4.7 budget).
   - Handles: `open` parses a `.base` (banner on error), `query` runs the view
     once per (snapshot generation, view, this, search) and answers every
     scroll from that cached result, returning only `lines[from..to]`
     (IPC is O(visible), §4.6).
   - BASES-UI-58: a requested view name that no longer exists falls back to
     the first view and reports the missing name (one-line notice in the UI).
   - BASES-FMT-67: `columnSize: {id: px}` is handed out as column widths.
   - BASES-FMT-40 v2: date cells render as plain locale text (DateStyle::Locale).

   No Tauri types in here: main.rs wraps these as commands, the unit tests
   drive them directly. */

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde_json::{json, Value as J};

use opensidian_lib::bases::expr::value::DateStyle;
use opensidian_lib::bases::query::{count_text, run_view, Cell, Cover, FileTable, Line, Rendered, VaultFile};
use opensidian_lib::bases::schema::{parse_base, BaseDef, BaseError};
use opensidian_lib::comments::index::{has_comment_name, is_comment_file};
use crate::vaultfs;

/// Bases P3: bases_edit / bases_filter_rows / bases_csv / bases_new_item
pub mod edit;

/// per-note read cap: SEM-42 asks for a 1 MB / 5000-key frontmatter to parse
pub const NOTE_MAX: u64 = 8 << 20;
/// a `.base` larger than this is refused with a banner
pub const BASE_MAX: u64 = 4 << 20;
/// dataset bound (the walk stops adding rows past this many files)
pub const FILES_MAX: usize = 200_000;
/// window bound per query (the UI asks for ≤ ~45 + overscan)
pub const WINDOW_MAX: usize = 1000;
/// vault snapshots kept at once (one per open vault root)
const SNAPS_MAX: usize = 8;

#[derive(Clone, Debug, PartialEq)]
struct Ent {
    size: u64,
    mtime: i64,
    ctime: i64,
    /// note bytes (md only); None for stat-only files
    bytes: Option<Vec<u8>>,
}

#[derive(Default)]
struct Snapshot {
    files: BTreeMap<String, Ent>,
    gen: u64,
    types: HashMap<String, String>,
    /// goal bases-p2b perf: the vault's own inotify walk gate (watcher.rs) — a fresh query rescans
    /// only when a vault event arrived since the last walk (or the gate cannot tell: polling)
    gate: crate::watcher::Gate,
    walked: Option<std::time::Instant>,
    /// wall clock (ms) at the start of the last walk: an entry whose mtime is not clearly older is
    /// "racily clean" (git): a same-size rewrite inside the mtime granularity would look unchanged,
    /// so it is re-read and compared by bytes on the next walk
    walk_ms: i64,
}

/// a fresh query walks at least this often even when the gate saw nothing (a mount that does not
/// deliver inotify still converges) — the note watcher's SAFETY_TICKS × TICK_MS
const RESCAN_MAX: std::time::Duration = std::time::Duration::from_secs(30);

/// mtime granularity margin for the racy-clean re-read (coarse fs clocks: ext4 jiffies, FAT 2 s)
const RACY_MS: i64 = 2000;

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn is_md(p: &str) -> bool {
    p.rsplit_once('.').map(|(_, e)| e.eq_ignore_ascii_case("md")).unwrap_or(false)
}

/// every visible regular file of the vault, stat only: (vault path, size).
/// Symlinks are neither file nor dir for walk_tree, so they are skipped and
/// never descended (SEM-41); a dot segment is skipped (SEM-1, config dir).
fn walk(root: &Path) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    vaultfs::walk_tree(root, vaultfs::MAX_WALK_DEPTH, |e, _| {
        if out.len() >= FILES_MAX {
            return false;
        }
        let Some(n) = e.name.to_str() else { return false };
        if n.starts_with('.') {
            return false;
        }
        let Some(ft) = e.ft else { return false };
        if ft.is_dir() {
            return true;
        }
        if ft.is_file() && e.rel.to_str().is_some() {
            out.push((vaultfs::rel_slash(&e.rel), e.len));
        }
        false
    });
    out
}

fn is_comment(path: &str, e: &Ent) -> bool {
    let (Some(name), Some(b)) = (path.strip_suffix(".md").filter(|n| has_comment_name(n)), &e.bytes) else { return false };
    std::str::from_utf8(b).is_ok_and(|s| is_comment_file(name, s))
}

impl Snapshot {
    /// the fresh-query rescan (goal bases-p2b perf: the stat walk of 5000 notes was ~40 ms of every
    /// open). Walks when the walk gate saw a vault event since the last walk (a dir rename re-arms
    /// it and walks), on the first call, or after RESCAN_MAX. The gate skips dot names, so the
    /// property types (config dir) are compared on their own — one small read.
    fn refresh_if_moved(&mut self, root: &Path, counter: &mut u64) -> bool {
        let moved = self.gate.wants_walk(root); // always asked: it drains its queue
        let stale = self.walked.is_none_or(|t| t.elapsed() >= RESCAN_MAX);
        if moved || stale || self.gen == 0 {
            self.walked = Some(std::time::Instant::now());
            return self.refresh(root, counter);
        }
        let types: HashMap<String, String> = crate::props::types_in(root).into_iter().collect();
        if types != self.types {
            self.types = types;
            *counter += 1;
            self.gen = *counter;
            return true;
        }
        false
    }

    /// rescan `root`; when anything changed (or on the first scan) the
    /// snapshot takes the next value of the process-wide `counter`, so a
    /// generation never repeats across vaults. Returns whether it changed.
    fn refresh(&mut self, root: &Path, counter: &mut u64) -> bool {
        let first = self.gen == 0;
        let Ok(v) = vaultfs::Vault::open(root) else {
            let changed = !self.files.is_empty() || first;
            self.files.clear();
            if changed { *counter += 1; self.gen = *counter; }
            return changed;
        };
        let racy_before = self.walk_ms - RACY_MS;
        self.walk_ms = now_ms();
        let mut next = BTreeMap::new();
        let mut changed = false;
        for (p, len) in walk(root) {
            let rel = Path::new(&p);
            let Ok(st) = v.p_stat(rel) else { continue };
            if st.kind != "file" {
                continue;
            }
            let old = self.files.remove(&p);
            let same = old.as_ref().map(|o| o.size == st.size && o.mtime == st.mtime_ms && o.ctime == st.ctime_ms).unwrap_or(false);
            let racy = same && old.as_ref().is_some_and(|o| o.mtime.max(o.ctime) >= racy_before);
            let ent = if same && !racy {
                old.unwrap()
            } else if racy {
                let mut o = old.unwrap();
                if o.bytes.is_some() {
                    let now = v.read(rel, NOTE_MAX).unwrap_or_default();
                    if o.bytes.as_deref() != Some(&now[..]) {
                        changed = true;
                        o.bytes = Some(now);
                    }
                }
                o
            } else {
                changed = true;
                let bytes = if is_md(&p) { Some(v.read(rel, NOTE_MAX).unwrap_or_default()) } else { None };
                Ent { size: if st.size > 0 { st.size } else { len }, mtime: st.mtime_ms, ctime: st.ctime_ms, bytes }
            };
            next.insert(p, ent);
        }
        if !self.files.is_empty() {
            changed = true; // removed files
        }
        self.files = next;
        let types: HashMap<String, String> = crate::props::types_in(root).into_iter().collect();
        if types != self.types {
            self.types = types;
            changed = true;
        }
        if changed || first {
            *counter += 1;
            self.gen = *counter;
        }
        changed
    }

    fn table(&self, tz: jiff::tz::TimeZone, now_ms: f64) -> FileTable {
        // #781: comment files are not rows, and their tags, links and tasks (quoted text) count nowhere
        let files: Vec<VaultFile> = self.files.iter().filter(|(p, e)| !is_comment(p, e)).map(|(p, e)| VaultFile {
            path: p.clone(),
            ctime_ms: e.ctime as f64,
            mtime_ms: e.mtime as f64,
            bytes: e.bytes.clone().unwrap_or_default(),
        }).collect();
        let mut t = FileTable::new(&files, tz, now_ms);
        for (p, e) in &self.files {
            if e.bytes.is_none() {
                t.set_size(p, e.size as f64);
            }
        }
        t.set_types(self.types.clone());
        t
    }
}

/// query cache key: everything the rendered result depends on
#[derive(Clone, Debug, PartialEq)]
struct Key {
    gen: u64,
    def_gen: u64,
    view: usize,
    this: Option<String>,
    search: String,
    tz: String,
}

struct Open {
    path: String,
    /// Some(n): `path` is a note and the base is its `n`th ```base fence
    fence: Option<usize>,
    def: Result<BaseDef, BaseError>,
    def_gen: u64,
    cache: Option<(Key, Rendered, Vec<usize>)>,
}

#[derive(Default)]
struct State {
    snaps: HashMap<PathBuf, Snapshot>,
    gen: u64,
    handles: HashMap<u64, Open>,
    next: u64,
}

/// Test isolation (goal merge-648): `State.snaps` is process-wide and cleared whenever a new
/// root would exceed SNAPS_MAX, and bases_scroll_survives_snapshot_eviction clears it on purpose.
/// The unit tests run in parallel threads and each opens its own vault, so a clear could land
/// between two calls of another test and reset its generation (seen in a merged-head gate:
/// bases_live_folder_rename_and_back, w2 rebuilt at basescmd.rs warm-once assert). Every test that
/// touches the snapshot state holds this lock, so each one sees only its own evictions.
#[cfg(test)]
pub(crate) fn test_iso() -> std::sync::MutexGuard<'static, ()> {
    static M: Mutex<()> = Mutex::new(());
    M.lock().unwrap_or_else(|e| e.into_inner())
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(State { next: 1, ..Default::default() }))
}

fn lock() -> std::sync::MutexGuard<'static, State> {
    state().lock().unwrap_or_else(|e| e.into_inner())
}

/// vault path of a `.base` (relative, '/'-separated, no `..`, no dot segment)
fn base_rel(path: &str) -> Result<&str, String> {
    let p = path.trim_start_matches('/');
    if p.is_empty() || p.split('/').any(|s| s.is_empty() || s == "." || s == ".." || s.starts_with('.')) {
        return Err(format!("not a vault path: {path}"));
    }
    if !p.to_ascii_lowercase().ends_with(".base") {
        return Err(format!("not a .base file: {path}"));
    }
    Ok(p)
}

/// where a handle's base source lives: a `.base` file, or the `nth`
/// ```` ```base ```` fence of a note (BASES-FMT-43 / UI-32)
#[derive(Clone, Debug, PartialEq)]
pub struct Src {
    pub rel: String,
    pub fence: Option<usize>,
}

impl Src {
    /// the base source text (a fence: its inner lines), read through vaultfs
    pub fn read(&self, root: &Path) -> Result<String, String> {
        match self.fence {
            None => vaultfs::read(root, Path::new(&self.rel), BASE_MAX).map(|b| String::from_utf8_lossy(&b).into_owned()).map_err(|e| format!("Unable to read your base file: {e}")),
            Some(n) => {
                let b = vaultfs::read(root, Path::new(&self.rel), NOTE_MAX).map_err(|e| format!("Unable to read your base file: {e}"))?;
                opensidian_lib::bases::write::fence_src(&String::from_utf8_lossy(&b), n).ok_or_else(|| format!("base block {n} not found"))
            }
        }
    }
}

fn read_base(root: &Path, rel: &str) -> Result<BaseDef, BaseError> {
    read_src(root, &Src { rel: rel.to_string(), fence: None })
}

fn read_src(root: &Path, src: &Src) -> Result<BaseDef, BaseError> {
    match src.read(root) {
        Ok(s) => parse_base(&s),
        Err(banner) => Err(BaseError { banner, line: 1, col: 1 }),
    }
}

fn def_json(path: &str, def: &Result<BaseDef, BaseError>) -> J {
    match def {
        Ok(d) => json!({
            "path": path,
            "views": d.views.iter().map(|v| json!({"name": v.name, "type": v.kind})).collect::<Vec<_>>(),
            "notices": d.notices,
            "error": J::Null,
        }),
        Err(e) => json!({
            "path": path,
            "views": [],
            "notices": [],
            "error": {"banner": e.banner, "line": e.line, "col": e.col},
        }),
    }
}

/// bases_open: parse the `.base` at `path` and hand out a handle (or, with
/// `handle`, re-read it into that handle: the D-5 external reapply path keeps
/// the handle, its view and the UI's scroll).
pub fn open(root: &Path, path: &str, handle: Option<u64>) -> Result<J, String> {
    let rel = base_rel(path)?.to_string();
    open_at(root, Src { rel, fence: None }, handle)
}

/// bases_open_src (BASES-UI-32 / FMT-43): a handle on the `nth` (0-based)
/// ```` ```base ```` fence of the note `md`. The fence source is re-read from
/// the note on every (re)open; `this` defaults to the host note (SEM-19) and
/// edits write back into that fence only (D-3, write::apply_fence).
pub fn open_src(root: &Path, md: &str, nth: usize, handle: Option<u64>) -> Result<J, String> {
    let rel = md_rel(md)?.to_string();
    open_at(root, Src { rel, fence: Some(nth) }, handle)
}

/// vault path of a note (relative, '/'-separated, no `..`, no dot segment)
fn md_rel(path: &str) -> Result<&str, String> {
    let p = path.trim_start_matches('/');
    if p.is_empty() || p.contains(['\\', '\0']) || p.split('/').any(|s| s.is_empty() || s == "." || s == ".." || s.starts_with('.')) {
        return Err(format!("not a vault path: {path}"));
    }
    if !is_md(p) {
        return Err(format!("not a note: {path}"));
    }
    Ok(p)
}

fn open_at(root: &Path, src: Src, handle: Option<u64>) -> Result<J, String> {
    let def = read_src(root, &src);
    let mut st = lock();
    let h = match handle.filter(|h| st.handles.contains_key(h)) {
        Some(h) => {
            let o = st.handles.get_mut(&h).unwrap();
            if o.def != def || o.fence != src.fence || o.path != src.rel {
                o.def_gen += 1;
                o.cache = None;
            }
            o.def = def;
            o.path = src.rel;
            o.fence = src.fence;
            h
        }
        None => {
            let h = st.next;
            st.next += 1;
            st.handles.insert(h, Open { path: src.rel, fence: src.fence, def, def_gen: 0, cache: None });
            h
        }
    };
    let o = &st.handles[&h];
    let mut j = def_json(&o.path, &o.def);
    j["handle"] = json!(h);
    j["defGen"] = json!(o.def_gen);
    j["fence"] = json!(o.fence);
    Ok(j)
}

/// bases_list: every `.base` in the vault (the explorer lists them with the
/// BASE tag, BASES-UI-5, and the quick switcher offers them). Same walk as the
/// dataset: no symlink, no dot segment. Sorted.
pub fn list(root: &Path) -> Vec<String> {
    let mut out: Vec<String> = walk(root).into_iter().map(|(p, _)| p).filter(|p| p.to_ascii_lowercase().ends_with(".base")).collect();
    out.sort();
    out
}

/// bases_create (BASES-UI-1..4): a new EMPTY `.base` (0 bytes: one table
/// view, `file name` column, all vault files — FMT-2) in `folder` ("" = vault
/// root), named `Untitled.base`, else the first free `Untitled N.base`.
/// Created O_EXCL|O_NOFOLLOW through vaultfs, so an existing entry (a
/// symlink included) is never overwritten; the folder must exist.
pub fn create(root: &Path, folder: &str) -> Result<String, String> {
    let dir = folder.trim_matches('/');
    if !dir.is_empty() && dir.split('/').any(|s| s.is_empty() || s == "." || s == ".." || s.starts_with('.') || s.contains('\\') || s.contains('\0')) {
        return Err(format!("not a vault folder: {folder}"));
    }
    let v = vaultfs::Vault::open(root).map_err(|e| e.to_string())?;
    for i in 0..1000 {
        let name = if i == 0 { "Untitled.base".to_string() } else { format!("Untitled {i}.base") };
        let p = if dir.is_empty() { name } else { format!("{dir}/{name}") };
        match v.create_new(Path::new(&p), false) {
            Ok(_) => return Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(vaultfs::plugin_err("create", &p, &e)),
        }
    }
    Err("Could not find a free name for the new base".into())
}

/// drop a handle (the leaf closed)
pub fn close(handle: u64) {
    lock().handles.remove(&handle);
}

/// what one query asks for
pub struct Ask<'a> {
    pub handle: u64,
    pub view: Option<&'a str>,
    pub this: Option<&'a str>,
    pub from: usize,
    pub to: usize,
    pub search: &'a str,
    pub tz: &'a str,
    /// rescan the vault first (open, vault-changed); false = scroll
    pub fresh: bool,
    pub now_ms: f64,
    /// D-1: basesnet::allowed (grant + remote media); false = placeholders only
    pub remote_ok: bool,
}

/// BASES-UI-14 [1.15.0]: search matching folds case AND diacritics on both
/// sides — lower-case, then NFD with the combining marks stripped. No
/// normalisation crate: precomposed Latin letters (Latin-1 Supplement +
/// Latin Extended-A, whose canonical decomposition is base letter + marks)
/// map to their base letter and combining marks (U+0300..U+036F) drop;
/// letters without a decomposition (ø, æ, ß, đ, ł) stay as they are, as NFD
/// leaves them.
pub fn search_fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.to_lowercase().chars() {
        if ('\u{300}'..='\u{36f}').contains(&c) {
            continue;
        }
        out.push(fold_char(c));
    }
    out
}

fn fold_char(c: char) -> char {
    match c {
        'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'ď' => 'd',
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ĥ' => 'h',
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' => 'i',
        'ĵ' => 'j',
        'ķ' => 'k',
        'ĺ' | 'ļ' | 'ľ' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ò'..='ö' | 'ō' | 'ŏ' | 'ő' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' => 's',
        'ţ' | 'ť' => 't',
        'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
        'ŵ' => 'w',
        'ý' | 'ÿ' | 'ŷ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        _ => c,
    }
}

/// indexes into `r.lines` of the lines a search keeps: data rows whose
/// cells contain the needle (case- and diacritic-insensitive), the group headings that
/// still have a kept row, and summary lines. Empty needle = every line.
fn search_lines(r: &Rendered, needle: &str) -> Vec<usize> {
    let n = search_fold(needle.trim());
    if n.is_empty() {
        return (0..r.lines.len()).collect();
    }
    let mut out = Vec::new();
    let mut pending_group: Option<usize> = None;
    for (i, l) in r.lines.iter().enumerate() {
        match l {
            Line::Group(_) => pending_group = Some(i),
            Line::Summary(_) => {}
            Line::Row(_, cells) => {
                if cells.iter().any(|c| search_fold(c).contains(&n)) {
                    if let Some(g) = pending_group.take() {
                        out.push(g);
                    }
                    out.push(i);
                }
            }
        }
    }
    out
}

/// cell model JSON. D-1: an image cell carries a loadable source ONLY when it
/// is an http(s) URL and the vault's remote grant + remote media are on
/// (`remote_ok`), or a vault-relative path that stays inside the vault (the UI
/// resolves it through the vault image resolver). Everything else is the
/// placeholder: `blocked` = "remote" | "scheme" | "outside", no source at all.
fn cell_json(text: &str, k: Option<&Cell>, remote_ok: bool) -> J {
    match k {
        None | Some(Cell::Text) => json!({"t": "text", "v": text}),
        Some(Cell::Check(b)) => json!({"t": "check", "v": text, "on": b}),
        Some(Cell::Chips(c)) => json!({"t": "chips", "v": text, "chips": c}),
        Some(Cell::Link(p)) => json!({"t": "link", "v": text, "path": p}),
        Some(Cell::Img(src)) => match img_source(src) {
            Img::Web if remote_ok => json!({"t": "img", "v": text, "src": src.trim()}),
            Img::Web => json!({"t": "img", "v": text, "blocked": "remote"}),
            Img::Scheme => json!({"t": "img", "v": text, "blocked": "scheme"}),
            Img::Outside => json!({"t": "img", "v": text, "blocked": "outside"}),
            Img::Vault(p) => json!({"t": "img", "v": text, "path": p}),
        },
        Some(Cell::Err) => json!({"t": "err", "v": text}),
    }
}

#[derive(Debug, PartialEq)]
enum Img {
    /// http(s) or protocol-relative: a remote load (D-1)
    Web,
    /// any other scheme (file:, data:, javascript:, …): never loaded
    Scheme,
    /// a path escaping the vault or naming a hidden/config path: never loaded
    Outside,
    /// a vault-relative path
    Vault(String),
}

fn img_source(src: &str) -> Img {
    let s = src.trim();
    let low = s.to_ascii_lowercase();
    if low.starts_with("//") || low.starts_with("http://") || low.starts_with("https://") {
        return Img::Web;
    }
    if is_remote(s) || low.starts_with("data:") || low.starts_with("blob:") || low.starts_with("app:") {
        return Img::Scheme;
    }
    let p = s.trim_start_matches('/');
    if p.is_empty() || s.contains('\\') || s.contains('\0') || (s.len() > 1 && s.as_bytes()[1] == b':') || p.split('/').any(|seg| seg == ".." || seg == "." || seg.starts_with('.')) {
        return Img::Outside;
    }
    Img::Vault(p.to_string())
}

/// an image source that would leave the machine (D-1): anything with a
/// scheme other than a vault-local one, or protocol-relative `//host`
pub fn is_remote(src: &str) -> bool {
    let s = src.trim().to_ascii_lowercase();
    if s.starts_with("//") {
        return true;
    }
    match s.split_once(':') {
        Some((scheme, _)) => scheme.len() > 1 && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) && !matches!(scheme, "app" | "data" | "blob"),
        None => false,
    }
}

/// a card cover (BASES-UI-27) as the UI draws it: {k: "img", path} (vault
/// image, resolved by the UI's vault image resolver), {k: "img", src} (remote,
/// only with the D-1 grant), {k: "color", v}, {k: "none"} (blank placeholder)
/// or {k: "blocked", blocked} (remote before consent / other scheme / outside:
/// the placeholder, no source at all, so nothing can load).
fn cover_json(c: &Cover, remote_ok: bool) -> J {
    match c {
        Cover::None => json!({"k": "none"}),
        Cover::Color(v) => json!({"k": "color", "v": v}),
        Cover::Vault(p) => json!({"k": "img", "path": p}),
        Cover::Src(s) => match img_source(s) {
            Img::Web if remote_ok => json!({"k": "img", "src": s.trim()}),
            Img::Web => json!({"k": "blocked", "blocked": "remote"}),
            Img::Scheme => json!({"k": "blocked", "blocked": "scheme"}),
            Img::Outside => json!({"k": "blocked", "blocked": "outside"}),
            // a vault-looking source the vault did not resolve to an image
            Img::Vault(_) => json!({"k": "none"}),
        },
    }
}

/// the cards / list settings of a view with the stock defaults filled in
/// (BASES-UI-25: card size 200, cover, ratio 1; UI-30: bullet, no indent, ", ");
/// `image` = the property id as written-normalised, null when unset
fn layout_json(view: &opensidian_lib::bases::schema::View) -> J {
    let l = &view.layout;
    json!({
        "image": l.image,
        "imageFit": l.image_fit.as_deref().unwrap_or("cover"),
        "imageAspectRatio": l.image_aspect_ratio.unwrap_or(1.0),
        "cardSize": l.card_size.unwrap_or(200.0),
        "markers": l.markers.as_deref().unwrap_or("bullet"),
        "indentProperties": l.indent_properties.unwrap_or(false),
        "separator": l.separator.as_deref().unwrap_or(", "),
    })
}

/// the JSON window of a rendered view
fn window_json(r: &Rendered, keep: &[usize], def: &BaseDef, view_ix: usize, from: usize, to: usize, remote_ok: bool) -> J {
    let view = &def.views[view_ix];
    // a trailing summary line over all rows is the table footer, not a row
    let (body, footer) = match keep.last().map(|&i| &r.lines[i]) {
        Some(Line::Summary(c)) if !keep.is_empty() && search_is_footer(r, keep) => (&keep[..keep.len() - 1], Some(c.clone())),
        _ => (keep, None),
    };
    let total = body.len();
    let from = from.min(total);
    let to = to.clamp(from, total).min(from + WINDOW_MAX);
    let lines: Vec<J> = body[from..to].iter().map(|&i| match &r.lines[i] {
        Line::Group(g) => json!({"k": "group", "text": g}),
        Line::Summary(c) => json!({"k": "sum", "cells": c}),
        Line::Row(p, cells) => {
            let kinds = r.kinds.get(p);
            let mut row = json!({"k": "row", "path": p, "cells": cells.iter().enumerate().map(|(ci, t)| cell_json(t, kinds.and_then(|k| k.get(ci)), remote_ok)).collect::<Vec<_>>()});
            if let Some(c) = r.covers.get(p) {
                row["cover"] = cover_json(c, remote_ok);
            }
            row
        }
    }).collect();
    let widths: Vec<J> = r.columns.iter().map(|c| match view.column_size.iter().find(|(k, _)| k == c) {
        Some((_, px)) => json!(px),
        None => J::Null,
    }).collect();
    let rows = body.iter().filter(|&&i| matches!(r.lines[i], Line::Row(..))).count();
    // cards / list (goal bases-p5): the positions of the non-row lines (group headings "g", group
    // summaries "s") of the WHOLE result, so the page lays the virtual flow out without fetching
    // every line (O(groups)); the table has fixed-height lines and needs none
    let marks: Vec<J> = if view.kind == "table" { Vec::new() } else {
        body.iter().enumerate().filter_map(|(ix, &i)| match &r.lines[i] {
            Line::Group(_) => Some(json!([ix, "g"])),
            Line::Summary(_) => Some(json!([ix, "s"])),
            Line::Row(..) => None,
        }).collect()
    };
    json!({
        "marks": marks,
        "count": rows,
        "countText": count_text(rows),
        "headers": r.headers,
        "columns": r.columns,
        "formula": r.columns.iter().map(|c| c.starts_with("formula.")).collect::<Vec<_>>(),
        "widths": widths,
        "total": total,
        "from": from,
        "lines": lines,
        "footer": footer,
        "layout": layout_json(view),
    })
}

/// the last kept line is the all-rows footer when the unfiltered result ends
/// with a summary line (run_view appends the footer last in both layouts)
fn search_is_footer(r: &Rendered, keep: &[usize]) -> bool {
    matches!(r.lines.last(), Some(Line::Summary(_))) && keep.last() == Some(&(r.lines.len() - 1))
}

/// bases_query: one window of a view's rendered lines.
/// The parsed table of the last (vault, snapshot generation, time zone), reused by every query
/// until the snapshot changes (goal bases-p2b perf: parsing 5000 notes' frontmatter, tags and
/// links was ~250 ms of EVERY open in the debug build). Thread-local because FileTable holds
/// Rc values (not Send); the commands run on one thread, another thread just builds its own.
struct TableCache { root: PathBuf, gen: u64, tz: String, t: FileTable }
thread_local! {
    static TABLE: std::cell::RefCell<Option<TableCache>> = const { std::cell::RefCell::new(None) };
}

fn with_table<R>(root: &Path, snap: &Snapshot, tz: &str, now_ms: f64, f: impl FnOnce(&FileTable) -> R) -> R {
    TABLE.with(|c| {
        let mut c = c.borrow_mut();
        let hit = c.as_ref().is_some_and(|x| x.gen == snap.gen && x.tz == tz && x.root == root);
        if !hit {
            *c = None; // drop the old table before building the next (one in memory at a time)
            let zone = jiff::tz::TimeZone::get(tz).unwrap_or(jiff::tz::TimeZone::UTC);
            *c = Some(TableCache { root: root.to_path_buf(), gen: snap.gen, tz: tz.to_string(), t: snap.table(zone, now_ms) });
        }
        let x = c.as_mut().unwrap();
        x.t.set_now(now_ms);
        f(&x.t)
    })
}

/// bases_warm (goal bases-p2b perf, SPEC §4.7 "warm index"): rescan the vault when asked (or on the
/// first call) and build the parsed table of the current snapshot now, at idle, so the next open of a
/// base pays only run_view + the window. Same thread-local cache as query (both run on the command
/// thread). Returns {gen, built, ms}.
pub fn warm(root: &Path, tz: &str, now_ms: f64, rescan: bool) -> J {
    let t0 = std::time::Instant::now();
    let mut st = lock();
    let State { snaps, gen: counter, .. } = &mut *st;
    if !snaps.contains_key(root) {
        if snaps.len() >= SNAPS_MAX {
            snaps.clear();
        }
        snaps.insert(root.to_path_buf(), Snapshot::default());
    }
    let snap = snaps.get_mut(root).unwrap();
    if rescan || snap.gen == 0 {
        snap.refresh_if_moved(root, counter);
    }
    let built = TABLE.with(|c| !c.borrow().as_ref().is_some_and(|x| x.gen == snap.gen && x.tz == tz && x.root == root));
    with_table(root, snap, tz, now_ms, |_| ());
    json!({"gen": snap.gen, "built": built, "ms": (t0.elapsed().as_secs_f64() * 1000.0).round()})
}

pub fn query(root: &Path, a: &Ask) -> Result<J, String> {
    let t0 = std::time::Instant::now(); // "ms" = server time of this window (census breakdown, goal bases-p2b)
    let mut st = lock();
    let State { snaps, handles, gen: counter, .. } = &mut *st;
    let o = handles.get_mut(&a.handle).ok_or("base handle closed")?;
    let def = match &o.def {
        Ok(d) => d.clone(),
        Err(e) => return Ok(json!({"error": {"banner": e.banner, "line": e.line, "col": e.col}})),
    };
    if def.views.is_empty() {
        return Ok(json!({"error": {"banner": "No views", "line": 1, "col": 1}}));
    }
    // BASES-UI-58: a missing view name falls back to the first view
    let (view_ix, missing) = match a.view {
        None | Some("") => (0, None),
        Some(n) => match def.views.iter().position(|v| v.name == n) {
            Some(i) => (i, None),
            None => (0, Some(n.to_string())),
        },
    };
    let mut key = Key { gen: 0, def_gen: o.def_gen, view: view_ix, this: a.this.map(str::to_string), search: a.search.to_string(), tz: a.tz.to_string() };
    // a scroll (not fresh) is answered from the handle's cached result of the same ask, whatever
    // happened to the vault snapshot meanwhile (goal bases-p5: with more open vaults than
    // SNAPS_MAX the snapshot map is cleared, and a scroll then rescanned the vault — the P2
    // "scroll does not rescan" contract). Only a fresh query (open / vault changed) rescans.
    let scroll_hit = !a.fresh && o.cache.as_ref().is_some_and(|c| Key { gen: c.0.gen, ..key.clone() } == c.0);
    if scroll_hit {
        key.gen = o.cache.as_ref().unwrap().0.gen;
    } else {
        if !snaps.contains_key(root) {
            if snaps.len() >= SNAPS_MAX {
                snaps.clear();
            }
            snaps.insert(root.to_path_buf(), Snapshot::default());
        }
        let snap = snaps.get_mut(root).unwrap();
        if a.fresh || snap.gen == 0 {
            snap.refresh_if_moved(root, counter);
        }
        key.gen = snap.gen;
        if o.cache.as_ref().map(|c| c.0 != key).unwrap_or(true) {
            let this = a.this.map(str::to_string).unwrap_or_else(|| o.path.clone());
            let r = with_table(root, snap, a.tz, a.now_ms, |t| run_view(t, &def, view_ix, Some(&this), DateStyle::Locale));
            let r = match r {
                Ok(r) => r,
                Err(banner) => return Ok(json!({"error": {"banner": banner, "line": 1, "col": 1}, "view": def.views[view_ix].name, "viewIx": view_ix, "missing": missing})),
            };
            let keep = search_lines(&r, a.search);
            o.cache = Some((key.clone(), r, keep));
        }
    }
    let gen = key.gen;
    let (_, r, keep) = o.cache.as_ref().unwrap();
    let mut j = window_json(r, keep, &def, view_ix, a.from, a.to, a.remote_ok);
    j["view"] = json!(def.views[view_ix].name);
    j["viewIx"] = json!(view_ix);
    j["viewType"] = json!(def.views[view_ix].kind);
    j["sorts"] = json!(def.views[view_ix].sort.len());   // the Sort badge (UI-7)
    j["missing"] = json!(missing);
    j["gen"] = json!(gen);
    j["ms"] = json!((t0.elapsed().as_secs_f64() * 1000.0).round());
    j["error"] = J::Null;
    if def.views[view_ix].kind == "kanban" {
        let (k, n) = kanban_json(r, keep, &def.views[view_ix], a.remote_ok);
        // BASES-UI-53: the count is the rows in VISIBLE columns (all rows without groupBy)
        j["count"] = json!(n);
        j["countText"] = json!(count_text(n));
        j["kanban"] = k;
    }
    Ok(j)
}

/// cards shown per column; the rest is counted (`more`) — a board is not virtualised
const KANBAN_CARDS_MAX: usize = 500;

/// the Kanban board of the cached result (goal bases-p5a, SPEC §2.7a): built by
/// bases::kanban from `Rendered::groups`, restricted to the rows the search keeps.
/// `drop` = what a card drop does (BASES-SEM-27/28): "set" the frontmatter `key`
/// (remove it for the None column), "move" the file (file.folder), "none" (derived key).
fn kanban_json(r: &Rendered, keep: &[usize], view: &opensidian_lib::bases::schema::View, remote_ok: bool) -> (J, usize) {
    use opensidian_lib::bases::kanban::{self, Board, DropKind};
    let mut rows: HashMap<&str, &Vec<String>> = HashMap::new();
    for &i in keep {
        if let Some(Line::Row(p, c)) = r.lines.get(i) {
            rows.insert(p.as_str(), c);
        }
    }
    let card = |p: &str| -> Option<J> {
        let c = rows.get(p)?;
        let kinds = r.kinds.get(p);
        Some(json!({"path": p, "cells": c.iter().enumerate().map(|(ci, t)| cell_json(t, kinds.and_then(|k| k.get(ci)), remote_ok)).collect::<Vec<_>>()}))
    };
    let prop = view.group_by.as_ref().map(|g| g.property.clone());
    let kind = prop.as_deref().map(kanban::drop_kind).unwrap_or(DropKind::None);
    let drop = match kind { DropKind::SetKey => "set", DropKind::Move => "move", DropKind::None => "none" };
    let key = prop.as_deref().filter(|_| kind == DropKind::SetKey).map(|p| p.strip_prefix("note.").unwrap_or(p).to_string());
    let b = kanban::board(view, r);
    let (state, cols, n) = match &b {
        Board::NoGroupBy => ("nogroupby", Vec::new(), rows.len()),
        Board::NoColumns => ("nocolumns", Vec::new(), 0),
        Board::Columns(cs) => {
            let mut n = 0;
            let cols: Vec<J> = cs.iter().map(|c| {
                let cards: Vec<J> = c.rows.iter().filter_map(|p| card(p)).collect();
                n += cards.len();
                let total = cards.len();
                let cards: Vec<J> = cards.into_iter().take(KANBAN_CARDS_MAX).collect();
                json!({
                    "key": c.key,
                    "label": c.label,
                    "value": serde_json::from_str::<J>(&c.value).unwrap_or(J::Null),
                    "count": total,
                    "more": total - cards.len(),
                    "cards": cards,
                })
            }).collect();
            ("columns", cols, n)
        }
    };
    (json!({"state": state, "prop": prop, "key": key, "drop": drop, "columns": cols}), n)
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn vault(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("opensidian-basescmd-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join(".obsidian")).unwrap();
        d
    }

    fn ask(h: u64, view: Option<&str>, from: usize, to: usize) -> Ask<'_> {
        Ask { handle: h, view, this: None, from, to, search: "", tz: "UTC", fresh: true, now_ms: 0.0, remote_ok: false }
    }

    fn names(j: &J) -> Vec<String> {
        j["lines"].as_array().unwrap().iter().filter(|l| l["k"] == "row").map(|l| l["cells"][0]["v"].as_str().unwrap().to_string()).collect()
    }

    /// goal bases-p2b: stage timings of the first window on a 5000-note vault shaped like the harness
    /// mkvault.sh fixture (same folders, keys, mixed types). Not a gate: run with
    /// `cargo test bases_perf_stages -- --ignored --nocapture` to see where the first-rows time goes.
    #[test]
    #[ignore]
    fn bases_perf_stages() {
        let _iso = crate::basescmd::test_iso();
        use std::time::Instant;
        let d = vault("perf");
        let fold = ["Projects", "People", "Journal", "Reading", "Archive/Old"];
        for f in fold { fs::create_dir_all(d.join(f)).unwrap(); }
        let stat = ["todo", "Todo", "TODO", "doing", "done", "", "blocked", "in progress", "Ärger", "zeta"];
        let words = ["alpha", "beta", "Äpfel", "apfel", "Zebra", "zebra", "日本語", "émile", "Émile", "10", "9", "100", "-3"];
        let mut s: u64 = 1337;
        let mut r = |m: u64| { s = (s * 1103515245 + 12345) & 0x7fff_ffff; s % m };
        for i in 0..5000u64 {
            let fo = fold[r(5) as usize];
            let mut b = String::from("---\n");
            if r(10) != 0 { b += &format!("title: {} {i}\n", words[r(words.len() as u64) as usize]); }
            b += &format!("rating: {}\nscore: {}\n", r(2001) as i64 - 1000, r(100));
            b += &format!("due: {:04}-{:02}-{:02}\n", 2020 + r(6), r(12) + 1, r(28) + 1);
            b += &format!("status: \"{}\"\n", stat[r(stat.len() as u64) as usize]);
            if i % 6 == 3 { b += "mixed: [a, b]\n"; } else { b += "mixed: 42\n"; }
            b += "tags:\n  - project\n  - area/work\n";
            if r(4) == 0 { b += &format!("related: \"[[Note {:04}]]\"\n", (i * 7) % 5000); }
            b += &format!("---\n# Note {i:04}\nBody links [[Note {:04}]] and #body/tag.\n", (i * 3 + 1) % 5000);
            fs::write(d.join(fo).join(format!("Note {i:04}.md")), b).unwrap();
        }
        fs::write(d.join("files.base"), "views:\n  - type: table\n    name: Files\n    order:\n      - file.name\n      - file.folder\n      - status\n      - rating\n").unwrap();
        fs::write(d.join("group-status.base"), "views:\n  - type: table\n    name: Grouped\n    groupBy:\n      property: note.status\n      direction: ASC\n    order:\n      - file.name\n      - status\n").unwrap();
        fs::write(d.join("sort-title.base"), "views:\n  - type: table\n    name: Sorted\n    order:\n      - file.name\n      - title\n    sort:\n      - property: note.title\n        direction: ASC\n").unwrap();
        fs::write(d.join("summ-a.base"), "views:\n  - type: table\n    name: Summ\n    order:\n      - file.name\n      - rating\n      - score\n    summaries:\n      rating: Average\n      score: Sum\n").unwrap();
        let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;
        let (mut snap, mut c) = (Snapshot::default(), 0u64);
        let t = Instant::now(); snap.refresh(&d, &mut c); eprintln!("BENCH refresh cold {:.1} ms", ms(t));
        let t = Instant::now(); snap.refresh(&d, &mut c); eprintln!("BENCH refresh warm {:.1} ms", ms(t));
        let t = Instant::now(); let _w = walk(&d); eprintln!("BENCH walk only {:.1} ms", ms(t));
        let t = Instant::now(); let _ty = crate::props::types_in(&d); eprintln!("BENCH types_in {:.1} ms", ms(t));
        let t = Instant::now(); let tb = snap.table(jiff::tz::TimeZone::UTC, 0.0); eprintln!("BENCH table {:.1} ms", ms(t));
        for b in ["files.base", "group-status.base", "sort-title.base", "summ-a.base"] {
            let def = read_base(&d, b).unwrap();
            let t = Instant::now(); let rv = run_view(&tb, &def, 0, Some(b), DateStyle::Locale).unwrap(); let rvm = ms(t);
            let t = Instant::now(); let keep = search_lines(&rv, ""); let slm = ms(t);
            let t = Instant::now(); let wj = window_json(&rv, &keep, &def, 0, 0, 123, false); let wjm = ms(t);
            let bytes = serde_json::to_string(&wj).unwrap().len();
            let mut tot = Vec::new();
            for _ in 0..3 {
                let h = open(&d, b, None).unwrap()["handle"].as_u64().unwrap();
                let t = Instant::now(); query(&d, &ask(h, None, 0, 123)).unwrap(); tot.push(ms(t));
                close(h);
            }
            eprintln!("BENCH {b} run_view {rvm:.1} search {slm:.1} window {wjm:.1} ({bytes} B) query-fresh x3 {:.1}/{:.1}/{:.1} ms", tot[0], tot[1], tot[2]);
        }
        let _ = fs::remove_dir_all(&d);
    }
    #[test]
    fn bases_query_windowed_rows_and_cell_models() {
        let _iso = crate::basescmd::test_iso();
        let d = vault("win");
        for i in 0..120 {
            fs::write(d.join(format!("n{i:03}.md")), format!("---\nnum: {i}\ndone: {}\ntags: [a, b]\nday: 2024-01-31\n---\n", i % 2 == 0)).unwrap();
        }
        fs::write(d.join("pic.png"), [0u8; 77]).unwrap();
        fs::write(d.join("v.base"), "views:\n  - type: table\n    name: All\n    order: [file.name, num, done, tags, day, file.size]\n    columnSize:\n      note.num: 140\n  - type: table\n    name: Second\n").unwrap();
        let o = open(&d, "v.base", None).unwrap();
        assert_eq!(o["error"], J::Null);
        assert_eq!(o["views"][1]["name"], "Second");
        let h = o["handle"].as_u64().unwrap();
        let q = query(&d, &ask(h, Some("All"), 0, 30)).unwrap();
        assert_eq!(q["count"], 122, "120 notes + 2 non-md files (SEM-1)");
        assert_eq!(q["countText"], "122 results");
        assert_eq!(q["lines"].as_array().unwrap().len(), 30, "only the window is returned");
        assert_eq!(q["widths"][1], 140.0, "columnSize applied (FMT-67)");
        assert_eq!(q["widths"][0], J::Null);
        let r0 = &q["lines"][0];
        assert_eq!(r0["cells"][0]["t"], "link");
        assert_eq!(r0["cells"][0]["path"], "n000.md");
        assert_eq!(r0["cells"][2]["t"], "check");
        assert_eq!(r0["cells"][2]["on"], true);
        assert_eq!(r0["cells"][3]["chips"], json!(["a", "b"]));
        assert_eq!(r0["cells"][4]["v"], "01/31/2024", "plain-text locale date cell (FMT-40 v2)");
        // a later window, scroll path (no rescan)
        let mut a = ask(h, Some("All"), 115, 200);
        a.fresh = false;
        let q = query(&d, &a).unwrap();
        assert_eq!(names(&q), ["n115", "n116", "n117", "n118", "n119", "pic.png", "v.base"]);
        assert_eq!(q["lines"][5]["cells"][5]["v"], "77", "non-md size from the stat");
        let _ = fs::remove_dir_all(&d);
    }

    /// #781: comment files are no rows, and what they quote counts nowhere
    #[test]
    fn comments_bases_does_not_list_comment_files() {
        let _iso = crate::basescmd::test_iso();
        let d = vault("comments");
        fs::create_dir_all(d.join("comments")).unwrap();
        fs::write(d.join("a.md"), "a\n").unwrap();
        fs::write(d.join("comments/c-standard.md"), "a note that is called like that\n").unwrap();
        fs::write(d.join("comments/c-k7m2qx9d.md"), "---\ntype: comment\nv: 1\nnote: \"[[a]]\"\nstart: \"x\"\n---\n> - [ ] #quoted [[a]]\n\ntext\n").unwrap();
        fs::write(d.join("v.base"), "views:\n  - type: table\n    name: All\n    order: [file.name, file.backlinks]\n").unwrap();
        let h = open(&d, "v.base", None).unwrap()["handle"].as_u64().unwrap();
        let q = query(&d, &ask(h, Some("All"), 0, 30)).unwrap();
        assert_eq!(names(&q), ["a", "c-standard", "v.base"]);
        assert!(!q.to_string().contains("c-k7m2qx9d"), "not as a backlink either: {q}");
        close(h);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn bases_missing_view_falls_back_to_first() {
        let _iso = crate::basescmd::test_iso();
        let d = vault("ui58");
        fs::write(d.join("a.md"), "").unwrap();
        fs::write(d.join("v.base"), "views:\n  - type: table\n    name: One\n").unwrap();
        let h = open(&d, "v.base", None).unwrap()["handle"].as_u64().unwrap();
        let q = query(&d, &ask(h, Some("Gone"), 0, 10)).unwrap();
        assert_eq!((q["view"].as_str(), q["missing"].as_str(), q["viewIx"].as_u64()), (Some("One"), Some("Gone"), Some(0)));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn bases_live_requery_and_reopen() {
        let _iso = crate::basescmd::test_iso();
        let d = vault("live");
        fs::write(d.join("a.md"), "---\nn: 1\n---\n").unwrap();
        fs::write(d.join("v.base"), "views:\n  - type: table\n    name: T\n    order: [file.name, n]\n").unwrap();
        let h = open(&d, "v.base", None).unwrap()["handle"].as_u64().unwrap();
        assert_eq!(query(&d, &ask(h, None, 0, 10)).unwrap()["count"], 2);
        fs::write(d.join("b.md"), "---\nn: 2\n---\n").unwrap();
        let mut a = ask(h, None, 0, 10);
        a.fresh = false;
        assert_eq!(query(&d, &a).unwrap()["count"], 2, "scroll does not rescan");
        assert_eq!(query(&d, &ask(h, None, 0, 10)).unwrap()["count"], 3, "fresh rescans");
        // external rewrite of the base: same handle, new definition (D-5)
        fs::write(d.join("v.base"), "filters: 'file.ext == \"md\"'\nviews:\n  - type: table\n    name: T\n").unwrap();
        let o = open(&d, "v.base", Some(h)).unwrap();
        assert_eq!(o["handle"].as_u64(), Some(h));
        assert_eq!(query(&d, &ask(h, Some("T"), 0, 10)).unwrap()["count"], 2);
        // invalid YAML: banner with a position, handle kept
        fs::write(d.join("v.base"), "views: [\n").unwrap();
        let o = open(&d, "v.base", Some(h)).unwrap();
        assert!(o["error"]["banner"].as_str().unwrap().starts_with("Unable to parse your base file:"), "{o}");
        assert!(query(&d, &ask(h, None, 0, 10)).unwrap()["error"]["banner"].is_string());
        close(h);
        assert!(query(&d, &ask(h, None, 0, 10)).is_err());
        let _ = fs::remove_dir_all(&d);
    }

    /// goal bases-p2b (baseslive folder-move): a folder rename is ONE directory event; every row
    /// under the old prefix must leave and come back, with the parsed-table cache in between.
    #[test]
    fn bases_live_folder_rename_and_back() {
        let _iso = crate::basescmd::test_iso();
        let d = vault("dirmv");
        fs::create_dir_all(d.join("L")).unwrap();
        for n in ["a", "b", "c"] { fs::write(d.join(format!("L/{n}.md")), "---\nstatus: todo\n---\n").unwrap(); }
        fs::write(d.join("L/g.txt"), "plain\n").unwrap();
        fs::write(d.join("v.base"), "filters:\n  and:\n    - file.inFolder(\"L\")\nviews:\n  - type: table\n    name: All\n    filters:\n      or:\n        - status == \"todo\"\n        - file.ext != \"md\"\n    order: [file.name, status]\n").unwrap();
        let h = open(&d, "v.base", None).unwrap()["handle"].as_u64().unwrap();
        assert_eq!(query(&d, &ask(h, None, 0, 10)).unwrap()["count"], 4);
        for round in 0..3 {
            fs::rename(d.join("L"), d.join("L2")).unwrap();
            let q = query(&d, &ask(h, None, 0, 10)).unwrap();
            assert_eq!(q["count"], 0, "round {round}: L -> L2 empties the view {q}");
            fs::rename(d.join("L2"), d.join("L")).unwrap();
            let q = query(&d, &ask(h, None, 0, 10)).unwrap();
            assert_eq!(q["count"], 4, "round {round}: L2 -> L fills it again {q}");
        }
        // a move into a subfolder and out again (prefix changes, names do not)
        fs::create_dir_all(d.join("M")).unwrap();
        fs::rename(d.join("L"), d.join("M/L")).unwrap();
        assert_eq!(query(&d, &ask(h, None, 0, 10)).unwrap()["count"], 0);
        fs::rename(d.join("M/L"), d.join("L")).unwrap();
        assert_eq!(query(&d, &ask(h, None, 0, 10)).unwrap()["count"], 4);
        // the walk gate: a fresh query with no vault event since the last walk keeps the snapshot
        let g1 = query(&d, &ask(h, None, 0, 10)).unwrap()["gen"].clone();
        let g2 = query(&d, &ask(h, None, 0, 10)).unwrap()["gen"].clone();
        assert_eq!(g1, g2, "no event -> no rescan, same snapshot");
        fs::write(d.join("L/a.md"), "---\nstatus: done\n---\n").unwrap();
        let q = query(&d, &ask(h, None, 0, 10)).unwrap();
        assert!(q["gen"] != g2 && q["count"] == 3, "an edit is an event -> rescan: {q}");
        fs::write(d.join("L/a.md"), "---\nstatus: todo\n---\n").unwrap();
        assert_eq!(query(&d, &ask(h, None, 0, 10)).unwrap()["count"], 4);
        close(h);
        // bases_warm: builds once per snapshot generation, a rescan after a change builds again
        let w = warm(&d, "UTC", 0.0, true);
        let w2 = warm(&d, "UTC", 0.0, false);
        assert_eq!((w2["built"].as_bool(), w2["gen"].as_u64()), (Some(false), w["gen"].as_u64()), "{w} {w2}");
        fs::rename(d.join("L"), d.join("L3")).unwrap();
        let w3 = warm(&d, "UTC", 0.0, true);
        assert!(w3["built"].as_bool().unwrap() && w3["gen"] != w2["gen"], "{w3}");
        let h = open(&d, "v.base", None).unwrap()["handle"].as_u64().unwrap();
        assert_eq!(query(&d, &ask(h, None, 0, 10)).unwrap()["count"], 0, "warm table is the current one");
        close(h);
        let _ = fs::remove_dir_all(&d);
    }

    #[cfg(unix)] // plants vault symlinks with std::os::unix::fs::symlink (the Windows CI compiles these tests)
    #[test]
    fn bases_dataset_no_symlinks_and_encodings() {
        let _iso = crate::basescmd::test_iso();
        let d = vault("sym");
        let out = d.with_extension("outside");
        let _ = fs::remove_dir_all(&out);
        fs::create_dir_all(out.join("dir")).unwrap();
        fs::write(out.join("t.md"), "---\nx: 1\n---\n").unwrap();
        fs::write(out.join("dir/u.md"), "").unwrap();
        std::os::unix::fs::symlink(out.join("t.md"), d.join("flink.md")).unwrap();
        std::os::unix::fs::symlink(out.join("dir"), d.join("dlink")).unwrap();
        fs::write(d.join("real.md"), "").unwrap();
        fs::write(d.join("zero.md"), "").unwrap();
        fs::write(d.join("bad.md"), b"---\nx: \xff\xfe ok\n---\n").unwrap();
        let mut u16 = vec![0xffu8, 0xfe];
        for c in "---\nx: 1\n---\n".encode_utf16() { u16.extend(c.to_le_bytes()); }
        fs::write(d.join("u16.md"), u16).unwrap();
        fs::write(d.join(".hid.md"), "").unwrap();
        fs::write(d.join(".obsidian/app.json"), "{}").unwrap();
        fs::write(d.join("odd #^[]|%'\" name 😀.md"), "").unwrap();
        fs::write(d.join("v.base"), "views:\n  - type: table\n    name: T\n    order: [file.name, x]\n").unwrap();
        let h = open(&d, "v.base", None).unwrap()["handle"].as_u64().unwrap();
        let q = query(&d, &ask(h, None, 0, 100)).unwrap();
        let mut n = names(&q);
        n.sort();
        assert_eq!(n, ["bad", "odd #^[]|%'\" name 😀", "real", "u16", "v.base", "zero"], "symlinks / dot paths are not rows (SEM-41, SEM-1)");
        let bad = q["lines"].as_array().unwrap().iter().find(|l| l["cells"][0]["v"] == "bad").unwrap();
        assert_eq!(bad["cells"][1]["v"], "\u{fffd}\u{fffd} ok", "invalid UTF-8 → U+FFFD (SEM-42)");
        let u = q["lines"].as_array().unwrap().iter().find(|l| l["cells"][0]["v"] == "u16").unwrap();
        assert_eq!(u["cells"][1]["v"], "", "UTF-16 note: a row without properties");
        let _ = fs::remove_dir_all(&d);
        let _ = fs::remove_dir_all(&out);
    }

    /// SPEC §3 D-1: with the grant off, no render model carries a remote source — image(),
    /// html() <img>, an image property; only the placeholder. Escaping paths never load.
    #[test]
    fn bases_remote_blocked_by_default() {
        let _iso = crate::basescmd::test_iso();
        let d = vault("d1");
        fs::write(d.join("a.md"), "---\ncover: http://127.0.0.1:1/cover.png\n---\n").unwrap();
        fs::write(d.join("v.base"), concat!(
            "filters: 'file.ext == \"md\"'\n",
            "formulas:\n",
            "  img: 'image(\"http://127.0.0.1:1/a.png\")'\n",
            "  rel: 'image(\"//127.0.0.1:1/b.png\")'\n",
            "  htm: 'html(\"<img src=http://127.0.0.1:1/c.png><iframe src=http://127.0.0.1:1/iframe></iframe>x\")'\n",
            "  cov: 'image(note.cover)'\n",
            "  esc: 'image(\"../../etc/hostname\")'\n",
            "  fil: 'image(\"file:///etc/hostname\")'\n",
            "  loc: 'image(\"pics/p.png\")'\n",
            "views:\n  - type: table\n    name: T\n    order: [file.name, formula.img, formula.rel, formula.htm, formula.cov, formula.esc, formula.fil, formula.loc]\n",
        )).unwrap();
        let h = open(&d, "v.base", None).unwrap()["handle"].as_u64().unwrap();
        let q = query(&d, &ask(h, None, 0, 10)).unwrap();
        let row = &q["lines"][0]["cells"];
        let out = q["lines"].to_string();
        assert!(!out.contains("http") && !out.contains("127.0.0.1"), "no remote source in the model: {out}");
        assert_eq!([&row[1]["blocked"], &row[2]["blocked"], &row[4]["blocked"]], ["remote", "remote", "remote"], "{row}");
        assert_eq!(row[5]["blocked"], "outside");
        assert_eq!(row[6]["blocked"], "scheme");
        assert_eq!(row[7]["path"], "pics/p.png");
        // grant + remote media on: only the image sources, html stays text (no <img>, no iframe)
        let mut a = ask(h, None, 0, 10);
        a.remote_ok = true;
        let q = query(&d, &a).unwrap();
        let row = &q["lines"][0]["cells"];
        assert_eq!(row[1]["src"], "http://127.0.0.1:1/a.png");
        assert!(!row[3].to_string().contains("http"), "html cell is text only: {}", row[3]);
        assert_eq!(row[5]["blocked"], "outside", "escaping paths never load, grant or not");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn bases_search_and_paths() {
        let _iso = crate::basescmd::test_iso();
        assert!(base_rel("../x.base").is_err());
        assert!(base_rel(".obsidian/x.base").is_err());
        assert!(base_rel("a/x.md").is_err());
        assert_eq!(base_rel("/a/X.BASE"), Ok("a/X.BASE"));
        for (s, want) in [("https://x/y.png", true), ("//x/y.png", true), ("HTTP://x", true), ("pics/a.png", false), ("data:image/png;base64,AA", false), ("C:/x.png", false), ("file:///etc/passwd", true)] {
            assert_eq!(is_remote(s), want, "{s}");
        }
        let d = vault("search");
        for n in ["apple", "banana", "cherry"] { fs::write(d.join(format!("{n}.md")), "").unwrap(); }
        fs::write(d.join("v.base"), "filters: 'file.ext == \"md\"'\nviews:\n  - type: table\n    name: T\n").unwrap();
        let h = open(&d, "v.base", None).unwrap()["handle"].as_u64().unwrap();
        let mut a = ask(h, None, 0, 10);
        a.search = "AN";
        let q = query(&d, &a).unwrap();
        assert_eq!(names(&q), ["banana"]);
        assert_eq!(q["countText"], "1 result");
        let _ = fs::remove_dir_all(&d);
    }

    #[cfg(unix)] // squats a name with std::os::unix::fs::symlink (the Windows CI compiles these tests)
    #[test]
    fn bases_create_is_empty_exclusive_and_listed() {
        let _iso = crate::basescmd::test_iso();
        let d = vault("create");
        fs::create_dir_all(d.join("Projects")).unwrap();
        fs::create_dir_all(d.join(".hid")).unwrap();
        fs::write(d.join(".hid/x.base"), "").unwrap();
        fs::write(d.join("a.md"), "").unwrap();
        fs::write(d.join("pic.png"), [0u8; 9]).unwrap();
        assert_eq!(create(&d, "").unwrap(), "Untitled.base");
        assert_eq!(create(&d, "").unwrap(), "Untitled 1.base");
        assert_eq!(create(&d, "/Projects/").unwrap(), "Projects/Untitled.base");
        assert_eq!(fs::metadata(d.join("Untitled.base")).unwrap().len(), 0, "BASES-UI-4: written empty");
        // an existing entry is never overwritten: a symlink squatting the next name is skipped, not followed
        let out = d.with_extension("outside");
        let _ = fs::remove_dir_all(&out);
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("t"), "keep").unwrap();
        std::os::unix::fs::symlink(out.join("t"), d.join("Untitled 2.base")).unwrap();
        assert_eq!(create(&d, "").unwrap(), "Untitled 3.base");
        assert_eq!(fs::read_to_string(out.join("t")).unwrap(), "keep");
        for bad in ["..", "../x", ".obsidian", "a/.hid", "a//b", "nope"] {
            assert!(create(&d, bad).is_err(), "folder {bad:?}");
        }
        assert_eq!(list(&d), ["Projects/Untitled.base", "Untitled 1.base", "Untitled 3.base", "Untitled.base"], "no dot path, no symlink");
        // the new empty base opens as FMT-2: every vault file a row, one file name column
        let o = open(&d, "Untitled.base", None).unwrap();
        assert_eq!(o["error"], J::Null);
        let h = o["handle"].as_u64().unwrap();
        let q = query(&d, &ask(h, None, 0, 50)).unwrap();
        assert!(names(&q).len() >= 6, "{q}");
        let _ = fs::remove_dir_all(&d);
        let _ = fs::remove_dir_all(&out);
    }

    /// BASES-UI-32 / FMT-43 / SEM-19: a ```base fence opens from its note; `this` is the host
    /// note; an edit writes back into that fence only (rest of the note byte-identical, CRLF kept)
    #[test]
    fn bases_open_src_fence_this_and_writeback() {
        let _iso = crate::basescmd::test_iso();
        let d = vault("p5fence");
        fs::write(d.join("a.md"), "# a\n").unwrap();
        let before = "intro line\r\n```js\r\nlet x = 1;\r\n```\r\n```base\r\nformulas:\r\n  me: 'this.file.basename'\r\nviews:\r\n  - type: table\r\n    name: One\r\n    order: [file.name, formula.me]\r\n```\r\ntail ~~~ text\r\n```base\r\nviews:\r\n  - type: cards\r\n    name: Two\r\n```\r\nend\r\n";
        fs::write(d.join("host.md"), before).unwrap();
        // a standalone base: this = the base file
        fs::write(d.join("v.base"), "formulas:\n  me: 'this.file.basename'\nviews:\n  - type: table\n    name: V\n    order: [file.name, formula.me]\n").unwrap();
        let o = open_src(&d, "host.md", 0, None).unwrap();
        assert!(o["error"].is_null(), "{o}");
        assert_eq!(o["fence"], 0);
        assert_eq!(o["views"][0]["name"], "One");
        let h = o["handle"].as_u64().unwrap();
        let q = query(&d, &ask(h, None, 0, 10)).unwrap();
        assert!(q["lines"].as_array().unwrap().iter().all(|l| l["cells"][1]["v"] == "host"), "this = host note: {q}");
        let hv = open(&d, "v.base", None).unwrap()["handle"].as_u64().unwrap();
        let qv = query(&d, &ask(hv, None, 0, 10)).unwrap();
        assert!(qv["lines"].as_array().unwrap().iter().all(|l| l["cells"][1]["v"] == "v"), "this = base file: {qv}");
        // the embedding note passed as `this` (a `![[v.base]]` embed) wins over the base file
        let mut a = ask(hv, None, 0, 10);
        a.this = Some("a.md");
        let qa = query(&d, &a).unwrap();
        assert!(qa["lines"].as_array().unwrap().iter().all(|l| l["cells"][1]["v"] == "a"), "this = embedding note: {qa}");
        // second fence
        let o2 = open_src(&d, "host.md", 1, None).unwrap();
        assert_eq!(o2["views"][0]["name"], "Two");
        assert_eq!(o2["views"][0]["type"], "cards");
        // a missing fence: an error banner, no panic
        let o3 = open_src(&d, "host.md", 2, None).unwrap();
        assert!(o3["error"]["banner"].as_str().unwrap().contains("not found"), "{o3}");
        // not a note / escaping paths are refused
        assert!(open_src(&d, "../x.md", 0, None).is_err());
        assert!(open_src(&d, ".obsidian/x.md", 0, None).is_err());
        assert!(open_src(&d, "v.base", 0, None).is_err());
        // write-back: rename view One of fence 0
        let r = edit::edit(&d, h, &json!({"kind": "renameView", "view": {"index": 0, "name": "One"}, "name": "Uno"})).unwrap();
        assert!(r["bytesWritten"].as_u64().unwrap() > 0, "{r}");
        assert_eq!(r["def"]["views"][0]["name"], "Uno");
        let after = fs::read_to_string(d.join("host.md")).unwrap();
        assert_eq!(after, before.replace("    name: One\r\n", "    name: Uno\r\n"), "only the fence line changed");
        // the cards key write (FMT-48) into fence 1 leaves fence 0 alone
        let h2 = o2["handle"].as_u64().unwrap();
        let r = edit::edit(&d, h2, &json!({"kind": "viewKey", "view": {"index": 0, "name": "Two"}, "key": "cardSize", "value": 260})).unwrap();
        assert!(r["bytesWritten"].as_u64().unwrap() > 0, "{r}");
        let after2 = fs::read_to_string(d.join("host.md")).unwrap();
        assert!(after2.starts_with(&after[..after.find("tail ~~~").unwrap()]), "{after2}");
        assert!(after2.contains("    name: Two\r\n    cardSize: 260\r\n```\r\nend\r\n"), "{after2:?}");
        assert_eq!(query(&d, &ask(h2, None, 0, 1)).unwrap()["layout"]["cardSize"], 260.0);
        let _ = fs::remove_dir_all(&d);
    }

    /// BASES-UI-25/27/28/30: the query carries the cards / list settings (defaults filled in) and
    /// one cover per row by value kind; a remote cover is a placeholder with no source until the
    /// D-1 grant (0 requests before consent: nothing loadable in the model)
    #[test]
    fn bases_cards_covers_and_layout() {
        let _iso = crate::basescmd::test_iso();
        let d = vault("p5cards");
        fs::create_dir_all(d.join("pics")).unwrap();
        fs::write(d.join("pics/p.png"), b"\x89PNG\r\n\x1a\n").unwrap();
        fs::write(d.join("1 link.md"), "---\ncover: \"[[p.png]]\"\n---\n").unwrap();
        fs::write(d.join("2 hex.md"), "---\ncover: \"#ff8800\"\n---\n").unwrap();
        fs::write(d.join("3 none.md"), "---\ntitle: x\n---\n").unwrap();
        fs::write(d.join("4 web.md"), "---\ncover: https://127.0.0.1:1/c.png\n---\n").unwrap();
        fs::write(d.join("5 gone.md"), "---\ncover: \"[[missing.png]]\"\n---\n").unwrap();
        fs::write(d.join("6 path.md"), "---\ncover: pics/p.png\n---\n").unwrap();
        fs::write(d.join("7 list.md"), "---\ncover:\n  - \"#abc\"\n  - x\n---\n").unwrap();
        fs::write(d.join("8 note.md"), "---\ncover: \"[[3 none]]\"\n---\n").unwrap();
        fs::write(d.join("9 file.md"), "---\ncover: file:///etc/hostname\n---\n").unwrap();
        fs::write(d.join("c.base"), concat!(
            "filters: 'file.ext == \"md\"'\n",
            "views:\n",
            "  - type: cards\n    name: C\n    order: [file.name]\n    sort:\n      - property: file.name\n        direction: ASC\n    image: note.cover\n    imageFit: contain\n    imageAspectRatio: 1.5\n    cardSize: 240\n",
            "  - type: list\n    name: L\n    order: [file.name, cover]\n    markers: number\n    indentProperties: true\n    separator: ' | '\n",
            "  - type: cards\n    name: Plain\n    order: [file.name]\n",
        )).unwrap();
        let h = open(&d, "c.base", None).unwrap()["handle"].as_u64().unwrap();
        let q = query(&d, &ask(h, None, 0, 20)).unwrap();
        assert_eq!(q["viewType"], "cards");
        assert_eq!(q["layout"], json!({"image": "note.cover", "imageFit": "contain", "imageAspectRatio": 1.5, "cardSize": 240.0, "markers": "bullet", "indentProperties": false, "separator": ", "}));
        let cov: Vec<J> = q["lines"].as_array().unwrap().iter().map(|l| l["cover"].clone()).collect();
        assert_eq!(cov.len(), 9, "{q}");
        assert_eq!(cov[0], json!({"k": "img", "path": "pics/p.png"}));
        assert_eq!(cov[1], json!({"k": "color", "v": "#ff8800"}));
        assert_eq!(cov[2], json!({"k": "none"}));
        assert_eq!(cov[3], json!({"k": "blocked", "blocked": "remote"}));
        assert_eq!(cov[4], json!({"k": "none"}));
        assert_eq!(cov[5], json!({"k": "img", "path": "pics/p.png"}));
        assert_eq!(cov[6], json!({"k": "color", "v": "#abc"}));
        assert_eq!(cov[7], json!({"k": "none"}), "a link to a note is no image");
        assert_eq!(cov[8], json!({"k": "blocked", "blocked": "scheme"}));
        assert!(!q["lines"].to_string().contains("127.0.0.1"), "no remote source before consent");
        let mut a = ask(h, None, 0, 20);
        a.remote_ok = true;
        let q = query(&d, &a).unwrap();
        assert_eq!(q["lines"][3]["cover"], json!({"k": "img", "src": "https://127.0.0.1:1/c.png"}));
        assert_eq!(q["lines"][8]["cover"], json!({"k": "blocked", "blocked": "scheme"}), "other schemes never load");
        // list settings
        let l = query(&d, &ask(h, Some("L"), 0, 20)).unwrap();
        assert_eq!(l["viewType"], "list");
        assert_eq!(l["layout"]["markers"], "number");
        assert_eq!(l["layout"]["indentProperties"], true);
        assert_eq!(l["layout"]["separator"], " | ");
        assert!(l["lines"][0].get("cover").is_none(), "covers only for a cards view with an image");
        // defaults, and opening never rewrites the file (UI-28)
        let src = fs::read(d.join("c.base")).unwrap();
        let p = query(&d, &ask(h, Some("Plain"), 0, 20)).unwrap();
        assert_eq!(p["layout"], json!({"image": null, "imageFit": "cover", "imageAspectRatio": 1.0, "cardSize": 200.0, "markers": "bullet", "indentProperties": false, "separator": ", "}));
        assert!(p["lines"][0].get("cover").is_none());
        assert_eq!(fs::read(d.join("c.base")).unwrap(), src);
        // grouped cards (goal bases-p5): "marks" = the group heading positions of the whole result, so the page lays out
        // the virtual flow without fetching every line; a table carries none
        fs::write(d.join("g.base"), "filters: 'file.ext == \"md\"'\nviews:\n  - type: cards\n    name: G\n    groupBy:\n      property: note.cover\n      direction: ASC\n    order: [file.name]\n  - type: table\n    name: T\n    groupBy:\n      property: note.cover\n      direction: ASC\n    order: [file.name]\n").unwrap();
        let hg = open(&d, "g.base", None).unwrap()["handle"].as_u64().unwrap();
        let g = query(&d, &ask(hg, None, 0, 2)).unwrap();
        let marks = g["marks"].as_array().unwrap().clone();
        assert!(!marks.is_empty(), "{g}");
        assert!(marks.iter().all(|m| m[1] == "g" || m[1] == "s"), "{g}");
        let all = query(&d, &ask(hg, None, 0, 100)).unwrap();
        let heads: Vec<J> = all["lines"].as_array().unwrap().iter().enumerate().filter(|(_, l)| l["k"] == "group").map(|(i, _)| json!([i, "g"])).collect();
        assert_eq!(marks.iter().filter(|m| m[1] == "g").cloned().collect::<Vec<_>>(), heads, "marks cover the whole result, not the window");
        assert_eq!(query(&d, &ask(hg, Some("T"), 0, 100)).unwrap()["marks"], json!([]));
        let _ = fs::remove_dir_all(&d);
    }

    /// goal bases-p5 (coord ut-test-0449): a scroll is answered from the handle's cached result
    /// even after the snapshot map was cleared (more open vaults than SNAPS_MAX); only a fresh
    /// query rescans. Deterministic: the eviction is forced here, not left to test parallelism.
    #[test]
    fn bases_scroll_survives_snapshot_eviction() {
        let _iso = crate::basescmd::test_iso();
        let d = vault("evict");
        fs::write(d.join("a.md"), "---\nn: 1\n---\n").unwrap();
        fs::write(d.join("v.base"), "views:\n  - type: table\n    name: T\n    order: [file.name, n]\n").unwrap();
        let h = open(&d, "v.base", None).unwrap()["handle"].as_u64().unwrap();
        assert_eq!(query(&d, &ask(h, None, 0, 10)).unwrap()["count"], 2);
        fs::write(d.join("b.md"), "---\nn: 2\n---\n").unwrap();
        lock().snaps.clear();
        let mut a = ask(h, None, 0, 10);
        a.fresh = false;
        assert_eq!(query(&d, &a).unwrap()["count"], 2, "scroll after eviction does not rescan");
        // a different ask (another view name / search) is not a scroll hit
        a.search = "2";
        assert_eq!(query(&d, &a).unwrap()["count"], 1, "a new search runs on a fresh snapshot");
        assert_eq!(query(&d, &ask(h, None, 0, 10)).unwrap()["count"], 3, "fresh rescans");
        close(h);
        let _ = fs::remove_dir_all(&d);
    }
    /// goal bases-p5a: the Kanban query json — columns (key/label/value/count/cards), the
    /// drop kind, count = rows in visible columns (UI-53), empty states (UI-51), search.
    #[test]
    fn bases_kanban_query_json() {
        let _iso = crate::basescmd::test_iso();
        let d = vault("kanban");
        for (n, s) in [(1, "status: todo"), (2, "status: todo"), (3, "status: doing"), (4, ""), (5, "status: 3"), (6, "status: [todo, doing]")] {
            let dir = if n <= 3 { "KB/a" } else { "KB/b" };
            fs::create_dir_all(d.join(dir)).unwrap();
            fs::write(d.join(format!("{dir}/k{n:02}.md")), format!("---\n{s}\npriority: {n}\n---\n")).unwrap();
        }
        let head = "filters:\n  and:\n    - file.inFolder(\"KB\")\nviews:\n";
        let v = |name: &str, extra: &str| format!("  - type: kanban\n    name: {name}\n    order: [file.name, priority]\n{extra}");
        let src = format!("{head}{}{}{}{}{}",
            v("S", "    groupBy:\n      property: status\n      direction: ASC\n"),
            v("O", "    groupBy:\n      property: status\n    groupOrder:\n      - doing\n      - null\n      - blocked\n"),
            v("E", "    groupBy:\n      property: status\n    groupOrder: []\n"),
            v("N", ""),
            v("F", "    groupBy:\n      property: file.folder\n"));
        let src = format!("{src}  - type: table\n    name: T\n");
        fs::write(d.join("k.base"), src).unwrap();
        let h = open(&d, "k.base", None).unwrap()["handle"].as_u64().unwrap();
        let q = query(&d, &ask(h, Some("S"), 0, 100)).unwrap();
        let k = &q["kanban"];
        assert_eq!((k["state"].as_str(), k["drop"].as_str(), k["key"].as_str()), (Some("columns"), Some("set"), Some("status")));
        let heads: Vec<String> = k["columns"].as_array().unwrap().iter().map(|c| format!("{} {}", c["label"].as_str().unwrap(), c["count"])).collect();
        assert_eq!(heads[0], "None 1", "Kanban ASC puts None first: {heads:?}");
        assert_eq!(heads.len(), 5, "{heads:?}");
        let col = |label: &str| k["columns"].as_array().unwrap().iter().find(|c| c["label"] == label).unwrap().clone();
        assert_eq!(col("None")["key"], J::Null);
        assert_eq!(col("None")["value"], J::Null);
        assert_eq!(col("3")["value"], json!(3), "a number column writes a number");
        assert_eq!(col("todo")["value"], json!("todo"));
        let list = k["columns"].as_array().unwrap().iter()
            .find(|c| c["label"].as_str().is_some_and(|l| l.contains("todo") && l.contains("doing")))
            .unwrap_or_else(|| panic!("list column: {heads:?}")).clone();
        assert_eq!(list["value"], json!(["todo", "doing"]), "a list column writes the list: {heads:?}");
        let todo = col("todo");
        assert_eq!(todo["cards"].as_array().unwrap().iter().map(|c| c["path"].as_str().unwrap()).collect::<Vec<_>>(), ["KB/a/k01.md", "KB/a/k02.md"]);
        assert_eq!(todo["cards"][0]["cells"][1]["v"], "1");
        assert_eq!((q["count"].clone(), q["countText"].clone()), (json!(6), json!("6 results")));
        // groupOrder: listed only, null = None, empty listed column; count = visible rows
        let q = query(&d, &ask(h, Some("O"), 0, 100)).unwrap();
        let heads: Vec<String> = q["kanban"]["columns"].as_array().unwrap().iter().map(|c| format!("{} {}", c["label"].as_str().unwrap(), c["count"])).collect();
        assert_eq!(heads, ["doing 1", "None 1", "blocked 0"]);
        assert_eq!(q["kanban"]["columns"][2]["value"], "blocked");
        assert_eq!(q["count"], 2);
        // empty states (UI-51)
        let q = query(&d, &ask(h, Some("E"), 0, 100)).unwrap();
        assert_eq!((q["kanban"]["state"].clone(), q["count"].clone()), (json!("nocolumns"), json!(0)));
        let q = query(&d, &ask(h, Some("N"), 0, 100)).unwrap();
        assert_eq!((q["kanban"]["state"].clone(), q["count"].clone(), q["kanban"]["drop"].clone()), (json!("nogroupby"), json!(6), json!("none")));
        // file.folder: drop = move, one column per folder
        let q = query(&d, &ask(h, Some("F"), 0, 100)).unwrap();
        assert_eq!(q["kanban"]["drop"], "move");
        assert_eq!(q["kanban"]["key"], J::Null);
        let heads: Vec<String> = q["kanban"]["columns"].as_array().unwrap().iter().map(|c| format!("{} {}", c["label"].as_str().unwrap(), c["count"])).collect();
        assert_eq!(heads, ["KB/a 3", "KB/b 3"]);
        // search keeps only matching cards; count follows
        let mut a = ask(h, Some("S"), 0, 100);
        a.search = "k01";
        let q = query(&d, &a).unwrap();
        assert_eq!(q["count"], 1);
        // a table view carries no kanban json (table output untouched)
        let q = query(&d, &ask(h, Some("T"), 0, 100)).unwrap();
        assert!(q.get("kanban").is_none());
        close(h);
        let _ = fs::remove_dir_all(&d);
    }
}
