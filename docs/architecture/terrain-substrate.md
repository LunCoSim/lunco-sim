# Terrain Substrate — the Height Oracle

> Status: Active · Audience: contributors working on terrain, LOD, or surface physics

How LunCoSim represents planetary surfaces from orbit down to a rover wheel,
with one analytic source that composes under **USD layering** and **scales to a
whole solar system**. One immutable source supplies independently sampled physical,
visual and camera-navigation products. Physical support stays independent of camera
position, graphics settings and visual worker completion.

Per-crate quick-starts live in
[`lunco-terrain-core`](../../crates/lunco-terrain-core/README.md),
[`lunco-terrain-surface`](../../crates/lunco-terrain-surface/README.md), and
[`lunco-terrain-globe`](../../crates/lunco-terrain-globe/README.md).

## The principle: height is a composable *function*, not a baked grid

A surface feature (a crater, a dune, the whole planet) is a **`HeightSource`** —
a pure function `height_at(x, z) -> y` (plus `normal_at`) evaluated in a
**local frame**. Features compose by **wrapping the source below them**:

```
composed = Craters(seed, placements) ∘ Dem(geotiff) ∘ Globe(radius)
height_at(x,z) = base.height_at(x,z) + Σ crater_delta(dᵢ, …)   // analytic, any resolution
```

The composed source is the **single source of truth**. Both consumers sample it:

- the **CDLOD visual baker** (`stream_viz` / `tile_mesh::bake_tile_mesh`) bakes
  each tile's mesh by sampling the oracle at that tile's resolution — fine near
  the camera, coarse far away;
- the **avian collider ring** (`collider_ring`) samples the *same* oracle at the
  collider resolution around each dynamic body;
- **spawn placement** (`lunco-luncosim-edit-core`) samples the oracle (`dem_ground_height`)
  to drop a rover onto the surface. Because the oracle is analytic — not a collider
  raycast — it answers **before** the collider tile under the drop point has
  streamed/baked, so a spawn over un-baked terrain rests on the ground instead of
  free-falling. The GUI path takes `max(oracle, raycast)` so an obstacle rock poking
  up under the chassis still lifts the spawn. The GUI uses the asset's composed
  whole-assembly `UsdPhysics` collision envelope, including nested rigid bodies;
  an asset without one is rejected instead of
  receiving invented dimensions or a lift. The API path uses the explicit
  position supplied by the caller.

### Ray queries and terrain picking

`GridSurfaceQuery` resolves screen rays against the composed `SurfaceOracle`,
independent of which visual LOD tiles or physics colliders are resident. The
oracle visits DEM raster cells front-to-back and uses conservative height
enclosures for the bicubic base and each analytic modifier. It subdivides only
intervals that can contain an intersection, so narrow crater rims and ridges
cannot be skipped by a fixed-distance march. A ray with no DEM in the scene
returns no terrain hit, allowing physics-only placement to continue.

These point-ray queries return a certified hit/miss or an error for unavailable
bounds, missing active-frame poses or exhausted work. Callers preserve that
outcome. Point rays do not establish camera-volume clearance or resolve initial
penetration.

Camera navigation uses the terrain owner's typed sphere sweep against the full
composed surface. Its result distinguishes clear motion, witnessed contact
proximity with point and normal, initial overlap, and unavailable work. Conservative enclosures
prune clear intervals; an enclosure upper bound alone is not a collision. The
source returns one `HeightEnclosure`: scalar height bounds and a `HeightPlane`
with residual bounds for the same composed surface. Raster Bézier controls,
registered regional blends and analytic modifier gradients retain slope
correlation; additive modifiers may update the plane. The sphere solver combines restricted column bounds with an
upper-plane half-space bound, so shallow travel over a smooth slope does not
subdivide the whole path to clearance-sized rectangles. Only exact source samples
provide contact witnesses. Admission ends at a certified clear-prefix boundary
with an actual solid witness no farther than the sphere radius plus the
configured geometric separation tolerance. The returned normal samples the
same full source at the actual witness, including at grazing incidence. The
overzoom enclosure bounds each value-noise octave at rectangle and lattice-cut
corners, using monotone interpolation within each cell. Its warp bounds use the
same actual rectangle. Overzoom bounds value-noise partial derivatives, the warp
Jacobian and crater profile derivatives before fitting its affine contribution.
The residual encloses the remaining variation over the rectangle; the fit alone
never certifies separation. Source evaluation remains within the existing work
budget; neither an enclosure nor an exhausted search becomes a contact. The camera owner combines terrain
and native prop constraints through the existing movement mechanism. Movement
casts the physical camera radius; skin is a directional pullback from an
approaching contact, rather than an enlarged collision shell. Each projected
slide is recast against all sources and props. Camera terrain queries exclude the separate native DEM
collider realization, so navigation does not change at a rover's collider-ring
boundary. Requested lateral motion does not generate an automatic upward step.
The camera envelope includes its declared clearance and projection footprint;
free movement, scroll transit and follow booms consume the same geometry contract.
The shared interactive `lunar_surface_camera.usda` explicitly authors the standard
`clippingRange` near plane at 0.01 m. An avatar camera without an authored range has a
near plane of at most 0.1 m, not USD's fallback of one unit, which would impose a
metre-scale navigation envelope. Scene-authored lens overrides remain authoritative.
Perspective-avatar celestial clipping preserves that source minimum; fixed
observers and mounted sensors retain their authored clipping range.
The presentation query then checks the retained draw meshes as solid terrain,
including the columns below their triangles, together with stitch uniforms and
camera-dependent morph interval. Camera and triangle motion use the same time
subinterval, so a later morph state cannot block an earlier camera position.
If coarse or preparing geometry intersects the
source-safe path, navigation holds its current pose and publishes a bounded
refinement corridor. It never slides on a coarse approximation.
An initially overlapping fixed convex column permits explicitly requested
non-inward motion only when its actual contact plane proves penetration cannot
increase along the segment; every other column remains checked.
A fixed contact on the current finest drawn surface joins source and prop
contacts in one bounded Avian contact-plane projection loop. Each projected step
is recast against all three owners. Its admitted prefix retains a normal-space
tolerance margin even at grazing incidence. This redirects requested motion
along a real contact; it never adds positional depenetration or an upward step.
Strict source-up travel can leave
drawn overlap because distance to every column of that heightfield is nondecreasing.
Terrain publication is a separate admission boundary. New meshes remain hidden
and same-coordinate replacements retain their published predecessor until the
complete candidate cover, morph windows and stitches clear the navigating camera.
A coarse tile whose render precision exceeds the camera skin is tested with its
triangles inflated by that precision, so a camera clear of the inflated surface
admits it and a coarse cover publishes before its detail; navigation then
requests the finer patch only where its own corridor reaches that tile.
One commit publishes geometry, material deformation and visibility together.
An unsafe candidate keeps the admitted cover and camera pose, reports
`presentation_pending`, and withdraws latest-cover readiness. Physics continues.
Candidate admission uses the same bounded solid-heightfield geometry query as
navigation; a plane above the camera cannot pass as a clear isolated triangle.
The continuous corridor remains pending across render frames while the camera
position and source/output/projection lease remain valid; orientation damping
alone does not cancel it. Capacity refusal retains the exact request and remains
terminal until its input or admission changes. Refused-node counts describe only
the current committed requirement and admission. Scroll retains
its exact request and source/frame lease, and retries after the draw revision
changes; input or lease changes retire that request. Deliberately requested,
source-certified upward recovery from initial overlap remains possible while
native props remain checked. Mounted cameras retain their authored pose; their
terrain-local clearance is available in `TerrainLodStatus.camera_cover`.
### Independent visual views and physical support

