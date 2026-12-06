# aureliaworks as a Windows DLL (Wine on macOS and plain Wine on Linux)

Status: the Aurelia side is on Aurelia's branch `feature/stand-in-dll`. The x86_64 DLL
and `aureliaworks-host.exe` are built by this crate (see "DLL side" below). The 32-bit
DLL (i686, `__thiscall`) doesn't exist yet. This file is the contract between them.

## Which launches use which stand-in

| Launch | Stand-in |
|---|---|
| Native Linux game (`Native` runner) | `steamclient.so` in the bwrap overlay (unchanged) |
| Proton or umu on Linux (`Wine-TKG` runner whose command is `proton run` / `umu-run`) | `steamclient.so` via Proton's lsteamclient (unchanged) |
| Plain Wine on Linux (`Wine-TKG` runner whose command is a `wine`/`wine64` binary) | **Windows DLL** |
| Any Wine launch on macOS | **Windows DLL** |
| Native macOS game | none (stand-in dropped with a warning) |
| Windows | none |

Code:
- `aurelia::launch::stand_in_dll::flavour_for` is used at spawn.
- `wine_flavour` is used by `SteamLayout`.
- `configured_flavour` is used by the cloud save prefix.

All three call the same `is_wine_binary` test on the runner program.

If the DLL flavour is needed but no DLL is installed, the launch fails:

> aureliaworks is on and this Wine launch needs the Windows stand-in DLL, but none is
> installed; build aureliaworks for x86_64-pc-windows-gnu (and i686-pc-windows-gnu for
> 32-bit games) and run `aurelia config aureliaworks --path <steamclient.dll or checkout>`

The anti-cheat guard, the ticket check, Family Sharing (lender reported by `backend.start`) and the after-exit Cloud sync run before or after the spawn. The flavour doesn't change any of them.

For the DLL flavour the game keeps its normal Wine prefix:
- there is no in-Wine/host Steam layout;
- `stand_in_install` is skipped;
- `game_save_prefix` skips `stand_in_save_prefix`.

## Installing (`aurelia config aureliaworks --path`)

`--path` now also accepts PE files. The PE/COFF machine field decides where each file goes (`0x8664` is x86_64, `0x014C` is i386). Every file gets a `.sha256` sidecar, and the hash is checked again at every launch.

| Input | Installed as |
|---|---|
| x86_64 DLL exporting `CreateInterface` | `<client dir>/win64/steamclient64.dll` |
| i386 DLL exporting `CreateInterface` | `<client dir>/win32/steamclient.dll` |
| x86_64 exe named `aureliaworks-host.exe` | `<client dir>/win64/aureliaworks-host.exe` |

`<client dir>` is the existing `aureliaworks` data folder, next to `sdk64/` and `sdk32/`.

A checkout or target dir is searched in two places: `target/<triple>/release/` and `<triple>/release/`. The files it looks for:

| Target triple | Files |
|---|---|
| `x86_64-pc-windows-gnu` | `steamclient.dll`, `aureliaworks-host.exe` |
| `i686-pc-windows-gnu` | `steamclient.dll` |

The Linux `.so` candidates are searched the same way as before. On macOS, `.so` results are dropped and at least one DLL is required.

## Per-launch flow (DLL flavour)

`src/launch/stages/spawn_process.rs::apply_stand_in_dll`, then `stand_in_dll::prepare`:

1. Resolve and hash-check `win64/`, `win32/` and the helper (`resolve_wine_libs`).
2. Get a token lease for the app id from the daemon. The launch fails if no daemon is reachable.
3. Copy the files into `$WINEPREFIX/drive_c/aureliaworks/` as `steamclient64.dll`, `steamclient.dll` and `aureliaworks-host.exe`. A copy whose source isn't installed is deleted, so it can't be loaded by mistake.
4. Read the old values of `HKCU\Software\Valve\Steam\ActiveProcess` from `$WINEPREFIX/user.reg`. This is a text parse; Wine isn't run for it.
5. Write `C:\aureliaworks\apply.reg` and `C:\aureliaworks\restore.reg`, both REGEDIT4.
6. Import `apply.reg` by running `<wine> regedit /S C:\aureliaworks\apply.reg` with the game's own environment, with a 120 s timeout.
7. Add the environment variables below to the game.
8. If the helper is installed, change the command from `wine <game.exe> args...` to `wine C:\aureliaworks\aureliaworks-host.exe Z:\path\to\game.exe args...`. Unix paths are rewritten to `Z:`.
9. When the game and its process tree have exited, `Session::finish` imports `restore.reg` and drops the lease, which revokes the token.

