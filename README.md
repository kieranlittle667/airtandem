# AirTandem

AirTandem sends audio from Windows to speakers around the house. You can send one app, everything playing on the computer, or a microphone or line input to several speakers at once. It's keyboard driven and works with screen readers.

It's written in Rust using [wxDragon](https://github.com/AllenDang/wxDragon).

## Features

- Capture a single app and anything it starts, all system audio, or an input device. No driver is needed.
- Play to AirPlay speakers, Apple TVs and Macs, Google Cast devices, UPnP and DLNA speakers including Sonos, and sound devices on this computer including Bluetooth headphones.
- Send track names, artists and cover art from common players such as Spotify, foobar2000, VLC, Winamp, iTunes, Apple Music and web browsers. Apps that don't say what's playing are sent by name.
- Volume and delay for each speaker, so slower speakers can be lined up with faster ones.
- A ten-band equaliser and balance.
- Speakers that were on when you closed AirTandem come back on when it starts.
- Another computer running AirTandem can play through this one.
- Password-protected AirPlay speakers.
- Play, pause and skip from an AirPlay speaker's own buttons or app.
- Runs in the notification area, with global hotkeys for volume, play and pause, and showing the window.

AirTandem needs Windows 11, or Windows 10 build 20348 or later.

## Download and use

Download the latest version from the [releases page](https://github.com/kieranlittle667/airtandem/releases/latest). Unzip it anywhere and run `AirTandem.exe`. There's nothing to install.

- [User guide](docs/guide.md) (also available by pressing F1 in AirTandem)
- [Build from source](docs/building.md)

## Licence

AirTandem is released under the [MIT licence](LICENSE).

It isn't affiliated with Apple, Sonos or Google. AirPlay, Sonos and Google Cast are trademarks of their owners and are named only to say what AirTandem works with.