The physics product chooses its authored collider lattice, filter and deterministic
quantization. Dynamic assemblies demand their own support and build-ahead nodes.
Graphics quality and camera output residency do not change that selection.

The visual product consumes finalized camera/output snapshots in `PostUpdate`.
Main viewport, visible feeds and explicit captures contribute only while their
output is consumed. Pose, projection, physical output dimensions, scene identity
and source lease belong to the snapshot. An inactive or retired output contributes
no visual demand. Each view evaluates its own projected error and owns its exact,
restricted draw cover, parent fallback, stitch topology and morph context. Mesh
bakes are shared by source, node and resolution; view state is separate. All color,
shadow and prepass passes use the same parent view context.

Each private output channel retains its lease until no surviving terrain
geometry mask refers to it. The renderer checks retired channels only when a
new output needs admission, including hidden and disabled geometry in the
inventory. Extraction consumes the final camera and mesh masks/removals before
drawing; layer reuse is not paced by a fixed frame delay.

Perspective error uses output pixels, vertical FOV and three-dimensional camera
distance. Orthographic error uses pixels per metre from the finalized projection
area and output dimensions. Translating an orthographic camera along its viewing
axis preserves scale; zoom and lateral motion change detail or its footprint.
Orthographic covers and discretionary perspective refinement outside the
camera-centred detail radius clip nodes against the retained view envelope using
conservative full-source height bounds. Perspective selection measures distance
from the actual camera eye, as does the vertex morph. A ground camera
reserves a stable radial tree by projected posting size before heading-dependent
discretionary refinement, preventing rough distant patches from monopolizing
near detail. The full cover protects the radial tree’s split nodes and the
settled nearby leaves and their edge partners for an unchanged radial demand.
Restriction cascades cannot refine locked leaves, and adjacent minimum depths
preserve their stitch state. The outer retention band preserves
existing refinement without
requesting new detail outside that radius. Direction affects streaming priority
and distant visibility, never a tile’s intrinsic morph range. A low perspective
view also requests one coarser posting target in the next radial band (twice the
near radius), independent of heading. This prefetch competes within the same
resource budget; it is not a mandatory extra resident set. A projected posting-size floor keeps unresolved features eligible at every
distance, including telephoto views. The stable ground zone retains the full
posting target; discretionary visible geometry allows twice the configured
pixel spacing, and the next off-screen radial band allows twice that again.
Measured geometric error retains the full screen-space error target at all
distances. The immutable oracle caches its full-domain enclosure; a native
background job computes it after coarse geometry is admitted. Cover preparation
only reads an already cached certificate and otherwise keeps uncertain nodes
eligible. Selection retains
conservative local clip envelopes with hysteresis; angular tolerances derive from
the projection, output pixels and configured pixel error. The same retained envelope
owns invalidation and clipping. A constant plane in an infinite projection is
identified by whether its inequality accepts or rejects the entire domain.
Subpixel rig jitter can therefore reuse preparation while
meaningful telephoto pans and roll changes wake selection. Native lens/output
changes retire incompatible preparation. Orthographic tiles use static parent-edge stitching without distance
morphing and discrete zoom cover changes. Unsupported custom projection metrics
produce a diagnostic.

Visual tiles sample the oracle through their own visual band. Their parent targets
sample the parent lattice's band and indexed triangle interpolation. Visual posting
counts are odd, so parent and child grids nest. Graphics maximum depth describes the
local domain; a power-of-two regional expansion adds its exact depth offset while
preserving finest spacing in metres. Unsupported domain ratios or effective depth
are diagnosed before admission. Collider settings do not select visual resolution.
Selection measures stratified cells of the actual visual mesh lattice against
the next finer visual surface band, using the same indexed triangles as the
mesh. The probe resolution bounds work without substituting a coarse proxy
lattice for the rendered mesh. The projected posting-size target protects
detail outside the sampled cells. The immutable measured raster also supplies a
cached max hierarchy of conservative bicubic Hessian bounds. Each source block
aggregates the exact cell control-hull curvature, and a mesh's interpolation
bound uses its actual posting spacing. This protects steep measured relief even
when the stratified probes miss it. Local and unblended regional grids share
this mechanism; the registered blend and analytic modifiers retain their
separate sampled/enclosure contracts, so the complete composite estimate is not
a certified full-surface error. The background certificate is prepared after
the drawable bootstrap cover, and its readiness invalidates the cached node
measurements. The cache also keys the mesh and probe lattices independently.
The overzoom visual reconstruction measures craterlet resolvability by bowl
diameter and fades the contribution continuously. Its physical radius-based
sampling contract is unchanged. Streamed visual geometry and derived maps use the same
filter role; cache identities version the reconstruction.

