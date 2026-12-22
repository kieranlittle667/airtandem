# Building AirTandem on Windows

Use 64-bit Windows 11 and the Rust MSVC toolchain. The workspace uses Rust 2024 and requires Rust 1.93 or later.

## Install the tools

Run these commands in PowerShell. Skip anything you already have. The Visual Studio command installs the C++ build tools and recommended components, including the Windows SDK.

```powershell
winget install --id Git.Git -e
winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
winget install --id Rustlang.Rustup -e
winget install --id LLVM.LLVM -e
winget install --id Kitware.CMake -e
winget install --id Ninja-build.Ninja -e
```

Open a new **Developer PowerShell for VS 2022** so the compiler and newly installed tools are available. wxDragon uses libclang from LLVM to generate bindings. If it can't find libclang, set `$env:LIBCLANG_PATH` to the folder containing `libclang.dll`, usually `C:\Program Files\LLVM\bin`.

## Build and run

```powershell
git clone https://github.com/kieranlittle667/airtandem.git
Set-Location airtandem
rustup toolchain install stable-x86_64-pc-windows-msvc
rustup override set stable-x86_64-pc-windows-msvc
cargo build --release --locked
.\target\release\airtandem.exe
```

The first build takes longer because wxDragon downloads wxWidgets and CMake builds it. Subsequent builds can reuse those files.

Edit [the user guide](guide.md) to change the F1 help. The build converts it to HTML, embeds it in the executable and writes a copy to `target\release\guide.html`. Rebuild after editing and press F1 to check the embedded copy.

## Run the tests

From the repository root, run the workspace tests. They don't send audio to your speakers. Some briefly announce a test receiver on your network.

```powershell
cargo test --workspace --locked
```

To keep development settings separate from your usual ones, set `$env:AIRTANDEM_CONFIG_DIR` to a different folder before starting the app. Set `$env:AIRTANDEM_LOG` to `'debug'` for more detail. These PowerShell settings apply to programs started from that session.

## Check discovery and playback status

Run any of these commands independently. Replace Kitchen with the speaker name as it appears on your network.

```powershell
cargo run -p airtandem-airplay --example list
cargo run -p airtandem-cast --example list
cargo run -p airtandem-mdns --example list
cargo test -p airtandem-upnp --test discover -- --ignored --nocapture
```

The mDNS example prints the services advertised by AirPlay and Cast devices. The UPnP discovery test is normally skipped because it searches your network.

To read a UPnP speaker's current state or watch for changes for 60 seconds, run either command below.

```powershell
cargo run -p airtandem-audio --example status -- "Kitchen"
cargo run -p airtandem-audio --example watch -- 60 "Kitchen"
```

## Check capture, receiving and remote control

- `cargo run -p airtandem-audio --example probe` lists apps and audio devices, then measures two seconds of system audio. Append `-- 1234` to capture process 1234 instead.
- `cargo run -p airtandem-audio --example cable` sends a tone through VB-Audio Virtual Cable and records the other end. Only this check needs the virtual cable.
- `cargo run -p airtandem-audio --example receive -- 30` advertises **AirTandem test receiver** for 30 seconds. Send audio to it from another PC to see the amount and level of incoming audio without playing it.
- `cargo run -p airtandem-airplay --example remote` starts the remote control server and prints test commands without controlling a player.
- `cargo run -p airtandem-airplay --example refused -- "Kitchen"` connects to an AirPlay speaker, sends silence without changing its volume, and prints why the speaker refused if it did. It interrupts anything already playing there.

## Send audio to a real speaker

**Check the speaker's volume first.** Both commands play aloud and can interrupt existing playback. Start Spotify, then choose one command. The first uses UPnP and the second uses AirPlay. Each sends 20 seconds of audio at the speaker's existing volume.

```powershell
cargo run -p airtandem-audio --example send -- "Kitchen" 20 Spotify
cargo run -p airtandem-airplay --example send -- "Kitchen" 20 Spotify
```

Omitting the app name sends **all system audio**, including any screen reader speech. The AirPlay example accepts a password after the app name. Command arguments can appear in shell history, so use the app's password prompt for real credentials.

To test a specific AirPlay version, set `$env:AIRTANDEM_AIRPLAY_VERSION` to `'1'` or `'2'` before running the app or example. Run `Remove-Item Env:AIRTANDEM_AIRPLAY_VERSION` to restore automatic selection.

## Where to find the code

- [airtandem](../crates/airtandem) contains the window, keyboard shortcuts, settings and help.
- [airtandem-audio](../crates/airtandem-audio) captures and plays audio with WASAPI, applies effects and distributes samples to speakers.
- [airtandem-upnp](../crates/airtandem-upnp) discovers and controls UPnP/DLNA devices, serves audio and implements the receiver.
- [airtandem-airplay](../crates/airtandem-airplay) handles AirPlay 1, AirPlay 2 transient pairing and remote control.
- [airtandem-cast](../crates/airtandem-cast) handles Google Cast sessions.
- [airtandem-mdns](../crates/airtandem-mdns) discovers AirPlay and Cast devices.
