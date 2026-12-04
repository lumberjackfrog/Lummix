# Studio smoke tests

Run these commands from the repository root with Python 3.12 and the Rust toolchain pinned in `rust-toolchain.toml`. On Windows, first build the native listener for the two wrist tests in an x64 Visual Studio developer shell.

```powershell
cargo build --locked --release --lib --target x86_64-pc-windows-msvc --manifest-path windows/host-rs/Cargo.toml --target-dir .build/host
```

On all platforms, build the WebAssembly controls and run the browser tests.

```sh
rustup target add wasm32-unknown-unknown
cargo test --locked --manifest-path windows/controls-rs/Cargo.toml --target-dir .build/controls
python windows/controls-rs/build_controls.py
python -m pip install -r tests/ui/requirements.txt
python -m playwright install chromium
python -m unittest discover -s tests/ui -v
```

The suite loads the shipping HTML, CSS, JavaScript and Rust WebAssembly in isolated Chromium profiles at desktop and phone sizes. The Studio fixtures intercept requests and use synthetic devices to check microphone consent, readiness transitions, same-device reconnection, pause across reload, gain snapping and the browser preview's audio controls. For an existing compatible Chromium executable, set the optional `LUMMIX_TEST_CHROMIUM` environment variable to its absolute path.

A WebView2 bridge fixture checks the desktop title bar at 1450, 390 and 320 pixels, including keyboard actions, maximize/fullscreen state changes, dragging and double-clicking. The browser and wrist views run without desktop window buttons. Real Windows resizing, taskbar and tray behavior are tested separately with the native host.

The embedded Spotify tests load the same Studio shell with a local bridge fixture. They check the library’s projected bounds and history, trusted host origin, player settings across delayed and offline saves, independent outgoing mutes, artwork tint and supported transport commands. The fixture supplies all media, permissions and responses for these tests. Signed-in Spotify playback and Windows audio capture require separate native checks.

On Windows, set `LUMMIX_HOST_DLL` to the output of a release build of `windows/host-rs` to run the wrist suite. It serves the production panel from a private native loopback listener and compiles the same WebAssembly module under its content security policy. A private synthetic mixer verifies the accessible mute buttons and keyboard fader with the saved snap preference. The wrist suite also serves a temporary vendor tree through the native preview, verifying file policy, CSS rendering, and the setup token contract with a simulated driver controller. Both tests exercise private loopback listeners and leave the installed app and devices untouched.
