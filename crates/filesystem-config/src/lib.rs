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

//! Go-compatible `vfsrw` TOML configuration model and loader, matching
//! `pkg/vfsrw/config.go` and Java's `filesystem-config` module.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;
use std::sync::{Arc, OnceLock};

use filesystem_core::{LocalFileSystem, ReadOnlyFileSystem, VirtualFileSystem};
use filesystem_memory::MemoryFileSystem;
use filesystem_web::WebFileSystem;
use filesystem_zipasfolder::ZipAsFolderFileSystem;
use regex::Regex;
use serde::Deserialize;

fn env_pattern() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"%([A-Za-z_][A-Za-z0-9_]*)%").expect("valid env regex"))
}

/// Resolves Go `config.EnvString` placeholders of the form `%VAR%` using `lookup`.
pub fn resolve_env<F>(value: &str, mut lookup: F) -> String
where
    F: FnMut(&str) -> Option<String>,
{
    if value.is_empty() || !value.contains('%') {
        return value.to_owned();
    }
    env_pattern()
        .replace_all(value, |caps: &regex::Captures<'_>| {
            let key = &caps[1];
            lookup(key).unwrap_or_else(|| caps[0].to_owned())
        })
        .into_owned()
}

/// Resolves `%VAR%` placeholders using process environment variables.
pub fn resolve_env_system(value: &str) -> String {
    resolve_env(value, |k| std::env::var(k).ok())
}

/// Configuration entry matching Go `vfsrw.VFS`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct VfsConfigEntry {
    /// Explicit mount name; falls back to the TOML table key when blank or omitted.
    pub name: Option<String>,
    /// Backend type (`os`, `memory`/`mem`, `web`, `s3`, `sftp`). Case-insensitive.
    #[serde(rename = "type")]
    pub fs_type: Option<String>,
    /// Forces read-only mode on the backend and any ZIP wrapper.
    pub readonly: bool,
    /// Optional explicit ZIP-as-folder wrapper settings.
    pub zipasfolder: Option<ZipAsFolderConfig>,
    /// Optional S3 backend settings.
    pub s3: Option<S3Config>,
    /// Optional local OS backend settings.
    pub os: Option<OsConfig>,
    /// Optional SFTP backend settings.
    pub sftp: Option<SftpConfig>,
    /// Optional HTTP/HTTPS backend settings.
    pub web: Option<WebConfig>,
}

impl VfsConfigEntry {
    /// Returns the explicit `name` if non-blank, otherwise `map_key`.
    pub fn effective_name<'a>(&'a self, map_key: &'a str) -> &'a str {
        match self.name.as_deref() {
            Some(n) if !n.trim().is_empty() => n,
            _ => map_key,
        }
    }

    /// Returns `true` if `ZipAsFolderFileSystem` wrapping is enabled for this entry.
    pub fn is_zip_as_folder_enabled(&self) -> bool {
        if let Some(ref z) = self.zipasfolder {
            return z.enabled && z.cachesize > 0;
        }
        if let Some(ref os) = self.os {
            if os.zipasfoldercache > 0 {
                return true;
            }
        }
        if let Some(ref s3) = self.s3 {
            if s3.zipasfoldercache > 0 {
                return true;
            }
        }
        if let Some(ref sftp) = self.sftp {
            if sftp.zipasfoldercache > 0 {
                return true;
            }
        }
        false
    }

    /// Returns the effective read-only flag for the ZIP wrapper.
    pub fn effective_zip_read_only(&self) -> bool {
        self.readonly || self.zipasfolder.as_ref().is_some_and(|z| z.readonly)
    }
}

/// Configuration for wrapping a backend with `ZipAsFolderFileSystem`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ZipAsFolderConfig {
    /// Enables ZIP-as-folder browsing when `true` and `cachesize > 0`.
    pub enabled: bool,
    /// Digest algorithms configured in Go `vfsrw`.
    pub digests: Vec<String>,
    /// Cache size hint matching Go `vfsrw`.
    pub cachesize: i64,
    /// Cache timeout expression matching Go `vfsrw`.
    pub timeout: Option<String>,
    /// Compression flag matching Go `vfsrw`.
    pub compress: bool,
    /// Forces read-only mode for the ZIP wrapper.
    pub readonly: bool,
    /// Optional AES encryption configuration (parsed for compatibility).
    pub aes: Option<AesConfig>,
}

