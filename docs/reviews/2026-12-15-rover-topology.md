# Rover connections and scale · 15 December 2026

[Hyperdrive 09bca959](https://hyperdrive.lunco.space/r/09bca959-e36b-43ee-9896-3bab21e294b0) shows a shallow deck, widely spaced lamps, four wheels and a central antenna. These features fit the skid and Ackermann family. The image alone cannot distinguish their drive laws. Standard has six wheels, a side-mounted dish and a separate camera mast. Bright front, side and low views of Standard and the First Drive skid rover exposed two different problems.

## What changed

- **Standard and the shared rocker-bogie.** The left and right rocker hinges already connect to the chassis and the gear joint couples them at −1. Each front axle rides its rocker. Each middle and rear axle rides a hinged bogie. The new pivot caps, drive harnesses, clamps and axle sleeves follow those moving bodies. A tilt bearing spans the 5 mm gap under the camera head. Two brackets seat the lamps against the front bulkhead. These details use [JPL's Open Source Rover](https://github.com/nasa-jpl/open-source-rover) as a guide to the bearing, wiring and corner-drive layout. The wheel controller still owns heading. The sleeves represent bearings, without adding free steering bodies. The forward navigation viewport is separate from the stereo head.
- **Skid rover.** The motor tops were 110 mm below the deck and the motors stopped 80 mm short of the gearboxes. The new drive cradles hold the housings and bridge the output path. Each suspension carrier owns two guides. The existing moving piston carries the spindle into the wheel. A stand supports the radio without changing its signal origin. This packaging follows the individual wheel stations on [VIPER](https://assets.science.nasa.gov/content/dam/science/psd/lunar-science/documents/2025-02-13_VIPER_Updated_Technical_Briefing_Presentation-Shared.pdf#page=17) and the separate drives on [Lunokhod](https://ntrs.nasa.gov/api/citations/20000025059/downloads/20000025059.pdf?attachment=true#page=42). VIPER has steerable corners and Lunokhod had eight wheels. The skid model keeps its four fixed drive axes.

The three reusable components live under `assets/components/mobility/`. Face `pivot_cap.usda` outboard at the end of each pivot. Place `drive_cradle.usda` on the deck centreline at the axle station and `suspensions/slide_guide.usda` at the matching carrier origin. All three use local +X outboard. The skid dimensions are specific to the 2 m track and 0.65 m deck-to-axle offset. The parts use the existing vehicle finishes. They add no mass, colliders, joints or control inputs.

## Fleet review

Dimensions below are in metres in the authored rest pose. Clearance is to the flat hull with the tire touching the ground, before suspension sag. Mass figures distinguish the body budget from wheel parameters and articulated parts. Only Standard and skid received a rendered inspection. Other entries are source reviews.

| Asset under `assets/vessels/rovers/` | Scale and comparison | Remaining work |
| --- | --- | --- |
| `rocker_bogie` and `variants/rover_medium` (Standard) | 2.58 track, 2.40 wheelbase, 0.613 hull clearance, 2.76 outer wheel width. The 0.525 diameter wheels match [Perseverance](https://science.nasa.gov/mission/mars-2020-perseverance/rover-components/), which is 2.7 wide. The body has 670 kg of structure and a central 50 kg battery. The two 50 kg rockers, two 30 kg bogies and six 12 kg motor/gearbox pairs sit below it. Six 12 kg wheel parameters are separate. | Check full steering sweep, cable slack and component clearances through articulation before introducing physical knuckles. |
| `variants/rover_easy` (Explorer LT) | Inherits the same JPL-style links and new fittings. Cleats and the 60 A limit change the load case. | Check hub and cable clearance under high traction. |
| `variants/rover_awful` (Hauler) | Same rocker geometry with bald tires and the 36 A limit. No distinct payload mass is implied by the name. | Define cargo and its centre of mass before treating this as a loaded hauler. |
| `variants/rover_solar` | Shared links with a deck array. [Yutu](https://english.ipe.cas.cn/Newsroom/Headline/202103/t20210303_264515.html) is a much lighter six-wheel reference at 140 kg. | Check panel clearance around mast feet and array shadows. |
| `variants/rover_stress` | Inherits Explorer LT with passive antenna and the same JPL-style fittings. | Keep the stress fixture comparable and check antenna clearance during roll. |
| `skid_rover` | 2.00 track, 2.45 wheelbase, 0.90 hull clearance, 0.80 tires. The 1,000 kg body budget is 902 structure, 50 battery and 48 drives. VIPER is roughly 450 kg with a 1.7 × 1.7 footprint. | Check full travel in the optional joint drivetrain. The large deck and elevated clearance suit the training vehicle. |
| `ackermann_rover` | Same four stations and lamp and radio locations as skid, with a 952 kg structure and 48 kg drives. The physical variant has front knuckles, closer to JPL's steerable corners. | The radio and drive housings need supports too. Check steering sweep before adopting the fixed skid guides. |
| `six_wheel_rover` | 2.00 track, 4.00 wheelbase, 0.90 clearance. The 1,400 kg body includes a battery. The drive housings are at deck height. Compare Lunokhod's separate suspended drives. | Connect the long drops to the hubs, support the radio and review the rearward viewport and lamp seats. |
| `six_wheel_independent` | Same 5 m deck, 1,328 kg structure plus 72 kg drives. Individual channels resemble Lunokhod's drive allocation. | Expose the drive routing, review the rearward camera and define a sensor and lighting package if used beyond control tests. |
| `rucheyok/rucheyok` | 2.40 track, 2.20 wheelbase, 0.25 hull clearance, 800 kg default body with solar deck. Much heavier than VIPER. | Check the Z-axis wheel cylinders against the lateral X axle direction, close the hub gaps and review array mounting. |
| `differential_rig` | A 3,000 kg pillar with two 60 kg arms isolates the JPL-style differential. | Keep as a joint fixture. Vehicle clearance, instrumentation and driving do not apply. |
| `comet/body` | A roadster shell with glass and fascia meshes. It carries no JPL-style running gear. | Review track, lighting, mass and attachment in a host assembly. |

The central batteries and mirrored drives keep the nominal lateral mass distribution symmetric on Standard and skid. The bogies sit aft on Standard. A loaded centre of mass requires the active configuration and its payload. No mass or inertia was inferred from decorative geometry.

## Reproduce

Run the production binary with `test --scene scenes/tests/<name>.usda --threads 4`. Use the corresponding scene name below. For visual inspection, open `scenes/tests/rover_inspection.usda` in the renderer. Standard is at X = 0 and skid at X = −6. Relative to each X, use front (0.08, 0.72, −5.7), side (4.95, 0.96, −0.22) and low (1.55, 0.12, −3.5) camera positions.

| Scene | Before | After | Acceptance |
| --- | --- | --- | --- |
| `wheelie_check` | Pass, 600 ticks | Pass, 600 ticks | Standard travels over 2 m, bogie angle below 0.175 rad and peak tilt within 5° during launch |
| `rocker_bogie_drive` | Pass, 1,020 ticks | Pass, 1,020 ticks | Base chassis travels over 2 m and changes heading by over 5° |
| `tutorial_first_drive` | Pass, 668 ticks | Pass, 668 ticks | First Drive completes with the skid rover |
| `rover_inspection` | New | Pass, 1 tick | Checks both hinge pairs, differential and rest-pose connections at ten wheels. Opposite-side axle and wheel, and bare deck and motor, must be separated. |

The scene checks composed geometry bounds with a 1 mm tolerance. Overlapping bounds screen for gaps but cannot prove surface contact through the full range of motion. The drive verdicts compare acceptance thresholds and simulation ticks, without claiming identical trajectories.