### Registry values Aurelia writes

Key: `HKCU\Software\Valve\Steam\ActiveProcess`

| Value | Type | Data | When |
|---|---|---|---|
| `SteamClientDll` | REG_SZ | `C:\aureliaworks\steamclient.dll` | a 32-bit DLL is installed |
| `SteamClientDll64` | REG_SZ | `C:\aureliaworks\steamclient64.dll` | a 64-bit DLL is installed |
| `Universe` | REG_SZ | `Public` | always |
| `ActiveUser` | REG_DWORD | account id (low 32 bits of the SteamID) | a session exists |

Aurelia never writes `pid`; the helper owns it (see below). On restore, each value goes back to what it was before the launch, or is deleted if it didn't exist.

Known limits:
- Two DLL launches at once in the same prefix share one key, and the first one to exit restores it.
- If the spawn itself fails after `apply.reg` was imported, the values stay until the next launch rewrites them.

## Environment for the game

| Variable | Value |
|---|---|
| `AURELIAWORKS_DAEMON_TCP` | `127.0.0.1:<port>` |
| `AURELIAWORKS_TOKEN` | 64 lowercase hex characters (32 random bytes) |
| `AURELIAWORKS_LOG` | log file as a Wine path (`Z:\...\steamworks.log`), when a launch session exists |

Wine passes Unix environment variables through to Windows processes. Plus the usual `SteamAppId` and `SteamGameId`.

The constants live in `aurelia::launch`, next to `LAUNCH_COMMAND_LINE_ENV`: `DAEMON_TCP_ENV` and `TOKEN_ENV`. That module isn't gated by OS.

## TCP handshake

The daemon binds `127.0.0.1:0` (never `0.0.0.0`) at startup and logs `stand-in DLL listener on 127.0.0.1:<port>`. It does this on Linux, macOS and Windows. The listener carries only the steamworks game protocol.

Frames are the daemon's usual frames: `[u8 channel][u32 big-endian length][payload]`.

1. **DLL → daemon, token frame.** It must be the first frame and must arrive within 10 s:

   ```
   0x24 | 00 00 00 40 | 64 bytes ASCII hex of the token (upper or lower case)
   ```

   The connection is closed **without any reply** if:
   - the channel isn't `0x24`;
   - the length isn't exactly 64 (checked before reading the body, so no large allocations);
   - the body isn't hex;
   - the token is unknown, expired or revoked;
   - the token's app id is 0.

2. **DLL → daemon, hello.** Within 10 s more, the same `C_SW_HELLO` as the `.so` sends:

   ```
   0x21 | 00 00 00 0C | u32 LE protocol version (1) | u32 LE app id | u32 LE pid
   ```

   The pid is ignored for TCP connections (a Wine pid means nothing to the host). Any other channel here closes the connection silently.

3. **Daemon → DLL, welcome.** This and everything after it is exactly the Unix-socket protocol:
   - welcome: `0x31 | len | u8 code | u64 LE SteamID | u32 LE len + message`;
   - requests use `0x22`;
   - responses use `0x32`;
   - pushes use `0x33`.

   If the hello's app id differs from the app the token was issued for, the welcome is `REFUSED` (code 2) with `app X does not match the launched app Y`.

Daemon side: `src/app/daemon/game_tcp.rs`. `steamworks::serve` now takes `Admit::Peer(pid)` for the Unix socket and `Admit::Token(app_id)` for TCP.

### Token rules

