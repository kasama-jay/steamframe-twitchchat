# Twitch Chat for Steam Frame

An experimental, native SteamVR overlay. It shows recent Twitch chat next to the left or right **tracked controller** while another VR app runs. Chat is read-only over legacy anonymous Twitch IRC (TLS); there's no sign-in, companion PC, or local server.

## Install the ARM64 test build

1. [Download the Linux ARM64 release archive](https://github.com/kasama-jay/steamframe-twitchchat/releases) and copy it to `Downloads` on your Steam Frame. If updating, quit Twitch Chat from its dashboard tab first.
2. In Desktop Mode, open a terminal on the headset. Run as your normal user, not with `sudo`:

   ```sh
   cd ~/Downloads
   tar -xzf steamframe-twitchchat-v0.1.1-linux-arm64.tar.gz
   cd steamframe-twitchchat-v0.1.1-linux-arm64
   ./install.sh
   ```

   The release includes a `.sha256` file; if you downloaded it too, verify the archive before extraction with `sha256sum -c steamframe-twitchchat-v0.1.1-linux-arm64.tar.gz.sha256`.
3. With native SteamVR running, use **SteamVR dashboard → + → Twitch Chat**. If the launch entry doesn't appear, run `~/.local/opt/steamframe-twitchchat/launch.sh` on the headset instead. After launch, open the **Twitch Chat** dashboard tab.
4. Click the channel field, use the controller laser to enter the Twitch login (not the URL) on the built-in keyboard, and select **Save**. To disconnect from Twitch, select **Clear**, then **Save**. Pick **Left** or **Right** and adjust the **Background** opacity with **− / +**. Close the dashboard to play; the wrist panel itself doesn't capture input.

### First hardware check

- Start with `~/.local/opt/steamframe-twitchchat/launch.sh --demo` to see sample messages without a network connection. Quit it from the dashboard before launching the live app.
- Check both controllers, wrist angle and readability, and whether text stays opaque when lowering the background opacity. Then open a standalone VR title, first with the overlay already running and then with the game already running. Try briefly letting the chosen controller lose tracking.
- Try a busy Twitch channel. Only new messages are shown, not chat history. The display keeps a small rolling buffer and caps wrist image updates at about 1.3 Hz.

### Troubleshooting

- To configure chat without the dashboard, quit the overlay, then run `~/.local/opt/steamframe-twitchchat/launch.sh --channel YOUR_CHANNEL --hand left --opacity 72` with SteamVR running. Overrides are saved. You can also create or edit `${XDG_CONFIG_HOME:-$HOME/.config}/steamframe-twitchchat/settings.conf` while the overlay is closed; set `channel=YOUR_CHANNEL` on its own line.
- The bundled OpenVR SDK defaults to a build-machine registry path. The app now looks for your standard OpenVR registry under `${XDG_CONFIG_HOME:-$HOME/.config}/openvr/openvrpaths.vrpath` first. If you use a nonstandard SteamVR registry, set `VR_PATHREG_OVERRIDE` to its full path when launching.
- `~/.local/opt/steamframe-twitchchat/launch.sh --probe twitch` checks whether Twitch still accepts an anonymous connection and channel join, without starting VR.
- Terminal launches print diagnostics to the terminal. Desktop/dashboard launcher output goes to `${XDG_STATE_HOME:-$HOME/.local/state}/steamframe-twitchchat/overlay.log`. Chat messages are not written to disk.
- The original demo launched on a Steam Frame with a manual registry override. The built-in keyboard and automatic registry discovery still need a headset retest. Native gameplay, launch order, wrist angle, Steam Link, compositor recovery, and long sessions are also hardware test items. The first build uses `SetOverlayRaw`; please report flicker or crashes on busy channels. Legacy anonymous Twitch IRC isn't a guaranteed API, and emotes and unsupported scripts aren't rendered as native glyphs in this build.

## Build

On x86-64 Linux with Podman, Rustup (stable Rust 1.89 or later), and the AArch64 GNU Rust target:

```sh
rustup target add aarch64-unknown-linux-gnu
cargo test --locked
cargo run --locked -- --probe twitch
./packaging/build-frame.sh
```

The build script uses a Debian 11 cross toolchain and packages the result in `dist/`. With an existing compatible AArch64 linker/sysroot, `cargo build --locked --release --target aarch64-unknown-linux-gnu` and `./packaging/package-frame.sh` also work. For a devkit test, upload the extracted bundle with the Steam Linux Runtime 3.0 ARM64 (Sniper) and start `steamframe-twitchchat`.

The app and rendering logic are Rust. A small C bridge uses Valve's OpenVR SDK 2.15.6 C ABI; the packaging script integrity-checks Valve’s ARM64 client library. [PhoneCast VR](https://github.com/bangfireball/Phonecast_VR) is the reference for native overlay registration and controller placement.
