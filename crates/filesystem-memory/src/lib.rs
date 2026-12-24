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

//! Thread-safe in-memory [`WritableFileSystem`] backend, modeled after
//! `org.objectspace.filesystem.memory.MemoryFileSystem`.

use std::collections::BTreeMap;
use std::io::{self, Cursor, ErrorKind, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use filesystem_core::path::{base_name, parent_of, read_only_error, resolve_with_prefix};
use filesystem_core::{FileInfo, ReadOnlyFileSystem, WritableFileSystem};

#[derive(Clone)]
struct Entry {
    directory: bool,
    data: Vec<u8>,
    modified: SystemTime,
}

impl Entry {
    fn dir(modified: SystemTime) -> Self {
        Self {
            directory: true,
            data: Vec::new(),
            modified,
        }
    }

    fn file(data: Vec<u8>, modified: SystemTime) -> Self {
        Self {
            directory: false,
            data,
            modified,
        }
    }
}

/// Thread-safe in-memory [`WritableFileSystem`] backend.
///
/// Reads via [`ReadOnlyFileSystem::open`] return a snapshot copy; writes buffer in memory
/// and commit on `flush()` or drop. Sub-filesystems created via [`ReadOnlyFileSystem::sub`]
/// share the same backing store.
#[derive(Clone)]
pub struct MemoryFileSystem {
    entries: Arc<Mutex<BTreeMap<String, Entry>>>,
    base_prefix: String,
    read_only: bool,
}

impl Default for MemoryFileSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryFileSystem {
    /// Creates a new writable empty `MemoryFileSystem`.
    pub fn new() -> Self {
        Self::with_read_only(false)
    }

    /// Creates a new `MemoryFileSystem` with the specified `read_only` flag.
    pub fn with_read_only(read_only: bool) -> Self {
        let mut map = BTreeMap::new();
        map.insert(String::new(), Entry::dir(SystemTime::now()));
        Self {
            entries: Arc::new(Mutex::new(map)),
            base_prefix: String::new(),
            read_only,
        }
    }

    /// Returns a scoped `MemoryFileSystem` view rooted at the subdirectory `path`.
    pub fn sub_memory(&self, path: &str) -> io::Result<MemoryFileSystem> {
        let full = self.resolve(path)?;
        {
            let guard = self.lock()?;
            let entry = guard.get(&full).ok_or_else(|| {
                io::Error::new(ErrorKind::NotFound, format!("no such directory: {path}"))
            })?;
            if !entry.directory {
                return Err(io::Error::new(
                    ErrorKind::NotADirectory,
                    format!("not a directory: {path}"),
                ));
            }
        }
        Ok(Self {
            entries: Arc::clone(&self.entries),
            base_prefix: full,
            read_only: self.read_only,
        })
    }

    fn lock(&self) -> io::Result<std::sync::MutexGuard<'_, BTreeMap<String, Entry>>> {
        self.entries
            .lock()
            .map_err(|_| io::Error::new(ErrorKind::Other, "memory filesystem lock poisoned"))
    }

    fn resolve(&self, path: &str) -> io::Result<String> {
        resolve_with_prefix(&self.base_prefix, path)
    }

    fn check_writable(&self, path: &str) -> io::Result<()> {
        if self.read_only {
            return Err(read_only_error(path));
        }
        Ok(())
    }

    fn ensure_parent_directories(
        map: &mut BTreeMap<String, Entry>,
        full_path: &str,
        now: SystemTime,
    ) -> io::Result<()> {
        let parent = parent_of(full_path);
        if parent.is_empty() {
            return Ok(());
        }
        let mut current = String::new();
        for part in parent.split('/') {
            if current.is_empty() {
                current.push_str(part);
            } else {
                current.push('/');
                current.push_str(part);
            }
            match map.get(&current) {
                None => {
                    map.insert(current.clone(), Entry::dir(now));
                }
                Some(existing) if !existing.directory => {
                    return Err(io::Error::new(
                        ErrorKind::AlreadyExists,
                        format!("parent path is a file: {current}"),
                    ));
                }
                Some(_) => {}
            }
        }
        Ok(())
    }
}

struct MemoryWriter {
    entries: Arc<Mutex<BTreeMap<String, Entry>>>,
    full_path: String,
    buffer: Vec<u8>,
    dirty: bool,
}

