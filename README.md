# aurelia-steamworks

A stand-in for Valve's `steamclient.so`. Games load it through their own `steam_api` (and Proton games through `lsteamclient`), and it answers Steamworks calls with real responses from Steam's servers through the Aurelia daemon.

It is not an emulator. It never reports a game as owned without Steam's answer, and when the daemon is unreachable license checks fail.

Built as `libsteamclient.so`; Aurelia places it at `~/.steam/sdk64/steamclient.so` inside a private mount namespace per launch.

## Logging

Set `AURELIA_STEAMWORKS_LOG=/path/to/file` to append the log to a file; otherwise it goes to stderr. Calls to interfaces that are not implemented yet are logged once each, so the log shows what a game needs.
