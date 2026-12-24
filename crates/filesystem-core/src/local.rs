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

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use crate::path::{read_only_error, validate_segments};
use crate::traits::{FileInfo, ReadOnlyFileSystem, WritableFileSystem};

/// Local OS filesystem backend confined to an existing root directory.
///
/// Modeled after Go's `pkg/osfsrw` and Java's `LocalFileSystem`.
///
/// **Security note:** Symlink checks and subsequent file access are *not* atomic (TOCTOU).
/// Against attackers with concurrent local write access to the directory tree, this type
/// is not a security boundary.
#[derive(Debug, Clone)]
pub struct LocalFileSystem {
    root: PathBuf,
    read_only: bool,
}

impl LocalFileSystem {
    /// Creates a new writable `LocalFileSystem` rooted at an existing directory `root`.
    pub fn new(root: impl AsRef<Path>) -> io::Result<Self> {
        Self::with_read_only(root, false)
    }

    /// Creates a new `LocalFileSystem` rooted at an existing directory `root` with the
    /// specified `read_only` flag.
    pub fn with_read_only(root: impl AsRef<Path>, read_only: bool) -> io::Result<Self> {
        let canonical = fs::canonicalize(root.as_ref())?;
        if !canonical.is_dir() {
            return Err(io::Error::new(
                ErrorKind::NotADirectory,
                format!("not a directory: {}", root.as_ref().display()),
            ));
        }
        Ok(Self {
            root: canonical,
            read_only,
        })
    }

    /// Returns the canonical root directory path.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolves a relative path within this filesystem's root, enforcing symlink containment.
    pub fn full_path(&self, path: &str) -> io::Result<PathBuf> {
        self.resolve(path)
    }

    /// Returns a scoped `LocalFileSystem` view rooted at the subdirectory `path`.
    pub fn sub_local(&self, path: &str) -> io::Result<LocalFileSystem> {
        let resolved = self.resolve(path)?;
        LocalFileSystem::with_read_only(resolved, self.read_only)
    }

    fn resolve(&self, path: &str) -> io::Result<PathBuf> {
        let parts = validate_segments(path)?;
        let mut result = self.root.clone();
        for part in parts {
            result.push(part);
            if fs::symlink_metadata(&result).is_ok() {
                let real = fs::canonicalize(&result)?;
                if !real.starts_with(&self.root) {
                    return Err(io::Error::new(
                        ErrorKind::PermissionDenied,
                        format!("path leaves the filesystem root: {path}"),
                    ));
                }
            }
        }
        Ok(result)
    }

    fn check_writable(&self, path: &str) -> io::Result<()> {
        if self.read_only {
            return Err(read_only_error(path));
        }
        Ok(())
    }

    fn check_not_root(&self, path: &Path) -> io::Result<()> {
        if self.root == path {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                format!("cannot modify filesystem root: {}", path.display()),
            ));
        }
        Ok(())
    }

    fn file_info(path: &Path) -> io::Result<FileInfo> {
        let meta = fs::metadata(path)?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let size = if meta.is_dir() { 0 } else { meta.len() as i64 };
        let modified = meta.modified().ok();
        Ok(FileInfo::new(name, size, meta.is_dir(), modified))
    }
}

impl ReadOnlyFileSystem for LocalFileSystem {
    fn open(&self, path: &str) -> io::Result<Box<dyn Read + Send>> {
        let resolved = self.resolve(path)?;
        let file = File::open(resolved)?;
        Ok(Box::new(file))
    }

    fn read_dir(&self, path: &str) -> io::Result<Vec<FileInfo>> {
        let dir = self.resolve(path)?;
        let mut entries: Vec<PathBuf> = fs::read_dir(&dir)?
            .map(|entry| entry.map(|e| e.path()))
            .collect::<io::Result<Vec<_>>>()?;
        entries.sort_by(|a, b| a.file_name().cmp(&b.file_name()));

        let mut result = Vec::with_capacity(entries.len());
        for entry in entries {
            let entry_name = entry
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let rel = if path.is_empty() {
                entry_name
            } else {
                format!("{path}/{entry_name}")
            };
            self.resolve(&rel)?;
            result.push(Self::file_info(&entry)?);
        }
        Ok(result)
    }

    fn stat(&self, path: &str) -> io::Result<FileInfo> {
        let resolved = self.resolve(path)?;
        Self::file_info(&resolved)
    }

    fn sub(&self, path: &str) -> io::Result<Box<dyn ReadOnlyFileSystem>> {
        Ok(Box::new(self.sub_local(path)?))
    }

    fn as_writable(&self) -> Option<&dyn WritableFileSystem> {
        Some(self)
    }

    fn local_full_path(&self, path: &str) -> Option<io::Result<PathBuf>> {
        Some(self.resolve(path))
    }
}

impl WritableFileSystem for LocalFileSystem {
    fn create(&self, path: &str) -> io::Result<Box<dyn Write + Send>> {
        self.check_writable(path)?;
        let file = self.resolve(path)?;
        self.check_not_root(&file)?;
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)?;
        }
        let handle = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(file)?;
        Ok(Box::new(handle))
    }

    fn append(&self, path: &str) -> io::Result<Box<dyn Write + Send>> {
        self.check_writable(path)?;
        let file = self.resolve(path)?;
        let handle = OpenOptions::new().append(true).open(file)?;
        Ok(Box::new(handle))
    }

    fn mkdir(&self, path: &str) -> io::Result<()> {
        self.check_writable(path)?;
        let dir = self.resolve(path)?;
        fs::create_dir_all(dir)
    }

    fn rename(&self, source: &str, destination: &str) -> io::Result<()> {
        self.check_writable(source)?;
        let src = self.resolve(source)?;
        let dst = self.resolve(destination)?;
        self.check_not_root(&src)?;
        self.check_not_root(&dst)?;
        fs::rename(src, dst)
    }

    fn remove(&self, path: &str) -> io::Result<()> {
        self.check_writable(path)?;
        let target = self.resolve(path)?;
        self.check_not_root(&target)?;
        let meta = fs::symlink_metadata(&target)?;
        if meta.is_dir() {
            fs::remove_dir(target)
        } else {
            fs::remove_file(target)
        }
    }

    fn is_writable(&self, path: &str) -> io::Result<bool> {
        self.resolve(path)?;
        Ok(!self.read_only)
    }
}
