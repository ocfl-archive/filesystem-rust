// Copyright 2026 University Library Basel
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::time::SystemTime;

/// Immutable metadata snapshot for a file or directory entry returned by
/// [`ReadOnlyFileSystem::stat`] and [`ReadOnlyFileSystem::read_dir`].
///
/// Modeled after Go's `io/fs.FileInfo` and Java's `org.objectspace.filesystem.FileInfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInfo {
    /// Base name of the entry (may be empty for some backend roots).
    pub name: String,
    /// Byte length for regular files (`-1` if unknown, e.g. HTTP without `Content-Length`);
    /// typically `0` for directories.
    pub size: i64,
    /// `true` if the entry represents a directory (or a `.zip` archive exposed via
    /// `ZipAsFolderFileSystem`).
    pub directory: bool,
    /// Last modification timestamp, `Some(UNIX_EPOCH)` when unavailable, or `None` for
    /// synthesized parent directories inside ZIP archives.
    pub modified: Option<SystemTime>,
}

impl FileInfo {
    /// Creates a new [`FileInfo`] instance.
    pub fn new(
        name: impl Into<String>,
        size: i64,
        directory: bool,
        modified: Option<SystemTime>,
    ) -> Self {
        Self {
            name: name.into(),
            size,
            directory,
            modified,
        }
    }

    /// Returns `true` if this entry is a directory.
    pub fn is_dir(&self) -> bool {
        self.directory
    }
}

/// A read-only virtual filesystem whose paths are relative to its root, use `/`
/// separators, and disallow `..` traversal, leading `/`, `:`, and `\`.
///
/// Modeled after Go's `io/fs.FS` (together with `ReadDirFS`, `ReadFileFS`,
/// `StatFS`, and `SubFS`) and Java's `ReadOnlyFileSystem`.
pub trait ReadOnlyFileSystem: Send + Sync {
    /// Opens the file at `path` for reading.
    fn open(&self, path: &str) -> io::Result<Box<dyn Read + Send>>;

    /// Lists direct child entries of the directory at `path` (`""` for root).
    fn read_dir(&self, path: &str) -> io::Result<Vec<FileInfo>>;

    /// Returns metadata for the file or directory at `path`.
    fn stat(&self, path: &str) -> io::Result<FileInfo>;

    /// Returns a [`ReadOnlyFileSystem`] view rooted at the subdirectory `path`.
    /// Sub-views do not close shared clients, pools, or backing stores owned by the parent.
    fn sub(&self, path: &str) -> io::Result<Box<dyn ReadOnlyFileSystem>>;

    /// Reads the entire file at `path` into a `Vec<u8>`.
    fn read_file(&self, path: &str) -> io::Result<Vec<u8>> {
        let mut reader = self.open(path)?;
        let mut buf = Vec::new();
        reader.read_to_end(&mut buf)?;
        Ok(buf)
    }

    /// Returns `true` if directory `path` has no direct child entries.
    fn is_empty(&self, path: &str) -> io::Result<bool> {
        Ok(self.read_dir(path)?.is_empty())
    }

    /// Returns a [`WritableFileSystem`] reference if this backend supports write operations.
    fn as_writable(&self) -> Option<&dyn WritableFileSystem> {
        None
    }

    /// Returns the resolved local OS path if this backend is backed by `LocalFileSystem`.
    /// Used by `VirtualFileSystem::copy` to detect identical files across distinct mounts.
    fn local_full_path(&self, _path: &str) -> Option<io::Result<PathBuf>> {
        None
    }

    /// Releases resources owned by this filesystem instance.
    fn close(&self) -> io::Result<()> {
        Ok(())
    }
}

/// A writable virtual filesystem extending [`ReadOnlyFileSystem`] with mutation operations.
///
/// Modeled after Go's `pkg/writefs` and Java's `WritableFileSystem`.
pub trait WritableFileSystem: ReadOnlyFileSystem {
    /// Creates or truncates the file at `path` for writing, creating missing parent
    /// directories where supported.
    fn create(&self, path: &str) -> io::Result<Box<dyn Write + Send>>;

    /// Opens an existing file at `path` for appending.
    fn append(&self, path: &str) -> io::Result<Box<dyn Write + Send>>;

    /// Creates the directory at `path`, including any missing parent directories.
    fn mkdir(&self, path: &str) -> io::Result<()>;

    /// Renames or moves an entry within the same filesystem.
    fn rename(&self, source: &str, destination: &str) -> io::Result<()>;

    /// Removes a file or empty directory at `path`.
    fn remove(&self, path: &str) -> io::Result<()>;

    /// Checks whether write operations are permitted at `path`.
    fn is_writable(&self, path: &str) -> io::Result<bool>;

    /// Creates/truncates `path` and writes `data`, returning the number of bytes written.
    fn write_file(&self, path: &str, data: &[u8]) -> io::Result<u64> {
        let mut writer = self.create(path)?;
        writer.write_all(data)?;
        writer.flush()?;
        Ok(data.len() as u64)
    }

    /// Creates directory `path` (if missing) and returns a scoped sub-filesystem rooted there.
    fn sub_create(&self, path: &str) -> io::Result<Box<dyn ReadOnlyFileSystem>> {
        self.mkdir(path)?;
        self.sub(path)
    }
}
