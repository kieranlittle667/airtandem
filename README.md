# AirTandem

AirTandem is a free, open source Windows app for sending audio to one or more speakers. You can play Spotify in the kitchen and the living room while keeping your screen reader and notifications on your PC. Just choose Spotify as the source.

## Download and get started

[Download AirTandem for Windows (x64)](https://github.com/kieranlittle667/airtandem/releases/latest). Under **Assets**, choose the ZIP file ending in `windows-x64.zip`. Extract it and run `AirTandem.exe`. There's no installer or extra audio driver.

Use Windows 11. Capturing an app or the system mix requires Windows build 20348 or later, which rules out standard Windows 10 desktop releases.

1. Start playing something in the app you want to send.
2. Open AirTandem, press **Ctrl+L** and choose the app with the arrow keys. Press **F5** if it's missing.
3. Tab to **Speakers**, choose a speaker and press **Space**. Repeat for each room.
4. Press **Ctrl+Shift+T** to turn all speakers off.

AirTandem remembers which speakers were on when you quit. If your saved source is unavailable, AirTandem waits for it. Press **F5** when it returns or **Ctrl+L** to choose another source. **All system audio** can include screen reader speech. The [user guide](docs/guide.md) explains how to turn off automatic reconnection. Press **F1** in the app for offline help.

## What can I play and where?

- Send one app, all system audio, a microphone or a line input.
- Mix AirPlay, Google Cast and UPnP/DLNA speakers, including compatible Sonos devices. You can also use Windows audio devices such as Bluetooth headphones, or another PC running AirTandem.
- Set volume and delay for each speaker. Network speakers buffer audio, so expect a delay when watching video.
- Adjust the ten-band equaliser and balance for all speakers together.
- Use global keyboard shortcuts to change the volume or pause playback while working in another app. Compatible AirPlay speakers can also show track details and control playback.

## Help and development

- [User guide and keyboard shortcuts](docs/guide.md)
- [Building and testing AirTandem](docs/building.md)
- [Publishing releases](docs/releasing.md)
- [Report a problem](https://github.com/kieranlittle667/airtandem/issues) with your Windows and AirTandem versions, source app, speaker model and steps to reproduce it. For accessibility issues, include your screen reader and what it announced.

AirTandem is written in Rust with [wxDragon](https://github.com/AllenDang/wxDragon) and released under the [MIT licence](LICENSE).

AirTandem is independent of Apple, Google and Sonos. AirPlay, Google Cast and Sonos are trademarks of their respective owners.
