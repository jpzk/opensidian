// SPDX-License-Identifier: GPL-3.0-or-later
//! The comment files of a vault on disk. Everything goes through `vaultfs`:
//! each folder on the way is opened without following links, so a comment
//! folder that is (or becomes) a symlink is refused, also one that points back
//! into the vault, and a write replaces the file in one step.
//!
//! A store holds no state besides the vault path and the folder, and takes no
//! lock. The caller runs one write at a time; what other programs do to the
//! files in between is noticed here (see [`Store::change`]).

use super::file::{CommentFile, FileError};
use super::folder::Folder;
use super::{id, MAX_FILE_BYTES};
use crate::vaultfs::{self, Vault};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

/// Tries for an unused id before giving up (each one is free with 40 random bits).
const ID_TRIES: usize = 16;
/// Tries for a file that another program keeps writing.
const CHANGE_TRIES: usize = 3;

#[derive(Debug)]
pub enum StoreError {
    /// no comment with this id
    Unknown(String),
    BadId,
    /// another program changed the file at the same time
    Busy,
    /// the caller of `change` decided not to (it knows why)
    Refused,
    /// no unused id found
    NoId,
    File(FileError),
    Io(io::Error),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Unknown(id) => write!(f, "there is no comment {id}"),
            StoreError::BadId => f.write_str("this is not a comment id"),
            StoreError::Busy => f.write_str("the comment file was changed by another program, try again"),
            StoreError::Refused => f.write_str("the comment was not changed"),
            StoreError::NoId => f.write_str("no unused comment id was found"),
            StoreError::File(e) => write!(f, "{e}"),
            StoreError::Io(e) => write!(f, "the comment file cannot be accessed: {e}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<FileError> for StoreError {
    fn from(e: FileError) -> Self {
        StoreError::File(e)
    }
}

impl From<io::Error> for StoreError {
    fn from(e: io::Error) -> Self {
        StoreError::Io(e)
    }
}

type R<T> = Result<T, StoreError>;

#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
    folder: Folder,
}

impl Store {
    pub fn new(root: &Path, folder: Folder) -> Store {
        Store { root: root.to_path_buf(), folder }
    }

    pub fn folder(&self) -> &Folder {
        &self.folder
    }

    /// Only a well-formed id becomes a path, so an id can never name another file.
    fn rel(&self, id: &str) -> R<PathBuf> {
        if !id::is_id(id) {
            return Err(StoreError::BadId);
        }
        Ok(self.folder.rel().join(id::file_name(id)))
    }

    /// Ids of the comment files in the folder, sorted. No folder = none.
    pub fn ids(&self) -> R<Vec<String>> {
        let list = match Vault::open(&self.root)?.p_list(&self.folder.rel()) {
            Ok(l) => l,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut v: Vec<String> = list.iter().filter(|(_, k)| *k == "file").filter_map(|(n, _)| id::from_file_name(n)).map(str::to_string).collect();
        v.sort();
        Ok(v)
    }

    fn bytes(&self, v: &Vault, id: &str) -> R<Vec<u8>> {
        v.read(&self.rel(id)?, MAX_FILE_BYTES as u64).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => StoreError::Unknown(id.to_string()),
            io::ErrorKind::FileTooLarge => StoreError::File(FileError::TooLarge { bytes: MAX_FILE_BYTES + 1, max: MAX_FILE_BYTES }),
            _ => StoreError::Io(e),
        })
    }

    pub fn read(&self, id: &str) -> R<CommentFile> {
        Ok(CommentFile::parse(&self.bytes(&Vault::open(&self.root)?, id)?)?)
    }

    /// The whole file as text, for the index.
    pub fn text(&self, id: &str) -> R<String> {
        String::from_utf8(self.bytes(&Vault::open(&self.root)?, id)?).map_err(|_| FileError::NotUtf8.into())
    }

    /// Write a new message under an unused id and return the id. `taken` says
    /// whether an id is used anywhere in the vault (the index knows); the name
    /// itself is claimed with "fail if it exists", so a file that appeared a
    /// moment ago is never overwritten.
    pub fn create(&self, c: &CommentFile, taken: &dyn Fn(&str) -> bool) -> R<String> {
        self.create_with(c, taken, &mut vaultfs::os_random)
    }

    fn create_with(&self, c: &CommentFile, taken: &dyn Fn(&str) -> bool, random: &mut dyn FnMut(&mut [u8]) -> io::Result<()>) -> R<String> {
        let bytes = c.render()?;
        let v = Vault::open(&self.root)?;
        for _ in 0..ID_TRIES {
            let id = id::generate(random)?;
            if taken(&id) {
                continue;
            }
            let rel = self.rel(&id)?;
            match v.create_new(&rel, true) {
                Ok(f) => drop(f),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
            // the empty file is ours: replace it in one step, so nobody reads half a comment
            if let Err(e) = v.write_atomic(&rel, &bytes, true) {
                let _ = v.unlink(&rel);
                return Err(e.into());
            }
            return Ok(id);
        }
        Err(StoreError::NoId)
    }

    /// Read the file again, let `f` change it, write it if that changed a byte.
    /// Returns whether it was written. If another program wrote the file while `f`
    /// ran, `f` runs again on the new content instead of undoing it.
    ///
    /// This makes a lost update unlikely, it does not rule it out: a file system has
    /// no "replace only if unchanged", so what another program writes between the
    /// last check and the rename is overwritten. Writers in this app are not
    /// affected, they hold the index lock.
    pub fn change(&self, id: &str, mut f: impl FnMut(&mut CommentFile) -> R<()>) -> R<bool> {
        let v = Vault::open(&self.root)?;
        let rel = self.rel(id)?;
        for _ in 0..CHANGE_TRIES {
            let old = self.bytes(&v, id)?;
            let mut c = CommentFile::parse(&old)?;
            f(&mut c)?;
            let new = c.render()?;
            if new == old {
                return Ok(false);
            }
            if self.bytes(&v, id)? != old {
                continue;
            }
            v.write_atomic(&rel, &new, true)?;
            return Ok(true);
        }
        Err(StoreError::Busy)
    }

    /// Delete the file of `id`, but only if it is a comment.
    pub fn remove(&self, id: &str) -> R<()> {
        let v = Vault::open(&self.root)?;
        match CommentFile::parse(&self.bytes(&v, id)?) {
            Err(FileError::NotAComment) => return Err(FileError::NotAComment.into()),
            // a broken or newer comment file can still be deleted
            Ok(_) | Err(_) => {}
        }
        Ok(v.unlink(&self.rel(id)?)?)
    }
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
