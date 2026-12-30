# 58 — Vessel Limits — deriving instead of copying

> Status: Active · Audience: contributors on vehicle capability, HUDs, and scenarios

The slip and tip limits of a vehicle follow from its authored parts. Never type them
into a scenario, a scene or a document: a stale angle still looks plausible.

| Limit | Value | Inputs |
|---|---|---|
| Slip | `atan(min μ)` | tire friction, `physics:dynamicFriction` |
| Tip | `atan(half_track / height of the centre of mass above the contact)` | wheel positions, centre of mass |

Use the lowest μ, not the mean: a vehicle slips at its weakest contact.

Compute the limit where it is used and do not store it. The calculation is cheap, and a
stored copy can go stale.

| Consumer | Source |
|---|---|
| Driver HUD | `tilt_bands()` in `crates/lunco-luncosim-exposures/src/lib.rs`: amber at slip, red at tip, red never below amber |
| Scenarios | `slip_limit(id)` and `exceeds_slip(id, grade_deg)` in `assets/scripting/prelude/vessel.rhai` |
| Terrain hazard colours | pass `slip_limit(rover)` as the cliff angle |

- `slip_limit` returns `()` for a vessel without wheels or before the scene is ready.
  Handle it; do not replace it with a number. `exceeds_slip` is then `false`.
- The Rhai call walks the wheels. Read it once in `on_start`, not every tick.
- A vessel without wheels gets the generic bands of 20° and 30°. The HUD labels which
  kind it shows.
- `vessel_wheel_summary()` and `vessel_wheels_match()` inspect raycast and jointed
  wheels.

Routes follow the same rule: one composed definition, read by every scenario
([waypoints in USD](waypoints-in-usd.md)). For difficulty levels of one vehicle, use a
variant set, so that prim paths such as `/Traverse/Rover/Comms` stay the same.
