# AirTandem user guide

AirTandem sends audio from Windows to speakers on your network and on your computer. This guide covers version 0.1.

## Contents

- [Requirements](#requirements)
- [Getting started](#getting-started)
- [The main window](#the-main-window)
- [Choosing what to send](#choosing-what-to-send)
- [Turning speakers on and off](#turning-speakers-on-and-off)
- [Kinds of speaker](#kinds-of-speaker)
- [What's playing](#whats-playing)
- [Controlling playback from a speaker](#controlling-playback-from-a-speaker)
- [Volume](#volume)
- [Lining up speakers with a delay](#lining-up-speakers-with-a-delay)
- [Equaliser and balance](#equaliser-and-balance)
- [Turning speakers back on at the start](#turning-speakers-back-on-at-the-start)
- [Playing from another computer](#playing-from-another-computer)
- [Running in the background](#running-in-the-background)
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
- **Now playing**: the track the source is playing, if it says. You can read it with the arrow keys but not change it.
- **Speakers**: every speaker found. Each row gives the speaker's name, how AirTandem reaches it (AirPlay, Google Cast, UPnP or this computer), whether it's on, and its volume.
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

AirPlay speakers don't always say when this happens. AirTandem turns one off when it closes the connection or stops checking AirTandem's clock for 10 seconds.

Press F5 to search for speakers again, for example after turning a speaker on at the wall. Speakers that are on stay in the list.

## Kinds of speaker

- **AirPlay**: AirPlay speakers, including Sonos and many other makes, Apple TVs and Macs. Many speakers offer both AirPlay and UPnP. AirTandem lists these once, as AirPlay, and uses UPnP if AirPlay doesn't work. The row then says UPnP while the speaker is on.
- **Google Cast**: Chromecasts, Google Nest speakers and speakers with Chromecast built in.
- **UPnP**: UPnP and DLNA players that don't offer AirPlay.
- **This computer**: sound devices on this computer, including Bluetooth headphones and speakers that Windows has connected.

### AirPlay passwords

If an AirPlay speaker needs a password, AirTandem asks for it the first time you turn the speaker on. Type it and press Enter. AirTandem remembers it in its settings file, so it isn't asked for again. If the password changes, AirTandem says the saved one wasn't accepted and asks again.

### Apple TVs and Macs

Apple TVs and Macs only accept AirTandem if they let anyone on the network play to them. On an Apple TV, this is under Settings, AirPlay and HomeKit, Allow Access. Choose Everyone or Anyone on the Same Network. On a Mac, it's under System Settings, General, AirDrop and Handoff, Allow AirPlay for.

## What's playing

AirTandem sends the title, artist, album and cover art of what's playing to AirPlay speakers that can show it, and updates it when the track changes. Google Cast and UPnP speakers get the track that was playing when they were turned on.

AirTandem can read what's playing from:

- apps that show their track in the Windows media controls, such as Spotify, Apple Music, foobar2000, Chrome, Edge and Firefox
- the window titles of foobar2000, Winamp, VLC, Spotify, MusicBee, AIMP, Chrome, Edge and Firefox
- iTunes

If an app gives nothing, speakers show the app's name instead. For all system audio, AirTandem uses whichever app Windows shows in its media controls. Inputs have no track details.

## Controlling playback from a speaker

While an AirPlay speaker is on, its own play, pause, next and previous buttons, or those on its remote or app, control the source:

- Apps that show their track in the Windows media controls are told directly.
- Other apps get the matching media key, as if you'd pressed it on a keyboard. Most players respond to these.
- For all system audio, the command goes to whichever app Windows shows in its media controls.
- Inputs can't be controlled.

A speaker's volume buttons change its volume in AirTandem, in steps of 5.

UPnP, Google Cast and this computer's speakers can't send commands back.

## Volume

The Volume slider sets the selected speaker's volume, from 0 to 100. Use the arrow keys, Page Up and Page Down, or Home and End when the slider has focus. From anywhere in the window, Ctrl+Up and Ctrl+Down change it by 5.

- For UPnP and Google Cast speakers, this is the speaker's own volume, so it's the same volume its own app shows. It's only available once the speaker is on.
- AirPlay speakers can't tell AirTandem their volume, so AirTandem leaves it alone until you set one. Until then, the slider starts at 20 and the row shows no volume, and nothing is sent until you move the slider. After that, AirTandem remembers the volume and sets it each time the speaker turns on. The speaker's own volume buttons only work in AirTandem once it knows the volume.
- For speakers on this computer, AirTandem sets the level itself, and remembers it between runs. The Windows volume still applies as well.

## Lining up speakers with a delay

Network speakers buffer audio before they play, and different makes buffer different amounts. AirPlay speakers keep in step with each other, a couple of seconds behind. UPnP and Google Cast speakers can lag several seconds, and speakers on this computer play almost straight away. To get them in step, delay the faster speakers.

1. Select the speaker that plays first, which is usually one on this computer.
2. Move to Delay in milliseconds and type how long to hold it back. 1000 is one second.
3. Turn the speaker off and on again. A new delay only applies the next time a speaker is turned on.

AirTandem remembers each speaker's delay.

## Equaliser and balance

Choose Source, Sound adjustments, or press Ctrl+E. The dialog has a slider for each of ten frequency bands, from 31 Hz to 16 kHz, and one for balance. Changes are heard straight away on every speaker, and AirTandem remembers them.

- Each band goes from -12 to 12 decibels. 0 leaves it unchanged. Up raises a band and Down lowers it.
- Balance goes from -100, left only, to 100, right only. 0 is the middle.
- Reset sets everything back to 0.
- Press Escape or choose Close when you're done.

Raising several bands a long way can make loud music distort. If it does, lower the bands you raised, or lower the bands you didn't want instead.

## Turning speakers back on at the start

Speakers that are on when you close AirTandem are turned on again the next time it starts, as soon as the search finds them. Their volume is set as before, and an AirPlay speaker whose volume you never set keeps its own.

To start with every speaker off, choose File, Turn speakers back on at start, so it's no longer checked.

## Playing from another computer

AirTandem can also receive audio, so another computer can play through this one's speakers or headphones.

1. On the computer that will play the audio, choose File, Receive audio from other computers. Windows may ask whether AirTandem can use the network. Allow it on private networks, or the other computer can't find it.
2. On the computer that's sending, press F5 in AirTandem. This computer appears in the Speakers list as "AirTandem on" and its computer name, as a UPnP speaker.
3. Turn it on like any other speaker.

The audio plays on the receiving computer's default sound device. The sender's Volume slider sets the level, and the receiving computer's own volume still applies. Most other apps that send to UPnP speakers can use it too, as long as they send WAV or uncompressed audio.

AirTandem remembers whether receiving is on.

## Running in the background

AirTandem keeps playing while its window is hidden. It has an icon in the notification area while it's running.

To hide the window, choose File, Hide in the notification area, or press Ctrl+H. To show it again:

- press Ctrl+Alt+Shift+A from any app, or
- press Windows+B to move to the notification area, find AirTandem and press Enter.

The icon's context menu has Show AirTandem, Turn all speakers off and Exit.

### Global hotkeys

These work from any app, whether or not AirTandem's window is showing:

| Action | Hotkey |
| --- | --- |
| Show or hide AirTandem | Ctrl+Alt+Shift+A |
| Volume up on every speaker that's on | Ctrl+Alt+Shift+Up |
| Volume down on every speaker that's on | Ctrl+Alt+Shift+Down |
| Play or pause the source | Ctrl+Alt+Shift+P |
| Turn all speakers off | Ctrl+Alt+Shift+O |

Ctrl+Alt+Shift+A brings AirTandem to the front if another window is in front of it, and hides it if it's already in front.

The volume hotkeys change each speaker by 5. They leave out AirPlay speakers whose volume you haven't set yet, for the reason given in [Volume](#volume).

Play or pause goes to the app you chose as the source. With All system audio, it goes to the app Windows shows in its media controls. It does nothing for an input.

To turn the hotkeys off, choose File, Use global hotkeys. If another app already uses one of them, AirTandem says so when it starts, and the others still work.

## Keyboard shortcuts

| Action | Shortcut |
| --- | --- |
| Move to the Source list | Ctrl+L |
| Sound adjustments | Ctrl+E |
| Turn the selected speaker on or off | Space or Enter in the Speakers list, or Ctrl+T |
| Turn all speakers off | Ctrl+Shift+T |
| Volume up | Ctrl+Up |
| Volume down | Ctrl+Down |
| Search for speakers and refresh sources | F5 |
| Hide in the notification area | Ctrl+H |
| Open this guide | F1 |
| Exit | Alt+F4 |

All of these are also in the menus.

## Settings and logs

AirTandem keeps its settings in `%APPDATA%\AirTandem`. Choose File, Open settings folder to go there. AirPlay passwords are saved there as plain text, so anyone who can read your files can read them.

Warnings are logged to `airtandem.log` in that folder. To log more, set the `AIRTANDEM_LOG` environment variable to `info` or `debug` before starting AirTandem.

## Known limitations

- Network speakers lag behind, by a couple of seconds for AirPlay and more for others. That suits music better than video.
- Apple TVs and Macs that only allow devices on the same Apple account, or that ask for an on-screen code, can't be used yet.
- Audio is sent to network speakers uncompressed, at about 1.4 megabits per second for each speaker. Wi-Fi speakers on a weak connection may stutter.
- Receiving only plays WAV and uncompressed audio, so apps that send MP3 or other compressed formats can't play through it.
- When you close AirTandem, it tells network speakers to stop. If the computer goes to sleep or loses its connection instead, the speakers stop once their buffer runs out.
