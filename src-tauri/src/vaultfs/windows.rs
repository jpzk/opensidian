// SPDX-License-Identifier: GPL-3.0-or-later
/* vaultfs (Windows) — same public API as unix.rs.

   Linux uses openat(O_NOFOLLOW) fd walks. Here each vault-relative component is
   opened with FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS so a
   reparse point (symlink/junction) is never followed; FILE_ATTRIBUTE_REPARSE_POINT
   on the opened object is refused. Parent identity uses volume serial + file
   index (BY_HANDLE_FILE_INFORMATION via MetadataExt). Import always copies
   (no hardlink path). p_chmod is a documented no-op. */
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
// No FILE_SHARE_DELETE: a held directory cannot be renamed/deleted out from under us.
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
// Durable rename: WRITE_THROUGH flushes the rename through the FS stack.
// FlushFileBuffers on a read-only directory handle fails on Windows, so the
// parent sync_all path cannot provide durability — MoveFileExW does.
const MOVEFILE_REPLACE_EXISTING: u32 = 0x0000_0001;
const MOVEFILE_WRITE_THROUGH: u32 = 0x0000_0008;

// Compiled under debug_assertions too (not just cfg(test)): since lib.rs the
// bin's tests (main.rs) link vaultfs as a DEPENDENCY, where cfg(test) is off.
#[cfg(any(test, debug_assertions))]
thread_local! {
    static HOOK: std::cell::RefCell<Option<Box<dyn FnMut(&'static str)>>> = std::cell::RefCell::new(None);
}
#[inline(always)]
fn hook(_at: &'static str) {
    #[cfg(any(test, debug_assertions))]
    HOOK.with(|h| {
        if let Some(f) = h.borrow_mut().as_mut() {
            f(_at)
        }
    });
}
#[cfg(any(test, debug_assertions))]
pub fn set_hook(f: Option<Box<dyn FnMut(&'static str)>>) {
    HOOK.with(|h| *h.borrow_mut() = f);
}

#[cfg(any(test, debug_assertions))]
thread_local! {
    static FAULT: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
    static FORCE_COPY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
fn fault(at: &'static str) -> io::Result<()> {
    #[cfg(any(test, debug_assertions))]
    if FAULT.with(|f| f.get()) == Some(at) {
        return Err(io::Error::other(format!("injected fault at {at}")));
    }
    hook(at);
    Ok(())
}
#[cfg(any(test, debug_assertions))]
pub fn set_fault(at: Option<&'static str>) {
    FAULT.with(|f| f.set(at));
}
#[cfg(any(test, debug_assertions))]
pub fn set_force_copy(on: bool) {
    FORCE_COPY.with(|f| f.set(on));
}
fn force_copy() -> bool {
    #[cfg(any(test, debug_assertions))]
    return FORCE_COPY.with(|f| f.get());
    #[cfg(not(any(test, debug_assertions)))]
    false
}

#[derive(Debug, PartialEq)]
pub enum SrcFate {
    Removed,
    Kept(String),
    Copied,
}

#[derive(Debug)]
pub enum ImportErr {
    OpenSrc(io::Error),
    NotRegular,
    TooBig(u64),
    BadMagic,
    Changed,
    NoFreeName,
    Io(io::Error),
}

#[derive(Debug)]
pub struct Imported {
    pub name: String,
    pub src: SrcFate,
    pub how: &'static str,
}

fn refused(rel: &Path, why: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("vault-escape refused ({}): {}", why, rel.display()),
    )
}

/// 01-F2: a LINK is what must never be followed or treated as data: a name-surrogate reparse
/// point (IsReparseTagNameSurrogate: symlink, junction / mount point), plus the two tags that are
/// not surrogates but still redirect or are not data (AppExecLink, AF_UNIX). std's
/// FileType::is_symlink on Windows is exactly "reparse attribute + name-surrogate tag", which is
/// what the path-based checks below use. Every other tag (OneDrive / cloud-files placeholders,
/// dedup, WOF `compact /exe`, HSM) is a DATA tag: the file is an ordinary file whose bytes a
/// filesystem filter serves, so it is opened like a plain file.
fn is_reparse(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

const IO_REPARSE_TAG_APPEXECLINK: u32 = 0x8000_001B;
const IO_REPARSE_TAG_AF_UNIX: u32 = 0x8000_0023;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Reparse {
    No,
    Link,
    Data,
}

/// the class of a reparse tag (IsReparseTagNameSurrogate = bit 29)
fn tag_class(tag: u32) -> Reparse {
    if tag & 0x2000_0000 != 0 || tag == IO_REPARSE_TAG_APPEXECLINK || tag == IO_REPARSE_TAG_AF_UNIX {
        Reparse::Link
    } else {
        Reparse::Data
    }
}

#[repr(C)]
struct FileAttributeTagInfo {
    file_attributes: u32,
    reparse_tag: u32,
}

/// the reparse class of an OPENED object, read by handle (FILE_ATTRIBUTE_TAG_INFO, or the
/// plain attributes where the volume has no tags: see `reparse_class`)
fn reparse_of(f: &File) -> io::Result<Reparse> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandleEx(h: *mut core::ffi::c_void, class: i32, info: *mut core::ffi::c_void, size: u32) -> i32;
    }
    const FILE_ATTRIBUTE_TAG_INFO_CLASS: i32 = 9;
    let mut info = FileAttributeTagInfo { file_attributes: 0, reparse_tag: 0 };
    let ok = unsafe {
        GetFileInformationByHandleEx(
            f.as_raw_handle(),
            FILE_ATTRIBUTE_TAG_INFO_CLASS,
            (&mut info as *mut FileAttributeTagInfo).cast(),
            std::mem::size_of::<FileAttributeTagInfo>() as u32,
        )
    };
    let tag_info = if ok == 0 { Err(io::Error::last_os_error()) } else { Ok((info.file_attributes, info.reparse_tag)) };
    reparse_class(tag_info, || f.metadata().map(|m| m.file_attributes()))
}

const ERROR_INVALID_PARAMETER: i32 = 87;

/// `tag_info` = what FILE_ATTRIBUTE_TAG_INFO answered. A volume without reparse points (exFAT,
/// FAT32: USB drives, SD cards) refuses that class with ERROR_INVALID_PARAMETER; it then falls
/// back to the plain attributes (GetFileInformationByHandle, `attrs`), which every volume
/// answers: no reparse bit = not a reparse point. A reparse bit whose tag cannot be read is
/// taken as a link, so the open is refused (fail closed). Any other error stays an error.
fn reparse_class(tag_info: io::Result<(u32, u32)>, attrs: impl FnOnce() -> io::Result<u32>) -> io::Result<Reparse> {
    let (a, tag) = match tag_info {
        Ok(t) => t,
        Err(e) if e.raw_os_error() == Some(ERROR_INVALID_PARAMETER) => {
            return Ok(if attrs()? & FILE_ATTRIBUTE_REPARSE_POINT == 0 { Reparse::No } else { Reparse::Link });
        }
        Err(e) => return Err(e),
    };
    if a & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        return Ok(Reparse::No);
    }
    Ok(tag_class(tag))
}

/// 01-F2: open `path` with `open(flags)`, first with FILE_FLAG_OPEN_REPARSE_POINT so nothing is
/// followed. A link is refused. A data reparse point is re-opened WITHOUT the flag, so the filter
/// (cloud files, dedup, WOF) serves or hydrates the real bytes, and the second handle must be the
/// SAME object (volume serial + file index) and not a link: a link swapped in between the two
/// opens is caught, never used.
fn open_settled(path: &Path, extra: u32, open: impl Fn(u32) -> io::Result<File>) -> io::Result<File> {
    let f = open(FILE_FLAG_OPEN_REPARSE_POINT | extra)?;
    match reparse_of(&f)? {
        Reparse::No => Ok(f),
        Reparse::Link => Err(refused(path, "reparse point in vault path")),
        Reparse::Data => {
            let g = open(extra)?;
            if reparse_of(&g)? == Reparse::Link || file_id_handle(&g)? != file_id_handle(&f)? {
                return Err(refused(path, "reparse point changed during open"));
            }
            Ok(g)
        }
    }
}

fn is_dir_attr(meta: &fs::Metadata) -> bool {
    meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0
}

fn open_nofollow(path: &Path, write: bool) -> io::Result<File> {
    open_settled(path, FILE_FLAG_BACKUP_SEMANTICS, |flags| {
        let mut o = OpenOptions::new();
        o.read(true);
        if write {
            o.write(true);
        }
        o.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
        o.custom_flags(flags);
        o.open(path)
    })
}

fn open_dir_nofollow(path: &Path) -> io::Result<File> {
    let f = open_nofollow(path, false)?;
    let meta = f.metadata()?;
    if !is_dir_attr(&meta) {
        return Err(refused(path, "symlink or non-directory in vault path"));
    }
    Ok(f)
}

#[repr(C)]
struct ByHandleFileInformation {
    file_attributes: u32,
    creation_time: [u32; 2],
    last_access_time: [u32; 2],
    last_write_time: [u32; 2],
    volume_serial_number: u32,
    file_size_high: u32,
    file_size_low: u32,
    number_of_links: u32,
    file_index_high: u32,
    file_index_low: u32,
}

fn file_id_handle(f: &File) -> io::Result<(u32, u64)> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandle(h: *mut core::ffi::c_void, info: *mut ByHandleFileInformation) -> i32;
    }
    let mut info = std::mem::MaybeUninit::<ByHandleFileInformation>::uninit();
    let ok = unsafe { GetFileInformationByHandle(f.as_raw_handle(), info.as_mut_ptr()) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let info = unsafe { info.assume_init() };
    let index = ((info.file_index_high as u64) << 32) | info.file_index_low as u64;
    Ok((info.volume_serial_number, index))
}

/// the identity of an opened file (volume serial, file index): the Windows
/// counterpart of unix (st_dev, st_ino), e.g. for pdf.rs's cache key
pub fn file_id(f: &File) -> io::Result<(u32, u64)> {
    file_id_handle(f)
}

