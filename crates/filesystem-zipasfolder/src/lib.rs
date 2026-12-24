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

//! Decorator [`WritableFileSystem`] that presents `.zip` files as read-only directories
//! while retaining raw archive access via the `#zip` suffix (e.g. `archive.zip#zip`).
//!
//! Modeled after Go's `pkg/zipasfolder` and Java's `ZipAsFolderFileSystem`.

use std::collections::BTreeMap;
use std::io::{self, Cursor, ErrorKind, Read, Write};
use std::sync::Arc;

use filesystem_core::path::{base_name, read_only_error, validate_segments};
use filesystem_core::{FileInfo, ReadOnlyFileSystem, WritableFileSystem};
use zip::ZipArchive;

/// Decorator filesystem exposing `.zip` files as read-only folders.
///
/// Archive entries are validated against ZIP Slip patterns in `safe_entry_name`.
/// Raw archive bytes remain accessible via the `.zip#zip` suffix on the last segment.
/// Sub-filesystems rooted at or inside an archive are not supported and return
/// [`ErrorKind::Unsupported`].
pub struct ZipAsFolderFileSystem {
    delegate: Arc<dyn ReadOnlyFileSystem>,
    read_only: bool,
}

struct Resolved {
    path: String,
    archive: Option<String>,
    entry: String,
    raw: bool,
}

impl Resolved {
    fn inside_archive(&self) -> bool {
        self.archive.is_some() && !self.entry.is_empty()
    }
}

impl ZipAsFolderFileSystem {
    /// Creates a new `ZipAsFolderFileSystem` wrapping a concrete delegate backend.
    pub fn new<F>(delegate: F) -> Self
    where
        F: ReadOnlyFileSystem + 'static,
    {
        Self::from_shared(Arc::new(delegate), false)
    }

    /// Creates a new `ZipAsFolderFileSystem` wrapping a concrete delegate backend with
    /// the specified `read_only` flag.
    pub fn with_read_only<F>(delegate: F, read_only: bool) -> Self
    where
        F: ReadOnlyFileSystem + 'static,
    {
        Self::from_shared(Arc::new(delegate), read_only)
    }

    /// Creates a new `ZipAsFolderFileSystem` wrapping a shared delegate backend.
    pub fn from_shared(delegate: Arc<dyn ReadOnlyFileSystem>, read_only: bool) -> Self {
        Self {
            delegate,
            read_only,
        }
    }

    fn is_zip(name: &str) -> bool {
        name.to_ascii_lowercase().ends_with(".zip")
    }

    fn resolve(&self, path: &str) -> io::Result<Resolved> {
        let parts = validate_segments(path)?;
        for (i, part) in parts.iter().enumerate() {
            let raw = part
                .strip_suffix("#zip")
                .map(Self::is_zip)
                .unwrap_or(false);
            if raw && i != parts.len() - 1 {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    format!("raw archive access cannot have child paths: {path}"),
                ));
            }
            if !raw && !Self::is_zip(part) {
                continue;
            }
            let archive_name = if raw {
                part.strip_suffix("#zip").unwrap_or(part)
            } else {
                part
            };
            let mut archive_parts = Vec::with_capacity(i + 1);
            archive_parts.extend_from_slice(&parts[..i]);
            archive_parts.push(archive_name);
            let archive = archive_parts.join("/");

            if !raw {
                if let Ok(info) = self.delegate.stat(&archive) {
                    if info.directory {
                        continue;
                    }
                }
            }

