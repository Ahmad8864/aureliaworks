# aureliaworks

A stand-in for Valve's `steamclient.so`. Games load it through their own `steam_api` (and Proton games through `lsteamclient`), and it answers Steamworks calls with real responses from Steam's servers through the Aurelia daemon.

It is not an emulator. It never reports a game as owned without Steam's answer, and when the daemon is unreachable license checks fail.

Built as `libsteamclient.so`; Aurelia places it at `~/.steam/sdk64/steamclient.so` inside a private mount namespace per launch. For games run under plain Wine (and Wine on macOS) it also builds as a Windows DLL; see [Windows DLL](#windows-dll-plain-wine).

## Logging

Set `AURELIAWORKS_LOG=/path/to/file` to append the log to a file (the old name `AURELIA_STEAMWORKS_LOG` still works and logs a deprecation note); otherwise it goes to stderr. Calls to interfaces that are not implemented yet are logged once each, so the log shows what a game needs. During the first 60 seconds it also has `timing:` lines: how long the daemon took to accept the connection, the first answer to each request and every answer over 250 ms, and whether the game was blocked meanwhile. When a game creates `ISteamNetworking`, `ISteamNetworkingSockets` or `ISteamNetworkingMessages`, the log warns once that its multiplayer may not connect, since there is no Steam Datagram Relay and P2P only works over direct or ICE paths.

Set `AURELIAWORKS_TRACE=1` to log every interface call and its return value (`call #n version::method (slot i)`, then `ret #n … = value`). It is off by default and costs nothing then. The first 20 calls of a method are logged, then every 1000th. Not traced: interfaces without a method table, and the networking objects served directly by GameNetworkingSockets.

To compare the stand-in's answers with Valve's client method by method, see [docs/conformance.md](docs/conformance.md).

## Interfaces that need Valve's client

Some interfaces draw, record or stream inside Valve's client, which is not there. They answer "not available" on purpose and log that once per version:

| Interface | Answer |
| --- | --- |
| `ISteamHTMLSurface` | `Init` returns false; `CreateBrowser` finishes as a failed `HTML_BrowserReady_t` |
| `ISteamTimeline` | Marks go to an attached [launcher](docs/launcher-events.md), else nowhere; "does a recording exist" answers no |
| `ISteamVideo` | `GetVideoURL` and `GetOPFSettings` post a failed result; not broadcasting |
| `ISteamMusic`, `ISteamMusicRemote`, `ISteamRemotePlay` | Disabled, no sessions |
| `ISteamParentalSettings` | No lock active |
| `ISteamGameStats` | Sessions fail |
| `ISteamGameSearch` | Every call returns "offline" |
| `ISteamAppList` | No apps listed; name and folder lookups return -1 |

## What the skeleton does

- Exports `CreateInterface`, `Steam_BGetCallback`, `Steam_FreeLastCallback`, `Steam_GetAPICallResult`, `Steam_ReleaseThreadLocalMemory`, `Steam_IsKnownInterface` and `Steam_NotifyMissingInterface`.
- `CreateInterface` serves `SteamClient007` to `SteamClient023`. Pipes, users, `GetISteam*` and `GetISteamGenericInterface` work; other client methods are no-ops or stubs.
- Every other interface version with a slot table (or listed as known to Valve's client) gets an object whose methods are stubs. A stub returns 0 (false, `k_uAPICallInvalid`), so license checks fail closed, and logs `unimplemented: <version>::<method> (slot N)` once. Methods returning `const char *` get an empty string, never NULL, both in tabled versions and, by slot index, in tableless versions that have a public header (`TABLELESS_STRING_SLOTS`).
- Stubs for methods that return a C string (per the `STRING_RETURNS` table in the ABI crate, from a sweep of the SDK headers) return an empty string, never NULL; a unit test calls every string slot of every table and checks this.
- Proton's `lsteamclient` (`steamclient_init_registry`) is served: `GetSteamUILanguage` (Aurelia's language, `english` without a daemon), `GetAvailableGameLanguages` (PICS `supported_languages`, else the current language; IPC command 120), `BIsAppInstalled` and `GetAppInstallDir` for any app id from local appmanifests (BattlEye, EAC, voice and soundfont runtimes). `tests/proton_init.rs` replays that call sequence against a fake daemon.
- A version newer than the tables gets the nearest lower version of the same interface and logs `unknown interface X, serving Y instead` (Valve mostly appends methods). `SteamClient` versions and unknown interface names return null and log `missing interface: <version>`.
- User handles: `GetISteamGenericInterface` and the other `GetISteam*` getters need a user connected on that pipe, except for pipe-level interfaces (`SteamUtils*`, `SteamNetworkingUtils*`). The SDK's accessors fetch those with user 0 (`SteamInternal_FindOrCreateUserInterface( 0, ... )` in `isteamutils.h` / `isteamnetworkingutils.h`), so user 0 is accepted for them when the pipe exists. Per-user interfaces (`SteamUser`, `SteamApps`, `SteamFriends`, ...) still refuse user 0. `tests/steam_api_init.rs` replays the modern `SteamAPI_Init` fetches (client, pipe, user, `GetISteamUser`, `GetISteamUtils`, then every SDK accessor with the handle the SDK passes).
- Callbacks are queued per pipe and stay valid until `Steam_FreeLastCallback`. Finished API calls queue `SteamAPICallCompleted_t` (703) and are read with `Steam_GetAPICallResult` or `ISteamUtils::GetAPICallResult`, so both `SteamAPI_RunCallbacks` and manual dispatch work.

## Daemon IPC

`ConnectToGlobalUser` connects to the Aurelia daemon socket (`AURELIA_DAEMON_SOCKET`, else `$XDG_RUNTIME_DIR/aurelia-<uid>.sock`) and sends a hello with the app ID (`SteamAppId`, `SteamGameId` or `steam_appid.txt`) and pid. The daemon reports the game as playing and answers with the account's SteamID. If the daemon is unreachable, logged out or refuses the launch (another client is playing), `ConnectToGlobalUser` returns 0 and no interface is handed out. Releasing the last pipe hangs up, which clears the playing state.

The Windows DLL connects over loopback TCP instead (`AURELIAWORKS_DAEMON_TCP`), sending the launch token (`AURELIAWORKS_TOKEN`) as a `0x24` frame before the hello on every connect; a close before the welcome means the token was refused. The per-OS parts are `src/ipc_unix.rs` and `src/ipc_windows.rs`.

Requests carry the app ID, pipe and user; replies and pushed messages (auth ticket verdicts) come back on the same connection. A lost connection fails every pending and later request; nothing is answered locally. The wire format is described in `src/ipc.rs` and matches Aurelia's `src/daemon/steamworks.rs`.

## Licensing

Ownership, DLC and app tickets come from the daemon, never from local files or guesses:

- `ISteamUser`: `GetSteamID` (from the daemon's welcome), `BLoggedOn` (daemon status, cached 5 s), `RequestEncryptedAppTicket` / `GetEncryptedAppTicket` (Steam's encrypted ticket with the game's data; the call result is `EncryptedAppTicketResponse_t`).
- `ISteamApps`: `BIsSubscribed` and `BIsSubscribedApp` are true only when the daemon returns a Steam ownership ticket for that app and account. `BIsDlcInstalled` additionally needs the DLC in the game's PICS DLC list with its depots installed (or none needed) and not disabled. `GetDLCCount` / `BGetDLCDataByIndex` list the PICS DLC with store names; `available` means the DLC has a store page. `GetCurrentGameLanguage`, `GetAppInstallDir`, `GetAppBuildId` and `GetCurrentBetaName` come from Aurelia's appmanifest (language falls back to Aurelia's configured language; the beta name is the manifest's `BetaKey`, and the call returns false on the public branch).
- `ISteamApps::GetAppOwner` returns the family member who lent the game under Family Sharing, else the player. The daemon asks Steam's family group for the lender and appends the owner to the ownership ticket answer only when the request asks for it, so older libraries keep getting a bare ticket. Unknown owner, no license or no daemon return an invalid `CSteamID`.
- `ISteamApps::BIsSubscribedFromFamilySharing` is true when `GetAppOwner` names someone other than the player. `GetEarliestPurchaseUnixTime` is the earliest `time_created` of the account's own licences whose packages contain the app (IPC command 150; borrowed licences do not count, 0 when unknown).
- `GetInstalledDepots` lists the appmanifest's `InstalledDepots`, ascending (version 005 takes no app id and answers for the game).
- Betas: `GetNumBetas` and `GetBetaInfo` list the PICS branches without a password (IPC command 151), public first; flags are Default for `public`, Available for every listed branch, Selected for the appmanifest's branch and Installed when that branch is also installed. Password branches are not listed, since unlocking them is not known. `SetActiveBeta` switches the appmanifest to a listed branch, like `aurelia set-branch` (IPC command 152); `aurelia update` then downloads it. It fails while Valve's Steam holds the manifest.
- DLC: `InstallDLC` enables an owned DLC of the game (removes it from `DisabledDLC`, IPC command 153) and posts `DlcInstalled_t` when its content is already on disk; otherwise it logs a hint to run `aurelia install <dlc>`, because the stand-in does not download. `UninstallDLC` disables the DLC and keeps its files. `GetDlcDownloadProgress` is always false.
- `RequestAppProofOfPurchaseKey` and `RequestAllProofOfPurchaseKeys` post `AppProofOfPurchaseKeyResponse_t` with `k_EResultFail` at once (all: the game, each DLC, then app 0), so games that wait for a CD key do not stall; the `_OLD` call of versions 005 to 007 posts the older 248-byte layout.
- `GetFileDetails` hashes the local file (SHA-1, size) on a background thread and completes `FileDetailsResult_t`; Steam answers from the depot manifest instead, so a modified local file reports its own hash. Missing files and folders give `k_EResultFileNotFound`; without a daemon the result is `k_EResultNoConnection`.
- `GetLaunchCommandLine` returns `AURELIA_LAUNCH_COMMAND_LINE`, which `aurelia join` sets when it starts the game (the connect string, or `+connect_lobby <id>`). Aurelia does not take `steam://run` URLs, so `GetLaunchQueryParam` is always empty and `NewUrlLaunchParameters_t` is never posted; a running game gets joins as `GameRichPresenceJoinRequested_t` / `GameLobbyJoinRequested_t` instead.
- `MarkContentCorrupt` logs a hint to run `aurelia verify <app>` and returns true while connected; nothing is queued.
- Deliberate answers: `BIsLowViolence`, `BIsCybercafe`, `BIsSubscribedFromFreeWeekend` and `BIsVACBanned` are false (Aurelia does not track VAC bans or free weekends), `BIsTimedTrial` is false with zeroed outputs, `SetDlcContext` returns true and is ignored, `SetGamePerformanceSetting` and `SetGameRenderResolution` do nothing. `ISteamAppList` is not served yet.
- `ISteamAppTicket::GetAppOwnershipTicketData` copies the Steam-signed ownership ticket and reports where the AppID, SteamID and signature sit.
- `ISteamUtils`: `GetAppID`, `GetServerRealTime`, `GetIPCountry` (Steam's logon country), `IsOverlayEnabled` is true only while a launcher that draws an overlay is attached. `ShowGamepadTextInput` and `ShowFloatingGamepadTextInput` ask that launcher and return false without one.
- `ISteamUtils` also says honestly what is missing: `IsSteamRunningOnSteamDeck` and `IsSteamInBigPictureMode` are false, and `RunFrame` does nothing (callbacks are pumped by `Steam_BGetCallback`).
- `ISteamUser` account facts: `GetPlayerSteamLevel` (IPC 160) and the phone and two-factor answers (IPC 161, from Steam's logon push) are kept for ten minutes. `RequestStoreAuthURL` is IPC 162. `GetMarketEligibility` fails, since Aurelia does not know it. `GetDurationControl` reports no limits. `GetUserDataFolder` is the `local` folder beside the game's Cloud folder. `InitiateGameConnection` hands out an auth session ticket, and `TerminateGameConnection` cancels it.
- `ISteamUtils` local answers: `FilterText` copies the text unfiltered, `CheckFileSignature` reports no signatures, `GetCurrentBatteryPower` reads the kernel's power supplies (255 on mains). Idle times come from Wine's input state in the DLL; on Linux they are always 0 (active).
- `ISteamUtils::IsRunningOnSteamHardware` reports `k_ESteamHardwareTypeNone`.
- `SteamInput006`, `SteamInput007` and `SteamController008` have method tables but no Steam Input behind them, since controller remapping needs Valve's client. `Init` returns false, no controllers are connected, handles and origins are 0, strings are empty, and action data is all zeros, so games fall back to their own controller input.

Answers are cached per daemon connection, so per-frame checks don't reach Steam. When the connection is lost the cache is dropped and every call fails closed (false, 0, empty string, `k_EResultNoConnection`).

## Networking (feature `networking`, on by default)

`cargo build --release` embeds Valve's [GameNetworkingSockets](https://github.com/ValveSoftware/GameNetworkingSockets) (BSD-3-Clause, git submodule in `vendor/`, pinned commit; run `git submodule update --init` first). It is built as a static library with hidden symbols, so the `.so` still exports only the Steam entry points. `GetISteamGenericInterface` then hands out GNS's own objects for `SteamNetworkingSockets013`, `SteamNetworkingUtils004` and `SteamNetworkingMessages002`. `SteamNetworkingSockets002`-`012` and `SteamNetworkingUtils001`-`003` get vtables in their own method order whose slots call the same GNS objects (`src/gns_versions.cpp`); only methods whose signature changed have an adapter: `SendMessages` without the delete flag (failed messages are always released), `GetQuickConnectionStatus`, signaling without a virtual port (up to 008), `ReceiveMessagesOnListenSocket` over a poll group per listen socket (up to 006), calls without option arrays (up to 004) and the old config-value listing of Utils. All of them share one identity, which is the SteamID of the daemon session; without a session they are null. Connection, auth, relay and messages-session callbacks are copied into the pipe's callback queue whenever the game polls callbacks.

Only direct UDP and ICE work. There is no Steam Datagram Relay: `GetRelayNetworkStatus` reports `CannotTry`, as GNS does without SDR.

Certificates: when a game first gets a networking object, a background thread asks the daemon for a Steam-signed certificate (IPC command 110). The daemon keeps one Ed25519 key per account and app in memory, has Steam sign it with `ClientNetworkingCertRequest` (EMsg 5621/5622) and returns `CMsgSteamDatagramCertificateSigned` with the private key. The `.so` installs it into GNS (`src/gns_internal.cpp`, compiled into the GNS target through `src/gns_inject.cmake`), which sets the app id GNS checks certificates against and loads the cert with `SetCertificateAndPrivateKey` after checking that it names our SteamID and app. GNS's own `SetCertificate` cannot be used: it only reads the certificate body after checking the CA signature, and we have no trusted Steam CA chain. The thread renews two hours before expiry and backs off up to 10 minutes on failures; without a daemon there is no certificate (fail closed). Peer certificates: GNS already hardcodes Valve's master root key (`steamnetworkingsockets_certstore.h`, "Master Valve Key"), so only chains signed by it are trusted, and self-signed roots are refused. The `certs` from the daemon's `GetSDRConfig` answer (IPC command 116; that they are Valve's intermediate CA certs is inferred) go into the GNS cert store. Once at least one of them chains to the root and has not expired, peers must present a CA-signed certificate. Open-source GNS always allows unsigned peer certs, so `build.rs` copies `clientlib/steamnetworkingsockets_connections.cpp` from the submodule into `OUT_DIR` and changes only `AllowRemoteUnsignedCert`, to ask `AureliaRemoteUnsignedCert()` in `src/gns_internal.cpp`; the cmake hook swaps the copy in. The build fails if that code changes in GNS. Until a Steam CA is trusted, unsigned peers stay allowed, as before. `AURELIA_SDR_CERT_KEY_FORMAT=request` on the daemon sends a full `CMsgSteamDatagramCertificateRequest` instead of the raw 32-byte key, for checking which one Steam accepts.

Signaling: GNS gets a custom signaling factory (`k_ESteamNetworkingConfig_Callback_CreateConnectionSignaling`), so `ConnectP2P` and `ISteamNetworkingMessages` send their rendezvous blobs to the daemon (IPC command 115), which forwards them to the peer as `CMsgClientP2PConnectionInfo` (EMsg 5434, `rendezvous` field). Signals Steam delivers for the game's app come back as pushes (115, failures 116) and go into `ReceivedP2PCustomSignal`. That 5434 is the transport is inferred from the protos, not observed. ICE starts with private addresses only; then the daemon's `GetSDRConfig` answer (IPC command 116, cached per app for an hour) decides: a positive `p2p_share_ip` value for the logon country (or `default`) also allows public candidates. That reading of `p2p_share_ip` is also inferred. The config has no STUN list, and there is no default one on purpose: a public STUN server learns the player's IP address, and that server would be run by a third party, not Valve. Set `AURELIA_SDR_STUN=host:port,...` on the daemon to opt in. Without it, two players behind different NATs usually cannot connect; LAN, IPv6, forwarded ports and direct IP connections work.

Legacy P2P: `SteamNetworking003`-`006` (`SendP2PPacket`, `IsP2PPacketAvailable`, `ReadP2PPacket`, `AcceptP2PSessionWithUser`, `CloseP2PSessionWithUser`, `CloseP2PChannelWithUser`, `GetP2PSessionState`, `AllowP2PPacketRelay`) runs on GNS's `ISteamNetworkingMessages`, the way Valve's current client does: channels map to message channels, send types map to GNS send flags with auto-restarting sessions, and the next message per channel is read ahead so its size can be reported. GNS session requests and failures are also posted as `P2PSessionRequest_t` (1202) and `P2PSessionConnectFail_t` (1203, always `k_EP2PSessionErrorTimeout`) once a game uses the legacy interface. `AllowP2PPacketRelay` is accepted, but there is no relay. Version 003 has no channels and uses channel 0. The old socket API (`CreateListenSocket` and the rest, all there is in 001/002) stays stubbed: Steam deprecated it, and its wire format is not public, so it could not talk to a game running under Valve's client. Without a daemon session every call returns false. i686 builds have it too.

Build needs: cmake, perl, make and a C++17 compiler. Protobuf 3.21 (`protobuf-src`) and OpenSSL 3 (`openssl-src`) are built from source and linked statically; the version script keeps their symbols local, so the `.so` needs only glibc (`libc`, `libm`, `ld-linux`), `libstdc++` and `libgcc_s` and exports only the seven Steam entry points. It therefore loads inside Steam Runtime containers, and a game that ships its own GameNetworkingSockets or uses the host's `libprotobuf` does not clash with it (no duplicate protobuf descriptors). Linux x86_64 and i686; for i686 `build.rs` compiles protobuf's runtime a second time with `-m32`, because `protobuf-src` only builds for the host. The link runs with `-z defs`, so a missing symbol fails the build instead of the game. `--no-default-features` builds without networking.

`tests/static_deps.rs` checks the dependencies and exports with `readelf`/`nm`, loads the library in a bubblewrap sandbox that contains only those system libraries, and loads two copies next to the host's `libprotobuf`.

## Steam Cloud (`ISteamRemoteStorage`)

The file methods work on the app's Cloud folder that the daemon names (`<Steam>/userdata/<account>/<app>/remote`), the same folder Aurelia's launch sync downloads into before the game starts and uploads from after it exits. Conflicts are left to that sync, which never overwrites a diverged file and reports it instead.

`GetQuota` reports the app's Cloud quota from PICS (`ufs/quota`) as the total and that quota minus the bytes in the Cloud folder as available. It returns false when the app has no quota or the daemon is unreachable; versions before 014 get the values clamped to `int32`.

- Reads (`FileRead`, `FileExists`, `GetFileSize`, `GetFileTimestamp`, `GetFileCount`, `GetFileNameAndSize`) always work while the daemon has a session.
- Writes are on by default; `aurelia config aureliaworks --cloud-write off` makes `FileWrite` and `FileDelete` fail. `FileWrite` writes atomically and new files are uploaded by the after-exit sync.
- `FileDelete` removes the local file and asks the daemon to delete the Cloud copy; both need the write switch. `FileForget` is refused, because a kept local file would be uploaded again after exit.
- `FileShare` uploads the file if needed and completes with `RemoteStorageFileShareResult_t`. `UGCDownload` and `UGCDownloadToLocation` fetch a shared file through the daemon; `GetUGCDownloadProgress`, `GetUGCDetails` and `UGCRead` read it.
- The old Workshop methods (`PublishWorkshopFile`, `UpdatePublishedFile*`, `GetPublishedFileDetails`, the `Enumerate*` calls, votes and subscriptions) complete with their own callbacks. Publishing is on by default; `--workshop-publish off` makes it fail. `UpdatePublishedFile` of version 005 takes a struct by value and stays a stub.
- Without the daemon every call fails (false, 0 or an empty name).

## HTTP (`ISteamHTTP`)

`STEAMHTTP_INTERFACE_VERSION001` to `003` send the game's requests through the daemon, so the `.so` has no HTTP stack and Aurelia's proxy setting applies. The request is built locally (method, URL, headers, GET or POST parameters, raw body, timeouts, certificate check, cookie container) and sent as one `HTTP_SEND` (IPC command 140); the daemon answers once the response headers are in. The `.so` then pulls the body with `HTTP_READ` (141) in 256 KiB chunks and drops a released request's transfer with `HTTP_CANCEL` (142).

- `SendHTTPRequest` finishes with `HTTPRequestCompleted_t` (2101) as call result and callback. `SendHTTPRequestAndStreamResponse` also posts `HTTPRequestHeadersReceived_t` (2102) and one `HTTPRequestDataReceived_t` (2103) per chunk, read with `GetHTTPStreamingResponseBodyData`.
- `m_bRequestSuccessful` is true when a server answered, whatever the status code. A transport failure, a timeout (`GetHTTPRequestWasTimedOut`) or a missing daemon complete with it false: requests fail closed and nothing is answered locally. Daemons without HTTP support are logged once.
- Call results accept the 20-byte `HTTPRequestCompleted_t` of SDKs before 1.32; `001` objects get 20 bytes.
- GET, HEAD, DELETE and OPTIONS put parameters into the query; POST, PUT and PATCH send them form-encoded unless a raw body is set. The user agent is `Valve/Steam HTTP Client 1.0` plus `SetHTTPRequestUserAgentInfo`; a `User-Agent` header is refused. Header values with line breaks are refused.
- Certificates are checked unless the game turns it off with `SetHTTPRequestRequiresVerifiedCertificate`. Without `SetHTTPRequestNetworkActivityTimeout` a transfer times out after 60 s without progress; `SetHTTPRequestAbsoluteTimeoutMS` caps the whole transfer.
- Cookie containers live in the `.so`: `SetCookie` and, for containers that allow it, the response's `Set-Cookie` headers fill them, and matching cookies (domain and path) are sent as a `Cookie` header.
- Only `http` and `https` URLs are accepted. Bodies are kept up to 256 MiB and raw request bodies up to 15 MiB; the daemon keeps at most 64 open transfers per game.

## Lobbies (`ISteamMatchmaking`)

`SteamMatchMaking009` lobbies are real Steam lobbies: the daemon sends the CM matchmaking messages for create, join, leave, list (with string, numerical, near-value, slots and distance filters and a result count), lobby and member data, and chat. Steam's lobby data, member join/leave and chat broadcasts come back as `LobbyDataUpdate_t`, `LobbyChatUpdate_t` and `LobbyChatMsg_t`; `CreateLobby`, `JoinLobby` and `RequestLobbyList` finish as call results (`LobbyCreated_t`, `LobbyEnter_t`, `LobbyMatchList_t`), and a created lobby also posts `LobbyEnter_t`. Only the owner can change lobby data, type or member limit. Lobbies the game is in are left when it disconnects. `SetLobbyOwner`, `SetLobbyGameServer`, `SetLinkedLobby` (IPC 165-167) and `SetLobbyJoinable` work for the lobby's owner; a game server set on a lobby is announced once per change as `LobbyGameCreated_t`. Favorite and recent servers come from `serverbrowser_hist.vdf` in app 7's Cloud (IPC 168/169); changes need `--cloud-write on` and are undone locally when refused. Older interface versions are not implemented yet.

## Inventory (`ISteamInventory`)

`STEAMINVENTORY_INTERFACE_V001` to `V003` use Steam's Inventory service through the daemon (IPC 205), always for the running game and the signed-in account.

- **Reading** always works: all items, items by ID, item and definition properties (in the game's language), promo items on offer, prices in the account's currency, `InspectItem`. `SteamInventoryFullUpdate_t` is only posted when the inventory changed.
- **Changes** are permanent, so `--stats-writes off` blocks them, like achievements: consume, exchange, split and combine stacks, promo items, playtime drops, item properties. With the switch off the result finishes as failed and the log says why.
- **Purchases** (`StartPurchase`) open Steam's checkout in a browser or go to an attached [launcher](docs/launcher-events.md). Nothing is bought without that approval. The stand-in then asks every 5 s, for up to 10 minutes, whether Steam has delivered the items, and posts them as a new result.

Prices given only as Valve price points are known in US dollars alone. `SerializeResult` and `DeserializeResult` return false, because the signed form is not known; `GenerateItems` is refused and `TradeItems`, which Valve dropped, returns false. Items that arrive while no call is running (`NotifyNewItems`) show up with the next `GetAllItems`.

## Server browser (`ISteamMatchmakingServers`)

`SteamMatchMakingServers002` and `003` work. Every server is asked directly over UDP (Valve's A2S queries, 64 at a time, 2.5 s each), and the game's response objects are called on the thread that polls callbacks.

| List | Where the servers come from |
| --- | --- |
| Internet, spectator | Steam's server directory through the daemon (IPC 215), at most 1000, with the game's filters |
| Favorites, history | The same Cloud list as `ISteamMatchmaking` |
| Friends | Servers of friends in the same game (IPC 216) |
| LAN | A broadcast to ports 27015-27020 |

`PingServer`, `PlayerDetails` and `ServerRules` query one server. The filters `gametagsand`, `gametagsnor`, `gamedataand`, `gamedatanor`, `notfull` and `hasplayers` are sent under the names Valve documents for its directory; favorites, history and friends lists ignore filters. `ServerFriends` always answers "failed", and `SteamMatchMakingServers001`, which has no request handles, stays a stub.

## Game servers (`ISteamGameServer`, `ISteamGameServerStats`)

`CreateLocalUser` gives a process its own game server pipe, next to the player's or without one. The server's Steam session lives in the daemon (IPC 217, pushes too), one per game connection, with the game's server token or anonymously. It ends when the game disconnects.

| Part | Behaviour |
| --- | --- |
| Versions | `SteamGameServer002` to `015` and `SteamMasterServerUpdater001`; old account and password logons become anonymous ones |
| Logon | `SteamServersConnected_t`, `SteamServerConnectFailure_t` or `SteamServersDisconnected_t`. Lost sessions are retried after 5 s, doubling up to 5 min; refused tokens are not |
| Server list | Only after `SetAdvertiseServerActive` (or `EnableHeartbeats`, `SetActive`). Changes are sent at most once a second |
| Queries | Info, players and rules, with Valve's challenge first. On the game's own socket through `HandleIncomingPacket` and `GetNextOutgoingPacket`, or on the query port given to `InitGameServer`, which fails when that port is taken |
| Players | Tickets are checked by Steam in the server's session. The old `SendUserConnectAndAuthenticate` path posts `GSClientApprove_t` and `GSClientKick_t` |
| Player stats | Read always; setting and storing unless `--stats-writes off` |

Still stubs: `RequestUserGroupStatus`, `GetServerReputation`, `AssociateWithClan`, `ComputeNewPlayerCompatibility`, `GetGameplayStats`, `UpdateUserAvgRateStat` and Steam2 logins. Networking interfaces taken from a server pipe use the player's identity, not the server's.

## Auth session tickets

`ISteamUser::GetAuthSessionTicket`, `GetAuthTicketForWebApi` and `CancelAuthTicket` (every table version that has them) ask the daemon, which builds the ticket from a Steam game connect token and registers it with Steam's AuthList. The ticket is copied to the game and `GetAuthSessionTicketResponse_t` (163) or `GetTicketForWebApiResponse_t` (168) is queued with `k_EResultOK` only after Steam acknowledged it. Without a daemon, a session or a game connect token the handle is `k_HAuthTicketInvalid` and the callback carries a failure (`k_EResultNoConnection` or `k_EResultFail`); a ticket that does not fit the game's buffer is cancelled at the daemon. Steam's verdicts on a ticket (someone validated or rejected it) arrive as daemon pushes and are queued as `ValidateAuthTicketResponse_t` (143) on the pipe that created the ticket. `CancelAuthTicket` only cancels handles this game received.

Tickets from other players: `BeginAuthSession` sends the ticket and the claimed SteamID to the daemon (IPC command 9). The daemon checks it locally: the session ticket must parse, its game connect token and the Steam-signed ownership ticket inside must name that SteamID, the RSA signature must verify with Steam's public key, the app must be the game's (`k_EBeginAuthSessionResultGameMismatch`) and the ownership ticket must not have expired (`k_EBeginAuthSessionResultExpiredTicket`); anything else is `k_EBeginAuthSessionResultInvalidTicket`, and a second ticket for a SteamID that already has a session is `k_EBeginAuthSessionResultDuplicateRequest`. A ticket that passes is also listed in Steam's AuthList as a received ticket, so Steam's verdict can come back later. Every begun session posts `ValidateAuthTicketResponse_t` (143) with `k_EAuthSessionResponseOK` right away; when Steam later rejects the ticket, another 143 carries Steam's response and the session ends (a different owner from Steam, for Family Sharing, is posted the same way). `EndAuthSession` drops the session and unlists the ticket (IPC command 10). `UserHasLicenseForApp` answers from the session table for other players (`HasLicense` for the game and the DLC listed in their ownership ticket, `NoAuth` for unknown users) and from ownership for the player. Without a daemon, or with one that does not know command 9, every ticket is refused as invalid. Offline, the daemon still checks tickets but cannot list them.

## Losing and regaining Steam

The daemon checks the session of every connected game. When it is lost the game gets `SteamServersDisconnected_t` (103), and `SteamServersConnected_t` (101) once the same account is back; a game that started offline gets `SteamServerConnectFailure_t` (102) first. The connection to the daemon stays open through all of this. While a game runs, the daemon tries to log on again after 30 s, then at doubling intervals up to 10 minutes, and not at all after Steam refused the login. If the daemon itself stops, the game gets 103 and stays offline until it is restarted.

Offline, `RequestCurrentStats` answers with the last stats the daemon saw for that account and game, and `StoreStats` (unless `--stats-writes off`) is queued. The queue is sent when Steam is back, also after the game has closed, and only adds to what Steam has: achievements unlocked elsewhere stay unlocked. After five refusals by Steam the queue is dropped with a warning in the log.

## Stats and achievements

`ISteamUserStats` versions 003 to 013 read the user's stats, achievements and achievement names from Steam through the daemon (`ClientGetUserStats` with the game's schema). `RequestCurrentStats` posts `UserStatsReceived_t`; version 013, which has no `RequestCurrentStats`, fetches when the game gets the interface. `RequestUserStats` reads another user's stats as an API call. `GetStat` checks the stat type like Steam does.

Writes (`SetStat`, `SetAchievement`, `ClearAchievement`, `StoreStats`) work by default. With `aurelia config aureliaworks --stats-writes off` they return false and nothing is sent, which can make games unstable. `StoreStats` sends the changed stats and achievement masks with `ClientStoreUserStats2`, then posts `UserStatsStored_t` and one `UserAchievementStored_t` per new unlock. Values Steam rejects are reverted. `ResetAllStats` always returns false so a game can't wipe the account. `IndicateAchievementProgress` posts `UserAchievementStored_t` with the progress for a locked achievement; nothing is sent to Steam.

Global data, all as API calls answered by Steam through the daemon:

- `RequestGlobalStats` asks Steam for the aggregated stats (`ClientUGSGetGlobalStats`, up to 60 days) and posts `GlobalStatsReceived_t`. `GetGlobalStat` returns the newest day's value and `GetGlobalStatHistory` the days newest first. Stat names come from the user's schema, so `RequestCurrentStats` has to finish first, as the SDK requires. Integer stats read as `int64`; float stats are read as the raw bits of a `double`. How Steam fills days and totals has not been checked against a live game yet.
- `RequestGlobalAchievementPercentages` reads the rarity from `Player.GetGameAchievements` and posts `GlobalAchievementPercentagesReady_t`; `GetMostAchievedAchievementInfo`, `GetNextMostAchievedAchievementInfo` and `GetAchievementAchievedPercent` iterate it, most achieved first.
- `GetAchievementIcon` returns 0 while the daemon downloads the achieved or locked icon from Steam's CDN, then posts `UserAchievementIconFetched_t` with a handle for `ISteamUtils::GetImageRGBA` (0 if there is no icon).
- Leaderboards use the CM `ClientLBS*` messages: `FindLeaderboard`, `FindOrCreateLeaderboard`, `DownloadLeaderboardEntries`, `DownloadLeaderboardEntriesForUsers` (up to 100 users) and `GetDownloadedLeaderboardEntry` (20-byte entries before version 008, 28 bytes with the UGC handle after). `FindOrCreateLeaderboard` only creates a missing board, and `UploadLeaderboardScore` only uploads, when stats writes are on; otherwise the find just looks up and the upload fails with `m_bSuccess` 0. Version 005 uploads keep the best score. `AttachLeaderboardUGC` (IPC 164) also needs stats writes on. `GetNumberOfCurrentPlayers` asks Steam (IPC 163).

Without the daemon every getter returns false, 0 or -1, and API calls complete as failed.

## Friends

`ISteamFriends` (`SteamFriends002`–`018`) answers from the daemon's friends roster: `GetPersonaName`, `GetPersonaState`, `GetFriendCount`, `GetFriendByIndex`, `HasFriend`, `GetFriendRelationship`, `GetFriendPersonaState`, `GetFriendPersonaName` and `GetFriendGamePlayed` (game ID only). The roster is cached for 10 s per connection.

Groups come with the same roster but never count as friends: `GetClanCount`, `GetClanByIndex`, `GetClanName`, `RequestClanOfficerList` (Steam names only the number of officers), `DownloadClanActivityCounts` and `GetClanActivityCounts`. `RequestUserInformation` and `GetFriendSteamLevel` ask Steam and post `PersonaStateChange_t` with the answer. `SetPlayedWith` and the coplay getters use Steam's own recent-players file, `userdata/<account>/config/coplay_<id>.vdf`. `SetPersonaName` (012 and later) is refused with `k_EResultAccessDenied`, and `RequestEquippedProfileItems` finishes with `k_EResultFail`. Group tags, owners, officer names and group chat are not implemented.

Rich presence: `SetRichPresence` and `ClearRichPresence` keep the game's keys locally (Steam's limits: 30 keys, 63-byte keys, 255-byte values) and send the full set to the daemon when it changes, which uploads it to Steam for this game. `RequestFriendRichPresence` asks Steam through the daemon and queues `FriendRichPresenceUpdate_t` (336) when the answer arrives; `GetFriendRichPresence` and the key enumeration read that cache (or the game's own keys for the user's SteamID).

There is no overlay of our own. A launcher that runs `aurelia overlay <APPID>` receives overlay dialogs, text input, achievements, timeline marks and purchase prompts, and answers for the user: see [docs/launcher-events.md](docs/launcher-events.md). Without one, `ActivateGameOverlayToWebPage`, `ActivateGameOverlayToStore` and the profile/achievement dialogs ask the daemon to open the page in a browser (http and https only; the daemon logs the URL when it cannot); other dialogs only log a hint.

Avatars: `GetSmallFriendAvatar`, `GetMediumFriendAvatar` and `GetLargeFriendAvatar` return -1 while the daemon downloads the avatar from Steam's CDN (by the persona's avatar hash) and decodes it, then post `AvatarImageLoaded_t`; later calls return the image handle for `ISteamUtils::GetImageSize` and `GetImageRGBA`. A user without an avatar, or a failed download, gives 0; a failed download is tried once more after the daemon connection is re-established. Achievement icons work the same way.

Changes: the daemon diffs Steam's persona broadcasts and pushes them, so games get `PersonaStateChange_t` (name, status, online/offline, game, avatar) and, after a rich presence change, `FriendRichPresenceUpdate_t` once the new keys are fetched. Every overlay call that opens the browser instead posts `GameOverlayActivated_t` with active 1 and then 0, so games that pause behind the overlay resume.

## Voice

`ISteamUser` voice (versions 011 to 023) works without Steam's servers. `StartVoiceRecording` opens the default recording device through `libpulse-simple.so.0` (PulseAudio, or PipeWire's PulseAudio server); the library is loaded when a game first records. Silence is dropped, speech is encoded with Opus at 24 kHz, and `GetVoice` returns Steam's packet format, so players on the real client should hear it and the other way round. That is built from public descriptions of the format and has not been tried against the real client. `StopVoiceRecording` records for another 250 ms. `GetVoice` hands out as many whole frames as fit the buffer, and up to 5 s wait for a slow game.

`DecompressVoice` decodes per speaker, conceals up to 10 lost frames and resamples to the requested rate (11025 Hz before version 015). Packets from very old clients (SILK) return `k_EVoiceResultUnsupportedCodec`. Without a microphone or the library, games get `k_EVoiceResultNoData` and the log says why. The Windows DLL decodes but does not record.

## In-game purchases

Steam shows the purchase prompt (`ISteamMicroTxn`, started by the game's server with `InitTxn`) in the overlay, which Aurelia does not have. The daemon receives the prompt instead, opens Steam's web checkout for the order in a browser (or logs the link), and the stand-in logs it too. After approving there, run `aurelia microtxn approve <order>` (or `deny`); the daemon tells the game, which then gets `MicroTxnAuthorizationResponse_t` (152) on every pipe with a user. `aurelia microtxn list` shows waiting orders. The game's server still has to finalize the order with Steam, which only succeeds if it was approved on the checkout page, so the CLI step cannot buy anything by itself.

Games that cannot finish a purchase this way:

- games that cancel an order when the authorization does not arrive within a short time (the web approval plus the CLI step takes longer than the overlay);
- games that wait for `GameOverlayActivated_t` before or after the prompt (the overlay never activates);
- games playing while Steam is unreachable (no purchase prompts reach them until the session is back);
- purchases made outside `ISteamMicroTxn`, for example store pages the game opens itself (they open in the browser).

## Workshop

All `ISteamUGC` versions (001 to 021) answer through the daemon:

- Queries: `CreateQueryAllUGCRequest` (page or cursor), `CreateQueryUGCDetailsRequest`, and `CreateQueryUserUGCRequest` for the player's own subscribed list and any account's published list (`PublishedFile.GetUserFiles`). `SetSearchText`, `AddRequiredTag` and `AddExcludedTag` shape the query; output-only setters are accepted. `SendQueryUGCRequest` completes with `SteamUGCQueryCompleted_t`, and `GetQueryUGCResult` fills `SteamUGCDetails_t` from `PublishedFile.QueryFiles` / `GetDetails`. `GetQueryUGCMetadata`, `GetQueryUGCPreviewURL`, the key-value tag getters (by index and by key) and the additional-preview getters (version 008 and later) read the same answer. Favorited and followed lists work too. The voted, will-vote-later and used-or-played lists return `k_UGCQueryHandleInvalid`, and the sort order of user lists is ignored.
- `SubscribeItem` / `UnsubscribeItem` change the real subscription. `GetNumSubscribedItems` and `GetSubscribedItems` read it. The list is read once per connection; changes the game makes are added to it directly.
- As with Steam, a subscribed item downloads by itself: after `SubscribeItem`, and for every subscribed item that isn't installed when the game first reads its list. Items download one at a time, with the same callbacks as `DownloadItem`. Installed but outdated items are only updated when the game calls `DownloadItem`.
- `GetItemState`, `GetItemInstallInfo` and `GetItemDownloadInfo` read Aurelia's `appworkshop_<appid>.acf` and the content folder; `NeedsUpdate` compares the installed manifest with Steam's. Answers are cached for 2 s per item (not while downloading), and subscribing or downloading drops the entry.
- `DownloadItem` has the daemon download the item with Aurelia's Workshop installer; the daemon pushes the result and the game gets `DownloadItemResult_t` and, on success, `ItemInstalled_t`.

- Publishing is on by default; `aurelia config aureliaworks --workshop-publish off` makes it fail. `CreateItem` makes a private item; `StartItemUpdate` up to `SubmitItemUpdate` send title, description, language, metadata, tags, visibility, change note, key-value tags, content folder, preview image, additional previews, content descriptors and game version ranges. The daemon builds and uploads the content; `GetItemUpdateProgress` follows it. A missing content folder or preview makes the submit fail with `k_EResultFileNotFound` and changes nothing. Symbolic links in a content folder are skipped.

Struct sizes follow the interface version, because `SteamUGCQueryCompleted_t`, `SteamUGCDetails_t` and `ItemInstalled_t` grew over SDK releases. The layouts of 001 to 003, 011 and 019 are inferred from SDK header comments, not probed. Versions 002, 003 and 011 declare some methods with other parameters and get their own implementations.

Votes, favorites, playtime tracking, item and app dependencies and `DeleteItem` go through typed daemon calls for the running game. `DeleteItem` fails with `--workshop-publish off`. `BInitWorkshopForGameServer` stays a stub.

With publishing off, `CreateItem` and `SubmitItemUpdate` fail with `k_EResultFail`.

## Game Coordinator

`SteamGameCoordinator001` relays messages between the game and its own coordinator (`CMsgGCClient`, IPC 201). The daemon sets the app ID, so a game can't reach another game's coordinator, and neither side reads the payload. Incoming messages are queued per pipe and announced with `GCMessageAvailable_t` (1701); a message Steam did not take posts `GCMessageFailed_t` (1702). Messages are limited to 4 MiB.

## Screenshots

`WriteScreenshot` and `AddScreenshotToLibrary` (JPEG, PNG or TGA) store the picture where Valve's client keeps it: `userdata/<account>/760/remote/<appid>/screenshots`, with a thumbnail and an entry in `screenshots.vdf`, so Steam shows it and can upload it later. Aurelia uploads nothing. While Steam is running its list is left alone, because Steam would overwrite it; the picture is still saved. `ScreenshotReady_t` (2301) reports the result. `TriggerScreenshot` posts `ScreenshotRequested_t` (2302) only to games that hooked screenshots. `SetLocation`, `TagUser`, `TagPublishedFile` and `AddVRScreenshotToLibrary` stay stubs.

## Parties and followers

`ISteamParties` creates, joins, resizes and destroys beacons through the daemon. `GetNumActiveBeacons` and `GetNumAvailableBeaconLocations` answer 0, and the reservation callback (5303) is never posted.

`GetFollowerCount`, `IsFollowing` and `EnumerateFollowingList` complete with callbacks 344 to 346.

## Invites and joining

`ISteamFriends::InviteUserToGame` sends a real Steam game invite through the daemon (`CMsgClientInviteToGame`), and `ISteamMatchmaking::InviteUserToLobby` sends a lobby invite (`CMsgClientMMSInviteToLobby`). Both return false without a daemon or when Steam's side fails.

`aurelia join <friend>` is the "Join Game" button: it uses `--lobby`/`--connect` if given, else the friend's lobby, else the `connect` key of their rich presence. When the game already runs with the stand-in, the daemon pushes the request and the game gets `GameLobbyJoinRequested_t` or `GameRichPresenceJoinRequested_t`; otherwise Aurelia starts it with `+connect_lobby <id>` or the connect string as arguments.

## Tests

`cargo test` (networking included; `--no-default-features` skips the GNS tests) runs the unit tests, `tests/friends.rs` (roster, rich presence and overlay fallback against a scripted fake daemon), `tests/auth_tickets.rs` (session and web API tickets, verdicts, failures and cancels against a scripted fake daemon), `tests/licensing.rs` (every licensing call against a scripted fake daemon: owned, not owned and after the daemon hangs up), and `tests/load_so.rs`, which builds the cdylib with the `test-hooks` feature, loads it with `dlopen` the way `lsteamclient` does, creates a pipe and user through the `SteamClient020` vtable and receives a queued callback and a call result. The `test-hooks` feature adds `Aureliaworks_Test*` exports to queue callbacks; never ship a build with it.

## 32-bit build (`sdk32`)

`cargo build --release --target i686-unknown-linux-gnu` builds the i386 library for `~/.steam/sdk32/steamclient.so`. It needs the `i686-unknown-linux-gnu` Rust target and 32-bit glibc, libgcc and libstdc++ (`lib32-glibc`, `lib32-gcc-libs` on Arch). `cargo test --workspace --target i686-unknown-linux-gnu` runs every test as a 32-bit process, including `tests/load_so.rs` against the i386 library.

Who loads it: 32-bit native Linux games, and Proton builds whose `lsteamclient` unix side is i386. Current Proton runs the unix side as x86_64 for 32-bit Windows games too (wow64), so those load `sdk64` and Proton converts callback layouts itself.

i386 rules the library follows:

- Methods use the Itanium C++ ABI on i386: cdecl with `this` as the first stack argument, so vtable functions are `extern "C"`. Linux has no thiscall.
- Structs such as `CSteamID` are returned in memory: the caller passes a hidden pointer before `this`, and the callee pops it (`ret $4`) and returns it in `eax`. Unimplemented `CSteamID` methods get stubs that zero it.
- Other unimplemented slots go through small assembly entries that check whether the first argument is one of our objects. If not and the second is, the call used a hidden struct pointer: the entry pops it and leaves the struct unwritten. This keeps the caller's stack intact on interfaces without a method table.
- `float` and `double` come back on the x87 stack. Methods classified as floating point get stubs that push 0.0. Interfaces without a method table cannot be classified, so a float method there still returns through `eax`; none of the tabled interfaces return floats.
- `CallbackMsg_t` is 16 bytes on i386 (4-byte packing, 4-byte pointer). `SteamAPICallCompleted_t` stays 16 bytes. Callback payloads use Linux packing on both architectures.
- The library assumes callers keep the stack 16-byte aligned at calls, as the current i386 psABI requires.

Aurelia's launcher has to place this file at `sdk32` the same way it places the 64-bit one at `sdk64`.

## Windows DLL (plain Wine)

```
cargo build --release --target x86_64-pc-windows-gnu
```

This needs the `x86_64-pc-windows-gnu` Rust target and the mingw-w64 toolchain (`x86_64-w64-mingw32-gcc`). It writes two files to `target/x86_64-pc-windows-gnu/release/`:

- `steamclient.dll`. Cargo can't rename a cdylib per target. `aurelia config aureliaworks --path <checkout>` finds the file and installs it as `win64/steamclient64.dll`, using the PE machine field to tell it's x86_64. For a hand test, copy it to `steamclient64.dll`.
- `aureliaworks-host.exe`. This helper keeps `HKCU\Software\Valve\Steam\ActiveProcess\pid` pointing at a live process while the game runs, so `SteamAPI_IsSteamRunning` passes.

Differences from the `.so`:

- **Daemon connection.** It uses TCP with a token, as described above.
- **Paths.** Daemon paths (the Cloud folder, install and Workshop folders) are rewritten to `Z:\` paths.
- **Calling convention.** Methods use the Microsoft x64 convention. A method that returns a struct takes a hidden result pointer, and the DLL handles that (`src/sret.rs`).
- **Callback layout.** Callback structs use Valve's Windows 8-byte packing (`src/pack.rs`).
- **Networking.** It is built without GameNetworkingSockets, so the networking interfaces are stubs.
- **32-bit.** There is no 32-bit DLL yet.

`tests/wine_dll.rs` loads the DLL and runs the host under Wine. It uses a throwaway prefix in `~/.cache/aureliaworks-wine-e2e` and a fake TCP daemon. It skips when `wine` or `x86_64-w64-mingw32-gcc` is missing.

Details, the launch contract with Aurelia, and what is verified versus inferred are in `docs/windows-dll.md`.

## Releases

Pushing a `v*` tag that matches the version in `Cargo.toml` runs `.github/workflows/release.yml`. It builds these files on Ubuntu 24.04 and attaches them to a GitHub Release:

- `aureliaworks_linux_x86_64.so` (`sdk64`) and `aureliaworks_linux_i686.so` (`sdk32`)
- `aureliaworks_windows_x86_64.dll` and `aureliaworks-host.exe`, for games under plain Wine and on macOS. Keep the helper's name: Aurelia accepts it only as `aureliaworks-host.exe`.
- `SHA256SUMS`, with its cosign signature in `SHA256SUMS.sig` and `SHA256SUMS.pem`

Check the downloads, then install each file with its own `--path`:

```
sha256sum --check --ignore-missing SHA256SUMS
aurelia config aureliaworks --path aureliaworks_linux_x86_64.so
```

## Building for the Steam Runtime

Built against the build host's glibc and aimed at current distributions only. Inside Steam Runtime containers this still loads, because pressure-vessel uses the host glibc when it is newer than the runtime's.
