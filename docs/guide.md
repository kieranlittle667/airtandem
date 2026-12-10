# AirTandem user guide

AirTandem sends audio from Windows to speakers on your network and on your computer. This guide covers version 0.1.

## Contents

- [Requirements](#requirements)
- [Getting started](#getting-started)
- [The main window](#the-main-window)
- [Choosing what to send](#choosing-what-to-send)
- [Turning speakers on and off](#turning-speakers-on-and-off)
- [Volume](#volume)
- [Lining up speakers with a delay](#lining-up-speakers-with-a-delay)
- [Keyboard shortcuts](#keyboard-shortcuts)
- [Settings and logs](#settings-and-logs)
- [Known limitations](#known-limitations)

## Requirements

- Windows 11, or Windows 10 build 20348 or later. Capturing a single app needs these versions.
- For network speakers, the computer and the speakers must be on the same network. The first time you turn on a network speaker, Windows may ask whether AirTandem can use the network. Allow it on private networks, or the speaker can't fetch the audio.

## Getting started

1. Start AirTandem. It searches for speakers straight away, which takes a few seconds, then says how many it found.
2. Press Ctrl+L to move to the Source list, and use the Up and Down arrows to choose what to send. Apps that are making sound say "playing" after their name.
3. Press Tab to move to the Speakers list.
4. Use the Up and Down arrows to find a speaker, then press Space to turn it on.
5. Turn on as many other speakers as you like in the same way.

To stop, press Space on each speaker again, or press Ctrl+Shift+T to turn them all off.

## The main window

From top to bottom, the window has:

- **Source**: what AirTandem sends.
- **Speakers**: every speaker found. Each row gives the speaker's name, whether it's on the network or this computer, whether it's on, and its volume once on.
- **Volume** and **Delay in milliseconds**: settings for the speaker selected in the Speakers list.

The status bar at the bottom shows the last message. Screen readers also announce these messages as they happen.

## Choosing what to send

The Source list holds:

- **All system audio**: everything playing on the computer, except AirTandem itself. Because AirTandem leaves itself out, you can play to this computer's own speakers without an echo.
- **Apps**: each app that has opened a sound session. Sending an app also sends anything it starts, so a browser's sound is captured even when it plays from a separate process.
- **Inputs**: microphones and line inputs, listed as "Input:" followed by the device name.

An app only appears once it has played sound since it started. If the app you want isn't there, play something in it, then press F5 to refresh the list.

You can change the source while speakers are on. They carry on playing, now with the new source. AirTandem remembers the source you chose and selects it again next time, if it's available.

## Turning speakers on and off

In the Speakers list, press Space or Enter to turn the selected speaker on or off. Ctrl+T does the same from anywhere in the window. Double-clicking a speaker also works.

Network speakers take a moment to connect. Their row says "connecting" until they start playing. If a speaker can't be reached, AirTandem says why and turns it off again.

If someone else starts playing something else on a network speaker, or stops it from its own app, AirTandem notices within a few seconds, says so and marks the speaker as off.

Press F5 to search for speakers again, for example after turning a speaker on at the wall. Speakers that are on stay in the list.

## Volume

The Volume slider sets the selected speaker's volume, from 0 to 100. Use the arrow keys, Page Up and Page Down, or Home and End when the slider has focus. From anywhere in the window, Ctrl+Up and Ctrl+Down change it by 5.

- For network speakers, this is the speaker's own volume, so it's the same volume its own app shows. It's only available once the speaker is on.
- For speakers on this computer, AirTandem sets the level itself, and remembers it between runs. The Windows volume still applies as well.

## Lining up speakers with a delay

Network speakers buffer several seconds of audio before they play, and different makes buffer different amounts. Speakers on this computer play almost straight away. To get them in step, delay the faster speakers.

1. Select the speaker that plays first, which is usually one on this computer.
2. Move to Delay in milliseconds and type how long to hold it back. 1000 is one second.
3. Turn the speaker off and on again. A new delay only applies the next time a speaker is turned on.

AirTandem remembers each speaker's delay.

## Keyboard shortcuts

| Action | Shortcut |
| --- | --- |
| Move to the Source list | Ctrl+L |
| Turn the selected speaker on or off | Space or Enter in the Speakers list, or Ctrl+T |
| Turn all speakers off | Ctrl+Shift+T |
| Volume up | Ctrl+Up |
| Volume down | Ctrl+Down |
| Search for speakers and refresh sources | F5 |
| Open this guide | F1 |
| Exit | Alt+F4 |

All of these are also in the menus.

## Settings and logs

AirTandem keeps its settings in `%APPDATA%\AirTandem`. Choose File, Open settings folder to go there.

Warnings are logged to `airtandem.log` in that folder. To log more, set the `AIRTANDEM_LOG` environment variable to `info` or `debug` before starting AirTandem.

## Known limitations

- AirPlay and Google Cast speakers aren't supported yet.
- Network speakers lag several seconds behind, depending on the make. That suits music better than video.
- Audio is sent to network speakers uncompressed, at about 1.4 megabits per second for each speaker. Wi-Fi speakers on a weak connection may stutter.
- When you close AirTandem, it tells network speakers to stop. If the computer goes to sleep or loses its connection instead, the speakers stop once their buffer runs out.
