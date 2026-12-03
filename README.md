# Ryzom services in Rust

This workspace ports parts of the Ryzom admin, backup, logger, mail and forum, and shard unifier services to Rust. The Windows executables use the existing NeL runtime and generated protocols through C++ adapters. The `AdminService` and `AdminExecutorService` factories use the Rust code in this workspace. The `AdminExecutorServiceClient` factory comes from the original C++ library.

| Directory | Contents |
| --- | --- |
| `nel/` | Shared Rust/C++ byte types and Rust codecs for NeL frames, messages, and binary fields |
| `common/` | Shared legacy state parsing, atomic file replacement, and filesystem link detection |
| `common/mysql/` | Rust MySQL connections, TLS policy, and buffered and streamed SQL results |
| `server/ryzom_admin_service/src/` | Service names, shard orders, executor reports, command routing and timeouts, and high-resolution graph history |
| `server/ryzom_admin_service/native/` | NeL service entry, coordinator factory, callback and gateway adapters, and RRD tool launch |
| `server/admin_executor_service/src/` | Executor supervision, restart backoff, runner counters, shard shutdown timing, and `aes_state.txt` |
| `server/admin_executor_service/native/` | Executor factory, NeL proxies and command handlers, runner file I/O, and host process actions |
| `server/ryzom_admin_service/tests/` | Loopback comparison against the existing C++ executable using an isolated config and dummy executor service |
| `server/backup_service/src/` | Backup file operations, replacement retries, read mode, peer heartbeat timing, and file-class lookup |
| `server/backup_service/native/` | NeL service entry, request queue, message serialization, and peer networking |
| `server/logger_service/src/` | Compact `.binlog` encoding and atomic file publication |
| `server/logger_service/native/` | Logger module, NeL messaging, rotation scheduling, and access to the existing LQL engine |
| `server/mail_forum_service/src/` | Mail and forum sessions, mailbox archives and renames, and incoming-mail polling |
| `server/mail_forum_service/native/` | NeL service entry, message and command handlers, and startup for the native shard statistics and Hall of Fame code |
| `server/shard_unifier_service/src/` | Shard access rules, mainland selection, and cross-shard tell routing |
| `server/shard_unifier_service/native/` | Adapters for the session manager access rules, ChatUnifierServer, and the shared C++ database interface |

## Build on Windows

Use the x64 MSVC Rust toolchain, CMake, and the same Visual Studio toolset that built the existing Ryzom libraries. The bridge expects the static NeL and Ryzom libraries and vcpkg import libraries in the quickstart layout. From this directory, the defaults locate the C++ checkout in `../code` and its build in `../build_win32`.

```powershell
cargo fetch --locked --target x86_64-pc-windows-msvc
cargo test --workspace --locked --offline
cmake -S . -B build -G "Visual Studio 18 2026" -A x64
cmake --build build --config Debug
```

The executable is `build/Debug/ryzom_admin_service.exe`. Run it from the intended shard configuration directory with the corresponding Ryzom runtime DLL directory on `PATH`. The original config files, startup commands, and service naming arguments still apply. Use `-D RYZOM_SOURCE_DIR=...` and `-D RYZOM_BUILD_DIR=...` for a different source or build layout. To link prebuilt Release libraries, configure with `-D RYZOM_NATIVE_CONFIG=Release` and build with `--config Release`.

The quickstart runs its executor configuration through this executable with `--fulladminname=admin_executor_service --shortadminname=AES`. Its configuration creates an `AdminExecutorService` module, which the build now supplies. The separate legacy NeLNS program under `code/nelns/admin_executor_service` is a different target.

Run the comparison from PowerShell 7 using the existing Debug executable as the reference.

```powershell
./server/ryzom_admin_service/tests/smoke.ps1 -Executable ./build/Debug/ryzom_admin_service.exe -NativeBin ../build_win32/bin/Debug -ReferenceExecutable ../build_win32/bin/Debug/ryzom_admin_service.exe
```

The smoke test checks shard-order queries and writes, executor status, routed and unknown-alias command replies, and an empty graph query. It also simulates a runner using files to compare launch and stop requests, runner counters, and persisted executor orders. Rust unit tests also cover restart backoff and the shard shutdown countdown.

