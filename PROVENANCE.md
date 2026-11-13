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
| Method order for `STEAMUSERSTATS_INTERFACE_VERSION003`–`013`; overloads (`GetStat`, `SetStat`, `GetUserStat`, `GetGlobalStat`, `GetGlobalStatHistory`, `GetAchievementProgressLimits`) named with the flat API's type suffix (`Int32`, `Float`, `Int64`, `Double`) in declaration order, which is GCC's vtable order; no method returns a float or struct | gbe_fork `sdk/steam/isteamuserstats<NNN>.h` and `isteamuserstats.h` (013, which drops `RequestCurrentStats`), names and parameter types only. 001 and 002 take a `CGameID` and stay tableless |
| `UserStatsReceived_t` (1101, 20 bytes: game ID 0, `EResult` 8, SteamID 12), `UserStatsStored_t` (1102, 12 bytes), `UserAchievementStored_t` (1103, 148 bytes: group flag 8, name 9 with 128 chars, progress 140 and 144) | A C++ probe compiled against gbe_fork `sdk/steam` headers with `g++` and `g++ -m32`; identical on both |
| Stats wire: stat values are raw 32-bit (floats as `f32` bits); achievements are bits of a type-4 stat whose value is the unlocked mask | `CMsgClientGetUserStatsResponse` / `CMsgClientStoreUserStats2` in steam-vent-proto, and Aurelia's existing `fetch_achievements` |
| `ISteamUtils` `IsAPICallCompleted`, `GetAPICallFailureReason`, `GetAPICallResult` parameters, and `ESteamAPICallFailure` values | gbe_fork `sdk/steam/isteamutils<NNN>.h` |

When adding an interface, add a row here.
