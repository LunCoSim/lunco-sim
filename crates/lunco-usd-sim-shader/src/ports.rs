//! Shader uniforms as connection targets — WESL-defined parameters driven from
//! USD `.connect` wires.
//!
//! A custom shader declares its parameters in WESL (`struct Material { … }`) and
//! a prim binds them in USD. Constants are authored inline
//! (`float inputs:glow = 0.2`); a value that must FOLLOW the simulation is
//! authored as a connection, exactly like every other port in the engine:
//!
//! ```usda
//! def Mesh "LegPX_Strut" (prepend apiSchemas = ["MaterialBindingAPI"])
//! {
//!     rel material:binding = </Looks/StrutMat>
//!     float inputs:glow.connect = </DescentLander/LegPX_Spring.outputs:force>
//! }
//! ```
//!
//! `rewire_usd_connections` already turns any `inputs:foo.connect` on any prim
//! entity into a `SimConnection` with no check on what kind of thing the target
//! is, and `propagate_connections` routes every write through the shared port
//! registry. This backend resolves driven parameters to their ordered authored
//! slots once; steady-state propagation does not normalize or compare names.
//!
//! The write lands in [`ShaderLook::live`], the intent field that sits OUTSIDE the
//! material sharing key, and `rebind_changed_shader_look` drains it to the GPU on
//! `Changed<ShaderLook>`. That keeps one home for the value: the material asset is
//! written by the one system that already owns that job, so a rebind can never
//! resurrect a stale uniform.
//!
//! ## Why the wire is authored on the GPRIM, and what that costs
//!
//! A `UsdShade` shader input is a property of the *material*, which is shared by
//! every prim bound to it. A driven value is the opposite — it is per-instance, and
//! four landing legs each report their own load. Authoring the connection on the
//! bound geometry is therefore where the meaning lives, and it makes the material
//! private (see `unshared` in `lunco-usd-sim-shader`) rather than leaking one
//! leg's glow onto its three siblings.
//!
//! **This is a LunCo-private convention, not standard USD — say so out loud.**
//! Attribute connections are a core Sdf feature, so `inputs:glow.connect` on a
//! `Mesh` is spec-LEGAL and round-trips through any USD tool. But `inputs:` is a
//! UsdShade convention, and since USD 20.11 connectability is gated by the
//! `UsdShadeConnectableAPIBehavior` plugin registry, which registers Shader,
//! NodeGraph and Material — never a Gprim. So `UsdShadeConnectableAPI(mesh)` is
//! false, Hydra's `HdMaterialNetwork` never walks this edge, and usdchecker's
//! shading validators skip it. The `material:binding` chain is portable; THIS WIRE
//! IS NOT. It is invisible to Omniverse, MaterialX (`<geompropvalue>`) and Blender,
//! and unvalidated — a typo'd name is caught by our own backend or not at all.
//!
//! The standard answer to "same material, varying per gprim" is
//! `primvars:` + a `UsdPrimvarReader` node in the material's network. It would
//! delete `unshared` and the private-material-per-prim cost outright, and it is the
//! convention `lunco-usd-sim-shader` already uses for `primvars:doNotCastShadows`. We do not
//! use it yet for one concrete reason: the binder resolves a SINGLE shader, not a
//! network (`read_shader_inputs` skips connected inputs and stops at the first hop),
//! so a `UsdPrimvarReader` has nothing to evaluate it, and per-instance primvars
//! would need a per-instance uniform path rather than today's per-material block.
//! That is a deliberate deferral with a known migration path — not an absence of a
//! standard. When the binder learns graphs, this should move to primvars.
//!
//! ## Ownership
//!
//! This render-free crate registers the backend unconditionally.
//! [`ShaderLook::driven`] comes from intersecting geometry connections with the
//! bound USD Shader prim's declared inputs. Typed values come from that same
//! authored interface. Reads and writes use [`ShaderLook::live`] in headless
//! and windowed hosts; only the downstream material binder requires a GPU.
//!
//! ## Naming
//!
//! Runtime names are the exact WESL keys published by `ListPorts`. USD material
//! authoring converts parameter spelling before constructing `ShaderLook`;
//! connection, command and hold identities all use the published runtime key.

use bevy::prelude::*;
use lunco_materials::dyn_params::ParamValue;
use lunco_materials::look::ShaderLook;
use lunco_port_core::ports::{
    PortBackend, PortDirection, PortMetadata, PortRegistry, PortTopologyRevision, PortTopologyState,
};

