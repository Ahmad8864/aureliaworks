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
| Method order for `STEAMUGC_INTERFACE_VERSION004`–`010`, `012`–`018`, `020`, `021`; overloads named like the flat API (`CreateQueryAllUGCRequestPage` / `Cursor`, `GetQueryFirstUGCKeyValueTag`); gbe's `_old` renames dropped (`GetQueryUGCResult`, `RequestUGCDetails`); method parameters of the implemented calls identical across these versions apart from trailing defaulted `bool`s in 021 | gbe_fork `sdk/steam/isteamugc<NNN>.h` and `isteamugc.h` (021), names and parameter types only; flat names checked in gbe_fork `sdk/steam/steam_api_flat.h`. 001–003, 011 and 019 stay tableless (no shipped SDK to check layouts against) |
| UGC struct sizes per interface version: `SteamUGCQueryCompleted_t` 24 bytes (004–010) / 280 (012+), `SteamUGCDetails_t` 9764 (004–018) / 9772 (020+), `ItemInstalled_t` 12 / 28 (020+), `DownloadItemResult_t` 16, `RemoteStorage(Un)SubscribePublishedFileResult_t` 12; identical on i386 and x86_64 | `g++` and `g++ -m32` probes of `sizeof` against every `steamworks_sdk_*` header set Proton ships in `lsteamclient/`, grouped by the SDK's `STEAMUGC_INTERFACE_VERSION`; Proton's `cppISteamUGC_*.cpp` maps the same versions to `SteamUGCDetails_t_126/128x/160` |
| Field offsets of `SteamUGCDetails_t` (title 24, description 153, owner 8156, tags 8183, file handle 9208, file name 9224, URL 9492, votes 9748, score 9756, children 9760, total size 9764), `SteamUGCQueryCompleted_t` (handle 0, result 8, returned 12, total 16, cached 20, cursor 21), `ItemInstalled_t`, `DownloadItemResult_t`; callback IDs 3401, 3405, 3406, 1313, 1315; `EItemState` bits; `k_EUserUGCList_Subscribed` 6 | A C++ probe with `offsetof` against gbe_fork `sdk/steam` headers, `g++` and `g++ -m32`, identical output |
| `ISteamUtils` `IsAPICallCompleted`, `GetAPICallFailureReason`, `GetAPICallResult` parameters, and `ESteamAPICallFailure` values | gbe_fork `sdk/steam/isteamutils<NNN>.h` |

When adding an interface, add a row here.