Each consumed view has its configured tile budget. High (432 leaves at 65²)
and Balanced (768 leaves at 49²) have the same regular leaf triangle ceiling;
byte admission independently accounts transition and cache residency. Cover preparation and tile
bakes share bounded asynchronous admission, upload budgets and cache byte limits.
The graphics byte ceiling retains its GPU upload meaning. Accounting counts
unique uploaded geometry across views and sources, including live old generations
and retiring tiles; the CPU payload that each tile retains is reported separately. Uploads wait
before allocation if residents consume the configured limit. Lowering the limit
does not discard visible coverage; pressure remains explicit in streaming status.
A required tile larger than the entire byte ceiling is a terminal preparation
failure for that source and ceiling, not a per-frame upload retry. A changed
ceiling or surface makes a new admission eligible.
For a refused upload, the streamer also checks measured necessary concurrent
allocations: the final selected cover, unchanged generation refresh, immediate
sibling refinement, and selected-ancestor coarsening. Shared uploaded mesh
identities count once; missing estimates never become fabricated bytes. An
exact lower bound larger than the ceiling produces `mesh-transition-impossible`
and retains the outgoing drawable cover until a selection, source or ceiling
change makes admission eligible. Ordinary progressive transitions are not
treated as requiring the entire old and new frontiers simultaneously.

The selected-cover status is retained at its exact residency/generation/draw
mutation boundaries. The focus query uses the actual constrained selected
quadtree coordinate index, including closed shared-edge ordering, rather than
walking every selected leaf in each settled frame.
The consumed-output registry and output pixel admission bound the number and size
of views. New demands withdraw obsolete queued work; already-running
work retains exact scene/source/view leases at publication. Ready ancestors remain
visible until replacements and materials are admitted. A fallback that would
replace already presented finer geometry with an unselected ancestor is not
published; an intentional merge must select its replacement leaf. Perspective
views reserve complete camera-centred detail disks before discretionary projected
error refinement. Each disk receives one affordable minimum depth, including
its restricted neighbour closure; the inner disk and outer disk share a bounded
portion of the view budget, leaving capacity for the visible middle distance.
One restricted cover includes mandatory, stable radial and discretionary refinement;
shared subtrees and neighbour closure consume capacity once. The generic
`lunco-terrain-core::selection::evolve_restricted_cover` protects the admitted
mandatory split nodes, reclaims lower-benefit complete sibling groups under
pressure and exchanges capacity only when the entire restricted split is feasible
with hysteresis and the stable radial seam reservation. Unclipped intrinsic errors determine morph bands, including
retained tiles. Physics and source content do not change.
Camera retention is bounded
in three dimensions and scoped to its view and source. A requested minimum detail
tree that cannot fit the selected resource budget is reported as unfulfilled quality.
`TerrainLodStatus` with `include_draw_cover: true` reports the actual published
per-camera tile coordinates, entity identity, lattice spacing, current source
generation, snapped morph band and stitch edges. The production rotation gate
checks these throughout two complete fixed-eye sweeps, not only the selected
leaf under the camera.
Physics never waits for visual preparation.

### Progressive startup

After the DEM and authored shader roles are admitted, root mesh preparation
and camera cover planning run concurrently. Root publication does not wait for
the detailed cover, derived normals/surface maps or visual horizon map. The
camera collision admission still validates every candidate. Complete sibling
groups refine from ready parents in camera-distance order; uploads use the
current view's priority rather than worker arrival order. Hidden ancestors
serve unfinished target branches and return to the reclaimable mesh cache
when those branches publish. The render extractor retires removed mesh rows
from the actual ECS lifecycle; terrain geometry does not use a frame-delay timer. Every nonempty publication must cover the entire
root exactly once with 2:1-restricted edges. Visible dirty neighbours switch
height generations together; unchanged tiles retain their existing meshes.
The selected tile budget and global byte admission bound work and residents.

Full-domain height certification is an exact-source, background request
after the initial camera-near partition is published. Both the worker and
finalized camera-demand publisher use the same source/certificate selection
signature and the request snapshots the certified bounds. The node-probe memo
is keyed by the exact source and probe lattice. Certification wakes conservative selection without blocking initial
coverage. Incomplete cover convergence advances independently of the simulation
clock; cover operations are allocated by the terrain owner, across view
replacement, and only an admitted operation can own a pending completion.

On a native cold cache, the derived-layer owner first checks the final
content-addressed map, otherwise publishes a 256-or-smaller texel preview.
Each cache load validates the requested raster dimensions. The final map is
admitted in the background after the consumed near-camera draw partition is
published. One immutable region-filtered sampling plan supplies independent
contiguous row jobs through the shared bounded work admission. Each completed
chunk releases its worker permit; the owner reserves the full staging and
assembly byte layout separately against the validated raster size. Ordered
assembly, cache writing and mip generation run off the UI thread. Cancellation
at row boundaries releases obsolete computation, and an in-flight allocation
retains its byte reservation until it is actually dropped. The web serial
consumer uses the same row lattice and transfer. Source and requested bake identity fence every completion;
cancelled scene or quality leases cannot publish stale material data. Removing
the DEM from a surviving entity also retires its queued request, result receipt
and derived maps, leaving authored raster bindings intact.
Material reconciliation upgrades resident meshes independently of geometry.
The preview has lower-frequency shading, not final-map equivalence.

Static-mesh and streamed horizon producers retain exact published image leases;
one producer cannot retire the other's map. A shadow-cache task owns the map and
quality that it sampled. Source retirement cancels that task at a row boundary
and prevents stale visibility publication. Streamed horizon bakes prepare the
oracle once for the exact map region rather than rediscovering modifiers per sample.

Offline capture waits for the requested map identity and applicable horizon
products, including the initial visibility cache wired into streamed
materials when the configured sun requires one. Debounce uses an independent
wall clock, so holding simulation time during capture cannot block either
re-bake. Terminal current-lease failures are reported separately from pending
preparation and abort a capture without faulting physics. A root publication count is a topology fact, not a guarantee of
visible ground or a GPU pixel acknowledgement. Browser CPU baking remains
cooperative on the existing page executor; native async timings do not
certify web responsiveness.

The final capture admission evaluates terminal failures before advancing or
requesting an image. An outstanding numbered request has an exact entity
identity; stopping a take retires its logical lease immediately. A submitted
window screenshot remains owned by Bevy until its GPU completion and cleanup.
Windowless capture acknowledges the
actual target and all occupied color-phase pipelines from the render world,
including alpha-masked, transmissive and non-mesh bins, with no elapsed-time
warm-up. The target-born capture output consumes the same canonical selected
pose owner as globe LOD and the render-origin precision contract.

