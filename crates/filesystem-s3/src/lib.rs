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

//! S3 / MinIO / S3-compatible backend modeled after Go's `pkg/s3fsrw`
//! and Java's `S3FileSystem`.
//!
//! Paths use `bucket/key` relative to the configured `base_prefix`.
//! Concrete object-storage transports implement [`S3Operations`], keeping the
//! core bucket/key routing, read-only enforcement, buffered writes, and
//! sub-filesystem views independent of any specific SDK or async runtime.

use std::io::{self, ErrorKind, Read, Write};
use std::sync::Arc;
use std::time::SystemTime;

use filesystem_core::path::{
    base_name, normalize_prefix, read_only_error, resolve_with_prefix,
};
use filesystem_core::{FileInfo, ReadOnlyFileSystem, WritableFileSystem};

/// Target `(bucket, key)` pair resolved from a VFS path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S3Target {
    /// Target S3 bucket name.
    pub bucket: String,
    /// Object key within the bucket (empty when referring to the bucket itself).
    pub key: String,
}

/// Low-level S3 operations trait implemented by concrete S3 clients or test doubles.
pub trait S3Operations: Send + Sync {
    /// Lists all accessible buckets.
    fn list_buckets(&self) -> io::Result<Vec<String>>;

    /// Creates a bucket if it does not exist.
    fn create_bucket(&self, bucket: &str) -> io::Result<()>;

    /// Deletes an empty bucket.
    fn delete_bucket(&self, bucket: &str) -> io::Result<()>;

    /// Opens an object for reading.
    fn get_object(&self, bucket: &str, key: &str) -> io::Result<Box<dyn Read + Send>>;

    /// Uploads the full object payload.
    fn put_object(&self, bucket: &str, key: &str, data: &[u8]) -> io::Result<()>;

    /// Copies an object within or across buckets.
    fn copy_object(
        &self,
        src_bucket: &str,
        src_key: &str,
        dst_bucket: &str,
        dst_key: &str,
    ) -> io::Result<()>;

    /// Deletes a single object.
    fn delete_object(&self, bucket: &str, key: &str) -> io::Result<()>;

    /// Returns metadata for an object, if it exists.
    fn head_object(&self, bucket: &str, key: &str) -> io::Result<Option<FileInfo>>;

    /// Lists direct child entries (objects and common prefixes) under `prefix`.
    fn list_objects(&self, bucket: &str, prefix: &str) -> io::Result<Vec<FileInfo>>;

    /// Releases resources owned by this client.
    fn close(&self) -> io::Result<()> {
        Ok(())
    }
}

/// S3 backend mapping `bucket/key` paths onto an [`S3Operations`] implementation.
pub struct S3FileSystem {
    ops: Arc<dyn S3Operations>,
    base_prefix: String,
    read_only: bool,
    close_ops: bool,
}

impl S3FileSystem {
    /// Creates a new `S3FileSystem` wrapping `ops`.
    pub fn new<O>(ops: O, read_only: bool) -> Self
    where
        O: S3Operations + 'static,
    {
        Self::from_shared(Arc::new(ops), "", read_only, true)
            .expect("empty base prefix is always valid")
    }

    /// Creates a new `S3FileSystem` with an explicit `base_prefix` and ownership flag.
    pub fn from_shared(
        ops: Arc<dyn S3Operations>,
        base_prefix: &str,
        read_only: bool,
        close_ops: bool,
    ) -> io::Result<Self> {
        Ok(Self {
            ops,
            base_prefix: normalize_prefix(base_prefix)?,
            read_only,
            close_ops,
        })
    }

    fn resolve_relative(&self, path: &str) -> io::Result<String> {
        resolve_with_prefix(&self.base_prefix, path)
    }

    fn resolve_target(&self, path: &str) -> io::Result<Option<S3Target>> {
        let full = self.resolve_relative(path)?;
        if full.is_empty() {
            return Ok(None);
        }
        let (bucket, key) = match full.find('/') {
            Some(idx) => (&full[..idx], &full[idx + 1..]),
            None => (full.as_str(), ""),
        };
        Ok(Some(S3Target {
            bucket: bucket.to_owned(),
            key: key.to_owned(),
        }))
    }

    fn check_writable(&self, path: &str) -> io::Result<()> {
        if self.read_only {
            return Err(read_only_error(path));
        }
        Ok(())
    }

    /// Returns a scoped `S3FileSystem` view sharing the underlying operations handle.
    pub fn sub_s3(&self, path: &str) -> io::Result<S3FileSystem> {
        let full = self.resolve_relative(path)?;
        S3FileSystem::from_shared(Arc::clone(&self.ops), &full, self.read_only, false)
    }
}

struct S3Writer {
    ops: Arc<dyn S3Operations>,
    bucket: String,
    key: String,
    buffer: Vec<u8>,
    dirty: bool,
}

impl S3Writer {
    fn commit(&mut self) -> io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        self.ops.put_object(&self.bucket, &self.key, &self.buffer)?;
        self.dirty = false;
        Ok(())
    }
}

impl Write for S3Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.buffer.extend_from_slice(buf);
        self.dirty = true;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.commit()
    }
}

impl Drop for S3Writer {
    fn drop(&mut self) {
        let _ = self.commit();
    }
}

impl ReadOnlyFileSystem for S3FileSystem {
    fn open(&self, path: &str) -> io::Result<Box<dyn Read + Send>> {
        let target = self
            .resolve_target(path)?
            .filter(|t| !t.key.is_empty())
            .ok_or_else(|| {
                io::Error::new(
                    ErrorKind::IsADirectory,
                    format!("cannot open bucket or root as file: {path}"),
                )
            })?;
        self.ops.get_object(&target.bucket, &target.key)
    }

