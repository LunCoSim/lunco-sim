//! Regression test for the "world jumps around the camera in orbital view"
//! class (2026-07-10).
//!
//! big_space's high-precision propagation writes a ROOT's `GlobalTransform`
//! only when `Grid` and `BigSpace` live on the SAME entity, and writes a
//! cell-entity only when its direct parent is a `Grid`. The old shell split
//! them (`WorldRoot` = BigSpace only, `WorldGrid` = Grid only), so BOTH the
//! root's and the WorldGrid's GlobalTransforms were left to the plain-f32
//! bevy-compat pass, which writes IDENTITY forever — accidentally correct
//! while the floating origin's cell stayed (0,0,0), and wrong by the full
//! camera distance once the origin travels (orbital view). Every
//! Transform-only entity composing off them then renders in the wrong
//! convention and stands still while the world moves: "planets jump around".
//!
//! This test moves the floating origin far away and asserts the WorldGrid's
//! rendered pose tracks it (origin-relative), as big_space's contract
//! requires.

use bevy::prelude::*;
use big_space::plugin::BigSpaceMinimalPlugins;
use big_space::prelude::{CellCoord, Grid};
use lunco_spatial::world::RenderOriginController;
use lunco_spatial::{OriginAnchor, WorldGrid, WorldShellPlugin, ensure_world_root};

#[test]
fn world_grid_global_transform_tracks_traveling_origin() {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_plugins(BigSpaceMinimalPlugins)
        .add_plugins(WorldShellPlugin);

    // Frame 0: shell exists, origin anchor is at cell 0.
    app.update();

    let world_grid = {
        let mut q = app.world_mut().query_filtered::<Entity, With<WorldGrid>>();
        q.single(app.world()).unwrap()
    };

    // A "camera" far from the scene, in real cells of the WorldGrid — the
    // orbital-view shape. Write a distant cell directly so this test isolates
    // origin propagation from the already-covered `translation_to_grid`
    // decomposition.
    const CELLS: i64 = 100_000; // 2e8 m — Earth-ish range
    let camera = app
        .world_mut()
        .spawn((
            Transform::default(),
            GlobalTransform::default(),
            CellCoord::new(CELLS, 0, 0),
            ChildOf(world_grid),
        ))
        .id();

    // The camera does not own FloatingOrigin. The persistent origin anchor
    // follows its authoritative cell instead.
    let anchor = {
        let mut q = app
            .world_mut()
            .query_filtered::<Entity, With<OriginAnchor>>();
        q.single(app.world()).unwrap()
    };
    app.world_mut().entity_mut(anchor).insert((
        CellCoord::new(CELLS, 0, 0),
        RenderOriginController { camera, world_grid },
    ));

    app.update();
    app.update(); // second frame: past any command-flush / tagging latency

    let grid = {
        let mut q = app.world_mut().query::<&Grid>();
        q.get(app.world(), world_grid).unwrap().clone()
    };
    let expected = -grid.cell_to_float(&CellCoord::new(CELLS, 0, 0)).x; // origin-relative: grid origin is behind the camera

    let gt = {
        let mut q = app.world_mut().query::<&GlobalTransform>();
        *q.get(app.world(), world_grid).unwrap()
    };
    let x = gt.translation().x as f64;

    println!("WorldGrid GT.x = {x:.3e}, expected ≈ {expected:.3e}");
    assert!(
        (x - expected).abs() < 1.0,
        "WorldGrid's GlobalTransform must track the floating origin \
         (expected x ≈ {expected:.3e}, got {x:.3e}). If it is ~0, the root \
         grid's pose is being written by the f32 compat pass instead of \
         big_space — the 'world jumps around the camera' regression."
    );

    // The victim class: a Transform-only entity mounted directly on the
    // WorldGrid must ALSO render origin-relative.
    let prop = app
        .world_mut()
        .spawn((
            Transform::from_xyz(5.0, 0.0, 0.0),
            GlobalTransform::default(),
            ChildOf(world_grid),
        ))
        .id();
    app.update();
    app.update();
    let gt = {
        let mut q = app.world_mut().query::<&GlobalTransform>();
        *q.get(app.world(), prop).unwrap()
    };
    let x = gt.translation().x as f64;
    println!(
        "low-precision child GT.x = {x:.3e}, expected ≈ {:.3e}",
        expected + 5.0
    );
    // Tolerance is ULP-scale: GlobalTransform is f32, and at 2e8 magnitude one
    // ULP is 16 m — a 5 m local offset is below representable resolution. The
    // assertion guards the CONVENTION (origin-relative vs the compat pass's
    // absolute ~0), not sub-ULP arithmetic.
    assert!(
        (x - (expected + 5.0)).abs() < 64.0,
        "Transform-only children of the WorldGrid must inherit the \
         origin-relative pose (expected x ≈ {:.3e}, got {x:.3e})",
        expected + 5.0
    );
}

#[test]
fn ensure_world_root_root_owns_grid_and_bigspace() {
    // The structural contract itself: Grid and BigSpace on the same root.
    let mut world = World::new();
    let grid = ensure_world_root(&mut world);
    let root = world.get::<ChildOf>(grid).unwrap().parent();
    assert!(
        world.get::<Grid>(root).is_some(),
        "WorldRoot must carry a Grid: big_space's high-precision pass only \
         writes root/child-grid GlobalTransforms when the root is a real grid"
    );
    assert!(
        world.get::<big_space::prelude::BigSpace>(root).is_some(),
        "WorldRoot must carry BigSpace"
    );
    assert!(
        world.get::<Transform>(root).is_none(),
        "WorldRoot must NOT carry a Transform: big_space's canonical root \
         shape, and a root Transform re-arms the plain-f32 whole-tree \
         propagation race. Physics apps must register \
         BigSpacePhysicsBridgePlugin, whose rootless ColliderTransform \
         propagation replaces the avian pass that needed this Transform \
         (without the bridge, scale-carrying colliders collapse to unit \
         size — measured 2026-07-11)."
    );
}

/// The render origin is the anchor itself, not the centre of its cell. A camera
/// flying through cells then keeps the same render-space pose in every frame;
/// off by a cell offset, f32 rounding would shake everything close to it.
#[test]
fn render_origin_sits_on_the_anchor_inside_its_cell() {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_plugins(BigSpaceMinimalPlugins)
        .add_plugins(WorldShellPlugin);
    app.update();
    let mut grids = app.world_mut().query_filtered::<Entity, With<WorldGrid>>();
    let world_grid = grids.single(app.world()).unwrap();
    let mut anchors = app
        .world_mut()
        .query_filtered::<Entity, With<OriginAnchor>>();
    let anchor = anchors.single(app.world()).unwrap();
    let craft = app
        .world_mut()
        .spawn((
            Transform::default(),
            GlobalTransform::default(),
            CellCoord::default(),
            ChildOf(world_grid),
        ))
        .id();
    for (cell, at) in [(3_000_i64, 713.25_f32), (3_001, -902.5), (3_005, 88.0)] {
        app.world_mut().entity_mut(anchor).insert((
            CellCoord::new(cell, 0, 0),
            Transform::from_xyz(at, 40.0, -310.0),
            RenderOriginController {
                camera: craft,
                world_grid,
            },
        ));
        app.world_mut().entity_mut(craft).insert((
            CellCoord::new(cell, 0, 0),
            Transform::from_xyz(at + 2.0, 40.0, -310.0),
        ));
        app.update();
        let shown = app.world().get::<GlobalTransform>(craft).unwrap();
        assert_eq!(shown.translation(), Vec3::new(2.0, 0.0, 0.0));
    }
}
