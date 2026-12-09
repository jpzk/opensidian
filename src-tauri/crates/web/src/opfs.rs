// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* OpfsVault — the core Vault trait on the browser's Origin Private File System
   (navigator.storage.getDirectory()). The vault is a sub-directory of the OPFS
   root (default "vault"), so app scratch data can live beside it later.
   Calls go through js_sys::Reflect on the standard File System API objects
   (FileSystemDirectoryHandle / FileSystemFileHandle / FileSystemWritableFileStream)
   so this crate needs no web-sys and the lock gains nothing.
   Browser notes (docs/web.md): createWritable() on the main thread = Chromium
   and Firefox; rename = copy + remove (FileSystemHandle.move is not universal),
   so a renamed file gets a fresh mtime. */
use js_sys::{Array, Function, Object, Promise, Reflect, Uint8Array};
use opensidian_core::vault::{norm, parent, BoxFut, Entry, ErrKind, Meta, VResult, Vault, VaultError};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

pub struct OpfsVault {
    root: JsValue,
}

fn js_err(e: JsValue, what: &str) -> VaultError {
    let name = Reflect::get(&e, &"name".into()).ok().and_then(|v| v.as_string()).unwrap_or_default();
    let msg = Reflect::get(&e, &"message".into()).ok().and_then(|v| v.as_string()).unwrap_or_default();
    let kind = match name.as_str() {
        "NotFoundError" => ErrKind::NotFound,
        "TypeMismatchError" => ErrKind::NotADir,
        "InvalidModificationError" => ErrKind::Exists,
        "NotAllowedError" | "SecurityError" => ErrKind::Unsupported,
        _ => ErrKind::Io,
    };
    VaultError::new(kind, format!("{what}: {name} {msg}"))
}

fn call(obj: &JsValue, method: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
    let f: Function = Reflect::get(obj, &method.into())?.dyn_into()?;
    let a = Array::new();
    for x in args {
        a.push(x);
    }
    Reflect::apply(&f, obj, &a)
}

async fn call_await(obj: &JsValue, method: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
    let p = call(obj, method, args)?;
    JsFuture::from(Promise::resolve(&p)).await
}

fn opts(key: &str, val: bool) -> JsValue {
    let o = Object::new();
    let _ = Reflect::set(&o, &key.into(), &JsValue::from_bool(val));
    o.into()
}

