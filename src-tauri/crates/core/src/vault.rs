// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* Vault — the ONLY way core touches files. Paths are vault-relative, '/'-
   separated, never absolute, never containing "..". Every method returns a
   boxed future so one trait serves both back ends:
   - native (desktop/mobile): StdFsVault does std::fs synchronously inside a
     ready future -> behaviour identical to the old direct std::fs calls;
     callers drive it with block_ready() or any executor. Futures are Send.
   - wasm (browser): OpfsVault in crates/web awaits OPFS promises; JS values are
     !Send, so on wasm32 the futures carry no Send bound.
   MemVault is an in-memory implementation for tests (and a scratch vault). */
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;

#[cfg(not(target_arch = "wasm32"))]
pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
#[cfg(target_arch = "wasm32")]
pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrKind {
    NotFound,
    Exists,
    InvalidPath,
    NotADir,
    IsADir,
    Unsupported,
    Io,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultError {
    pub kind: ErrKind,
    pub msg: String,
}
impl VaultError {
    pub fn new(kind: ErrKind, msg: impl Into<String>) -> Self {
        Self { kind, msg: msg.into() }
    }
}
impl std::fmt::Display for VaultError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.msg)
    }
}
impl std::error::Error for VaultError {}
impl From<std::io::Error> for VaultError {
    fn from(e: std::io::Error) -> Self {
        use std::io::ErrorKind as K;
        let kind = match e.kind() {
            K::NotFound => ErrKind::NotFound,
            K::AlreadyExists => ErrKind::Exists,
            K::Unsupported => ErrKind::Unsupported,
            _ => ErrKind::Io,
        };
        VaultError::new(kind, e.to_string())
    }
}
pub type VResult<T> = Result<T, VaultError>;

/// stat() result. mtime_ms = milliseconds since the Unix epoch (0 if unknown).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Meta {
    pub is_dir: bool,
    pub size: u64,
    pub mtime_ms: u64,
}

/// One list() entry: name only (no path), plus its metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub meta: Meta,
}

/// Native vaults are shared across threads (tauri State), so they must be
/// Send + Sync; on wasm32 an OPFS vault holds JS handles and carries no bound.
#[cfg(not(target_arch = "wasm32"))]
pub trait MaybeSync: Send + Sync {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Send + Sync + ?Sized> MaybeSync for T {}
#[cfg(target_arch = "wasm32")]
pub trait MaybeSync {}
#[cfg(target_arch = "wasm32")]
impl<T: ?Sized> MaybeSync for T {}

pub trait Vault: MaybeSync {
    fn read<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<Vec<u8>>>;
    /// Create or truncate; parent dirs are created.
    fn write<'a>(&'a self, path: &'a str, data: &'a [u8]) -> BoxFut<'a, VResult<()>>;
    /// Direct children of `dir` ("" = vault root), sorted by name.
    fn list<'a>(&'a self, dir: &'a str) -> BoxFut<'a, VResult<Vec<Entry>>>;
    /// Move a file or dir; fails with Exists if `to` exists.
    fn rename<'a>(&'a self, from: &'a str, to: &'a str) -> BoxFut<'a, VResult<()>>;
    /// Remove a file, or a dir recursively.
    fn delete<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<()>>;
    /// None if the path does not exist.
    fn stat<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<Option<Meta>>>;
    /// mkdir -p.
    fn mkdir<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<()>>;

    fn read_string<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<String>> {
        Box::pin(async move {
            let b = self.read(path).await?;
            String::from_utf8(b).map_err(|e| VaultError::new(ErrKind::Io, e.to_string()))
        })
    }
    fn mtime<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<u64>> {
        Box::pin(async move {
            match self.stat(path).await? {
                Some(m) => Ok(m.mtime_ms),
                None => Err(VaultError::new(ErrKind::NotFound, path.to_string())),
            }
        })
    }
}

/// Normalise a vault-relative path: trims slashes, drops "." and empty parts,
/// rejects "..", backslashes, NUL and absolute paths. "" = root.
pub fn norm(path: &str) -> VResult<String> {
    if path.contains('\\') || path.contains('\0') {
        return Err(VaultError::new(ErrKind::InvalidPath, path));
    }
    if path.starts_with('/') && path.trim_matches('/').contains(':') {
        return Err(VaultError::new(ErrKind::InvalidPath, path));
    }
    let mut out: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => return Err(VaultError::new(ErrKind::InvalidPath, path)),
            p if p.contains(':') && out.is_empty() => {
                return Err(VaultError::new(ErrKind::InvalidPath, path))
            }
            p => out.push(p),
        }
    }
    Ok(out.join("/"))
}