impl MemoryWriter {
    fn commit(&mut self) -> io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        let mut guard = self
            .entries
            .lock()
            .map_err(|_| io::Error::new(ErrorKind::Other, "memory filesystem lock poisoned"))?;
        let now = SystemTime::now();
        if let Some(current) = guard.get_mut(&self.full_path) {
            if !current.directory {
                current.data = self.buffer.clone();
                current.modified = now;
                self.dirty = false;
                return Ok(());
            }
        }
        guard.insert(
            self.full_path.clone(),
            Entry::file(self.buffer.clone(), now),
        );
        self.dirty = false;
        Ok(())
    }
}

impl Write for MemoryWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.buffer.extend_from_slice(buf);
        self.dirty = true;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.commit()
    }
}

impl Drop for MemoryWriter {
    fn drop(&mut self) {
        let _ = self.commit();
    }
}

impl ReadOnlyFileSystem for MemoryFileSystem {
    fn open(&self, path: &str) -> io::Result<Box<dyn Read + Send>> {
        let full = self.resolve(path)?;
        let snapshot = {
            let guard = self.lock()?;
            let entry = guard.get(&full).ok_or_else(|| {
                io::Error::new(ErrorKind::NotFound, format!("no such file: {path}"))
            })?;
            if entry.directory {
                return Err(io::Error::new(
                    ErrorKind::IsADirectory,
                    format!("cannot open directory as file: {path}"),
                ));
            }
            entry.data.clone()
        };
        Ok(Box::new(Cursor::new(snapshot)))
    }

    fn read_dir(&self, path: &str) -> io::Result<Vec<FileInfo>> {
        let full = self.resolve(path)?;
        let guard = self.lock()?;
        let dir = guard.get(&full).ok_or_else(|| {
            io::Error::new(ErrorKind::NotFound, format!("no such directory: {path}"))
        })?;
        if !dir.directory {
            return Err(io::Error::new(
                ErrorKind::NotADirectory,
                format!("not a directory: {path}"),
            ));
        }

        let prefix = if full.is_empty() {
            String::new()
        } else {
            format!("{full}/")
        };

        let mut result = Vec::new();
        for (key, entry) in guard.iter() {
            if key.is_empty() || key == &full {
                continue;
            }
            let rest = if prefix.is_empty() {
                key.as_str()
            } else if let Some(r) = key.strip_prefix(&prefix) {
                r
            } else {
                continue;
            };
            if rest.contains('/') {
                continue;
            }
            let size = if entry.directory {
                0
            } else {
                entry.data.len() as i64
            };
            result.push(FileInfo::new(
                rest,
                size,
                entry.directory,
                Some(entry.modified),
            ));
        }
        result.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(result)
    }

    fn stat(&self, path: &str) -> io::Result<FileInfo> {
        let full = self.resolve(path)?;
        let guard = self.lock()?;
        let entry = guard
            .get(&full)
            .ok_or_else(|| io::Error::new(ErrorKind::NotFound, format!("no such file: {path}")))?;
        let name = if full.is_empty() {
            ""
        } else {
            base_name(&full)
        };
        let size = if entry.directory {
            0
        } else {
            entry.data.len() as i64
        };
        Ok(FileInfo::new(
            name,
            size,
            entry.directory,
            Some(entry.modified),
        ))
    }

    fn sub(&self, path: &str) -> io::Result<Box<dyn ReadOnlyFileSystem>> {
        Ok(Box::new(self.sub_memory(path)?))
    }

    fn as_writable(&self) -> Option<&dyn WritableFileSystem> {
        Some(self)
    }
}

