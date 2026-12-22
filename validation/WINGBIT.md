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

## Renderer comparison

Each pair uses the same scene stream at 1280 × 960. The revised renderer removes the synthetic particles, bloom, lens streaks and radial shafts. The highlight curve preserves color ratios, and the detail filter limits contrast changes at text edges. Menu snapshots bypass grading. A live flight check with the new renderer measured about 60 fps on the same Mac.

| Scene | Previous | Revised |
| --- | --- | --- |
| Mos Eisley | ![Previous flight](screenshots/old-desert.jpg) | ![Revised flight](screenshots/new-desert.jpg) |
| Level selection | ![Previous lettering](screenshots/old-hangar.jpg) | ![Revised lettering](screenshots/new-hangar.jpg) |

## Surface lighting and high-resolution rendering

| Scene | Previous grade | New lighting and filtering |
| --- | --- | --- |
| Hangar | ![Before](screenshots/lighting-grade-craft.jpg) | ![After](screenshots/lighting-new-craft.jpg) |
| Desert | ![Before](screenshots/lighting-grade-desert.jpg) | ![After](screenshots/lighting-new-desert.jpg) |

The image pairs use identical captured geometry and camera positions. At 1280 × 960 the renderer shades a 2560 × 1920 image with 4× MSAA before resolving to the output. Windows above 1,228,800 pixels stay at native drawable resolution with 4× MSAA to limit memory use. A loop alternating three captured mission frames reached 60 fps after warm-up on the M5 Pro. The live level selection screen also ran at about 60 fps.

The game supplies projected vertices. Wingbit assumes a 60-degree vertical field of view to estimate view-space normals, smooths shared corners and uses depth state to distinguish landscape and object passes. Lighting and reflections are approximations. Screen-space shadows can only use visible geometry. The original meshes and textures still determine the silhouettes and available detail. Small textures use a cached 2× cubic enlargement and a mip chain with 8× anisotropic filtering.