`TerrainLodStatus.camera_cover` reports each view's local position and forward direction, draw revision, initial
near-cover readiness, pending cover preparation, clearance, selected
depth, effective maximum depth, metric spacing, readiness, pin state, wanted,
resident and drawn counts, and refused refinements. `contacts` reports physical
support readiness and lattice parameters independently of rendered tiles.
`presented_ready` describes the retained drawable cover; `ready` additionally
requires the latest requested selection to be settled in its current generation.
`exposed_viewport_camera` distinguishes the exposed, active main viewport from
the selected camera behind the loading backdrop, which is inactive while the
simulation prepares and renders unexposed until the first complete frame. Startup pixel
validation observes that exposure independently of the drawn tile count.
`stream.selection_pending` counts unqueued follow-up work and newly consumed
outputs as well as unfinished selections, so retained residency cannot authorize
an unfinished numbered capture. Finalized demand publication updates this fence
before the Last-stage offline capture decision. One-shot screenshots retain their
explicit current-presentation semantics. Neither status proves image quality.
Near-camera visual/source error and physical/source
error require separate measured tolerances; exact equality between their sampled
triangles is not assumed.

`visual_foci` distinguishes perspective FOV from orthographic area and pixel
density. Streaming mesh accounting reports unique retained GPU upload estimates and separate CPU payload,
resident/cache/retired subsets, the configured ceiling and refused uploads.

Routes and wheel marks remain shared `SurfaceCurveAnnotation` material inputs in
terrain-local XZ. Each view's own terrain fragments consume them without rebuilding
annotation data for camera motion or LOD. Route overlays stay unlit; physical wheel
marks receive terrain lighting. Production acceptance covers physical support,
independent main/feed detail, contact appearance, and route/trail registration.

### One committed-change contract, independent product caches

Every committed oracle swap records its source key, destination key, revision,
and terrain-local dirty bounds once in `TerrainSurfaceChange`. Native restamps
and progressive worker upgrades publish the same record. The visual owner
applies it through one invalidation function for tile generations, in-flight
bakes, and cached meshes. The collider ring accepts bounded reuse only when its
cached source key and revision match the record's source; otherwise it refreshes
the full ring. Derived maps carry their bake source key, so maps from an older
surface are dropped instead of being retained across a later bounded edit. The
monolithic static collider consumes the same change record to debounce its
rebuild, and rejects an async result whose oracle key is stale.

Each product still applies the change according to its own contract: visual
tiles invalidate overlapping meshes and retain compatible in-flight work;
physics keeps stale colliders supporting bodies until replacements are ready;
derived maps stay published only while their source is the surface immediately
being replaced. The visual and physics quad lattices share the core
`Square::overlaps_aabb` spatial rule, while their resolution, bands, scheduling,
and cache lifetimes remain independent.

