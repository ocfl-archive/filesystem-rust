// Copyright 2026 University Library Basel
// Licensed under the Apache License, Version 2.0

use std::io::{ErrorKind, Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use filesystem_core::{FileInfo, LocalFileSystem, ReadOnlyFileSystem, VirtualFileSystem, WritableFileSystem};
use tempfile::TempDir;

struct CountingCloseFs {
    closes: Arc<AtomicUsize>,
}

impl ReadOnlyFileSystem for CountingCloseFs {
    fn open(&self, _path: &str) -> std::io::Result<Box<dyn Read + Send>> {
        Err(std::io::Error::new(ErrorKind::NotFound, "empty"))
    }
    fn read_dir(&self, _path: &str) -> std::io::Result<Vec<FileInfo>> {
        Ok(vec![])
    }
    fn stat(&self, _path: &str) -> std::io::Result<FileInfo> {
        Ok(FileInfo::new("", 0, true, None))
    }
    fn sub(&self, _path: &str) -> std::io::Result<Box<dyn ReadOnlyFileSystem>> {
        Ok(Box::new(CountingCloseFs {
            closes: Arc::clone(&self.closes),
        }))
    }
    fn close(&self) -> std::io::Result<()> {
        self.closes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[test]
fn local_crud_and_sub() {
    let dir = TempDir::new().unwrap();
    let fs = LocalFileSystem::new(dir.path()).unwrap();

    fs.write_file("reports/hello.txt", b"Hello").unwrap();
    assert_eq!(fs.read_file("reports/hello.txt").unwrap(), b"Hello");

    {
        let mut w = fs.append("reports/hello.txt").unwrap();
        w.write_all(b" Rust").unwrap();
    }
    assert_eq!(fs.read_file("reports/hello.txt").unwrap(), b"Hello Rust");

    let info = fs.stat("reports/hello.txt").unwrap();
    assert_eq!(info.name, "hello.txt");
    assert_eq!(info.size, 10);
    assert!(!info.directory);

    let sub = fs.sub("reports").unwrap();
    assert_eq!(sub.read_file("hello.txt").unwrap(), b"Hello Rust");
    assert_eq!(sub.read_dir("").unwrap().len(), 1);

    fs.rename("reports/hello.txt", "reports/renamed.txt").unwrap();
    assert!(fs.stat("reports/hello.txt").is_err());
    assert_eq!(fs.read_file("reports/renamed.txt").unwrap(), b"Hello Rust");

    fs.remove("reports/renamed.txt").unwrap();
    assert!(fs.is_empty("reports").unwrap());
    fs.remove("reports").unwrap();
    assert!(fs.is_empty("").unwrap());
}

#[test]
fn local_read_only_and_path_traversal() {
    let dir = TempDir::new().unwrap();
    let ro = LocalFileSystem::with_read_only(dir.path(), true).unwrap();

    assert!(!ro.is_writable("test.txt").unwrap());
    assert_eq!(ro.create("test.txt").err().unwrap().kind(), ErrorKind::PermissionDenied);
    assert_eq!(ro.mkdir("sub").unwrap_err().kind(), ErrorKind::PermissionDenied);

    for bad in ["../escape.txt", "a/../../b", "/abs", "c:file", "a\\b"] {
        assert_eq!(ro.stat(bad).unwrap_err().kind(), ErrorKind::PermissionDenied, "expected denial for {bad}");
    }
}

#[test]
fn virtual_fs_routing_copy_and_dedup_close() {
    let src_dir = TempDir::new().unwrap();
    let dst_dir = TempDir::new().unwrap();

    let vfs = VirtualFileSystem::new();
    vfs.add_file_system("data", LocalFileSystem::new(src_dir.path()).unwrap()).unwrap();
    vfs.add_file_system("backup", LocalFileSystem::new(dst_dir.path()).unwrap()).unwrap();

    assert_eq!(vfs.get_file_system_names(), vec!["backup", "data"]);
    assert_eq!(vfs.real_path("vfs://data/a/./b.txt").unwrap(), "vfs:/data/a/b.txt");

    vfs.write_file("vfs:/data/doc.txt", b"payload").unwrap();
    assert_eq!(vfs.read_file("vfs://data/doc.txt").unwrap(), b"payload");

    let copied = vfs.copy("vfs:/data/doc.txt", "vfs:/backup/doc.txt").unwrap();
    assert_eq!(copied, 7);
    assert_eq!(vfs.read_file("vfs:/backup/doc.txt").unwrap(), b"payload");

    assert!(vfs.copy("vfs:/data/doc.txt", "vfs:/data/doc.txt").is_err());
    assert!(vfs.rename("vfs:/data/doc.txt", "vfs:/backup/other.txt").is_err());

    let closes = Arc::new(AtomicUsize::new(0));
    let shared: Arc<dyn ReadOnlyFileSystem> = Arc::new(CountingCloseFs {
        closes: Arc::clone(&closes),
    });
    vfs.add_shared_file_system("r1", Arc::clone(&shared)).unwrap();
    vfs.add_shared_file_system("r2", Arc::clone(&shared)).unwrap();

    assert_eq!(vfs.create("vfs:/r1/x").err().unwrap().kind(), ErrorKind::PermissionDenied);
    assert!(!vfs.is_writable("vfs:/r1/x").unwrap());

    vfs.close().unwrap();
    assert_eq!(closes.load(Ordering::SeqCst), 1);
    assert!(vfs.read_dir("vfs:/data").is_err());
}

#[test]
fn virtual_fs_add_local_and_real_path() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("sample.txt");
    std::fs::write(&file, b"ok").unwrap();

    let vfs = VirtualFileSystem::new();
    vfs.add_local().unwrap();

    let native = file.to_string_lossy().into_owned();
    assert_eq!(vfs.read_file(&native).unwrap(), b"ok");
}
