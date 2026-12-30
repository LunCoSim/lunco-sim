# Open: regional terrain for the lunar sites

A site DEM of 1 to 2 km ends in an extrapolated collar. From altitude the site shows as a rectangle on the globe.
The engine can join a measured regional DEM to the site with `regionalDemSource`, `regionalBlendM` and
`regionalHeightOffsetM` on the `dem` layer
([asset processing](../architecture/asset-processing.md)). Two things are open.

## 1. No qualified regional dataset

| Site | Candidate | Why it is not ready |
|---|---|---|
| Apollo 15 | SLDEM2015, 512 ppd | north-south streaks are in the source samples; registration with the 2 m site DTM is not proven |
| Apollo 15 | LROC `NAC_DTM_APOLLO15_2`, 5 m | complete over 4 km only, so it needs an outer tier; registration is not proven |
| Nobile | LOLA south pole, 20 m | too coarse for the landing surface; needs a reproducible dataset entry |
| Nobile | LROC `NAC_DTM_NOBILE01`, 3 m | covers about 6 % of the 16 km window |
| Nobile | LOLA site products, 5 m | none covers the Griffin site |

Rules for the work:

- Keep the existing site grid. A new bake changes heights and so the physical contacts.
- Make the regional half extent a power-of-two multiple of the site's. Otherwise the collider lattice moves.
- Remove the 1,737.4 km reference radius from SLDEM2015 heights: the label's `OFFSET` adds it.
- State the lunar frame explicitly (`frame = "MOON_ME"`). Some prepared site files do not declare one.
- Do not fill large voids as if they were measured, and do not change heights to hide streaks.
- LROC WAC normalized reflectance is not intrinsic albedo. The site footprint stays visible in it from orbit.
- Check the footprint of a product, not its name. A site with a near name can end kilometres away.

## 2. The browser refuses regional terrain

On `wasm32` the build fails with "Regional terrain preparation requires a paired DEM worker on this platform"
(`crates/lunco-terrain-surface/src/terrain.rs`).

**Next step:** the DEM worker accepts both rasters in one request.

## Evidence required

For both Twins: matched orbital, descent and ground views across the boundary at several Sun angles; equal heights and
contacts inside the site; rejection of missing data and a wrong frame; load time, GPU cost and memory.
