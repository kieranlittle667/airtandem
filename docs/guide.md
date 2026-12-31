# AirTandem user guide

AirTandem sends audio from Windows to speakers on your network and on your computer. This guide covers version 0.1. Press **Ctrl+Shift+T** in the main window to stop sending to every speaker. From another app, use **Ctrl+Alt+Shift+O** if global hotkeys are enabled.

## Contents

- [Requirements](#requirements)
- [Getting started](#getting-started)
- [The main window](#the-main-window)
- [Choosing what to send](#choosing-what-to-send)
- [Silencing the source on this computer](#silencing-the-source-on-this-computer)
- [Pausing the source when the speakers go off](#pausing-the-source-when-the-speakers-go-off)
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
- [Updates](#updates)
- [Troubleshooting](#troubleshooting)
- [Settings and logs](#settings-and-logs)
- [Known limitations](#known-limitations)

## Requirements

Use Windows 11 for the x64 release. Capturing a single app or all system audio requires Windows build 20348 or later. Standard Windows 10 desktop releases fall below that minimum.

For network playback, connect the PC and speakers to the same home network. If Windows prompts you for network access, allow AirTandem on your trusted private network. Some speakers need to connect back to the PC to fetch audio.

## Getting started

1. [Download AirTandem for Windows](https://github.com/kieranlittle667/airtandem/releases/latest). Under **Assets**, choose the file ending in `windows-x64.zip`. Extract the ZIP.
2. Start playing music in the app you want to hear, then run `AirTandem.exe`. Focus starts in **Speakers**. The network search takes a few seconds.
3. Press **Ctrl+L** for **Source**. Use Up and Down to select your music app. If you use a screen reader, choosing the music app keeps speech from a separate screen reader out of the stream.
4. Press Tab until you reach **Speakers**. You may hear **Now playing** on the way. Use Up and Down to find a speaker and press **Space**. Listen for its name followed by “on”.
5. Repeat step 4 in the list for each additional speaker. Press **Space** again to disconnect just the selected speaker.

**Before you quit**, press **Ctrl+Shift+T** if you want all speakers to stay off next time. By default, AirTandem reconnects speakers when it starts, as long as it finds your previous source. You can [turn off automatic reconnection](#turning-speakers-back-on-at-the-start).

## The main window

Use Tab to move forward and Shift+Tab to go back.

- **Source** selects the audio to send.
- **Now playing** is a read-only field. Use the arrow keys to review the track details.
- **Speakers** lists each device, its connection type and its state. For example, “Kitchen, AirPlay, on, volume 25” means the kitchen speaker is connected and its volume is set to 25. If an AirPlay speaker hasn't told AirTandem its volume and you haven't set one, it says “volume not set”. Other speakers say “volume unknown” until they report it.

  An AirPlay speaker that's off may also say one of these:
  - “password protected”: it needs a password, and AirTandem asks for it when you turn the speaker on.
  - “password saved”: AirTandem has a password for it.
  - “same Apple Account only”: it only accepts devices signed in to its owner's Apple Account, so AirTandem can't play to it. See [Apple TVs and Macs](#apple-tvs-and-macs).
- **Volume** and **Delay in milliseconds** apply to the selected speaker.

The status bar shows the last message. AirTandem also sends status announcements to screen readers.

## Choosing what to send

Press **Ctrl+L** and use the arrow keys to choose a source. The selection takes effect immediately on every connected speaker.

- **All system audio** sends everything playing on the computer except AirTandem's own output. This can include speech, calls and alerts.
- **An app** sends that program and its child processes. Selecting a browser can send sound from several tabs. Apps with active audio have “playing” after their name. An app built around a web page goes by its own name, rather than that of the web component its sound comes from.
- **Input** followed by a device name selects a microphone or line input.

AirTandem lists apps with a Windows audio session. If an app is missing, play something in it and press **F5**.

If a refresh can't find your selected app or input, AirTandem pauses streaming and keeps your selection. With a speaker on, you'll hear “Source unavailable. Streaming paused.” Restore the input or start playback in the app and press **F5** to resume on the same speakers. If the source stops by itself, for example because a microphone was unplugged, you'll hear “The source stopped. Streaming paused.” F5 tries it again.

If Windows switches to another output while you're sending, such as when you connect headphones, AirTandem carries on after a short gap. If the speakers stay silent, press **F5**.

To choose a different source, press **Ctrl+L**. Each arrow key changes the source immediately. Press **Ctrl+Shift+T** to turn off all speakers before browsing if you want to avoid sharing other sounds.

## Silencing the source on this computer

To hear an app only on your speakers, choose **Source**, **Silence the source on this computer**. While a speaker is on, the app is silent on this computer and everything else, such as your screen reader, is heard as usual. This is off by default, and AirTandem remembers it.

- It only works when an app is the source. All system audio and inputs aren't affected.
- When you turn off the last speaker or close AirTandem, you hear the app on this computer again. To stop that, turn on [pausing the source](#pausing-the-source-when-the-speakers-go-off).
- Screen readers are never silenced, even if you choose one as the source.
- Your speakers on this computer still play if you turn them on in the Speakers list.
- If you change this while a speaker is on, you'll hear a short gap in the sound.

AirTandem does this by turning the app's volume in Windows almost all the way down, and turning up what it sends by as much. The volume mixer shows the app at 0 meanwhile. If you change it there, the speakers follow and the app is silenced again.

If AirTandem stops unexpectedly, the app can stay silent. Start AirTandem again to put its volume back, within a few seconds of the app being open, or raise it in the volume mixer.

## Pausing the source when the speakers go off

Choose **Source**, **Pause the source when the last speaker goes off** to have AirTandem pause the source app when you turn off the last speaker, when that speaker stops by itself, or when you close AirTandem. Otherwise the app plays on, and you may hear it on this computer. This is off by default, and AirTandem remembers it.

It works with apps that show their track in the Windows media controls. Others play on, and AirTandem tells you when you turn this on if the source is one of them. AirTandem doesn't start the app again when you turn a speaker back on.

## Turning speakers on and off

In the Speakers list, press Space or Enter to turn the selected speaker on or off. Ctrl+T does the same from anywhere in the window. Double-clicking a speaker also works.

Network speakers take a moment to connect. Their row says "connecting" until they start playing. If a speaker can't be reached, AirTandem says why and turns it off again.

If another player takes over a network speaker or you stop playback in its own app, AirTandem usually announces the change within a few seconds and marks the speaker as off.

AirPlay speakers don't always say when this happens. AirTandem turns one off when it closes the connection or stops checking AirTandem's clock for 10 seconds.

If you unplug or turn off a sound device on this computer, AirTandem marks it as off too.

Press F5 to search for speakers again, for example after turning a speaker on at the wall. Speakers that are on stay in the list.

## Kinds of speaker

- **AirPlay**: AirPlay speakers, including Sonos and many other makes, Apple TVs and Macs. Many speakers offer both AirPlay and UPnP. AirTandem lists these once, as AirPlay, and uses UPnP if AirPlay doesn't work. The row then says UPnP while the speaker is on. Sonos speakers need UDP ports 319 and 320 on this computer, so allow AirTandem through your firewall. Another program using those ports can stop them connecting.
- **Google Cast**: Chromecasts, Google Nest speakers and speakers with Chromecast built in.
- **UPnP**: UPnP and DLNA players that don't offer AirPlay.
- **This computer**: sound devices on this computer, including Bluetooth headphones and speakers that Windows has connected.

### HomePod stereo pairs

Two HomePods set up as a stereo pair in Apple's Home app are listed once, under the pair's name, such as "Office, AirPlay stereo pair, off". Turning the pair on plays the left side on one and the right side on the other, in step. Volume and delay apply to both. To swap left and right, use the pair's audio settings in the Home app.

AirTandem only turns a pair on if it can reach both HomePods. If only one is listed, without the words "stereo pair", check that the other is on, then press F5.

### AirPlay passwords

If an AirPlay speaker needs a password, AirTandem asks for it the first time you turn the speaker on. Type it and press Enter. AirTandem saves the password in `settings.json`, encrypted so that only your Windows account on this computer can read it. If you copy the settings to another computer or account, AirTandem asks for the password again. If the password changes, AirTandem says the saved one wasn't accepted and asks again.

### Apple TVs and Macs

A Mac only accepts AirTandem if it lets anyone on the network play to it. On the Mac, open System Settings, General, AirDrop & Handoff, and set Allow AirPlay for to Anyone on the Same Network or Everyone. A Mac set to Current User only accepts devices signed in to the same Apple Account, which AirTandem can't be. If you turn on a Mac set like this, AirTandem shows a message saying which setting to change.

An Apple TV may only accept devices that have paired with it, even if Allow Access, under Settings, AirPlay and HomeKit, is set to Anyone on the Same Network. To pair with it:

1. In AirTandem, turn on the Apple TV in the Speakers list. The TV shows a code.
2. Type the code in the **Pair with Apple TV** window and press Enter.

The Apple TV then turns on. If the code was wrong, the TV shows a new one and AirTandem asks again. To give up, press Escape.

You only need to do this once. AirTandem saves the pairing in `settings.json`, encrypted in the same way as [passwords](#airplay-passwords). If the Apple TV forgets AirTandem, you're asked for a code again the next time you turn it on.

If the Apple TV accepts the code but never starts playing, check that Windows Firewall allows incoming connections to AirTandem. The Apple TV has to reach this computer to keep time with it.

## What's playing

AirTandem sends the title, artist, album and cover art of what's playing to AirPlay speakers that can show it, and updates it when the track changes. Google Cast and UPnP speakers get the track that was playing when they were turned on. Google Cast devices keep showing that track, as Google's receiver can't change it without interrupting the sound. To update it, turn the device off and on again.

AirTandem can read what's playing from:

- apps that show their track in the Windows media controls, such as Spotify, Apple Music, foobar2000, Chrome, Edge and Firefox
- the window titles of foobar2000, Winamp, VLC, Spotify, MusicBee, AIMP, Chrome, Edge and Firefox
- iTunes

If no track details are available, AirTandem sends the app's name instead. For all system audio, AirTandem uses whichever app Windows shows in its media controls. Inputs have no track details.

## Controlling playback from a speaker

While an AirPlay speaker is on, its own play, pause, next and previous buttons, or those on its remote or app, control the source:

- Apps that show their track in the Windows media controls are told directly.
- Other apps get the matching media key, as if you'd pressed it on a keyboard. Most players respond to these.
- For all system audio, the command goes to whichever app Windows shows in its media controls.
- Inputs can't be controlled.

Once you've set the AirPlay volume in AirTandem, compatible volume buttons adjust it in steps of 5. Sonos and some other speakers send their new volume instead, and AirTandem shows it in the Speakers list.

UPnP, Google Cast and this computer's speakers can't send commands back.

### HomePod touch and Siri

Tap the top of a HomePod to pause or resume, double-tap for the next track, and triple-tap for the previous one. With a stereo pair, either HomePod works. The sound takes two to three seconds to follow, as the HomePod first plays what it has already received.

You can also ask Siri on the HomePod to pause, resume, or go to the next or previous track. To carry on after pausing, say “resume”. If you say “play”, Siri may start something from Apple Music instead, which disconnects the HomePod from AirTandem. The same can happen with “resume” after you've asked Siri to stop. The HomePod doesn't tell AirTandem about these requests. To carry on after “stop”, press play in the source app or press Ctrl+Alt+Shift+P.

## Volume

The Volume slider sets the selected speaker's volume, from 0 to 100. Use the arrow keys, Page Up and Page Down, or Home and End when the slider has focus. From anywhere in the window, Ctrl+Up and Ctrl+Down change it by 5.

- For UPnP and Google Cast speakers, this is the speaker's own volume, so it's the same volume its own app shows. It's only available once the speaker is on.
- Some AirPlay speakers send AirTandem their volume. Sonos does so whenever it changes, and AirTandem asks for it when you turn a Sonos on, unless you've already set one. A Denon does so about every 25 seconds, and its scale is slightly different, so AirTandem ignores differences of 3 or less. AirTandem remembers a volume changed on a Sonos, but not one changed on another speaker. If a speaker hasn't sent its volume, AirTandem leaves it alone until you set one. Until then, the slider starts at 20 and the row says “volume not set”, and nothing is sent until you move the slider. Once it knows the volume, AirTandem remembers it and sets it each time the speaker turns on. Buttons that only ask for louder or quieter don't work until AirTandem knows the volume.
- For speakers on this computer, AirTandem sets the level itself, and remembers it between runs. The Windows volume still applies as well.

## Lining up speakers with a delay

Network speakers buffer audio before they play, and different makes buffer different amounts. AirPlay typically adds a couple of seconds. UPnP and Google Cast speakers can lag several seconds, and speakers on this computer play almost straight away. To get them in step, delay the faster speakers.

Sonos speakers can play slightly later than other AirPlay speakers and receivers. In testing, a delay of 300 milliseconds on a Denon CEOL and a Yamaha R-N803D kept them in step with a pair of Sonos Era 100s. That's a good starting point, but your setup may be different.

1. Select the speaker that plays first, which is usually one on this computer.
2. Move to Delay in milliseconds and enter a value from 0 to 5000. For example, if the PC plays half a second before the kitchen speaker, set the PC delay to 500.
3. Press Tab to leave the box. If the speaker is on, the new delay applies while it's playing. You'll hear a short gap or skip once the audio already sent to the speaker has played: about two seconds later for AirPlay, and longer for UPnP and Google Cast.
4. Listen again, and adjust the delay until the speakers are in step.

AirTandem remembers each speaker's delay. Set it to 0 to remove the extra delay. Timing can vary between devices, so exact synchronisation isn't guaranteed.

## Equaliser and balance

Choose Source, Sound adjustments, or press Ctrl+E. The dialog has a slider for each of ten frequency bands, from 31 Hz to 16 kHz, and one for balance. Changes are heard straight away on every speaker, and AirTandem remembers them.

- Each band goes from -12 to 12 decibels, and is named with its frequency and "dB", such as "31 Hz, dB". 0 leaves it unchanged. Up raises a band and Down lowers it.
- Balance goes from -100, left only, to 100, right only. 0 is the middle.
- Reset sets everything back to 0.
- Press Escape or choose Close when you're done.

Raising several bands a long way can make loud music distort. If it does, lower the bands you raised, or lower the bands you didn't want instead.

## Turning speakers back on at the start

By default, AirTandem reconnects each speaker that was on when you quit as soon as it finds that speaker again. It restores local volume and any AirPlay volume you set. UPnP and Cast devices use their own current volume.

Speakers are only turned back on once AirTandem finds the source you last used. If that app isn't running or hasn't played anything yet, AirTandem says the speakers weren't turned back on and leaves them off. Start playing in the app and press **F5**, or press **Ctrl+L** and choose a source, and the speakers come back on.

To check the source before anything plays, open **File** and untick **Turn speakers back on at start**. To leave speakers off for just the next launch, press **Ctrl+Shift+T** before you exit.

## Playing from another computer

AirTandem can also receive audio, so another computer can play through this one's speakers or headphones.

1. On the computer that will play the audio, choose File, Receive audio from other computers. Windows may ask whether AirTandem can use the network. Allow it on private networks, or the other computer can't find it.
2. On the computer that's sending, press F5 in AirTandem. This computer appears in the Speakers list as "AirTandem on" and its computer name, as a UPnP speaker.
3. Turn it on like any other speaker.

The audio plays on the receiving computer's default sound device. The sender's Volume slider sets the level, and the receiving computer's own volume still applies. Most other apps that send to UPnP speakers can use it too, as long as they send 16-bit WAV or 16-bit uncompressed audio.

Receiving is off by default. Once enabled, it stays enabled across restarts. Other devices on the network can send audio to this PC, so only use this on a trusted network. Untick **Receive audio from other computers** in the **File** menu to stop receiving.

## Running in the background

AirTandem keeps playing while its window is hidden. It has an icon in the notification area while it's running.

To hide the window, choose File, Hide in the notification area, or press Ctrl+H. To show it again:

- press Ctrl+Alt+Shift+A from any app, or
- press Windows+B to move to the notification area, find AirTandem and press Enter.

The icon's context menu has Show AirTandem, Turn all speakers off and Exit.

### Global hotkeys

Global hotkeys are on by default and work even when the window is hidden.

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
| Check for updates | Shift+F1 |
| Exit | Alt+F4 |

The menus list the main window commands and their shortcuts.

## Updates

AirTandem checks for a new version when it starts. If there is one, it shows what's new and asks whether to install it. To check yourself, choose Help, Check for updates, or press Shift+F1.

When you choose Yes, AirTandem downloads the new version and checks it against AirTandem's signing key before anything is changed. It then closes, puts the new version in its folder and starts again. Your settings are kept, and speakers that were on are turned back on unless you've turned that off. AirTandem needs to be able to write to its own folder to update, so keep it somewhere such as `C:\Apps\AirTandem` rather than Program Files.

To stop the check at startup, choose File, Check for updates at start. Checking tells GitHub your network address and which version of AirTandem you have.

Versions before 0.1.4 can't update themselves. Download the latest version once by hand, and it'll update itself from then on.

## Troubleshooting

### My speaker is missing

Check that the speaker is awake and on the same network as the PC. Guest Wi-Fi may prevent devices from finding one another. For Bluetooth headphones, connect them in Windows first. Press **F5** and wait for the search to finish.

### I hear my screen reader through the speakers

Press **Ctrl+Shift+T** in AirTandem. Start playback in your music app, press **F5**, then press **Ctrl+L** and select that app. Check the selection before turning speakers on again.

### I hear the app on this computer as well as the speakers

Choose the app as the source, then tick **Silence the source on this computer** in the **Source** menu. See [Silencing the source on this computer](#silencing-the-source-on-this-computer). Don't mute the app in Windows, as that silences the speakers too.

If that doesn't work for an app, and you have an output you don't listen to, you can send the app there instead. AirTandem captures an app whichever output device it plays on:

1. Press **Windows+R**, type `ms-settings:apps-volume` and press **Enter** to open the volume mixer in Settings.
2. Find the app in the list of apps and expand it.
3. Change its **Output device** to a device you don't listen to, such as a monitor without speakers.

To hear the app on this computer again, set its output device back to **Default**. Windows remembers the choice, so AirTandem doesn't need to be running to undo it.

This only works if the app uses Windows' default device. If the app has its own output setting, change that in the app instead. In foobar2000, for example, it's under File, Preferences, Playback, Output.

If this computer has only one output device, there's nowhere else to send the app, and you'll hear it here as well. A virtual audio device, such as VB-Audio Virtual Cable, adds an output that nobody hears.

### The volume shortcut does nothing

If an AirPlay speaker is on but its row says “volume not set”, move the **Volume** slider to set an initial level. The global volume keys skip speakers with unknown levels. For UPnP and Cast, wait until the speaker connects and reports its volume.

### I still need help

[Report a problem on GitHub](https://github.com/kieranlittle667/airtandem/issues). Include the version from **Help**, **About AirTandem**, your Windows version, the source and speaker, and what happened. For screen reader issues, include the keys you pressed and what you heard.

## Settings and logs

Choose **File**, then **Open settings folder**. The default location is `%APPDATA%\AirTandem`. The folder contains `settings.json`, the log and, after you press F1, a copy of this guide called `guide.html`.

AirTandem logs warnings and errors to `airtandem.log`. For more detail, exit AirTandem, open PowerShell in the folder containing the executable and run these commands.

```powershell
$env:AIRTANDEM_LOG = 'debug'
.\AirTandem.exe
```

Reproduce the problem, then exit and start AirTandem normally to return to the usual logging level. Review any log excerpt before sharing it. **Keep settings.json private** because it can contain AirPlay passwords and pairings.

## Known limitations

- Network speakers lag behind, by a couple of seconds for AirPlay and more for others. That suits music better than video.
- Apple TVs and Macs that only allow devices on the same Apple Account can't be used, nor can Macs that ask for an on-screen code. See [Apple TVs and Macs](#apple-tvs-and-macs).
- AirTandem can silence an app on this computer while sending it, but not all system audio, inputs or screen readers.
- Audio is sent to network speakers uncompressed, at about 1.4 megabits per second for each speaker. Wi-Fi speakers on a weak connection may stutter.
- Receiving only plays 16-bit WAV and 16-bit uncompressed audio, so apps that send MP3 or other compressed formats can't play through it.
- When you close AirTandem, it tells network speakers to stop. If the computer goes to sleep or loses its connection instead, the speakers stop once their buffer runs out.
