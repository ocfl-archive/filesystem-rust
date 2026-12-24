# Architecture & Design of filesystem-rust

`filesystem-rust` provides a modular, thread-safe virtual filesystem abstraction modeled after [`ocfl-archive/filesystem`](https://github.com/ocfl-archive/filesystem) (Go) and [`filesystem-java`](../filesystem-java) (Java).

All paths inside a mounted backend are relative to that backend's root, use `/` separators, and reject leading `/`, `\`, `:`, and `..` traversal segments.

---

## Workspace Crate Architecture

```mermaid
flowchart TD
    subgraph Config ["Configuration Layer"]
        CFG["filesystem-config<br/><i>(TOML model, %VAR% expansion, VfsConfigLoader)</i>"]
    end

    subgraph Backends ["Backend & Decorator Layer"]
        MEM["filesystem-memory<br/><i>(In-memory BTreeMap store)</i>"]
        ZIP["filesystem-zipasfolder<br/><i>(.zip browsing decorator + #zip raw access)</i>"]
        WEB["filesystem-web<br/><i>(HTTP/HTTPS read-only via ureq)</i>"]
        S3["filesystem-s3<br/><i>(bucket/key layer over S3Operations)</i>"]
        SFTP["filesystem-sftp<br/><i>(remote layer over SftpOperations)</i>"]
    end

    subgraph Core ["filesystem-core (zero external dependencies)"]
        direction TB
        TRAITS["ReadOnlyFileSystem & WritableFileSystem<br/><i>(core traits + FileInfo)</i>"]
        LOCAL["LocalFileSystem<br/><i>(directory-confined OS backend)</i>"]
        VFS["VirtualFileSystem<br/><i>(vfs:/ & vfs:// mount router)</i>"]
        PATH["path helpers<br/><i>(validate_segments, normalize_relative, resolve_with_prefix)</i>"]
    end

    CFG --> Core
    CFG --> MEM
    CFG --> WEB
    CFG --> ZIP

    MEM --> Core
    ZIP --> Core
    WEB --> Core
    S3 --> Core
    SFTP --> Core

    classDef core fill:#2b4c7e,stroke:#4a90e2,stroke-width:2px,color:#ffffff;
    classDef backend fill:#2d6a4f,stroke:#52b788,stroke-width:2px,color:#ffffff;
    classDef config fill:#6c584c,stroke:#a98467,stroke-width:2px,color:#ffffff;

    class TRAITS,LOCAL,VFS,PATH core;
    class MEM,ZIP,WEB,S3,SFTP backend;
    class CFG config;
```

### Design Principles

- **Minimal dependencies:** `filesystem-core`, `filesystem-memory`, `filesystem-s3`, and `filesystem-sftp` have zero external runtime dependencies. External crates are introduced only where they add clear value (`zip`, `ureq`, `httpdate`, `percent-encoding`, `serde`, `toml`, `regex`).
- **Sync I/O & transport decoupling:** `S3Operations` and `SftpOperations` decouple backend path routing, prefix scoping, and read-only enforcement from concrete SDKs, async runtimes, and native C toolchains.
- **Shared `sub()` views:** Sub-filesystems share the parent's backing store or client handle (`Arc`) and never close resources owned by the parent when the sub-view is closed.

---

## Core Trait & Type Hierarchy

```mermaid
classDiagram
    class FileInfo {
        +String name
        +i64 size
        +bool directory
        +Option~SystemTime~ modified
        +is_dir() bool
    }

    class ReadOnlyFileSystem {
        <<trait>>
        +open(path) Box~dyn Read + Send~
        +read_dir(path) Vec~FileInfo~
        +stat(path) FileInfo
        +sub(path) Box~dyn ReadOnlyFileSystem~
        +read_file(path) Vec~u8~
        +is_empty(path) bool
        +as_writable() Option~&dyn WritableFileSystem~
        +local_full_path(path) Option~Result~PathBuf~~
        +close() Result~()~
    }

    class WritableFileSystem {
        <<trait>>
        +create(path) Box~dyn Write + Send~
        +append(path) Box~dyn Write + Send~
        +mkdir(path) Result~()~
        +rename(source, destination) Result~()~
        +remove(path) Result~()~
        +is_writable(path) Result~bool~
        +write_file(path, data) Result~u64~
        +sub_create(path) Box~dyn ReadOnlyFileSystem~
    }

    ReadOnlyFileSystem <|-- WritableFileSystem
    ReadOnlyFileSystem <|.. WebFileSystem
    WritableFileSystem <|.. LocalFileSystem
    WritableFileSystem <|.. MemoryFileSystem
    WritableFileSystem <|.. ZipAsFolderFileSystem
    WritableFileSystem <|.. S3FileSystem
    WritableFileSystem <|.. SftpFileSystem
    WritableFileSystem <|.. VirtualFileSystem

    ZipAsFolderFileSystem o--> ReadOnlyFileSystem : delegate
    VirtualFileSystem o--> ReadOnlyFileSystem : mounts
    S3FileSystem o--> S3Operations : ops
    SftpFileSystem o--> SftpOperations : operations
    ReadOnlyFileSystem ..> FileInfo : returns
```

Note that `VirtualFileSystem` and `ZipAsFolderFileSystem` always implement `WritableFileSystem` and return `Some(self)` from `as_writable()`, then enforce writability dynamically against the target mount or delegate (and reject writes inside `.zip` archives).

---

## `VirtualFileSystem` Routing & Cross-Backend Copy

`VirtualFileSystem` dispatches both `vfs:/<name>/<path>` and `vfs://<name>/<path>` URIs. After calling `add_local()`, native absolute and relative OS paths are also resolved against the mounted local root (`root` on Unix; lowercased drive letters such as `c` on Windows).

```mermaid
sequenceDiagram
    autonumber
    actor Caller
    participant VFS as VirtualFileSystem
    participant Src as Source Backend (e.g. WebFileSystem)
    participant Dst as Target Backend (e.g. LocalFileSystem)

    Caller->>VFS: copy("vfs:/web/doc.pdf", "vfs:/data/out/doc.pdf")
    VFS->>VFS: resolve(source) under Mutex
    VFS->>VFS: resolve(destination) under Mutex
    Note over VFS: Lock is released before backend I/O
    VFS->>VFS: require_writable(destination)
    VFS->>VFS: check same mount/path & local_full_path()
    VFS->>Src: open("doc.pdf")
    Src-->>VFS: Box<dyn Read + Send>
    VFS->>Dst: create("out/doc.pdf")
    Dst-->>VFS: Box<dyn Write + Send>
    VFS->>VFS: io::copy(&mut reader, &mut writer)
    VFS->>Dst: writer.flush()
    VFS-->>Caller: Ok(bytes_copied)
```

### Deduplicated Shutdown

`VirtualFileSystem::close()` marks the router closed, snapshots all mounted `Arc<dyn ReadOnlyFileSystem>` handles, and deduplicates them by pointer address (`Arc::as_ptr`) so a backend mounted under multiple names is closed only once. The first error encountered is returned after attempting to close all unique mounts.

---

## `ZipAsFolderFileSystem` Path Resolution

`ZipAsFolderFileSystem` wraps any `ReadOnlyFileSystem` (or `WritableFileSystem`) and presents `.zip` files as read-only directories while keeping raw archive access available via the `.zip#zip` suffix.

```mermaid
flowchart TD
    Start([Input relative path]) --> Validate["validate_segments(path)"]
    Validate --> Scan["Scan path segments left-to-right"]
    Scan --> IsRaw{"Segment ends with<br/>.zip#zip?"}

    IsRaw -- Yes --> LastSeg{"Is last segment?"}
    LastSeg -- No --> ErrChild["Error: PermissionDenied<br/>(no child paths under #zip)"]
    LastSeg -- Yes --> RawMode["Raw archive mode<br/>delegate.open/stat/remove(archive)"]

    IsRaw -- No --> IsZip{"Segment ends with<br/>.zip (case-insensitive)?"}
    IsZip -- No --> NextSeg["Continue scanning"]
    NextSeg --> More{"More segments?"}
    More -- Yes --> Scan
    More -- No --> Plain["Plain delegate path<br/>(pass-through)"]

    IsZip -- Yes --> IsDir{"delegate.stat(archive)<br/>is directory?"}
    IsDir -- Yes --> NextSeg
    IsDir -- No --> ArchiveMode["Archive mode<br/>entry = remaining segments"]

    ArchiveMode --> HasEntry{"entry empty?"}
    HasEntry -- Yes --> ArchiveRoot["ZIP root (stat -> directory=true,<br/>read_dir -> top-level entries)"]
    HasEntry -- No --> Inside["Inside ZIP (read-only)<br/>safe_entry_name() ZIP-Slip check"]
```

### ZIP-Slip Protection

Every archive entry name is validated by `safe_entry_name()` before indexing or reading:
- Rejects leading `/`, any `\`, and any `:`.
- Rejects empty segments, `.`, and `..`.
- Synthesizes missing parent directory entries with `modified = None`.
- Rejects `sub()` calls rooted at or inside a `.zip` archive with `ErrorKind::Unsupported`.
- Verifies the `PK` magic bytes (`0x03 0x04` or `0x05 0x06`) before parsing with `zip::ZipArchive`.

---

## `WebFileSystem` Metadata & Request Flow

`WebFileSystem` builds URLs by percent-encoding each segment while preserving literal `?` and `%26`, and supports the `%%PATH%%` placeholder in `base_uri`.

```mermaid
flowchart TD
    Stat(["stat(path)"]) --> Resolve["resolve_with_prefix + build_url"]
    Resolve --> Head["HTTP HEAD with custom headers<br/>(default User-Agent: vfs/webFS)"]
    Head --> Check405{"Status == 405?"}
    Check405 -- Yes --> Get["Fallback: HTTP GET"]
    Check405 -- No --> CheckStatus["check_status()"]
    Get --> CheckStatus
    CheckStatus -- "404" --> ErrNF["ErrorKind::NotFound"]
    CheckStatus -- "401 / 403" --> ErrPD["ErrorKind::PermissionDenied"]
    CheckStatus -- "non-2xx" --> ErrOther["ErrorKind::Other"]
    CheckStatus -- "2xx" --> Parse["Parse Content-Length (default -1)<br/>& Last-Modified (default UNIX_EPOCH)"]
    Parse --> Out(["Return FileInfo (directory = false)"])
```

- `read_dir()` is not supported for HTTP backends and returns `ErrorKind::Unsupported`.
- Setting `tls_insecure_skip_verify = true` requires enabling the optional `tls` Cargo feature (`ureq/rustls`); without it, `WebFileSystem::with_options()` returns `ErrorKind::Unsupported`.

---

## Security & Thread-Safety Notes

| Component | Behavior |
| --- | --- |
| `path::validate_segments` | Rejects leading `/`, `\`, `:`, and `..` segments across all backends. |
| `LocalFileSystem` | Canonicalizes root and checks symlink targets on each path segment. **Note:** checks and subsequent OS I/O are not atomic (TOCTOU). |
| `VirtualFileSystem` | Synchronizes mount table operations with a `Mutex`; performs backend I/O outside the lock. |
| `MemoryFileSystem` | Synchronizes the `BTreeMap` store with a `Mutex`; `open()` returns a cloned snapshot `Cursor<Vec<u8>>`, and `MemoryWriter` commits on `flush()` or `drop()`. |
| `S3FileSystem` | Maps `bucket/key` paths relative to `base_prefix`; `S3Writer` buffers uploads in memory and commits on `flush()` or `drop()`. |
| `SftpFileSystem` | Delegates operations to `SftpOperations` with normalized `base_dir` prefixing; `sub_sftp()` sets `close_operations = false`. |
