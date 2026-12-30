//! Port values of the mounted scene, named by prim path and port.
//!
//! Recordings and scene tests write them to a file (`--record-signals`).

use std::sync::Arc;

use bevy::prelude::*;
use lunco_port_core::ports::{PortDirection, PortRegistry};
use lunco_usd_bevy_stage::{UsdRead, UsdStageAsset, UsdStageProjectionPlan, is_descendant_or_self};
use openusd::sdf::{Path as SdfPath, Value};

use crate::prim_index::{MountedUsdScope, UsdPrimIndex};
use crate::{UsdPrimPath, UsdSceneAwaitingStage};

/// Picks the names most like a mistyped one, best first.
pub type SimilarNames = fn(&str, &[&str]) -> Vec<String>;

/// One port of one prim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordSignal {
    /// Full USD prim path.
    pub prim: String,
    /// Port name, as the Ports panel spells it.
    pub port: String,
}

impl RecordSignal {
    /// The port's value, `None` when it has not produced one yet; or why the
    /// mounted scene does not have it.
    pub fn read(&self, world: &World) -> Result<Option<f64>, String> {
        read_signal(world, self).map_err(|reason| format!("{self}: {reason}"))
    }
}

impl std::fmt::Display for RecordSignal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}.{}", self.prim, self.port)
    }
}

/// The ports a run writes to a file, in column order.
///
/// A recording holds it in the World that records and in the World that
/// simulates.
#[derive(Resource, Clone, Debug, PartialEq, Eq)]
pub struct RecordSignals(Vec<RecordSignal>);

impl RecordSignals {
    /// Parse `/World/Rover.speed,/World/Engine.thrust`. The prim path ends at
    /// the first `.`; a port name may hold more of them.
    pub fn parse(list: &str) -> Result<Self, String> {
        let mut signals: Vec<RecordSignal> = Vec::new();
        for part in list.split(',') {
            let part = part.trim();
            let signal = part
                .split_once('.')
                .filter(|(prim, port)| prim.len() > 1 && prim.starts_with('/') && !port.is_empty())
                .map(|(prim, port)| RecordSignal {
                    prim: prim.to_owned(),
                    port: port.to_owned(),
                })
                .ok_or_else(|| {
                    format!("`{part}` is not a prim path and a port, such as /World/Rover.speed")
                })?;
            if signals.contains(&signal) {
                return Err(format!("`{signal}` is given twice"));
            }
            signals.push(signal);
        }
        Ok(Self(signals))
    }

    /// The signals, in column order.
    pub fn iter(&self) -> std::slice::Iter<'_, RecordSignal> {
        self.0.iter()
    }

    /// One value per signal, `None` for a port that has not produced one yet;
    /// or the first signal the mounted scene does not have, with similar names.
    pub fn read(&self, world: &World, similar: SimilarNames) -> Result<Vec<Option<f64>>, String> {
        self.iter()
            .map(|signal| {
                signal
                    .read(world)
                    .map_err(|error| error + &hint(&live_names_like(world, signal, similar)))
            })
            .collect()
    }

    /// Compare the signals with the composed stage of the active scene, long
    /// before the scene is loaded. `None` while no stage is composed.
    ///
    /// `scripts_run` says whether a script of the scene can run before the
    /// signals are read. Such a script can add a prim or a port, so its scene
    /// refuses nothing here.
    pub fn check_stage(
        &self,
        world: &World,
        scripts_run: bool,
        similar: SimilarNames,
    ) -> Option<StageCheck> {
        let stage = composed_stage(world)?;
        Some(self.check_plan(&stage, scripts_run, similar))
    }

    fn check_plan(
        &self,
        stage: &UsdStageProjectionPlan,
        scripts_run: bool,
        similar: SimilarNames,
    ) -> StageCheck {
        let absent = self.iter().filter_map(|signal| {
            Some(format!(
                "{signal}: {}",
                stage_lacks(stage, signal, similar)?
            ))
        });
        if scripts_run && has_editing_program(stage) {
            StageCheck {
                refused: None,
                awaited: absent.collect(),
            }
        } else {
            StageCheck {
                refused: absent.reduce(|all, next| format!("{all}; {next}")),
                awaited: Vec::new(),
            }
        }
    }
}

