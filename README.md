# Ryzom services in Rust

This workspace ports parts of the Ryzom admin, backup, logger, mail and forum, and shard unifier services to Rust. The Windows executables use the existing NeL runtime and generated protocols through C++ adapters. The `AdminService` and `AdminExecutorService` factories use the Rust code in this workspace. The `AdminExecutorServiceClient` factory comes from the original C++ library.

| Directory | Contents |
| --- | --- |
| `nel/` | Shared Windows socket operations, frame and message codecs, peer identification, reconnect timing, and Naming Service client |
| `common/` | Shared legacy state parsing, atomic file replacement, no-clobber moves, and filesystem link detection |
| `common/mysql/` | Rust MySQL connections, TLS policy, and buffered and streamed SQL results |
| `server/ryzom_admin_service/src/` | Service names, shard orders, executor reports, command routing and timeouts, and high-resolution graph history |
| `server/ryzom_admin_service/native/` | NeL service entry, coordinator factory, callback and gateway adapters, and RRD tool launch |
| `server/admin_executor_service/src/` | Executor supervision, restart backoff, runner file I/O, shard shutdown timing, and `aes_state.txt` |
| `server/admin_executor_service/native/` | Executor factory, NeL proxies and command handlers, and host process actions |
| `server/ryzom_admin_service/tests/` | Loopback comparison against the existing C++ executable using an isolated config and dummy executor service |
| `server/backup_service/src/` | Backup file operations, request queue, stall state, replacement retries, read mode, peer heartbeat timing, and file-class lookup |
| `server/backup_service/native/` | NeL service entry, native request and reply adapters, and peer networking |
| `server/logger_service/src/` | Compact `.binlog` encoding and reading, atomic publication, and checkpoint recovery |
| `server/logger_service/src/query/` | LQL engine: options, lexer/parser, value conversions and operators, time line, evaluation, and context expansion |
| `server/logger_service/native/` | Logger module, NeL messaging, rotation scheduling, archive decoding, and query result rendering |
| `server/mail_forum_service/src/` | Mailbox callbacks, sessions, archives, and incoming-mail polling |
| `server/mail_forum_service/native/` | NeL service entry, callback adapters, console commands, shard statistics, and Hall of Fame startup |
| `server/shard_unifier_service/src/` | Shard access rules, mainland selection, and cross-shard tell routing |
| `server/shard_unifier_service/native/` | Adapters for the session manager access rules, ChatUnifierServer, and the shared C++ database interface |

## Build on Windows

Use the x64 MSVC Rust toolchain, CMake, Git, and the same Visual Studio toolset that built the existing Ryzom libraries. The bridge expects the static NeL and Ryzom libraries and vcpkg import libraries in the quickstart layout. From this directory, the defaults locate the C++ checkout in `../code` and its build in `../build_win32`.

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

The smoke test checks shard-order queries and writes, executor status, routed and unknown-alias command replies, and an empty graph query. It also simulates a runner beneath a configured `AESLauncherDir` to compare launch and stop requests, runner counters, and persisted executor orders. Rust unit tests cover deferred launch files, restart backoff, and the shard shutdown countdown.

## Behavior differences

- Shard order and high-resolution graph files are replaced atomically. Legacy state files are read in their existing formats. Invalid graph file names are rejected and corrupt high-resolution graph files are logged before that series starts again.
- Web requests are cancelled when their sockets close. Only the executor selected for a command can complete it.
- The high-resolution graph count and sample maximum use the actual ring bounds and values, including wraparound and all-negative samples. The diagnostic `dump` command displays each service as a tab-separated status row.
- The executor replaces `aes_state.txt`, `.launch_ctrl`, and `.deferred_launch_ctrl` files atomically. It treats duplicate countdown checks in one second as one warning and caps restart delay before arithmetic overflow.

## Backup service

The default CMake build also produces `build/Debug/ryzom_backup_service.exe`, using the existing native backup service libraries and startup config. Set `-D RYZOM_BUILD_BACKUP_SERVICE=OFF` to skip this executable.

The quickstart’s `bms_master` entry launches the same `ryzom_backup_service.exe`, with reads enabled by `BSReadState = 1`. Its standard service, synchronous-read, and web ports are 43990, 43950, and 43970. The Rust-backed executable accepts the existing backup service configuration.

Rust handles file operations, the request queue, stall state and notice payloads, the read-mode state, heartbeat timing for a configured follower, and exact and wildcard file-class queries. File-class results preserve class order and sort newest first within each class. Tied entries retain input order for exact queries and filename order for wildcard queries. NeL messaging and web restore still use C++.

