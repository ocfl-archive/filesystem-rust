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

//! SFTP backend modeled after Go's `pkg/sftpfsrw` and Java's `SftpFileSystem`.
//!
//! Concrete SSH/SFTP transports implement [`SftpOperations`]. Sub-filesystems
//! created via [`ReadOnlyFileSystem::sub`] share the underlying operations handle
//! and do not close it when closed.

use std::io::{self, ErrorKind, Read, Write};
use std::sync::Arc;

use filesystem_core::path::{normalize_prefix, read_only_error, resolve_with_prefix};
use filesystem_core::{FileInfo, ReadOnlyFileSystem, WritableFileSystem};

/// Low-level SFTP operations abstraction matching Java's `SftpFileSystem.Operations`.
pub trait SftpOperations: Send + Sync {
    /// Opens the remote file at `remote_path` for reading.
    fn open(&self, remote_path: &str) -> io::Result<Box<dyn Read + Send>>;
    /// Creates or truncates the remote file at `remote_path` for writing.
    fn create(&self, remote_path: &str) -> io::Result<Box<dyn Write + Send>>;
    /// Opens an existing remote file at `remote_path` for appending.
    fn append(&self, remote_path: &str) -> io::Result<Box<dyn Write + Send>>;
    /// Creates the remote directory at `remote_path`, including missing parents.
    fn mkdir(&self, remote_path: &str) -> io::Result<()>;
    /// Renames or moves a remote entry from `source_remote_path` to `destination_remote_path`.
    fn rename(&self, source_remote_path: &str, destination_remote_path: &str) -> io::Result<()>;
    /// Removes a remote file or empty directory at `remote_path`.
    fn remove(&self, remote_path: &str) -> io::Result<()>;
    /// Lists direct child entries of the remote directory at `remote_path`.
    fn read_dir(&self, remote_path: &str) -> io::Result<Vec<FileInfo>>;
    /// Returns metadata for the remote entry at `remote_path`.
    fn stat(&self, remote_path: &str) -> io::Result<FileInfo>;
    /// Releases resources owned by this SFTP client or session pool.
    fn close(&self) -> io::Result<()> {
        Ok(())
    }
}

/// SFTP backend delegating to an [`SftpOperations`] implementation.
pub struct SftpFileSystem {
    operations: Arc<dyn SftpOperations>,
    base_dir: String,
    read_only: bool,
    close_operations: bool,
}

impl SftpFileSystem {
    /// Creates a new `SftpFileSystem` wrapping `operations`.
    pub fn new<O>(operations: O, base_dir: &str, read_only: bool) -> io::Result<Self>
    where
        O: SftpOperations + 'static,
    {
        Self::from_shared(Arc::new(operations), base_dir, read_only, true)
    }

    /// Creates a new `SftpFileSystem` sharing an `Arc<dyn SftpOperations>`.
    pub fn from_shared(
        operations: Arc<dyn SftpOperations>,
        base_dir: &str,
        read_only: bool,
        close_operations: bool,
    ) -> io::Result<Self> {
        Ok(Self {
            operations,
            base_dir: normalize_prefix(base_dir)?,
            read_only,
            close_operations,
        })
    }

    fn resolve_remote(&self, path: &str) -> io::Result<String> {
        resolve_with_prefix(&self.base_dir, path)
    }

    fn check_writable(&self, path: &str) -> io::Result<()> {
        if self.read_only {
            return Err(read_only_error(path));
        }
        Ok(())
    }

    /// Returns a scoped `SftpFileSystem` view sharing the underlying operations handle.
    pub fn sub_sftp(&self, path: &str) -> io::Result<SftpFileSystem> {
        let full = self.resolve_remote(path)?;
        SftpFileSystem::from_shared(Arc::clone(&self.operations), &full, self.read_only, false)
    }
}

impl ReadOnlyFileSystem for SftpFileSystem {
    fn open(&self, path: &str) -> io::Result<Box<dyn Read + Send>> {
        let remote = self.resolve_remote(path)?;
        self.operations.open(&remote)
    }

    fn read_dir(&self, path: &str) -> io::Result<Vec<FileInfo>> {
        let remote = self.resolve_remote(path)?;
        let mut entries = self.operations.read_dir(&remote)?;
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    fn stat(&self, path: &str) -> io::Result<FileInfo> {
        let remote = self.resolve_remote(path)?;
        self.operations.stat(&remote)
    }

    fn sub(&self, path: &str) -> io::Result<Box<dyn ReadOnlyFileSystem>> {
        Ok(Box::new(self.sub_sftp(path)?))
    }

    fn as_writable(&self) -> Option<&dyn WritableFileSystem> {
        Some(self)
    }

    fn close(&self) -> io::Result<()> {
        if self.close_operations {
            self.operations.close()
        } else {
            Ok(())
        }
    }
}

impl WritableFileSystem for SftpFileSystem {
    fn create(&self, path: &str) -> io::Result<Box<dyn Write + Send>> {
        self.check_writable(path)?;
        let remote = self.resolve_remote(path)?;
        if remote.is_empty() {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "cannot overwrite filesystem root",
            ));
        }
        self.operations.create(&remote)
    }

    fn append(&self, path: &str) -> io::Result<Box<dyn Write + Send>> {
        self.check_writable(path)?;
        let remote = self.resolve_remote(path)?;
        if remote.is_empty() {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "cannot append to filesystem root",
            ));
        }
        self.operations.append(&remote)
    }

    fn mkdir(&self, path: &str) -> io::Result<()> {
        self.check_writable(path)?;
        let remote = self.resolve_remote(path)?;
        if remote.is_empty() {
            return Ok(());
        }
        self.operations.mkdir(&remote)
    }

    fn rename(&self, source: &str, destination: &str) -> io::Result<()> {
        self.check_writable(source)?;
        let src = self.resolve_remote(source)?;
        let dst = self.resolve_remote(destination)?;
        if src.is_empty() || dst.is_empty() {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "cannot rename filesystem root",
            ));
        }
        self.operations.rename(&src, &dst)
    }

    fn remove(&self, path: &str) -> io::Result<()> {
        self.check_writable(path)?;
        let remote = self.resolve_remote(path)?;
        if remote.is_empty() {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "cannot remove filesystem root",
            ));
        }
        self.operations.remove(&remote)
    }

    fn is_writable(&self, path: &str) -> io::Result<bool> {
        self.resolve_remote(path)?;
        Ok(!self.read_only)
    }
}
