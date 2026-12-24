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

//! Read-only HTTP/HTTPS backend built on [`ureq`], matching Go's `pkg/webFS`
//! and Java's `WebFileSystem`.
//!
//! Supports the `%%PATH%%` placeholder in `base_uri`, custom multi-value headers
//! (defaulting `User-Agent` to `vfs/webFS`), `HEAD` with automatic `405 -> GET`
//! fallback in `stat()`, and optional `tls_insecure_skip_verify` (when compiled
//! with the `tls` feature).

use std::collections::BTreeMap;
use std::io::{self, ErrorKind, Read};
use std::time::{SystemTime, UNIX_EPOCH};

use filesystem_core::path::{base_name, resolve_with_prefix};
use filesystem_core::{FileInfo, ReadOnlyFileSystem};
use percent_encoding::{percent_decode_str, utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};

const PATH_PLACEHOLDER: &str = "%%PATH%%";
const QM_PLACEHOLDER: &str = "__WEBFS_QM_PLACEHOLDER__";
const AMP_PLACEHOLDER: &str = "__WEBFS_AMP_PLACEHOLDER__";
const DEFAULT_USER_AGENT: &str = "vfs/webFS";

const SEGMENT_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

/// Read-only HTTP/HTTPS filesystem backend implementing [`ReadOnlyFileSystem`].
#[derive(Clone)]
pub struct WebFileSystem {
    agent: ureq::Agent,
    base_uri: String,
    base_path: String,
    headers: BTreeMap<String, Vec<String>>,
}

impl WebFileSystem {
    /// Creates a new `WebFileSystem` targeting `base_uri` with default settings.
    pub fn new(base_uri: impl Into<String>) -> io::Result<Self> {
        Self::with_options(base_uri, BTreeMap::new(), false)
    }

