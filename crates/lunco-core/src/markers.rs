//! Architectural marker components for the engine substrate.
//!
//! These markers carry semantic intent that low-level ECS components do not
//! express. Spatial marker components live in `lunco-spatial`; these markers
//! remain usable by headless engine consumers.

use bevy::prelude::*;
/// Tag component for utility visual entities (e.g. RF link beams, orbital trajectory lines, grid lines)
/// that must be excluded from selection bounding box (AABB) calculations and hierarchy bounds traversal.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Default, Reflect)]
#[reflect(Component)]
pub struct NoSelectionBounds;

/// WHO IS FLYING — `true` while a session holds the stick, `false` when the
/// vessel's own guidance law has it.
///
/// The same fact the vessel's `piloted` port carries, hoisted to a resource so
/// UI can read it without depending on the port implementation. The avatar
/// presentation adapter samples its controlled target's canonical `piloted`
/// output; the input overlay consumes the AUTO/MANUAL badge. Possession alone
/// does not select manual authority.
#[derive(Resource, Debug, Default, Clone, Copy, Reflect)]
#[reflect(Resource)]
pub struct FlightAuthority {
    pub piloted: bool,
}

/// An entity's authored human name — "Kestrel", not
/// "/Episode01Recording/Lander".
///
/// Sourced from the STANDARD UsdUI `ui:displayName` attribute
/// (SceneGraphPrimAPI) by the USD loader — not a custom field; USD already
/// has a word for "what this thing is called". Presentation surfaces resolve
/// it through [`crate::entity_display_name`], which uses the catalog identity
/// or the `Name` leaf when no authored display name exists. The `Name`
/// component remains the canonical hierarchy address.
#[derive(Component, Debug, Clone, Reflect)]
#[reflect(Component)]
pub struct Callsign(pub String);

/// Stable catalog identity for a runtime-spawned asset.
///
/// This is the content identity (`solar_tower`, `habitat_fsh`, ...), not the
/// display [`Name`] and not a USD prim path. Spawn commands author or attach it
/// to the instance root so scripts and UI can distinguish two catalog entries
/// with similar human-readable names without substring matching.
#[derive(Component, Debug, Clone, Reflect, PartialEq, Eq)]
#[reflect(Component)]
pub struct CatalogEntryId(pub String);

/// The standard USD kind token projected onto an ECS entity.
///
/// Identity and type come from USD composition, not from whether an entity
/// happens to have a control component or a celestial marker. Keeping the
/// authored token beside CatalogEntryId lets generic scripting/API consumers
/// report the same kind for authored and runtime-spawned entities.
#[derive(Component, Debug, Clone, Reflect, PartialEq, Eq)]
#[reflect(Component)]
pub struct UsdPrimKind(pub String);

/// The physics pose was authoritatively changed outside Avian's solver and
/// must be written back to the cell-local representation before the bridge
/// reads ancestor-frame changes again.
///
/// This is a short-lived transaction marker, not a second pose store. A
/// placement system writes Avian `Position`/`Rotation`, the big-space physics
/// bridge preserves that pose through its next READ, and its normal WRITEBACK
/// updates `(CellCoord, Transform)` before consuming this marker.
#[derive(Component, Debug, Default, Clone, Copy, Reflect)]
#[reflect(Component)]
pub struct PhysicsPoseAuthoritative;

/// UsdLux `DistantLight.inputs:angle` schema fallback, in degrees.
///
/// This is a physical/schema fact rather than a renderer preset: it is shared
/// by authored USD projection, the environment sun state, and the horizon
/// shadow march. Keeping it at the lowest shared layer prevents those readers
/// from drifting apart.
pub const SOLAR_ANGULAR_DIAMETER_DEG: f32 = 0.53;

/// Angular **diameter** of a sun (`DirectionalLight`) in degrees, from the
/// UsdLux `inputs:angle` attribute. Drives physically-scaled penumbra width in
/// the horizon-shadow ray-march: shadows are razor-sharp next to the caster and
/// soften with distance.
#[derive(Component, Debug, Clone, Copy, Reflect)]
#[reflect(Component)]
pub struct SunAngularDiameter(pub f32);

impl Default for SunAngularDiameter {
    fn default() -> Self {
        Self(SOLAR_ANGULAR_DIAMETER_DEG)
    }
}

