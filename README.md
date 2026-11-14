# aurelia-steamworks

A stand-in for Valve's `steamclient.so`. Games load it through their own `steam_api` (and Proton games through `lsteamclient`), and it answers Steamworks calls with real responses from Steam's servers through the Aurelia daemon.

It is not an emulator. It never reports a game as owned without Steam's answer, and when the daemon is unreachable license checks fail.

Built as `libsteamclient.so`; Aurelia places it at `~/.steam/sdk64/steamclient.so` inside a private mount namespace per launch.

## Logging

Set `AURELIA_STEAMWORKS_LOG=/path/to/file` to append the log to a file; otherwise it goes to stderr. Calls to interfaces that are not implemented yet are logged once each, so the log shows what a game needs. When a game creates `ISteamNetworking`, `ISteamNetworkingSockets` or `ISteamNetworkingMessages`, the log warns once that its multiplayer may not connect, since Steam Datagram Relay and P2P are not supported yet.

## What the skeleton does

- Exports `CreateInterface`, `Steam_BGetCallback`, `Steam_FreeLastCallback`, `Steam_GetAPICallResult`, `Steam_ReleaseThreadLocalMemory`, `Steam_IsKnownInterface` and `Steam_NotifyMissingInterface`.
- `CreateInterface` serves `SteamClient007` to `SteamClient023`. Pipes, users, `GetISteam*` and `GetISteamGenericInterface` work; other client methods are no-ops or stubs.
- Every other interface version with a slot table (or listed as known to Valve's client) gets an object whose methods are stubs. A stub returns 0 (false, null, `k_uAPICallInvalid`), so license checks fail closed, and logs `unimplemented: <version>::<method> (slot N)` once.
- Unknown versions return null and log `missing interface: <version>`.
- Callbacks are queued per pipe and stay valid until `Steam_FreeLastCallback`. Finished API calls queue `SteamAPICallCompleted_t` (703) and are read with `Steam_GetAPICallResult` or `ISteamUtils::GetAPICallResult`, so both `SteamAPI_RunCallbacks` and manual dispatch work.

## Daemon IPC

`ConnectToGlobalUser` connects to the Aurelia daemon socket (`AURELIA_DAEMON_SOCKET`, else `$XDG_RUNTIME_DIR/aurelia-<uid>.sock`) and sends a hello with the app ID (`SteamAppId`, `SteamGameId` or `steam_appid.txt`) and pid. The daemon reports the game as playing and answers with the account's SteamID. If the daemon is unreachable, logged out or refuses the launch (another client is playing), `ConnectToGlobalUser` returns 0 and no interface is handed out. Releasing the last pipe hangs up, which clears the playing state.

Requests carry the app ID, pipe and user; replies and pushed messages (auth ticket verdicts) come back on the same connection. A lost connection fails every pending and later request; nothing is answered locally. The wire format is described in `src/ipc.rs` and matches Aurelia's `src/daemon/steamworks.rs`.

## Licensing

Ownership, DLC and app tickets come from the daemon, never from local files or guesses:

- `ISteamUser`: `GetSteamID` (from the daemon's welcome), `BLoggedOn` (daemon status, cached 5 s), `RequestEncryptedAppTicket` / `GetEncryptedAppTicket` (Steam's encrypted ticket with the game's data; the call result is `EncryptedAppTicketResponse_t`).
- `ISteamApps`: `BIsSubscribed` and `BIsSubscribedApp` are true only when the daemon returns a Steam ownership ticket for that app and account. `BIsDlcInstalled` additionally needs the DLC in the game's PICS DLC list with its depots installed (or none needed) and not disabled. `GetDLCCount` / `BGetDLCDataByIndex` list the PICS DLC with store names; `available` means the DLC has a store page. `GetCurrentGameLanguage`, `GetAppInstallDir` and `GetAppBuildId` come from Aurelia's appmanifest (language falls back to Aurelia's configured language).
- `ISteamAppTicket::GetAppOwnershipTicketData` copies the Steam-signed ownership ticket and reports where the AppID, SteamID and signature sit.
- `ISteamUtils`: `GetAppID`, `GetServerRealTime`, `GetIPCountry` (Steam's logon country), `IsOverlayEnabled` is always false.

Answers are cached per daemon connection, so per-frame checks don't reach Steam. When the connection is lost the cache is dropped and every call fails closed (false, 0, empty string, `k_EResultNoConnection`).

## Auth session tickets

`ISteamUser::GetAuthSessionTicket`, `GetAuthTicketForWebApi` and `CancelAuthTicket` (every table version that has them) ask the daemon, which builds the ticket from a Steam game connect token and registers it with Steam's AuthList. The ticket is copied to the game and `GetAuthSessionTicketResponse_t` (163) or `GetTicketForWebApiResponse_t` (168) is queued with `k_EResultOK` only after Steam acknowledged it. Without a daemon, a session or a game connect token the handle is `k_HAuthTicketInvalid` and the callback carries a failure (`k_EResultNoConnection` or `k_EResultFail`); a ticket that does not fit the game's buffer is cancelled at the daemon. Steam's verdicts on a ticket (someone validated or rejected it) arrive as daemon pushes and are queued as `ValidateAuthTicketResponse_t` (143) on the pipe that created the ticket. `CancelAuthTicket` only cancels handles this game received.

## In-game purchases

Steam shows the purchase prompt (`ISteamMicroTxn`, started by the game's server with `InitTxn`) in the overlay, which Aurelia does not have. The daemon receives the prompt instead, opens Steam's web checkout for the order in a browser (or logs the link), and the stand-in logs it too. After approving there, run `aurelia microtxn approve <order>` (or `deny`); the daemon tells the game, which then gets `MicroTxnAuthorizationResponse_t` (152) on every pipe with a user. `aurelia microtxn list` shows waiting orders. The game's server still has to finalize the order with Steam, which only succeeds if it was approved on the checkout page, so the CLI step cannot buy anything by itself.

Games that cannot finish a purchase this way:

- games that cancel an order when the authorization does not arrive within a short time (the web approval plus the CLI step takes longer than the overlay);
- games that wait for `GameOverlayActivated_t` before or after the prompt (the overlay never activates);
- games started while the daemon is offline (cached ownership only; no purchase prompts reach them);
- purchases made outside `ISteamMicroTxn`, for example store pages the game opens itself (they open in the browser).

## Tests

`cargo test` runs the unit tests, `tests/auth_tickets.rs` (session and web API tickets, verdicts, failures and cancels against a scripted fake daemon), `tests/licensing.rs` (every licensing call against a scripted fake daemon: owned, not owned and after the daemon hangs up), and `tests/load_so.rs`, which builds the cdylib with the `test-hooks` feature, loads it with `dlopen` the way `lsteamclient` does, creates a pipe and user through the `SteamClient020` vtable and receives a queued callback and a call result. The `test-hooks` feature adds `AureliaSteamworks_Test*` exports to queue callbacks; never ship a build with it.

## 32-bit build (`sdk32`)

`cargo build --release --target i686-unknown-linux-gnu` builds the i386 library for `~/.steam/sdk32/steamclient.so`. It needs the `i686-unknown-linux-gnu` Rust target and 32-bit glibc (`lib32-glibc` on Arch). `cargo test --workspace --target i686-unknown-linux-gnu` runs every test as a 32-bit process, including `tests/load_so.rs` against the i386 library.

Who loads it: 32-bit native Linux games, and Proton builds whose `lsteamclient` unix side is i386. Current Proton runs the unix side as x86_64 for 32-bit Windows games too (wow64), so those load `sdk64` and Proton converts callback layouts itself.

i386 rules the library follows:

- Methods use the Itanium C++ ABI on i386: cdecl with `this` as the first stack argument, so vtable functions are `extern "C"`. Linux has no thiscall.
- Structs such as `CSteamID` are returned in memory: the caller passes a hidden pointer before `this`, and the callee pops it (`ret $4`) and returns it in `eax`. `GetSteamID` and `GetAppOwner` get stubs that zero the `CSteamID`.
- Other unimplemented slots go through small assembly entries that check whether the first argument is one of our objects. If not and the second is, the call used a hidden struct pointer: the entry pops it and leaves the struct unwritten. This keeps the caller's stack intact on interfaces without a method table.
- `float` and `double` come back on the x87 stack. Methods classified as floating point get stubs that push 0.0. Interfaces without a method table cannot be classified, so a float method there still returns through `eax`; none of the tabled interfaces return floats.
- `CallbackMsg_t` is 16 bytes on i386 (4-byte packing, 4-byte pointer). `SteamAPICallCompleted_t` stays 16 bytes. Callback payloads use Linux packing on both architectures.
- The library assumes callers keep the stack 16-byte aligned at calls, as the current i386 psABI requires.

Aurelia's launcher has to place this file at `sdk32` the same way it places the 64-bit one at `sdk64`.

## Building for the Steam Runtime

Built against the build host's glibc and aimed at current distributions only. Inside Steam Runtime containers this still loads, because pressure-vessel uses the host glibc when it is newer than the runtime's.