    /// Creates a new `WebFileSystem` with custom headers and optional TLS verification override.
    pub fn with_options(
        base_uri: impl Into<String>,
        headers: BTreeMap<String, Vec<String>>,
        tls_insecure_skip_verify: bool,
    ) -> io::Result<Self> {
        let base_uri = base_uri.into();
        if base_uri.trim().is_empty() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "base_uri must not be blank",
            ));
        }

        let agent = Self::build_agent(tls_insecure_skip_verify)?;
        let normalized_headers = Self::normalize_headers(headers);

        Ok(Self {
            agent,
            base_uri,
            base_path: String::new(),
            headers: normalized_headers,
        })
    }

    fn build_agent(tls_insecure_skip_verify: bool) -> io::Result<ureq::Agent> {
        #[allow(unused_mut)]
        let mut builder = ureq::Agent::config_builder().http_status_as_error(false);
        if tls_insecure_skip_verify {
            #[cfg(feature = "tls")]
            {
                builder = builder.tls_config(
                    ureq::tls::TlsConfig::builder()
                        .disable_verification(true)
                        .build(),
                );
            }
            #[cfg(not(feature = "tls"))]
            {
                return Err(io::Error::new(
                    ErrorKind::Unsupported,
                    "tls_insecure_skip_verify requires the 'tls' feature on filesystem-web",
                ));
            }
        }
        Ok(builder.build().into())
    }

    fn normalize_headers(input: BTreeMap<String, Vec<String>>) -> BTreeMap<String, Vec<String>> {
        let mut result = BTreeMap::new();
        let mut has_user_agent = false;
        for (key, values) in input {
            if key.trim().is_empty() {
                continue;
            }
            if key.eq_ignore_ascii_case("User-Agent") {
                has_user_agent = true;
            }
            result.insert(key, values);
        }
        if !has_user_agent {
            result.insert("User-Agent".to_owned(), vec![DEFAULT_USER_AGENT.to_owned()]);
        }
        result
    }

    /// Returns the resolved HTTP(S) URL for `path`.
    pub fn full_path(&self, path: &str) -> io::Result<String> {
        let relative = resolve_with_prefix(&self.base_path, path)?;
        Ok(self.build_url(&relative))
    }

    fn build_url(&self, relative_path: &str) -> String {
        let mut encoded_parts = Vec::new();
        if !relative_path.is_empty() {
            for part in relative_path.split('/') {
                if part.is_empty() || part == "." {
                    continue;
                }
                let with_placeholders = part
                    .replace('?', QM_PLACEHOLDER)
                    .replace("%26", AMP_PLACEHOLDER);
                let decoded = percent_decode_str(&with_placeholders)
                    .decode_utf8_lossy()
                    .into_owned();
                let encoded = utf8_percent_encode(&decoded, SEGMENT_ENCODE_SET)
                    .to_string()
                    .replace(QM_PLACEHOLDER, "?")
                    .replace(AMP_PLACEHOLDER, "%26");
                encoded_parts.push(encoded);
            }
        }
        let encoded_path = encoded_parts.join("/");
        if self.base_uri.contains(PATH_PLACEHOLDER) {
            return self.base_uri.replace(PATH_PLACEHOLDER, &encoded_path);
        }
        if encoded_path.is_empty() {
            return self.base_uri.clone();
        }
        if self.base_uri.ends_with('/') {
            format!("{}{encoded_path}", self.base_uri)
        } else {
            format!("{}/{encoded_path}", self.base_uri)
        }
    }

    fn check_status(status: u16, path: &str, url: &str) -> io::Result<()> {
        if status == 404 {
            return Err(io::Error::new(
                ErrorKind::NotFound,
                format!("HTTP 404 for {url} ({path})"),
            ));
        }
        if status == 401 || status == 403 {
            return Err(io::Error::new(
                ErrorKind::PermissionDenied,
                format!("HTTP {status} for {url} ({path})"),
            ));
        }
        if !(200..300).contains(&status) {
            return Err(io::Error::new(
                ErrorKind::Other,
                format!("HTTP {status} for '{url}'"),
            ));
        }
        Ok(())
    }

    fn parse_content_length(response: &ureq::http::Response<ureq::Body>) -> i64 {
        response
            .headers()
            .get("Content-Length")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<i64>().ok())
            .unwrap_or(-1)
    }

    fn parse_last_modified(response: &ureq::http::Response<ureq::Body>) -> Option<SystemTime> {
        let header = response.headers().get("Last-Modified")?.to_str().ok()?;
        Some(httpdate::parse_http_date(header).unwrap_or(UNIX_EPOCH))
    }

    fn send_get(&self, url: &str) -> io::Result<ureq::http::Response<ureq::Body>> {
        let mut req = self.agent.get(url);
        for (key, values) in &self.headers {
            for value in values {
                req = req.header(key, value);
            }
        }
        req.call()
            .map_err(|e| io::Error::new(ErrorKind::Other, e.to_string()))
    }

    fn send_head(&self, url: &str) -> io::Result<ureq::http::Response<ureq::Body>> {
        let mut req = self.agent.head(url);
        for (key, values) in &self.headers {
            for value in values {
                req = req.header(key, value);
            }
        }
        req.call()
            .map_err(|e| io::Error::new(ErrorKind::Other, e.to_string()))
    }

    /// Returns a scoped `WebFileSystem` view rooted at the subdirectory `path`.
    pub fn sub_web(&self, path: &str) -> io::Result<WebFileSystem> {
        let relative = resolve_with_prefix(&self.base_path, path)?;
        Ok(Self {
            agent: self.agent.clone(),
            base_uri: self.base_uri.clone(),
            base_path: relative,
            headers: self.headers.clone(),
        })
    }
}

impl ReadOnlyFileSystem for WebFileSystem {
    fn open(&self, path: &str) -> io::Result<Box<dyn Read + Send>> {
        let relative = resolve_with_prefix(&self.base_path, path)?;
        let url = self.build_url(&relative);
        let response = self.send_get(&url)?;
        let status = response.status().as_u16();
        Self::check_status(status, path, &url)?;
        Ok(Box::new(response.into_body().into_reader()))
    }

    fn read_dir(&self, path: &str) -> io::Result<Vec<FileInfo>> {
        let _ = resolve_with_prefix(&self.base_path, path)?;
        Err(io::Error::new(
            ErrorKind::Unsupported,
            "web filesystem does not support read_dir",
        ))
    }

    fn stat(&self, path: &str) -> io::Result<FileInfo> {
        let relative = resolve_with_prefix(&self.base_path, path)?;
        let url = self.build_url(&relative);
        let head = self.send_head(&url)?;
        let response = if head.status().as_u16() == 405 {
            self.send_get(&url)?
        } else {
            head
        };
        Self::check_status(response.status().as_u16(), path, &url)?;
        let size = Self::parse_content_length(&response);
        let modified = Self::parse_last_modified(&response).or(Some(UNIX_EPOCH));
        Ok(FileInfo::new(base_name(&relative), size, false, modified))
    }

    fn sub(&self, path: &str) -> io::Result<Box<dyn ReadOnlyFileSystem>> {
        Ok(Box::new(self.sub_web(path)?))
    }
}