/// Opt-in marker for static terrain that supplements the realtime cascade shadow
/// map with **ray-marching a baked heightfield**. Cascades remain authoritative
/// for mesh-accurate near-field terrain and dynamic-object shadows; the
/// heightfield path owns the long-range terrain self-shadow that a cascade
/// cannot resolve reliably at lunar grazing angles.
///
/// Stamped by loaders (the USD loader reads
/// `custom bool lunco:terrain:horizonShadows`); consumed by
/// `lunco-environment`'s horizon-shadow system, which bakes a `resolution`²
/// heightfield of the terrain's local XZ bounding box and evaluates it outside
/// the CSM range. Universal across bodies: the bake is sun-agnostic — geometry
/// only — so any sun direction is evaluated against it at runtime.
///
/// **Not a horizon-angle map**, despite the name. Storing horizon *angles* per
/// grid point was tried and rejected: it low-pass-filters the casting crests
/// and smears the terminator over tens to hundreds of metres (see
/// `lunco-environment/src/horizon.rs`). This doc used to describe that
/// rejected design, and an `azimuths` field survived it — declared, parsed
/// from `lunco:terrain:horizonMapAzimuths`, and read by nothing. Both are
/// gone; a ray-march has no azimuth slices to interpolate between.
///
/// Lives in `lunco-core` so loader crates and the environment crate can
/// share it without depending on each other (same pattern as
/// [`Provenance`](crate::Provenance)).
#[derive(Component, Debug, Clone, Copy, Reflect)]
#[reflect(Component)]
pub struct HorizonShadowTerrain {
    /// Side length of the square heightfield baked over the terrain's local XZ
    /// bounding box. Default 512 — matched to typical DEM vertex spacing;
    /// raise for finer source data.
    pub resolution: u32,
}

impl Default for HorizonShadowTerrain {
    fn default() -> Self {
        Self { resolution: 512 }
    }
}

/// A per-entity scenario source embedded in USD (`uniform string info:sourceCode`),
/// awaiting attachment to the runtime.
///
/// The USD loader (`lunco-usd-bevy`) stamps this when a prim carries a
/// `info:sourceCode` attribute; `lunco-scripting` drains it — attaching the source
/// as a rhai `ScriptedModel` and removing the marker — so a scenario travels
/// WITH the Twin/scene and starts running when its entity spawns.
///
/// Lives in `lunco-core` so the loader and the scripting runtime share the
/// contract without depending on each other (same pattern as
/// [`HorizonShadowTerrain`]).
#[derive(Component, Debug, Clone, Reflect, Default)]
#[reflect(Component)]
pub struct EmbeddedScenarioSource(pub String);

