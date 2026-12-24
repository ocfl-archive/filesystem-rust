// Copyright 2026 University Library Basel
// Licensed under the Apache License, Version 2.0

use std::io::{ErrorKind, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use filesystem_core::{FileInfo, ReadOnlyFileSystem, WritableFileSystem};
use filesystem_memory::MemoryFileSystem;
use filesystem_sftp::{SftpFileSystem, SftpOperations};

struct MockSftp {
    inner: MemoryFileSystem,
    closed: AtomicBool,
}

impl SftpOperations for MockSftp {
    fn open(&self, remote_path: &str) -> std::io::Result<Box<dyn Read + Send>> {
        self.inner.open(remote_path)
    }
    fn create(&self, remote_path: &str) -> std::io::Result<Box<dyn Write + Send>> {
        self.inner.create(remote_path)
    }
    fn append(&self, remote_path: &str) -> std::io::Result<Box<dyn Write + Send>> {
        self.inner.append(remote_path)
    }
    fn mkdir(&self, remote_path: &str) -> std::io::Result<()> {
        self.inner.mkdir(remote_path)
    }
    fn rename(&self, src: &str, dst: &str) -> std::io::Result<()> {
        self.inner.rename(src, dst)
    }
    fn remove(&self, remote_path: &str) -> std::io::Result<()> {
        self.inner.remove(remote_path)
    }
    fn read_dir(&self, remote_path: &str) -> std::io::Result<Vec<FileInfo>> {
        self.inner.read_dir(remote_path)
    }
    fn stat(&self, remote_path: &str) -> std::io::Result<FileInfo> {
        self.inner.stat(remote_path)
    }
    fn close(&self) -> std::io::Result<()> {
        self.closed.store(true, Ordering::SeqCst);
        Ok(())
    }
}

#[test]
fn sftp_base_dir_sub_and_read_only() {
    let ops = Arc::new(MockSftp {
        inner: MemoryFileSystem::new(),
        closed: AtomicBool::new(false),
    });
    let fs = SftpFileSystem::from_shared(Arc::clone(&ops) as Arc<dyn SftpOperations>, "/remote/root", false, true).unwrap();

    fs.write_file("a/file.txt", b"sftp-ok").unwrap();
    assert_eq!(fs.read_file("a/file.txt").unwrap(), b"sftp-ok");

    let sub = fs.sub("a").unwrap();
    assert_eq!(sub.read_file("file.txt").unwrap(), b"sftp-ok");
    sub.close().unwrap();
    assert!(!ops.closed.load(Ordering::SeqCst));

    let ro = SftpFileSystem::from_shared(Arc::clone(&ops) as Arc<dyn SftpOperations>, "/remote/root", true, false).unwrap();
    assert!(!ro.is_writable("a/file.txt").unwrap());
    assert_eq!(ro.create("a/new.txt").err().unwrap().kind(), ErrorKind::PermissionDenied);

    fs.close().unwrap();
    assert!(ops.closed.load(Ordering::SeqCst));
}
