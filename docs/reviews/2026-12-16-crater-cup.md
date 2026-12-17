# Crater Cup visual and contact review

The [scene](../../assets/scenes/luncosim/crater_cup.usda) uses metres, with Y
up. Plan view starts 60 m from the centre of the collection lane. Both
vehicles, three samples and both gates fit in the opening view. The nine industrial labels
fade locally so the player can read the vehicle names at the start.

| Assembly | What to check |
| --- | --- |
| Scout | The mast carries the stereo head. Its forks, bearings, optics and cell strips are trim. The mast, head, pusher, side pods and roof panel have contact surfaces. The mast view shows progress alongside the bound tilt and pan controls. |
| Comet | The chassis and cabin provide impact geometry. The shell, lights, rear grille and diffuser are visual. Check that each visible wheel spins about its axle in the editor and in motion. |
| Court | The three sample balls belong at the low gate. The amber arrows, ramp, timing beams and chequered gate belong to the sprint. The drives and triggers retain their authored paths. |
| Auger and Mule | The bins have solid floors, coamings and gates. Cargo meshes show fill. Auger’s booms and cutting drum take contact. Disc edges and return links are visual. Check both vehicles along their marked haul roads. |
| Quarry and spoil yard | Two cradles and straps support the reservoir. Check the rear wall closes the spoil bay while the marked entrance stays open towards the road. |
| Dewar and the receivers | Each tank has a barrel, domed ends and retaining bands. The saddles carry the vessels above the deck. Check the coupler against the transfer rack at the pad. |
| Refinery, battery bank and solar field | Follow the feed and return paths, then inspect the individual gas receivers. The array test depends on the 38° solar elevation. The 240 m shadow range covers the field from the starting view. |
| Packing line | Follow the hopper through the drum to the two shuttle trays. Inspect the sealer under load and check that the packed mass follows 2 kg batches plus incoming material. |
| Kestrel and apron | The paint is visual. The pump foot sits on the apron at 0.068 m and meets the manifold at 0.240 m. Check all four landing feet and the clearance to the transfer rack through a hop. |
| Habitat and terrain | The raised hatch has stairs. The secondary craters and breccia lie east of the run. The closest mesh point is at about X = 14 m and the sprint lane ends laterally at X = 9 m. Keep the runout clear. |

## Verification

The Windows release build at `6483d1e56` passed all 13
[driving and production checks](../../assets/scenarios/tests/crater_cup.rhai) in
1,861 ticks with `luncosim test --scene scenes/tests/crater_cup.usda --verdict-channel CRATER_CUP`.
With the scene mounted, `RunScenarioAsset` passed all seven
[mast and guidance checks](../../assets/scenarios/tests/crater_cup_mast_keys.rhai),
including guidance on acquisition and release. The clean worktree ran outside
OneDrive. The same build held on authored source loading in the original checkout
([64237034](https://hyperdrive.lunco.space/r/64237034-9211-4074-98ec-1649d008f5bb)).

The press uses a 1.9 m tray pitch and matching travel. The cam slows the
shuttle near each stop while the level platen loads the raised seal strip
with 1 mm nominal compression. The test counted 12 alternating loads separated
by clear travel. Peak registration error was 2.23 mm, peak penetration was
0.46 mm and first load occurred within 0.076 kg of each 2 kg mark.
The scene, model and test passed preflight. Scout still logged contact
warnings on the ground and at the goal header.

All four Comet treads and rims aligned with the axle in the running scene.
The editor preview showed flat wheels
([753e714c](https://hyperdrive.lunco.space/r/753e714c-97b9-41d6-be32-d4e4f6c2dac5)).
The full object-picking sequence and landing clearance remain unverified.