/// A per-entity scenario referenced by FILE PATH in USD — the
/// `uniform asset info:sourceAsset = @scenarios/foo.rhai@` of a
/// `LunCoProgramAPI` prim — awaiting load.
///
/// The admitted, typed asset path to a `.rhai` source. The USD loader
/// (`lunco-usd-bevy`) stamps this on the prim that OWNS the program;
/// `lunco-scripting` loads the file through the `AssetServer` (wasm-safe — no
/// `std::fs`) and, once ready, replaces it with an [`EmbeddedScenarioSource`]
/// so the normal attach path runs. Keeps scenarios as editable, hot-reloadable,
/// reusable `.rhai` files instead of strings baked into the scene. Lives in
/// `lunco-core` so the loader and scripting runtime share the contract without
/// depending on each other (same as [`EmbeddedScenarioSource`]).
#[derive(Component, Debug, Clone, Reflect, Default)]
#[reflect(Component)]
pub struct EmbeddedScenarioPath(pub bevy::asset::AssetPath<'static>);

/// The USD path of the `LunCoProgramAPI` prim a running scenario came from.
///
/// A script's `me` is its OWNER — the vessel it acts for — so the runtime hangs the
/// scenario on the owner's entity. But the program is a prim of its own, and that is
/// where its source belongs: saving a live-edited scenario authors
/// `info:sourceCode` back onto THIS path, not onto the vessel. Without it a
/// save has no idea which of an owner's programs it is saving, and would write the
/// source onto a prim that runs nothing.
#[derive(Component, Debug, Clone, Reflect, Default)]
#[reflect(Component)]
pub struct ScenarioProgramPrim(pub String);

/// A named overlap **trigger zone** (geofence) — the discrete-event twin of a
/// continuous port signal.
///
/// Stamped by the USD loader (`lunco-usd-avian`) on a prim applying
/// `LunCoTriggerZoneAPI`, alongside an avian `Sensor` and collider shape. Every
/// Avian sensor transition emits generic `SENSOR_ENTER` / `SENSOR_EXIT` events
/// keyed by sensor GID and carrying the moving body's GID. A non-empty
/// `lunco:triggerZone` token additionally emits `enter:<name>` / `exit:<name>`
/// [`TelemetryEvent`]s, so authored route policy can use named geofences when
/// that label is part of its contract.
///
/// Decouples the event/signal NAME from the entity's `Name` (its USD path) so
/// zone names stay short and stable. Lives in `lunco-core` so the loader and the
/// collision bridge share the contract without depending on each other (same
/// pattern as [`EmbeddedScenarioPath`]).
#[derive(Component, Debug, Clone, Reflect, Default)]
#[reflect(Component)]
pub struct TriggerZone(pub String);

/// Avian collision-layer BIT reserved for [`TriggerZone`] sensor volumes.
///
/// A trigger must fire OVERLAP events for the rover, yet never be a physical or
/// ray-castable obstacle to anything. avian sensors are non-solid for *contacts*
/// but ARE still hit by spatial queries (the rover's wheel-suspension raycasts
/// and the chase-camera anti-clip raycast), so without this the rover rides up
/// on the invisible sphere and the camera clips on it. The avian-using crates
/// put trigger colliders on this layer and MASK IT OUT of those raycasts
/// (`LayerMask(!TRIGGER_COLLISION_LAYER)`), while keeping it in the contact
/// pipeline so overlap events still fire. Kept as a bare `u32` because
/// `lunco-core` has no avian dependency. Bit 7 is outside the default gameplay
/// layers (avian default = all bits).
pub const TRIGGER_COLLISION_LAYER: u32 = 1 << 7;

/// Avian collision-layer BIT reserved for **celestial body** colliders (the
/// planet-sized spheres `lunco-celestial` puts on the Sun, Earth, Moon and the
/// other bodies).
///
/// They intentionally carry no `RigidBody` and use an empty Avian collision
/// filter, so they cannot enter the physical contact graph — they exist for
/// picking (click a planet to focus it). The empty filter is essential: Avian
/// still broad-phase indexes collider-only geometry, so the absence of a
/// `RigidBody` alone does not prevent expensive terrain/celestial pairs.
///
/// They ARE in the spatial-query BVH, and a body's volume routinely contains the
/// whole local scene: with no site anchor the Solar Grid is never pinned, so the
/// Sun's 696 340 km sphere is centred on the scene origin. A suspension ray then
/// starts INSIDE it and avian's default `solid: true` returns distance 0 with a
/// zero normal — every raycast wheel reports contact with the Sun instead of the
/// ground. Vehicle rays therefore mask this layer while picking still sees it.
///
/// Same contract as [`TRIGGER_COLLISION_LAYER`]: bodies are MEMBERS of this layer
/// and vehicle/sensor rays mask it out via [`NON_PHYSICAL_QUERY_LAYERS`], while a
/// default-filter query (picking) still sees them.
pub const CELESTIAL_COLLISION_LAYER: u32 = 1 << 8;

/// The layers that exist for events or picking and must never be mistaken for
/// GROUND or an obstacle: trigger volumes and celestial bodies.
///
/// Vehicle suspension rays, obstacle sensors and camera anti-clip rays all filter
/// with `LayerMask(!NON_PHYSICAL_QUERY_LAYERS)`. Naming the SET (rather than
/// spelling out `!(A | B)` at each call site) is what stops the next such layer
/// from being added to three of the four places that need it.
pub const NON_PHYSICAL_QUERY_LAYERS: u32 = TRIGGER_COLLISION_LAYER | CELESTIAL_COLLISION_LAYER;

/// Per-prim numeric **script parameters**, authored in USD as
/// `custom float lunco:param:wmax = 1.05` (one attribute per key) and read by a
/// script via the native `param(me, "wmax", default)` verb (a HashMap lookup —
/// fast, typed, no fragile `name(me).contains(...)` string scanning).
///
/// This is how a reusable script gets PER-INSTANCE config: one script drives many
/// prims, each carrying its own `lunco:param:<key>`, instead of inferring its role from
/// its name. Stamped by the USD loader (`lunco-usd-bevy`); lives in
/// `lunco-core` so loader and scripting runtime share it (same pattern as
/// [`TriggerZone`]).
#[derive(Component, Debug, Clone, PartialEq, Reflect, Default)]
#[reflect(Component)]
pub struct ScriptParams(pub std::collections::HashMap<String, f64>);

use bevy::prelude::Component;

/// Stops a member of a suspended coupled system until that system is retired.
/// Backend run controls cannot override this component. The co-simulation
/// owner resolves membership and installs it at a completed exchange boundary.
#[derive(Component, Clone, Debug, Reflect)]
#[reflect(Component)]
pub struct SimulationObjectPaused {
    /// Authored engineering condition or validity boundary identity.
    pub condition: String,
    /// Measurements, limits and explanation supplied by the deciding policy.
    pub detail: String,
}
