// Copyright 2026 University Library Basel
// Licensed under the Apache License, Version 2.0

use std::io::ErrorKind;

use filesystem_config::{resolve_env, VfsConfigLoader};
use filesystem_core::{ReadOnlyFileSystem, WritableFileSystem};
use tempfile::TempDir;

#[test]
fn resolve_env_placeholders() {
    let out = resolve_env("%BASE%/data/%MISSING%", |k| match k {
        "BASE" => Some("/srv".to_owned()),
        _ => None,
    });
    assert_eq!(out, "/srv/data/%MISSING%");
}

#[test]
fn load_section_and_create_vfs() {
    let dir = TempDir::new().unwrap();
    let toml_text = r#"
[vfs.local]
type = "os"
name = "docs"
[vfs.local.os]
basedir = "%ROOT_DIR%"
zipasfoldercache = 10

[vfs.mem]
type = "memory"

[vfs.mem_ro]
type = "mem"
readonly = true
"#;

    let cfg = VfsConfigLoader::load_str_section(toml_text, "vfs").unwrap();
    assert_eq!(cfg.len(), 3);
    assert!(cfg["local"].is_zip_as_folder_enabled());
    assert_eq!(cfg["local"].effective_name("local"), "docs");

    let root = dir.path().to_string_lossy().into_owned();
    let vfs = VfsConfigLoader::create_virtual_file_system_with_env(&cfg, |k| {
        if k == "ROOT_DIR" {
            Some(root.clone())
        } else {
            None
        }
    })
    .unwrap();

    vfs.write_file("vfs:/docs/a.txt", b"os-ok").unwrap();
    assert_eq!(vfs.read_file("vfs:/docs/a.txt").unwrap(), b"os-ok");

    vfs.write_file("vfs:/mem/b.txt", b"mem-ok").unwrap();
    assert_eq!(vfs.read_file("vfs:/mem/b.txt").unwrap(), b"mem-ok");

    assert!(!vfs.is_writable("vfs:/mem_ro/c.txt").unwrap());
    assert_eq!(
        vfs.create("vfs:/mem_ro/c.txt").err().unwrap().kind(),
        ErrorKind::PermissionDenied
    );
}

#[test]
fn unsupported_backend_returns_clear_error() {
    let toml_text = r#"
[remote_fs]
type = "remote"
"#;
    let cfg = VfsConfigLoader::load_str(toml_text).unwrap();
    let err = VfsConfigLoader::create_virtual_file_system(&cfg).err().unwrap();
    assert_eq!(err.kind(), ErrorKind::Unsupported);
}
