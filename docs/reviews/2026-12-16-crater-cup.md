# Crater Cup visual and contact review

The [scene](../../assets/scenes/luncosim/crater_cup.usda) uses metres, with Y
up. The opening view should show both starting positions, the three samples
and the route from the press to the landing pad. The nine industrial labels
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

Run the [driving and production gate](../../assets/scenarios/tests/crater_cup.rhai)
through `luncosim test --scene scenes/tests/crater_cup.usda --verdict-channel CRATER_CUP`.
In a window with the scene mounted, run the
[selection gate](../../assets/scenarios/tests/crater_cup_plots.rhai) through
`RunScenarioAsset`. Check the receiver, panel, sample and Scout in order.
The checks require real plot data and an active mast camera.

The document validation passed with a warning about the scaled
`/World/Works/SealerColumn` body. The running press showed up to 13.1 mm
of overlap between the arm and shuttle
([a6fd01de](https://hyperdrive.lunco.space/r/a6fd01de-a02e-4dcb-b190-8bb03abd37d6)).
The editor showed flat Comet wheels
([753e714c](https://hyperdrive.lunco.space/r/753e714c-97b9-41d6-be32-d4e4f6c2dac5)).
The Windows scenario run stopped before its first tick
([64237034](https://hyperdrive.lunco.space/r/64237034-9211-4074-98ec-1649d008f5bb)).
Driving, live selection and hop clearance still need runtime confirmation.
