// Copyright 2026 University Library Basel
// Licensed under the Apache License, Version 2.0

use std::io::{Cursor, ErrorKind, Write};

use filesystem_core::{ReadOnlyFileSystem, WritableFileSystem};
use filesystem_memory::MemoryFileSystem;
use filesystem_zipasfolder::ZipAsFolderFileSystem;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

fn build_sample_zip() -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default();
        writer.start_file("hello.txt", opts).unwrap();
        writer.write_all(b"Hello ZIP").unwrap();
        writer.start_file("dir/sub/note.txt", opts).unwrap();
        writer.write_all(b"Nested").unwrap();
        // ZIP Slip entry that must be filtered out
        writer.start_file("../evil.txt", opts).unwrap();
        writer.write_all(b"bad").unwrap();
        writer.finish().unwrap();
    }
    buf.into_inner()
}

#[test]
fn zipasfolder_browsing_raw_and_security() {
    let mem = MemoryFileSystem::new();
    let zip_bytes = build_sample_zip();
    mem.write_file("archive.zip", &zip_bytes).unwrap();
    mem.mkdir("real.zip").unwrap();
    mem.write_file("real.zip/inside.txt", b"normal dir").unwrap();

    let fs = ZipAsFolderFileSystem::new(mem);

    // .zip file is listed as directory
    let root = fs.read_dir("").unwrap();
    let arch = root.iter().find(|e| e.name == "archive.zip").unwrap();
    assert!(arch.directory);

    // Real directory named *.zip behaves normally
    assert_eq!(fs.read_file("real.zip/inside.txt").unwrap(), b"normal dir");

    // Browse inside archive
    let arch_root = fs.read_dir("archive.zip").unwrap();
    let names: Vec<&str> = arch_root.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["dir", "hello.txt"]);

    // Synthesized parent dir has modified = None
    let dir_info = fs.stat("archive.zip/dir").unwrap();
    assert!(dir_info.directory);
    assert!(dir_info.modified.is_none());

    assert_eq!(fs.read_file("archive.zip/hello.txt").unwrap(), b"Hello ZIP");
    assert_eq!(fs.read_file("archive.zip/dir/sub/note.txt").unwrap(), b"Nested");

    // ZIP Slip entry is hidden/inaccessible
    assert_eq!(
        fs.read_file("archive.zip/../evil.txt").unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );

    // Raw archive access via #zip
    let raw = fs.read_file("archive.zip#zip").unwrap();
    assert_eq!(raw, zip_bytes);
    assert_eq!(
        fs.stat("archive.zip#zip/hello.txt").unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );

    // Writes inside archive are denied
    assert!(!fs.is_writable("archive.zip/hello.txt").unwrap());
    assert!(fs.is_writable("plain.txt").unwrap());
    assert_eq!(
        fs.create("archive.zip/new.txt").err().unwrap().kind(),
        ErrorKind::PermissionDenied
    );

    // sub() inside archive is unsupported
    assert_eq!(
        fs.sub("archive.zip/dir").err().unwrap().kind(),
        ErrorKind::Unsupported
    );

    // sub() outside archive works
    let sub = fs.sub("real.zip").unwrap();
    assert_eq!(sub.read_file("inside.txt").unwrap(), b"normal dir");
}