- 32 bytes from `rand::fill`, sent to the game as hex.
- Bound to one app id when issued.
- Compared in constant time against every live token (an XOR fold, no early exit).
- **Expires after 10 minutes if never used.** Once a connection has used it, it stays valid so the game can reconnect (some games re-init the SDK).
- **Revoked when the launch ends.** The lease is dropped when `Session::finish` runs after the game's process tree is gone, or when the launch fails earlier.

### Getting a token (launcher → daemon)

The issuer is set by `aurelia::launch::stand_in_dll::set_token_issuer`:
- In the daemon process, where forwarded `play` runs, it's an in-process call.
- A local launch (`AURELIA_NO_DAEMON`, or forwarding failed) instead sends a request over the daemon's Unix socket or named pipe:

```
launcher → daemon   0x25 | 00 00 00 04 | u32 LE app id
daemon → launcher   0x35 | 00 00 00 22 | u16 LE port | 32 raw token bytes
                    (0x35 with an empty payload = refused)
```

The launcher keeps that connection open for the whole launch. When it closes, the daemon revokes the token.

## pid / SteamAPI_IsSteamRunning findings

These were checked by disassembling real `steam_api64.dll` builds on this machine, with `objdump` and cross-references to string addresses. Nothing was run.

1. **`SteamAPI_IsSteamRunning`** (same code in every build checked):
   - reads `HKCU\Software\Valve\Steam\ActiveProcess\pid` with `RegOpenKeyExW` and `RegQueryValueExW`;
   - calls `OpenProcess(PROCESS_QUERY_INFORMATION=0x400, FALSE, pid)`;
   - returns true only if `GetExitCodeProcess` gives `STILL_ACTIVE` (`0x103`).

   So `pid` must belong to a **live Windows process in the same wineserver** as the game.

2. **Current SDKs: the check isn't fatal.** Seen in Among Us, 9 Kings (flat API, `SteamInternal_SteamAPI_Init`), Vampire Survivors, ELDEN RING, Expedition 33 and others. Before `SteamAPI_Init` loads the client, it:
   - tries a "local" `steamclient64.dll` (only when the caller asks);
   - otherwise calls the IsSteamRunning check, and if that fails **only logs** `[S_API] SteamAPI_Init(): SteamAPI_IsSteamRunning() did not locate a running instance of Steam.` through `OutputDebugString`, then carries on;
   - reads `SteamClientDll64` / `SteamClientDll` from `ActiveProcess`, failing with "Could not determine Steam client install directory" if it's missing;
   - calls `LoadLibraryExW` on that path, then `CreateInterface`, `CreateSteamPipe` and `ConnectToGlobalUser`.

   For these games, the registry values Aurelia writes are enough.

3. **Old SDKs: the check is fatal.** Seen in KSP's `steam_api64.dll` and 7 Billion Humans' `steam_api.dll`, which contain `[S_API FAIL] SteamAPI_Init() failed; SteamAPI_IsSteamRunning() failed.`. If IsSteamRunning is false, the registered `SteamClientDll*` is **skipped**. Only a local `steamclient(64).dll` next to the game or in its working directory is tried, and failing that, Init fails with `unable to locate a running instance of Steam, or a local %s`.

4. Games may also call `SteamAPI_IsSteamRunning()` themselves, and some refuse to start when it's false.