fn leaf(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

impl OpfsVault {
    /// Open (creating if needed) OPFS:/<dir> as the vault.
    pub async fn open(dir: &str) -> VResult<OpfsVault> {
        let storage = Reflect::get(&js_sys::global(), &"navigator".into())
            .and_then(|n| Reflect::get(&n, &"storage".into()))
            .map_err(|e| js_err(e, "navigator.storage"))?;
        if storage.is_undefined() {
            return Err(VaultError::new(ErrKind::Unsupported, "navigator.storage is unavailable (needs https or localhost)"));
        }
        let top = call_await(&storage, "getDirectory", &[]).await.map_err(|e| js_err(e, "getDirectory"))?;
        let root = call_await(&top, "getDirectoryHandle", &[dir.into(), opts("create", true)])
            .await
            .map_err(|e| js_err(e, dir))?;
        Ok(OpfsVault { root })
    }

    /// handle of the normalised dir `p` ("" = root)
    async fn dir(&self, p: &str, create: bool) -> VResult<JsValue> {
        let mut h = self.root.clone();
        for part in p.split('/').filter(|s| !s.is_empty()) {
            h = call_await(&h, "getDirectoryHandle", &[part.into(), opts("create", create)])
                .await
                .map_err(|e| js_err(e, p))?;
        }
        Ok(h)
    }

    async fn file_meta(file_handle: &JsValue, p: &str) -> VResult<Meta> {
        let f = call_await(file_handle, "getFile", &[]).await.map_err(|e| js_err(e, p))?;
        let size = Reflect::get(&f, &"size".into()).ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
        let mt = Reflect::get(&f, &"lastModified".into()).ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
        Ok(Meta { is_dir: false, size: size as u64, mtime_ms: mt as u64 })
    }

    fn dir_meta() -> Meta {
        Meta { is_dir: true, size: 0, mtime_ms: 0 }
    }

    async fn read_n(&self, p: &str) -> VResult<Vec<u8>> {
        let d = self.dir(parent(p), false).await?;
        let fh = call_await(&d, "getFileHandle", &[leaf(p).into()]).await.map_err(|e| js_err(e, p))?;
        let f = call_await(&fh, "getFile", &[]).await.map_err(|e| js_err(e, p))?;
        let buf = call_await(&f, "arrayBuffer", &[]).await.map_err(|e| js_err(e, p))?;
        Ok(Uint8Array::new(&buf).to_vec())
    }

    async fn write_n(&self, p: &str, data: &[u8]) -> VResult<()> {
        if p.is_empty() {
            return Err(VaultError::new(ErrKind::IsADir, "vault root"));
        }
        let d = self.dir(parent(p), true).await?;
        let fh = call_await(&d, "getFileHandle", &[leaf(p).into(), opts("create", true)])
            .await
            .map_err(|e| js_err(e, p))?;
        let w = call_await(&fh, "createWritable", &[]).await.map_err(|e| js_err(e, p))?;
        let bytes: JsValue = Uint8Array::from(data).into();
        if let Err(e) = call_await(&w, "write", &[bytes]).await {
            let _ = call_await(&w, "abort", &[]).await; // keep the old bytes
            return Err(js_err(e, p));
        }
        call_await(&w, "close", &[]).await.map_err(|e| js_err(e, p))?;
        Ok(())
    }

    async fn list_n(&self, p: &str) -> VResult<Vec<Entry>> {
        let d = self.dir(p, false).await?;
        let it = call(&d, "entries", &[]).map_err(|e| js_err(e, p))?;
        let mut out = Vec::new();
        loop {
            let step = call_await(&it, "next", &[]).await.map_err(|e| js_err(e, p))?;
            if Reflect::get(&step, &"done".into()).ok().and_then(|v| v.as_bool()).unwrap_or(true) {
                break;
            }
            let pair = Reflect::get(&step, &"value".into()).map_err(|e| js_err(e, p))?;
            let name = Reflect::get_u32(&pair, 0).ok().and_then(|v| v.as_string()).unwrap_or_default();
            let h = Reflect::get_u32(&pair, 1).map_err(|e| js_err(e, p))?;
            let kind = Reflect::get(&h, &"kind".into()).ok().and_then(|v| v.as_string()).unwrap_or_default();
            let meta = if kind == "directory" { Self::dir_meta() } else { Self::file_meta(&h, &name).await? };
            out.push(Entry { name, meta });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    async fn stat_n(&self, p: &str) -> VResult<Option<Meta>> {
        if p.is_empty() {
            return Ok(Some(Self::dir_meta()));
        }
        let d = match self.dir(parent(p), false).await {
            Ok(d) => d,
            Err(e) if matches!(e.kind, ErrKind::NotFound | ErrKind::NotADir) => return Ok(None),
            Err(e) => return Err(e),
        };
        match call_await(&d, "getFileHandle", &[leaf(p).into()]).await {
            Ok(fh) => return Self::file_meta(&fh, p).await.map(Some),
            // TypeMismatchError (or anything else) = maybe a directory: fall through
            Err(e) if js_err(e.clone(), p).kind == ErrKind::NotFound => return Ok(None),
            Err(_) => {}
        }
        match call_await(&d, "getDirectoryHandle", &[leaf(p).into()]).await {
            Ok(_) => Ok(Some(Self::dir_meta())),
            Err(e) => {
                let e = js_err(e, p);
                if e.kind == ErrKind::NotFound { Ok(None) } else { Err(e) }
            }
        }
    }

    async fn delete_n(&self, p: &str) -> VResult<()> {
        if p.is_empty() {
            return Err(VaultError::new(ErrKind::InvalidPath, "refusing to delete the vault root"));
        }
        let d = self.dir(parent(p), false).await?;
        call_await(&d, "removeEntry", &[leaf(p).into(), opts("recursive", true)])
            .await
            .map_err(|e| js_err(e, p))?;
        Ok(())
    }

    /// copy `from` to `to` (file, or dir tree); `to` must not exist
    async fn copy_n(&self, from: &str, to: &str) -> VResult<()> {
        let mut stack = vec![(from.to_string(), to.to_string())];
        while let Some((f, t)) = stack.pop() {
            match self.stat_n(&f).await? {
                None => return Err(VaultError::new(ErrKind::NotFound, f)),
                Some(m) if m.is_dir => {
                    self.dir(&t, true).await?;
                    for e in self.list_n(&f).await? {
                        stack.push((format!("{f}/{}", e.name), format!("{t}/{}", e.name)));
                    }
                }
                Some(_) => {
                    let b = self.read_n(&f).await?;
                    self.write_n(&t, &b).await?;
                }
            }
        }
        Ok(())
    }

    async fn rename_n(&self, from: &str, to: &str) -> VResult<()> {
        if from.is_empty() || to.is_empty() || to == from || to.starts_with(&format!("{from}/")) {
            return Err(VaultError::new(ErrKind::InvalidPath, format!("{from} -> {to}")));
        }
        if self.stat_n(to).await?.is_some() {
            return Err(VaultError::new(ErrKind::Exists, to));
        }
        self.copy_n(from, to).await?;
        self.delete_n(from).await
    }
}

macro_rules! normed {
    ($p:expr) => {
        match norm($p) {
            Ok(p) => p,
            Err(e) => return Box::pin(async move { Err(e) }),
        }
    };
}

impl Vault for OpfsVault {
    fn read<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<Vec<u8>>> {
        let p = normed!(path);
        Box::pin(async move { self.read_n(&p).await })
    }
    fn write<'a>(&'a self, path: &'a str, data: &'a [u8]) -> BoxFut<'a, VResult<()>> {
        let p = normed!(path);
        Box::pin(async move { self.write_n(&p, data).await })
    }
    fn list<'a>(&'a self, dir: &'a str) -> BoxFut<'a, VResult<Vec<Entry>>> {
        let p = normed!(dir);
        Box::pin(async move { self.list_n(&p).await })
    }
    fn rename<'a>(&'a self, from: &'a str, to: &'a str) -> BoxFut<'a, VResult<()>> {
        let f = normed!(from);
        let t = normed!(to);
        Box::pin(async move { self.rename_n(&f, &t).await })
    }
    fn delete<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<()>> {
        let p = normed!(path);
        Box::pin(async move { self.delete_n(&p).await })
    }
    fn stat<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<Option<Meta>>> {
        let p = normed!(path);
        Box::pin(async move { self.stat_n(&p).await })
    }
    fn mkdir<'a>(&'a self, path: &'a str) -> BoxFut<'a, VResult<()>> {
        let p = normed!(path);
        Box::pin(async move { self.dir(&p, true).await.map(|_| ()) })
    }
}
