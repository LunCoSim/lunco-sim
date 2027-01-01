# Vehicle finishes

[vehicle_finishes.usda](vehicle_finishes.usda) is a palette of individually
referenceable USD materials. Each material owns its shader and surface
connection. Geometry belongs to the [component](../components/README.md#vehicle-detail-parts).

| Material under `/VehicleFinishes` | Use |
|---|---|
| `MachinedAlloy`, `SatinAluminium`, `Stainless` | Hub flanges and lens bezels, broad rails and panels, fasteners and yokes |
| `CarbonComposite`, `GraphiteLaminate` | Dark bearings and strut fittings, low-gloss backing sheets and treads |
| `CeramicWhite`, `OpticalGlass` | Dish faces and instrument housings, dark glossy lens windows |
| `BatteryCase`, `Insulation`, `ConnectorCollar`, `FeedPlating` | Pack enclosure, gaskets, connector rings and radio feed |
| `MliFoil` | Crinkled thermal blankets using [the foil shader](../shaders/mli_foil.wesl) |
| `SolarPanel` | Photovoltaic cells with integrated conductor coverage using [the array shader](../shaders/solar_panel.wesl): a sheet with UVs, divided into rows and columns |
| `SolarCells` | Cells of a fixed size in metres, on a flat sheet or round a hull, using [the cell shader](../shaders/solar_cells.wesl); no UVs needed |
| `WornPaint` | Paint, bare metal or cloth with mottling, grain and moon dust below a height, using [the worn finish](../shaders/worn_finish.wesl). Its inputs `panel_m` (sheets with seams and screws), `fold` with `folds_per_m` (foil, cloth, heaps) and `settled` (dust on top faces and the lowest metre) are 0 until you set them |
| `WovenTire` | Wire mesh of an airless tire that you see through, using [the woven shader](../shaders/woven_tire.wesl) |

## Bind a finish

1. Open the component with `OpenFile` and inspect the edit target. In its
   `Looks` scope add a `Material` using `ApplyUsdOps`. For example,
   `/HubCover/Looks/MachinedAlloy` references
   `lunco://materials/vehicle_finishes.usda` at `/VehicleFinishes/MachinedAlloy`.
2. Keep the mesh's other schemas when applying `MaterialBindingAPI`. Target
   the local material from `material:binding`. USD remaps the target when
   the host references the component. Leave `material:binding:physics` intact.
3. For a local change, override just the relevant input on the referenced
   shader. The foil shader is named `Surface` and the others are named
   `Shader`. For instance, `inputs:fingers_per_cell` controls the fine
   conductor pattern without changing electrical area or output.
4. Use `SaveDocument`, then query both the mesh relationship and its target
   on the assembled stage. Inspect the [gallery](../scenes/luncosim/vehicle_gallery.usda)
   from close up and at full vehicle scale.

The preview surfaces describe appearance. Optical glass is an opaque, dark
window finish. Conductivity, friction and heat transfer belong to the relevant
simulation components.
