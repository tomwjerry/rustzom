# Ryzom admin service in Rust

This workspace ports the Ryzom admin coordinator and service name selection to Rust. The Windows executable uses the existing NeL runtime, module gateway, and generated PHP-facing protocol through a C++ adapter. The existing `AdminExecutorService` and `AdminExecutorServiceClient` factories still come from the Ryzom C++ library, so the executable can retain its executor roles.

| Directory | Contents |
| --- | --- |
| `nel/` | Shared Rust/C++ types for passing NeL strings as borrowed bytes |
| `server/ryzom_admin_service/src/` | Service names, shard orders, executor reports, command routing and timeouts, and high-resolution graph history |
| `server/ryzom_admin_service/native/` | NeL service entry, coordinator factory, callback and gateway adapters, and RRD tool launch |
| `server/ryzom_admin_service/tests/` | Loopback comparison against the existing C++ executable using an isolated config and dummy executor service |

## Build on Windows

Use the x64 MSVC Rust toolchain, CMake, and the same Visual Studio toolset that built the existing Ryzom libraries. The bridge expects the static NeL and Ryzom libraries and vcpkg import libraries in the quickstart layout. From this directory, the defaults locate the C++ checkout in `../code` and its build in `../build_win32`.

```powershell
cargo test --workspace --locked --offline
cmake -S . -B build -G "Visual Studio 18 2026" -A x64
cmake --build build --config Debug
```

The executable is `build/Debug/ryzom_admin_service.exe`. Run it from the intended shard configuration directory with the corresponding Ryzom runtime DLL directory on `PATH`. The original config files, startup commands, and service naming arguments still apply. Use `-D RYZOM_SOURCE_DIR=...` and `-D RYZOM_BUILD_DIR=...` for a different source or build layout. To link prebuilt Release libraries, configure with `-D RYZOM_NATIVE_CONFIG=Release` and build with `--config Release`.

Run the comparison from PowerShell 7 using the existing Debug executable as the reference.

```powershell
./server/ryzom_admin_service/tests/smoke.ps1 -Executable ./build/Debug/ryzom_admin_service.exe -NativeBin ../build_win32/bin/Debug -ReferenceExecutable ../build_win32/bin/Debug/ryzom_admin_service.exe
```

The smoke test checks shard-order queries and writes, an executor status report, routed and unknown-alias command replies, and an empty graph query. Rust unit tests cover name precedence, report expiry, command ownership and timeout, and the legacy `.hrd` format.

## Behavior differences

- Shard order and high-resolution graph files are replaced atomically. Legacy state files are read in their existing formats. Invalid graph file names are rejected and corrupt high-resolution graph files are logged before that series starts again.
- Web requests are cancelled when their sockets close. Only the executor selected for a command can complete it.
- The high-resolution graph count and sample maximum use the actual ring bounds and values, including wraparound and all-negative samples. The diagnostic `dump` command displays each service as a tab-separated status row.

The Windows Debug bridge was tested with this checkout’s native libraries. Release linkage, the external RRD tool, and a live shard deployment remain unverified.

The port is distributed under AGPL-3.0-or-later. See [LICENSE](LICENSE).
