# aurelia-steamworks

A stand-in for Valve's `steamclient.so`. Games load it through their own `steam_api` (and Proton games through `lsteamclient`), and it answers Steamworks calls with real responses from Steam's servers through the Aurelia daemon.

It is not an emulator. It never reports a game as owned without Steam's answer, and when the daemon is unreachable license checks fail.

Built as `libsteamclient.so`; Aurelia places it at `~/.steam/sdk64/steamclient.so` inside a private mount namespace per launch.

## Logging

Set `AURELIA_STEAMWORKS_LOG=/path/to/file` to append the log to a file; otherwise it goes to stderr. Calls to interfaces that are not implemented yet are logged once each, so the log shows what a game needs.

## What the skeleton does

- Exports `CreateInterface`, `Steam_BGetCallback`, `Steam_FreeLastCallback`, `Steam_GetAPICallResult`, `Steam_ReleaseThreadLocalMemory`, `Steam_IsKnownInterface` and `Steam_NotifyMissingInterface`.
- `CreateInterface` serves `SteamClient007` to `SteamClient023`. Pipes, users, `GetISteam*` and `GetISteamGenericInterface` work; other client methods are no-ops or stubs.
- Every other interface version with a slot table (or listed as known to Valve's client) gets an object whose methods are stubs. A stub returns 0 (false, null, `k_uAPICallInvalid`), so license checks fail closed, and logs `unimplemented: <version>::<method> (slot N)` once.
- Unknown versions return null and log `missing interface: <version>`.
- Callbacks are queued per pipe and stay valid until `Steam_FreeLastCallback`. Finished API calls queue `SteamAPICallCompleted_t` (703) and are read with `Steam_GetAPICallResult` or `ISteamUtils::GetAPICallResult`, so both `SteamAPI_RunCallbacks` and manual dispatch work.

## Daemon IPC

`ConnectToGlobalUser` connects to the Aurelia daemon socket (`AURELIA_DAEMON_SOCKET`, else `$XDG_RUNTIME_DIR/aurelia-<uid>.sock`) and sends a hello with the app ID (`SteamAppId`, `SteamGameId` or `steam_appid.txt`) and pid. The daemon reports the game as playing and answers with the account's SteamID. If the daemon is unreachable, logged out or refuses the launch (another client is playing), `ConnectToGlobalUser` returns 0 and no interface is handed out. Releasing the last pipe hangs up, which clears the playing state.

Requests carry the app ID, pipe and user; replies and pushed messages (auth ticket verdicts) come back on the same connection. A lost connection fails every pending and later request; nothing is answered locally. The wire format is described in `src/ipc.rs` and matches Aurelia's `src/daemon/steamworks.rs`.

## Tests

`cargo test` runs the unit tests and `tests/load_so.rs`, which builds the cdylib with the `test-hooks` feature, loads it with `dlopen` the way `lsteamclient` does, creates a pipe and user through the `SteamClient020` vtable and receives a queued callback and a call result. The `test-hooks` feature adds `AureliaSteamworks_Test*` exports to queue callbacks; never ship a build with it.

## Building for the Steam Runtime

Built against the build host's glibc and aimed at current distributions only. Inside Steam Runtime containers this still loads, because pressure-vessel uses the host glibc when it is newer than the runtime's.
