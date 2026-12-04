# Code signing policy

Lummix is maintained by [lumberjackfrog](https://github.com/lumberjackfrog), the project’s author, reviewer and release approver. Changes from contributors require maintainer review. Windows builds use the public repository and its [installer workflow](../.github/workflows/windows-installer.yml). The maintainer approves each release for distribution.

Microsoft signs and delivers the Store edition. Its updates arrive through Microsoft Store. The earlier standalone GitHub installer is unsigned. The standalone updater verifies its signed release metadata and the downloaded installer's SHA-256.

## Privacy

Lummix processes microphone audio, Spotify playback and voice ducking on your Windows PC. Saving a microphone lets Lummix remember your selected route. Music sharing starts off. To include music in the virtual microphone, turn on **Send web music to VRChat**. **Pause mix** releases the route and keeps mixing paused across launches. Applications such as VRChat handle transmission to other people. Settings and diagnostic logs are stored locally.

In the integrated web player, Spotify handles sign-in, browsing and playback. Its WebView2 profile is stored for your Windows account. You choose whether web audio is included in the virtual microphone. Share audio only when you have permission to play it for others. Setup downloads the optional VB-CABLE driver from VB-Audio. XSOverlay and OVR Toolkit communicate locally with Lummix.

The optional VRChat chatbox sends the song text you select to a local OSC port. VRChat decides who can see it. If enabled and available, Discord activity sends the current track to the Discord desktop client. Spotify account linking and Listen Along are managed by Discord. [Spotify privacy](https://www.spotify.com/legal/privacy-policy/) · [Discord’s Spotify connection](https://support.discord.com/hc/en-us/articles/360000167212-Discord-Spotify-Connection) · [VB-Audio](https://vb-audio.com/) · [Third-party notices](../THIRD_PARTY.md)
