# Twitch Chat for Steam Frame

An experimental, native SteamVR overlay. It shows recent Twitch chat attached to the **left controller**, **right controller**, or **headset** while another VR app runs. Chat is read-only over legacy anonymous Twitch IRC (TLS); there's no sign-in, companion PC, or local server.

## Install the ARM64 test build

1. [Download the Linux ARM64 release archive](https://github.com/kasama-jay/steamframe-twitchchat/releases) and copy it to `Downloads` on your Steam Frame. If updating, quit Twitch Chat from its dashboard tab first.
2. In Desktop Mode, open a terminal on the headset. Run as your normal user, not with `sudo`:

   ```sh
   cd ~/Downloads
   tar -xzf steamframe-twitchchat-v0.4.1-linux-arm64.tar.gz
   cd steamframe-twitchchat-v0.4.1-linux-arm64
   ./install.sh
   ```

   The release includes a `.sha256` file; if you downloaded it too, verify the archive before extraction with `sha256sum -c steamframe-twitchchat-v0.4.1-linux-arm64.tar.gz.sha256`.
3. With native SteamVR running, use **SteamVR dashboard → + → Twitch Chat**. If the launch entry doesn't appear, run `~/.local/opt/steamframe-twitchchat/launch.sh` on the headset instead. After launch, open the **Twitch Chat** dashboard tab.
4. Click the channel field, use the controller laser to enter the Twitch login (not the URL) on the built-in keyboard, and select **Save**. To disconnect from Twitch, select **Clear**, then **Save**. Pick **Left**, **Right**, or **Head**, and adjust the **Background** opacity with **− / +**. Close the dashboard to play; the chat panel itself doesn’t capture input.

### Update from inside VR

If you’re upgrading from before v0.4.0, install the current release manually once. The dashboard then checks the public GitHub Releases page on startup. Open **Updates** (or **Update ready**), select **Check for updates** to refresh, then **Install update** and **Restart overlay**. It only installs when you press the button. No GitHub sign-in or `sudo` is needed. GitHub prereleases are included because that’s where the current headset builds are published.

The updater checks the ARM64 archive’s size and SHA-256 against the public GitHub release metadata. It stages a complete copy before atomically replacing the installed bundle, without running the downloaded installer script. Settings are stored outside the bundle and are preserved. Backups are kept under `~/.local/opt/.steamframe-twitchchat-previous-*/bundle`; the exact path is printed in the launcher log. Builds run directly from Downloads or the Devkit can check for updates, but only the normal per-user installation can install them. The offline demo doesn’t check GitHub.

`~/.local/opt/steamframe-twitchchat/launch.sh --check-update` checks for a newer release without opening SteamVR.

### Position and size

Open **Placement** in the Twitch Chat dashboard. The **X / Y** buttons move the panel by 2 cm along the active anchor’s local axes. With **Head** selected, positive X moves it right and positive Y moves it up. Each anchor remembers its own offset; **Reset offsets** affects only the selected anchor. **Chat height** controls how many wrapped lines fit at once (2–18); text size stays the same. Usernames get stable, automatically assigned colors.

For manual configuration, the settings file also accepts `anchor=head`, `rows=12`, `head_x_cm=10`, and `head_y_cm=-4` on separate lines. The left and right anchors use `left_x_cm`, `left_y_cm`, `right_x_cm`, and `right_y_cm`. Positive or negative offsets up to 60 cm are supported. The equivalent launch flags for anchor and height are `--anchor head --rows 12`.

### Emotes

Twitch global, subscriber/channel, and other native emotes are rendered from the emote IDs in live Twitch IRC messages. BetterTTV global, channel and shared sets and 7TV global and active channel sets load automatically over HTTPS for the selected channel. Native Twitch tags win on a conflict; for text matches, channel sets win over global sets, and 7TV wins ties. 7TV zero-width emotes stack over the preceding emote. BetterTTV’s special modifier commands (such as `h!`) are displayed as text; they are effects, not normal emote images.

Emote images are fetched on demand and saved under `${XDG_CACHE_HOME:-$HOME/.cache}/steamframe-twitchchat/emotes-v1`. The disk cache is shared across channels and sessions, and capped at **512 MiB** and **4,096 images**. The least-recently-used images are removed first. Only recently used decoded images stay in RAM. BetterTTV and 7TV’s emote lists still refresh separately so changed channel sets can take effect. The overlay shows the original text until the image loads and keeps text visible if the asset is unavailable. Animated GIF, WebP and APNG emotes play on the Vulkan texture path at up to 12 updates/sec. If Vulkan is unavailable, the overlay uses still frames. To force still frames, quit the overlay and launch with `~/.local/opt/steamframe-twitchchat/launch.sh --static-emotes`.

### First hardware check

- Start with `~/.local/opt/steamframe-twitchchat/launch.sh --demo` to see sample messages and both static and animated sample emotes without a network connection. Quit it from the dashboard before launching the live app.
- Check both controllers, the head anchor, and readability, and whether text stays opaque when lowering the background opacity. Then open a standalone VR title, first with the overlay already running and then with the game already running. Try briefly letting the chosen controller lose tracking.
- Try a busy Twitch channel. Only new messages are shown, not chat history. The display keeps a small rolling buffer. On the raw texture path, chat updates are capped at about 1.3 Hz.

### Troubleshooting

- To configure chat without the dashboard, quit the overlay, then run `~/.local/opt/steamframe-twitchchat/launch.sh --channel YOUR_CHANNEL --anchor left --opacity 72` with SteamVR running. Overrides are saved. You can also create or edit `${XDG_CONFIG_HOME:-$HOME/.config}/steamframe-twitchchat/settings.conf` while the overlay is closed; set `channel=YOUR_CHANNEL` on its own line.
- The bundled OpenVR SDK defaults to a build-machine registry path. The app now looks for your standard OpenVR registry under `${XDG_CONFIG_HOME:-$HOME/.config}/openvr/openvrpaths.vrpath` first. If you use a nonstandard SteamVR registry, set `VR_PATHREG_OVERRIDE` to its full path when launching.
- `~/.local/opt/steamframe-twitchchat/launch.sh --probe twitch` tests the anonymous IRC join. `--probe-emotes ROOM_ID` tests provider lookups and downloads example emotes, without starting VR.
- Terminal launches print diagnostics to the terminal. Desktop/dashboard launcher output goes to `${XDG_STATE_HOME:-$HOME/.local/state}/steamframe-twitchchat/overlay.log`. Chat messages are not written to disk.
- The previous release was confirmed working on Steam Frame. This release’s animated overlay uploads still need a headset retest. Legacy anonymous Twitch IRC is not a guaranteed API, and unsupported scripts still fall back to a limited font.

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