fn wide_z(path: &Path) -> Vec<u16> {
    OsStr::new(path).encode_wide().chain(Some(0)).collect()
}

/// Rename with MOVEFILE_WRITE_THROUGH so a durable write survives a crash after
/// success. Errors propagate — unlike FlushFileBuffers on a directory handle,
/// which cannot succeed on Windows and used to be silently ignored.
fn rename_durable(from: &Path, to: &Path) -> io::Result<()> {
    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    }
    let from_w = wide_z(from);
    let to_w = wide_z(to);
    let ok = unsafe {
        MoveFileExW(
            from_w.as_ptr(),
            to_w.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn file_id_path(path: &Path) -> io::Result<(u32, u64)> {
    let f = open_nofollow(path, false)?;
    file_id_handle(&f)
}

/// Why a name is one Windows itself would not take as written, or None. Without this, the
/// app could create entries that Explorer, a sync client or `git` cannot open, rename or
/// delete, or write somewhere else than the name says:
///   `name:stream`   addresses an alternate data stream of `name` (hidden data in a note);
///   `< > " | ? *`   and control characters are not valid in a name;
///   a trailing dot or space is silently dropped by Win32 (`note.` would write `note`);
///   CON, PRN, AUX, NUL, COM1-9, LPT1-9, with or without an extension, are devices.
/// plugin_rel already refuses ':' for plugin paths; this covers every path, the app's too.
fn bad_name(s: &str) -> Option<&'static str> {
    if s.contains(':') {
        return Some("':' in a name (alternate data stream form)");
    }
    if s.chars().any(|ch| ch.is_control() || matches!(ch, '<' | '>' | '"' | '|' | '?' | '*')) {
        return Some("a character Windows does not allow in a name");
    }
    if s.ends_with('.') || s.ends_with(' ') {
        return Some("a name ending in a dot or a space");
    }
    let stem = s.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let numbered = |p: &str| stem.strip_prefix(p).is_some_and(|d| d.len() == 1 && d != "0" && d.chars().all(|x| x.is_ascii_digit()));
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT") {
        return Some("a reserved Windows device name");
    }
    None
}

fn parts(rel: &Path) -> io::Result<Vec<&std::ffi::OsStr>> {
    let mut out = Vec::new();
    for c in rel.components() {
        match c {
            Component::Normal(s) => {
                if let Some(why) = bad_name(&s.to_string_lossy()) {
                    return Err(refused(rel, why));
                }
                out.push(s)
            }
            Component::CurDir => {}
            _ => return Err(refused(rel, "bad path component")),
        }
    }
    Ok(out)
}

/// the long (normalized) leaf name of an OPENED object: GetFinalPathNameByHandleW with
/// FILE_NAME_NORMALIZED expands 8.3 short names, so this is the name the entry really has
fn long_leaf(f: &File) -> io::Result<String> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFinalPathNameByHandleW(h: *mut core::ffi::c_void, buf: *mut u16, len: u32, flags: u32) -> u32;
    }
    let mut buf = vec![0u16; 512];
    loop {
        let n = unsafe { GetFinalPathNameByHandleW(f.as_raw_handle(), buf.as_mut_ptr(), buf.len() as u32, 0) } as usize;
        if n == 0 {
            return Err(io::Error::last_os_error());
        }
        if n < buf.len() {
            let s = String::from_utf16_lossy(&buf[..n]);
            return Ok(s.rsplit('\\').next().unwrap_or("").to_owned());
        }
        if buf.len() >= 1 << 16 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "final path too long"));
        }
        buf.resize(n + 1, 0);
    }
}

/// 01-F6: NTFS resolves an 8.3 short name (`TRASH~1`, `OBSIDI~1`) itself, even under `\\?\`, so
/// a component that is not the entry's own name could reach a dot-hidden entry. Every
/// generated short name contains `~`, so only those components pay for the lookup: the opened
/// entry's long name must equal the requested component (case aside, NTFS is case-blind).
fn short_alias(comp: &OsStr, f: &File) -> io::Result<bool> {
    let want = comp.to_string_lossy();
    if !want.contains('~') {
        return Ok(false);
    }
    Ok(long_leaf(f)?.to_lowercase() != want.to_lowercase())
}