/// What a composed stage says about the signals of a run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StageCheck {
    /// Every signal the scene cannot have, with similar names.
    pub refused: Option<String>,
    /// The signals the stage does not have and a script may still add.
    pub awaited: Vec<String>,
}

/// The composed stage of the active scene.
fn composed_stage(world: &World) -> Option<Arc<UsdStageProjectionPlan>> {
    let root = world
        .get_resource::<lunco_core::SceneMountState>()?
        .active_root()?;
    // A root that waits for its stage may still hold the asset it replaces.
    if world.get::<UsdSceneAwaitingStage>(root).is_some() {
        return None;
    }
    let stage = &world.get::<UsdPrimPath>(root)?.stage_handle;
    world
        .get_resource::<Assets<UsdStageAsset>>()?
        .get(stage)
        .map(|stage| stage.projection_plan.clone())
}

/// `; did you mean `a` or `b`?`, or nothing without a similar name.
fn hint(similar: &[String]) -> String {
    if similar.is_empty() {
        return String::new();
    }
    let names: Vec<String> = similar.iter().map(|name| format!("`{name}`")).collect();
    format!("; did you mean {}?", names.join(" or "))
}

/// The names like a signal that the scene does not have now.
fn live_names_like(world: &World, signal: &RecordSignal, similar: SimilarNames) -> Vec<String> {
    let Ok(entity) = scene_prim(world, &signal.prim) else {
        return composed_stage(world)
            .filter(|stage| !SdfPath::new(&signal.prim).is_ok_and(|prim| stage.has_prim(&prim)))
            .map(|stage| similar_prims(&stage, &signal.prim, similar))
            .unwrap_or_default();
    };
    let ports = world
        .get_resource::<PortRegistry>()
        .map(|registry| registry.entity_port_contracts(world, entity))
        .unwrap_or_default();
    let names: Vec<&str> = ports.iter().map(|(_, port)| port.name.as_str()).collect();
    similar(&signal.port, &names)
}

/// Why the scene of this stage cannot have the signal, unless a script adds
/// it. `None` when it has it, or when only the loaded scene can tell.
fn stage_lacks(
    stage: &UsdStageProjectionPlan,
    signal: &RecordSignal,
    similar: SimilarNames,
) -> Option<String> {
    let Some(prim) = SdfPath::new(&signal.prim)
        .ok()
        .filter(|prim| stage.has_prim(prim))
    else {
        let names = similar_prims(stage, &signal.prim, similar);
        return Some(format!("the scene has no such prim{}", hint(&names)));
    };
    let attributes = stage.attr_names(&prim);
    let mut ports: Vec<&str> = attributes
        .iter()
        .filter_map(|name| {
            name.strip_prefix("inputs:")
                .or_else(|| name.strip_prefix("outputs:"))
        })
        .collect();
    ports.extend(TRANSFORM_PORTS);
    if ports.contains(&signal.port.as_str()) || !has_only_authored_ports(stage, &prim) {
        return None;
    }
    let names = similar(&signal.port, &ports);
    Some(format!("the prim has no such port{}", hint(&names)))
}

/// The prims most like a path the stage does not have.
fn similar_prims(stage: &UsdStageProjectionPlan, path: &str, similar: SimilarNames) -> Vec<String> {
    let paths: Vec<String> = stage.prim_paths().iter().map(ToString::to_string).collect();
    let split = |path: &str| -> (String, String) {
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        (parent.to_owned(), name.to_owned())
    };
    // The first name of the path that does not exist, below a prim that does.
    let (mut parent, mut name) = split(path);
    while !parent.is_empty() && !paths.contains(&parent) {
        (parent, name) = split(&parent);
    }
    let below = path
        .get(parent.len() + 1 + name.len()..)
        .unwrap_or_default();
    let siblings: Vec<&str> = paths
        .iter()
        .filter_map(|path| path.rsplit_once('/'))
        .filter(|(of, _)| *of == parent)
        .map(|(_, name)| name)
        .collect();
    let mut found: Vec<String> = similar(&name, &siblings)
        .into_iter()
        .map(|sibling| {
            let prim = format!("{parent}/{sibling}");
            let whole = format!("{prim}{below}");
            if paths.contains(&whole) { whole } else { prim }
        })
        .collect();
    if found.is_empty() {
        // The right name in another place.
        let (_, leaf) = split(path);
        found = paths
            .iter()
            .filter(|path| path.rsplit_once('/').is_some_and(|(_, name)| name == leaf))
            .take(3)
            .cloned()
            .collect();
    }
    found
}

