# Volumes, plumes, hot metal

- Plume contract: [propulsion plume](../../../docs/architecture/propulsion-plume.md). One bound and one additive material per emitter;
  `steps` limits the whole ray. Keep both radial components, simulation-clock phase, authored seeds and depth clipping. Gate:
  `scripts/api/test_plume_field_contract.py`, with its red control.
- Hot nozzle metal interpolates temperature, then colour. Walls cool after thrust reaches zero; a glow after shutdown is right.
- Even fog, haze or gas in a Sphere, Cylinder or Cube: `outputs:volume` with `uniform_medium.wesl`. It looks the same in both
  renderers. A medium that varies declares `lunco.medium.v1`; see *Media given as functions* in
  [USD-driven visuals](../../../docs/architecture/50-usd-driven-visuals.md).
- A take that ends because the extinction is above its majorant: correct `medium_majorant`. Do not lower the extinction.
- A volume always gets the air of the body; check the `distance_m` its shader returns.
- Volumes that fill the view and cost too much: compare `main_transparent_pass_3d` and `reduced_volumes_*` in `--record-profile` with
  `lunco:surface:volumeResolution` at 1, 0.5 and 0.25. Look at hull edges before you keep a lower value.
- Judge engine close-ups apart from whole-scene FPS.
