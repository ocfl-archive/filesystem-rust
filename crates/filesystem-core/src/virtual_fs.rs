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

use std::collections::{BTreeMap, HashSet};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::local::LocalFileSystem;
use crate::traits::{FileInfo, ReadOnlyFileSystem, WritableFileSystem};

struct State {
    mounts: BTreeMap<String, Arc<dyn ReadOnlyFileSystem>>,
    closed: bool,
}

struct Resolved {
    name: String,
    path: String,
    fs: Arc<dyn ReadOnlyFileSystem>,
}

/// Composite router that dispatches `vfs:/<name>/<path>` (and `vfs://<name>/<path>`)
/// requests to named [`ReadOnlyFileSystem`] or [`WritableFileSystem`] backends.
///
/// Modeled after Go's `pkg/vfsrw` and Java's `VirtualFileSystem`.
/// Native and relative OS paths are supported only after calling [`Self::add_local`].
///
/// **Thread safety:** mount registration, listing, path resolution, and [`Self::close`]
/// are synchronized with a `Mutex`. Individual backend I/O executes outside the lock.
pub struct VirtualFileSystem {
    state: Mutex<State>,
}

impl Default for VirtualFileSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl VirtualFileSystem {
    /// Creates an empty `VirtualFileSystem`.
    pub fn new() -> Self {
        Self {
            state: Mutex::new(State {
                mounts: BTreeMap::new(),
                closed: false,
            }),
        }
    }

    /// Registers a concrete filesystem backend under `name`.
    pub fn add_file_system<F>(&self, name: impl Into<String>, filesystem: F) -> io::Result<()>
    where
        F: ReadOnlyFileSystem + 'static,
    {
        self.add_shared_file_system(name, Arc::new(filesystem))
    }

