# AirTandem

AirTandem sends audio from Windows to speakers around the house. You can send one app, everything playing on the computer, or a microphone or line input to several speakers at once. It's keyboard driven and works with screen readers.

It's written in Rust using [wxDragon](https://github.com/AllenDang/wxDragon).

## Features

- Capture a single app and anything it starts, all system audio, or an input device. No driver is needed.
- Play to UPnP and DLNA speakers, including Sonos, and to sound devices on this computer, including Bluetooth headphones.
- Volume and delay for each speaker, so slower speakers can be lined up with faster ones.

AirPlay and Google Cast speakers aren't supported yet. They're next.

AirTandem needs Windows 11, or Windows 10 build 20348 or later.

## Download and use

- [User guide](docs/guide.md) (also available by pressing F1 in AirTandem)
- [Build from source](docs/building.md)

There are no releases yet.

## Licence

AirTandem is released under the [MIT licence](LICENSE).

It isn't affiliated with Apple, Sonos or Google. AirPlay, Sonos and Google Cast are trademarks of their owners and are named only to say what AirTandem works with.