            let entry = parts[i + 1..].join("/");
            return Ok(Resolved {
                path: if raw { archive.clone() } else { path.to_owned() },
                archive: Some(archive),
                entry,
                raw,
            });
        }

        Ok(Resolved {
            path: parts.join("/"),
            archive: None,
            entry: String::new(),
            raw: false,
        })
    }

    fn require_writable(&self, resolved: &Resolved) -> io::Result<&dyn WritableFileSystem> {
        if self.read_only {
            return Err(read_only_error(&resolved.path));
        }
        if resolved.inside_archive() {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                format!("ZIP contents are read-only: {}", resolved.path),
            ));
        }
        self.delegate
            .as_writable()
            .ok_or_else(|| read_only_error(&resolved.path))
    }

    fn open_archive(&self, archive_path: &str) -> io::Result<ZipArchive<Cursor<Vec<u8>>>> {
        let mut reader = self.delegate.open(archive_path)?;
        let mut data = Vec::new();
        reader.read_to_end(&mut data)?;
        if data.len() < 4
            || data[0] != b'P'
            || data[1] != b'K'
            || !((data[2] == 3 && data[3] == 4) || (data[2] == 5 && data[3] == 6))
        {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!("not a ZIP archive: {archive_path}"),
            ));
        }
        ZipArchive::new(Cursor::new(data))
            .map_err(|e| io::Error::new(ErrorKind::InvalidData, e.to_string()))
    }

    fn safe_entry_name(raw_name: &str, is_dir: bool) -> Option<String> {
        if raw_name.starts_with('/') || raw_name.contains('\\') || raw_name.contains(':') {
            return None;
        }
        let name = if is_dir {
            raw_name.strip_suffix('/').unwrap_or(raw_name)
        } else {
            raw_name
        };
        if name.is_empty() {
            return None;
        }
        for part in name.split('/') {
            if part.is_empty() || part == "." || part == ".." {
                return None;
            }
        }
        Some(name.to_owned())
    }

    fn entries(&self, archive_path: &str) -> io::Result<BTreeMap<String, FileInfo>> {
        let mut zip = self.open_archive(archive_path)?;
        let mut result: BTreeMap<String, FileInfo> = BTreeMap::new();

        for i in 0..zip.len() {
            let entry = zip
                .by_index(i)
                .map_err(|e| io::Error::new(ErrorKind::InvalidData, e.to_string()))?;
            let is_dir = entry.is_dir();
            let Ok(raw_name) = entry.name() else {
                continue;
            };
            let Some(name) = Self::safe_entry_name(raw_name.as_ref(), is_dir) else {
                continue;
            };

            let mut search_from = 0;
            while let Some(offset) = name[search_from..].find('/') {
                let slash = search_from + offset;
                let parent = &name[..slash];
                result
                    .entry(parent.to_owned())
                    .or_insert_with(|| FileInfo::new(base_name(parent), 0, true, None));
                search_from = slash + 1;
            }

            let size = if is_dir { 0 } else { entry.size() as i64 };
            let info = FileInfo::new(base_name(&name), size, is_dir, None);
            let should_insert = match result.get(&name) {
                None => true,
                Some(prev) => prev.directory && info.directory,
            };
            if should_insert {
                result.insert(name, info);
            }
        }

        Ok(result)
    }
}

impl ReadOnlyFileSystem for ZipAsFolderFileSystem {
    fn open(&self, path: &str) -> io::Result<Box<dyn Read + Send>> {
        let resolved = self.resolve(path)?;
        if !resolved.inside_archive() {
            return self.delegate.open(&resolved.path);
        }
        let archive_path = resolved.archive.as_deref().unwrap_or("");
        let mut zip = self.open_archive(archive_path)?;

        for i in 0..zip.len() {
            let mut entry = zip
                .by_index(i)
                .map_err(|e| io::Error::new(ErrorKind::InvalidData, e.to_string()))?;
            let is_dir = entry.is_dir();
            let Ok(raw_name) = entry.name() else {
                continue;
            };
            let Some(name) = Self::safe_entry_name(raw_name.as_ref(), is_dir) else {
                continue;
            };
            if name == resolved.entry {
                if is_dir {
                    return Err(io::Error::new(
                        ErrorKind::IsADirectory,
                        format!("is a directory: {path}"),
                    ));
                }
                let mut content = Vec::with_capacity(entry.size() as usize);
                entry.read_to_end(&mut content)?;
                return Ok(Box::new(Cursor::new(content)));
            }
        }

        Err(io::Error::new(
            ErrorKind::NotFound,
            format!("no such entry in ZIP archive: {path}"),
        ))
    }

