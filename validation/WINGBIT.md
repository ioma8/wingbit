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
| Replay | The local scene-00467 fixture produced PNG SHA-256 `7df9fccf619f508ee7cda3213ed09e71e0518aff072f9360acd029602ab44acb`. |

The old timer could leave the host on a static backdrop. Flip alone missed the front-buffer menu. Sampling during DirectInput polling and at presentation allowed the complete transition with Device3 capture enabled. The exact mechanism of the old stall remains unproven. Hiding with SW_HIDE also interrupted rendering, so the proxy uses a transparent, click-through layered window.

These checks cover the first mission and selected controls. They do not establish full campaign compatibility, exact visual parity, or compatibility with unrelated games.

## Renderer comparison

Each pair uses the same scene stream at 1280 × 960. The revised renderer removes the synthetic particles, bloom, lens streaks and radial shafts. The highlight curve preserves color ratios, and the detail filter limits contrast changes at text edges. Menu snapshots bypass grading. A live flight check with the new renderer measured about 60 fps on the same Mac.

| Scene | Previous | Revised |
| --- | --- | --- |
| Mos Eisley | ![Previous flight](screenshots/old-desert.jpg) | ![Revised flight](screenshots/new-desert.jpg) |
| Level selection | ![Previous lettering](screenshots/old-hangar.jpg) | ![Revised lettering](screenshots/new-hangar.jpg) |
