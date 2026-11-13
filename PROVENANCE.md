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
| `ISteamUtils` `IsAPICallCompleted`, `GetAPICallFailureReason`, `GetAPICallResult` parameters, and `ESteamAPICallFailure` values | gbe_fork `sdk/steam/isteamutils<NNN>.h` |

When adding an interface, add a row here.
