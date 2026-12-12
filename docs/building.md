# Building AirTandem

AirTandem builds on Windows with the Rust MSVC toolchain.

## Requirements

Install these with winget:

```powershell
winget install --id Rustlang.Rustup -e
winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
winget install --id LLVM.LLVM -e
winget install --id Kitware.CMake -e
winget install --id Ninja-build.Ninja -e
```

LLVM provides libclang, which wxDragon uses to generate its bindings. CMake builds wxWidgets, which wxDragon downloads the first time you build.

## Building

```powershell
cargo build --release
```

The first build takes a while because it compiles wxWidgets. The program is `target\release\airtandem.exe`, and the user guide is built beside it as `guide.html`.

## Tests

```powershell
cargo test
```

The tests don't play anything or send audio to any speaker.

Nine manual checks are available:

- `cargo run -p airtandem-audio --example probe` lists apps and devices, then captures all system audio for two seconds and prints how loud it was. Add an app's process ID to capture that app instead. Nothing is played or sent.
- `cargo run -p airtandem-audio --example cable` plays a tone into VB-Audio Virtual Cable and captures it from the other end, if the cable is installed. Nobody hears it.
- `cargo run -p airtandem-audio --example send -- "Kitchen" 20 Spotify` sends an app to a network speaker for 20 seconds, then stops it. Leave out the app name to send all system audio. This one plays out loud.
- `cargo run -p airtandem-airplay --example send -- "Kitchen" 20 Spotify` does the same for an AirPlay speaker, at volume 40. Add a password after the app name if the speaker needs one. This one plays out loud too. Set `AIRTANDEM_AIRPLAY_VERSION` to `1` or `2` to force that version of AirPlay, here or in the app.
- `cargo run -p airtandem-audio --example receive -- 30` runs a receiver called "AirTandem test receiver" for 30 seconds and prints how much audio arrives and how loud it is. Send to it with the `send` check above or from AirTandem. Nothing is played.
- `cargo run -p airtandem-audio --example watch -- 60 "Kitchen"` prints each change in what UPnP speakers are playing, for a minute. Nothing is played.
- `cargo test -p airtandem-upnp --test discover -- --ignored --nocapture` lists the UPnP speakers on your network. Nothing is played.
- `cargo run -p airtandem-airplay --example remote` starts the remote control server and sends it test requests. Nothing is played or paused.
- `cargo run -p airtandem-airplay --example list` and `cargo run -p airtandem-cast --example list` list AirPlay and Google Cast devices. Nothing is played.

## Layout

- `crates/airtandem`: the app and its window.
- `crates/airtandem-audio`: capturing apps and devices with WASAPI, and sharing the audio out to speakers.
- `crates/airtandem-upnp`: finding and controlling UPnP and DLNA speakers, serving them audio, and receiving audio as one.
- `crates/airtandem-airplay`: AirPlay 1, and AirPlay 2 with transient pairing.
- `crates/airtandem-cast`: Google Cast.
- `crates/airtandem-mdns`: finding AirPlay and Cast devices with multicast DNS.
