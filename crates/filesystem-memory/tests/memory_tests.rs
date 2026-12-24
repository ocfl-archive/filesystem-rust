// Copyright 2026 University Library Basel
// Licensed under the Apache License, Version 2.0

use std::io::{ErrorKind, Write};

use filesystem_core::{ReadOnlyFileSystem, WritableFileSystem};
use filesystem_memory::MemoryFileSystem;

#[test]
fn memory_crud_append_and_shared_sub() {
    let fs = MemoryFileSystem::new();
    fs.write_file("a/b/file.txt", b"hello").unwrap();

    {
        let mut w = fs.append("a/b/file.txt").unwrap();
        w.write_all(b" world").unwrap();
        w.flush().unwrap();
    }
    assert_eq!(fs.read_file("a/b/file.txt").unwrap(), b"hello world");

    let sub = fs.sub("a/b").unwrap();
    assert_eq!(sub.read_file("file.txt").unwrap(), b"hello world");

    fs.write_file("a/b/second.txt", b"2").unwrap();
    let entries = sub.read_dir("").unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].name, "file.txt");
    assert_eq!(entries[1].name, "second.txt");

    // Rename directory and verify child moved
    fs.rename("a/b", "a/c").unwrap();
    assert!(fs.stat("a/b").is_err());
    assert_eq!(fs.read_file("a/c/file.txt").unwrap(), b"hello world");

    // Cannot move directory into itself
    assert!(fs.rename("a", "a/nested").is_err());

    // Cannot remove non-empty directory
    assert_eq!(fs.remove("a/c").unwrap_err().kind(), ErrorKind::DirectoryNotEmpty);
    fs.remove("a/c/file.txt").unwrap();
    fs.remove("a/c/second.txt").unwrap();
    fs.remove("a/c").unwrap();
    fs.remove("a").unwrap();
    assert!(fs.is_empty("").unwrap());
}

#[test]
fn memory_read_only_and_traversal() {
    let ro = MemoryFileSystem::with_read_only(true);
    assert!(!ro.is_writable("x").unwrap());
    assert_eq!(ro.create("x").err().unwrap().kind(), ErrorKind::PermissionDenied);
    assert_eq!(ro.stat("../x").unwrap_err().kind(), ErrorKind::PermissionDenied);
}
