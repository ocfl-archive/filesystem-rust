# Comparison: Go, Java, and Rust Implementations

`filesystem-rust` mirrors the module layout of [`filesystem-java`](../filesystem-java) and the semantics of [`ocfl-archive/filesystem`](https://github.com/ocfl-archive/filesystem) (Go).

---

## Module Mapping

| Go (`ocfl-archive/filesystem`) | Java (`filesystem-java`) | Rust (`filesystem-rust`) | Status in Rust |
| --- | --- | --- | --- |
| `io/fs`, `pkg/writefs`, `pkg/osfsrw`, `pkg/vfsrw` | `filesystem-core` | `filesystem-core` | Complete (zero external deps) |
| *(test / memory helpers)* | `filesystem-memory` | `filesystem-memory` | Complete (zero external deps) |
| `pkg/zipasfolder` | `filesystem-zipasfolder` | `filesystem-zipasfolder` | Complete (`zip` crate, read-only inside archives) |
| `pkg/webFS` | `filesystem-web` | `filesystem-web` | Complete (`ureq`, `httpdate`, `percent-encoding`, optional `tls` feature) |
| `pkg/s3fsrw` | `filesystem-s3` | `filesystem-s3` | Core `bucket/key` layer over `S3Operations` trait; no bundled live SDK |
| `pkg/sftpfsrw` | `filesystem-sftp` | `filesystem-sftp` | Core path/prefix layer over `SftpOperations` trait; no bundled SSH client |
| `pkg/vfsrw/config.go` | `filesystem-config` | `filesystem-config` | Parses all sections; instantiates `os`, `memory`/`mem`, `web` (+ optional ZIP wrapper) |
| — | `filesystem-nio` | *(omitted)* | JDK NIO.2 (`java.nio.file.FileSystem`) specific |
| `pkg/remote`, `pkg/minikvstore`, `pkg/afero` | *(omitted)* | *(omitted)* | `VfsConfigLoader` returns `ErrorKind::Unsupported` |

---

## API Equivalents

| Concept | Go | Java | Rust |
| --- | --- | --- | --- |
| Entry metadata | `io/fs.FileInfo` | `FileInfo` | `filesystem_core::FileInfo` |
| Read-only interface | `io/fs.FS` (+ `ReadDirFS`, `ReadFileFS`, `StatFS`, `SubFS`) | `ReadOnlyFileSystem` | `filesystem_core::ReadOnlyFileSystem` |
| Writable interface | `writefs.FullFS` | `WritableFileSystem` | `filesystem_core::WritableFileSystem` |
| Local backend | `osfsrw` | `LocalFileSystem` | `filesystem_core::LocalFileSystem` |
| Mount router | `vfsrw.VFS` | `VirtualFileSystem` | `filesystem_core::VirtualFileSystem` |
| In-memory backend | — | `MemoryFileSystem` | `filesystem_memory::MemoryFileSystem` |
| ZIP decorator | `zipasfolder` | `ZipAsFolderFileSystem` | `filesystem_zipasfolder::ZipAsFolderFileSystem` |
| HTTP backend | `webFS` | `WebFileSystem` | `filesystem_web::WebFileSystem` |
| S3 backend | `s3fsrw` | `S3FileSystem` | `filesystem_s3::S3FileSystem` + `S3Operations` |
| SFTP backend | `sftpfsrw` | `SftpFileSystem` | `filesystem_sftp::SftpFileSystem` + `SftpOperations` |
| Config loader | `vfsrw.NewFS` / TOML | `VfsConfigLoader` | `filesystem_config::VfsConfigLoader` |

---

## Dependency Strategy

```mermaid
flowchart LR
    subgraph ZeroDeps ["Zero External Dependencies"]
        direction TB
        C["filesystem-core"]
        M["filesystem-memory"]
        S3["filesystem-s3"]
        SF["filesystem-sftp"]
    end

    subgraph FocusedDeps ["Targeted, Actively Maintained Crates"]
        direction TB
        Z["filesystem-zipasfolder<br/>-> zip"]
        W["filesystem-web<br/>-> ureq, httpdate, percent-encoding<br/>(optional feature: tls -> ureq/rustls)"]
        CFG["filesystem-config<br/>-> serde, toml, regex"]
    end
```

External crates are used selectively where they solve non-trivial formats or protocols (ZIP archives, HTTP/TLS, TOML parsing, and regex-based `%VAR%` expansion), keeping the core traits and local/memory/S3/SFTP layers dependency-free and fast to compile.