/// The ports every placed prim has.
const TRANSFORM_PORTS: [&str; 6] = [
    "translation_x",
    "translation_y",
    "translation_z",
    "scale_x",
    "scale_y",
    "scale_z",
];

/// Prim types that bring no ports of their own.
const TYPES_WITHOUT_PORTS: [&str; 9] = [
    "Xform", "Scope", "Mesh", "Cube", "Sphere", "Cylinder", "Cone", "Capsule", "Plane",
];

/// Applied schemas that bring no ports.
const SCHEMAS_WITHOUT_PORTS: [&str; 3] = ["MaterialBindingAPI", "GeomModelAPI", "CollectionAPI"];

/// Whether the ports of a prim are its authored ones and those of its
/// transform. A program, a body, a joint, a shader, or another prim that names
/// this one can give it ports that are known only when the scene is loaded.
fn has_only_authored_ports(stage: &UsdStageProjectionPlan, prim: &SdfPath) -> bool {
    let plain = stage
        .type_name(prim)
        .is_some_and(|name| TYPES_WITHOUT_PORTS.contains(&name.as_str()))
        && matches!(stage.bound_terminal(prim), Ok(None));
    let own_property = format!("{prim}.");
    plain
        && stage.prim_paths().iter().all(|other| {
            let attributes = stage.attr_names(other);
            let bare = !is_descendant_or_self(other, prim.as_str())
                || (stage.api_schemas(other).iter().all(|schema| {
                    SCHEMAS_WITHOUT_PORTS
                        .iter()
                        .any(|known| schema.split(':').next() == Some(*known))
                }) && !stage
                    .type_name(other)
                    .is_some_and(|name| name.starts_with("Physics") || name.starts_with("LunCo"))
                    && !attributes
                        .iter()
                        .any(|name| name.starts_with("lunco:") || name.starts_with("physics:")));
            bare && !stage
                .relationship_names(other)
                .unwrap_or_default()
                .iter()
                .any(|name| stage.rel_targets(other, name).contains(prim))
                && !attributes.iter().any(|name| {
                    stage
                        .connections(other, name)
                        .iter()
                        .any(|source| source.starts_with(&own_property))
                })
        })
}

/// Whether the scene has a program that can edit it: any but a Modelica model
/// and a program the runtime implements itself.
fn has_editing_program(stage: &UsdStageProjectionPlan) -> bool {
    stage
        .prim_paths_matching(&[], &["LunCoProgramAPI"])
        .iter()
        .any(
            |prim| match stage.text(prim, "info:implementationSource").as_deref() {
                Some("id") => false,
                Some("sourceAsset") => !matches!(
                    stage.attr_value(prim, "info:sourceAsset"),
                    Some(Value::AssetPath(path)) if path.as_str().ends_with(".mo")
                ),
                _ => true,
            },
        )
}

/// The live entity of a prim of the mounted scene.
pub fn scene_prim(world: &World, path: &str) -> Result<Entity, String> {
    let root = world
        .get_resource::<lunco_core::SceneMountState>()
        .and_then(|mount| mount.active_root())
        .ok_or("no scene is mounted")?;
    let scope = MountedUsdScope::from_source(world, root)?;
    world
        .get_resource::<UsdPrimIndex>()
        .ok_or("the USD prim index is not installed")?
        .unique_live_prim(world, scope.stage(), Some(scope.root()), path)?
        .ok_or_else(|| "the scene has no such prim".to_owned())
}

