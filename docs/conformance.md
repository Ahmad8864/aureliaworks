# Comparing answers with Valve's client

`aureliaworks-probe` loads a `steamclient.so`, connects a user and calls the read-only methods (`Get*`, `BIs*`, `Is*` and a few more) of every interface version we have a table for: once with zeroed arguments, and some with real ones. It writes one line per call. Methods that change something, or that start a request to Steam's servers, are left out, and so are the game server interfaces. If a call crashes or hangs, the line says so and the probe goes on with the next one.

Needs x86_64 Linux. With Steam running and logged in:

```sh
cargo build --release
cargo build --release -p aureliaworks-probe
probe=target/release/aureliaworks-probe
$probe run ~/.steam/sdk64/steamclient.so valve.txt 480
```

Steam shows you as playing that app while the probe runs. Some zeroed calls crash Valve's client (90 of 2411 on 2026-12-20); its crash handler may then upload reports to Valve. Then quit Steam, start the Aurelia daemon, and compare:

```sh
$probe run target/release/libsteamclient.so stand-in.txt 480
$probe diff valve.txt stand-in.txt docs/conformance-accepted.txt
```

The output files name your account, friends and folders. Do not commit or share them. Your own SteamID is written as `<me>`. Differences that are intended go into `docs/conformance-accepted.txt` with a reason, without personal data. Valve's library is never copied into this repository.

`tests/conformance.rs` runs the probe against the stand-in with a fake daemon and compares it with `tests/fixtures/conformance.txt`. After an intended change, rewrite that file with `AURELIAWORKS_UPDATE_CONFORMANCE=1 cargo test --test conformance`.