    /// Registers a shared filesystem backend under `name`.
    pub fn add_shared_file_system(
        &self,
        name: impl Into<String>,
        filesystem: Arc<dyn ReadOnlyFileSystem>,
    ) -> io::Result<()> {
        let name = name.into();
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\\')
            || name.contains(':')
        {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                format!("invalid filesystem name: {name}"),
            ));
        }
        let mut state = self.lock()?;
        if state.closed {
            return Err(io::Error::new(
                ErrorKind::Other,
                "filesystem is closed",
            ));
        }
        if state.mounts.contains_key(&name) {
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                format!("filesystem already exists: {name}"),
            ));
        }
        state.mounts.insert(name, filesystem);
        Ok(())
    }

    /// Registers the local root (`root` on Unix) or accessible Windows drive letters
    /// (lowercased, e.g. `c`), enabling native and relative OS paths.
    pub fn add_local(&self) -> io::Result<()> {
        #[cfg(windows)]
        {
            let mut last_failure: Option<io::Error> = None;
            let mut added = 0usize;
            for letter in b'a'..=b'z' {
                let drive = format!("{}:\\", letter as char);
                let path = Path::new(&drive);
                if !path.exists() {
                    continue;
                }
                let name = (letter as char).to_string();
                match LocalFileSystem::new(path) {
                    Ok(fs) => {
                        self.add_file_system(name, fs)?;
                        added += 1;
                    }
                    Err(e) => last_failure = Some(e),
                }
            }
            if added == 0 {
                if let Some(err) = last_failure {
                    return Err(err);
                }
            }
            Ok(())
        }
        #[cfg(not(windows))]
        {
            self.add_file_system("root", LocalFileSystem::new("/")?)
        }
    }

    /// Returns the sorted list of registered mount names.
    pub fn get_file_system_names(&self) -> Vec<String> {
        self.state
            .lock()
            .map(|s| s.mounts.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Returns the normalized `vfs:/<name>/<path>` form of `path`.
    pub fn real_path(&self, path: &str) -> io::Result<String> {
        let resolved = self.resolve(path)?;
        if resolved.path.is_empty() {
            Ok(format!("vfs:/{}", resolved.name))
        } else {
            Ok(format!("vfs:/{}/{}", resolved.name, resolved.path))
        }
    }

    /// Streams data from `source` to `destination` across backends (including from a
    /// read-only source to a writable destination).
    pub fn copy(&self, source: &str, destination: &str) -> io::Result<u64> {
        let src = self.resolve(source)?;
        let dst = self.resolve(destination)?;
        let target = Self::require_writable(&dst, destination)?;

        if Arc::ptr_eq(&src.fs, &dst.fs) && src.path == dst.path {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "source and destination are the same file",
            ));
        }

        if let (Some(Ok(src_local)), Some(Ok(dst_local))) = (
            src.fs.local_full_path(&src.path),
            dst.fs.local_full_path(&dst.path),
        ) {
            if src_local == dst_local {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    "source and destination are the same file",
                ));
            }
        }

        let mut reader = src.fs.open(&src.path)?;
        let mut writer = target.create(&dst.path)?;
        let copied = io::copy(&mut reader, &mut writer)?;
        writer.flush()?;
        Ok(copied)
    }

    fn lock(&self) -> io::Result<std::sync::MutexGuard<'_, State>> {
        self.state
            .lock()
            .map_err(|_| io::Error::new(ErrorKind::Other, "virtual filesystem lock poisoned"))
    }

    fn resolve(&self, input: &str) -> io::Result<Resolved> {
        let state = self.lock()?;
        if state.closed {
            return Err(io::Error::new(ErrorKind::Other, "filesystem is closed"));
        }

        let (name, raw_path) = if let Some(rest) = input.strip_prefix("vfs:/") {
            let remaining = rest.strip_prefix('/').unwrap_or(rest);
            let (name, path) = match remaining.find('/') {
                Some(idx) => (&remaining[..idx], &remaining[idx + 1..]),
                None => (remaining, ""),
            };
            if name.is_empty() || path.starts_with('/') || name.contains('\\') || name.contains(':')
            {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    format!("invalid VFS path: {input}"),
                ));
            }
            (name.to_owned(), path.to_owned())
        } else {
            Self::resolve_native(input)?
        };

        if raw_path.contains('\\') {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                format!("invalid VFS path: {input}"),
            ));
        }

        let mut parts = Vec::new();
        for part in raw_path.split('/') {
            if part == ".." {
                return Err(io::Error::new(
                    ErrorKind::PermissionDenied,
                    format!("parent traversal is not allowed: {input}"),
                ));
            }
            if !part.is_empty() && part != "." {
                parts.push(part);
            }
        }

        let fs = state.mounts.get(&name).cloned().ok_or_else(|| {
            io::Error::new(
                ErrorKind::NotFound,
                format!("unknown filesystem: {name} (in {input})"),
            )
        })?;

        Ok(Resolved {
            name,
            path: parts.join("/"),
            fs,
        })
    }

    fn resolve_native(input: &str) -> io::Result<(String, String)> {
        let path = Path::new(input);
        let absolute = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()?.join(path)
        };
        let normalized = normalize_path(&absolute);

        #[cfg(windows)]
        {
            let mut prefix_name: Option<String> = None;
            let mut rest = Vec::new();
            for comp in normalized.components() {
                match comp {
                    Component::Prefix(p) => {
                        let text = p.as_os_str().to_string_lossy();
                        let bytes = text.as_bytes();
                        if bytes.len() >= 2 && bytes[1] == b':' {
                            prefix_name = Some((bytes[0] as char).to_ascii_lowercase().to_string());
                        }
                    }
                    Component::RootDir => {}
                    Component::Normal(s) => rest.push(s.to_string_lossy().into_owned()),
                    Component::CurDir => {}
                    Component::ParentDir => rest.push("..".to_owned()),
                }
            }
            let name = prefix_name.ok_or_else(|| {
                io::Error::new(
                    ErrorKind::InvalidInput,
                    format!("path has no local root: {input}"),
                )
            })?;
            Ok((name, rest.join("/")))
        }
        #[cfg(not(windows))]
        {
            let mut has_root = false;
            let mut rest = Vec::new();
            for comp in normalized.components() {
                match comp {
                    Component::RootDir => has_root = true,
                    Component::Normal(s) => rest.push(s.to_string_lossy().into_owned()),
                    Component::CurDir => {}
                    Component::ParentDir => rest.push("..".to_owned()),
                    Component::Prefix(_) => {}
                }
            }
            if !has_root {
                return Err(io::Error::new(
                    ErrorKind::InvalidInput,
                    format!("path has no local root: {input}"),
                ));
            }
            Ok(("root".to_owned(), rest.join("/")))
        }
    }

    fn require_writable<'a>(
        resolved: &'a Resolved,
        input: &str,
    ) -> io::Result<&'a dyn WritableFileSystem> {
        resolved.fs.as_writable().ok_or_else(|| {
            io::Error::new(
                ErrorKind::PermissionDenied,
                format!("read-only filesystem '{}': {input}", resolved.name),
            )
        })
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

