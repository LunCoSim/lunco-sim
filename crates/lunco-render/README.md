# lunco-render

Shared **render-look configuration** for LunCoSim.

The single, render-capable home that sits *below* every 3D crate
(`lunco-celestial`, `lunco-usd-bevy`, `lunco-environment`, the binaries) so they
agree on "what the scene's look is" **by construction** instead of by
copy-paste.

It depends only on `lunco-core` + the lightweight `bevy_light` component types —
never `bevy_pbr` — so it forms no dependency cycle and never drags the render
pipeline into the slim web / Modelica binaries.

## What it owns

- **`sun::LunarSunShadow`** — the canonical lunar sun-shadow spec (cascade
  split + shadow-map atlas + depth/normal biases). Shared by the sandbox,
  celestial, and USD render paths; callers construct it from the authoritative
  Graphics profile and may then apply authored scene overrides.
- Graphics selects hardware 2×2 filtering for Low, Gaussian for Balanced and a
  four-comparison 3×3 tent for High. USD supplies the physical solar angle used
  in the terrain and globe horizon calculations.
- **`RenderQualityPolicyPlugin`** — registers the settings section and resolves
  the complete typed profile catalog from Rhai before quality-dependent scene
  projection. The shared plugin runs in graphical and headless hosts; GPU
  recovery remains separate.
- **`RenderingQualitySettings`** — the persisted Graphics section and its
  `RenderingQuality::{Low, Balanced, High}` choices. The values come from the
  deterministic `render.quality_profile` Rhai policy in
  `assets/scripting/policy/render_quality_profiles.rhai`; the companion
  `render.default_quality_profile` policy selects the fresh-settings default.
  Rust validates the typed profile maps and applies them. Existing custom
  settings remain authoritative. A profile requested with `--render-quality`
  applies to that process and is not saved. `Low` is
  available in the Graphics menu for lower-end machines. `High` is the highest
  shipped renderer budget: it covers shadow maps and casters, the
  horizon-shadow cache, camera MSAA/bloom, sky cubemap resolution, lunar
  terrain caches/LOD, rock density, and geometric tessellation. Its
  interactive CDLOD terrain
  envelope is intentionally the same bounded envelope as `Balanced`; the extra
  High budget is spent on lighting, derived maps, rocks, and tessellation so
  terrain geometry cannot consume the frame. The settings are consumed by the
  scene and geometry projectors in every host; they do not select or replace
  USD-authored shader sources.

## Remaining roadmap

The remaining render-look surface includes deeper exposure/earthshine controls,
additional authored sky/Earth looks, and further Graphics UI refinements. New
quality controls belong in `RenderingQualitySettings` here and must have a real
consumer in the render-capable crates.