    fn read_dir(&self, path: &str) -> io::Result<Vec<FileInfo>> {
        let Some(target) = self.resolve_target(path)? else {
            let mut buckets = self.ops.list_buckets()?;
            buckets.sort();
            return Ok(buckets
                .into_iter()
                .map(|name| FileInfo::new(name, 0, true, Some(SystemTime::UNIX_EPOCH)))
                .collect());
        };
        let prefix = if target.key.is_empty() {
            String::new()
        } else {
            format!("{}/", target.key)
        };
        let mut entries = self.ops.list_objects(&target.bucket, &prefix)?;
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    fn stat(&self, path: &str) -> io::Result<FileInfo> {
        let Some(target) = self.resolve_target(path)? else {
            return Ok(FileInfo::new("", 0, true, Some(SystemTime::UNIX_EPOCH)));
        };
        if target.key.is_empty() {
            let buckets = self.ops.list_buckets()?;
            if buckets.iter().any(|b| b == &target.bucket) {
                return Ok(FileInfo::new(
                    target.bucket,
                    0,
                    true,
                    Some(SystemTime::UNIX_EPOCH),
                ));
            }
            return Err(io::Error::new(
                ErrorKind::NotFound,
                format!("bucket not found: {}", target.bucket),
            ));
        }

        if let Some(info) = self.ops.head_object(&target.bucket, &target.key)? {
            return Ok(info);
        }

        let dir_prefix = format!("{}/", target.key);
        let children = self.ops.list_objects(&target.bucket, &dir_prefix)?;
        if !children.is_empty() {
            return Ok(FileInfo::new(
                base_name(&target.key),
                0,
                true,
                Some(SystemTime::UNIX_EPOCH),
            ));
        }

        Err(io::Error::new(
            ErrorKind::NotFound,
            format!("no such S3 object: {path}"),
        ))
    }

    fn sub(&self, path: &str) -> io::Result<Box<dyn ReadOnlyFileSystem>> {
        Ok(Box::new(self.sub_s3(path)?))
    }

    fn as_writable(&self) -> Option<&dyn WritableFileSystem> {
        Some(self)
    }

    fn close(&self) -> io::Result<()> {
        if self.close_ops {
            self.ops.close()
        } else {
            Ok(())
        }
    }
}

impl WritableFileSystem for S3FileSystem {
    fn create(&self, path: &str) -> io::Result<Box<dyn Write + Send>> {
        self.check_writable(path)?;
        let target = self
            .resolve_target(path)?
            .filter(|t| !t.key.is_empty())
            .ok_or_else(|| {
                io::Error::new(
                    ErrorKind::PermissionDenied,
                    format!("cannot create object without bucket and key: {path}"),
                )
            })?;
        Ok(Box::new(S3Writer {
            ops: Arc::clone(&self.ops),
            bucket: target.bucket,
            key: target.key,
            buffer: Vec::new(),
            dirty: true,
        }))
    }

    fn append(&self, path: &str) -> io::Result<Box<dyn Write + Send>> {
        self.check_writable(path)?;
        let target = self
            .resolve_target(path)?
            .filter(|t| !t.key.is_empty())
            .ok_or_else(|| {
                io::Error::new(
                    ErrorKind::PermissionDenied,
                    format!("cannot append without bucket and key: {path}"),
                )
            })?;
        let mut reader = self.ops.get_object(&target.bucket, &target.key)?;
        let mut buffer = Vec::new();
        reader.read_to_end(&mut buffer)?;
        Ok(Box::new(S3Writer {
            ops: Arc::clone(&self.ops),
            bucket: target.bucket,
            key: target.key,
            buffer,
            dirty: false,
        }))
    }

    fn mkdir(&self, path: &str) -> io::Result<()> {
        self.check_writable(path)?;
        let Some(target) = self.resolve_target(path)? else {
            return Ok(());
        };
        if target.key.is_empty() {
            self.ops.create_bucket(&target.bucket)
        } else {
            // Ensure bucket exists; S3 directories are virtual prefixes.
            Ok(())
        }
    }

    fn rename(&self, source: &str, destination: &str) -> io::Result<()> {
        self.check_writable(source)?;
        let src = self
            .resolve_target(source)?
            .filter(|t| !t.key.is_empty())
            .ok_or_else(|| {
                io::Error::new(
                    ErrorKind::PermissionDenied,
                    format!("cannot rename root or bucket: {source}"),
                )
            })?;
        let dst = self
            .resolve_target(destination)?
            .filter(|t| !t.key.is_empty())
            .ok_or_else(|| {
                io::Error::new(
                    ErrorKind::PermissionDenied,
                    format!("cannot rename to root or bucket: {destination}"),
                )
            })?;
        if src == dst {
            return Ok(());
        }
        self.ops
            .copy_object(&src.bucket, &src.key, &dst.bucket, &dst.key)?;
        self.ops.delete_object(&src.bucket, &src.key)
    }

    fn remove(&self, path: &str) -> io::Result<()> {
        self.check_writable(path)?;
        let target = self.resolve_target(path)?.ok_or_else(|| {
            io::Error::new(ErrorKind::PermissionDenied, "cannot remove filesystem root")
        })?;
        if target.key.is_empty() {
            self.ops.delete_bucket(&target.bucket)
        } else {
            self.ops.delete_object(&target.bucket, &target.key)
        }
    }

    fn is_writable(&self, path: &str) -> io::Result<bool> {
        self.resolve_relative(path)?;
        Ok(!self.read_only)
    }
}
