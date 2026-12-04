# Lummix

Lummix gives VRChat one microphone for your voice and music. The WebView-only Windows preview opens your Spotify library inside the mixer. You can listen privately or choose to send the song to VRChat alongside your voice. The two faders and voice ducking control what other people hear. Mixing runs on your PC.

**[Get Lummix for Windows from Microsoft Store](https://apps.microsoft.com/detail/9NFD5LPTV4HB)**

## Connect the WebView preview to VRChat

1. Open Lummix from Start. In **Library**, sign in on Spotify’s website and pick a song. Use Spotify’s own volume control to set your listening level.
2. Open **Settings → Audio routing → Set up Lummix**. Pick your physical microphone and choose **Save**. If setup asks for VB-CABLE, approve the VB-Audio driver and restart Windows when prompted. Reopen Lummix from Start if needed.
3. In **VRChat → Settings → Audio & Voice → Microphone**, choose **Lummix (VB-Audio Virtual Cable)** or the device name shown in setup. Speak and check the input meter. VRChat remembers this choice separately in desktop and VR mode.
4. To share the song, turn on **Settings → Audio routing → Send web music to VRChat**. It starts off. The **Spotify** fader sets the outgoing level and **Mute Spotify** silences the music for VRChat while you keep listening.

Automatic mixing continues while Lummix runs in the tray. **Settings → Audio routing → Pause mix** releases capture and keeps the mix paused across restarts. Choose **Resume mix** there to start again. To open Lummix at sign-in, turn on **Settings → Application → Start with Windows**.

Microsoft Store delivers updates to the Store edition. The [standalone 1.0.8 release](https://github.com/lumberjackfrog/Lummix/releases/tag/v1.0.8) uses the updater in Settings.

**Troubleshooting.** **Settings → Application → Diagnostics → Open logs** saves a snapshot of the mix, cable and Spotify capture status. The local files contain event codes, app version, Windows build and times. Together they use at most 128 KiB. You can clear them there or share one yourself when reporting a problem.

## At the controls

**Library** opens Spotify’s full website. Use its search, playlists and queue, or the mixer’s Back, Forward and Reload buttons. **Now playing** shows the track, artist and cover from that same session. Previous, Play/Pause, Next and Stop are available when Spotify supports them for the current item. Select the cover or **Library** to browse again. Switching views, opening Settings, minimizing and sending the window to the tray keep the session open.

In **Settings → Appearance**, **Follow artwork and XSOverlay colors** applies the current cover’s palette to the mixer. **Tint Spotify’s library** extends it to Spotify’s library surfaces. Switch the tint off to keep Spotify’s own library colors.

Web sign-in stays in a separate browser profile on this PC. If Spotify asks for a different sign-in method, use the email option it offers. Playback availability depends on Spotify and protected media support in your Windows browser runtime. [Spotify's web player help](https://support.spotify.com/us/article/web-player-help/)

**Settings → Web player → Use less memory while listening** is on by default. While music plays, Lummix requests a smaller browser memory budget after 15 seconds without input or when you switch apps. Interacting with the mixer restores the usual budget.

To let a paused player sleep after ten minutes with Lummix minimized or in the tray, enable **Settings → Web player → Sleep web player when paused**. Reopening Lummix wakes the player. Press **Play** to resume. This setting starts off.

Open **Settings → VRChat chatbox** to design the message above your avatar. Pick a preset or one of three custom layouts. Type your own text, insert `{title}` or `{artist}`, and check the private preview. The embedded player currently supplies the title and artist without a track timeline. Select **Save changes** to keep your layout, timings and port.

To share, turn on **OSC → Enabled** in VRChat’s Action Menu, then **Share now playing** in Lummix. The default posts once per song on local port **9000**, spaces changes at least **10 seconds** apart and clears when playback pauses. You can also repeat a message during a long track. If you changed VRChat’s input port, enter the same port in Lummix. [VRChat OSC settings](https://docs.vrchat.com/docs/osc-overview)

If you already route OSC through another app, choose **Local OSC router**, enter its listening port and forward `/chatbox/input` to VRChat. After saving, **Check connection** looks for a local listener without posting to your avatar. Other tracking routes can stay as configured. VRChat displays one chatbox per avatar. If you also send captions or TTS text there, leaving repeats off gives the other app time to display its messages.

For an existing XSOverlay install, use **Settings → XSOverlay → Update add-on** when offered, then restart XSOverlay.

If you use OVR Toolkit, open **Settings → OVR Toolkit → Install wrist module**. At your next VR session, restart OVR Toolkit and open **Lummix** on its wristwatch. The module controls your microphone, outgoing music mute, Spotify playback and personal listening volume. [OVR Toolkit setup](docs/ovr-toolkit.md)

**Settings → Discord activity** shows how to link the Spotify account you use in Lummix to Discord. Once Discord sees playback, use **+** in a chat to invite friends with Spotify Premium to listen along. Builds with a registered Lummix activity also offer an optional switch to share the song and artist. [Discord’s Spotify guide](https://support.discord.com/hc/en-us/articles/360000167212-Discord-Spotify-Connection)

| Control | What it changes |
| --- | --- |
| Microphone and Spotify faders | Independent outgoing gains from 0–200%. The center is unity gain. Set your personal playback volume in Spotify. |
| Lower music while I talk | Starts at 12 dB of reduction. The music fades down over 350 ms, holds through short pauses, then returns over one second. |
| Settings → Audio routing | Choose your microphone, enable outgoing music, and pause or resume the mix. |
| Settings → Mixer controls | Set slider movement to Smooth, 5, 10, or 20 percentage points. |
| Settings → Appearance | Follow album artwork or keep your own background. |
| Desktop window | Drag the Lummix header to move it. The top-right buttons minimize, maximize or restore, toggle fullscreen, and close. F11 toggles fullscreen and Escape leaves it. Close keeps the mixer in the system tray by default. Choose **Exit Lummix** from the tray to quit. |

**Using XSOverlay?** Open **Settings → XSOverlay → Install add-on** in Lummix. Restart XSOverlay and open the music note on your wrist. The mic and music mute buttons control what reaches VRChat. The wrist slider changes Spotify’s own listening volume. At zero, Spotify also supplies silence to the mix. Keep Lummix running while using the controls.

After a Steam repair or update, Settings can check the installed files and reapply the add-on. You can remove it from the same screen. The desktop mixer also works without XSOverlay.

<details><summary>Windows mixer and XSOverlay wrist screenshots</summary>

| Now playing | XSOverlay wrist preview |
| --- | --- |
| [![Lummix mixer showing the original First Light sample cover](setup/store/listing/en-us/01-desktop.png)](setup/store/listing/en-us/01-desktop.png) | [![XSOverlay wrist preview showing the same sample track and listening-volume slider](setup/store/listing/en-us/03-wrist.png)](setup/store/listing/en-us/03-wrist.png) |

</details>

## If you hear yourself

Open **Windows Sound → Recording → Lummix → Properties → Listen** and clear **Listen to this device**. That switch plays a copy of the outgoing mix in your headphones. Your headset or audio interface can also have its own mic monitoring control.

If your speakers go quiet after installing VB-CABLE, open **Windows Settings → System → Sound**. Under **Output**, select your usual speakers or headset. Under **Input**, select your everyday microphone. In **VRChat**, keep the exact virtual microphone shown by Lummix. You can switch Windows devices again when you change headsets.

In the preview, **Settings → Audio routing → Virtual mic & device details → Restore my audio devices** appears when VB-CABLE takes over a Windows default and the previous device is connected. Lummix remembers speakers, microphones, and call devices separately before installing the driver.

To check audio before joining a world, enable the music route if you want to test it, pause the mix and choose **Settings → Audio routing → Test my mix**. Speak and play a song in **Library**. For eight seconds the three meters hold the peak levels of your microphone, Spotify and the mix after gains, mutes and voice ducking. This private check opens an input-only stream and discards the mixed samples in memory. Closing the panel ends it early.

If you can hear the song but VRChat receives only your microphone, check **Send web music to VRChat**, the **Spotify** fader and its mute. Play a song in **Library**, watch the Spotify meter in Lummix, then check the microphone meter in VRChat. Keep your usual speakers or headset selected as your Windows output.

## Compatibility

The Microsoft Store edition runs on 64-bit Windows 11 with Microsoft Edge WebView2. Sign in to Spotify in Lummix. Optional wrist controls use your installed copy of XSOverlay or OVR Toolkit.

Lummix saves your microphone choice, gains, ducking, window placement and appearance for your Windows account. On upgrade from an older player selection, the preview opens **Library** with web music sharing off. You can enable it under **Audio routing**.

## Build and test

The browser interface lives in `studio/` and the audio, device discovery and desktop window live in `windows/`. The one-file installer is built from `setup/Lummix.nsi`. The Windows build instructions list the native toolchain and verified vendor downloads. [Windows build guide](windows/BUILD.md)

The development build runs the Windows launcher, device setup, Spotify integration, local API and audio mixer in Rust. It uses WebView2 for the desktop and ships without a Python runtime. You can reproduce the callback benchmarks and Windows receiver latency tests on the same hardware. [Rust benchmark chart and measurements](docs/native-audio.md)

The Studio tests run the WebAssembly controls and Chromium with fixture devices. On Windows, two wrist tests also load the native listener. The test guide includes the build commands for a fresh checkout. [Studio test instructions](tests/ui/README.md)

The original Lummix code is available under the [MIT License](LICENSE). Third-party drivers, libraries, media and trademarks retain their respective rights. [Third-party notices](THIRD_PARTY.md)

[Code signing policy and privacy](docs/code-signing.md)
