# Experimental Linux support (x86_64)

Linux support covers headless tools and experimental Wayland desktop wallpapers on x86_64. The Windows application and
release workflows retain their existing behavior.

## Arch Linux dependencies

Install the build tools, ALSA headers, Vulkan loader and fallback fonts:

```sh
sudo pacman -S --needed base-devel alsa-lib wayland vulkan-icd-loader ttf-dejavu
```

Use stable Rust with Cargo, rustfmt and Clippy. If you manage Rust through
rustup, install the toolchain with:

```sh
sudo pacman -S --needed rustup
rustup toolchain install stable --component rustfmt --component clippy
```

Install the Vulkan driver for your GPU (for example, `vulkan-intel` for Intel,
`vulkan-radeon` for AMD, or the appropriate NVIDIA driver). For CI or a
machine without a render device, install `vulkan-swrast` and use Mesa's
Lavapipe ICD. Neither X11 nor a Wayland compositor is required for headless rendering.

## Build and test

```sh
cargo build --locked -p frame-tools
cargo check --locked -p frame-pkg -p frame-scene -p frame-script -p frame-render \
  -p frame-audio -p frame-video -p frame-desktop-host -p frame-tools
cargo xtask ci
```

On Linux `cargo xtask ci` runs workspace formatting, strict Clippy and tests
for the supported packages and `xtask`. It uses `--locked` for Clippy and tests.
The UI and web crates remain workspace members. To lock the entry point too,
run `cargo run --locked --package xtask -- ci`, as the Linux CI job does.
To run only the synthetic CLI smoke test, use
`cargo test --locked -p frame-tools --test linux_headless`.

GPU tests require a working Vulkan ICD. On a headless machine without a hardware
adapter, install `vulkan-swrast` and select Lavapipe:

```sh
icd=$(find /usr/share/vulkan/icd.d -name 'lvp_icd*.json' -print -quit)
test -n "$icd" && VK_DRIVER_FILES="$icd" cargo xtask ci
```

If no audio device is available, use an ALSA null PCM for the existing sound
player lifecycle test (this does not test physical audio output):

```sh
alsa_config=$(mktemp)
printf 'pcm.!default { type null }\n' > "$alsa_config"
ALSA_CONFIG_PATH="$alsa_config" cargo xtask ci
rm "$alsa_config"
```

## Headless CLI

| Command | Purpose |
| --- | --- |
| `render-scene` | Render a scene directory or PKG at a given time to PNG |
| `render-live2d` | Render a local Live2D model to PNG |
| `pkg-extract` | Extract PKG archives |
| `tex-to-png` | Decode supported TEX images |
| `shader-audit` | Translate and audit local Wallpaper Engine shaders |
| `compare` | Compare two PNGs and optionally generate a difference image |
| `list-library` | Discover Steam Workshop and local wallpaper projects |
| `scene-dump`, `show-config` | Inspect scene and application settings |

Minimal off-screen example (no desktop session or Wallpaper Engine assets needed):

```sh
scene_dir=$(mktemp -d)
cat > "$scene_dir/scene.json" <<'JSON'
{"general":{"orthogonalprojection":{"width":64,"height":64},"clearcolor":"0.1 0.2 0.3"},"objects":[]}
JSON
cargo run --locked -p frame-tools -- render-scene "$scene_dir" \
  --out "$scene_dir/frame.png" --size 64x64
```

Open `$scene_dir/frame.png` to inspect the result. For a real scene, pass a local
scene folder or PKG. Use `--we-assets <path>` or `FRAME_WE_ASSETS` for the
Wallpaper Engine assets directory when needed.
Do not distribute proprietary Wallpaper Engine assets or Workshop content.

## Paths

| Purpose | XDG base directory | Default path |
| --- | --- | --- |
| Settings | `XDG_CONFIG_HOME` | `$HOME/.config/frame-rust/settings.json` |
| Catalog and downloads | `XDG_DATA_HOME` | `$HOME/.local/share/frame-rust/{catalog,downloads}` |
| Shader cache | `XDG_CACHE_HOME` | `$HOME/.cache/frame-rust/shader-cache` |

Linux uses the default when the corresponding XDG variable is unset, empty
or relative.

Steam discovery checks `STEAM_PATH`, the XDG data directory's `Steam` folder,
`~/.local/share/Steam`, `~/.steam/steam`, `~/.steam/root` and the standard
Flatpak Steam data location. It reads `steamapps/libraryfolders.vdf` and
`config/libraryfolders.vdf` for additional libraries, including a separate
Workshop library. Explicit asset and library directory overrides are retained.