## Behavior differences

- Shard order and high-resolution graph files are replaced atomically. Legacy state files are read in their existing formats. Invalid graph file names are rejected and corrupt high-resolution graph files are logged before that series starts again.
- Web requests are cancelled when their sockets close. Only the executor selected for a command can complete it.
- The high-resolution graph count and sample maximum use the actual ring bounds and values, including wraparound and all-negative samples. The diagnostic `dump` command displays each service as a tab-separated status row.
- The executor replaces `aes_state.txt` atomically, treats duplicate countdown checks in one second as one warning, and caps restart delay before arithmetic overflow.

## Backup service

The default CMake build also produces `build/Debug/ryzom_backup_service.exe`, using the existing native backup service libraries and startup config. Set `-D RYZOM_BUILD_BACKUP_SERVICE=OFF` to skip this executable.

The quickstart’s `bms_master` entry launches the same `ryzom_backup_service.exe`, with reads enabled by `BSReadState = 1`. Its standard service, synchronous-read, and web ports are 43990, 43950, and 43970. The Rust-backed executable accepts the existing backup service configuration.

Rust handles the queued file operations, the read-mode state, heartbeat timing for a configured follower, and exact and wildcard file-class queries. File-class results preserve class order and sort newest first within each class. Tied entries retain input order for exact queries and filename order for wildcard queries. NeL messaging, queue ordering and stall notifications, and web restore still use C++.

The default staged-write mode flushes the replacement before rename. On a replacement error, the request stays at the head of the queue and retries after 100, 200, 400, 800, then 1600 ms. `UseTempFile=0` keeps in-place writes. If a backup is requested for an in-place write, it captures the original bytes before writing. File operations refuse existing symlinks, Windows reparse points, and reserved device names below the configured save root.

```powershell
./server/backup_service/tests/smoke.ps1 -Executable ./build/Debug/ryzom_backup_service.exe -NativeBin ../build_win32/bin/Debug -SheetId ../code/ryzom/tools/server/sabrina_test/sheet_id.bin -ReferenceExecutable ../build_win32/bin/Debug/ryzom_backup_service.exe
```

The smoke test checks saves, appends, empty saves, synchronous and asynchronous loads, and deletes with and without an archive. It also checks file-class results, master ping replies, and a follower enabling reads after the test master disconnects. It uses disposable save roots and loopback ports. Rust unit tests cover write backups, filename normalization, Windows sharing violations, in-place mode, read-mode transitions, heartbeat timing, and wildcard matching.

## Logger service

The quickstart’s `lgs_unifier_01` and `lgs_unifier_02` entries both start `ryzom_logger_service.exe`. The Rust-backed executable is `build/Debug/ryzom_logger_service.exe`. It accepts the existing `logger_service.cfg` and uses the existing `LoggerService` module name. Set `-D RYZOM_BUILD_LOGGER_SERVICE=OFF` to skip this executable.

Rust writes the compact parameter tables and event indexes for minute checkpoints, hourly archives, and the `saveLogs` command. It preserves the binary format and local-time archive filenames. Hourly rotation clears the buffered logs and removes this module’s checkpoints only after the archive commits. NeL IPC, LQL queries, and startup recovery of old checkpoints still run in C++.

```powershell
./server/logger_service/tests/smoke.ps1 -Executable ./build/Debug/ryzom_logger_service.exe -NativeBin ../build_win32/bin/Debug -SheetId ../code/ryzom/tools/server/sabrina_test/sheet_id.bin -ReferenceExecutable ../build_win32/bin/Debug/ryzom_logger_service.exe
```

The logger smoke test runs the built-in synthetic log generator in isolated directories. It compares the Rust and C++ archives after normalizing the fixture timestamps, then reads the Rust archive with the original logger. Rust unit tests cover typed parameter encodings, context markers, and file naming.

## Mail and forum service