fn read_value(world: &World, entity: Entity, name: &str) -> Option<f64> {
    let look = world.get::<ShaderLook>(entity)?;
    read_look_slot(look, look.live().resolve_slot(name)?)
}

fn resolve_shader_input(look: &ShaderLook, name: &str) -> Option<u64> {
    if !look.driven().contains(name) {
        return None;
    }
    look.live().resolve_slot(name)
}

fn read_shader_slot(world: &World, entity: Entity, slot: u64) -> Option<f64> {
    let look = world.get::<ShaderLook>(entity)?;
    read_look_slot(look, slot)
}

/// Live samples override authored values. Missing values and vectors have no
/// scalar reading; integer values reach the f64 port ABI without f32 narrowing.
fn read_look_slot(look: &ShaderLook, slot: u64) -> Option<f64> {
    let (name, live) = look.live().get_slot_entry(slot)?;
    let value = live.as_ref().or_else(|| look.values().get(name))?;
    match *value {
        ParamValue::F32(value) => Some(f64::from(value)),
        ParamValue::I32(value) => Some(f64::from(value)),
        ParamValue::U32(value) => Some(f64::from(value)),
        _ => None,
    }
}

fn write_shader_slot(world: &mut World, entity: Entity, slot: u64, value: f64) {
    let shader_value_f32 = value as f32;
    assert!(
        shader_value_f32.is_finite(),
        "validated shader scalar must fit f32"
    );
    let mut look = world
        .get_mut::<ShaderLook>(entity)
        .expect("prepared shader input retains its ShaderLook");
    let current_live = *look
        .live()
        .get_slot(slot)
        .expect("prepared shader input slot remains live through commit");
    let live_value = ParamValue::F32(shader_value_f32);
    if current_live == Some(live_value) {
        return;
    }
    look.set_live_slot(slot, live_value)
        .expect("prepared shader input slot remains live through commit");
}

/// Shader parameters are **inputs**: a uniform is something the world writes into,
/// never a source another prim reads. Exposing them as readable inputs (and not as
/// outputs) is what keeps `read_output_port` from resolving a material parameter as
/// a connection SOURCE and silently forming a feedback wire.
pub const SHADER_PARAM_BACKEND: PortBackend = PortBackend {
    list_entities: |world, out| {
        out.extend(
            world
                .query_filtered::<Entity, With<ShaderLook>>()
                .iter(world),
        );
    },
    topology_key: |world, entity| {
        let Some(look) = world.get::<ShaderLook>(entity) else {
            return 0;
        };
        shader_topology_key(look)
    },
    declare_ports: |world, entity, out| {
        if !out.accepts_direction(PortDirection::In) {
            return;
        }
        let Some(look) = world.get::<ShaderLook>(entity) else {
            return;
        };
        if let Some(name) = out.requested_name() {
            let driven = look.driven().contains(name);
            if driven || look.values().contains_key(name) {
                let slot = if driven {
                    look.live().resolve_slot(name)
                } else {
                    None
                };
                out.declare(name, PortDirection::In, slot);
            }
            return;
        }
        // Inspection publishes canonical names. Only driven, explicitly typed
        // f32 parameters are writable; other authored values remain readable.
        let mut names: std::collections::BTreeSet<&String> = look.driven().iter().collect();
        names.extend(look.values().keys());
        for name in names {
            out.declare(name, PortDirection::In, resolve_shader_input(look, name));
        }
    },
    metadata: |world, entity, _name, direction, slot| {
        // Only a live driven declaration supplies a slot. The registry retains
        // the same immutable World borrow through metadata admission.
        let authored_scalar = slot.and_then(|slot| {
            let look = world.get::<ShaderLook>(entity)?;
            let (name, live) = look.live().get_slot_entry(slot)?;
            look.values().get(name).copied().or(*live)
        });
        let writable = matches!(authored_scalar, Some(ParamValue::F32(_)));
        PortMetadata::scalar(
            direction,
            None,
            Some(-(f32::MAX as f64)),
            Some(f32::MAX as f64),
            "shader parameter",
            "material owner",
            writable,
            None,
        )
    },
    read_output: |_, _, _| None,
    read_input: read_value,
    initial_expression: None,

    read_slot: None,
    read_input_slot: Some(read_shader_slot),
    write_slot: Some(write_shader_slot),
};