Requests run in arrival order. A retry or major failure holds the front of the queue, and a minor failure drops that request. A major failure stalls the queue and reports the reason to EGS, including EGS peers that connect during the stall. Operators can use `stallShard`, `resumeShard`, `displayFileAccesses`, and `removeFileAccess` as before. Pending synchronous reads are discarded when their connection closes.

The default staged-write mode flushes the replacement before rename. On a replacement error, the request stays at the head of the queue and retries after 100, 200, 400, 800, then 1600 ms. `UseTempFile=0` keeps in-place writes. If a backup is requested for an in-place write, it captures the original bytes before writing. File operations refuse existing symlinks, Windows reparse points, and reserved device names below the configured save root.

```powershell
./server/backup_service/tests/smoke.ps1 -Executable ./build/Debug/ryzom_backup_service.exe -NativeBin ../build_win32/bin/Debug -SheetId ../code/ryzom/tools/server/sabrina_test/sheet_id.bin -ReferenceExecutable ../build_win32/bin/Debug/ryzom_backup_service.exe
```

The smoke test checks saves, appends, empty saves, synchronous and asynchronous loads, and deletes with and without an archive. It also checks file-class results, master ping replies, and a follower enabling reads after the test master disconnects. A separate fixture uses a Windows sharing violation to exercise retries, then causes a major failure and tests EGS stall notices and operator resume. Both fixtures use disposable save roots and loopback ports. Rust unit tests also cover queue ordering and disposal, write backups, filename normalization, read-mode transitions, heartbeat timing, and wildcard matching.

## Logger service

The quickstart’s `lgs_unifier_01` and `lgs_unifier_02` entries both start `ryzom_logger_service.exe`. The Rust-backed executable is `build/Debug/ryzom_logger_service.exe`. It accepts the existing `logger_service.cfg` and uses the existing `LoggerService` module name. Set `-D RYZOM_BUILD_LOGGER_SERVICE=OFF` to skip this executable.

Rust writes the compact parameter tables and event indexes for minute checkpoints, hourly archives, and the `saveLogs` command. It reads and validates archives for `loadLogs` and LQL, including checks on definition indexes, parameter values, and context depth. The LQL engine itself (options, lexer and parser, value conversions and operators, time line, evaluation and context expansion) lives in `server/logger_service/src/query/`; the C++ module keeps NeL messaging and renders each selected log line through a callback.

On startup, Rust promotes each complete minute checkpoint to an hourly archive with the original timestamp and bytes. A filename collision preserves both archives under distinct names, and LQL can read multiple archives at that timestamp. Corrupt and unfinished files stay on disk. A checkpoint that could not be moved can be retried on the next start. Hourly rotation clears buffered logs and removes its own checkpoints only after the archive commits.

```powershell
./server/logger_service/tests/smoke.ps1 -Executable ./build/Debug/ryzom_logger_service.exe -NativeBin ../build_win32/bin/Debug -SheetId ../code/ryzom/tools/server/sabrina_test/sheet_id.bin -ReferenceExecutable ../build_win32/bin/Debug/ryzom_logger_service.exe
```

The logger smoke test compares archives in both directions against the C++ reference and exercises checkpoint recovery, a failed move, and a retry. It also checks that LQL reads two archives at the same timestamp and skips a corrupt archive. Rust unit tests cover typed parameter encodings, context markers, invalid indexes, and file naming.

### Log query language

The engine mirrors `code/ryzom/server/src/logger_service/log_query.{h,cpp}`, including its quirks: integer constants parse as base 10 (so `0x10` becomes 0), a `LONG` constant is clamped like a 32-bit `atol`, float to `uint32` conversion yields a `uint64`, a `like` predicate on `LogDate` produces an empty time line, type predicates never convert their reference, entity comparisons ignore the low 8 dynamic bits, and sheet ids converted to strings use the sheet name when known and `#<id>` otherwise. Logs still buffered in memory, and archive files decoded for rendering, are handed to the engine in the same archive wire form, so a selected file is read and decoded once per query.

A few situations that are undefined in the legacy engine are handled explicitly instead of crashing:

- A `LogDate` predicate whose constant cannot be read as a date is rejected with `Incompatible types`. With any operator other than `like`, the constant must be an integer: the legacy engine read the raw value union for floats and strings, which asserts in Debug builds and compares garbage in Release builds. `like` never reads its constant but still applies the legacy conversion check, so a sheet, entity or item constant is rejected where the legacy `init()` threw (the legacy build leaves that exception uncaught and loses the query). For example, `LogDate > notadate` blocks the legacy Debug executable on its assertion dialog; the port reports a query error instead.
- A `ShardId` predicate whose constant has no defined numeric value is rejected with `Incompatible types`: a sheet, entity or item (a string names a shard).
- An unterminated string constant and a `0x` prefix without digits are reported as query errors instead of reading past the query.