impl ReadOnlyFileSystem for VirtualFileSystem {
    fn open(&self, path: &str) -> io::Result<Box<dyn Read + Send>> {
        let r = self.resolve(path)?;
        r.fs.open(&r.path)
    }

    fn read_dir(&self, path: &str) -> io::Result<Vec<FileInfo>> {
        let r = self.resolve(path)?;
        r.fs.read_dir(&r.path)
    }

    fn stat(&self, path: &str) -> io::Result<FileInfo> {
        let r = self.resolve(path)?;
        r.fs.stat(&r.path)
    }

    fn sub(&self, path: &str) -> io::Result<Box<dyn ReadOnlyFileSystem>> {
        let r = self.resolve(path)?;
        r.fs.sub(&r.path)
    }

    fn as_writable(&self) -> Option<&dyn WritableFileSystem> {
        Some(self)
    }

    fn close(&self) -> io::Result<()> {
        let backends: Vec<Arc<dyn ReadOnlyFileSystem>> = {
            let mut state = self.lock()?;
            if state.closed {
                return Ok(());
            }
            state.closed = true;
            state.mounts.values().cloned().collect()
        };

        let mut seen = HashSet::new();
        let mut first_err: Option<io::Error> = None;
        for fs in backends {
            let key = Arc::as_ptr(&fs) as *const () as usize;
            if seen.insert(key) {
                if let Err(e) = fs.close() {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

impl WritableFileSystem for VirtualFileSystem {
    fn create(&self, path: &str) -> io::Result<Box<dyn Write + Send>> {
        let r = self.resolve(path)?;
        Self::require_writable(&r, path)?.create(&r.path)
    }

    fn append(&self, path: &str) -> io::Result<Box<dyn Write + Send>> {
        let r = self.resolve(path)?;
        Self::require_writable(&r, path)?.append(&r.path)
    }

    fn mkdir(&self, path: &str) -> io::Result<()> {
        let r = self.resolve(path)?;
        Self::require_writable(&r, path)?.mkdir(&r.path)
    }

    fn rename(&self, source: &str, destination: &str) -> io::Result<()> {
        let src = self.resolve(source)?;
        let dst = self.resolve(destination)?;
        if src.name != dst.name {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "cannot rename across filesystems",
            ));
        }
        Self::require_writable(&src, source)?.rename(&src.path, &dst.path)
    }

    fn remove(&self, path: &str) -> io::Result<()> {
        let r = self.resolve(path)?;
        Self::require_writable(&r, path)?.remove(&r.path)
    }

    fn is_writable(&self, path: &str) -> io::Result<bool> {
        let r = self.resolve(path)?;
        Ok(match r.fs.as_writable() {
            Some(w) => w.is_writable(&r.path)?,
            None => false,
        })
    }

    fn sub_create(&self, path: &str) -> io::Result<Box<dyn ReadOnlyFileSystem>> {
        let r = self.resolve(path)?;
        Self::require_writable(&r, path)?.sub_create(&r.path)
    }
}