fn shader_topology_key(look: &ShaderLook) -> u64 {
    look.port_topology_key()
}

/// Detect an in-place change to the shader parameter surface. The key is cached
/// by authored-shape setters and reads the live-slot layout identity, so changing
/// samples does not walk or hash parameter names.
fn check_shader_port_structure(
    changed: Query<(Entity, &ShaderLook), Changed<ShaderLook>>,
    mut state: ResMut<PortTopologyState>,
    mut revision: ResMut<PortTopologyRevision>,
) {
    for (entity, look) in &changed {
        if state.changed::<ShaderLook>(entity, shader_topology_key(look)) {
            revision.bump();
        }
    }
}

/// Register the shader-parameter backend.
///
/// Registration order is resolution precedence, and plugin order is not a contract —
/// `LuncoRenderPlugin` is added before `CoSimPlugin`, so this backend sits ahead of
/// the simulation ones. That is safe because it claims a name only when
/// [`ShaderLook::driven`] names it: a prim's simulation wires are never in that set,
/// so there is nothing for it to shadow.
pub fn build(app: &mut App) {
    app.init_resource::<PortRegistry>()
        .init_resource::<lunco_port_core::ports::PortTopologyRevision>()
        .init_resource::<lunco_port_core::ports::PortTopologyState>()
        .add_observer(lunco_port_core::ports::bump_port_topology_on_add::<ShaderLook>)
        .add_observer(lunco_port_core::ports::bump_port_topology_on_remove::<ShaderLook>)
        .add_systems(PostUpdate, check_shader_port_structure)
        .world_mut()
        .resource_mut::<PortRegistry>()
        .register(SHADER_PARAM_BACKEND);
}

/// The live values a [`ShaderLook`] received through its ports, as a
/// presentation World holds them. The presentation World resolves the
/// look from USD itself; [`ShaderLivePresentationPlugin`] writes these values
/// onto it whenever either side changes.
#[derive(Component, Clone, Default, PartialEq)]
pub struct MirroredShaderLive(Vec<(String, ParamValue)>);

impl MirroredShaderLive {
    /// The live values of a simulation look.
    pub fn of(look: &ShaderLook, _: EntityRef) -> Self {
        Self(
            look.live_values()
                .map(|(name, value)| (name.to_owned(), value))
                .collect(),
        )
    }

    /// Install `live` on a presentation entity, or drop it when `None`.
    pub fn apply(entity: &mut EntityWorldMut, live: Option<Self>) {
        match live {
            Some(live) => {
                entity.insert(live);
            }
            None => {
                entity.remove::<Self>();
            }
        }
    }
}

/// Puts the simulation's live looks and [`MirroredShaderLive`] values onto the
/// looks a presentation World resolved from USD.
pub struct ShaderLivePresentationPlugin;

impl Plugin for ShaderLivePresentationPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            (
                crate::live_look::apply_live_looks,
                apply_mirrored_shader_live,
            )
                .chain()
                .after(lunco_usd_sim_core::UsdSimSet::ProjectionPrepare),
        );
    }
}

