# Native reads

Read this when a change reads transforms, visibility, purpose, materials, curves,
assets, relationships or composition facts. OpenUSD is `openusd` 0.8.0 through the
LunCoSim fork pinned in `Cargo.toml`, with `openusd-schemas` and `openusd-build`.

Common rule: use the fallible native query, keep its error, and let the owner report it.
Do not write a second decoder and do not choose a default for a failed read.

| Fact | Read with |
|---|---|
| Active prim | `UsdRead::is_active` |
| Visibility | `UsdRead::effective_visibility` |
| Purpose | `UsdRead::purpose` |
| Reset transform stack | `UsdRead::resets_xform_stack` |
| Animated transform | `UsdRead::transform_might_be_time_varying` |
| Has a reference or payload | `UsdRead::has_composition_arc` |
| Material of a prim | `resolve_bound_material` (`lunco-usd-bevy-stage/src/material_binding.rs`) |
| Producing shader | `UsdRead::bound_shader` |
| Asset path | `UsdRead::asset_identifier`; `asset` is raw authoring text |
| Curve tokens | `read_curve_token`, without your own default |
| Prims of a type | `CanonicalStages::paths_of_type` with stage and mount path |
| Reader before the live stage opens | `CanonicalStages::reader_for_composed_query` |
| Schema metadata | `SchemaMetadata`; `schema::native_registry` for stage construction |

## Transforms

- `UsdGeomXformable` owns evaluation: all operation types, inverse and reset stack. Do
  not decode a rotation or pick an unordered attribute as a pose.
- Derive the render transform and the `f64` geometry matrix from one native composition.
  Never derive geometry from the narrowed render transform. Keep the two conversion
  orders: rendering decomposes and narrows first; geometry converts the full matrix.
- Samples outside `xformOpOrder` do not animate a prim. `UsdAnimated` stays while any
  channel has samples; only `UsdAnimatedTransform` gives motion authority.
- Changing or removing the order keeps the entity and its geometry.
- `resetXformStack` may follow other operations; native USD then drops the earlier ones
  and the ancestors. The authored parent is kept and restored when reset retires.

## Visibility, purpose, material

- Initially invisible geometry stays prepared. A visibility edit refreshes only affected
  descendants. Runtime visibility is an override that is cleared when its script retires.
- Guide and proxy shapes collide; `render` shapes do not.
- A wheel may bind one centred `purpose = render` child while its proxy is hidden by
  `VisibilityAPI`. Axle roll is independent of that child's rest rotation.
- A material edit follows the prim's real shader producers and keeps the old binding
  while a replacement loads. A custom WESL look owns its own readiness, so look at real
  frames.
- A graph without a producing `Shader` is an error for projection and editing.
- Changing a standalone collision primitive's size updates the same collider and
  replaces the shared mesh. Compound-body and joint topology needs its graph owner.

## Curves, trims, properties

- Imported NURBS curves must supply knots; reject insufficient data. Only parametric
  lathes generate knots (`KnotVec::uniform_knot`).
- Trim controls are homogeneous `double3[]`. Keep them `f64` through evaluation, because
  narrowing can collapse a hole. One malformed curve invalidates the whole trim domain.
- Take relationship names from native enumeration, including empty ones, and keep
  attribute connections separate. Never infer a property's kind by trying to read a
  target.
- Collection membership queries are reused only within one immutable preparation.
- `QueryUsdPrim` serializes the native value: precision, integer kinds and empty arrays
  survive. Do not put a render reader such as `points3` there. Use `position:false` for
  metadata.
- Look up schema metadata by qualified declaration; do not scan the registry per prim.

## Assets

- A child layer's asset string resolves in its own layer. Time-sampled assets without the
  resolver's annotation are not admitted.
- Keep logical addresses literal, including `#`. The HTTP transport encodes them. Do not
  encode them earlier or decode an HTTP URL.
- Windows drive and UNC paths become `file:` at composition, and a foreign host rejects
  them.

See [payload and source admission](../../../docs/architecture/55-scene-addressing-and-roots.md#native-payload-and-source-admission).