/// Optional AES encryption settings parsed for Go `vfsrw` compatibility.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AesConfig {
    /// Enables AES encryption in Go `vfsrw`.
    pub enable: bool,
    /// Path to a KeePass database file.
    pub keepassfile: Option<String>,
    /// KeePass entry name.
    pub keepassentry: Option<String>,
    /// KeePass key file or attribute.
    pub keepasskey: Option<String>,
    /// Initialization vector setting.
    pub iv: Option<String>,
}

/// Configuration section for `[os]` local filesystem mounts.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OsConfig {
    /// Root directory path (supports `%VAR%` expansion).
    pub basedir: Option<String>,
    /// Legacy ZIP-as-folder cache size (`> 0` enables wrapping).
    pub zipasfoldercache: i64,
}

/// Configuration section for `[s3]` mounts (parsed for Go `vfsrw` compatibility).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct S3Config {
    /// S3 access key ID.
    pub accesskeyid: Option<String>,
    /// S3 secret access key.
    pub secretaccesskey: Option<String>,
    /// S3-compatible endpoint host or URL.
    pub endpoint: Option<String>,
    /// S3 region name.
    pub region: Option<String>,
    /// Uses HTTPS when `true`.
    pub usessl: bool,
    /// Enables verbose client debugging.
    pub debug: bool,
    /// Optional custom CA certificate PEM path.
    pub capem: Option<String>,
    /// Optional base URL override.
    pub baseurl: Option<String>,
    /// Optional custom DNS network type.
    pub dnsnetwork: Option<String>,
    /// Optional custom DNS server address.
    pub dnsaddress: Option<String>,
    /// Legacy ZIP-as-folder cache size (`> 0` enables wrapping).
    pub zipasfoldercache: i64,
}

/// Configuration section for `[sftp]` mounts (parsed for Go `vfsrw` compatibility).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SftpConfig {
    /// Remote SSH/SFTP server address (`host:port`).
    pub address: Option<String>,
    /// Paths to SSH `known_hosts` files.
    pub knownhosts: Vec<String>,
    /// Remote base directory prefix.
    pub basedir: Option<String>,
    /// Maximum number of concurrent SFTP sessions.
    pub sessions: i64,
    /// SSH username.
    pub user: Option<String>,
    /// SSH password.
    pub password: Option<String>,
    /// Paths to SSH private key files.
    pub privatekey: Vec<String>,
    /// Legacy ZIP-as-folder cache size (`> 0` enables wrapping).
    pub zipasfoldercache: i64,
}

/// Configuration section for `[web]` HTTP/HTTPS mounts.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct WebConfig {
    /// Base URL for requests (supports `%VAR%` expansion and `%%PATH%%`).
    pub baseuri: Option<String>,
    /// Multi-value HTTP headers sent with every request (values support `%VAR%` expansion).
    pub header: BTreeMap<String, Vec<String>>,
    /// Disables TLS certificate verification when `true` (requires `filesystem-web/tls`).
    pub tls_insecure_skip_verify: bool,
}

/// Loader for Go-compatible `vfsrw` TOML configuration files.
pub struct VfsConfigLoader;

impl VfsConfigLoader {
    /// Parses a TOML file whose top-level tables are VFS entries.
    pub fn load_file(path: impl AsRef<Path>) -> io::Result<BTreeMap<String, VfsConfigEntry>> {
        let content = fs::read_to_string(path)?;
        Self::load_str(&content)
    }

    /// Parses a TOML string whose top-level tables are VFS entries.
    pub fn load_str(toml_str: &str) -> io::Result<BTreeMap<String, VfsConfigEntry>> {
        toml::from_str(toml_str).map_err(|e| io::Error::new(ErrorKind::InvalidData, e.to_string()))
    }

    /// Parses a dotted section (e.g. `"vfs"`) from a TOML file.
    pub fn load_file_section(
        path: impl AsRef<Path>,
        section: &str,
    ) -> io::Result<BTreeMap<String, VfsConfigEntry>> {
        let content = fs::read_to_string(path)?;
        Self::load_str_section(&content, section)
    }

