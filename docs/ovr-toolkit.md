# OVR Toolkit wristwatch

1. Install **OVR Toolkit** from your Steam Library. Lummix checks the libraries registered with Steam, including libraries on other drives. [OVR Toolkit on Steam](https://store.steampowered.com/app/1068820/OVR_Toolkit/)
2. Open **Lummix → Settings → OVR Toolkit** and choose **Install wrist module**. If you just installed OVR Toolkit, choose **Check again** first.
3. The next time you use VR, start or restart OVR Toolkit from Steam. Open **Lummix** on its wristwatch. Keep Lummix running on your PC or in its tray.

**Mute microphone** and **Mute outgoing music** change the mix sent to VRChat. The corresponding **Unmute** button restores that channel. Turn on **Send web music to VRChat** in Lummix’s Audio routing settings to include Spotify in the mix.

**Quieter** and **Louder** use the volume steps supported by Spotify and show the value the player reports. At 0%, Spotify also supplies silence to the VRChat mix. The outgoing fader and mute keep their settings. Previous, Play/Pause, Next and Stop appear as Spotify makes them available.

Use **Update wrist module** or **Repair wrist module** if Settings offers it. **Remove wrist module** disconnects access and removes Lummix’s own plugin. If OVR Toolkit has locked the file, close OVR Toolkit and choose **Check again**, then **Remove wrist module**. If another application changed the file, **Disconnect wrist access** revokes the connection and preserves the file.

## Building and validating the module

The source is `windows/ovr-toolkit/WristModule.cs`. Run `python windows/ovr-toolkit/build_module.py` on Windows with Visual Studio’s C# compiler to reproduce the first-party DLL. The builder verifies the downloaded OVR Toolkit SDK and Microsoft .NET Framework 4.7.2 reference assemblies. The Windows host embeds the finished DLL. The Steam installation supplies OVR Toolkit’s SDK at runtime. [Official module SDK and wristwatch API](https://wiki.ovrtoolkit.co.uk/#/CustomModules)

After building, run `python windows/ovr-toolkit/verify_module.py` to exercise the compiled SDK buttons against an isolated, signed loopback service. It checks both mutes, transport, volume steps and the response signature without starting OVR Toolkit or SteamVR.

Installation writes `Plugins/Lummix.OVRToolkit.dll` in the detected OVR Toolkit install and creates a separate per-install credential in the current Windows account’s Credential Manager. The module and Lummix sign the exact loopback request and response. Lummix rejects replayed requests and scopes writes to the two mute switches, current Spotify transport capabilities and personal volume. Opening the Settings page only checks installation.
