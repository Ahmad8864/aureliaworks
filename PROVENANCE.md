# Provenance of ABI facts

Every declaration in the `aurelia-steamworks-abi` crate (`abi/src/lib.rs`) is written by hand. No text from the Steamworks SDK, `steam_api.json` or gbe_fork's SDK copy is included. The facts below were looked up in other sources and checked like this:

| Fact | Checked against |
|---|---|
| `CallbackMsg_t` layout (20 bytes, 4-byte packing on Linux) | A C++ probe compiled against gbe_fork `sdk/steam` headers with g++ on x86_64 |
| `SteamAPICallCompleted_t` layout (16 bytes) and callback ID 703 | The same probe |
| Method order for `SteamClient007`–`023`, `SteamUser009`–`023`, `STEAMAPPS_INTERFACE_VERSION002`–`009`, `SteamUtils002`–`011`, `STEAMAPPTICKET_INTERFACE_VERSION001` | gbe_fork `sdk/steam/isteam<family>NNN.h` (unnumbered header for the newest), names only. Version strings for older headers follow the family naming convention |
| Interface version strings Valve's client knows | gbe_fork `dll/client_known_interfaces.cpp`, which is a dump of Valve's client |
| Library exports that loaders resolve | Proton `lsteamclient/unixlib.cpp` (`steamclient_init`) |
| Parameters of those exports (`Steam_BGetCallback`, `Steam_GetAPICallResult`, ...) | gbe_fork `dll/dll.cpp` export definitions |
| `ISteamClient` method parameters for `SteamClient007`–`023` (pipe, user and version order of `GetISteam*`, `GetISteamUtils` taking only a pipe) | gbe_fork `sdk/steam/isteamclient<NNN>.h` |
| i386 layouts: `CallbackMsg_t` 16 bytes (`m_cubParam` at 12), `SteamAPICallCompleted_t` 16 bytes, `CSteamID` 8 bytes | A C++ probe compiled against gbe_fork `sdk/steam` headers with `g++ -m32` (static asserts) |
| i386 struct return: hidden pointer before `this`, callee pops it with `ret $4`, returns it in `eax` | The same probe compiled to assembly with `g++ -m32 -O2 -S`; matches the i386 System V psABI |
| `GetSteamID` (`SteamUser*`) and `GetAppOwner` (`STEAMAPPS_INTERFACE_VERSION*`) return `CSteamID`; no other method of a tabled interface returns a struct or a float | gbe_fork `sdk/steam/isteamuser*.h`, `isteamapps*.h`, `isteamutils*.h`, `isteamclient*.h`, `isteamappticket.h` return types, searched with grep |
| Proton picks `sdk32` only for an i386 unix side; x86_64 serves wow64 games | Proton `lsteamclient/unixlib.cpp` (`steamclient_init`, `STEAM_ARCH`) |
| `EncryptedAppTicketResponse_t`: callback ID 154, 4 bytes (`EResult`), same on i386 and x86_64 | A C++ probe compiled against gbe_fork `sdk/steam` headers with `g++` and `g++ -m32` (static asserts) |
| Parameters of `GetSteamID`, `BLoggedOn`, `RequestEncryptedAppTicket`, `GetEncryptedAppTicket` (SteamUser*), `BIsSubscribed`, `BIsSubscribedApp`, `BIsDlcInstalled`, `GetDLCCount`, `BGetDLCDataByIndex`, `GetCurrentGameLanguage`, `GetAppInstallDir`, `GetAppBuildId` (STEAMAPPS*), `GetAppOwnershipTicketData`, and `GetAppID`, `GetServerRealTime`, `GetIPCountry`, `IsOverlayEnabled` (SteamUtils*); identical in every header version that has them | gbe_fork `sdk/steam/isteamuser*.h`, `isteamapps*.h`, `isteamappticket.h`, `isteamutils*.h`, compared with grep |
| Ownership ticket layout: u32 body length at 0, SteamID at 8, AppID at 16, 128-byte signature after the body; `GetAppOwnershipTicketData` reports those offsets | Aurelia `src/steam_client/ticket_cache.rs` (verifies Steam's RSA signature over the body) |
| `EResult` values 1 (OK), 2 (Fail), 3 (NoConnection) | gbe_fork `sdk/steam/steamclientpublic.h` |
| `ISteamUtils` `IsAPICallCompleted`, `GetAPICallFailureReason`, `GetAPICallResult` parameters, and `ESteamAPICallFailure` values | gbe_fork `sdk/steam/isteamutils<NNN>.h` |
| Method order and parameters of `SteamNetworkingSockets012`, `SteamNetworkingUtils004`, `SteamNetworkingMessages002` | Not written by hand: the objects are Valve's GameNetworkingSockets (BSD-3, submodule `vendor/GameNetworkingSockets` at d534c19) compiled from its `include/steam/isteamnetworking*.h`, which Valve publishes as the same API |
| Networking callback ids and layouts (`SteamNetConnectionStatusChangedCallback_t` 1221, `SteamNetAuthenticationStatus_t` 1222, `SteamRelayNetworkStatus_t` 1281, `SteamNetworkingMessagesSessionRequest_t` 1251, `SteamNetworkingMessagesSessionFailed_t` 1252) | `src/gns_shim.cpp` copies each struct with `sizeof(T)` and `T::k_iCallback` from the same GNS headers; no layout is restated in Rust |
| `k_ESteamNetworkingAvailability_CannotTry` = -102 (used in a test) | GNS `include/steam/steamnetworkingtypes.h` |
| Method order for `STEAMREMOTESTORAGE_INTERFACE_VERSION001`–`016`, and the parameters of the file methods served (`FileWrite`, `FileRead`, `FileExists`, `FilePersisted`, `GetFileSize`, `GetFileTimestamp`, `FileDelete`, `FileForget`, `GetFileCount`, `GetFileNameAndSize`, `IsCloudEnabledForAccount`, `IsCloudEnabledForApp`, `SetCloudEnabledForApp`), identical in every version; no method returns a float or struct | gbe_fork `sdk/steam/isteamremotestorage<NNN>.h` (unnumbered header = `016` by its version define), names and parameter types only, extracted with a script and compared across all 16 headers |
| 100 MiB per-file limit for Cloud writes | gbe_fork `sdk/steam/isteamremotestorage.h` (`k_unMaxCloudFileChunkSize`) |
| Method order for `SteamMatchMaking009`; `GetLobbyByIndex`, `GetLobbyMemberByIndex` and `GetLobbyOwner` return `CSteamID`; `CSteamID` parameters are passed as one 64-bit value | gbe_fork `sdk/steam/isteammatchmaking.h` (version define `SteamMatchMaking009`), names and types only, extracted with a script |
| `LobbyEnter_t` (504, 20 bytes), `LobbyDataUpdate_t` (505, 20), `LobbyChatUpdate_t` (506, 28), `LobbyChatMsg_t` (507, 24), `LobbyMatchList_t` (510, 4), `LobbyCreated_t` (513, 12; `m_ulSteamIDLobby` at 4): ids, sizes and field offsets | A C++ probe compiled against gbe_fork `sdk/steam` headers with `g++` and `g++ -m32`; both architectures agree |
| `EChatMemberStateChange` Entered 1 / Left 2, `EChatEntryType` ChatMsg 1, `EChatRoomEnterResponse` Success 1, `ELobbyComparison` and `ELobbyType` values | The same probe |
| Lobby list filter types (string 0, numerical 1, slots 2, near value 3, distance 4) on the CM wire | SteamKit2 `SteamMatchmaking` handler (`ELobbyFilterType`) |
| `GetAuthSessionTicketResponse_t`: callback ID 163, 8 bytes (`HAuthTicket` at 0, `EResult` at 4); `GetTicketForWebApiResponse_t`: callback ID 168, 2572 bytes (`EResult` at 4, ticket length at 8, 2560-byte ticket buffer at 12); `ValidateAuthTicketResponse_t`: callback ID 143, 20 bytes (`EAuthSessionResponse` at 8, owner `CSteamID` at 12); `HAuthTicket` 4 bytes, invalid value 0; all identical on i386 and x86_64 | A C++ probe compiled against gbe_fork `sdk/steam` headers with `g++` and `g++ -m32` (printed `sizeof`/`offsetof`) |
| Parameters of `GetAuthSessionTicket` (buffer, capacity, written length; `SteamUser022` and later add a remote identity pointer), `GetAuthTicketForWebApi` (identity C string, `SteamUser023`), `CancelAuthTicket` (handle) | gbe_fork `sdk/steam/isteamuser*.h`, compared with grep |
| `EAuthSessionResponse` 0 is OK | gbe_fork `sdk/steam/steamclientpublic.h` |
| Verdicts on our own tickets (`ClientTicketAuthComplete`) carry the validating SteamID, owner and response | node-steam-user `components/appauth.js` (`authTicketStatus`) |

When adding an interface, add a row here.