/// Parent of a normalised path ("" for top-level entries).
pub fn parent(p: &str) -> &str {
    p.rfind('/').map(|i| &p[..i]).unwrap_or("")
}

/// Drive a future that never really suspends (StdFsVault, MemVault) to
/// completion on the current thread. Panics if it returns Pending, which would
/// mean a truly async vault was handed to sync code.
pub fn block_ready<F: Future>(f: F) -> F::Output {
    use std::task::{Context, Poll, Waker};
    let mut f = std::pin::pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    match f.as_mut().poll(&mut cx) {
        Poll::Ready(v) => v,
        Poll::Pending => panic!("block_ready: future is not ready (async vault in sync context)"),
    }
}

// ---------------------------------------------------------------- StdFsVault
#[cfg(not(target_arch = "wasm32"))]
pub use stdfs::StdFsVault;

#[cfg(not(target_arch = "wasm32"))]
mod stdfs {
    use super::*;
    use std::path::{Path, PathBuf};

    /// Vault rooted at a directory on the local filesystem (desktop/mobile).
    pub struct StdFsVault {
        root: PathBuf,
    }
    impl StdFsVault {
        pub fn new(root: impl Into<PathBuf>) -> Self {
            Self { root: root.into() }
        }
        pub fn root(&self) -> &Path {
            &self.root
        }
        fn abs(&self, p: &str) -> VResult<PathBuf> {
            let n = norm(p)?;
            Ok(if n.is_empty() { self.root.clone() } else { self.root.join(n) })
        }
    }
    fn meta_of(m: &std::fs::Metadata) -> Meta {
        let mtime_ms = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        Meta { is_dir: m.is_dir(), size: if m.is_dir() { 0 } else { m.len() }, mtime_ms }
    }
    fn ready<'a, T: Send + 'a>(v: T) -> BoxFut<'a, T> {
        Box::pin(std::future::ready(v))
    }

    impl Vault for StdFsVault {
        fn read<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<Vec<u8>>> {
            ready((|| {
                let a = self.abs(path)?;
                if a.is_dir() {
                    return Err(VaultError::new(ErrKind::IsADir, path));
                }
                Ok(std::fs::read(a)?)
            })())
        }
        fn write<'a>(&'a self, path: &'a str, data: &'a [u8]) -> BoxFut<'a, VResult<()>> {
            ready((|| {
                let a = self.abs(path)?;
                if norm(path)?.is_empty() || a.is_dir() {
                    return Err(VaultError::new(ErrKind::IsADir, path));
                }
                if let Some(p) = a.parent() {
                    std::fs::create_dir_all(p)?;
                }
                Ok(std::fs::write(a, data)?)
            })())
        }
        fn list<'a>(&'a self, dir: &'a str) -> BoxFut<'a, VResult<Vec<Entry>>> {
            ready((|| {
                let a = self.abs(dir)?;
                if a.is_file() {
                    return Err(VaultError::new(ErrKind::NotADir, dir));
                }
                let mut v = Vec::new();
                for e in std::fs::read_dir(a)? {
                    let e = e?;
                    let m = e.metadata()?;
                    v.push(Entry { name: e.file_name().to_string_lossy().into_owned(), meta: meta_of(&m) });
                }
                v.sort_by(|x, y| x.name.cmp(&y.name));
                Ok(v)
            })())
        }
        fn rename<'a>(&'a self, from: &'a str, to: &'a str) -> BoxFut<'a, VResult<()>> {
            ready((|| {
                let (f, t) = (self.abs(from)?, self.abs(to)?);
                if norm(from)?.is_empty() || norm(to)?.is_empty() {
                    return Err(VaultError::new(ErrKind::InvalidPath, "root"));
                }
                if !f.exists() {
                    return Err(VaultError::new(ErrKind::NotFound, from));
                }
                if t.exists() {
                    return Err(VaultError::new(ErrKind::Exists, to));
                }
                if let Some(p) = t.parent() {
                    std::fs::create_dir_all(p)?;
                }
                Ok(std::fs::rename(f, t)?)
            })())
        }
        fn delete<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<()>> {
            ready((|| {
                if norm(path)?.is_empty() {
                    return Err(VaultError::new(ErrKind::InvalidPath, "refusing to delete vault root"));
                }
                let a = self.abs(path)?;
                let m = std::fs::symlink_metadata(&a)?;
                if m.is_dir() {
                    Ok(std::fs::remove_dir_all(a)?)
                } else {
                    Ok(std::fs::remove_file(a)?)
                }
            })())
        }
        fn stat<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<Option<Meta>>> {
            ready((|| {
                let a = self.abs(path)?;
                match std::fs::metadata(a) {
                    Ok(m) => Ok(Some(meta_of(&m))),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                    Err(e) => Err(e.into()),
                }
            })())
        }
        fn mkdir<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<()>> {
            ready((|| Ok(std::fs::create_dir_all(self.abs(path)?)?))())
        }
    }
}