    /// Parses a dotted section (e.g. `"vfs"`) from a TOML string.
    pub fn load_str_section(
        toml_str: &str,
        section: &str,
    ) -> io::Result<BTreeMap<String, VfsConfigEntry>> {
        let root: toml::Value = toml::from_str(toml_str)
            .map_err(|e| io::Error::new(ErrorKind::InvalidData, e.to_string()))?;
        let mut node = &root;
        for part in section.split('.') {
            match node.get(part) {
                Some(child) => node = child,
                None => return Ok(BTreeMap::new()),
            }
        }
        node.clone()
            .try_into()
            .map_err(|e| io::Error::new(ErrorKind::InvalidData, e.to_string()))
    }

    /// Constructs a [`VirtualFileSystem`] using process environment variables for `%VAR%` expansion.
    pub fn create_virtual_file_system(
        config: &BTreeMap<String, VfsConfigEntry>,
    ) -> io::Result<VirtualFileSystem> {
        Self::create_virtual_file_system_with_env(config, |k| std::env::var(k).ok())
    }

    /// Constructs a [`VirtualFileSystem`] using a custom lookup function for `%VAR%` expansion.
    ///
    /// If any backend fails during initialization, already-mounted backends are closed.
    pub fn create_virtual_file_system_with_env<F>(
        config: &BTreeMap<String, VfsConfigEntry>,
        mut env: F,
    ) -> io::Result<VirtualFileSystem>
    where
        F: FnMut(&str) -> Option<String>,
    {
        let vfs = VirtualFileSystem::new();
        let result = (|| -> io::Result<()> {
            for (map_key, entry) in config {
                let name = entry.effective_name(map_key);
                let fs_type = entry
                    .fs_type
                    .as_deref()
                    .unwrap_or("")
                    .to_ascii_lowercase();

                let mut backend: Arc<dyn ReadOnlyFileSystem> = match fs_type.as_str() {
                    "os" => {
                        let base_dir_raw = entry
                            .os
                            .as_ref()
                            .and_then(|o| o.basedir.as_deref())
                            .ok_or_else(|| {
                                io::Error::new(
                                    ErrorKind::InvalidInput,
                                    format!("missing [os].basedir for filesystem: {name}"),
                                )
                            })?;
                        let base_dir = resolve_env(base_dir_raw, &mut env);
                        Arc::new(LocalFileSystem::with_read_only(base_dir, entry.readonly)?)
                    }
                    "memory" | "mem" => Arc::new(MemoryFileSystem::with_read_only(entry.readonly)),
                    "web" => {
                        let web_cfg = entry.web.as_ref().ok_or_else(|| {
                            io::Error::new(
                                ErrorKind::InvalidInput,
                                format!("missing [web] section for filesystem: {name}"),
                            )
                        })?;
                        let base_uri_raw = web_cfg.baseuri.as_deref().ok_or_else(|| {
                            io::Error::new(
                                ErrorKind::InvalidInput,
                                format!("missing [web].baseuri for filesystem: {name}"),
                            )
                        })?;
                        let base_uri = resolve_env(base_uri_raw, &mut env);
                        let mut headers = BTreeMap::new();
                        for (k, values) in &web_cfg.header {
                            let resolved: Vec<String> = values
                                .iter()
                                .map(|v| resolve_env(v, &mut env))
                                .collect();
                            headers.insert(k.clone(), resolved);
                        }
                        Arc::new(WebFileSystem::with_options(
                            base_uri,
                            headers,
                            web_cfg.tls_insecure_skip_verify,
                        )?)
                    }
                    "s3" => {
                        return Err(io::Error::new(
                            ErrorKind::Unsupported,
                            format!(
                                "S3 backend '{name}' requires registering a concrete S3Operations transport directly"
                            ),
                        ));
                    }
                    "sftp" => {
                        return Err(io::Error::new(
                            ErrorKind::Unsupported,
                            format!(
                                "SFTP backend '{name}' requires registering a concrete SftpOperations transport directly"
                            ),
                        ));
                    }
                    other => {
                        return Err(io::Error::new(
                            ErrorKind::Unsupported,
                            format!("unsupported filesystem type '{other}' for '{name}'"),
                        ));
                    }
                };

                if entry.is_zip_as_folder_enabled() {
                    backend = Arc::new(ZipAsFolderFileSystem::from_shared(
                        backend,
                        entry.effective_zip_read_only(),
                    ));
                }

                vfs.add_shared_file_system(name, backend)?;
            }
            Ok(())
        })();

        if let Err(err) = result {
            let _ = vfs.close();
            return Err(err);
        }
        Ok(vfs)
    }
}