The quickstart’s `mfs` entry starts `ryzom_mail_forum_service.exe`. The Rust-backed executable is `build/Debug/ryzom_mail_forum_service.exe`. It accepts `mail_forum_service.cfg` and uses the existing `MFS` service name and port 43980. Set `-D RYZOM_BUILD_MAIL_FORUM_SERVICE=OFF` to skip this executable.

Rust writes session cookies atomically, claims unread-mail markers, and polls the incoming spool every ten seconds. It moves user and guild mailboxes into numbered archives and keeps existing destination files when a rename encounters conflicts. Names use the PHP web path encoding. Close, rename, and removal requests for an absent mailbox leave the filesystem alone. NeL messaging, shard statistics, and the Hall of Fame generator still use C++.

Run the loopback smoke test from PowerShell 7. To compare with C++, pass `-ReferenceExecutable` pointing to an executable built from the current mail and forum service source.

```powershell
./server/mail_forum_service/tests/smoke.ps1 -Executable ./build/Debug/ryzom_mail_forum_service.exe -NativeBin ../build_win32/bin/Debug
```

The test checks session files, both mail notification payloads, mailbox rename collisions, user and guild archives, and incomplete spool files in an isolated web root. Completed spool entries over 4096 bytes are logged and left on disk.

## Shard unifier service

The quickstart’s `su` entry starts `ryzom_shard_unifier_service.exe`. The Rust-backed executable is `build/Debug/ryzom_shard_unifier_service.exe`, alongside its libxml2 and zlib runtime DLLs. It accepts `shard_unifier_service.cfg` and uses the existing `SU` service name and port 43505. Set `-D RYZOM_BUILD_SHARD_UNIFIER_SERVICE=OFF` to skip this executable.

Rust combines domain-wide and shard-specific permission rows and chooses a mainland from eligible shards. A valid forced mainland takes precedence over the last-played mainland, then over the first eligible mainland with the lowest load. Rust also tracks the chat client for each shard and selects the destination for cross-shard tells. NeL messaging, character synchronization, entity location, login, ring session management, and mail forwarding still run in C++.

The Rust `mysql` driver handles database connections, single-statement queries, and results for the existing C++ SQL wrapper. The Shard Unifier no longer imports the MariaDB client DLL. Keep the existing `ring_db` and `nel_db` settings. Loopback uses plain TCP for the quickstart. Remote hosts require TLS with certificate verification. Set `MSWRequireLocalTLS = 1;` to require TLS on loopback too.

```powershell
./server/shard_unifier_service/tests/smoke.ps1 -Executable ./build/Debug/ryzom_shard_unifier_service.exe -NativeBin ../build_win32/bin/Debug -ReferenceExecutable ../build_win32/bin/Debug/ryzom_shard_unifier_service.exe
```

The smoke test checks startup and module registration with an isolated configuration and no database connections. The upstream shard access tests can run against the native and Rust-backed implementations of the same access interface. A Rust unit test covers duplicate chat clients, disconnects, offline recipients, and missing routing data.

```powershell
./server/shard_unifier_service/tests/mysql-smoke.ps1 -Executable ./build/Debug/ryzom_shard_unifier_service.exe -MariaDbBin ../external/mariadb/bin
```

The database smoke test launches a disposable loopback MariaDB with TLS disabled. It checks all six module instances, nine connections across the Ring and NeL schemas, and a session read and update that preserves UTF-8 and DATETIME values.

## NeL wire format

The `nel::wire` codec handles the buffered TCP length prefix, including partial reads and several frames arriving together. It decodes CMessage names and kinds in binary and text envelopes. Binary fields include integers, floats, booleans, byte strings and vectors, UTF-16 `ucstring` values, and stream versions. A text envelope exposes its payload as bytes.

MFS uses the Rust field encoder for both forms of `MAIL_NOTIF`. Its loopback smoke test uses a Rust client for framing, serialization, and response decoding against both the Rust-backed executable and the C++ reference. Production sockets, service registration, and module gateways still use the native NeL runtime.

The Windows Debug bridges were tested with this checkout’s native libraries. Release linkage, the external RRD tool, web restore, and a live shard deployment remain unverified.

The port is distributed under AGPL-3.0-or-later. See [LICENSE](LICENSE).
