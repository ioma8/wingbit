# Wingbit host

Build with Rust 2024 and Cargo from the repository root.

```sh
cargo build --locked --release --manifest-path wgpu-host/Cargo.toml
cargo test --locked --release --manifest-path wgpu-host/Cargo.toml
```

## Live rendering

Start the host before the game. The [launcher](../wine-hook/play.sh) does this automatically. The host initializes a 64 MiB scene mailbox and a 4,096-record input ring. Use a fresh directory per session.

```sh
run=$(mktemp -d /tmp/wingbit.XXXXXXXX)
wgpu-host/target/release/rogure-wgpu-host --shm "$run/scene.shm" \
  --input "$run/input.shm" --snap "$run/snap.raw" --hide-wine
```

The Wine proxy uses the corresponding Windows paths in ROGURE_WINE_SCENE_SHM, ROGURE_WINE_INPUT_SHM and ROGURE_WINE_SNAP_OUT. Wine normally maps the filesystem root to Z. The host uses physical drawable coordinates for both rendering and pointer scaling. Click inside the focused host to lock and hide the pointer. Relative motion keeps fractional pixels between events. F10 toggles borderless fullscreen on the current monitor. F11 or switching apps releases the pointer and any held mouse buttons. Escape goes to the game. F12 switches Wine visibility.

### Rogue Squadron session

Use `./wine-hook/play.sh` for normal play. The manual host command above only starts the renderer. The launcher also builds [the session helper](../wine-hook/rogue-session.c) in the temporary session directory and starts it on a unique Wine desktop. The helper owns the game process handle, so it can stop just that game without shutting down the Wine prefix.

The helper reads the executable path from `WINGBIT_GAME` and writes attempt timings to `WINGBIT_LOG`. The first `snap.raw` ends startup monitoring. If the game exits earlier or stalls for ten seconds, the helper waits for it to exit before trying again, up to six attempts total. Closing the host or interrupting the launcher creates the file named by `WINGBIT_STOP`. The helper then terminates its child and exits. Quit through the game menu to preserve progress.

To diagnose a slow start, read `startup.log` in the session directory printed by the launcher. A timeout before the first snapshot can indicate the Wine Staging 11.7 DirectDraw initialization issue. Once a snapshot appears, the launcher leaves the game running even if the frame rate drops to zero in a static menu.

The scene writer publishes an even sequence after writing the payload. The host acknowledges it after copying. If a frame is still outstanding, the writer drops the next frame. The renderer decodes transformed vertices, stage-zero textures and selected fixed-function states, then runs the WGSL post-processing passes. This is a subset of D3D3. Lighting, blending and effects can differ from Wine.

When scenes stop for 250 ms, the host displays changed RGBA snapshots. The file starts with eight bytes (RGSNAP1 plus NUL), two little-endian 32-bit dimensions, then top-down RGBA8 pixels. The producer replaces the file atomically. A static menu may report zero new frames.

## Other games

For a compatible **32-bit DirectDraw** game, install the built DDraw.dll beside the executable and copy the prefix's syswow64/ddraw.dll there as DDraw_w.dll. Back up existing files first. Set WINEDLLOVERRIDES to ddraw=n,b and set only ROGURE_WINE_SNAP_OUT for capture. Leave both scene variables unset to preserve Wine's renderer. DirectDrawCreate and DirectDrawCreateEx install primary-surface hooks for Flip and Blt on surface interfaces 1, 4 and 7. This requires a readable 16-bit or 32-bit RGB primary and compatible DLL imports. The optional DInput proxy targets legacy DirectInput state polling.

For **other Direct3D versions** on macOS, use the independent [window feed](../wine-hook/window-feed.swift). This captures an explicitly selected on-screen window through ScreenCaptureKit and requires screen recording permission. It works at the compositor level, regardless of which graphics API created the window. Start the host as above without --hide-wine, launch the game normally, then in another terminal use the numeric window ID and the same snapshot path.

```sh
swiftc -parse-as-library -O wine-hook/window-feed.swift -o /tmp/window-feed
/tmp/window-feed --list
/tmp/window-feed WINDOW_ID /tmp/wingbit.SESSION/snap.raw
```

This fallback is video only. Use the original game window for input. Keep it visible and do not run two snapshot producers for the same file. Capture size is fixed when the stream starts. Compatibility with every game, protected content or exclusive fullscreen is not guaranteed.

## Headless replay

```sh
wgpu-host/target/release/rogure-wgpu-host --replay scene.bin frame.png
```

Supply a render3d-output capture. The host renders to a 1280 × 960 texture and writes a PNG. No game data ships with the source.

## Shared cinematic rendering

Every game that supplies a compatible 3D scene stream uses the same effects. The renderer uses depth variation, reciprocal W, depth writes and blending to distinguish geometry, translucent effects and flat overlays. It draws the original sky and leaves menu snapshots alone. The classification is approximate, particularly for overlays that use depth. This does not add capture support for newer Direct3D APIs or extract geometry from screenshots.

Use `WINGBIT_STAGE=2 ./wine-hook/play.sh` to stop after color grading. The same setting works with other launchers and `--replay`. Stages are cumulative.

| Stage | Adds |
| --- | --- |
| 0 | Original renderer |
| 1 | Alpha-aware texture sharpening using a wider mip sample |
| 2 | Cool shadow fill and warm highlights |
| 3 | Local relief from texture contrast |
| 4 | Highlight boost for saturated translucent draws and blurred bloom |
| 5 | Directional edge light from depth discontinuities |
| 6 | Atmospheric perspective on distant geometry |
| 7 | Multiscale thresholded highlight bloom |
| 8 | Contrast-adaptive sharpening |
| 9 (default) | AgX-inspired filmic tone mapping |

Stage 6 estimates relative distance from reciprocal W on depth-writing surfaces each frame. Haze takes its brightness from the clear color and fades out for shallow depth ranges. Flat backdrops and overlays bypass it. Use `WINGBIT_STAGE=5` to disable haze. Stage 7 adds three bloom radii with a soft bright-pass threshold. Use stage 6 to compare without bloom. Stage 8 adds contrast-adaptive sharpening, bounded by neighboring colors to limit halos. Use stage 7 to disable it. Stage 9 applies an AgX-inspired log curve to the game colors. Use stage 8 for the previous tone mapping. Game input colors are display-referred, so this is an approximation rather than a scene-linear AgX pipeline.

### Local PNG overrides

Run these commands from the repository root in separate sessions. Quit normally after the textures you want have appeared.

```sh
WINGBIT_DUMP="$HOME/wingbit-originals" ./wine-hook/play.sh
WINGBIT_PACK="$HOME/wingbit-hd" ./wine-hook/play.sh
```

The first command exports original textures on cache misses. Put your edited versions in the second directory with the same 16-digit hexadecimal filenames. Use static 8-bit RGBA PNGs with the original aspect ratio, up to 2048 pixels per axis. Preserve transparent edges. Keep exported game assets local.

The host checks replacements on upload, before automatic reconstruction. Missing or invalid files fall back to built-in rendering. Restart to pick up edits. Omit both variables for the default profile, or use stage 0 without a pack for baseline comparisons.