Two file-walk details deliberately differ from the legacy engine. Every archive that overlaps the requested time line is read, including several archives that share a timestamp; the legacy walk keyed selected files by date and read only one of them. Each archive is also compiled again against its own definitions, while the legacy engine compiled the query once against the live definitions, so a query keeps working after a restart with archives written under older definitions.

## Mail and forum service

The quickstart’s `mfs` entry starts `ryzom_mail_forum_service.exe`. The Rust-backed executable is `build/Debug/ryzom_mail_forum_service.exe`. It accepts `mail_forum_service.cfg` and uses the existing `MFS` service name and port 43980. Set `-D RYZOM_BUILD_MAIL_FORUM_SERVICE=OFF` to skip this executable.

Rust decodes and dispatches binary and text mailbox callbacks. It writes session cookies atomically, claims unread-mail markers, and polls the incoming spool every ten seconds. It moves user and guild mailboxes into numbered archives and keeps existing destination files when a rename encounters conflicts. Names use the PHP web path encoding. Close, rename, and removal requests for an absent mailbox leave the filesystem alone.

MFS uses the shared NeL networking adapter. Shard statistics and the Hall of Fame generator still use C++.

Run the loopback smoke test from PowerShell 7. To compare with C++, pass `-ReferenceExecutable` pointing to an executable built from the current mail and forum service source.

```powershell
./server/mail_forum_service/tests/smoke.ps1 -Executable ./build/Debug/ryzom_mail_forum_service.exe -NativeBin ../build_win32/bin/Debug
```

The test checks binary and text peer identification, a fragmented text-mode login, binary requests, both mail notification payloads, an EGS reconnect, mailbox rename collisions, user and guild archives, and incomplete spool files in an isolated web root. Pass `-NamingExecutable` with the path to `ryzom_naming_service.exe` to also verify that MFS re-registers with its original service ID and bind address after the Naming Service restarts. Completed spool entries over 4096 bytes are logged and left on disk.

Add `-PeerExecutable ./build/Debug/ryzom_admin_service.exe` to exercise port allocation, registration with a chosen ID, peer discovery, re-registration, and acknowledgement of an unregistration broadcast. Add `-NamingTextMode` to run the exchange in NeL text mode.

## Shard unifier service

The quickstart’s `su` entry starts `ryzom_shard_unifier_service.exe`. The Rust-backed executable is `build/Debug/ryzom_shard_unifier_service.exe`, alongside its libxml2 and zlib runtime DLLs. It accepts `shard_unifier_service.cfg` and uses the existing `SU` service name and port 43505. Set `-D RYZOM_BUILD_SHARD_UNIFIER_SERVICE=OFF` to skip this executable.

Rust combines domain-wide and shard-specific permission rows and chooses a mainland from eligible shards. A valid forced mainland takes precedence over the last-played mainland, then over the first eligible mainland with the lowest load. Rust also tracks the chat client for each shard and selects the destination for cross-shard tells. NeL messaging, login, and mail forwarding still run in C++.

The Rust `mysql` driver handles database connections, single-statement queries, and results for the existing C++ SQL wrapper. The Shard Unifier no longer imports the MariaDB client DLL. Keep the existing `ring_db` and `nel_db` settings. Loopback uses plain TCP for the quickstart. Remote hosts require TLS with certificate verification. Set `MSWRequireLocalTLS = 1;` to require TLS on loopback too.

The Rust name registry owns character and guild name validation, lookup, assignment, and reservation. Temporary character reservations last five minutes on the specified home mainland. Guild names are unique across mainlands. A character lookup without a mainland succeeds only when one character has that exact name, ignoring ASCII case.

CharacterSynchronisation reads 200-entry pages and coalesced name updates from the Rust registry. Rust also owns the account names and each client's snapshot cursor. The C++ adapter still reads database rows and legacy name files, forwards mail renames, and sends the existing NeL messages.

Ring Session Manager uses Rust for session transition rules, outstanding starts, locked-session recovery, and least-loaded eligible scenario-server selection. A session stays planned until the chosen server acknowledges the start. Pending starts expire after 60 seconds or when their server disconnects. The C++ adapter handles web and NeL callbacks and persists session changes through the Rust-backed MySQL connection. The Windows build uses Git to apply the CharacterSynchronisation and Ring Session Manager adapter patches to copies of the upstream sources in the build directory.

