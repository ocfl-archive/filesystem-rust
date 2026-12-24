# filesystem-rust

Rust virtual filesystem library modeled after [`ocfl-archive/filesystem`](https://github.com/ocfl-archive/filesystem)
and structured analogously to [`gocfl-rust`](../gocfl-rust) and [`filesystem-java`](../filesystem-java).

`VirtualFileSystem` unifies named storage backends behind a single URI-like namespace using
`vfs:/<name>/<path>` (the double-slash form `vfs://<name>/<path>` is also accepted).

```mermaid
flowchart LR
    Caller["Application"] --> VFS["VirtualFileSystem<br/>(vfs:/ & vfs://)"]
    CFG["filesystem-config<br/>(TOML + %VAR%)"] -.builds.-> VFS
    VFS --> Local["LocalFileSystem"]
    VFS --> Memory["MemoryFileSystem"]
    VFS --> Web["WebFileSystem"]
    VFS --> Zip["ZipAsFolderFileSystem"]
    Zip --> Local
    VFS --> S3["S3FileSystem<br/>(S3Operations)"]
    VFS --> SFTP["SftpFileSystem<br/>(SftpOperations)"]
```

## Documentation

- [Architecture & Design](docs/architecture.md) — Crate dependencies, trait hierarchy, `VirtualFileSystem` routing, `ZipAsFolderFileSystem` resolution, and `WebFileSystem` request flow (with Mermaid diagrams).
- [Configuration Guide](docs/configuration.md) — Go-compatible `vfsrw` TOML schema, `%VAR%` expansion, and `VfsConfigLoader` behavior.
- [Go / Java / Rust Comparison](docs/comparison.md) — Module mapping, API equivalents, and dependency strategy.

## Workspace Crates

The workspace mirrors the module layout of `filesystem-java` (omitting `filesystem-nio`, which is specific to JDK NIO.2 `java.nio.file.FileSystem`):

| Crate | Description | External Dependencies |
| --- | --- | --- |
| `filesystem-core` | `FileInfo`, `ReadOnlyFileSystem`, `WritableFileSystem`, `LocalFileSystem`, `VirtualFileSystem`, and `path` helpers | *(none)* |
| `filesystem-memory` | Thread-safe in-memory backend with shared `sub()` views | *(none)* |
| `filesystem-zipasfolder` | Read-only `.zip` browsing decorator with `#zip` raw archive access and ZIP-Slip protection | `zip` |
| `filesystem-web` | Read-only HTTP/HTTPS backend (`HEAD` with `405 -> GET` fallback, `%%PATH%%`, custom headers, optional `tls` feature) | `ureq`, `httpdate`, `percent-encoding` |
| `filesystem-s3` | `bucket/key` S3 backend layer over `S3Operations` | *(none)* |
| `filesystem-sftp` | SFTP backend layer over `SftpOperations` | *(none)* |
| `filesystem-config` | Go-compatible `vfsrw` TOML configuration model & loader with `%VAR%` expansion | `serde`, `toml`, `regex` |

## Current Scope Notes

- `filesystem-s3` and `filesystem-sftp` implement the full path/bucket/prefix, read-only, buffered-write, and shared `sub()` semantics via the `S3Operations` / `SftpOperations` traits. Live S3/SSH transport adapters can be plugged in without tying the workspace to async runtimes or native C toolchains.
- `VfsConfigLoader` constructs `os`, `memory`/`mem`, and `web` mounts (with optional `ZipAsFolderFileSystem` wrapping) and returns `ErrorKind::Unsupported` for `s3`, `sftp`, and unported Go backends (`remote`, `minikvstore`, `afero`).
- HTTPS/TLS verification override in `filesystem-web` is gated behind the optional `tls` feature (`ureq/rustls`).

## Quick Start

```bash
cargo test --workspace
```

```rust
use filesystem_core::{LocalFileSystem, ReadOnlyFileSystem, VirtualFileSystem, WritableFileSystem};

let vfs = VirtualFileSystem::new();
vfs.add_file_system("data", LocalFileSystem::new("/existing/data")?)?;
vfs.add_file_system("backup", LocalFileSystem::new("/existing/backup")?)?;

vfs.write_file("vfs:/data/reports/example.txt", b"Hello")?;
let bytes = vfs.read_file("vfs://data/reports/example.txt")?;
vfs.copy("vfs:/data/reports/example.txt", "vfs:/backup/example.txt")?;
```

## License & Attribution

Licensed under the [Apache License, Version 2.0](LICENSE). See [NOTICE](NOTICE) for copyright and attribution details.