impl WritableFileSystem for MemoryFileSystem {
    fn create(&self, path: &str) -> io::Result<Box<dyn Write + Send>> {
        self.check_writable(path)?;
        let full = self.resolve(path)?;
        if full.is_empty() {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "cannot write to filesystem root",
            ));
        }
        {
            let mut guard = self.lock()?;
            if let Some(existing) = guard.get(&full) {
                if existing.directory {
                    return Err(io::Error::new(
                        ErrorKind::IsADirectory,
                        format!("cannot overwrite directory: {path}"),
                    ));
                }
            }
            let now = SystemTime::now();
            Self::ensure_parent_directories(&mut guard, &full, now)?;
            guard.insert(full.clone(), Entry::file(Vec::new(), now));
        }
        Ok(Box::new(MemoryWriter {
            entries: Arc::clone(&self.entries),
            full_path: full,
            buffer: Vec::new(),
            dirty: false,
        }))
    }

    fn append(&self, path: &str) -> io::Result<Box<dyn Write + Send>> {
        self.check_writable(path)?;
        let full = self.resolve(path)?;
        if full.is_empty() {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "cannot append to filesystem root",
            ));
        }
        let buffer = {
            let guard = self.lock()?;
            let existing = guard.get(&full).ok_or_else(|| {
                io::Error::new(ErrorKind::NotFound, format!("no such file: {path}"))
            })?;
            if existing.directory {
                return Err(io::Error::new(
                    ErrorKind::IsADirectory,
                    format!("cannot append to directory: {path}"),
                ));
            }
            existing.data.clone()
        };
        Ok(Box::new(MemoryWriter {
            entries: Arc::clone(&self.entries),
            full_path: full,
            buffer,
            dirty: false,
        }))
    }

    fn mkdir(&self, path: &str) -> io::Result<()> {
        self.check_writable(path)?;
        let full = self.resolve(path)?;
        if full.is_empty() {
            return Ok(());
        }
        let mut guard = self.lock()?;
        let now = SystemTime::now();
        let mut current = String::new();
        for part in full.split('/') {
            if current.is_empty() {
                current.push_str(part);
            } else {
                current.push('/');
                current.push_str(part);
            }
            match guard.get(&current) {
                None => {
                    guard.insert(current.clone(), Entry::dir(now));
                }
                Some(existing) if !existing.directory => {
                    return Err(io::Error::new(
                        ErrorKind::AlreadyExists,
                        format!("path is already a file: {current}"),
                    ));
                }
                Some(_) => {}
            }
        }
        Ok(())
    }

    fn rename(&self, source: &str, destination: &str) -> io::Result<()> {
        self.check_writable(source)?;
        let src = self.resolve(source)?;
        let dst = self.resolve(destination)?;
        if src.is_empty() || dst.is_empty() {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "cannot rename filesystem root",
            ));
        }
        if src == dst {
            return Ok(());
        }
        let mut guard = self.lock()?;
        let src_is_dir = guard
            .get(&src)
            .ok_or_else(|| io::Error::new(ErrorKind::NotFound, format!("no such file: {source}")))?
            .directory;

        if src_is_dir && dst.starts_with(&format!("{src}/")) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                format!("cannot move directory into itself: {source} -> {destination}"),
            ));
        }

        if let Some(dst_entry) = guard.get(&dst) {
            if dst_entry.directory {
                if src_is_dir {
                    let dst_prefix = format!("{dst}/");
                    if guard.keys().any(|k| k.starts_with(&dst_prefix)) {
                        return Err(io::Error::new(
                            ErrorKind::DirectoryNotEmpty,
                            format!("directory not empty: {destination}"),
                        ));
                    }
                } else {
                    return Err(io::Error::new(
                        ErrorKind::IsADirectory,
                        format!("cannot replace directory with file: {destination}"),
                    ));
                }
            }
        }

        let now = SystemTime::now();
        Self::ensure_parent_directories(&mut guard, &dst, now)?;

        if src_is_dir {
            let src_prefix = format!("{src}/");
            let keys_to_move: Vec<String> = guard
                .keys()
                .filter(|k| *k == &src || k.starts_with(&src_prefix))
                .cloned()
                .collect();
            let mut moved = Vec::with_capacity(keys_to_move.len());
            for key in keys_to_move {
                if let Some(val) = guard.remove(&key) {
                    let new_key = if key == src {
                        dst.clone()
                    } else {
                        format!("{dst}{}", &key[src.len()..])
                    };
                    moved.push((new_key, val));
                }
            }
            for (k, v) in moved {
                guard.insert(k, v);
            }
        } else if let Some(entry) = guard.remove(&src) {
            guard.insert(dst, entry);
        }
        Ok(())
    }

    fn remove(&self, path: &str) -> io::Result<()> {
        self.check_writable(path)?;
        let full = self.resolve(path)?;
        if full.is_empty() {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                "cannot remove filesystem root",
            ));
        }
        let mut guard = self.lock()?;
        let entry = guard
            .get(&full)
            .ok_or_else(|| io::Error::new(ErrorKind::NotFound, format!("no such file: {path}")))?;
        if entry.directory {
            let prefix = format!("{full}/");
            if guard.keys().any(|k| k.starts_with(&prefix)) {
                return Err(io::Error::new(
                    ErrorKind::DirectoryNotEmpty,
                    format!("directory not empty: {path}"),
                ));
            }
        }
        guard.remove(&full);
        Ok(())
    }

    fn is_writable(&self, path: &str) -> io::Result<bool> {
        self.resolve(path)?;
        Ok(!self.read_only)
    }
}