Entity Locator keeps shard registrations, online accounts and characters, and character name lookups in Rust. Removing a shard's locator client clears presence for accounts and characters still on that shard. The existing `LSIgnoreBadDisconnection` setting applies to character and account disconnects. The C++ adapter keeps NeL proxy lifetimes, name folding, database row updates, and callbacks.

```powershell
./server/shard_unifier_service/tests/smoke.ps1 -Executable ./build/Debug/ryzom_shard_unifier_service.exe -NativeBin ../build_win32/bin/Debug -ReferenceExecutable ../build_win32/bin/Debug/ryzom_shard_unifier_service.exe
```

The smoke test checks startup and module registration with an isolated configuration and no database connections. The upstream shard access tests can run against the native and Rust-backed implementations of the same access interface. A Rust unit test covers duplicate chat clients, disconnects, offline recipients, and missing routing data.

```powershell
./server/shard_unifier_service/tests/mysql-smoke.ps1 -Executable ./build/Debug/ryzom_shard_unifier_service.exe -MariaDbBin ../external/mariadb/bin
```

The database smoke test launches a disposable loopback MariaDB with TLS disabled. It verifies all six module instances, nine connections across the Ring and NeL schemas, and a session update that preserves UTF-8 and DATETIME values. It also checks legacy name file loading, replacement of a forbidden name, an online rename through `renamePlayer`, and presence after a transfer and disconnect.

## NeL wire format

The Windows builds for Admin and its executor, Backup, Logger, MFS, and Shard Unifier share one NeL networking adapter. Rust handles TCP socket I/O, frame length encoding and validation, binary and text `UN_SIDENT` payloads, and the five-second reconnect interval. Registration after a Naming Service restart uses the same `BindAddress` rules as initial registration.

Rust owns the Naming Service client registry and outstanding requests. Its codec handles binary and text registration and re-registration, port queries, and peer announcements, removals, and acknowledgements. Existing C++ callers see a view of that registry in the original peer order.

`nel::naming_client::Client` is a Naming Service client with its own TCP connection, usable without the NeL C++ runtime. `register_service` and `register_service_with_id` return the assigned identifier, `resend_registration` follows a service restart, `reconnect` opens a new connection while keeping the registry and local services, `query_service_port` asks for a port, and `unregister_service` and `unregister_all_services` withdraw registrations. `lookup`, `lookup_all`, `lookup_id`, `lookup_alternate`, and `lookup_and_connect` resolve the announced peers. `update` returns `Registered`, `Updated`, and `Unregistered` events and acknowledges every removal itself; a service removed by the Naming Service also leaves the local set. Replies time out after 30 seconds by default, and `Options` also sets the stream format, frame limit, and connect timeout. A denial carries the service's reason, a request already in progress reports `WouldBlock`, and a lost connection is reported once, after which events already queued are still returned. A reply timeout closes the connection, because the next message could be the late reply.

`cargo test -p nel -- --ignored` exercises the client against a live service named by `NEL_NAMING_SERVICE` (for example `127.0.0.1:50000`); it skips when the variable is unset. Set `NEL_NAMING_TEXT=1` to run the same exchange in text mode. It registers two clients, checks the peer announcements and removals, acknowledges a removal, resolves services, and allocates a port. The Debug Naming Service built from this checkout passes it in both modes.

The C++ NeL runtime keeps the socket and callback plumbing that its other components share, so `CNamingClient` remains in `nel/native/naming_client.cpp`. It forwards every request to the Rust registry and codecs, delivers callbacks, and pumps the connection through the existing NeL queues. NeL C++ still owns socket lifetimes, receive and send queues, and callback routing. The build applies the shared networking patches to generated copies of the NeL sources and links that adapter in each executable.

The `nel::wire` codec handles the buffered TCP length prefix, including partial reads and several frames arriving together. It decodes CMessage names and kinds in binary and text envelopes. Binary fields include integers, floats, booleans, byte strings and vectors, UTF-16 `ucstring` values, and stream versions. A text envelope exposes its payload as bytes.

MFS uses the Rust field encoder for both forms of `MAIL_NOTIF` and the Rust field decoders for its mailbox callbacks. Its loopback smoke test uses a Rust client for framing, serialization, and response decoding against both the Rust-backed executable and the C++ reference.

The Windows Debug bridges were tested with this checkout’s native libraries. Release linkage, the external RRD tool, web restore, and a live shard deployment remain unverified.

The port is distributed under AGPL-3.0-or-later. See [LICENSE](LICENSE).
