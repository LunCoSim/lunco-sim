# First Drive and default asset review · 15 December 2026

[Hyperdrive 809ed17b](https://hyperdrive.lunco.space/r/809ed17b-e38b-4705-a6d7-0453eb0bf4ea) covers what a new user sees in the first ten minutes. The catalog groups spawnable vessels by asset path. This review covers the source models and their in-scene appearance. The desktop Spawn panel itself was not exercised.

| First encounter | Condition | Result and remaining work |
| --- | --- | --- |
| First Drive rover | The production skid rover had real tires, a dish, radio, solar cells and a detailed undercarriage. Its rear face was plain and the panel appeared to hover above the deck. | Cross rails bridge the 35 mm gap. Guards, hold-downs and mast collars outline the array. A removable-looking rear hatch, cooling fins and amber reflectors face the driver. |
| Ground and horizon | The maintained scene already uses lunar soil, a textured regolith surface, basin ridges and scattered rocks. | Retained the flat driving collider, solar incidence, bounce light and starfield. Wait for material compilation before capturing a frame. Early captures can show black ground. |
| Stop marker | The tutorial called a translucent sphere a glowing flag. | Two illuminated signs point into the stopping zone. The existing billboard and 2.5 m trigger remain on the route point at Z = −18 m. Only First Drive hides the sphere. Other routes keep their own markers. |
| Spawn → Rovers | The rocker family already has articulated links, sleeves, pivots and optics. Ackermann and both long chassis used plain wheels. | Reused treads, hub covers and chassis trim. Ackermann uses the skid drive saddles and slides. Long chassis use separate drop housings. The skid, Ackermann and powered six-wheel radio stands now share one asset. Rucheyok received chassis trim and the rear panel. Its wheel-axis review remains open. Check articulation clearance before treating these visual mounts as mechanical designs. |
| Spawn → Landers | The descent lander has deployed arrays, an insulated tank, deck fasteners, antenna, legs and footpads. | Kept its model and landing dynamics. The vehicle gallery references this same airframe. |
| Sandbox and parts | The sandbox provides regolith, a sky and calibration ramps. Sandbox Intro has a flat practice ground. The array, radio and wheel parts have authored materials. | The sandbox inherits vessel improvements. The ramps and introductory ground still read as test equipment. A future environment pass can address them independently of the driving lesson. |

## Verification

Open `tutorials/sandbox/first_drive.usda` at 1920 × 1080 with the balanced preset. Use the authored Avatar overview. Confirm both arrows point into the gap, all tires fit the frame and the ridge and rocks are visible. The camera change preserves the navigation camera and scripted objectives.

Run the production binary with `test --scene scenes/tests/<name>.usda --threads 4` for the following checks.

| Scene | Passing verdict | Ticks |
| --- | --- | ---: |
| tutorial_first_drive | Markers span the sensor, release preserves guidance and the rover reaches the goal and stops | 668 |
| rover_inspection | Shared pedestal, drive connections, hinge targets and negative controls | 1 |
| ackermann_parity | Ackermann controller | 481 |
| six_wheel | Six-wheel driving and steering | 1,083 |
| six_independent_parity | Six independent channels | 481 |
| battery_mounts | Battery composition across rover types | 1 |

The new meshes are visual. The vehicle owners retain their existing mass, collision, power and control contracts. The six-wheel drop housings illustrate the drive path at rest. Full suspension travel and Ackermann steering clearance have not been measured.
