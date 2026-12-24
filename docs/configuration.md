# Configuration Guide (`filesystem-config`)

`filesystem-config` implements a Go-compatible `vfsrw` TOML configuration model and loader matching `pkg/vfsrw/config.go` in [`ocfl-archive/filesystem`](https://github.com/ocfl-archive/filesystem) and `filesystem-config` in [`filesystem-java`](../filesystem-java).

---

## Loading & Initialization Flow

```mermaid
flowchart TD
    Start(["TOML file or string"]) --> Load{"Section specified?"}
    Load -- No --> LoadRoot["VfsConfigLoader::load_file / load_str"]
    Load -- Yes --> LoadSec["VfsConfigLoader::load_file_section / load_str_section<br/>(dotted path, e.g. 'vfs')"]
    LoadRoot --> Map["BTreeMap<String, VfsConfigEntry>"]
    LoadSec --> Map
    Map --> Loop["For each (map_key, entry)"]
    Loop --> Name["effective_name(map_key)<br/>(explicit name or map key)"]
    Name --> Type{"type (lowercased)"}

    Type -- "'os'" --> EnvOS["resolve_env(os.basedir)"] --> OS["LocalFileSystem"]
    Type -- "'memory' | 'mem'" --> Mem["MemoryFileSystem"]
    Type -- "'web'" --> EnvWeb["resolve_env(web.baseuri & headers)"] --> Web["WebFileSystem"]
    Type -- "'s3' | 'sftp' | other" --> Err["ErrorKind::Unsupported"]

    OS --> ZipCheck{"is_zip_as_folder_enabled()?"}
    Mem --> ZipCheck
    Web --> ZipCheck

    ZipCheck -- Yes --> Wrap["Wrap in ZipAsFolderFileSystem<br/>(effective_zip_read_only())"]
    ZipCheck -- No --> Mount["vfs.add_shared_file_system(name, backend)"]
    Wrap --> Mount

    Mount --> Ok{"All entries succeeded?"}
    Ok -- Yes --> Done(["Return VirtualFileSystem"])
    Err --> Rollback["vfs.close() already-mounted backends"]
    Rollback --> Fail(["Return io::Error"])
```

---

## Example TOML Configuration

Top-level tables represent named mounts (or nested under a dotted section such as `[vfs.<mount>]` when loaded with `load_file_section` / `load_str_section`):

```toml
[data]
type = "os"
readonly = false

[data.os]
basedir = "%DATA_ROOT%/archive"
zipasfoldercache = 32

[scratch]
type = "memory"

[remote_docs]
name = "docs"
type = "web"

[remote_docs.web]
baseuri = "https://example.org/files/%%PATH%%"
tls_insecure_skip_verify = false

[remote_docs.web.header]
Authorization = ["Bearer %DOCS_TOKEN%"]

[remote_docs.zipasfolder]
enabled = true
cachesize = 16
readonly = true
```

---

## Environment Variable Expansion (`%VAR%`)

`resolve_env(value, lookup)` expands Go-style `config.EnvString` placeholders matching `%([A-Za-z_][A-Za-z0-9_]*)%`:

- Resolved placeholders are replaced with the value returned by `lookup(key)`.
- Unset placeholders are left unchanged (e.g. `%MISSING%` remains `%MISSING%`).
- `resolve_env_system(value)` uses `std::env::var`.
- `VfsConfigLoader::create_virtual_file_system` uses process environment variables; `create_virtual_file_system_with_env` accepts a custom lookup closure for testing or secret stores.

---

## Configuration Schema Reference

### `VfsConfigEntry`

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `name` | `Option<String>` | `None` | Explicit mount name; falls back to the TOML table key when blank or omitted. |
| `type` | `Option<String>` | `None` | Backend type (`os`, `memory`/`mem`, `web`, `s3`, `sftp`). Case-insensitive. |
| `readonly` | `bool` | `false` | Forces read-only mode on the backend and any ZIP wrapper. |
| `zipasfolder` | `Option<ZipAsFolderConfig>` | `None` | Explicit ZIP-as-folder wrapper configuration. |
| `os` | `Option<OsConfig>` | `None` | Local OS backend settings. |
| `s3` | `Option<S3Config>` | `None` | S3/MinIO configuration (parsed; loader returns `Unsupported`). |
| `sftp` | `Option<SftpConfig>` | `None` | SFTP configuration (parsed; loader returns `Unsupported`). |
| `web` | `Option<WebConfig>` | `None` | HTTP/HTTPS backend settings. |

### `ZipAsFolderConfig` & `AesConfig`

`is_zip_as_folder_enabled()` returns `true` when:
- `[<entry>.zipasfolder]` is present with `enabled = true` and `cachesize > 0`, **or**
- `[<entry>.os].zipasfoldercache > 0`, `[<entry>.s3].zipasfoldercache > 0`, or `[<entry>.sftp].zipasfoldercache > 0` (when no explicit `zipasfolder` block is present).

`effective_zip_read_only()` returns `entry.readonly || zipasfolder.readonly`.

| Struct | Fields |
| --- | --- |
| `ZipAsFolderConfig` | `enabled`, `digests`, `cachesize`, `timeout`, `compress`, `readonly`, `aes` |
| `AesConfig` | `enable`, `keepassfile`, `keepassentry`, `keepasskey`, `iv` |

### Backend Sections

| Struct | Supported by Loader | Fields |
| --- | --- | --- |
| `OsConfig` | Yes | `basedir` (`%VAR%`-expanded), `zipasfoldercache` |
| `WebConfig` | Yes | `baseuri` (`%VAR%`-expanded, supports `%%PATH%%`), `header` (`BTreeMap<String, Vec<String>>`, `%VAR%`-expanded), `tls_insecure_skip_verify` (requires `filesystem-web/tls` feature) |
| `S3Config` | Parsed only (`Unsupported`) | `accesskeyid`, `secretaccesskey`, `endpoint`, `region`, `usessl`, `debug`, `capem`, `baseurl`, `dnsnetwork`, `dnsaddress`, `zipasfoldercache` |
| `SftpConfig` | Parsed only (`Unsupported`) | `address`, `knownhosts`, `basedir`, `sessions`, `user`, `password`, `privatekey`, `zipasfoldercache` |