## Desktop wallpapers on GNOME

On GNOME (Wayland), `frame-tools run-scene`, `run-color`, `run-live2d` and
`run-video` place wallpaper windows behind the desktop through a Wayland desktop
host and a small GNOME Shell extension. `run-video` plays videos, GIFs and still
images through the system `libmpv.so.2` (Ubuntu package `libmpv2`) on EGL. Install the extension and see the supported GNOME versions
in [docs/linux/GNOME.md](linux/GNOME.md). Other desktop commands remain unsupported.

## Desktop wallpapers on Hyprland (experimental)

The Wayland host selects the background-layer backend when the compositor
advertises `zwlr_layer_shell_v1`. Otherwise, it uses the GNOME Shell extension
on GNOME. Hyprland does not require the GNOME extension. Other layer-shell
compositors are not yet verified.

Install the Wayland dependencies above and your GPU's Vulkan driver. For video
wallpapers, install the system libmpv and EGL implementation:

```sh
sudo pacman -S --needed mpv libglvnd
cargo build --locked -p frame-tools
```

Run inside your Hyprland session. Use `hyprctl monitors` to find the output name.
Omit `--monitor` to run on all outputs; the examples use `eDP-1`, so replace it
with your connector name.

```sh
target/debug/frame-tools run-color --monitor eDP-1 --seconds 10
target/debug/frame-tools run-scene /path/to/scene --monitor eDP-1 --seconds 10
target/debug/frame-tools run-live2d /path/to/model3.json --monitor eDP-1 --seconds 10
target/debug/frame-tools run-video /path/to/video.mp4 --monitor eDP-1 --seconds 10 --mute
```

The scene example in the headless section also works as a minimal desktop smoke
fixture. Stop any other wallpaper daemon if its background obscures frame-rust.
Press Ctrl+C to stop the worker. No screen space is reserved, and the layer
surface does not accept keyboard or pointer input.

To check layer-shell configuration and repeated startup without mapping a
wallpaper, run inside a session:

```sh
cargo test --locked -p frame-desktop-host layer_shell_host_configures_target_and_restarts -- --ignored --nocapture
```

For actual rendering, run the four commands above and verify the wallpaper
appears on the selected output, application windows remain above it, input
works normally, and the wallpaper disappears on exit. Repeat without
`--monitor` and check monitor hotplug and scale changes on a multi-output setup.

If the host cannot connect, check `WAYLAND_DISPLAY` and `XDG_RUNTIME_DIR`. If it
reports an unsupported compositor, check that it advertises layer-shell.
For Vulkan initialization failures check the installed GPU driver. For video
failures check that `libmpv.so.2` can be loaded and EGL is available.

### Native verification

Tested on Arch Linux x86_64 (Hyprland), with Intel Iris Xe graphics and
one 1920×1080 output at 60 Hz and 125% scale:

- Layer-shell configuration and repeated startup.
- Animated color wallpaper and a static synthetic scene through Vulkan.
- A synthetic 640×360, 30 FPS video through libmpv/EGL with VA-API decoding.
  The video remains behind application windows without blocking input.
- Three consecutive color wallpaper runs, Ctrl+C shutdown, and a clear
  nonzero exit status for an unknown monitor.

Live2D, animated scene content, physical multi-monitor hotplug, mixed scales
and live scale changes have not been verified on Hyprland.

## Media-aware scenes (MPRIS)

On Linux, scenes exporting SceneScript media callbacks receive metadata,
playback state and timeline updates from MPRIS-compatible media players through
the user session D-Bus. The implementation is shared by the GNOME and layer-shell
Wayland hosts; native compositor verification is still pending. The monitor starts
only when a scene uses a media callback.

Players are discovered in the background. A playing player takes precedence
over paused or stopped players; the current player remains selected among
equally ranked players. Title, artist, album and album artist are exposed when
published by the player. Positions and durations are in seconds. Updates are
normally delivered within one polling interval (500 ms); player or bus errors
can delay them. Missing optional metadata fields are left empty; when no eligible
player is available, the monitor reports empty metadata and a stopped state.
The monitor retries after session bus failures; it does not need administrator
privileges.

Artwork, transport controls, web media integration and `run-music` are not
supported on Linux. The monitor does not change the player's playback or
download any data.

### Verification