fn read_signal(world: &World, signal: &RecordSignal) -> Result<Option<f64>, String> {
    let entity = scene_prim(world, &signal.prim)?;
    let infos = world
        .get_resource::<PortRegistry>()
        .ok_or("the port registry is not installed")?
        .entity_port_infos_for_names(world, entity, std::slice::from_ref(&signal.port));
    // A joint has a commanded and a measured `angle`: the measured one is read.
    infos
        .iter()
        .find(|info| info.direction != PortDirection::In)
        .or_else(|| infos.first())
        .map(|info| info.value)
        .ok_or_else(|| "the prim has no such port".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_names_prims_and_ports() {
        let signals = RecordSignals::parse("/World/Rover.speed, /World/Plant.tank.level").unwrap();
        assert_eq!(
            signals.0,
            [
                RecordSignal {
                    prim: "/World/Rover".into(),
                    port: "speed".into(),
                },
                RecordSignal {
                    prim: "/World/Plant".into(),
                    port: "tank.level".into(),
                },
            ]
        );
        for bad in [
            "",
            "/World/Rover",
            "/World/Rover.",
            "Rover.speed",
            "/.speed",
            "/World/Rover.speed,",
            "/World/Rover.speed,/World/Rover.speed",
        ] {
            assert!(RecordSignals::parse(bad).is_err(), "{bad:?}");
        }
    }

    const STAGE: &str = r#"#usda 1.0
(
    defaultPrim = "World"
    metersPerUnit = 1
    upAxis = "Y"
)
def Xform "World"
{
    def Xform "Rover"
    {
        def Cube "Mast"
        {
            double inputs:tilt = 0
        }
    }
    def Scope "Tank" (
        prepend apiSchemas = ["LunCoProgramAPI"]
    )
    {
        uniform token info:implementationSource = "sourceAsset"
        uniform asset info:sourceAsset = @Tank.mo@
    }
    def Xform "Body" (
        prepend apiSchemas = ["PhysicsRigidBodyAPI"]
    )
    {
    }
    def Xform "Watched"
    {
    }
    def Scope "Watcher"
    {
        rel target = </World/Watched>
    }
}
"#;

    /// Names with the same first letter.
    fn same_letter(typed: &str, names: &[&str]) -> Vec<String> {
        names
            .iter()
            .filter(|name| name.chars().next() == typed.chars().next())
            .map(|name| (*name).to_owned())
            .collect()
    }

    fn check(source: &str, signals: &str, scripts_run: bool) -> StageCheck {
        let recipe = lunco_usd_compose::recipe::StageRecipe::from_source("signals.usda", source);
        let stage = UsdStageAsset::from_recipe(recipe).unwrap();
        RecordSignals::parse(signals).unwrap().check_plan(
            &stage.projection_plan,
            scripts_run,
            same_letter,
        )
    }

    #[test]
    fn the_stage_refuses_a_prim_it_does_not_have_and_names_similar_ones() {
        for (signal, message) in [
            (
                "/World/Rovr.speed",
                "/World/Rovr.speed: the scene has no such prim; did you mean `/World/Rover`?",
            ),
            (
                "/World/Rovr/Mast.tilt",
                "/World/Rovr/Mast.tilt: the scene has no such prim; did you mean `/World/Rover/Mast`?",
            ),
            (
                "/World/Mast.tilt",
                "/World/Mast.tilt: the scene has no such prim; did you mean `/World/Rover/Mast`?",
            ),
            (
                "/World/Zebra.speed",
                "/World/Zebra.speed: the scene has no such prim",
            ),
        ] {
            for scripts_run in [false, true] {
                let check = check(STAGE, signal, scripts_run);
                assert_eq!(check.refused.as_deref(), Some(message));
            }
        }
    }

    #[test]
    fn the_stage_refuses_a_port_that_a_plain_prim_cannot_have() {
        assert_eq!(
            check(STAGE, "/World/Rover/Mast.title", false)
                .refused
                .as_deref(),
            Some(
                "/World/Rover/Mast.title: the prim has no such port; did you mean `tilt` or `translation_x` or `translation_y` or `translation_z`?"
            )
        );
        for known in ["/World/Rover/Mast.tilt", "/World/Rover/Mast.scale_x"] {
            assert_eq!(check(STAGE, known, false), StageCheck::default());
        }
    }

    #[test]
    fn a_port_that_only_the_loaded_scene_knows_is_not_refused() {
        for later in [
            "/World/Tank.level",
            "/World/Body.speed",
            "/World/Watched.value",
            // A model below a prim can publish its variables there.
            "/World.level",
        ] {
            assert_eq!(check(STAGE, later, false), StageCheck::default(), "{later}");
        }
    }

    #[test]
    fn a_prim_that_a_script_may_add_is_awaited_while_scripts_run() {
        let scripted = STAGE.replace("Tank.mo", "tank.rhai");
        let signal = "/World/Rover_2.speed";
        let awaited = check(&scripted, signal, true);
        assert_eq!(awaited.refused, None);
        assert!(awaited.awaited[0].starts_with("/World/Rover_2.speed: "));
        assert!(check(&scripted, signal, false).refused.is_some());
    }
}