/// 01-F6 for a leaf that may not exist yet: opened attributes-only and nofollow; absent = no alias
fn leaf_short_alias(dir: &Path, leaf: &OsStr) -> io::Result<bool> {
    if !leaf.to_string_lossy().contains('~') {
        return Ok(false);
    }
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_SHARE_DELETE: u32 = 0x4;
    let f = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(dir.join(leaf));
    match f {
        Ok(f) => short_alias(leaf, &f),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// 01-F5/F10: a fixed-shape staging name, `.os-<16 hex>.tmp` (25 units). It never embeds a
/// caller-chosen name, so nothing in a candidate (`:` = a stream, `\`, `..`) can steer where the
/// staged bytes land, and a 255-unit leaf can still be saved. Not FILE_ATTRIBUTE_HIDDEN: the
/// rename would carry the attribute onto the note.
fn tmp_name() -> io::Result<String> {
    let mut buf = [0u8; 8];
    getrandom_fill(&mut buf)?;
    let hex: String = buf.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!(".os-{hex}.tmp"))
}

pub(super) fn getrandom_fill(buf: &mut [u8]) -> io::Result<()> {
    // RtlGenRandom (SystemFunction036) — no new crate; already linked via the
    // Windows SDK. Temp sibling names must not be guessable across processes.
    #[link(name = "advapi32")]
    extern "system" {
        fn SystemFunction036(buf: *mut u8, len: u32) -> u8;
    }
    let ok = unsafe { SystemFunction036(buf.as_mut_ptr(), buf.len() as u32) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn ms_since_epoch(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn starts_with_at0(f: &mut File, magic: &[u8]) -> io::Result<bool> {
    let pos = f.stream_position()?;
    f.seek(SeekFrom::Start(0))?;
    let mut buf = vec![0u8; magic.len()];
    let n = f.read(&mut buf)?;
    f.seek(SeekFrom::Start(pos))?;
    Ok(n == magic.len() && buf == magic)
}

fn same_bytes(a: &mut File, b: &mut File) -> io::Result<bool> {
    a.seek(SeekFrom::Start(0))?;
    b.seek(SeekFrom::Start(0))?;
    let mut ba = [0u8; 64 * 1024];
    let mut bb = [0u8; 64 * 1024];
    loop {
        let na = a.read(&mut ba)?;
        let nb = b.read(&mut bb)?;
        if na != nb || ba[..na] != bb[..nb] {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
    }
}

/// Windows has no dir fd; Dir holds the verified absolute path plus open
/// handles for every walked component so a junction cannot be swapped in
/// (sharing without DELETE + live handles).
pub struct Dir {
    path: PathBuf,
    _held: Vec<File>,
}

pub struct Vault {
    root: PathBuf,
}

impl Vault {
    pub fn open(root: &Path) -> io::Result<Vault> {
        let croot = root.canonicalize()?;
        let _ = open_dir_nofollow(&croot)?;
        warn_if_world_writable(&croot);
        Ok(Vault { root: croot })
    }

    fn abs(&self, rel: &Path) -> PathBuf {
        if rel.as_os_str().is_empty() {
            self.root.clone()
        } else {
            self.root.join(rel)
        }
    }

    fn walk(&self, rel: &Path, comps: &[&std::ffi::OsStr], create: bool) -> io::Result<Dir> {
        let mut cur = self.root.clone();
        let mut held: Vec<File> = Vec::with_capacity(comps.len() + 1);
        held.push(open_dir_nofollow(&cur)?);
        for c in comps {
            cur.push(c);
            match open_dir_nofollow(&cur) {
                Ok(f) => {
                    if short_alias(c, &f)? {
                        return Err(refused(rel, "8.3 short-name alias in vault path"));
                    }
                    held.push(f)
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound && create => {
                    fs::create_dir(&cur).or_else(|e2| {
                        if e2.kind() == io::ErrorKind::AlreadyExists {
                            Ok(())
                        } else {
                            Err(e2)
                        }
                    })?;
                    held.push(open_dir_nofollow(&cur).map_err(|e| self.why(rel, e))?);
                }
                Err(e) => return Err(self.why(rel, e)),
            }
        }
        Ok(Dir { path: cur, _held: held })
    }

    fn why(&self, rel: &Path, e: io::Error) -> io::Error {
        if e.kind() == io::ErrorKind::PermissionDenied {
            refused(rel, "symlink or non-directory in vault path")
        } else {
            e
        }
    }

    pub fn dir(&self, rel: &Path, create: bool) -> io::Result<Dir> {
        if rel.as_os_str().is_empty() {
            return Ok(Dir {
                path: self.root.clone(),
                _held: vec![open_dir_nofollow(&self.root)?],
            });
        }
        let comps = parts(rel)?;
        self.walk(rel, &comps, create)
    }

    pub fn mkdir_p(&self, rel: &Path) -> io::Result<()> {
        self.dir(rel, true).map(|_| ())
    }

    fn parent(&self, rel: &Path, create: bool) -> io::Result<(Dir, std::ffi::OsString)> {
        let comps = parts(rel)?;
        let (leaf, dirs) = comps.split_last().ok_or_else(|| refused(rel, "empty path"))?;
        let d = self.walk(rel, dirs, create)?;
        if leaf_short_alias(&d.path, leaf)? {
            return Err(refused(rel, "8.3 short-name alias in vault path"));
        }
        Ok((d, (*leaf).to_owned()))
    }

    /// 01-F3: the same confined walk as every other op (unix.rs is_file): `rel` goes through
    /// `parts()` (no prefix, root or `..`, so no `D:\`, `\\host\share` or `\\.\pipe\` and no
    /// verbatim-path `..` normalisation), parents are opened nofollow and held
    pub fn is_file(&self, rel: &Path) -> bool {
        let Ok((d, leaf)) = self.parent(rel, false) else { return false };
        match open_nofollow(&d.path.join(&leaf), false) {
            Ok(f) => f.metadata().map(|m| m.is_file() && !is_reparse(&m)).unwrap_or(false),
            Err(_) => false,
        }
    }

    /// read-only open of a vault-relative regular file (reparse points refused)
    pub fn open_read(&self, rel: &Path) -> io::Result<File> {
        let (d, leaf) = self.parent(rel, false)?;
        let full = d.path.join(&leaf);
        let f = open_nofollow(&full, false)?;
        let meta = f.metadata()?;
        if is_reparse(&meta) {
            return Err(refused(rel, "symlink in vault path")); // the unix wording for a symlinked leaf
        }
        if !meta.is_file() {
            return Err(refused(rel, "not a regular file"));
        }
        Ok(f)
    }

    /// #250: the whole file `rel`, at most `cap` bytes (more = Err
    /// FileTooLarge), read from the handle `open_read` checked
    pub fn read(&self, rel: &Path, cap: u64) -> io::Result<Vec<u8>> {
        read_fd(self.open_read(rel)?, cap)
    }

    /// `read` + UTF-8 (invalid UTF-8 = Err InvalidData, like fs::read_to_string)
    pub fn read_string(&self, rel: &Path, cap: u64) -> io::Result<String> {
        String::from_utf8(self.read(rel, cap)?).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    pub fn write_atomic(&self, rel: &Path, bytes: &[u8], durable: bool) -> io::Result<()> {
        let (d, leaf) = self.parent(rel, true)?;
        hook("write_atomic:resolved");
        if let Some(pr) = rel.parent().filter(|p| !p.as_os_str().is_empty()) {
            let again = self.dir(pr, false)?;
            let a = file_id_path(&d.path)?;
            let b = file_id_path(&again.path)?;
            if a != b {
                return Err(refused(rel, "parent directory changed during write"));
            }
        }
        let target = d.path.join(&leaf);
        if target.exists() {
            let meta = fs::symlink_metadata(&target)?;
            if is_reparse(&meta) {
                return Err(refused(rel, "target is not a regular file"));
            }
            if !meta.is_file() {
                return Err(refused(rel, "target is not a regular file"));
            }
        }
        let tmp = d.path.join(tmp_name()?);
        let r = (|| -> io::Result<()> {
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&tmp)?;
            f.write_all(bytes)?;
            f.sync_all()?;
            drop(f);
            if durable {
                // WRITE_THROUGH is the Windows stand-in for Unix's fsync(parent):
                // FlushFileBuffers on a read-only dir handle always fails here.
                rename_durable(&tmp, &target)?;
            } else {
                fs::rename(&tmp, &target)?;
            }
            Ok(())
        })();
        if let Err(e) = r {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(())
    }

    pub fn create_new(&self, rel: &Path, parents: bool) -> io::Result<File> {
        let (d, leaf) = self.parent(rel, parents)?;
        hook("create_new:resolved");
        let p = d.path.join(&leaf);
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&p)
    }

    pub fn unlink(&self, rel: &Path) -> io::Result<()> {
        let (d, leaf) = self.parent(rel, false)?;
        let p = d.path.join(&leaf);
        let meta = fs::symlink_metadata(&p)?;
        if is_reparse(&meta) || !meta.is_file() {
            return Err(refused(rel, "not a regular file"));
        }
        fs::remove_file(&p)
    }

    pub fn move_file(&self, from: &Path, to: &Path) -> io::Result<()> {
        let (fd_from, lf) = self.parent(from, false)?;
        let src = fd_from.path.join(&lf);
        let meta = fs::symlink_metadata(&src)?;
        if is_reparse(&meta) || !meta.is_file() {
            return Err(refused(from, "source is not a regular file"));
        }
        let (fd_to, lt) = self.parent(to, true)?;
        let dest = fd_to.path.join(&lt);
        // NTFS is case-insensitive by default, so `Note.md` -> `note.md` names the SAME directory entry and
        // the create_new claim below would say "exists". A case-only rename of that very file (same
        // directory, same file identity) has nothing to claim or clobber: rename just stores the new case.
        // A case-sensitive directory holds two different files there (different identity): the claim refuses.
        if lf != lt && fd_from.path == fd_to.path && lf.to_string_lossy().to_lowercase() == lt.to_string_lossy().to_lowercase() {
            if let (Ok(a), Ok(b)) = (file_id_path(&src), file_id_path(&dest)) {
                if a == b {
                    return fs::rename(&src, &dest);
                }
            }
        }
        drop(self.create_new(to, true)?);
        hook("move_file:claimed");
        if let Err(e) = fs::rename(&src, &dest) {
            let _ = fs::remove_file(&dest);
            return Err(e);
        }
        Ok(())
    }

    pub fn trash(&self, rel: &Path, tdir: &Path, stem: &str, ext: &str) -> io::Result<PathBuf> {
        let (fd_from, lf) = self.parent(rel, false)?;
        let src = fd_from.path.join(&lf);
        let meta = fs::symlink_metadata(&src)?;
        if is_reparse(&meta) || !meta.is_file() {
            return Err(refused(rel, "not a regular file"));
        }
        let t = self.dir(tdir, true)?;
        hook("trash:resolved");
        for i in 0..10_000u32 {
            let name = if i == 0 {
                format!("{stem}.{ext}")
            } else {
                format!("{stem}.{i}.{ext}")
            };
            let dest = t.path.join(&name);
            match OpenOptions::new().write(true).create_new(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(&dest) {
                Ok(f) => drop(f),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
            if let Err(e) = fs::rename(&src, &dest) {
                let _ = fs::remove_file(&dest);
                return Err(e);
            }
            return Ok(tdir.join(name));
        }
        Err(io::Error::new(io::ErrorKind::AlreadyExists, "no free name in the trash"))
    }

    pub fn import_move(
        &self,
        src: &Path,
        dir: &Path,
        names: &mut dyn Iterator<Item = String>,
        cap: u64,
        magic: &[u8],
        keep_src: bool,
    ) -> Result<Imported, ImportErr> {
        let d = self.dir(dir, false).map_err(ImportErr::Io)?;
        let mut sf = open_settled(src, 0, |flags| OpenOptions::new().read(true).custom_flags(flags).open(src))
            .map_err(|e| {
                if e.kind() == io::ErrorKind::PermissionDenied {
                    ImportErr::NotRegular
                } else {
                    ImportErr::OpenSrc(e)
                }
            })?;
        let st0 = sf.metadata().map_err(ImportErr::Io)?;
        if is_reparse(&st0) || !st0.is_file() {
            return Err(ImportErr::NotRegular);
        }
        if st0.len() > cap {
            return Err(ImportErr::TooBig(st0.len()));
        }
        if !magic.is_empty() && !starts_with_at0(&mut sf, magic).map_err(ImportErr::Io)? {
            return Err(ImportErr::BadMagic);
        }
        let id0 = file_id_handle(&sf).map_err(ImportErr::Io)?;
        let mtime0 = st0.modified().ok();
        let mut names = names.peekable();
        if names.peek().is_none() {
            return Err(ImportErr::NoFreeName);
        }
        let tmp = d.path.join(tmp_name().map_err(ImportErr::Io)?);
        let unstage = || {
            let _ = fs::remove_file(&tmp);
        };
        // always copy on Windows
        let how = "copy";
        let r = (|| -> Result<(), ImportErr> {
            let mut out = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&tmp)
                .map_err(ImportErr::Io)?;
            let mut buf = vec![0u8; 64 * 1024];
            let mut total: u64 = 0;
            loop {
                let n = sf.read(&mut buf).map_err(ImportErr::Io)?;
                if n == 0 {
                    break;
                }
                total += n as u64;
                if total > cap {
                    return Err(ImportErr::TooBig(total));
                }
                out.write_all(&buf[..n]).map_err(ImportErr::Io)?;
                fault("import:copying").map_err(ImportErr::Io)?;
            }
            out.sync_all().map_err(ImportErr::Io)?;
            let st1 = sf.metadata().map_err(ImportErr::Io)?;
            if st1.len() != st0.len() || st1.modified().ok() != mtime0 || total != st0.len() {
                return Err(ImportErr::Changed);
            }
            if !same_bytes(&mut sf, &mut out).map_err(ImportErr::Io)? {
                return Err(ImportErr::Io(io::Error::other("verify: the staged copy does not match the source")));
            }
            fault("import:staged").map_err(ImportErr::Io)
        })();
        if let Err(e) = r {
            unstage();
            return Err(e);
        }
        let mut committed = None;
        for cand in names {
            if cand.is_empty() || cand.contains('/') || cand.contains('\\') || cand.starts_with('.') || bad_name(&cand).is_some() {
                continue;
            }
            let dest = d.path.join(&cand);
            // fs::rename on Windows replaces an existing name. Claim with
            // CREATE_NEW first (same as move_file/trash) so a taken name is
            // skipped; rename then only overwrites our zero-byte placeholder.
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&dest)
            {
                Ok(f) => drop(f),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    unstage();
                    return Err(ImportErr::Io(e));
                }
            }
            match fs::rename(&tmp, &dest) {
                Ok(()) => {
                    committed = Some(cand);
                    break;
                }
                Err(e) => {
                    let _ = fs::remove_file(&dest);
                    unstage();
                    return Err(ImportErr::Io(e));
                }
            }
        }
        let Some(name) = committed else {
            unstage();
            return Err(ImportErr::NoFreeName);
        };
        let _ = open_dir_nofollow(&d.path).and_then(|f| f.sync_all());
        if keep_src {
            return Ok(Imported { name, src: SrcFate::Copied, how });
        }
        let fate = match open_settled(src, 0, |flags| OpenOptions::new().read(true).custom_flags(flags).open(src))
            .and_then(|f| file_id_handle(&f))
        {
            Ok(id) if id == id0 => match fault("import:unlink-src").and_then(|_| fs::remove_file(src)) {
                Ok(()) => SrcFate::Removed,
                Err(e) => SrcFate::Kept(e.to_string()),
            },
            Ok(_) => SrcFate::Kept("the source was replaced during the move".into()),
            Err(e) => SrcFate::Kept(e.to_string()),
        };
        Ok(Imported { name, src: fate, how })
    }
}

pub const PLUGIN_READ_CAP: u64 = 64 << 20;
pub const PLUGIN_MODE_MASK: u32 = 0o777;

pub fn plugin_rel(s: &str) -> io::Result<PathBuf> {
    if s.contains('\0') {
        return Err(refused(Path::new(s), "NUL in path"));
    }
    let t = s.trim_start_matches('/');
    if t.contains('\\') || t.contains(':') || t.contains('%') {
        return Err(refused(Path::new(s), "Windows / encoded / absolute form"));
    }
    let p = Path::new(t);
    if p.is_absolute() {
        return Err(refused(p, "absolute path"));
    }
    let mut out = PathBuf::new();
    let mut n = 0usize;
    for c in p.components() {
        match c {
            Component::Normal(x) => {
                n += 1;
                if n > MAX_WALK_DEPTH {
                    return Err(refused(p, "path too deep"));
                }
                out.push(x);
            }
            Component::CurDir => {}
            Component::ParentDir => return Err(refused(p, ".. component")),
            _ => return Err(refused(p, "bad path component")),
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq)]
pub struct PStat {
    pub kind: &'static str,
    pub size: u64,
    pub mtime_ms: i64,
    pub ctime_ms: i64,
}

impl Vault {
    /// pf-save: an O(1) "is this still the file I wrote" fingerprint (see unix.rs):
    /// size + last-write and creation time in 100 ns ticks.
    pub fn note_stamp(&self, rel: &Path) -> io::Result<String> {
        let (d, leaf) = self.parent(rel, false)?;
        let meta = fs::symlink_metadata(d.path.join(&leaf))?;
        if is_reparse(&meta) || !meta.is_file() {
            return Err(refused(rel, "not a regular file"));
        }
        Ok(format!("{}:{}:{}", meta.file_size(), meta.last_write_time(), meta.creation_time()))
    }

    pub fn p_stat(&self, rel: &Path) -> io::Result<PStat> {
        let p = self.abs(rel);
        let meta = if rel.as_os_str().is_empty() {
            open_dir_nofollow(&p)?.metadata()?
        } else {
            let (d, leaf) = self.parent(rel, false)?;
            let full = d.path.join(&leaf);
            let meta = fs::symlink_metadata(&full)?;
            if is_reparse(&meta) {
                return Err(refused(rel, "symlink in vault path"));
            }
            meta
        };
        let kind = if meta.is_dir() {
            "folder"
        } else if meta.is_file() {
            "file"
        } else {
            return Err(refused(rel, "not a regular file or directory"));
        };
        Ok(PStat {
            kind,
            size: if kind == "file" { meta.len() } else { 0 },
            mtime_ms: meta.modified().map(ms_since_epoch).unwrap_or(0),
            ctime_ms: meta.created().map(ms_since_epoch).unwrap_or(0),
        })
    }

    fn p_open(&self, rel: &Path, append: bool) -> io::Result<File> {
        let (d, leaf) = self.parent(rel, false)?;
        let full = d.path.join(&leaf);
        // Always lstat: Path::exists() follows links, so a dangling reparse
        // would skip the refusal and create the target outside the vault.
        match fs::symlink_metadata(&full) {
            Ok(m) if is_reparse(&m) => return Err(refused(rel, "symlink in vault path")),
            Ok(m) if !m.is_file() => return Err(refused(rel, "not a regular file")),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !append {
                    return Err(e);
                }
            }
            Err(e) => return Err(e),
        }
        let f = open_settled(&full, 0, |flags| {
            let mut o = OpenOptions::new();
            o.read(true).write(true).custom_flags(flags);
            if append {
                o.append(true).create(true);
            }
            o.open(&full)
        })?;
        let meta = f.metadata()?;
        if is_reparse(&meta) || !meta.is_file() {
            return Err(refused(rel, "not a regular file"));
        }
        Ok(f)
    }

    pub fn p_read(&self, rel: &Path, cap: u64) -> io::Result<Vec<u8>> {
        // Read-only open — never create or request write access.
        let mut f = self.open_read(rel)?;
        let n = f.metadata()?.len();
        if n > cap {
            return Err(io::Error::new(io::ErrorKind::Other, format!("file too large ({n} > {cap} bytes)")));
        }
        let mut v = Vec::with_capacity(n as usize);
        (&mut f).take(cap + 1).read_to_end(&mut v)?;
        if v.len() as u64 > cap {
            return Err(io::Error::new(io::ErrorKind::Other, "file too large"));
        }
        Ok(v)
    }

    pub fn p_write(&self, rel: &Path, bytes: &[u8], append: bool) -> io::Result<()> {
        let (_d, _leaf) = self.parent(rel, false)?;
        if !append {
            return self.write_atomic(rel, bytes, false);
        }
        let mut f = self.p_open(rel, true)?;
        f.write_all(bytes)
    }

    pub fn p_list(&self, rel: &Path) -> io::Result<Vec<(String, &'static str)>> {
        let d = self.dir(rel, false)?;
        let mut out = Vec::new();
        for e in fs::read_dir(&d.path)? {
            let e = e?;
            let name = e.file_name();
            let ns = name.to_string_lossy();
            if ns == "." || ns == ".." {
                continue;
            }
            let meta = match fs::symlink_metadata(e.path()) {
                Ok(m) => m,
                Err(_) => continue,
            };
            if is_reparse(&meta) {
                continue;
            }
            let kind = if meta.is_file() {
                "file"
            } else if meta.is_dir() {
                "folder"
            } else {
                continue;
            };
            out.push((ns.into_owned(), kind));
        }
        out.sort();
        Ok(out)
    }

    pub fn p_mkdir(&self, rel: &Path, recursive: bool) -> io::Result<()> {
        if recursive {
            return self.mkdir_p(rel);
        }
        let (d, leaf) = self.parent(rel, false)?;
        let p = d.path.join(&leaf);
        if p.exists() {
            let st = fs::symlink_metadata(&p)?;
            if is_reparse(&st) {
                return Err(refused(rel, "symlink in vault path"));
            }
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "exists"));
        }
        fs::create_dir(&p)
    }

    pub fn p_remove(&self, rel: &Path, dir: bool) -> io::Result<()> {
        let st = self.p_stat(rel)?;
        let (d, leaf) = self.parent(rel, false)?;
        let p = d.path.join(&leaf);
        match (st.kind, dir) {
            ("file", _) => fs::remove_file(&p),
            ("folder", true) => fs::remove_dir(&p),
            _ => Err(io::Error::new(io::ErrorKind::IsADirectory, "EISDIR")),
        }
    }

    pub fn p_rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        let _ = self.p_stat(from)?;
        let (fd_from, lf) = self.parent(from, false)?;
        let (fd_to, lt) = self.parent(to, false)?;
        if let Ok(st) = fs::symlink_metadata(fd_to.path.join(&lt)) {
            if is_reparse(&st) {
                return Err(refused(to, "symlink in vault path"));
            }
            let _ = self.p_stat(to)?;
        }
        fs::rename(fd_from.path.join(&lf), fd_to.path.join(&lt))
    }

    pub fn p_copy(&self, from: &Path, to: &Path) -> io::Result<()> {
        let bytes = self.p_read(from, PLUGIN_READ_CAP)?;
        self.p_write(to, &bytes, false)
    }

    pub fn p_chmod(&self, rel: &Path, _mode: u32) -> io::Result<()> {
        // Windows: no Unix mode bits; refuse symlinks, accept file/dir as no-op.
        let _ = self.p_stat(rel)?;
        hook("p_chmod:opened");
        Ok(())
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64_encode(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            s.push(if i <= c.len() { B64[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    s
}

pub fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let s = s.trim_end_matches('=');
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for ch in s.bytes() {
        let v = B64.iter().position(|&x| x == ch)? as u32;
        acc = acc << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

pub fn plugin_err(op: &str, path: &str, e: &io::Error) -> String {
    let p = path.replace('\0', "\\0");
    if e.kind() == io::ErrorKind::PermissionDenied {
        return format!("EPERM: vault-escape refused, {op} '{p}'");
    }
    let code = match e.kind() {
        io::ErrorKind::NotFound => "ENOENT",
        io::ErrorKind::AlreadyExists => "EEXIST",
        io::ErrorKind::NotADirectory => "ENOTDIR",
        io::ErrorKind::IsADirectory => "EISDIR",
        io::ErrorKind::DirectoryNotEmpty => "ENOTEMPTY",
        io::ErrorKind::InvalidInput => "EINVAL",
        io::ErrorKind::PermissionDenied => "EACCES",
        _ => "EIO",
    };
    format!("{code}: {e}, {op} '{p}'")
}

/// a plugin path naming the REAL vault dir (what `git rev-parse --path-format=absolute`
/// prints, obsidian-git reads .git/info/exclude by it) -> the same path vault-relative.
/// Root itself -> "". Anything else is returned as given (plugin_rel still refuses it).
/// Absolute paths on Windows may use drive letters and either separator.
pub fn plugin_unroot<'a>(root: &Path, path: &'a str) -> std::borrow::Cow<'a, str> {
    let p = Path::new(path);
    if !p.is_absolute() {
        return path.into();
    }
    let canon = root.canonicalize().ok();
    for r in std::iter::once(root).chain(canon.as_deref()) {
        let Some(rs) = r.to_str() else { continue };
        let rs = rs.trim_end_matches(['/', '\\']);
        if rs.is_empty() {
            continue;
        }
        if path.eq_ignore_ascii_case(rs) {
            return "".into();
        }
        for sep in ['/', '\\'] {
            let prefix = format!("{rs}{sep}");
            // 01-F1: `get`, never `[..n]`: byte n may fall inside a multi-byte char of
            // `path` (`C:\notesé\x` against root `C:\notes`), where a slice panics
            if path.len() > prefix.len() && path.get(..prefix.len()).is_some_and(|h| h.eq_ignore_ascii_case(&prefix)) {
                if let Some(rest) = path.get(prefix.len()..) {
                    return rest.replace('\\', "/").into();
                }
            }
        }
    }
    path.into()
}

pub fn plugin_op(root: &Path, op: &str, path: &str, to: Option<&str>, data: Option<&str>, recursive: bool) -> Result<serde_json::Value, String> {
    use serde_json::json;
    let path: &str = &plugin_unroot(root, path);
    let to_own = to.map(|t| plugin_unroot(root, t).into_owned());
    let to = to_own.as_deref();
    let e = |x: io::Error| plugin_err(op, path, &x);
    let rel = plugin_rel(path).map_err(e)?;
    let need = |rel: &Path| {
        if rel.as_os_str().is_empty() {
            Err(plugin_err(op, path, &refused(rel, "the vault root itself")))
        } else {
            Ok(())
        }
    };
    let vfs = Vault::open(root).map_err(e)?;
    let bytes = || data.and_then(b64_decode).ok_or_else(|| format!("EINVAL: data is not base64, {op} '{path}'"));
    let dest = || -> Result<PathBuf, String> {
        let t = to.ok_or_else(|| format!("EINVAL: missing destination, {op} '{path}'"))?;
        let r = plugin_rel(t).map_err(|x| plugin_err(op, t, &x))?;
        if r.as_os_str().is_empty() {
            return Err(plugin_err(op, t, &refused(&r, "the vault root itself")));
        }
        Ok(r)
    };
    match op {
        "stat" => vfs
            .p_stat(&rel)
            .map(|s| json!({"type": s.kind, "size": s.size, "mtime": s.mtime_ms, "ctime": s.ctime_ms}))
            .map_err(e),
        "exists" => match vfs.p_stat(&rel) {
            Ok(_) => Ok(json!(true)),
            Err(x) if x.kind() == io::ErrorKind::NotFound => Ok(json!(false)),
            Err(x) => Err(e(x)),
        },
        "read" => {
            need(&rel)?;
            vfs.p_read(&rel, PLUGIN_READ_CAP).map(|b| json!(b64_encode(&b))).map_err(e)
        }
        "write" | "append" => {
            need(&rel)?;
            vfs.p_write(&rel, &bytes()?, op == "append").map(|_| json!(null)).map_err(e)
        }
        "list" => vfs
            .p_list(&rel)
            .map(|v| json!(v.into_iter().map(|(n, k)| json!([n, k])).collect::<Vec<_>>()))
            .map_err(e),
        "mkdir" => {
            need(&rel)?;
            vfs.p_mkdir(&rel, recursive).map(|_| json!(null)).map_err(e)
        }
        "unlink" | "rmdir" => {
            need(&rel)?;
            vfs.p_remove(&rel, op == "rmdir").map(|_| json!(null)).map_err(e)
        }
        "rename" => {
            need(&rel)?;
            let t = dest()?;
            vfs.p_rename(&rel, &t).map(|_| json!(null)).map_err(e)
        }
        "copy" => {
            need(&rel)?;
            let t = dest()?;
            vfs.p_copy(&rel, &t).map(|_| json!(null)).map_err(e)
        }
        _ => Err(format!("ENOSYS: fs op {op:?} is not available in opensidian")),
    }
}

pub fn plugin_chmod(root: &Path, trusted: bool, path: &str, mode: u32) -> Result<serde_json::Value, String> {
    let e = |x: io::Error| plugin_err("chmod", path, &x);
    if !trusted {
        return Err(format!("EPERM: restricted mode, plugin chmod is off, chmod '{}'", path.replace('\0', "\\0")));
    }
    let rel = plugin_rel(&plugin_unroot(root, path)).map_err(e)?;
    if rel.as_os_str().is_empty() {
        return Err(e(refused(&rel, "the vault root itself")));
    }
    Vault::open(root)
        .map_err(e)?
        .p_chmod(&rel, mode & PLUGIN_MODE_MASK)
        .map(|_| serde_json::Value::Null)
        .map_err(e)
}

pub fn write_atomic(root: &Path, rel: &Path, bytes: &[u8]) -> io::Result<()> {
    Vault::open(root)?.write_atomic(rel, bytes, false)
}

pub fn write_atomic_durable(root: &Path, rel: &Path, bytes: &[u8]) -> io::Result<()> {
    Vault::open(root)?.write_atomic(rel, bytes, true)
}

pub fn mkdir_p(root: &Path, rel: &Path) -> io::Result<()> {
    Vault::open(root)?.mkdir_p(rel)
}

/// #250: all of an opened file, refused when over `cap`. The size check is on
/// the handle, and the read itself stops at cap+1 bytes, so a file that grows
/// after the check still cannot exceed the cap (same contract as unix).
pub fn read_fd(mut f: File, cap: u64) -> io::Result<Vec<u8>> {
    let n = f.metadata()?.len();
    if n > cap {
        return Err(io::Error::new(io::ErrorKind::FileTooLarge, format!("file too large ({n} > {cap} bytes)")));
    }
    let mut v = Vec::with_capacity(n as usize);
    (&mut f).take(cap.saturating_add(1)).read_to_end(&mut v)?;
    if v.len() as u64 > cap {
        return Err(io::Error::new(io::ErrorKind::FileTooLarge, format!("file too large (> {cap} bytes)")));
    }
    Ok(v)
}

/// #250: `rel` under `root`, through `Vault::read`
pub fn read(root: &Path, rel: &Path, cap: u64) -> io::Result<Vec<u8>> {
    Vault::open(root)?.read(rel, cap)
}

/// `read` + UTF-8
pub fn read_string(root: &Path, rel: &Path, cap: u64) -> io::Result<String> {
    Vault::open(root)?.read_string(rel, cap)
}

/// #250: the vault-relative path of `abs` (a path under the vault `root`, as
/// the path-based callers build it). Refused unless it is lexically under the
/// root or under its canonical form (same as unix).
pub fn rel_of(root: &Path, abs: &Path) -> io::Result<PathBuf> {
    if let Ok(r) = abs.strip_prefix(root) {
        return Ok(r.to_path_buf());
    }
    let c = root.canonicalize()?;
    abs.strip_prefix(&c).map(Path::to_path_buf).map_err(|_| refused(abs, "not under the vault root"))
}

/// a 4 MiB cap for a vault config / JSON file (same as unix)
pub const CFG_MAX: u64 = 4 * 1024 * 1024;
/// an 8 MiB cap for CSS (themes, snippets, plugin styles)
pub const CSS_MAX: u64 = 8 * 1024 * 1024;

/// one entry of a directory listed by `walk_tree`: its path, vault-relative
/// path, file name, DirEntry::file_type and size (both from the directory
/// listing itself: a symlink or junction is NOT followed; None / 0 if unknown)
pub struct WalkEntry {
    pub path: PathBuf,
    pub rel: PathBuf,
    pub name: std::ffi::OsString,
    pub ft: Option<std::fs::FileType>,
    pub len: u64,
}

/// pre-order directory walk with constant stack use. `visit(entry, depth)` is
/// called for every entry of every opened directory, in read_dir order and
/// depth first, exactly as a recursive walk would; returning true descends
/// into that entry (the caller owns the dir / reparse point / hidden policy).
/// The root is depth 0 and a directory at depth d is opened only while
/// d < max_depth. Unreadable directories are skipped. Same contract as the
/// unix backend: the pending work lives on the heap and a directory's entries
/// are collected (its handle closed) before any child is opened.
pub fn walk_tree(root: &Path, max_depth: usize, mut visit: impl FnMut(&WalkEntry, usize) -> bool) {
    // 01-F4: every directory is listed through the confined walk of ONE vault handle
    let Ok(v) = Vault::open(root) else { return };
    let mut stack: Vec<(std::vec::IntoIter<WalkEntry>, usize)> = Vec::new();
    if max_depth > 0 {
        stack.push((list_dir(&v, root, Path::new("")).into_iter(), 1));
    }
    while let Some((it, depth)) = stack.last_mut() {
        let depth = *depth;
        let Some(e) = it.next() else {
            stack.pop();
            continue;
        };
        if visit(&e, depth) && depth < max_depth {
            stack.push((list_dir(&v, root, &e.rel).into_iter(), depth + 1));
        }
    }
}

/// the entries of the directory `rel` under `root`, in read_dir order; the
/// handle is closed on return. Type and size come from the listing
/// (DirEntry, no reparse point followed).
/// 01-F4: the directory is NOT re-opened by path (FindFirstFileExW follows a junction in any
/// component). `v.dir(rel)` walks it nofollow and holds every component without
/// FILE_SHARE_DELETE while it is listed, so a directory renamed and replaced by a junction
/// after the visitor saw it is refused (nothing listed), not followed out of the vault.
fn list_dir(v: &Vault, root: &Path, rel: &Path) -> Vec<WalkEntry> {
    let Ok(d) = v.dir(rel, false) else { return Vec::new() };
    let Ok(rd) = fs::read_dir(&d.path) else { return Vec::new() };
    let out: Vec<WalkEntry> = rd
        .flatten()
        .map(|e| {
            let name = e.file_name();
            let r = rel.join(&name);
            WalkEntry {
                path: root.join(&r),
                rel: r,
                name,
                ft: e.file_type().ok(),
                len: e.metadata().map(|m| m.len()).unwrap_or(0),
            }
        })
        .collect();
    drop(d);
    out
}

/// tree walk that never descends a symlink or junction (reparse point): `out`
/// gets every non-hidden real directory's vault-relative path, depth first.
/// MAX_WALK_DEPTH bounds the walk against a deliberately deep tree.
pub fn walk_real_dirs(dir: &Path, base: &Path, out: &mut Vec<String>) {
    walk_tree(dir, MAX_WALK_DEPTH, |e, _| {
        if e.name.to_string_lossy().starts_with('.') {
            return false;
        }
        if !e.ft.is_some_and(|t| t.is_dir()) {
            return false;
        }
        if let Ok(meta) = fs::symlink_metadata(&e.path) {
            if is_reparse(&meta) {
                return false;
            }
        }
        if let Ok(rel) = e.path.strip_prefix(base) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
        true
    })
}

pub const MAX_WALK_DEPTH: usize = 256;

/* 09-F2 — vault ACLs. Windows has no umask: a new directory inherits its parent's DACL, and both
   C:\ (subfolders) and Windows-formatted data volumes grant Authenticated Users "Modify". A vault
   the app creates there would be writable by every other account on the machine. New vaults get
   an explicit PROTECTED DACL (no inheritance from the parent): owner, SYSTEM and Administrators,
   full control, inherited by everything below. Existing vaults are checked once per process when
   first opened, and a vault that Everyone / Authenticated Users / Users / Interactive may write is
   reported on stderr. */

/// owner (OW = Owner Rights), SYSTEM, Administrators; P = protected, OICI = files and subfolders.
const VAULT_SDDL: &str = "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

#[link(name = "advapi32")]
extern "system" {
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(s: *const u16, rev: u32, sd: *mut *mut core::ffi::c_void, size: *mut u32) -> i32;
    fn GetNamedSecurityInfoW(
        name: *const u16, otype: i32, info: u32, owner: *mut *mut core::ffi::c_void, group: *mut *mut core::ffi::c_void,
        dacl: *mut *mut core::ffi::c_void, sacl: *mut *mut core::ffi::c_void, sd: *mut *mut core::ffi::c_void,
    ) -> u32;
    fn GetAce(acl: *const core::ffi::c_void, idx: u32, ace: *mut *mut core::ffi::c_void) -> i32;
    fn ConvertSidToStringSidW(sid: *const core::ffi::c_void, out: *mut *mut u16) -> i32;
    fn GetSecurityDescriptorControl(sd: *const core::ffi::c_void, ctl: *mut u16, rev: *mut u32) -> i32;
}
#[link(name = "kernel32")]
extern "system" {
    fn CreateDirectoryW(path: *const u16, sa: *const SecurityAttributes) -> i32;
    fn LocalFree(h: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
}
#[repr(C)]
struct SecurityAttributes {
    n_length: u32,
    sd: *mut core::ffi::c_void,
    inherit: i32,
}

/// A security descriptor made from SDDL, freed on drop. `attrs()` is the SECURITY_ATTRIBUTES
/// (not inheritable) a Create* call takes: the vault dirs here, the agent access pipe (mcp).
pub struct Sddl {
    sa: SecurityAttributes,
}
// SAFETY: the descriptor is only read after it is made, and freed once, on drop
unsafe impl Send for Sddl {}
unsafe impl Sync for Sddl {}

impl Sddl {
    pub fn new(sddl: &str) -> io::Result<Sddl> {
        let s: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
        let mut sd: *mut core::ffi::c_void = std::ptr::null_mut();
        // SDDL_REVISION_1
        if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(s.as_ptr(), 1, &mut sd, std::ptr::null_mut()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Sddl { sa: SecurityAttributes { n_length: std::mem::size_of::<SecurityAttributes>() as u32, sd, inherit: 0 } })
    }
    /// a pointer to the SECURITY_ATTRIBUTES, valid while `self` lives
    pub fn attrs(&self) -> *const core::ffi::c_void {
        &self.sa as *const SecurityAttributes as *const core::ffi::c_void
    }
}

impl Drop for Sddl {
    fn drop(&mut self) {
        unsafe { LocalFree(self.sa.sd) };
    }
}

fn create_dir_with_sddl(p: &Path, sddl: &str) -> io::Result<()> {
    let sd = Sddl::new(sddl)?;
    let w = wide_z(p);
    if unsafe { CreateDirectoryW(w.as_ptr(), sd.attrs() as *const SecurityAttributes) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Create a NEW vault directory (parents as needed, with their inherited ACL) whose own DACL is
/// protected: only its owner, SYSTEM and Administrators get access, whatever the parent grants.
/// Fails if `p` already exists, like CreateDirectoryW.
pub fn create_vault_dir(p: &Path) -> io::Result<()> {
    if let Some(parent) = p.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    create_dir_with_sddl(p, VAULT_SDDL)
}

/// SIDs that mean "any other local account": Everyone, Authenticated Users, BUILTIN\Users,
/// Interactive.
const BROAD_SIDS: [&str; 4] = ["S-1-1-0", "S-1-5-11", "S-1-5-32-545", "S-1-5-4"];
/// FILE_WRITE_DATA | FILE_APPEND_DATA (add file / add subfolder on a directory) | FILE_DELETE_CHILD
/// | WRITE_DAC | WRITE_OWNER | GENERIC_ALL | GENERIC_WRITE.
const WRITE_BITS: u32 = 0x2 | 0x4 | 0x40 | 0x4_0000 | 0x8_0000 | 0x1000_0000 | 0x4000_0000;

/// the string form ("S-1-5-21-…") of a SID; also the agent access pipe's owner checks (mcp)
pub fn sid_string(sid: *const core::ffi::c_void) -> Option<String> {
    let mut out: *mut u16 = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(sid, &mut out) } == 0 || out.is_null() {
        return None;
    }
    let mut n = 0usize;
    while unsafe { *out.add(n) } != 0 {
        n += 1;
    }
    let s = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(out, n) });
    unsafe { LocalFree(out as *mut _) };
    Some(s)
}

/// What the DACL of `p` says: (writable by a broad group — the offending SIDs —, DACL protected).
/// A NULL DACL grants everyone everything and reports as "S-1-1-0". Allow ACEs only (deny ACEs can
/// only narrow, so this may over-report, never under-report). Inherit-only ACEs count: they decide
/// who may write the notes and folders below.
fn dacl_report(p: &Path) -> io::Result<(Vec<String>, bool)> {
    const SE_FILE_OBJECT: i32 = 1;
    const DACL_SECURITY_INFORMATION: u32 = 4;
    const SE_DACL_PROTECTED: u16 = 0x1000;
    let w = wide_z(p);
    let mut dacl: *mut core::ffi::c_void = std::ptr::null_mut();
    let mut sd: *mut core::ffi::c_void = std::ptr::null_mut();
    let rc = unsafe {
        GetNamedSecurityInfoW(
            w.as_ptr(), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, std::ptr::null_mut(), std::ptr::null_mut(), &mut dacl,
            std::ptr::null_mut(), &mut sd,
        )
    };
    if rc != 0 {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    let mut ctl: u16 = 0;
    let mut rev: u32 = 0;
    let protected = unsafe { GetSecurityDescriptorControl(sd, &mut ctl, &mut rev) } != 0 && ctl & SE_DACL_PROTECTED != 0;
    let mut broad = Vec::new();
    if dacl.is_null() {
        broad.push(BROAD_SIDS[0].to_string());
    } else {
        // ACL header: AclRevision u8, Sbz1 u8, AclSize u16, AceCount u16, Sbz2 u16
        let count = unsafe { std::ptr::read_unaligned((dacl as *const u8).add(4) as *const u16) } as u32;
        for i in 0..count {
            let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
            if unsafe { GetAce(dacl, i, &mut ace) } == 0 || ace.is_null() {
                continue;
            }
            // ACE_HEADER: AceType u8, AceFlags u8, AceSize u16; then Mask u32, then the SID.
            let b = ace as *const u8;
            let kind = unsafe { *b };
            if kind != 0 {
                continue; // ACCESS_ALLOWED_ACE_TYPE only
            }
            let mask = unsafe { std::ptr::read_unaligned(b.add(4) as *const u32) };
            if mask & WRITE_BITS == 0 {
                continue;
            }
            if let Some(s) = sid_string(unsafe { b.add(8) } as *const _) {
                if BROAD_SIDS.contains(&s.as_str()) && !broad.contains(&s) {
                    broad.push(s);
                }
            }
        }
    }
    unsafe { LocalFree(sd) };
    Ok((broad, protected))
}

/// Once per process per vault root: warn when other local accounts may write the vault.
fn warn_if_world_writable(root: &Path) {
    use std::collections::HashSet;
    use std::sync::{Mutex, OnceLock};
    static SEEN: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    let seen = SEEN.get_or_init(|| Mutex::new(HashSet::new()));
    match seen.lock() {
        Ok(mut s) => {
            if !s.insert(root.to_path_buf()) {
                return;
            }
        }
        Err(_) => return,
    }
    if let Ok((broad, _)) = dacl_report(root) {
        if !broad.is_empty() {
            eprintln!(
                "opensidian: WARNING: vault {} is writable by other local accounts ({}). Anyone with an account on this PC can change its notes and the scripts plugins run from it. Restrict it with: icacls \"{}\" /inheritance:r /grant:r \"%USERNAME%\":(OI)(CI)F SYSTEM:(OI)(CI)F Administrators:(OI)(CI)F",
                root.display(),
                broad.join(", "),
                root.display()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("vaultfs-win-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    /// a name Windows itself would not take as written is refused before any call, for the
    /// app's paths and the plugins' alike, and nothing is left on disk; look-alikes are fine
    #[test]
    fn names_windows_cannot_handle_are_refused() {
        let root = fresh("names");
        let v = Vault::open(&root).unwrap();
        let listing = |r: &Path| -> Vec<String> { fs::read_dir(r).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect() };
        for p in [
            "n.md:hidden", "sub/a:b", "CON.md", "nul", "sub/Aux.txt", "COM1.md", "lpt9", "con .md", "a?.md", "a*.md", "a|b.md",
            "a<b>.md", "q\"uote.md", "dot./x.md", "end.", "end ", "tab\tx.md",
        ] {
            let e = v.write_atomic(Path::new(p), b"x", false).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{p:?}: {e}");
            assert!(v.mkdir_p(Path::new(p)).is_err(), "mkdir {p:?}");
            assert!(v.p_write(Path::new(p), b"x", false).is_err(), "plugin write {p:?}");
        }
        assert!(listing(&root).is_empty(), "{:?}", listing(&root));
        // the ':' form would have written a hidden stream into an existing note
        v.write_atomic(Path::new("n.md"), b"note", false).unwrap();
        assert!(v.write_atomic(Path::new("n.md:hidden"), b"x", false).is_err());
        assert!(fs::read(root.join("n.md:hidden")).is_err(), "no stream was written");
        // look-alikes that are ordinary names
        for p in ["CONSOLE.md", "COM10.md", "COM0.md", "nullable.md", "a.b.c.md", ".hidden", "é ü ñ.md", "LPT.md", "sub/x.md"] {
            v.write_atomic(Path::new(p), b"x", false).unwrap_or_else(|e| panic!("{p:?}: {e}"));
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn write_atomic_durable_round_trips_and_replaces() {
        let root = fresh("durable");
        let v = Vault::open(&root).unwrap();
        v.write_atomic(Path::new("n.md"), b"hello", true).unwrap();
        assert_eq!(fs::read(root.join("n.md")).unwrap(), b"hello");
        v.write_atomic(Path::new("n.md"), b"world", true).unwrap();
        assert_eq!(fs::read(root.join("n.md")).unwrap(), b"world");
        let stray: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .filter(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.ends_with('~') || n.contains(".tmp")
            })
            .collect();
        assert!(stray.is_empty(), "no temp left after durable write: {stray:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn write_atomic_non_durable_still_works() {
        let root = fresh("nondurable");
        let v = Vault::open(&root).unwrap();
        v.write_atomic(Path::new("a.md"), b"x", false).unwrap();
        assert_eq!(fs::read(root.join("a.md")).unwrap(), b"x");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rename_durable_propagates_missing_source() {
        let root = fresh("rename-err");
        let from = root.join("missing.tmp");
        let to = root.join("dest.md");
        let e = rename_durable(&from, &to).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
        let _ = fs::remove_dir_all(&root);
    }

    fn junction(link: &Path, target: &Path) -> bool {
        // mklink /J needs no privilege (a symlink would need Developer Mode or admin)
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    /// 01-F1: a plugin path that shares the root's bytes up to a multi-byte char must not panic
    /// (byte prefix.len() inside `é` / `€`); a non-ASCII root still unroots
    #[test]
    fn plugin_unroot_multibyte_paths_do_not_panic() {
        let root = fresh("unroot");
        let rs = root.to_str().unwrap().trim_end_matches('\\').to_string();
        for tail in ["é\\x", "€x", "é", "€\\a\\b.md", "\u{1F600}/x"] {
            let p = format!("{rs}{tail}");
            assert_eq!(plugin_unroot(&root, &p), p.as_str(), "{p:?} is not under the root: unchanged");
        }
        assert_eq!(plugin_unroot(&root, &format!("{rs}\\sub\\n.md")), "sub/n.md");
        assert_eq!(plugin_unroot(&root, &rs), "");
        let uroot = root.join("vé€");
        fs::create_dir_all(&uroot).unwrap();
        let us = uroot.to_str().unwrap().to_string();
        assert_eq!(plugin_unroot(&uroot, &format!("{us}/a/b.md")), "a/b.md");
        assert_eq!(plugin_unroot(&uroot, &format!("{us}x\\a")), format!("{us}x\\a"));
        // through plugin_op too: an existsSync of such a sibling is an error or false, never a crash
        let _ = plugin_op(&root, "exists", &format!("{rs}é\\x"), None, None, false);
        let _ = fs::remove_dir_all(&root);
    }

    /// 01-F2: only links are refused; data tags (cloud files, dedup, WOF) are plain files
    #[test]
    fn reparse_tags_classify_by_name_surrogate() {
        for t in [0xA000_000C_u32 /* SYMLINK */, 0xA000_0003 /* MOUNT_POINT */, 0x8000_001B /* APPEXECLINK */, 0x8000_0023 /* AF_UNIX */] {
            assert_eq!(tag_class(t), Reparse::Link, "{t:#x}");
        }
        for t in [
            0x9000_001A_u32, /* CLOUD */
            0x9000_601A,     /* CLOUD_6 */
            0x9000_F01A,     /* CLOUD_F */
            0x8000_0013,     /* DEDUP */
            0x8000_0017,     /* WOF */
            0xC000_0004,     /* HSM */
        ] {
            assert_eq!(tag_class(t), Reparse::Data, "{t:#x}");
        }
    }

    /// 01-F2: a WOF-compressed file (`compact /exe`, IO_REPARSE_TAG_WOF, a data tag) reads,
    /// lists and stats like a plain file; a junction is still refused everywhere
    #[test]
    fn data_reparse_is_a_file_and_junction_is_refused() {
        let root = fresh("wof");
        let outside = fresh("wof-outside");
        fs::write(outside.join("secret.md"), b"outside").unwrap();
        let v = Vault::open(&root).unwrap();
        let body: Vec<u8> = b"compressible line of text\n".iter().copied().cycle().take(256 * 1024).collect();
        fs::write(root.join("w.md"), &body).unwrap();
        let ok = std::process::Command::new("compact.exe")
            .args(["/C", "/EXE:XPRESS4K"])
            .arg(root.join("w.md"))
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        let tagged = fs::symlink_metadata(root.join("w.md")).map(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0).unwrap_or(false);
        if ok && tagged {
            assert_eq!(v.read(Path::new("w.md"), 1 << 20).unwrap(), body, "a WOF file reads its real bytes");
            assert!(v.is_file(Path::new("w.md")));
            assert_eq!(v.p_stat(Path::new("w.md")).unwrap().kind, "file");
            assert!(v.p_list(Path::new("")).unwrap().contains(&("w.md".to_string(), "file")));
            v.write_atomic(Path::new("w.md"), b"new", false).unwrap();
            assert_eq!(fs::read(root.join("w.md")).unwrap(), b"new");
        } else {
            eprintln!("compact /exe gave no WOF reparse point here (ok={ok}, tagged={tagged}): data-tag part skipped");
        }
        assert!(junction(&root.join("j"), &outside), "mklink /J");
        let e = v.read(Path::new("j/secret.md"), 1 << 20).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");
        assert!(!v.is_file(Path::new("j/secret.md")));
        assert!(v.p_stat(Path::new("j")).is_err());
        assert!(v.write_atomic(Path::new("j/new.md"), b"x", false).is_err());
        assert!(!outside.join("new.md").exists());
        let _ = fs::remove_dir(root.join("j"));
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    /// 01-F3: is_file goes through the confined walk: `..`, absolute, verbatim and UNC forms
    /// (which Rust's join on a verbatim root would normalise or let replace the root) are false
    #[test]
    fn is_file_is_confined() {
        let base = fresh("isfile");
        let root = base.join("v");
        fs::create_dir_all(&root).unwrap();
        fs::write(base.join("out.md"), b"o").unwrap();
        fs::write(root.join("in.md"), b"i").unwrap();
        let v = Vault::open(&root).unwrap();
        assert!(v.is_file(Path::new("in.md")));
        let abs_out = base.canonicalize().unwrap().join("out.md");
        let plain_out = base.join("out.md");
        for p in [
            PathBuf::from("..\\out.md"),
            PathBuf::from("sub\\..\\..\\out.md"),
            abs_out.clone(),
            plain_out.clone(),
            PathBuf::from("\\Windows\\win.ini"),
            PathBuf::from("C:\\Windows\\win.ini"),
            PathBuf::from("\\\\.\\pipe\\nonexistent-os-test"),
            PathBuf::from("\\\\?\\UNC\\localhost\\c$\\Windows\\win.ini"),
        ] {
            assert!(!v.is_file(&p), "{p:?} must not resolve outside the vault");
        }
        assert!(abs_out.exists() && plain_out.exists());
        let _ = fs::remove_dir_all(&base);
    }

    /// 01-F4: a directory the visitor saw as real and that is swapped for a junction before it
    /// is listed is refused, so names from outside the vault never reach the walk
    #[test]
    fn walk_does_not_follow_a_junction_swapped_in_mid_walk() {
        let root = fresh("walkswap");
        let outside = fresh("walkswap-outside");
        fs::write(outside.join("leaked-name.md"), b"x").unwrap();
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("sub").join("own.md"), b"x").unwrap();
        let mut seen: Vec<String> = Vec::new();
        let mut swapped = false;
        walk_tree(&root, MAX_WALK_DEPTH, |e, _| {
            seen.push(e.rel.to_string_lossy().into_owned());
            if e.name == "sub" && !swapped {
                fs::rename(root.join("sub"), root.join("sub-moved")).unwrap();
                assert!(junction(&root.join("sub"), &outside), "mklink /J");
                swapped = true;
            }
            e.ft.is_some_and(|t| t.is_dir())
        });
        assert!(swapped);
        assert!(!seen.iter().any(|s| s.contains("leaked-name")), "outside names were listed: {seen:?}");
        // an untouched tree still walks fully
        let _ = fs::remove_dir(root.join("sub"));
        let mut all: Vec<String> = Vec::new();
        walk_tree(&root, MAX_WALK_DEPTH, |e, _| {
            all.push(e.rel.to_string_lossy().into_owned());
            e.ft.is_some_and(|t| t.is_dir())
        });
        all.sort();
        assert_eq!(all, ["sub-moved", "sub-moved\\own.md"]);
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&outside);
    }

    /// 01-F5/F10: the staging name never embeds a candidate: a `:` first candidate leaves no
    /// `.os-…-ab` file behind, and a 253-unit leaf can be saved (the old tmp name exceeded 255)
    #[test]
    fn staging_name_is_fixed_shape() {
        let root = fresh("stage");
        let src_dir = fresh("stage-src");
        let v = Vault::open(&root).unwrap();
        fs::create_dir_all(root.join("att")).unwrap();
        let src = src_dir.join("a.png");
        fs::write(&src, b"\x89PNGdata").unwrap();
        let r = v.import_move(&src, Path::new("att"), &mut ["ab:c.png".to_string()].into_iter(), 1 << 20, b"\x89PNG", true);
        assert!(matches!(r, Err(ImportErr::NoFreeName)), "{r:?}");
        assert!(names_in(&root.join("att")).is_empty(), "left behind: {:?}", names_in(&root.join("att")));
        let r = v
            .import_move(&src, Path::new("att"), &mut ["ab:c.png".to_string(), "ok.png".to_string()].into_iter(), 1 << 20, b"\x89PNG", true)
            .unwrap();
        assert_eq!(r.name, "ok.png");
        assert_eq!(names_in(&root.join("att")), ["ok.png"]);
        let long = format!("{}.md", "a".repeat(250));
        v.write_atomic(Path::new(&long), b"long", false).unwrap();
        v.write_atomic(Path::new(&long), b"long2", true).unwrap();
        assert_eq!(fs::read(root.join(&long)).unwrap(), b"long2");
        let n = names_in(&root);
        assert!(n.iter().all(|x| !x.starts_with(".os-")), "{n:?}");
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&src_dir);
    }

    /// 09-F2: a new vault gets a protected DACL that grants no broad group anything, whatever the
    /// parent says; the owner can still write notes in it; an existing directory is not reused.
    #[test]
    fn new_vault_dir_has_protected_private_dacl() {
        let base = fresh("vacl");
        // a parent as permissive as C:\ subfolders / a data volume: Authenticated Users Modify
        let parent = base.join("open");
        create_dir_with_sddl(&parent, "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)(A;OICI;0x1301bf;;;AU)").unwrap();
        let (broad, _) = dacl_report(&parent).unwrap();
        assert_eq!(broad, vec!["S-1-5-11".to_string()], "fixture must look world-writable");
        let v = parent.join("deep").join("Vault");
        create_vault_dir(&v).unwrap();
        let (broad, protected) = dacl_report(&v).unwrap();
        assert!(broad.is_empty(), "new vault writable by {broad:?}");
        assert!(protected, "new vault DACL must not inherit from its parent");
        fs::write(v.join("Welcome.md"), b"hi").unwrap();
        let (broad, _) = dacl_report(&v.join("Welcome.md")).unwrap();
        assert!(broad.is_empty(), "note inside the vault writable by {broad:?}");
        assert!(Vault::open(&v).unwrap().is_file(Path::new("Welcome.md")));
        assert_eq!(create_vault_dir(&v).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        let _ = fs::remove_dir_all(&base);
    }

    /// 09-F2: the world-writable check sees Everyone / Users write ACEs (also inherit-only ones),
    /// and ignores read-only grants and grants to other SIDs.
    #[test]
    fn world_writable_vault_is_detected() {
        let base = fresh("wwv");
        let cases: [(&str, &str, &[&str]); 5] = [
            ("ro", "D:P(A;OICI;FA;;;OW)(A;OICI;0x1200a9;;;WD)", &[]),
            ("wd", "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;WD)", &["S-1-1-0"]),
            ("bu", "D:P(A;OICI;FA;;;OW)(A;;0x4;;;BU)", &["S-1-5-32-545"]),
            ("io", "D:P(A;OICI;FA;;;OW)(A;OICIIO;GW;;;AU)", &["S-1-5-11"]),
            ("sy", "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)", &[]),
        ];
        for (name, sddl, want) in cases {
            let d = base.join(name);
            create_dir_with_sddl(&d, sddl).unwrap();
            let (broad, protected) = dacl_report(&d).unwrap();
            assert_eq!(broad, want.iter().map(|s| s.to_string()).collect::<Vec<_>>(), "{name}: {sddl}");
            assert!(protected, "{name}");
            // opening it only warns; it must not refuse
            Vault::open(&d).unwrap();
        }
        let _ = fs::remove_dir_all(&base);
    }

    fn short_name_of(p: &Path) -> Option<String> {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetShortPathNameW(long: *const u16, short: *mut u16, len: u32) -> u32;
        }
        let w = wide_z(p);
        let mut buf = vec![0u16; 1024];
        let n = unsafe { GetShortPathNameW(w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if n == 0 || n >= buf.len() {
            return None;
        }
        let s = String::from_utf16_lossy(&buf[..n]);
        Some(s.rsplit('\\').next()?.to_owned())
    }

    /// 01-F6: a literal `~` name is an ordinary note; an 8.3 short name that aliases a dot-hidden
    /// dir or file is refused for reads, writes and listings. The alias half only runs where the
    /// runner volume generates short names (fsutil 8dot3name), otherwise it says so and skips.
    #[test]
    fn short_name_aliases_of_hidden_entries_are_refused() {
        let root = fresh("short83");
        let v = Vault::open(&root).unwrap();
        v.write_atomic(Path::new("Notes~1\\a~2.md"), b"lit", false).unwrap();
        assert_eq!(v.read(Path::new("Notes~1\\a~2.md"), 64).unwrap(), b"lit");
        assert_eq!(v.read(Path::new("notes~1\\A~2.md"), 64).unwrap(), b"lit", "case alone is not an alias");
        assert!(v.is_file(Path::new("Notes~1\\a~2.md")));

        fs::create_dir_all(root.join(".trashcan-long").join("inner")).unwrap();
        fs::write(root.join(".trashcan-long").join("Gone.md"), b"gone").unwrap();
        fs::write(root.join(".hidden-note.md"), b"hid").unwrap();
        let dir_short = short_name_of(&root.join(".trashcan-long"));
        let file_short = short_name_of(&root.join(".hidden-note.md"));
        let (Some(ds), Some(fs_)) = (dir_short, file_short) else {
            eprintln!("GetShortPathNameW failed; skipping alias half");
            let _ = fs::remove_dir_all(&root);
            return;
        };
        if ds.eq_ignore_ascii_case(".trashcan-long") || fs_.eq_ignore_ascii_case(".hidden-note.md") {
            eprintln!("no 8.3 names on this volume; skipping alias half");
            let _ = fs::remove_dir_all(&root);
            return;
        }
        assert!(ds.contains('~') && fs_.contains('~'), "{ds} {fs_}");
        let via_dir = PathBuf::from(&ds).join("Gone.md");
        let e = v.read(&via_dir, 64).unwrap_err();
        assert!(e.to_string().contains("8.3 short-name alias"), "{e}");
        assert!(!v.is_file(&via_dir));
        assert!(v.write_atomic(&PathBuf::from(&ds).join("new.md"), b"x", false).is_err());
        assert!(!root.join(".trashcan-long").join("new.md").exists());
        assert!(v.dir(&PathBuf::from(&ds).join("inner"), false).is_err());
        let e = v.read(Path::new(&fs_), 64).unwrap_err();
        assert!(e.to_string().contains("8.3 short-name alias"), "{e}");
        assert!(v.write_atomic(Path::new(&fs_), b"over", false).is_err());
        assert!(v.unlink(Path::new(&fs_)).is_err());
        assert_eq!(fs::read(root.join(".hidden-note.md")).unwrap(), b"hid");
        let _ = fs::remove_dir_all(&root);
    }

    /// the fallback for a volume without reparse tags, on any machine: ERROR_INVALID_PARAMETER
    /// reads the plain attributes (no reparse bit = No; the bit without a tag = Link, refused);
    /// any other error, or a failing fallback, is still an error; a tag that was read decides
    #[test]
    fn a_volume_without_reparse_tags_falls_back_to_the_plain_attributes() {
        let invalid = || Err(io::Error::from_raw_os_error(ERROR_INVALID_PARAMETER));
        assert_eq!(reparse_class(invalid(), || Ok(0x20)).unwrap(), Reparse::No);
        assert_eq!(reparse_class(invalid(), || Ok(0x20 | FILE_ATTRIBUTE_REPARSE_POINT)).unwrap(), Reparse::Link);
        assert!(reparse_class(invalid(), || Err(io::Error::from_raw_os_error(5))).is_err());
        let denied = reparse_class(Err(io::Error::from_raw_os_error(5)), || Ok(0x20)).unwrap_err();
        assert_eq!(denied.raw_os_error(), Some(5), "only ERROR_INVALID_PARAMETER falls back");
        assert_eq!(reparse_class(Ok((0x20, 0)), || panic!("not asked")).unwrap(), Reparse::No);
        assert_eq!(reparse_class(Ok((FILE_ATTRIBUTE_REPARSE_POINT, 0xA000_000C)), || panic!("not asked")).unwrap(), Reparse::Link);
        assert_eq!(reparse_class(Ok((FILE_ATTRIBUTE_REPARSE_POINT, 0x9000_001A)), || panic!("not asked")).unwrap(), Reparse::Data);
    }

    /// a vault on a volume without reparse points (exFAT, FAT32: USB drives, SD cards) is
    /// read, written and listed. Such a volume answers FILE_ATTRIBUTE_TAG_INFO with
    /// ERROR_INVALID_PARAMETER, which refused every open of the vault. Needs such a volume:
    /// runs only with OPENSIDIAN_TEST_EXFAT_DIR set to a folder on one (it works in a fresh
    /// sub-folder there and removes it).
    #[test]
    fn a_vault_on_a_volume_without_reparse_tags_reads_writes_and_lists() {
        let Some(base) = std::env::var_os("OPENSIDIAN_TEST_EXFAT_DIR") else {
            eprintln!("skipped: OPENSIDIAN_TEST_EXFAT_DIR is not set");
            return;
        };
        let root = PathBuf::from(base).join(format!("opensidian-exfat-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("sub").join("a.md"), b"made outside").unwrap();
        let v = Vault::open(&root).unwrap();
        assert_eq!(v.read(Path::new("sub/a.md"), 64).unwrap(), b"made outside");
        v.write_atomic(Path::new("sub/b.md"), b"written", false).unwrap();
        assert_eq!(v.read(Path::new("sub/b.md"), 64).unwrap(), b"written");
        let mut seen = Vec::new();
        walk_tree(&root, 4, |e, _| {
            seen.push(crate::vaultfs::rel_slash(&e.rel));
            true
        });
        seen.sort();
        assert_eq!(seen, ["sub", "sub/a.md", "sub/b.md"]);
        let _ = fs::remove_dir_all(&root);
    }
}