    fn read_dir(&self, path: &str) -> io::Result<Vec<FileInfo>> {
        let resolved = self.resolve(path)?;
        if resolved.archive.is_none() || resolved.raw {
            return Ok(self
                .delegate
                .read_dir(&resolved.path)?
                .into_iter()
                .map(|info| {
                    if !info.directory && Self::is_zip(&info.name) {
                        FileInfo::new(info.name, info.size, true, info.modified)
                    } else {
                        info
                    }
                })
                .collect());
        }

        let archive_path = resolved.archive.as_deref().unwrap_or("");
        let entries = self.entries(archive_path)?;
        if resolved.inside_archive() {
            let dir = entries.get(&resolved.entry).ok_or_else(|| {
                io::Error::new(ErrorKind::NotFound, format!("no such directory: {path}"))
            })?;
            if !dir.directory {
                return Err(io::Error::new(
                    ErrorKind::NotADirectory,
                    format!("not a directory: {path}"),
                ));
            }
        }

        let prefix = if resolved.entry.is_empty() {
            String::new()
        } else {
            format!("{}/", resolved.entry)
        };

        Ok(entries
            .into_iter()
            .filter_map(|(key, info)| {
                let rest = if prefix.is_empty() {
                    key.as_str()
                } else {
                    key.strip_prefix(&prefix)?
                };
                if rest.is_empty() || rest.contains('/') {
                    return None;
                }
                Some(info)
            })
            .collect())
    }

    fn stat(&self, path: &str) -> io::Result<FileInfo> {
        let resolved = self.resolve(path)?;
        if resolved.archive.is_none() || resolved.raw {
            return self.delegate.stat(&resolved.path);
        }
        let archive_path = resolved.archive.as_deref().unwrap_or("");
        if !resolved.inside_archive() {
            let info = self.delegate.stat(archive_path)?;
            return Ok(FileInfo::new(info.name, info.size, true, info.modified));
        }
        self.entries(archive_path)?
            .remove(&resolved.entry)
            .ok_or_else(|| io::Error::new(ErrorKind::NotFound, format!("no such entry: {path}")))
    }

    fn sub(&self, path: &str) -> io::Result<Box<dyn ReadOnlyFileSystem>> {
        let resolved = self.resolve(path)?;
        if resolved.archive.is_some() && !resolved.raw {
            return Err(io::Error::new(
                ErrorKind::Unsupported,
                "sub-filesystems inside ZIP archives are not supported",
            ));
        }
        let sub_delegate = Arc::from(self.delegate.sub(&resolved.path)?);
        Ok(Box::new(ZipAsFolderFileSystem::from_shared(
            sub_delegate,
            self.read_only,
        )))
    }

    fn as_writable(&self) -> Option<&dyn WritableFileSystem> {
        Some(self)
    }

    fn close(&self) -> io::Result<()> {
        self.delegate.close()
    }
}

impl WritableFileSystem for ZipAsFolderFileSystem {
    fn create(&self, path: &str) -> io::Result<Box<dyn Write + Send>> {
        let resolved = self.resolve(path)?;
        self.require_writable(&resolved)?.create(&resolved.path)
    }

    fn append(&self, path: &str) -> io::Result<Box<dyn Write + Send>> {
        let resolved = self.resolve(path)?;
        self.require_writable(&resolved)?.append(&resolved.path)
    }

    fn mkdir(&self, path: &str) -> io::Result<()> {
        let resolved = self.resolve(path)?;
        self.require_writable(&resolved)?.mkdir(&resolved.path)
    }

    fn rename(&self, source: &str, destination: &str) -> io::Result<()> {
        let src = self.resolve(source)?;
        let dst = self.resolve(destination)?;
        let writable = self.require_writable(&src)?;
        let _ = self.require_writable(&dst)?;
        writable.rename(&src.path, &dst.path)
    }

    fn remove(&self, path: &str) -> io::Result<()> {
        let resolved = self.resolve(path)?;
        self.require_writable(&resolved)?.remove(&resolved.path)
    }

    fn is_writable(&self, path: &str) -> io::Result<bool> {
        let resolved = self.resolve(path)?;
        if self.read_only || resolved.inside_archive() {
            return Ok(false);
        }
        Ok(match self.delegate.as_writable() {
            Some(w) => w.is_writable(&resolved.path)?,
            None => false,
        })
    }
}
