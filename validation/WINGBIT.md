# Plain Wine validation

Tested on Apple M5 Pro, Wine Staging 11.7, wgpu 31.0.1 with Metal. The Rust host started first. The game ran through Wine explorer with a 640 × 480 desktop.

| Check | Observation |
| --- | --- |
| Intro | Roughly 60 presented scenes per second after startup. Both Escape and automatic title advance reached the roster. |
| [Roster](screenshots/wgpu_roster.jpg) | The host displayed the pilot list and buttons. Moving to (562, 158) highlighted Settings. A host click at (565, 110) started the selected pilot. |
| [Level](screenshots/wgpu_level.jpg) | Ambush at Mos Eisley appeared and live scene replay resumed at about 60 fps. |
| [Craft](screenshots/wgpu_craft.jpg) | Enter advanced through Available Craft, X-wing selection and launch. |
| [Flight](screenshots/wgpu_flight.jpg) | The ship, HUD, radar and terrain were visible. Frame 5160 recorded 2,218 draws, 81 textures, no overflow and no bad draws. The host reported 59–61 fps in the sampled interval. |
| Hidden run | Wine window alpha changed from 0 to 1 and back to 0 with F12. Mouse navigation and level selection worked while transparent. |
| Independent window feed | ScreenCaptureKit captured the visible Wine roster into a 640 × 480 RGBA snapshot. |
| Replay | The local scene-00467 fixture produced PNG SHA-256 `1cca50a880b216747595cdf59dbd59730ecbc8e8a67d71ca9c72730a1b5337f4`. |

The old timer could leave the host on a static backdrop. Flip alone missed the front-buffer menu. Sampling during DirectInput polling and at presentation allowed the complete transition with Device3 capture enabled. The exact mechanism of the old stall remains unproven. Hiding with SW_HIDE also interrupted rendering, so the proxy uses a transparent, click-through layered window.

These checks cover the first mission and selected controls. They do not establish full campaign compatibility, exact visual parity, or compatibility with unrelated games.

## Startup and shutdown

Run `./validation/rogue-startup.sh` from the repository root with Rogue Squadron closed. The check uses the normal launcher, waits for a positive 3D scene count, then interrupts the launcher and checks for processes still mapping the game executable, session helper or scene mailbox. Allow 90 seconds for the build and startup.

On the M5 Pro with Wine Staging 11.7, five consecutive runs in a copied prefix and two in the normal prefix reached live scenes in 11–24 seconds. Four of those seven launches needed automatic recovery. Wine still sometimes failed during OpenGL initialization inside DirectDrawCreate. The launcher recovered without a prefix-wide shutdown.

## Renderer comparison

Each pair uses the same scene stream at 1280 × 960. The revised renderer removes the synthetic particles, bloom, lens streaks and radial shafts. The highlight curve preserves color ratios, and the detail filter limits contrast changes at text edges. Menu snapshots bypass grading. A live flight check with the new renderer measured about 60 fps on the same Mac.

| Scene | Previous | Revised |
| --- | --- | --- |
| Mos Eisley | ![Previous flight](screenshots/old-desert.jpg) | ![Revised flight](screenshots/new-desert.jpg) |
| Level selection | ![Previous lettering](screenshots/old-hangar.jpg) | ![Revised lettering](screenshots/new-hangar.jpg) |

## Supersampling, texture filtering, and rejected relighting

At 1280 × 960 the renderer shades a 2560 × 1920 image with 4× MSAA before resolving to the output. Windows above 1,228,800 pixels stay at native drawable resolution with 4× MSAA to limit memory use. A loop alternating three captured mission frames reached 60 fps after warm-up on the M5 Pro. The live level selection screen also ran at about 60 fps.

The final pass addresses the depth texture in the supersampled target's pixel space, derived from the screen UV and the depth texture dimensions. Using window pixel coordinates directly sampled the wrong quadrant and produced boxy ambient-occlusion patches and banded haze at the horizon.

The game supplies projected vertices but no surface normals. A temporary normal-reconstruction pass was removed after visual validation: reconstructed per-face normals, even after shared-corner averaging, exposed the original desert triangulation as visible bands and made the X-wing look faceted. The left image below is the restored, texture-led grade; the right image is the rejected relighting and is not active.

| Scene | Restored grade | Rejected relighting |
| --- | --- | --- |
| Hangar | ![Restored](screenshots/lighting-grade-craft.jpg) | ![Rejected](screenshots/lighting-new-craft.jpg) |
| Desert | ![Restored](screenshots/lighting-grade-desert.jpg) | ![Rejected](screenshots/lighting-new-desert.jpg) |

Wingbit does not subdivide or add geometry; it renders the triangles in the capture unchanged. Small textures use a cached 2× cubic enlargement with a mip chain and 8× anisotropic filtering.

## Texture lifetime regression

The original Wine proxy kept every texture alive indefinitely. After slot 4,095 was assigned, new texture bindings became slot zero, which means an untextured draw. This produced solid rectangles in place of the transparent HUD and blank terrain.

The proxy now frees unused pixel buffers and COM references at frame boundaries, preserves the current binding, and reuses the oldest unpinned slot under pressure. If an individual frame needs more simultaneous textures than the table can hold, the proxy skips that frame instead of substituting white textures.

Run `./wine-hook/test.sh` with MinGW-w64 and Wine. The test uses 12,287 distinct one-pixel textures and checks pixel identity, pinned entries, full-frame overflow, compaction and COM reference balance.

In a live Wine run after 4,370 captures, the highest slot used was 476. Frame 4,680 still carried 49 textures with zero overflow or bad draws.

## Star Wars Episode I: Racer

Validated on the same Apple M5 Pro with Wine Staging 11.7 and the GOG 1.0 Hotfix 3 game files. The main menu, Anakin profile, tournament flyover, vehicle selection, course screen, garage and a live Boonta Training Course race were navigated in the host window.

[Composite vehicle select](screenshots/wgpu_racer_vehicle.webp) · [Live race HUD](screenshots/wgpu_racer_race.webp)

Racer imports `DirectDrawEnumerateA` and draws almost all models through `IDirect3DDevice3::DrawIndexedPrimitive` with FVF `0x1c4` (XYZRHW, diffuse, specular, one texture) and 32-byte vertices. The proxy expands the index list and captures state before every draw. X1R5G5B5 1-bit alpha is opaque (255), not half-alpha; that fixed the translucent vehicle/menu geometry.

Racer also sends two `BeginScene`/`EndScene` passes per presented frame in vehicle selection (60 primary `Flip` calls/s versus 120 device scenes/s). One pass builds the 3D showroom, background and pod; the other builds the character, statistics and text. The host was treating every `EndScene` as a full frame, clearing the color/depth targets and presenting each pass alone, which produced the flicker and missing HUD/polygon layers. Passes are now accumulated into one scene and published only on the primary surface's flip. The resulting vehicle-select scene is 155-160 draws at a steady 60 fps, and a live race showed the complete world plus HUD; speed changed from 0 to 119 after holding W.

The device3 pass also uses DirectInput's buffered `GetDeviceData` path for keyboard edges. Both the immediate keyboard state and a small synthetic event FIFO are provided. During the final check the host reported 60/60 scenes per second while the game issued 120 scenes per second at the start transition, so the accumulation is required for Racer; the Rogue path remains on its own D3D7/Device3 capture path.