// ----------------------------------------------------------------- MemVault
enum Node {
    File(Vec<u8>, u64),
    Dir(u64),
}

/// In-memory vault (tests, scratch). mtime is a logical clock: every mutation
/// bumps it by 1, so ordering is observable without a wall clock on wasm.
pub struct MemVault {
    inner: Mutex<(BTreeMap<String, Node>, u64)>,
}
impl Default for MemVault {
    fn default() -> Self {
        Self::new()
    }
}
impl MemVault {
    pub fn new() -> Self {
        Self { inner: Mutex::new((BTreeMap::new(), 0)) }
    }
    fn op<T>(&self, f: impl FnOnce(&mut BTreeMap<String, Node>, &mut u64) -> VResult<T>) -> VResult<T> {
        let mut g = self.inner.lock().map_err(|_| VaultError::new(ErrKind::Io, "poisoned"))?;
        let (m, clk) = &mut *g;
        f(m, clk)
    }
}
fn mkdirs(m: &mut BTreeMap<String, Node>, p: &str, t: u64) -> VResult<()> {
    let mut cur = String::new();
    for part in p.split('/').filter(|s| !s.is_empty()) {
        if !cur.is_empty() {
            cur.push('/');
        }
        cur.push_str(part);
        match m.get(&cur) {
            Some(Node::File(..)) => return Err(VaultError::new(ErrKind::NotADir, cur.clone())),
            Some(Node::Dir(_)) => {}
            None => {
                m.insert(cur.clone(), Node::Dir(t));
            }
        }
    }
    Ok(())
}
fn under(m: &BTreeMap<String, Node>, p: &str) -> Vec<String> {
    let pre = format!("{p}/");
    m.range(pre.clone()..).take_while(|(k, _)| k.starts_with(&pre)).map(|(k, _)| k.clone()).collect()
}
fn mready<'a, T: 'a>(v: VResult<T>) -> BoxFut<'a, VResult<T>>
where
    VResult<T>: MaybeSend,
{
    Box::pin(std::future::ready(v))
}
#[cfg(not(target_arch = "wasm32"))]
pub trait MaybeSend: Send {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Send> MaybeSend for T {}
#[cfg(target_arch = "wasm32")]
pub trait MaybeSend {}
#[cfg(target_arch = "wasm32")]
impl<T> MaybeSend for T {}

impl Vault for MemVault {
    fn read<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<Vec<u8>>> {
        mready(self.op(|m, _| {
            let p = norm(path)?;
            match m.get(&p) {
                Some(Node::File(d, _)) => Ok(d.clone()),
                Some(Node::Dir(_)) => Err(VaultError::new(ErrKind::IsADir, path)),
                None if p.is_empty() => Err(VaultError::new(ErrKind::IsADir, path)),
                None => Err(VaultError::new(ErrKind::NotFound, path)),
            }
        }))
    }
    fn write<'a>(&'a self, path: &'a str, data: &'a [u8]) -> BoxFut<'a, VResult<()>> {
        mready(self.op(|m, clk| {
            let p = norm(path)?;
            if p.is_empty() || matches!(m.get(&p), Some(Node::Dir(_))) {
                return Err(VaultError::new(ErrKind::IsADir, path));
            }
            *clk += 1;
            mkdirs(m, parent(&p), *clk)?;
            m.insert(p, Node::File(data.to_vec(), *clk));
            Ok(())
        }))
    }
    fn list<'a>(&'a self, dir: &'a str) -> BoxFut<'a, VResult<Vec<Entry>>> {
        mready(self.op(|m, _| {
            let p = norm(dir)?;
            if !p.is_empty() {
                match m.get(&p) {
                    Some(Node::Dir(_)) => {}
                    Some(Node::File(..)) => return Err(VaultError::new(ErrKind::NotADir, dir)),
                    None => return Err(VaultError::new(ErrKind::NotFound, dir)),
                }
            }
            let keys: Vec<&String> = if p.is_empty() { m.keys().collect() } else { m.keys().filter(|k| k.starts_with(&format!("{p}/"))).collect() };
            let mut v = Vec::new();
            for k in keys {
                let rest = if p.is_empty() { k.as_str() } else { &k[p.len() + 1..] };
                if rest.contains('/') {
                    continue;
                }
                let meta = match &m[k] {
                    Node::File(d, t) => Meta { is_dir: false, size: d.len() as u64, mtime_ms: *t },
                    Node::Dir(t) => Meta { is_dir: true, size: 0, mtime_ms: *t },
                };
                v.push(Entry { name: rest.to_string(), meta });
            }
            v.sort_by(|x, y| x.name.cmp(&y.name));
            Ok(v)
        }))
    }
    fn rename<'a>(&'a self, from: &'a str, to: &'a str) -> BoxFut<'a, VResult<()>> {
        mready(self.op(|m, clk| {
            let (f, t) = (norm(from)?, norm(to)?);
            if f.is_empty() || t.is_empty() || t.starts_with(&format!("{f}/")) {
                return Err(VaultError::new(ErrKind::InvalidPath, to));
            }
            if !m.contains_key(&f) {
                return Err(VaultError::new(ErrKind::NotFound, from));
            }
            if m.contains_key(&t) {
                return Err(VaultError::new(ErrKind::Exists, to));
            }
            *clk += 1;
            mkdirs(m, parent(&t), *clk)?;
            let mut keys = under(m, &f);
            keys.insert(0, f.clone());
            for k in keys {
                let n = m.remove(&k).expect("key listed");
                m.insert(format!("{t}{}", &k[f.len()..]), n);
            }
            Ok(())
        }))
    }
    fn delete<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<()>> {
        mready(self.op(|m, _| {
            let p = norm(path)?;
            if p.is_empty() {
                return Err(VaultError::new(ErrKind::InvalidPath, "refusing to delete vault root"));
            }
            if m.remove(&p).is_none() {
                return Err(VaultError::new(ErrKind::NotFound, path));
            }
            for k in under(m, &p) {
                m.remove(&k);
            }
            Ok(())
        }))
    }
    fn stat<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<Option<Meta>>> {
        mready(self.op(|m, _| {
            let p = norm(path)?;
            if p.is_empty() {
                return Ok(Some(Meta { is_dir: true, size: 0, mtime_ms: 0 }));
            }
            Ok(m.get(&p).map(|n| match n {
                Node::File(d, t) => Meta { is_dir: false, size: d.len() as u64, mtime_ms: *t },
                Node::Dir(t) => Meta { is_dir: true, size: 0, mtime_ms: *t },
            }))
        }))
    }
    fn mkdir<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<()>> {
        mready(self.op(|m, clk| {
            let p = norm(path)?;
            *clk += 1;
            mkdirs(m, &p, *clk)
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One behavioural suite, run against every implementation.
    fn suite(v: &dyn Vault) {
        // generic helper: a `let b = block_ready;` binding would be monomorphic
        fn b<F: Future>(f: F) -> F::Output {
            block_ready(f)
        }
        assert_eq!(b(v.stat("a.md")).unwrap(), None);
        b(v.write("dir/sub/a.md", b"# hi")).unwrap();
        assert_eq!(b(v.read_string("dir/sub/a.md")).unwrap(), "# hi");
        assert_eq!(b(v.read("./dir//sub/a.md")).unwrap(), b"# hi");
        let m = b(v.stat("dir/sub/a.md")).unwrap().unwrap();
        assert!(!m.is_dir && m.size == 4);
        assert!(b(v.stat("dir")).unwrap().unwrap().is_dir);
        b(v.write("dir/b.md", b"b")).unwrap();
        let names: Vec<_> = b(v.list("dir")).unwrap().into_iter().map(|e| (e.name, e.meta.is_dir)).collect();
        assert_eq!(names, vec![("b.md".into(), false), ("sub".into(), true)]);
        assert!(b(v.list("")).unwrap().iter().any(|e| e.name == "dir"));
        // overwrite
        b(v.write("dir/b.md", b"bb")).unwrap();
        assert_eq!(b(v.read("dir/b.md")).unwrap(), b"bb");
        // rename file + dir
        assert_eq!(b(v.rename("dir/b.md", "dir/sub/a.md")).unwrap_err().kind, ErrKind::Exists);
        b(v.rename("dir/b.md", "top/c.md")).unwrap();
        assert_eq!(b(v.stat("dir/b.md")).unwrap(), None);
        assert_eq!(b(v.read("top/c.md")).unwrap(), b"bb");
        b(v.rename("dir", "moved")).unwrap();
        assert_eq!(b(v.read_string("moved/sub/a.md")).unwrap(), "# hi");
        assert_eq!(b(v.stat("dir/sub/a.md")).unwrap(), None);
        assert_eq!(b(v.rename("nope", "x")).unwrap_err().kind, ErrKind::NotFound);
        // mkdir, delete recursive
        b(v.mkdir("e/f")).unwrap();
        assert!(b(v.stat("e/f")).unwrap().unwrap().is_dir);
        b(v.delete("moved")).unwrap();
        assert_eq!(b(v.stat("moved/sub/a.md")).unwrap(), None);
        assert_eq!(b(v.delete("moved")).unwrap_err().kind, ErrKind::NotFound);
        assert_eq!(b(v.read("nope.md")).unwrap_err().kind, ErrKind::NotFound);
        assert_eq!(b(v.read("top")).unwrap_err().kind, ErrKind::IsADir);
        // path safety
        for bad in ["../x", "a/../../x", "a\\b", "C:/x"] {
            assert_eq!(b(v.read(bad)).unwrap_err().kind, ErrKind::InvalidPath, "{bad}");
            assert_eq!(b(v.write(bad, b"")).unwrap_err().kind, ErrKind::InvalidPath, "{bad}");
        }
        assert_eq!(b(v.delete("")).unwrap_err().kind, ErrKind::InvalidPath);
        assert!(b(v.mtime("top/c.md")).is_ok());
        assert_eq!(b(v.mtime("zz")).unwrap_err().kind, ErrKind::NotFound);
    }

    #[test]
    fn norm_rules() {
        assert_eq!(norm("/a//b/./c/").unwrap(), "a/b/c");
        assert_eq!(norm("").unwrap(), "");
        assert!(norm("a/../b").is_err());
        assert_eq!(parent("a/b/c"), "a/b");
        assert_eq!(parent("a"), "");
    }

    #[test]
    fn mem_vault() {
        suite(&MemVault::new());
    }

    #[test]
    fn mem_mtime_monotonic() {
        let v = MemVault::new();
        block_ready(v.write("a", b"1")).unwrap();
        let t1 = block_ready(v.mtime("a")).unwrap();
        block_ready(v.write("a", b"2")).unwrap();
        assert!(block_ready(v.mtime("a")).unwrap() > t1);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn std_fs_vault() {
        let dir = std::env::temp_dir().join(format!("osd-vault-{}-{}", std::process::id(), line!()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        suite(&StdFsVault::new(&dir));
        // files land where std::fs expects them (desktop behaviour unchanged)
        block_ready(StdFsVault::new(&dir).write("n/x.md", b"z")).unwrap();
        assert_eq!(std::fs::read(dir.join("n/x.md")).unwrap(), b"z");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn vault_is_object_safe_and_send() {
        fn need_send<T: Send + Sync>(_: &T) {}
        let v: Box<dyn Vault + Send + Sync> = Box::new(MemVault::new());
        need_send(&v);
        let f = v.stat("x");
        fn fut_send<F: Send>(_: &F) {}
        fut_send(&f);
    }
}