An offline pyramid of all tiles is not the default, because measured ground has no
sparsity to exploit: on a 3200² DEM of 16 km at 5 m, every node down to depth 8 is
above a 0.05 m error floor, which makes 87381 tiles and about 13 GB. The streamer
bakes what a view needs and keeps it in the [disk cache](caching-and-precompute-strategy.md#3-size-limit-and-retention-native).

### Analytic detail and product fidelity

Measured DEM heights and analytic modifiers form one source function. A crater
modifier can resolve below the base DEM posting interval because the modifier is
analytic; the measured DEM does not acquire new measured detail through interpolation.
The visual mesh samples the combined function at its selected spacing. Explicitly
authored `overzoom` supplies deterministic synthetic craterlets and micro-relief,
with provenance distinct from measured topography.

Each product's sampling and filter determine which source frequencies it retains.
The renderer's pixel error controls visible approximation; the physics lattice
controls contacts; camera navigation uses full-source volume queries. Quantify their
height and normal discrepancies at triangle interiors, crater rims and tile edges,
including visible wheel contact. Correct inadequate physical sampling at the
physical owner independently of camera rendering quality.

## USD describes the stack (two senses of "layer")

USD has no native heightfield prim, so terrain follows the
**describe-don't-store** split (as [Cesium-for-Omniverse] does): the stage
carries the *recipe*, geometry is procedural. Two distinct layering mechanisms
both feed the runtime oracle, and must not be conflated:

1. **USD composition layers** (sublayer stack / session / runtime layer) — the
   *authoring & merge* plane. Non-destructive, RBAC-scoped, journaled edits.
   A live crater-density tweak rides the **runtime layer**
   typed runtime-layer shader-parameter command → composition resolves → new params.
   This is where authored values live and how edits compose across peers.

2. **Terrain content layers** (`lunco:layer = "dem" | "craters" | "rocks" |
   material-bound terrain prim under a `lunco:assetMode="layered"` terrain prim) — the
   *domain* stack. After USD composition resolves the stage, the bridge walks the
   composed `lunco:layer` child prims **in prim order** and folds each into the
   runtime source stack (`TerrainLayerStack` in
   [`terrain_layers/`](../../crates/lunco-terrain-surface/src/terrain_layers/mod.rs)).

USD's *stronger-layer-wins / prim-order* semantics **are** the fold order. A
session-layer override, or a new crater child prim, flows through composition to
a new stack; tiles re-bake lazily as they stream. No DEM re-read.

Collider ownership follows the authored terrain mode. `lunco:assetMode="mesh"`
is realized by the USD-to-Avian bridge after its asynchronous `Mesh3d` loads;
`"dem"` and `"layered"` are realized by `lunco-terrain-surface` from the
`SurfaceOracle`. The bridge does not install a mesh placeholder for DEM-backed
terrain, so a visual mesh cannot replace the oracle-derived physics surface.
DEM elevation samples remain `f64` in the native and worker paths and in the
worker's persistent grid cache. Cached and fresh grids therefore retain the
same values; conversion to `f32` occurs at the rendering boundary.
The DEM worker owns cache hashing, decoding, encoding and OPFS persistence, so
the browser page does not perform those raster-sized operations.

`lunco-terrain-bake::regional::RegisteredRegionalSurface` provides the pure
sampling and registration checks for a pair of centered DEM grids. It preserves
the local grid inside its footprint, continues the difference between the local
and regional edge surfaces through a finite blend, and keeps measured regional
relief throughout the transition. Edge derivative contributions are bounded
by the respective sample spacings. Registration
requires matching declared frames and projections plus an
explicit vertical offset. `SurfaceOracle` can compose that sampler with its
height modifiers, and its certified solar traversal uses the regional footprint
and conservative enclosures. Those enclosures consume the same cell budget on
cache hits and misses and return an error on exhaustion. Authored terrain layers
can declare a registered regional DEM alongside the local surface; the native
loader admits the pair together.

## Three channels: what a layer actually contributes

A terrain feature does not contribute *height* in general — it contributes to one
or more of **three orthogonal channels**, and the USD prim declares which. This
is what keeps genuinely-3D features (caves, arches, overhangs) from breaking the
cheap single-valued surface.

| Channel | Effect | Sampled by | Examples |
|---|---|---|---|
| **height** | displace the single-valued surface | tile baker + collider ring (the oracle) | crater, rille, dune, ridge |
| **carve/mask** | mark surface regions *absent* (a coverage / SDF field) | baker clips tris there; collider skips there | cave mouth, pit, skylight, vent |
| **geometry** | insert discrete 3D gprims + their own colliders | placed on `composed.height_at`, streamed as assets | rock, habitat, **cave interior**, arch |

- A **crater** is pure *height*.
- A **rock** is pure *geometry* (a mesh + sphere collider sitting on the surface).
- A **cave** is *carve* (punch the mouth) **+** *geometry* (insert the tube) **+**
  optionally a little *height* (a raised collapse rim). Nothing in the pipeline is
  cave-special-cased; a cave is "a layer prim that ticks two channels."

The `rocks` geometry layer uses the composed terrain footprint as its default
scope: its optional `lunco:layer:regionM` is a half-extent, and zero (the USD
schema default) means the whole composed terrain. A positive value is an
explicit near-field scope. Density is expressed per hectare, then the
authoritative rendering-quality profile applies the total instance cap. The
sampler is one deterministic field for the layer, so coverage does not restart
at tile boundaries or duplicate when the camera moves; shared meshes and
visibility ranges provide the bounded presentation cost.

### The representational boundary (why caves aren't height modifiers)

A crater is single-valued (`y = f(x,z)`); a cave/overhang is **multi-valued** —
two surfaces stacked in `z`. No heightfield can express it. Going fully
volumetric (SDF/voxel everywhere) to "unify" would throw away the cheap
heightfield oracle, sampled triangle colliders, and per-tile determinism for the 99%
of terrain that genuinely *is* single-valued — the wrong trade. Instead:

- the **oracle owns only the single-valued surface**;
- genuine 3D features are **USD-referenced geometry** (a `Xform` + payload to a
  tunnel/chamber asset, georef'd under the terrain prim, streamed by the existing
  asset stack with a `drawMode=bounds` proxy and a native trimesh collider);
- the **carve/mask channel is the single, well-defined seam** where the two meet.

The carve channel is not connected yet: `lunco-terrain-core::carve` holds the pure
`CarveField`, and no baker or collider reads it. The intended contract is that the baker clips
tris inside the mask in both the visual mesh and the sampled collision mesh
for that patch (bounded to mouth tiles). The inserted tube brings its own collider
and takes over inside. Make the carve field a small composable **SDF** and "a
cave mouth carved into a crater wall" is just a smooth-union of the two, with no
special-casing.

## Detail on demand: measured error and metric spacing

The visual selector measures source height against the mesh's indexed anti-diagonal
triangles at node vertices and interior probes. These samples estimate visual error
and the node height range; they are not conservative collision certificates. Each
consumed view projects that error using its own output height,
projection and terrain-local pose. Nearest three-dimensional distance,
restricted 2:1 neighbors and bounded retention keep the selected cover continuous.

For domain width `W`, depth `d` and odd posting count `n`, visual spacing is
`W / (2^d * (n - 1))`. Effective depth expands with a registered regional root so
local finest spacing is retained. The visual band retains wavelengths at least twice
its spacing; parent morph targets use twice the spacing and the corresponding band.
Source sampling and tile mesh generation remain CPU-side, bakeable and content keyed.

Physics parameters are explicit: `colliderDepth` and `colliderResolution` on the DEM
layer supply `DemTerrainRequest`. The same spacing formula determines the physical
band from that independent lattice. Author enough resolution for the smallest
intended physical feature and measure native contact/source discrepancy. The
physics sampler, scheduling and support readiness do not consume camera metrics.

## Scale: orbit to rover, one abstraction

The same four ideas scale to a full solar system: height as a function, composition,
error-driven detail and content addressing.

- **The frame hierarchy absorbs the 1e11 m dynamic range.** The oracle is
  *always* evaluated in a tile-local / body-local frame (`big_space` i64 cell
  grids per body, `translation_to_grid` per-CellCoord anchoring). A crater sample
  sees `(x,z)` of ±tile/2, never 1.5e11 m — so f64→f32 stays sub-mm even at 1 AU.
  Scale lives in the frame stack, not in the math.

- **Globe and surface are the *same* abstraction.** This is the oracle at planetary scale: the
  **globe** (`lunco-terrain-globe` cube-sphere) is a radial `HeightSource`; the
  **surface** (`lunco-terrain-surface` DEM inset pinned to a georef'd lat/lon) is
  a tangent-plane `HeightSource` — and craters/carves/over-zoom are modifiers on
  *that* node. The local oracle keeps its composed DEM heights throughout the
  finite crop. In Visualization, one worker-prepared exterior collar continues
  the measured crop boundary and joins it to a datum-aligned render sphere. The
  crop border datum sets that render-only shell radius; celestial and physical
  state keep the canonical radius. Globe tiles clip against the collar's outer
  square in the same orthographic tangent chart with bounded edge sampling, so
  camera-driven globe LOD does not track DEM posting density. Physics and
  terrain queries remain bounded to the crop. This closes the finite crop
  without modifying its DEM or requiring a body-wide raster.
  **`CompositeHeightSource`**
  ([`core/source.rs`](../../crates/lunco-terrain-core/src/source.rs)) remains a
  generic pure blending primitive; it does not select or load terrain assets.

- **Error-driven detail is the same law at every scale.** The globe's sphere
  metric (`subdivide_face`) and the surface's planar `Quadtree` differ, but both
  are "refine when the node's error subtends too many pixels." Over-zoom from a
  global DEM to a rover-scale rock is a continuous error-driven descent with no
  mode switch the user perceives.

- **Work scales with the *view*, replication with the *spec*.** Far bodies are a
  point sprite / globe L0 (USD payloads keep them lazy); the body you orbit is a
  few hundred near-face tiles; the site you stand on streams tiles + collider ring
  around the rover. Total work is `O(frustum)`, independent of solar-system
  extent — Jupiter costs nothing until you go there. And every tile (globe or
  surface) is `pure fn(source spec + coord)` → content-addressed → byte-identical
  across peers, so a shared solar system replicates a few KB of USD descriptors +
  ephemeris, never terrain.

- **USD composition *is* the solar-system model.** `SolarSystem → Body (Xform +
  NAIF body identity (lunco:body) + georef) → Terrain (globe source + DEM-inset child prims) →
  features`. Bodies compose; payloads make far bodies lazy; layering adds a
  mission's landing-site inset or a session's cave non-destructively, per body.
  Geology is time-invariant, so the oracle is independent of ephemeris churn —
  bodies move, terrain functions don't.

## Alignment with the canonical USD Stage

The live composed USD stage is the source of truth; see the
[USD stage and layer contract](21-domain-usd.md). ECS is a projection of it, and terrain is one
consumer of that projection. It has three planes over the one stage:

| Plane | Terrain content | Mechanism |
|---|---|---|
| **Authoring** (USD Stage) | terrain root + standard `UsdShade` material + `lunco:layer` child prims (dem / craters / carve / rocks) + georef / anchor | edits = `UsdOp` on an EditTarget; composition, reference-arc cascade, RBAC, journal, cross-peer sync all **free** from the canonical machinery |
| **Projection membrane** (StageSink → ECS) | `TerrainLayerStack`, `TerrainGeoref`, `DemTerrainRequest` components on mounted scene roots | `bridge_usd_dem_terrain` in `lunco-usd-terrain`; change-driven — only the prims that changed re-project; `UsdPreviewOnly` terrain prims are examined without creating mission DEM requests |
| **Derived runtime** (oracle → geometry) | `HeightSource` stack → CDLOD tiles + collider ring | sampled on demand; content-addressed via `lunco-precompute`; regen = an atomic activation unit |

The mission physics-admission mirror reports the exact mounted DEM request or
dataset that holds activation; it excludes `UsdPreviewOnly` ancestry even if a
preview request was already present when the hierarchy was tagged.

The initial DEM bridge reads generation-zero facts through
`CanonicalStages::reader_for`, which selects the worker-prepared
projection plan. It indexes candidate paths by terrain API schema and authored
`lunco:` properties, then examines only changed or explicitly retrying prims.
After a live stage generation advances, it classifies only each changed prim by
the terrain API, `lunco:assetMode`, and `lunco:terrain:surfaceRole` facts the
bridge consumes. Read-only startup projection does not open a live stage on the
app thread or rescan the live stage during edits.

An Editor preview shares composed USD paths with the mounted scene, but it is
not a terrain simulation participant. Its DEM does not build collider rings,
publish analytic query sources, or hold the mission physics transport.

### Open: an Editor preview shows no terrain relief

A preview of a DEM scene shows the terrain prim and its shader look, but no relief. The shader is not
the cause: the preview has no streamed geometry. `lunco-usd-terrain` skips terrain under
`UsdPreviewOnly`, and `create_preview_session` and `create_preview_view` in
`lunco-usd-viewport-runtime` make no `Grid`, so the preview camera has no frame in common with the
terrain and cannot ask for detail. A solution must meet these conditions:

- **Its own spatial frame.** A private preview `Grid` holds the preview root and the preview camera.
  It is independent of `ActivePhysicsFrame` and the mission grid, and exists before demand is
  collected.
- **A typed render-only terrain role.** It excludes static colliders, collider rings, physics holds,
  physics poses and the terrain height, field and ray queries. A name or `UsdPreviewOnly` alone is not
  that role.
- **Demand from the visible preview camera,** not from the main viewport camera.
- **Render layers.** Every generated tile takes the layer of its preview, so no tile appears in the
  main window or in another preview.
- **One path from USD to terrain.** Do not add a flat fallback mesh or another shader: it hides the
  missing demand and makes a second geometry authority.
- **Lighting stays in the preview.** Fixing exposure or shadows there must not change the physical
  Sun or the terrain data.
- **The preview session owns the lifetime.** Closing or recomposing the document retires its tiles
  and jobs.
- **A Rhai scene test** shows relief in the preview while the mission simulation keeps its colliders
  and does not pause.

Terrain geometry is never authored or stored. It is a pure deterministic projection of the composed
stage. A layer edit, a session override, a journaled operation from a peer, a landing-site DEM added
through a `references` arc, or a hot reload changes the projected specification; the oracle swaps, and
tiles and colliders bake again. Nothing is invalidated by hand.

**Regeneration must be atomic for physics, not despawn and rebuild.** On an oracle swap the
collider ring marks tiles stale, keeps the old collider live while the replacement bakes off-thread,
and swaps the new `Collider` onto the same entity, so no hole opens. Still open: the simulation-time
barrier that makes the swap frame deterministic across networked peers.

## Dynamic modification: editing terrain with tools

Live tool edits are built: brush raise/dig (`BrushTerrain`) and flatten
(`FlattenTerrain`) — armed from the Tools panel or `SetTerrainBrush`, applied by scene click, or
driven over rhai/HTTP/MCP — author edit records through the document, project
into the composed `EditsLayer` modifier, and re-bake **only the tiles whose
region the edit touches** (`TerrainDirty`). Doc-backed terrains carry
`LiveRebuildExempt`: a USD edit confined to the terrain subtree
(`edit_confined_to_exempt_subtree`) refreshes the terrain in place and never
reloads the scene.

A tool edit — dig a pit, raise a berm, flatten a pad, bore a skylight, drop a
boulder — is **not a mutation of a mesh or a heightfield**. It is one more
**modifier pushed onto the `HeightSource` stack**. Because features already compose
(`Craters ∘ Dem ∘ Globe`), an edit is just the newest wrap: `Edit_n ∘ … ∘ Edit_1 ∘
Dem ∘ Globe`. The oracle is *always* the current truth; there is no baked artefact
to keep in sync, so "modify the terrain" and "describe the terrain" are the same
operation. This is the single strongest payoff of the function-not-grid model.

**An edit is a USD layer op — nothing bespoke.** A tool authors the edit as a
`lunco:layer` prim (or attribute) on the terrain, written through the canonical path
(`UsdOp → EditTarget → Stage`) into the runtime/session layer. Everything the
editing story normally needs then comes **free** from machinery that already exists:

| Editing need | Provided by |
|---|---|
| Undo / redo, edit history | the USD journal (`lunco-twin-journal`) — revert the op, the oracle recomposes |
| Multiplayer sync | the edit is a small **spec** (brush centre/radius/profile/Δ), journaled + replicated like any op; peers re-derive identical geometry — no terrain transfer |
| Permissions (who may edit what) | layer-scoped RBAC on the terrain prim |
| Non-destructive layers | composition: edits ride the session/runtime layer over an untouched base DEM; drop the layer → base returns |
| Determinism | the [quantize](../../crates/lunco-terrain-core/src/quantize.rs) firewall keeps edited colliders byte-identical across peers |

**Reactivity is the same projection membrane.** The authored edit changes the
projected `TerrainLayerStack` → the composed `HeightSource` swaps → only the quads
overlapping the brush AABB are dirtied and re-baked (bounded footprint), then the
collider is swapped atomically (the same keep-old-until-new activation the regen path
uses). No manual invalidation; an edit is indistinguishable from any other USD edit
flowing through the membrane.

**Authoring tier vs runtime tier — USD + Fabric, the Omniverse pattern.** USD is the
source of truth, so edits author to it *by default*, but — like Omniverse, which never
runs physics/render off authored USD but off a runtime cache (**Fabric**) — the terrain
is **two tiers**: the **USD terrain doc** (committed edits as tiny param prims, the
truth) and the **ECS `EditsLayer` + bake** (the projection physics/render read, our
Fabric). Three disciplines follow, and the [command journal](command-journal.md) design
carries the full rationale:

- **Edit target is a runtime/session layer** (over the untouched base DEM), promotable
  to persistent on save — `UsdOp` carries `edit_target`. A scratch dig never bakes into
  the asset unless committed.
- **Commit-granularity, never per-frame.** A continuous sculpt drag edits the *runtime*
  projection live and authors **one** USD op on release (as Omniverse edits Fabric on
  drag, writes USD on mouse-up); a click-dig authors at once. Authoring per frame would
  thrash composition — the one hard rule.
- **One prim per edit** — affordable *because* USD holds only tiny parameter records
  (the oracle stores no geometry), so each edit is a prim addressable by path (its
  identity) and individually undoable, while the runtime folds them all into the single
  `EditsLayer`. **Prim-per-edit is the
  authoring tier; the one `EditsLayer` is the projection tier** — both at once.

**The three channels absorb the full toolset.** Height edits (dig / raise / flatten)
are height modifiers; carve edits (tunnel, skylight, pit shaft) are carve/mask;
place-object edits (rock, prefab, structure) are geometry gprims. One editing model,
the same three contributions a static layer makes.

**Status:**

- **Parametric brush edits** — built: `EditsLayer` is the generic
  radial-profile-over-placements modifier (`CraterField`'s shape generalised),
  and its bucket index gives the bounded dirty-region lookup.
- **Edit → dirty-surface signal** — built: an edit records its footprint as a
  `TerrainDirty` region; the committed `TerrainSurfaceChange` sends that same
  region to overlapping visual and collider tiles, while the monolithic static
  collider rebuild and derived-map bake use their own source-keyed refresh rules.
  Error-driven visual detail auto-refines a sharp edit locally.
- **Freeform sculpt** (arbitrary per-vertex Δ, not parametric) — still deferred:
  a sparse raster of touched cells that is itself a `HeightSource`. It stays bounded, composable, and content-addressable; a
  *layer over* the base, never a replacement of it.

## Bounded rock scatter admission

Procedural rock placement and shared mesh selection remain owned by the terrain
layer. New and recycled rock bodies enter the ECS in stable batches of at most
8 per `Update`; render-only components are admitted in batches of at most 64.
Each body batch is committed in deterministic placement order while the current
simulation continues; rock admission adds no physics hold.
`TerrainScatterContent` records the admitted field fingerprint as soon as the
ordered queue is accepted. `TerrainLayersPending` remains until both body and
visual queues finish, then `TerrainLayersApplied` replaces it. Recomposition
compares the admitted fingerprint during loading as well as after completion;
unchanged content cannot cancel and hide a partially displayed field. A changed
field replaces the fingerprint when its new queue is accepted. Refresh and scene
teardown cancel queued work.

## What is built

- **The live analytic oracle.** `SurfaceOracle` (`oracle.rs`) is the raster base plus ordered analytic
  `HeightModifier`s, each with its own content key, kept as `DemHeightField`. The tile baker, the
  collider ring (through the `prepare_collider_heights` slope limit and quantize firewall), the
  derived-map bakes, the rock scatter, the `TerrainHeight` query and picking (`raycast_surface`) all
  sample it. Placement therefore hugs the drawn ground where no collider exists.
- **Craters and edits as modifiers.** `Craters` and `EditsLayer` are analytic, so rim crispness is
  bounded by tile tessellation, not by grid resolution. Craters of one scale overprint each other
  through min/max, and craters of separate scales add up, so small bowls survive inside large ones.
  The population follows a power law (2 to 60 m, exponent −1.8), with secondaries around large parents
  and a degradation from fresh paraboloid to flat dish (`bowl_power` 2 to 6). All of it is
  band-limited per consumer.
- **Error-driven CDLOD.** A persistent restricted cover uses `measure_node_geometry` once per node
  (`TerrainNodeGeometry`) for geometric error and height range. Selection measures the nearest 3D
  camera distance to a node lifted by that range, in the terrain-local f64 frame, and `pixel_error`
  sets the screen metric. Split and merge edits stay inside the tile budget of each view.
- **Streaming.** Bakes run off-thread, with a budget per frame and a limit in flight. The root
  fallback goes first, then the work with the largest screen-space benefit, weighted toward the
  camera heading. Each child starts on its parent's lattice and settles. `tile_cache` keeps tiles on
  disk, keyed on the oracle's `surface_key`.
- **Stream status.** `TerrainStreamStatus` drives the progress indicator. Its pending count includes
  meshes until `ShaderLookReady` confirms the shader and its images. While `pending > 0` it stays
  active even when `resident == wanted`, and shows preparation instead of a finished bar.
- **Material intent first.** A DEM prim keeps its `UsdShade`/`PbrLook` intent before its mesh exists,
  so the terrain crate never invents a material and late geometry does not arrive black.
- **Over-zoom.** `Overzoom` adds hashed craterlets (≤ 2 m) and fractal micro-relief, gated per
  consumer by `SurfaceOracle::detail_limited`. It is opt-in: only an authored
  `lunco:layer = "overzoom"` prim adds synthetic detail. It prepares the Poisson distribution once per
  density group in a query and stores no random state between queries.
- **Shadows.** Streamed tiles stay native directional-shadow casters and receivers; see
  [shadow ownership](terrain-layered-rendering.md#shadow-ownership).
- **The collider ring.** Physics tiles under and around each assembly, with authored `colliderDepth` and
  `colliderResolution` and `FIX_INTERNAL_EDGES`. A stale collider lives until its replacement lands on
  the same entity. Residency is checked after every physics step, so a burst of fixed steps cannot
  carry a body past its live tiles. A body needs tiles only while the surface is within its reach:
  50 m, plus one second of travel at its speed, plus the longest ray sensor mounted on it, measured
  from its lowest point to the proven top of the surface under its tiles. Flight above that neither
  bakes nor waits for tiles, and a script ray cast from there finds no terrain collider; use
  `TerrainHeight` or `TerrainRaycast` for ground far below. A surface without a height certificate
  keeps its tiles at any altitude. Tiles are ready before that: one tile further out, and 5 m plus
  0.2 to 1.2 s of travel higher, they are placed in the physics world. Each tile has its own moment
  in that second, because many colliders that enter together stop the simulation. It is always the
  same tick: placing is part of the step, and a missing bake holds the simulation there. Two tiles
  further out, and 10 m plus 4 s higher, their bakes start in the background. So a descent or a drive seldom waits. Gate: `collider_ring_out_of_reach`.
- **Rocks.** Rock colliders are spheres at 0.6 times the visual radius of their size bucket.
- **Placement and maps.** Tiles are anchored per `big_space` cell. `TerrainLayerStack` comes from the
  `lunco:layer` child prims and `TerrainGeoref` from `lunco:anchor:*`. Surface and normal maps are
  cached through `lunco-precompute`, keyed on the base heights and the modifier keys.

The bake (GeoTIFF decode, native crop, optional coarse preview, crater stamp, `HeightGrid`) is the pure
`lunco-terrain-bake` crate, without Bevy or Avian. Native runs it in an `AsyncComputeTaskPool` task. In
a browser that pool has no worker of its own, so the `dem_worker` Web Worker runs it over
`lunco-worker-transport` and sends a coarse preview before the full grid. Only the collider and the
Bevy mesh are made in `lunco-terrain-surface`.

Terrain reads composed USD through the canonical stage. `UsdDataExt` in `lunco-usd-terrain`
reads the raw authored layer for authoring only. Do not mix the two.

**Open:**

1. **Carve channel** — connect it to the baker and the colliders, with a triangle mesh on mouth
   tiles.
2. **Regeneration across networked peers** — a simulation-time barrier for the collider swap.
3. **Tiles shared between peers** — send the specification and its hash instead of baking on each
   peer. Physics and visual meshes keep independent identities and sampling contracts.
4. **Freeform sculpting** and **relief in Editor previews**, described above.

[Cesium-for-Omniverse]: https://github.com/CesiumGS/cesium-omniverse

## See also

- [`caching-and-precompute-strategy.md`](caching-and-precompute-strategy.md) — the
  `lunco-precompute` content-address substrate terrain tiles ride on.
- [`21-domain-usd.md`](21-domain-usd.md) — USD as the description plane; the
  canonical live-Stage source-of-truth model terrain projects from.
- [`efficiency-and-maintainability.md` § Substrate C](efficiency-and-maintainability.md#substrate-c--mobility-the-structurevolatility-classifier)
  — the mobility classifier behind the rovers that drive the collider ring.

## Sampled collision surface

`lunco-terrain-surface::collision` cooks every static DEM and streamed collider
ring tile through the same `terrain_collider` owner. The height oracle remains
the source of samples, quantization, tile boundaries, and rebasing. Parry's
`HeightField::to_trimesh` supplies its exact grid triangulation; the native
triangle mesh merges shared vertices and fixes internal-edge normals.

This collision representation supports translation and rotation sweeps for
Avian's nonlinear CCD, including offset compound colliders. Baking remains in
the existing worker pipeline, and completed ring batches enter in canonical
coordinate order. Invalid samples or failed cooks raise `terrain-collision-cook`
and hold the runtime before admitting an incomplete batch.

`lunco-physics::avian_backend_pose_is_valid` owns native pose admission:
positions must be finite and representable by Avian's spatial backend, and
rotations must satisfy Glam's existing unit-quaternion tolerance. The USD/Avian
bridge checks body, ancestor and target-frame transform rotations before spatial
composition; normalization cannot turn invalid authored input into admitted
state. Invalid rotations and failed bridge pose resolution raise
`avian-backend-pose-invalid` and hold physics before solver admission. Structural
frame disconnection retains its `physics-frame` diagnostic and hold. The production
`invalid_physics_rotation` scene exercises this boundary through a public Rhai
transform edit and requires the terminal fault without a process crash.
Hierarchy preflight shares the coordinate reader's
`MAX_SPATIAL_HIERARCHY_DEPTH` bound and reports cycles and excessive depth.
Admission and fixed preparation use the same frame diagnostic owner and
structural invalidation contract; a refused frame publishes its diagnostic and
hold at either boundary.
Collider-transform preparation checks rotations before composition and raises
`avian-collider-topology-invalid` for ancestry failures. A rejected preparation
leaves the collider transform unchanged and holds dynamics before integration.

Avian 0.8 owns native joint preparation, XPBD constraints, motors, passive
`JointDamping`, contact generation, contact solving, friction, and swept CCD.
The shared headless and graphical compositions install those native plugins.
Application integration owns authored SI conversion, validated admission,
BigSpace frame transport, ordered multi-body gear relations, and typed telemetry.
Contact provenance and impulses come from native `ContactGraph` pairs.
The `native_force_drives`, joint, differential, and continuous-contact production
scenes qualify behavior; compilation alone does not qualify physics.

World positions and authored/domain values retain f64. Avian's internal solver
state uses f32; its explicit conversion boundary and deferred precision work are
documented in [Data precision](../principles.md#data-precision).
