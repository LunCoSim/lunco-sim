use avian3d::prelude::{Mass, RigidBody};
use bevy::prelude::{App, AssetApp, AssetPlugin, Assets, Image, Mesh, MinimalPlugins, Name};
use lunco_mobility::{Suspension, WheelRaycast};
use lunco_usd_avian::UsdAvianPlugin;
use lunco_usd_bevy_scene::UsdPrimPath;
use lunco_usd_bevy_stage::{
    UsdStageAsset,
    canonical::{CanonicalStage, CanonicalStages},
    compose::compose_file_to_stage,
};
use lunco_usd_sim::UsdSimPlugin;

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| {
        eprintln!("usage: usd_rover_inspection <usd-file-path>");
        std::process::exit(2);
    });
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_plugins(AssetPlugin::default());

    app.init_asset::<UsdStageAsset>();
    app.init_asset::<Mesh>();
    app.init_asset::<Image>();
    // The avian/sim extractors read the LIVE canonical stage; without
    // `UsdProjectionPlugin` this harness must provide the resource itself.
    app.init_non_send::<CanonicalStages>();

    app.add_plugins((UsdAvianPlugin, UsdSimPlugin));

    println!("\n--- Loading Rucheyok Rover Physics ---");

    // Compose from disk (synchronous, no async AssetServer) so the referenced
    // wheel / panel attributes the physics mapping reads are resolved, then
    // publish the composed stage as the live canonical stage.
    let stage = compose_file_to_stage(std::path::Path::new(&path))
        .unwrap_or_else(|error| panic!("Failed to compose {path}: {error}"));
    let stage_handle = {
        let mut stages = app.world_mut().resource_mut::<Assets<UsdStageAsset>>();
        stages.add(UsdStageAsset::from_composed_stage(&stage).expect("prepare composed asset"))
    };
    let cstage = CanonicalStage::from_stage(stage, path.to_string());
    app.world_mut()
        .get_non_send_mut::<CanonicalStages>()
        .expect("CanonicalStages resource")
        .insert(stage_handle.id(), cstage);

    // Spawn manually
    let entities = vec![
        ("Chassis", "/Rucheyok/Chassis"),
        ("Wheel_FL", "/Rucheyok/Wheel_FL"),
        ("Wheel_FR", "/Rucheyok/Wheel_FR"),
        ("Wheel_RL", "/Rucheyok/Wheel_RL"),
        ("Wheel_RR", "/Rucheyok/Wheel_RR"),
    ];

    let mut spawned = Vec::new();
    for (name, prim_path) in entities {
        let id = app
            .world_mut()
            .spawn((
                Name::new(name.to_string()),
                UsdPrimPath {
                    stage_handle: stage_handle.clone(),
                    path: prim_path.to_string(),
                },
            ))
            .id();
        spawned.push(id);
    }

    // Process mapping observers
    app.update();

    println!("\n--- Physical Mapping Report ---\n");

    for entity in spawned {
        let name = app.world().get::<Name>(entity).unwrap();
        let rb = app.world().get::<RigidBody>(entity);
        let wheel = app.world().get::<WheelRaycast>(entity);
        let susp = app.world().get::<Suspension>(entity);
        let mass = app.world().get::<Mass>(entity);

        let mut report = format!("Entity: {:<15}", name);

        if rb.is_some() {
            let m = mass.map(|m| m.0).unwrap_or(0.0);
            report.push_str(&format!(" | [Avian] RigidBody (Mass: {}kg)", m));
        }

        if let Some(w) = wheel {
            report.push_str(&format!(
                " | [Sim] WheelRaycast (Radius: {}m)",
                w.wheel_radius
            ));
        }

        if let Some(s) = susp {
            report.push_str(&format!(" | [Sim] Suspension (Spring K: {})", s.spring_k));
        }

        println!("{}", report);
    }

    println!("\n--- Inspection Complete ---");
}