5. **Proton handles this with its `steam.exe` stub.** The GE-Proton 11-11 `lib/wine/x86_64-windows/steam.exe` contains these strings:
   - `Software\Valve\Steam\ActiveProcess`, `pid` and `SteamPath` (Proton's `setup_steam_registry`);
   - the named objects `Steam3Master_SharedMemLock`, `Global\Valve_SteamIPC_Class` and `ValvePlatformMutex`;
   - `STEAM_START_ACK_EVENT`.

   It also calls lsteamclient's `steamclient_init_registry` export. That this export writes the `SteamClientDll*` paths is inferred from its name; the binary wasn't disassembled. The game runs as a child of `steam.exe`, and `steam.exe` stays alive the whole time, so `pid` is a live process. gbe_fork's `ColdClientLoader` does the same: it writes its own `GetCurrentProcessId()` to `ActiveProcess\pid` and `HKLM\...\Valve\Steam\SteamPID`, spawns the game and waits for it.

6. **Conclusion: plain Wine needs a helper process for full coverage.** Aurelia can't write a valid `pid` itself, because Windows pids are given out by the prefix's wineserver at spawn time. Aurelia's side of the helper is ready:
   - it's installed through `--path` as `win64/aureliaworks-host.exe`;
   - it's copied into `C:\aureliaworks\`;
   - the game command is wrapped as described in the per-launch flow above.

   Without the helper, the launch goes ahead with a warning; modern-SDK games work and old-SDK games fail Init.

## DLL side (this crate)

### Building

```
cargo build --release --target x86_64-pc-windows-gnu
```

Needs the `x86_64-pc-windows-gnu` Rust target and the `x86_64-w64-mingw32` gcc toolchain. It produces two files in `target/x86_64-pc-windows-gnu/release/`:

- `steamclient.dll`, the stand-in. Cargo names a cdylib after the lib (`steamclient`) and can't rename it per target. Aurelia's `--path` reads the PE machine field and installs an x86_64 DLL as `win64/steamclient64.dll`. To use it by hand, copy it to `steamclient64.dll`.
- `aureliaworks-host.exe`, the pid helper (bin target `src/bin/aureliaworks-host/`). On other targets that bin builds too, but it only prints "Windows only" and exits with code 2.

The DLL exports the same seven entry points as the `.so`: `CreateInterface`, `Steam_BGetCallback`, `Steam_FreeLastCallback`, `Steam_GetAPICallResult`, `Steam_IsKnownInterface`, `Steam_NotifyMissingInterface` and `Steam_ReleaseThreadLocalMemory`. It imports only system DLLs (`KERNEL32`, `ntdll`, `WS2_32`, `USERENV`, `bcryptprimitives` and the `api-ms-win-crt-*` set), so nothing else has to be copied.

### Transport

`src/ipc.rs` keeps the framing, the hello/welcome handshake, the reader thread and the requests. Only connecting is per OS:

- `src/ipc_unix.rs` is the Unix socket (`AURELIA_DAEMON_SOCKET`, else `$XDG_RUNTIME_DIR/aurelia-<uid>.sock`), unchanged.
- `src/ipc_windows.rs` is TCP. It reads `AURELIAWORKS_DAEMON_TCP` and `AURELIAWORKS_TOKEN`, and:
  - accepts loopback addresses only;
  - requires a token of exactly 64 hex characters;
  - connects with a 5 s timeout and sends the `0x24` token frame, then the normal hello.

  A missing or invalid variable fails the connect, as a missing socket does on Linux. No interface is handed out. Every reconnect goes through the same connect, so the token is sent again each time.

On both OSes, EOF before the welcome is reported as "daemon closed the connection before its welcome". That's a refusal, so `ConnectToGlobalUser` returns 0.

### Paths and logging

Paths the daemon sends are Unix paths. The Windows build rewrites them to `Z:\...` (`src/host_path.rs`) when it parses them: the Cloud folder, `GetAppInstallDir` and Workshop item folders. `AURELIAWORKS_LOG` is opened as given (Aurelia passes a `Z:\` path); without it, the log goes to stderr.

Cloud files are opened with `FILE_FLAG_OPEN_REPARSE_POINT` on Windows, which is the counterpart of `O_NOFOLLOW`. On Linux they are opened with `O_NOFOLLOW` as before.

### Windows x64 ABI

- **Calling convention.** Vtable methods and exports are `extern "C"`, which on `x86_64-pc-windows-gnu` is the Microsoft x64 convention.
- **Struct returns.** A C++ member function returning a class (`CSteamID`, `InputDigitalActionData_t`, ...) takes a hidden result pointer:
  - the pointer comes in `rdx`, after `this` in `rcx`;
  - the callee returns that pointer in `rax`.

  SysV instead returns 8 bytes in `rax`. `sret_slot!` (`src/sret.rs`) wraps every implemented struct-returning method on Windows: `GetSteamID`, `GetAppOwner`, `GetFriendByIndex`, `GetLobbyByIndex`, `GetLobbyMemberByIndex`, `GetLobbyOwner`, and `Get{Digital,Analog}ActionData` and `GetMotionData`. The `CSteamID` stub takes and returns the hidden pointer too. `WIN_STEAM_ID_RETURNS` in the ABI crate adds the `CSteamID` methods that only need it on Windows.
- **Callback packing.** Valve packs callback structs to 8 bytes on Windows (`VALVE_CALLBACK_PACK_LARGE`) and to 4 on Linux, so a `uint64` after a 32-bit field moves and the struct grows. `src/pack.rs` (`Packed`) lays out every callback and call result the library posts by that rule, for whichever OS it is built for. `CSteamID` and `CGameID` members are 1-byte packed classes and never add padding. `CallbackMsg_t` is 24 bytes on Windows x64 (`m_cubParam` at 16) and 20 on Linux.

  Structs whose Windows layout differs, checked with probes (see `PROVENANCE.md`):

  | Struct | Linux | Windows x64 |
  |---|---|---|
  | `MicroTxnAuthorizationResponse_t` (152) | 16 | 24 |
  | `PersonaStateChange_t` (304) | 12 | 16 |
  | `LobbyEnter_t` (504) | 20 | 24 |
  | `LobbyDataUpdate_t` (505) | 20 | 24 |
  | `LobbyChatUpdate_t` (506) | 28 | 32 |
  | `LobbyCreated_t` (513) | 12 | 16 |
  | `FileDetailsResult_t` (1023) | 36 | 40 |
  | `UserStatsReceived_t` (1101) | 20 | 24 |
  | `UserStatsStored_t` (1102), `GlobalAchievementPercentagesReady_t` (1110), `GlobalStatsReceived_t` (1112) | 12 | 16 |
  | `UserAchievementStored_t` (1103) | 148 | 152 |
  | `LeaderboardFindResult_t` (1104) | 12 | 16 |
  | `LeaderboardScoresDownloaded_t` (1105) | 20 | 24 |
  | `LeaderboardScoreUploaded_t` (1106) | 28 | 32 |
  | `RemoteStorage(Un)SubscribePublishedFileResult_t` (1313, 1315) | 12 | 16 |
  | `HTTPRequestCompleted_t` (2101) | 24 | 32 |
  | `HTTPRequestHeadersReceived_t` (2102) | 12 | 16 |
  | `HTTPRequestDataReceived_t` (2103) | 20 | 24 |
  | `CreateItemResult_t` (3403) | 16 | 24 |
  | `ItemInstalled_t` (3405) | 28 | 32 |
  | `DownloadItemResult_t` (3406) | 16 | 24 |
  | `LeaderboardEntry_t` | 28 | 32 |
  | `SteamUGCDetails_t` | 9772 | 9784 |

  Same on both: 703, 143, 154, 163, 168, 331, 333, 334, 336, 337, 507, 510, 1005, 1021, 1109, 1202, 1203, 3401, 3404, `FriendGameInfo_t`, `P2PSessionState_t` and the `Input*Data_t` structs.
- **Input structs.** These stay `#pragma pack(1)` on every platform.

### Networking

The Windows DLL is built **without** GameNetworkingSockets. Networking interfaces get the same stubs as the i686 build (`cfg(gns)` is off). An attempt with the mingw toolchain got as far as linking:

- GNS itself and the bundled OpenSSL compiled as PE objects.
- `protobuf-src` builds `libprotobuf` for the build host only (it's a build dependency meant to provide `protoc`), so the link failed on a Linux ELF `libprotobuf.a`.

A Windows GNS needs:
- a separate mingw build of libprotobuf alongside a host `protoc`;
- the shim built without the `POSIX`/`LINUX` defines;
- the Winsock and crypt system libraries linked in.

That is left for later.

### aureliaworks-host.exe

`src/bin/aureliaworks-host/`:

1. Puts itself in a new job object, so the game and every child inherit the job.
2. Reads `HKCU\Software\Valve\Steam\ActiveProcess\pid`, remembers it, and writes its own pid as a REG_DWORD.
3. Starts `argv[1]` with the remaining arguments, re-quoted by Rust's `std::process::Command` (`CreateProcessW` with the MSVCRT quoting rules). The environment passes through unchanged. The working directory is the game exe's directory.
4. Waits for the game, then until the job holds no process but itself.
5. Puts the old pid back, or deletes the value if there was none. It does this only if the value still holds its own pid, so a second launch that wrote its pid later keeps it.
6. Exits with the game's exit code.

It never touches `SteamClientDll*`, `Universe` or `ActiveUser`. It doesn't create Proton's named objects (`Steam3Master_SharedMemLock` etc.); the spec lists those as optional.

### Tests

`tests/wine_dll.rs` runs when `wine` and `x86_64-w64-mingw32-gcc` are on `PATH`, and otherwise skips with a message. It:

- builds the DLL (with `test-hooks`) and the host for `x86_64-pc-windows-gnu`;
- compiles `tests/fixtures/wine_probe.c` with mingw;
- runs everything in the throwaway prefix `~/.cache/aureliaworks-wine-e2e`, against a scripted TCP daemon on `127.0.0.1` that checks the token.

The probe calls `LoadLibrary` on `steamclient64.dll`, `CreateInterface("SteamClient020")`, `CreateSteamPipe`, `ConnectToGlobalUser` and `GetISteamUser("SteamUser021")`. It then:
- calls `GetSteamID` through the hidden-pointer convention;
- queues a callback and reads it back with a pack-8 `CallbackMsg_t`.

The test checks three runs:
- direct, with a good token;
- with a wrong token (closed before welcome, so `ConnectToGlobalUser` returns 0);
- through `aureliaworks-host.exe`. Here the `IsSteamRunning` check sees a live pid, the exit code passes through, and the old pid is restored.

## Verified and inferred

Verified:
- Under Wine 11.23 with `tests/wine_dll.rs` and its probe:
  - loading the DLL;
  - `CreateInterface`, pipe and user;
  - TCP with a token, and refusal on a bad token;
  - `GetSteamID` with a hidden pointer;
  - `CallbackMsg_t` at 24 bytes;
  - the log file at a `Z:` path;
  - the host's pid swap, `IsSteamRunning`, exit code and restore.
- The MSVC x64 struct-return rule, by disassembling `winISteamUser_SteamUser021_GetSteamID` in GE-Proton 11-11 `lsteamclient.dll`. It stores `rdx` and returns it in `rax`.
- Every callback layout in the table above, with `x86_64-w64-mingw32-g++` and `g++` probes compiled against gbe_fork's SDK headers. The Windows probe ran under Wine.

Inferred, not probed:
- The older layouts, from the packing rule only. No header for them is in the SDK copy used:
  - `SteamUGCDetails_t` before `STEAMUGC_INTERFACE_VERSION020`: 9776 bytes on Windows;
  - the old `ItemInstalled_t`: 16;
  - the old `HTTPRequestCompleted_t`: 24.
- No real game has been run against the DLL yet (Among Us is the first target).

Known gaps:
- **32-bit.** No i686 DLL: it would need `__thiscall` vtables.
- **No GameNetworkingSockets** on Windows (see above).
- **Methods returning a struct on interfaces without a method table**, such as old `SteamController` and `SteamInput` versions, `SteamGameServer` and `GetPublicIP` (`SteamIPAddress_t`). Their stubs return 0 in `rax`, but a Windows caller expects the hidden pointer back. The i686 `.so` detects this case and the Windows DLL doesn't.

## Aurelia side: not verified

- No live run: no Wine, game or daemon was started for this work. The regedit import and restore, the helper wrapping, and the `Z:` path conversion are covered by unit tests only.
- Whether Wine's `regedit /S` on every Wine build used on macOS (CrossOver, Gcenx wine-crossover, Whisky) accepts REGEDIT4 with CRLF line endings. It's standard, but untested there.
- macOS can't be built locally; the macOS-only branches (`stand_in_auto::installed`, `report_stand_in_log`) were type-checked only by reading them. CI will compile them.
- `ActiveUser`/`Universe` aren't needed by the disassembled `steam_api` builds. They're written for games that read them directly, as Proton does.
