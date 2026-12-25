# Agent guide for this Twin

This Twin was created from the LunCoSim `tank` starter. Keep its ownership split:

- Modelica (`models/`) owns the continuous dynamics. Do not compute physics
  in Rhai, and do not add Modelica that only feeds the screen.
- USD (`scenes/`) owns the parts and wires. Edit it through LunCoSim's document
  tools (`OpenFile`, `ApplyUsdOps`, `SaveDocument`), never as text.
- Rhai (`scenarios/`) owns control glue; the verification observers are in
  `scenarios/tests/`. Scripts react to events; only the verification observers
  use `on_tick`.
- The dashboard (`ui/`) reads ports directly. Size it in the manifest and CSS
  with theme tokens; do not scale the surface.

Every change keeps `luncosim test-twin --twin .` passing. The negative case
must still fail for a model that cannot overflow (see README).
