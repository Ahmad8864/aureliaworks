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
| `GetAuthSessionTicketResponse_t`: callback ID 163, 8 bytes (`HAuthTicket` at 0, `EResult` at 4); `GetTicketForWebApiResponse_t`: callback ID 168, 2572 bytes (`EResult` at 4, ticket length at 8, 2560-byte ticket buffer at 12); `ValidateAuthTicketResponse_t`: callback ID 143, 20 bytes (`EAuthSessionResponse` at 8, owner `CSteamID` at 12); `HAuthTicket` 4 bytes, invalid value 0; all identical on i386 and x86_64 | A C++ probe compiled against gbe_fork `sdk/steam` headers with `g++` and `g++ -m32` (printed `sizeof`/`offsetof`) |
| Parameters of `GetAuthSessionTicket` (buffer, capacity, written length; `SteamUser022` and later add a remote identity pointer), `GetAuthTicketForWebApi` (identity C string, `SteamUser023`), `CancelAuthTicket` (handle) | gbe_fork `sdk/steam/isteamuser*.h`, compared with grep |
| `EAuthSessionResponse` 0 is OK | gbe_fork `sdk/steam/steamclientpublic.h` |
| Verdicts on our own tickets (`ClientTicketAuthComplete`) carry the validating SteamID, owner and response | node-steam-user `components/appauth.js` (`authTicketStatus`) |
| `MicroTxnAuthorizationResponse_t`: callback ID 152, 16 bytes (app ID at 0, order ID at 4, authorized byte at 12); same on i386 and x86_64 | A C++ probe compiled against gbe_fork `sdk/steam` headers with `g++` and `g++ -m32` |
| `ClientMicroTxnAuthRequest` (EMsg 5504) body: one byte, then binary KeyValues order details (`appid`, `orderid`, `transid`) and wallet details; approval page `checkout.steampowered.com/checkout/approvetxn/<transid>/` (parsed by the Aurelia daemon) | Citrinate/CS2Interface `CSClient/SteamMessage.cs` (Apache-2.0), facts only |

When adding an interface, add a row here.
