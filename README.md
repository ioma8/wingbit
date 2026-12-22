# Wingbit

Run a classic Wine game in a Rust window. Wingbit replays Direct3D 3 scenes through wgpu, switches to front-buffer capture for menus, and sends keyboard and mouse events back to Wine.

**Tested on macOS with Rogue Squadron 3D** from the opening sequence through the roster, level and craft selection, and live flight over Mos Eisley, and with **Star Wars Episode I: Racer** through the tournament menus, vehicle selection and a live race on the Boonta Training Course. See the [validation report](validation/WINGBIT.md).

![Rust host displaying live flight](validation/screenshots/wgpu_flight.jpg)

## Play

You need your own installed copy of the game, plain Homebrew Wine with a WoW64 prefix, a current Rust toolchain, and MinGW-w64 with i686 support. Run from the repository root with the game closed.

```sh
./wine-hook/play.sh
```

The launcher defaults to the ROGUE folder under C:\Games\Star Wars - Rogue Squadron 3D in ~/.wine. Set WINEPREFIX or ROGURE_GAME_DIR to override the prefix or absolute game directory. It builds both DLLs and the host, saves the first replaced DLLs with a .before-rogure suffix, installs the proxies and renamed Wine libraries, starts the host, then runs the game in a 640 × 480 Wine desktop.

- For Star Wars Episode I: Racer run `./wine-hook/play-racer.sh`. It defaults to `C:\Games\Star Wars Episode I Racer` and uses `SWEP1RCR.EXE -i`; override the prefix or game directory with WINEPREFIX or ROGURE_RACER_DIR. The game's install path and CD-path registry values must already point at that folder.
- Click the Rust window to focus it. Escape skips the intro. Select a pilot, click Start and press Enter through the level and craft screens.
- F12 toggles the Wine window. Use `./wine-hook/play.sh --show-wine` to start with both windows visible.
- Quit from the game menu to end the session. Closing the host alone cannot restore the native renderer during command replay.
- If Wine stalls before the first frame, check the game folder's rogue_d3d7_proxy.log. Wine Staging 11.7 sometimes hangs or faults inside DirectDrawCreate on Apple Silicon. End only the affected game process and relaunch.
- To revert, restore the saved DLLs and remove only the launcher-installed files which had no predecessor. The launcher prints its temporary session directory, which can be removed after exit.

## Compatibility

| Mode | Output | Input |
| --- | --- | --- |
| Rogue Squadron profile | D3D3 replay and live 2D menus | Win32 keys and DirectInput state, transparent Wine window |
| Racer profile | D3D3 indexed replay, per-Flip pass accumulation | DirectInput keyboard state and buffered events |
| Generic 32-bit DirectDraw | Readable RGB primary surfaces | Optional legacy DirectInput proxy |
| macOS window feed | One visible Wine window, including games outside DirectDraw | Original application |

See [build, capture and replay instructions](wgpu-host/README.md). The DLL does not implement every Direct3D API. Raw Input, horizontal scrolling and controller emulation are outside the tested profile. The host reserves F12. The game, Wine libraries, scene captures and prebuilt proxies are excluded.
