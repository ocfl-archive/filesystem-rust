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

//! Shared relative-path validation and normalization helpers used across backends.

use std::io::{self, ErrorKind};

/// Validates that `path` is relative to a filesystem root, uses `/` separators,
/// contains no `\`, `:`, leading `/`, or `..` segments, and returns the normalized
/// segments.
pub fn validate_segments(path: &str) -> io::Result<Vec<&str>> {
    if path.contains('\\') || path.starts_with('/') || path.contains(':') {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            format!("path must be relative to the filesystem root: {path}"),
        ));
    }
    let mut parts = Vec::new();
    for part in path.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                format!("parent traversal is not allowed: {path}"),
            ));
        }
        parts.push(part);
    }
    Ok(parts)
}

/// Validates and normalizes a relative path into a canonical `/`-separated string
/// with no leading/trailing slashes and no `.` or `..` segments.
pub fn normalize_relative(path: &str) -> io::Result<String> {
    Ok(validate_segments(path)?.join("/"))
}

/// Validates a relative path and joins it onto an optional normalized `base_prefix`.
pub fn resolve_with_prefix(base_prefix: &str, path: &str) -> io::Result<String> {
    let relative = normalize_relative(path)?;
    if base_prefix.is_empty() {
        Ok(relative)
    } else if relative.is_empty() {
        Ok(base_prefix.to_owned())
    } else {
        Ok(format!("{base_prefix}/{relative}"))
    }
}

/// Normalizes a prefix path by dropping empty and `.` segments.
/// Leading slashes are stripped; `..` segments are rejected.
pub fn normalize_prefix(path: &str) -> io::Result<String> {
    let trimmed = path.trim_start_matches('/');
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    normalize_relative(trimmed)
}

/// Returns the parent directory of a normalized `/`-separated path, or `""` for root/top-level.
pub fn parent_of(path: &str) -> &str {
    match path.rfind('/') {
        Some(idx) => &path[..idx],
        None => "",
    }
}

/// Returns the base name (last path segment) of a normalized `/`-separated path.
pub fn base_name(path: &str) -> &str {
    match path.rfind('/') {
        Some(idx) => &path[idx + 1..],
        None => path,
    }
}

/// Convenience helper returning a `PermissionDenied` error for read-only filesystems.
pub fn read_only_error(path: &str) -> io::Error {
    io::Error::new(
        ErrorKind::PermissionDenied,
        format!("read-only filesystem: {path}"),
    )
}
