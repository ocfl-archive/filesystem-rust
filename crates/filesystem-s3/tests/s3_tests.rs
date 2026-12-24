// Copyright 2026 University Library Basel
// Licensed under the Apache License, Version 2.0

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, ErrorKind, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use filesystem_core::{FileInfo, ReadOnlyFileSystem, WritableFileSystem};
use filesystem_s3::{S3FileSystem, S3Operations};

#[derive(Default)]
struct MockS3 {
    buckets: Mutex<BTreeMap<String, BTreeMap<String, Vec<u8>>>>,
    closed: AtomicBool,
}

impl S3Operations for MockS3 {
    fn list_buckets(&self) -> std::io::Result<Vec<String>> {
        Ok(self.buckets.lock().unwrap().keys().cloned().collect())
    }
    fn create_bucket(&self, bucket: &str) -> std::io::Result<()> {
        self.buckets.lock().unwrap().entry(bucket.to_owned()).or_default();
        Ok(())
    }
    fn delete_bucket(&self, bucket: &str) -> std::io::Result<()> {
        self.buckets.lock().unwrap().remove(bucket);
        Ok(())
    }
    fn get_object(&self, bucket: &str, key: &str) -> std::io::Result<Box<dyn Read + Send>> {
        let guard = self.buckets.lock().unwrap();
        let data = guard
            .get(bucket)
            .and_then(|b| b.get(key))
            .cloned()
            .ok_or_else(|| std::io::Error::new(ErrorKind::NotFound, key))?;
        Ok(Box::new(Cursor::new(data)))
    }
    fn put_object(&self, bucket: &str, key: &str, data: &[u8]) -> std::io::Result<()> {
        let mut guard = self.buckets.lock().unwrap();
        let b = guard
            .get_mut(bucket)
            .ok_or_else(|| std::io::Error::new(ErrorKind::NotFound, bucket))?;
        b.insert(key.to_owned(), data.to_vec());
        Ok(())
    }
    fn copy_object(
        &self,
        src_bucket: &str,
        src_key: &str,
        dst_bucket: &str,
        dst_key: &str,
    ) -> std::io::Result<()> {
        let mut guard = self.buckets.lock().unwrap();
        let data = guard
            .get(src_bucket)
            .and_then(|b| b.get(src_key))
            .cloned()
            .ok_or_else(|| std::io::Error::new(ErrorKind::NotFound, src_key))?;
        let dst = guard
            .get_mut(dst_bucket)
            .ok_or_else(|| std::io::Error::new(ErrorKind::NotFound, dst_bucket))?;
        dst.insert(dst_key.to_owned(), data);
        Ok(())
    }
    fn delete_object(&self, bucket: &str, key: &str) -> std::io::Result<()> {
        if let Some(b) = self.buckets.lock().unwrap().get_mut(bucket) {
            b.remove(key);
        }
        Ok(())
    }
    fn head_object(&self, bucket: &str, key: &str) -> std::io::Result<Option<FileInfo>> {
        let guard = self.buckets.lock().unwrap();
        Ok(guard.get(bucket).and_then(|b| b.get(key)).map(|data| {
            let name = key.rsplit('/').next().unwrap_or(key);
            FileInfo::new(name, data.len() as i64, false, Some(SystemTime::UNIX_EPOCH))
        }))
    }
    fn list_objects(&self, bucket: &str, prefix: &str) -> std::io::Result<Vec<FileInfo>> {
        let guard = self.buckets.lock().unwrap();
        let b = guard
            .get(bucket)
            .ok_or_else(|| std::io::Error::new(ErrorKind::NotFound, bucket))?;
        let mut dirs = BTreeSet::new();
        let mut out = Vec::new();
        for (k, v) in b {
            let Some(rest) = k.strip_prefix(prefix) else {
                continue;
            };
            if let Some(idx) = rest.find('/') {
                dirs.insert(rest[..idx].to_owned());
            } else {
                out.push(FileInfo::new(rest, v.len() as i64, false, Some(SystemTime::UNIX_EPOCH)));
            }
        }
        for d in dirs {
            out.push(FileInfo::new(d, 0, true, Some(SystemTime::UNIX_EPOCH)));
        }
        Ok(out)
    }
    fn close(&self) -> std::io::Result<()> {
        self.closed.store(true, Ordering::SeqCst);
        Ok(())
    }
}

#[test]
fn s3_bucket_object_sub_and_close() {
    let mock = Arc::new(MockS3::default());
    let fs = S3FileSystem::from_shared(Arc::clone(&mock) as Arc<dyn S3Operations>, "", false, true).unwrap();

    fs.mkdir("my-bucket").unwrap();
    fs.write_file("my-bucket/dir/hello.txt", b"s3").unwrap();
    {
        let mut w = fs.append("my-bucket/dir/hello.txt").unwrap();
        w.write_all(b"-data").unwrap();
    }
    assert_eq!(fs.read_file("my-bucket/dir/hello.txt").unwrap(), b"s3-data");

    let buckets = fs.read_dir("").unwrap();
    assert_eq!(buckets.len(), 1);
    assert_eq!(buckets[0].name, "my-bucket");

    let dir_stat = fs.stat("my-bucket/dir").unwrap();
    assert!(dir_stat.directory);

    let sub = fs.sub("my-bucket/dir").unwrap();
    assert_eq!(sub.read_file("hello.txt").unwrap(), b"s3-data");
    sub.close().unwrap();
    assert!(!mock.closed.load(Ordering::SeqCst));

    fs.rename("my-bucket/dir/hello.txt", "my-bucket/dir/moved.txt").unwrap();
    assert!(fs.stat("my-bucket/dir/hello.txt").is_err());
    assert_eq!(fs.read_file("my-bucket/dir/moved.txt").unwrap(), b"s3-data");

    fs.remove("my-bucket/dir/moved.txt").unwrap();
    fs.remove("my-bucket").unwrap();
    fs.close().unwrap();
    assert!(mock.closed.load(Ordering::SeqCst));
}