fn apply_mirrored_shader_live(
    mut looks: Query<
        (&MirroredShaderLive, &mut ShaderLook),
        Or<(Changed<MirroredShaderLive>, Changed<ShaderLook>)>,
    >,
) {
    for (live, mut look) in &mut looks {
        for (name, value) in &live.0 {
            if look.live_value(name) != Some(*value) {
                look.set_live(name, *value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Measure live validation and commit through the actual shader backend.
    #[test]
    #[ignore = "manual shader input transaction measurement"]
    fn shader_input_transaction_benchmark() {
        use lunco_port_core::ports::{InputWriteBuffer, PortWriteError};

        let mut app = app();
        let registry = app.world().resource::<PortRegistry>().clone();
        let names = (0..32).map(|i| format!("signal_{i}")).collect::<Vec<_>>();
        let mut entities = Vec::new();
        for _ in 0..48 {
            let entity = app
                .world_mut()
                .spawn(
                    ShaderLook::default()
                        .with_values(
                            names
                                .iter()
                                .cloned()
                                .map(|name| (name, ParamValue::F32(0.0)))
                                .collect(),
                        )
                        .with_driven(names.iter().cloned().collect())
                        .unshared(),
                )
                .id();
            entities.push(entity);
        }
        app.update();
        let mut targets = Vec::new();
        for entity in entities {
            for name in &names {
                targets.push((
                    entity,
                    registry.resolve_input(app.world(), entity, name).unwrap(),
                ));
            }
        }
        let mut buffer = InputWriteBuffer::default();
        for changing in [false, true] {
            let started = std::time::Instant::now();
            for step in 0..256 {
                let value = if changing { f64::from(step % 2) } else { 0.5 };
                registry
                    .input_transaction(app.world_mut(), &mut buffer, |transaction| {
                        for (entity, locator) in &targets {
                            transaction.stage_resolved(*entity, locator, value)?;
                        }
                        Ok::<_, PortWriteError>(())
                    })
                    .unwrap();
            }
            let elapsed = started.elapsed();
            let expected = if changing { 1.0 } else { 0.5 };
            for (entity, locator) in &targets {
                assert_eq!(
                    registry.read_resolved(app.world(), *entity, locator),
                    Some(expected)
                );
            }
            println!(
                "SHADER_INPUT_TRANSACTION changing={changing} writes={} elapsed_ns={}",
                targets.len() * 256,
                elapsed.as_nanos()
            );
        }
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        build(&mut app);
        app
    }

    /// A look as the USD pass authors it for a prim driving `name`.
    fn driving(name: &str) -> ShaderLook {
        ShaderLook::default()
            .with_values([(name.to_string(), ParamValue::F32(0.0))].into())
            .with_driven([name.to_string()].into_iter().collect())
            .unshared()
    }

    #[test]
    fn scalar_reads_preserve_integer_precision_in_named_and_slot_paths() {
        let mut app = app();
        let reg = app.world().resource::<PortRegistry>().clone();
        for (authored, expected) in [
            (ParamValue::I32(16_777_217), 16_777_217.0),
            (ParamValue::I32(i32::MIN), f64::from(i32::MIN)),
            (ParamValue::U32(u32::MAX), f64::from(u32::MAX)),
        ] {
            let e = app
                .world_mut()
                .spawn(
                    ShaderLook::default()
                        .with_values([("sample_count".to_owned(), authored)].into())
                        .with_driven(["sample_count".to_owned()].into()),
                )
                .id();
            assert_eq!(
                reg.read_input_port(app.world(), e, "sample_count"),
                Some(expected)
            );
            let slot = reg
                .resolve_input_read(app.world(), e, "sample_count")
                .unwrap();
            assert_eq!(reg.read_resolved(app.world(), e, &slot), Some(expected));
            assert!(
                reg.write_port(app.world_mut(), e, "sample_count", 1.0)
                    .is_err()
            );
        }
    }

    #[test]
    fn untyped_driven_input_has_no_fabricated_value_or_writable_type() {
        let mut app = app();
        let e = app
            .world_mut()
            .spawn(ShaderLook::default().with_driven(["load_frac".to_owned()].into()))
            .id();
        let reg = app.world().resource::<PortRegistry>().clone();
        assert_eq!(reg.read_input_port(app.world(), e, "load_frac"), None);
        assert!(
            reg.write_port(app.world_mut(), e, "load_frac", 0.5)
                .is_err()
        );
        assert!(!app.world().get::<ShaderLook>(e).unwrap().has_live_values());
    }

    /// A value arriving through the ordinary port graph lands on the published
    /// WESL parameter, through the same owner used without a renderer.
    #[test]
    fn a_port_write_drives_the_declared_uniform() {
        let mut app = app();
        let e = app.world_mut().spawn(driving("load_frac")).id();

        let reg = app.world().resource::<PortRegistry>().clone();
        assert!(reg.write_port(app.world_mut(), e, "load_frac", 0.5).is_ok());

        let look = app.world().get::<ShaderLook>(e).unwrap();
        assert_eq!(look.live_value("load_frac"), Some(ParamValue::F32(0.5)));
        // It reads back as an INPUT...
        assert_eq!(reg.read_input_port(app.world(), e, "load_frac"), Some(0.5));
        // ...and never as an output. A material parameter resolving as a connection
        // SOURCE would let a wire feed back from the renderer into the simulation.
        assert_eq!(reg.read_output_port(app.world(), e, "load_frac"), None);
    }

    #[test]
    fn authored_float_contract_can_replace_a_differently_typed_live_override() {
        let mut app = app();
        let entity = app.world_mut().spawn(driving("load_frac")).id();
        let registry = app.world().resource::<PortRegistry>().clone();
        let locator = registry
            .resolve_input(app.world(), entity, "load_frac")
            .unwrap();
        app.world_mut()
            .get_mut::<ShaderLook>(entity)
            .unwrap()
            .set_live("load_frac", ParamValue::I32(7));
        registry
            .write_resolved(app.world_mut(), entity, &locator, 0.5)
            .unwrap();
        assert_eq!(
            app.world()
                .get::<ShaderLook>(entity)
                .unwrap()
                .live_value("load_frac"),
            Some(ParamValue::F32(0.5))
        );
    }

    #[test]
    fn resolved_shader_slot_preserves_topology_and_change_detection() {
        let mut app = app();
        let e = app.world_mut().spawn(driving("load_frac")).id();
        app.update();
        let topology_revision = app.world().resource::<PortTopologyRevision>().0;
        let reg = app.world().resource::<PortRegistry>().clone();
        let slot = reg
            .resolve_input(app.world(), e, "load_frac")
            .expect("the authored driven field resolves at wiring time");

        assert!(reg.write_resolved(app.world_mut(), e, &slot, 0.5).is_ok());
        assert_eq!(reg.read_resolved(app.world(), e, &slot), Some(0.5));
        app.update();
        assert_eq!(
            app.world().resource::<PortTopologyRevision>().0,
            topology_revision,
            "a live sample must not rescan/rebuild the shader port topology"
        );
        app.world_mut().clear_trackers();
        assert!(reg.write_resolved(app.world_mut(), e, &slot, 0.5).is_ok());
        assert!(
            !app.world()
                .entity(e)
                .get_ref::<ShaderLook>()
                .unwrap()
                .is_changed(),
            "an unchanged slot write must not schedule a shader rebind"
        );
        assert!(reg.write_resolved(app.world_mut(), e, &slot, 0.75).is_ok());
        assert_eq!(reg.read_resolved(app.world(), e, &slot), Some(0.75));
    }

    /// A prim with no shader is not this backend's business. Returning an error is what
    /// lets the next backend claim the name and, failing that, what makes
    /// `propagate_connections` report the wire as dangling instead of eating it.
    #[test]
    fn an_entity_without_a_shader_look_is_refused() {
        let mut app = app();
        let e = app.world_mut().spawn_empty().id();
        let reg = app.world().resource::<PortRegistry>().clone();
        assert!(
            reg.write_port(app.world_mut(), e, "load_frac", 0.5)
                .is_err()
        );
    }

    /// `inputs:` is the engine's spelling for every port, and a landing leg carries
    /// its Modelica wires on the same prim that binds a material. Only names the USD
    /// pass resolved as shader drives may be claimed here — this backend registers
    /// ahead of the simulation ones, so claiming a name it does not own would
    /// swallow that write and report nothing.
    #[test]
    fn a_simulation_port_sharing_the_prim_is_not_claimed() {
        let mut app = app();
        let e = app.world_mut().spawn(driving("load_frac")).id();
        let reg = app.world().resource::<PortRegistry>().clone();
        assert!(
            reg.write_port(app.world_mut(), e, "altitude", 12.0)
                .is_err()
        );
        assert!(!app.world().get::<ShaderLook>(e).unwrap().has_live_values());
    }

    /// Holding a value must not mark `ShaderLook` changed: `rebind_changed_shader_look`
    /// re-packs a 256-byte uniform block per change, so a constant wire would cost a
    /// GPU upload every tick for the lifetime of the scene.
    #[test]
    fn rewriting_the_same_value_does_not_dirty_the_look() {
        let mut app = app();
        let e = app.world_mut().spawn(driving("glow")).id();
        let reg = app.world().resource::<PortRegistry>().clone();

        assert!(reg.write_port(app.world_mut(), e, "glow", 0.25).is_ok());
        app.world_mut().clear_trackers();

        assert!(reg.write_port(app.world_mut(), e, "glow", 0.25).is_ok());
        assert!(
            !app.world()
                .entity(e)
                .get_ref::<ShaderLook>()
                .unwrap()
                .is_changed()
        );

        assert!(reg.write_port(app.world_mut(), e, "glow", 0.75).is_ok());
        assert!(
            app.world()
                .entity(e)
                .get_ref::<ShaderLook>()
                .unwrap()
                .is_changed()
        );
    }
}