Run the Linux tests, then exercise the real D-Bus protocol on an isolated bus
with synthetic players (requires `dbus-run-session` from `dbus`):

```sh
cargo test --locked -p frame-audio
dbus-run-session -- env FRAME_TEST_PRIVATE_MPRIS=1 cargo test --locked -p frame-audio --test mpris -- --ignored --nocapture
cargo test --locked -p frame-script media_timeline
```

For a native Wayland check, create this minimal scene (no proprietary assets
needed):

```sh
scene_dir=$(mktemp -d)
cat > "$scene_dir/scene.json" <<'JSON'
{
  "general": {
    "orthogonalprojection": {"width": 960, "height": 540},
    "clearcolor": "0.05 0.1 0.15"
  },
  "objects": [
    {
      "id": 1, "name": "Media metadata", "origin": "480 320 0",
      "size": "900 80", "pointsize": 8, "horizontalalign": "center",
      "verticalalign": "center", "color": "1 1 1", "alpha": 1,
      "text": {
        "value": "No media reported",
        "script": "let info = 'No media reported';\nexport function mediaPropertiesChanged(e) { info = e.title ? e.title + (e.artist ? ' - ' + e.artist : '') : 'No media reported'; }\nexport function update() { return info; }"
      }
    },
    {
      "id": 2, "name": "Playback state", "origin": "480 250 0",
      "size": "900 60", "pointsize": 8, "horizontalalign": "center",
      "verticalalign": "center", "color": "1 1 1", "alpha": 1,
      "text": {
        "value": "Stopped",
        "script": "let status = 'Stopped';\nexport function mediaPlaybackChanged(e) { status = e.isPlaying() ? 'Playing' : e.isPaused() ? 'Paused' : 'Stopped'; }\nexport function update() { return status; }"
      }
    },
    {
      "id": 3, "name": "Media timeline", "origin": "480 180 0",
      "size": "900 60", "pointsize": 8, "horizontalalign": "center",
      "verticalalign": "center", "color": "1 1 1", "alpha": 1,
      "text": {
        "value": "0 / 0 s",
        "script": "let timeline = '0 / 0 s';\nexport function mediaTimelineChanged(e) { timeline = Math.floor(e.position) + ' / ' + Math.floor(e.duration) + ' s'; }\nexport function update() { return timeline; }"
      }
    }
  ]
}
JSON
cargo build --locked -p frame-tools
target/debug/frame-tools run-scene "$scene_dir" --monitor eDP-1
```

Replace `eDP-1` with your output name. Start with no active MPRIS players.
Optionally install `playerctl` on Arch Linux to inspect player metadata and
playback state independently of the wallpaper:

```sh
sudo pacman -S --needed playerctl
playerctl --list-all
```

In a separate media player, start a local track the player exposes via MPRIS.
Verify the following on the wallpaper:

- The title and artist match `playerctl metadata`, state is Playing, and
  the displayed position advances while the duration remains stable.
- Pause and resume playback: state changes and the position stops and resumes.
- Seek to another position without changing tracks: the displayed position
  changes without waiting for new metadata.
- Change tracks: title, artist and timeline update.
- Quit the player: the wallpaper returns to its empty, stopped state.
- Press Ctrl+C in the frame-rust terminal: the wallpaper disappears and media
  playback is unaffected.

On systems with multiple MPRIS players, use `playerctl --player NAME` to inspect
each one and verify the selection policy. If no player appears, check that
`DBUS_SESSION_BUS_ADDRESS` is present in the wallpaper's session and that the
player actually implements MPRIS. Report desktop checks separately from the
isolated D-Bus tests; a headless test cannot establish compositor behavior.

## Limitations

- On GNOME, scene/Live2D/color/video wallpapers run through the desktop host above.
  WebView, tray, input forwarding, pause policies and application embedding
  are unsupported. On layer-shell, global cursor tracking is also unavailable.
  Hyprland support is experimental; see the verification coverage above.
- Embedded MP4 scene textures are unsupported.
- WASAPI loopback capture and other-application audio detection are unsupported.
  Media-aware scenes use MPRIS instead of SMTC. FFT processing and scene sound
  decoding remain available; physical Linux audio output is not part of this compatibility slice.
- Linux text rendering uses scene fonts or common system fallback fonts.
  Text metrics may differ from Windows fonts.
- No Linux UI, X11 integration, PipeWire, or packaging.

Multi-monitor spanning and compositor-specific pause policies remain
out of scope.
