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

//! Core virtual filesystem abstractions modeled after `ocfl-archive/filesystem`
//! and `filesystem-java`.
//!
//! This crate has **zero external dependencies** and provides:
//! - [`FileInfo`] — immutable metadata record for files and directories.
//! - [`ReadOnlyFileSystem`] — minimal read-only filesystem trait.
//! - [`WritableFileSystem`] — writable filesystem trait extending [`ReadOnlyFileSystem`].
//! - [`LocalFileSystem`] — directory-confined local OS backend.
//! - [`VirtualFileSystem`] — mount router for `vfs:/<name>/<path>` URIs.
//! - [`path`] — shared relative-path validation and normalization utilities.

mod local;
pub mod path;
mod traits;
mod virtual_fs;

pub use local::LocalFileSystem;
pub use traits::{FileInfo, ReadOnlyFileSystem, WritableFileSystem};
pub use virtual_fs::VirtualFileSystem;
