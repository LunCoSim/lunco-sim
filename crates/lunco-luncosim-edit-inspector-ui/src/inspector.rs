//! The Inspector's sections and the edits they make.
//!
//! [`inspector_rows`] describes the selection as [`Rows`], which
//! `assets/ui/property_panel.html` shows. Reads go through [`PanelCtx`] and, for
//! query-derived data such as the camera or joint, the change-driven
//! [`InspectorView`]. Every edit is a typed event, applied by an observer below or
//! by the command's own owner.

use bevy::prelude::*;
use lunco_command_contracts::OpId;
use lunco_control_core::{EguiFocus, IntentState, UserIntent};
use lunco_core::EditIntent;
use lunco_doc::Document;
use lunco_embodiment_core::roles::{Embodiment, LocalEmbodiment};
use lunco_modelica_runtime::SetModelicaParameter;
use lunco_ui::property_panel::{Limits, Rows};
use lunco_workbench_core::PanelCtx;
// Appearance INTENT. The Material (PBR) section edits this component, not the
// material asset — see `material_pbr_section`.
use lunco_luncosim_edit_inspector_core::{InspectorView, JointReadout};
use lunco_materials::{ParamValue, ShaderLook};
use lunco_render::PbrLook;
use lunco_scene_command_contracts::{DeleteEntity, MoveEntity};

use lunco_physics::joint::JOINT_ANGLE_PORT;

use lunco_scene_selection::SelectedEntities;
// Doc resolution + material-binding walk: headless-safe, shared verbatim with the
// command layer (which is why they don't live in this panel — see `doc_resolve`).
use lunco_scene_authoring::doc_resolve::{
    resolve_doc_for_entity, resolve_shader_parameter_usd_target,
};
use lunco_usd_bevy_scene::UsdPrimPath;
use lunco_usd_core::commands::ApplyUsdOp;
use lunco_usd_core::commands::{
    ApplyUsdOps, AttachComponent, CommitUsdProposal, CreateUsdProposal, DetachComponent,
    ReviewUsdProposal, UsdProposalReviewAction,
};
use lunco_usd_core::edit_session::{UsdEditScope, UsdProposalId, UsdProposalState};
use lunco_usd_document::document::{LayerId, UsdOp};

fn report_inspector_error(world: &mut World, message: impl Into<String>) {
    let message = lunco_assets_core::asset_path::display_source_text(
        &message.into(),
        world.get_resource::<lunco_assets_core::TwinRoots>(),
    );
    warn!("[inspector] {message}");
    world.trigger(lunco_telemetry_core::TelemetryEvent {
        name: "inspector-edit-failed".to_string(),
        source: 0,
        severity: lunco_telemetry_core::Severity::Error,
        data: lunco_telemetry_core::TelemetryValue::String(message),
        timestamp: 0.0,
        sim_secs: 0.0,
        sim_tick: 0,
    });
}

/// Apply live shader values. The shader owner structural check observes
/// the changed component after this mutation and advances the shared topology
/// generation only when the declared parameter surface changes.
fn apply_shader_parameter_edits(world: &mut World, entity: Entity, edits: &[(String, ParamValue)]) {
    if let Some(mut look) = world.get_mut::<ShaderLook>(entity) {
        for (name, value) in edits {
            look.set_value(name, *value);
        }
    }
}

#[derive(Event, Clone, Copy, Debug)]
pub(crate) enum InspectorComponentEdit {
    Anchor {
        entity: Entity,
        value: lunco_celestial::GeodeticAnchor,
    },
    Orbit {
        entity: Entity,
        value: lunco_celestial::KeplerOrbit,
    },
}

#[derive(Event, Clone, Debug)]
pub(crate) struct ProjectionEditRequested {
    entity: Entity,
    projection: Projection,
    fov: f32,
    near: f32,
    far: f32,
}

#[derive(Event, Clone, Debug)]
pub(crate) struct UsdAttributeEditRequested {
    entity: Entity,
    name: String,
    type_name: String,
    value: String,
}

#[derive(Event, Clone, Debug)]
pub(crate) struct UsdAttributeBatchEditRequested {
    entity: Entity,
    edits: Vec<(String, String, String)>,
}

#[derive(Event, Clone, Debug)]
pub(crate) struct UsdVariantEditRequested {
    entity: Entity,
    prim_path: String,
    set: String,
    variant: String,
}

#[derive(Event, Clone, Debug)]
pub(crate) struct MountSnapRequested {
    entity: Entity,
    part: String,
    joint: String,
    placement: [f64; 3],
    rotate: [f64; 3],
}

#[derive(Event, Clone, Debug)]
pub(crate) struct MountDetachRequested {
    entity: Entity,
    component_path: String,
    joint_path: String,
    socket_path: Option<String>,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Event, Clone, Debug)]
pub(crate) struct AttachAtSocketRequested {
    entity: Entity,
    host_path: String,
    socket_path: String,
    name: String,
    joint_name: String,
    asset: String,
    accepts: String,
    joint: lunco_usd_core::attach::AttachJoint,
    socket_frame: Transform,
}

#[derive(Event, Clone, Debug)]
pub(crate) struct ShaderSwapRequested {
    target: InspectorAppearanceTarget,
    path: String,
}

#[derive(Event, Clone, Debug)]
pub(crate) struct ShaderCreateRequested {
    target: InspectorAppearanceTarget,
    name: String,
    template: String,
}

#[derive(Event, Clone, Debug)]
pub(crate) struct ShaderImportRequested {
    target: InspectorAppearanceTarget,
    source: String,
}

#[derive(Event, Clone, Debug)]
pub(crate) struct ShaderParametersRequested {
    target: InspectorAppearanceTarget,
    edits: Vec<(String, ParamValue)>,
}

#[derive(Event, Clone, Debug)]
pub(crate) struct PbrMaterialRequested {
    target: InspectorAppearanceTarget,
    parts: Vec<Entity>,
    edits: Vec<(&'static str, String)>,
}

/// Author celestial placement edits. The live re-projection of the edited prim
/// updates the simulation's `GeodeticAnchor`/`KeplerOrbit`; the inspector does
/// not write those components.
pub(crate) fn on_inspector_component_edit(
    trigger: On<InspectorComponentEdit>,
    mut commands: Commands,
) {
    match *trigger.event() {
        InspectorComponentEdit::Anchor { entity, value } => {
            commands.queue(move |world: &mut World| {
                for (name, value) in [
                    ("lunco:anchor:lat", format!("{}", value.geodetic.lat_deg)),
                    ("lunco:anchor:lon", format!("{}", value.geodetic.lon_deg)),
                    (
                        "lunco:anchor:height",
                        format!("{}", value.geodetic.height_m),
                    ),
                ] {
                    apply_usd_attribute_change(world, entity, name, "double", value);
                }
                apply_usd_attribute_change(
                    world,
                    entity,
                    "lunco:anchor:body",
                    "int",
                    format!("{}", value.body),
                );
            });
        }
        InspectorComponentEdit::Orbit { entity, value } => {
            commands.queue(move |world: &mut World| {
                for (name, value) in [
                    (
                        "lunco:orbit:semiMajorAxisM",
                        format!("{}", value.elements.semi_major_axis_m),
                    ),
                    (
                        "lunco:orbit:eccentricity",
                        format!("{}", value.elements.eccentricity),
                    ),
                    (
                        "lunco:orbit:inclinationDeg",
                        format!("{}", value.elements.inclination_deg),
                    ),
                    (
                        "lunco:orbit:raanDeg",
                        format!("{}", value.elements.raan_deg),
                    ),
                    (
                        "lunco:orbit:argPeriapsisDeg",
                        format!("{}", value.elements.arg_periapsis_deg),
                    ),
                    (
                        "lunco:orbit:meanAnomalyDeg",
                        format!("{}", value.elements.mean_anomaly_deg),
                    ),
                ] {
                    apply_usd_attribute_change(world, entity, name, "double", value);
                }
            });
        }
    }
}

pub(crate) fn on_projection_edit_requested(
    trigger: On<ProjectionEditRequested>,
    mut commands: Commands,
) {
    let request = trigger.event().clone();
    commands.queue(move |world: &mut World| {
        if let Some(mut current) = world.get_mut::<Projection>(request.entity) {
            *current = request.projection;
        }
        if world.get::<UsdPrimPath>(request.entity).is_some() {
            const VERTICAL_APERTURE_MM: f32 = 15.2908;
            let focal_length = VERTICAL_APERTURE_MM / (2.0 * (request.fov * 0.5).tan());
            apply_usd_attribute_change(
                world,
                request.entity,
                "focalLength",
                "float",
                format!("{focal_length}"),
            );
            apply_usd_attribute_change(
                world,
                request.entity,
                "clippingRange",
                "float2",
                format!("({}, {})", request.near, request.far),
            );
        }
    });
}

pub(crate) fn on_usd_attribute_edit_requested(
    trigger: On<UsdAttributeEditRequested>,
    mut commands: Commands,
) {
    let request = trigger.event().clone();
    commands.queue(move |world: &mut World| {
        apply_usd_attribute_change(
            world,
            request.entity,
            &request.name,
            &request.type_name,
            request.value,
        );
    });
}

pub(crate) fn on_usd_attribute_batch_edit_requested(
    trigger: On<UsdAttributeBatchEditRequested>,
    mut commands: Commands,
) {
    let request = trigger.event().clone();
    commands.queue(move |world: &mut World| {
        apply_usd_attribute_batch_change(world, request.entity, request.edits);
    });
}

pub(crate) fn on_usd_variant_edit_requested(
    trigger: On<UsdVariantEditRequested>,
    mut commands: Commands,
) {
    let request = trigger.event().clone();
    commands.queue(move |world: &mut World| {
        apply_usd_variant_selection(
            world,
            request.entity,
            request.prim_path,
            request.set,
            request.variant,
        );
    });
}

pub(crate) fn on_mount_snap_requested(trigger: On<MountSnapRequested>, mut commands: Commands) {
    let request = trigger.event().clone();
    commands.queue(move |world: &mut World| {
        let Some(doc) = resolve_doc_for_entity(world, request.entity) else {
            report_inspector_error(world, "Selected mount host is not document-backed");
            return;
        };
        let Some(edit_target) =
            mount_attachment_edit_target(world, doc, &request.part, &request.joint)
        else {
            report_inspector_error(
                world,
                format!(
                    "Mount attachment {} and {} are not authored in one editable layer",
                    request.part, request.joint
                ),
            );
            return;
        };
        let label = format!("Snap mount {}", request.part);
        let ops = lunco_usd_core::attach::realign_component_ops(
            edit_target,
            request.part,
            request.joint,
            request.placement,
            request.rotate,
        );
        world.trigger(ApplyUsdOps {
            doc_id: doc,
            parent_gen: None,
            label,
            ops,
        });
    });
}

pub(crate) fn on_mount_detach_requested(trigger: On<MountDetachRequested>, mut commands: Commands) {
    let request = trigger.event().clone();
    commands.queue(move |world: &mut World| {
        let Some(doc) = resolve_doc_for_entity(world, request.entity) else {
            report_inspector_error(world, "Selected mount host is not document-backed");
            return;
        };
        let Some(edit_target) =
            mount_attachment_edit_target(world, doc, &request.component_path, &request.joint_path)
        else {
            report_inspector_error(
                world,
                format!(
                    "Mount attachment {} and {} are not authored in one editable layer",
                    request.component_path, request.joint_path
                ),
            );
            return;
        };
        world.trigger(DetachComponent {
            doc_id: doc,
            spec: lunco_usd_core::attach::DetachSpec {
                edit_target,
                component_path: request.component_path,
                joint_path: request.joint_path,
                socket_path: request.socket_path,
            },
        });
    });
}

/// Choose the layer that owns an attachment's topology. Mount actions are
/// authored into the same layer as the component and its exact joint; they do
/// not guess from a prim name or blindly write the document root. Runtime
/// attachments are preferred because that overlay is the active authoring
/// opinion for generated component assemblies.
fn mount_attachment_edit_target(
    world: &World,
    doc: lunco_doc::DocumentId,
    component_path: &str,
    joint_path: &str,
) -> Option<LayerId> {
    let registry = world
        .resource::<lunco_doc_bevy::DocumentRegistry<lunco_usd_document::document::UsdDocument>>();
    let document = registry.host(doc)?.document();
    let paths = [
        openusd::sdf::Path::new(component_path).ok()?,
        openusd::sdf::Path::new(joint_path).ok()?,
    ];
    [LayerId::runtime(), LayerId::root()]
        .into_iter()
        .find(|layer| {
            let data = if layer.is_runtime() {
                document.runtime_data()
            } else {
                document.data()
            };
            paths.iter().all(|path| data.spec(path).is_some())
        })
}

/// Resolve the explicit authoring lease for a preview entity. Native USD
/// panels must write to the layer selected by the preview, not to a process
/// default layer inferred from the entity or the document registry.
fn preview_authoring_context(
    world: &mut World,
    entity: Entity,
) -> Option<(lunco_doc::DocumentId, LayerId, u64)> {
    world
        .resource::<lunco_usd_viewport_core::UsdViewportState>()
        .sessions()
        .filter(|session| session.projection_ready())
        .find_map(|session| {
            let root = session.scene_root();
            if entity == root {
                return Some((
                    session.doc(),
                    session.edit_target().clone(),
                    session.projected_generation(),
                ));
            }
            let mut current = entity;
            while let Some(parent) = world.get::<ChildOf>(current) {
                current = parent.parent();
                if current == root {
                    return Some((
                        session.doc(),
                        session.edit_target().clone(),
                        session.projected_generation(),
                    ));
                }
            }
            None
        })
}

/// All USD Inspector writes use the preview's explicit layer and generation.
/// Entities in the live simulation retain their document-owned root layer
/// contract; they are not mistaken for preview entities.
fn authoring_context(
    world: &mut World,
    entity: Entity,
) -> Option<(lunco_doc::DocumentId, LayerId, u64)> {
    if lunco_usd_bevy_scene::is_preview_only_entity(world, entity) {
        preview_authoring_context(world, entity)
    } else {
        let doc = resolve_doc_for_entity(world, entity)?;
        let registry = world.get_resource::<lunco_doc_bevy::DocumentRegistry<lunco_usd_document::document::UsdDocument>>()?;
        Some((doc, LayerId::root(), registry.host(doc)?.generation()))
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn on_attach_at_socket_requested(
    trigger: On<AttachAtSocketRequested>,
    mut commands: Commands,
) {
    let request = trigger.event().clone();
    commands.queue(move |world: &mut World| {
        attach_component_at_socket(
            world,
            request.entity,
            request.host_path,
            request.socket_path,
            request.name,
            request.joint_name,
            request.asset,
            request.accepts,
            request.joint,
            request.socket_frame,
        );
    });
}

pub(crate) fn on_shader_swap_requested(trigger: On<ShaderSwapRequested>, mut commands: Commands) {
    let request = trigger.event().clone();
    commands.queue(move |world: &mut World| {
        swap_shader_on_entity(world, request.target, &request.path);
    });
}

pub(crate) fn on_shader_create_requested(
    trigger: On<ShaderCreateRequested>,
    mut commands: Commands,
) {
    let request = trigger.event().clone();
    commands.queue(move |world: &mut World| {
        create_and_apply(world, request.target, &request.name, &request.template);
    });
}

pub(crate) fn on_shader_import_requested(
    trigger: On<ShaderImportRequested>,
    mut commands: Commands,
) {
    let request = trigger.event().clone();
    commands.queue(move |world: &mut World| {
        import_and_apply(world, request.target, &request.source);
    });
}

pub(crate) fn on_shader_parameters_requested(
    trigger: On<ShaderParametersRequested>,
    mut commands: Commands,
) {
    let request = trigger.event().clone();
    commands.queue(move |world: &mut World| match request.target {
        InspectorAppearanceTarget::Live(entity) => {
            if world.get::<ShaderLook>(entity).is_none() {
                report_inspector_error(world, "Selected shader is no longer available");
                return;
            }
            apply_shader_parameter_edits(world, entity, &request.edits);
        }
        InspectorAppearanceTarget::Usd { part, lease } => {
            let Some(prim) = validated_preview_prim(world, part, &lease) else {
                return;
            };
            let mut ops = Vec::new();
            for (name, value) in &request.edits {
                match resolve_shader_parameter_usd_target(world, &prim, name, value) {
                    Ok(input) => ops.push(UsdOp::SetAttribute {
                        edit_target: lease.edit_target.clone(),
                        path: input.shader_path,
                        name: input.attribute_name,
                        type_name: input.type_name,
                        value: input.literal,
                    }),
                    Err(error) => {
                        report_inspector_error(world, error);
                        return;
                    }
                }
            }
            world.trigger(ApplyUsdOps {
                doc_id: lease.doc,
                parent_gen: Some(lease.generation),
                label: "Edit USD shader parameters".into(),
                ops,
            });
        }
    });
}

pub(crate) fn on_pbr_material_requested(trigger: On<PbrMaterialRequested>, mut commands: Commands) {
    let request = trigger.event().clone();
    commands.queue(move |world: &mut World| {
        use lunco_scene_authoring::properties::{appearance_ops, edited_pbr_look};
        match request.target {
            InspectorAppearanceTarget::Live(_) => {
                let looks = request
                    .parts
                    .iter()
                    .map(|&part| {
                        edited_pbr_look(
                            world,
                            part,
                            request
                                .edits
                                .iter()
                                .map(|(key, value)| (*key, value.as_str())),
                        )
                        .map(|look| (part, look))
                    })
                    .collect::<Result<Vec<_>, _>>();
                match looks {
                    Ok(looks) => {
                        for (part, look) in looks {
                            world.entity_mut(part).insert(look);
                        }
                    }
                    Err(error) => report_inspector_error(world, error),
                }
            }
            InspectorAppearanceTarget::Usd { part, lease } => {
                let Some(prim) = validated_preview_prim(world, part, &lease) else {
                    return;
                };
                let keys = request
                    .edits
                    .iter()
                    .map(|(key, _)| *key)
                    .collect::<Vec<_>>();
                let ops = edited_pbr_look(
                    world,
                    part,
                    request
                        .edits
                        .iter()
                        .map(|(key, value)| (*key, value.as_str())),
                )
                .and_then(|look| {
                    appearance_ops(world, &prim, lease.edit_target.clone(), &keys, &look)
                });
                match ops {
                    Ok(ops) => world.trigger(ApplyUsdOps {
                        doc_id: lease.doc,
                        parent_gen: Some(lease.generation),
                        label: "Edit USD material".into(),
                        ops,
                    }),
                    Err(error) => report_inspector_error(world, error),
                }
            }
        }
    });
}

// ─────────────────────────────────────────────────────────────────────
// View-model (WP-8) — query-derived inspector state.
// ─────────────────────────────────────────────────────────────────────

/// Delete the selected entity through the same typed command as the Inspector
/// button. The shortcut comes from `UserIntent::DeleteSelection`, so it remains
/// rebindable and never fires while an egui field or cursor tool owns input.
pub fn delete_selected_on_intent(
    delete: DeleteSelectionIntent,
    cursor_mode: lunco_interaction_core::CursorModeActive,
    selected: Res<SelectedEntities>,
    parents: Query<&ChildOf>,
    previews: Query<(), With<lunco_usd_bevy_scene::UsdPreviewOnly>>,
    mut commands: Commands,
) {
    if !delete.just_pressed() || cursor_mode.any() {
        return;
    }
    if let Some(target) = selected.primary()
        && !lunco_usd_bevy_scene::is_preview_only(target, &parents, &previews)
    {
        commands.trigger(DeleteEntity {
            target,
            intent: EditIntent::Interactive,
        });
    }
}

/// Rebindable deletion input for the scene editor's selection command.
///
/// This editor policy belongs beside the selection consumer. The generic
/// control package owns the semantic intent and focus gate, while the avatar
/// package owns the role markers used to find the local input source.
#[derive(bevy::ecs::system::SystemParam)]
pub struct DeleteSelectionIntent<'w, 's> {
    avatars: Query<'w, 's, &'static IntentState, (With<Embodiment>, With<LocalEmbodiment>)>,
    egui_focus: Res<'w, EguiFocus>,
    retained_ui: Option<Res<'w, lunco_control_core::RetainedUiKeyboard>>,
}

impl DeleteSelectionIntent<'_, '_> {
    /// True on the frame the user requested deletion.
    pub fn just_pressed(&self) -> bool {
        !lunco_control_core::keyboard_input_captured(
            Some(&*self.egui_focus),
            self.retained_ui.as_deref(),
        ) && self
            .avatars
            .iter()
            .any(|intent| intent.just_pressed(&UserIntent::DeleteSelection))
    }
}

/// The explicit authoring lease for one entity in the focused USD preview.
///
/// Preview entities are a render projection, not live simulation bodies. Their
/// local `Transform` is already in the canonical metres/Y-up frame produced by
/// `lunco-usd-bevy`, so the Inspector can author it with the document's existing
/// transform operations without inventing a preview ECS setter or asking the
/// live physics command to resolve an identity it does not own.
#[derive(Clone, Debug)]
struct PreviewPrimContext {
    preview: lunco_usd_viewport_core::UsdPreviewId,
    doc: lunco_doc::DocumentId,
    edit_target: LayerId,
    generation: u64,
    path: String,
}

fn inspector_preview_root(ctx: &PanelCtx, entity: Entity) -> Option<Entity> {
    std::iter::successors(Some(entity), |entity| {
        ctx.get::<ChildOf>(*entity).map(ChildOf::parent)
    })
    .find(|ancestor| {
        ctx.get::<lunco_usd_bevy_scene::UsdPreviewOnly>(*ancestor)
            .is_some()
    })
}

fn focused_preview_prim_context(ctx: &PanelCtx, entity: Entity) -> Option<PreviewPrimContext> {
    let prim = ctx.get::<UsdPrimPath>(entity)?;
    let viewport = ctx.resource::<lunco_usd_viewport_core::UsdViewportState>()?;
    let session = viewport.focused_session()?;
    if !session.projection_ready() {
        return None;
    }
    if prim.stage_handle.id() != session.stage_handle()?.id() || prim.path.is_empty() {
        return None;
    }

    // Stage handles are not sufficient identity: one stage can be projected
    // into the live scene and several isolated preview leases. Confirm the
    // entity belongs to this exact preview root through the authoritative
    // hierarchy before exposing its document target to the Inspector.
    if inspector_preview_root(ctx, entity) != Some(session.scene_root()) {
        return None;
    }

    Some(PreviewPrimContext {
        preview: session.id(),
        doc: session.doc(),
        edit_target: session.edit_target().clone(),
        generation: session.projected_generation(),
        path: prim.path.clone(),
    })
}

/// The Inspector's rows for the current selection.
pub(crate) fn inspector_rows(parts: &mut EditablePartsCache, rows: &mut Rows, ctx: &mut PanelCtx) {
    usd_editor_session_context(rows, ctx);

    let Some(entity) = ctx.resource::<SelectedEntities>().and_then(|s| s.primary()) else {
        rows.heading("No entity selected");
        rows.note(
            "Click an entity in the viewport or the Entity List; Shift extends and Ctrl removes.",
        );
        return;
    };

    let name = ctx.get::<Name>(entity).map(|name| name.as_str().to_owned());
    let semantic_name = lunco_core::entity_display_name(
        ctx.get::<Name>(entity),
        ctx.get::<lunco_core::markers::Callsign>(entity),
        ctx.get::<lunco_core::CatalogEntryId>(entity),
    );
    let display_name = ctx
        .resource::<InspectorView>()
        .and_then(|view| view.selected_display_name.clone())
        .unwrap_or(semantic_name);
    if !display_name.is_empty() {
        rows.heading(&display_name);
    }
    if let Some(path) = name.filter(|path| path.starts_with('/')) {
        rows.value("path", "USD path", path);
    }
    if let Some(id) = ctx
        .resource::<lunco_api::registry::ApiEntityRegistry>()
        .and_then(|registry| registry.api_id_for(entity))
    {
        rows.value("api", "API entity", id.get().to_string());
    }

    if let Some(projection) = ctx.get::<Projection>(entity).cloned() {
        camera_projection_section(rows, entity, projection);
    }
    comms_orbit_section(rows, ctx, entity);
    // Attributes that author a `customData {min,max,unit}` UI hint.
    usd_parameters_section(rows, ctx, entity);
    // Which configuration this prim composes with: a rover's drivetrain, a
    // scenario scene's terrain site.
    usd_variants_section(rows, ctx, entity);
    // Snap an attached part onto the socket it declares (doc 48 §3.1).
    mount_section(rows, ctx, entity);
    // Authored USD Physics joint facts are distinct from the live joint setpoint
    // below.
    crate::usd_joint::authored_joint_section(rows, ctx, entity);
    crate::usd_animation::authored_animation_section(rows, ctx, entity);

    // A USD preview has no live entity identity or physics body. Its transform
    // is edited in the document; only live simulation entities use MoveEntity.
    if let Some(preview) = focused_preview_prim_context(ctx, entity) {
        usd_preview_transform_section(rows, ctx, entity, preview);
    } else if inspector_preview_root(ctx, entity).is_none()
        && ctx.get::<Transform>(entity).is_some()
    {
        live_position_section(rows, ctx, entity);
    }
    physics_section(rows, ctx, entity);
    appearance_sections(parts, rows, ctx, entity);
    modelica_parameters_section(rows, ctx, entity);
    if let Some(joint) = ctx.resource::<InspectorView>().and_then(|view| view.joint)
        && rows.section("joint", "Joint", true)
    {
        joint_control_rows(rows, joint);
    }

    if !rows.section("remove", "Remove", true) {
        return;
    }
    if inspector_preview_root(ctx, entity).is_some() {
        if let Some(lease) = focused_preview_prim_context(ctx, entity) {
            rows.action("deactivate", "Deactivate prim in USD", move |ctx| {
                ctx.trigger(ApplyUsdOps {
                    doc_id: lease.doc,
                    parent_gen: Some(lease.generation),
                    label: "Deactivate prim in USD".into(),
                    ops: vec![UsdOp::SetActive {
                        edit_target: lease.edit_target.clone(),
                        path: lease.path.clone(),
                        active: false,
                    }],
                });
            });
        }
    } else {
        let delete = |intent: EditIntent| {
            move |ctx: &mut PanelCtx| {
                ctx.trigger(DeleteEntity {
                    target: entity,
                    intent,
                })
            }
        };
        rows.action(
            "live",
            "Remove from live scene (Del)",
            delete(EditIntent::Interactive),
        );
        if ctx.get::<UsdPrimPath>(entity).is_some() {
            rows.action(
                "usd",
                "Delete from mounted USD",
                delete(EditIntent::Persistent),
            );
        }
    }
}

/// The shortest decimal that names the same `f32`, as an `f64`.
fn exact(value: f32) -> f64 {
    value.to_string().parse().unwrap_or(f64::from(value))
}

/// Show the document lease that owns the focused Editor projection.
///
/// The Inspector is shared with the live simulation, so the document context
/// comes before any selected-entity fields. It is a read-only projection of the
/// viewport, document registry and proposal review state.
fn usd_editor_session_context(rows: &mut Rows, ctx: &PanelCtx) {
    let Some(session) = ctx
        .resource::<lunco_usd_viewport_core::UsdViewportState>()
        .and_then(|viewport| viewport.focused_session())
    else {
        return;
    };
    if !rows.section("document", "Document diagnostics", false) {
        return;
    }
    let doc = session.doc();
    rows.value("preview", "Preview", session.id().0.to_string());
    rows.value("document", "Document", doc.to_string());
    rows.value("target", "Edit target", session.edit_target().as_str());
    if session.projection_ready() {
        let generation = session.projected_generation().to_string();
        rows.value("projected", "Projected generation", generation);
    } else {
        rows.note("USD projection pending");
    }
    let host = ctx
        .resource::<lunco_doc_bevy::DocumentRegistry<lunco_usd_document::document::UsdDocument>>()
        .and_then(|registry| registry.host(doc));
    if let Some(host) = host {
        let document = host.document();
        rows.value(
            "generation",
            "Document generation",
            document.generation().to_string(),
        );
        rows.value(
            "base",
            "Base revision",
            document.base_revision().to_string(),
        );
        let state = if document.is_dirty() {
            "modified"
        } else {
            "saved"
        };
        rows.value("state", "State", state);
    } else {
        rows.problem("document is not open");
    }
    let mut none = true;
    if let Some(sessions) = ctx.resource::<lunco_usd_core::edit_session::UsdEditSessions>() {
        for proposal in sessions.for_document(doc) {
            let proposal = proposal.summary();
            none = false;
            rows.note(format!(
                "proposal #{} · {} · {} · {} op(s)",
                proposal.id.0,
                proposal.scope.as_str(),
                proposal.state.as_str(),
                proposal.operation_count
            ));
        }
    }
    if none {
        rows.note("proposal: none");
    }
}

/// Edit the selected preview prim's canonical local transform. One gesture is one
/// `ApplyUsdOps` change set; the document projector is the only source that
/// updates the preview.
fn usd_preview_transform_section(
    rows: &mut Rows,
    ctx: &PanelCtx,
    entity: Entity,
    preview: PreviewPrimContext,
) {
    if !rows.section("transform", "USD transform", true) {
        return;
    }
    let matrix = with_preview_pose(ctx, entity, |reader, time_code| {
        lunco_usd_bevy_stage::local_pose_matrix(reader, &preview.path, time_code)
            .map_err(|error| error.to_string())
    });
    let matrix = match matrix {
        Some(Ok(matrix)) => matrix,
        Some(Err(error)) => return rows.problem(error),
        None => return rows.note("Preparing USD transform"),
    };
    let (scale, rotation, translation) = matrix.to_scale_rotation_translation();
    rows.note("Local · canonical metres · Euler XYZ degrees · scale unitless");
    let author = |channel: PoseChannel, current: [f64; 3], shown: [f64; 3]| {
        let preview = preview.clone();
        move |ctx: &mut PanelCtx, edited: &[f64]| {
            let value = edited_axes(current, shown, edited);
            author_preview_pose(ctx, entity, &preview, channel, value.into());
        }
    };
    let (translation, scale) = (translation.to_array(), scale.to_array());
    let rotation = lunco_usd_document::document::usd_rotate_xyz_degrees(rotation);
    // Angles are derived from the matrix; its last digits are noise.
    let shown_rotation = rounded(rotation, 1e9);
    rows.vector(
        "translate",
        "Position",
        &translation,
        "X Y Z",
        Limits::free(0.1).unit("m"),
        author(PoseChannel::Translation, translation, translation),
    );
    rows.vector(
        "rotate",
        "Rotation",
        &shown_rotation,
        "X Y Z",
        Limits::free(0.5).unit("°"),
        author(PoseChannel::Rotation, rotation, shown_rotation),
    );
    rows.vector(
        "scale",
        "Scale",
        &scale,
        "X Y Z",
        Limits::free(0.01),
        author(PoseChannel::Scale, scale, scale),
    );
}

/// `values` rounded for reading, at `per_unit` steps in one unit.
fn rounded(values: [f64; 3], per_unit: f64) -> [f64; 3] {
    values.map(|value| (value * per_unit).round() / per_unit)
}

/// The axes the user changed, and the exact current value of the others.
fn edited_axes(current: [f64; 3], shown: [f64; 3], edited: &[f64]) -> [f64; 3] {
    std::array::from_fn(|axis| {
        if edited[axis] == shown[axis] {
            current[axis]
        } else {
            edited[axis]
        }
    })
}

#[derive(Clone, Copy)]
enum PoseChannel {
    Translation,
    Rotation,
    Scale,
}

/// Read the composed stage of a preview prim at the time its pose is shown.
/// `None` while the stage is still loading.
fn with_preview_pose<T>(
    ctx: &PanelCtx,
    entity: Entity,
    read: impl FnOnce(&lunco_usd_bevy_stage::UsdReadSource<'_>, f64) -> T,
) -> Option<T> {
    let prim = ctx.get::<UsdPrimPath>(entity)?;
    let stages = ctx.non_send::<lunco_usd_bevy_stage::canonical::CanonicalStages>()?;
    let asset = ctx
        .resource::<Assets<lunco_usd_bevy_stage::UsdStageAsset>>()?
        .get(prim.stage_handle.id())?;
    let (reader, _) = stages.reader_for_composed_query(
        prim.stage_handle.id(),
        asset,
        lunco_usd_bevy_stage::canonical::ComposedReadRequirement::Native,
    );
    let time_code = ctx
        .get::<lunco_usd_bevy_scene::UsdAnimated>(entity)
        .map_or(0.0, |animation| animation.pose_time_code);
    Some(read(&reader, time_code))
}

fn author_preview_pose(
    ctx: &mut PanelCtx,
    entity: Entity,
    preview: &PreviewPrimContext,
    channel: PoseChannel,
    value: bevy::math::DVec3,
) {
    let ops = with_preview_pose(ctx, entity, |reader, time_code| {
        lunco_scene_authoring::local_pose::local_pose_ops(
            reader,
            &preview.edit_target,
            &preview.path,
            time_code,
            matches!(channel, PoseChannel::Translation).then_some(value),
            matches!(channel, PoseChannel::Rotation)
                .then(|| lunco_usd_document::document::usd_rotate_xyz_quaternion(value.to_array())),
            matches!(channel, PoseChannel::Scale).then_some(value),
        )
    })
    .unwrap_or_else(|| Err("The USD stage is not loaded".into()));
    match ops {
        Ok(ops) => ctx.trigger(ApplyUsdOps {
            doc_id: preview.doc,
            parent_gen: Some(preview.generation),
            label: "Edit USD transform".to_string(),
            ops,
        }),
        Err(message) => ctx.trigger(lunco_core::RuntimeError {
            name: "usd-pose-edit-rejected".into(),
            message,
        }),
    }
}

/// Edit the live camera projection. `Projection` is the shared camera contract:
/// USD import, the free-flight camera and the render binder all use it.
fn camera_projection_section(rows: &mut Rows, entity: Entity, projection: Projection) {
    let Projection::Perspective(perspective) = projection else {
        return;
    };
    if !rows.section("camera", "Camera Projection", true) {
        return;
    }
    let (fov, near, far) = (perspective.fov, perspective.near, perspective.far);
    let request = move |ctx: &mut PanelCtx, fov: f32, near: f32, far: f32| {
        let mut perspective = perspective.clone();
        perspective.fov = fov;
        perspective.near = near;
        perspective.far = far.max(near + 0.001);
        ctx.trigger(ProjectionEditRequested {
            entity,
            fov,
            near,
            far: perspective.far,
            projection: Projection::Perspective(perspective),
        });
    };
    rows.number(
        "fov",
        "Vertical FOV",
        exact(fov.to_degrees()),
        Limits::range(1.0, 179.0).unit("°"),
        {
            let request = request.clone();
            move |ctx, value| request(ctx, (value as f32).to_radians(), near, far)
        },
    );
    rows.number(
        "near",
        "Near",
        exact(near),
        Limits::free(0.01).within(Some(0.001), None).unit("m"),
        {
            let request = request.clone();
            move |ctx, value| request(ctx, fov, value as f32, far)
        },
    );
    rows.number(
        "far",
        "Far",
        exact(far),
        Limits::free(100.0).within(Some(0.002), None).unit("m"),
        move |ctx, value| request(ctx, fov, near, value as f32),
    );
}

/// Grid-absolute translation of `entity`, the frame `MoveEntity` takes.
///
/// `PanelCtx` exposes one-component-at-a-time reads rather than Bevy queries,
/// so this gathers the component facts and delegates coordinate interpretation
/// to `lunco-spatial`. A cell without its parent Grid remains an explicit error.
fn grid_absolute_of(
    ctx: &PanelCtx,
    entity: Entity,
) -> Result<bevy::math::DVec3, lunco_spatial::coords::CoordinateError> {
    let transform = ctx
        .get::<Transform>(entity)
        .ok_or(lunco_spatial::coords::CoordinateError::MissingSpatial { entity })?;
    let parent = ctx.get::<ChildOf>(entity).map(ChildOf::parent);
    let grid = parent.and_then(|parent| ctx.get::<big_space::prelude::Grid>(parent));
    let cell = ctx.get::<big_space::prelude::CellCoord>(entity);
    lunco_spatial::coords::grid_absolute_from_components(entity, parent, cell, transform, grid)
        .map(|position| position.0)
}

/// The position in the frame the gizmo authors and `MoveEntity` expects. A raw
/// `Transform.translation` is only the remainder inside a grid cell.
fn live_position_section(rows: &mut Rows, ctx: &PanelCtx, entity: Entity) {
    if !rows.section("position", "Live position", true) {
        return;
    }
    let position = match grid_absolute_of(ctx, entity) {
        Ok(position) => position,
        Err(error) => return rows.note(format!("Position unavailable: {error}")),
    };
    // A tenth of a millimetre is enough to read. An axis the user leaves alone
    // keeps the position the object has when the edit arrives.
    let shown = rounded(position.to_array(), 1e4);
    rows.vector(
        "xyz",
        "Position",
        &shown,
        "X Y Z",
        Limits::free(0.1).unit("m"),
        move |ctx, edited| {
            let translation = match grid_absolute_of(ctx, entity) {
                Ok(position) => edited_axes(position.to_array(), shown, edited),
                Err(error) => return report_move_failure(ctx, error.to_string()),
            };
            let Some(gid) = ctx.get::<lunco_core::GlobalEntityId>(entity).copied() else {
                return report_move_failure(
                    ctx,
                    "The selected object has no stable entity identity and cannot be moved".into(),
                );
            };
            ctx.trigger(MoveEntity {
                intent: EditIntent::Interactive,
                entity_id: gid.get(),
                translation,
            });
        },
    );
}

fn report_move_failure(ctx: &mut PanelCtx, message: String) {
    ctx.trigger(lunco_core::RuntimeError {
        name: "inspector-move-failed".into(),
        message,
    });
}

/// Wheel and suspension dynamics have no rows here: they are USD-authored
/// attributes with `customData` hints and appear under Parameters.
fn physics_section(rows: &mut Rows, ctx: &PanelCtx, entity: Entity) {
    use avian3d::prelude::{AngularDamping, LinearDamping, Mass, RigidBody};
    let body = ctx.get::<RigidBody>(entity).map(|body| format!("{body:?}"));
    let mass = ctx.get::<Mass>(entity).map(|mass| exact(mass.0));
    let linear = ctx
        .get::<LinearDamping>(entity)
        .map(|damping| exact(damping.0));
    let angular = ctx
        .get::<AngularDamping>(entity)
        .map(|damping| exact(damping.0));
    if body.is_none() && mass.is_none() && linear.is_none() && angular.is_none() {
        return;
    }
    if !rows.section("physics", "Physics", false) {
        return;
    }
    if let Some(body) = body {
        rows.value("type", "Type", body);
    }
    let write = |port: &'static str| {
        move |ctx: &mut PanelCtx, value: f64| send_port_write(ctx, entity, port, value)
    };
    if let Some(mass) = mass {
        let limits = Limits::free(1.0).within(Some(0.1), Some(100_000.0));
        rows.number("mass", "Mass", mass, limits.unit("kg"), write("mass"));
    }
    if let Some(linear) = linear {
        let limits = Limits::range(0.0, 10.0);
        rows.number(
            "linear",
            "Linear damping",
            linear,
            limits,
            write("linear_damping"),
        );
    }
    if let Some(angular) = angular {
        let limits = Limits::range(0.0, 10.0);
        rows.number(
            "angular",
            "Angular damping",
            angular,
            limits,
            write("angular_damping"),
        );
    }
}

fn usd_edit_scope_label(scope: UsdEditScope) -> &'static str {
    match scope {
        UsdEditScope::SourceAsset => "Source asset",
        UsdEditScope::Assembly => "Assembly",
        UsdEditScope::InstanceOverride => "Instance override",
    }
}

const USD_EDIT_SCOPES: [UsdEditScope; 3] = [
    UsdEditScope::Assembly,
    UsdEditScope::InstanceOverride,
    UsdEditScope::SourceAsset,
];

/// Edit the numeric USD attributes that author a `customData` range. Values
/// collect in a draft. Component prims turn it into a proposal, the review path
/// Rhai and AI plans use; other prims apply it as one grouped edit.
fn usd_parameters_section(rows: &mut Rows, ctx: &PanelCtx, entity: Entity) {
    // The producer aims the view at the drilled prim-backed part when one is
    // set (see `produce_usd_param_view`), else at the primary.
    let part = ctx
        .resource::<lunco_scene_selection::SelectionTarget>()
        .and_then(|target| target.part);
    let Some(view) = ctx
        .resource::<lunco_usd_viewport_core::UsdViewportState>()
        .and_then(|viewport| {
            ctx.resource::<crate::usd_params::UsdParamView>()?
                .focused(viewport)
        })
        .filter(|view| view.kind.as_deref() == Some("component") || !view.params.is_empty())
        .cloned()
    else {
        return;
    };
    let Some(target) = view
        .entity
        .filter(|target| *target == entity || Some(*target) == part)
    else {
        return;
    };
    let is_component = view.kind.as_deref() == Some("component");
    let title = if is_component {
        "Component parameters"
    } else {
        "Parameters"
    };
    if !rows.section("parameters", title, true) {
        return;
    }
    if target != entity {
        rows.value("part", "Part", editable_part_label(ctx, target));
        rows.action("root", "Back to root", |ctx| {
            ctx.resource_scope::<lunco_scene_selection::SelectionTarget, _>(|_, target| {
                target.part = None;
            });
        });
    }
    let draft_key = (view.preview, view.path.clone());
    let (doc, generation) = (view.doc, view.generation);
    let draft = ctx
        .resource::<crate::usd_params::UsdParamDrafts>()
        .and_then(|drafts| drafts.entries.get(&draft_key))
        .filter(|draft| draft.document == doc && draft.generation == generation);
    let drafted = draft.map(|draft| draft.values.clone()).unwrap_or_default();
    let scope = draft.map_or(UsdEditScope::Assembly, |draft| draft.scope);
    let change = {
        let draft_key = draft_key.clone();
        move |ctx: &mut PanelCtx, change: &dyn Fn(&mut crate::usd_params::UsdParamDraft)| {
            ctx.resource_scope::<crate::usd_params::UsdParamDrafts, _>(|_, drafts| {
                let empty = || crate::usd_params::UsdParamDraft {
                    document: doc,
                    generation,
                    values: Default::default(),
                    scope: UsdEditScope::Assembly,
                };
                let draft = drafts
                    .entries
                    .entry(draft_key.clone())
                    .or_insert_with(empty);
                if draft.document != doc || draft.generation != generation {
                    *draft = empty();
                }
                change(draft);
            });
        }
    };

    if is_component {
        rows.note("Standard USD properties; component policy stays in Rhai: component_editor::update_plan");
        let change = change.clone();
        rows.choice(
            "scope",
            "Edit scope",
            usd_edit_scope_label(scope),
            USD_EDIT_SCOPES
                .map(usd_edit_scope_label)
                .map(|label| (label.to_owned(), label.to_owned())),
            move |ctx, chosen| {
                if let Some(scope) = USD_EDIT_SCOPES
                    .into_iter()
                    .find(|scope| usd_edit_scope_label(*scope) == chosen)
                {
                    change(ctx, &|draft| draft.scope = scope);
                }
            },
        );
    }

    let current = |param: &crate::usd_params::UsdParam| {
        drafted.get(&param.name).copied().unwrap_or(param.value)
    };
    let mut unusable = 0;
    for param in &view.params {
        let provenance = if param.authored {
            "authored"
        } else {
            "inherited"
        };
        let value = current(param);
        let usable = param.numeric && value.is_finite() && value >= param.min && value <= param.max;
        unusable += usize::from(!usable);
        if !param.valid {
            let reason = param.diagnostic.as_deref().unwrap_or("unusable value");
            rows.problem(format!(
                "{}: invalid · {provenance} · {reason}",
                param.label
            ));
            if !is_component || !param.numeric {
                continue;
            }
        }
        let label = if is_component && !param.authored {
            format!("{} (inherited)", param.label)
        } else {
            param.label.clone()
        };
        let (change, name) = (change.clone(), param.name.clone());
        rows.number(
            &param.name,
            &label,
            value,
            Limits::range(param.min, param.max).unit(&param.unit),
            move |ctx, value| {
                change(ctx, &|draft| {
                    draft.values.insert(name.clone(), value);
                });
            },
        );
    }

    let changed: Vec<(crate::usd_params::UsdParam, f64)> = view
        .params
        .iter()
        .filter(|param| {
            if is_component {
                param.numeric
            } else {
                param.valid
            }
        })
        .map(|param| (param.clone(), current(param)))
        .filter(|(param, value)| *value != param.value)
        .collect();
    if is_component && unusable != 0 {
        rows.problem(format!(
            "{unusable} value(s) must be fixed before preparing a proposal"
        ));
    }
    if !changed.is_empty() {
        let forget = {
            let draft_key = draft_key.clone();
            move |ctx: &mut PanelCtx| {
                ctx.resource_scope::<crate::usd_params::UsdParamDrafts, _>(|_, drafts| {
                    drafts.entries.remove(&draft_key);
                });
            }
        };
        if !is_component {
            let forget = forget.clone();
            rows.action("apply", "Apply parameters", move |ctx| {
                ctx.trigger(UsdAttributeBatchEditRequested {
                    entity: target,
                    edits: changed
                        .iter()
                        .map(|(param, value)| {
                            (
                                param.name.clone(),
                                param.type_name.clone(),
                                value.to_string(),
                            )
                        })
                        .collect(),
                });
                forget(ctx);
            });
        } else if unusable == 0 {
            let forget = forget.clone();
            let (edit_target, path) = (view.edit_target.clone(), view.path.clone());
            rows.action("prepare", "Prepare component proposal", move |ctx| {
                ctx.trigger(CreateUsdProposal {
                    doc_id: doc,
                    scope,
                    label: "Edit component parameters".to_string(),
                    parent_gen: generation,
                    ops: changed
                        .iter()
                        .map(|(param, value)| UsdOp::SetAttribute {
                            edit_target: edit_target.clone(),
                            path: path.clone(),
                            name: param.name.clone(),
                            type_name: param.type_name.clone(),
                            value: value.to_string(),
                        })
                        .collect(),
                });
                forget(ctx);
            });
        }
        rows.action("cancel", "Cancel parameter changes", forget);
    }
    if is_component {
        proposal_rows(rows, ctx, doc, &view.path);
    }
}

fn proposal_rows(rows: &mut Rows, ctx: &PanelCtx, doc: lunco_doc::DocumentId, path: &str) {
    rows.heading("Review proposals");
    let proposals: Vec<_> = ctx
        .resource::<lunco_usd_core::edit_session::UsdEditSessions>()
        .into_iter()
        .flat_map(|sessions| sessions.for_document(doc))
        .filter(|proposal| proposal.affected_paths.iter().any(|p| p == path))
        .map(|proposal| proposal.summary())
        .collect();
    if proposals.is_empty() {
        rows.note("No proposal for this component.");
    }
    for summary in proposals {
        let proposal: UsdProposalId = summary.id;
        rows.note(format!(
            "#{} · {} · {} op(s)",
            proposal.0,
            usd_edit_scope_label(summary.scope),
            summary.operation_count
        ));
        match summary.state {
            UsdProposalState::Pending => {
                rows.action(
                    &format!("commit-{}", proposal.0),
                    &format!("Commit #{}", proposal.0),
                    move |ctx| ctx.trigger(CommitUsdProposal { proposal }),
                );
                rows.action(
                    &format!("reject-{}", proposal.0),
                    &format!("Reject #{}", proposal.0),
                    move |ctx| {
                        ctx.trigger(ReviewUsdProposal {
                            proposal,
                            action: UsdProposalReviewAction::Reject,
                        })
                    },
                );
            }
            UsdProposalState::Conflict => rows.problem("conflict; prepare again"),
            UsdProposalState::Muted => rows.note("muted; review it in the USD browser"),
        }
        for diagnostic in &summary.diagnostics {
            rows.problem(diagnostic);
        }
    }
}

fn usd_variants_section(rows: &mut Rows, ctx: &PanelCtx, entity: Entity) {
    let Some(view) = ctx
        .resource::<lunco_usd_viewport_core::UsdViewportState>()
        .and_then(|viewport| {
            ctx.resource::<crate::usd_variants::UsdVariantView>()?
                .focused(viewport)
        })
        .filter(|view| view.entity == Some(entity) && !view.sets.is_empty())
    else {
        return;
    };
    if !rows.section("variants", "Variants", true) {
        return;
    }
    for set in &view.sets {
        let (prim_path, name) = (view.prim_path.clone(), set.name.clone());
        let selection = set.selection.clone().unwrap_or_default();
        rows.choice(
            &set.name,
            &set.name,
            &selection.clone(),
            set.options.iter().map(|o| (o.clone(), o.clone())),
            move |ctx, variant| {
                if variant != selection {
                    ctx.trigger(UsdVariantEditRequested {
                        entity,
                        prim_path: prim_path.clone(),
                        set: name.clone(),
                        variant: variant.to_owned(),
                    });
                }
            },
        );
    }
}

/// One group of rows per socket the selected host advertises.
///
/// A socket holding a part offers Snap: re-author that part's transform and joint
/// anchor from the mount frames, so both follow the socket. An empty socket that
/// names a default asset (`lunco:mount:asset`) offers Attach.
///
/// Reads the pre-resolved [`UsdMountView`](crate::usd_mount::UsdMountView); the
/// socket frame math ran in its producer.
fn mount_section(rows: &mut Rows, ctx: &PanelCtx, entity: Entity) {
    let Some(view) = ctx
        .resource::<lunco_usd_viewport_core::UsdViewportState>()
        .and_then(|viewport| {
            ctx.resource::<crate::usd_mount::UsdMountView>()?
                .focused(viewport)
        })
        .filter(|view| {
            view.entity == Some(entity) && !(view.items.is_empty() && view.diagnostics.is_empty())
        })
        .cloned()
    else {
        return;
    };
    if !rows.section("mount", "Mount", true) {
        return;
    }
    for diagnostic in &view.diagnostics {
        rows.problem(format!("{}: {}", diagnostic.path, diagnostic.message));
    }
    for item in &view.items {
        let joint = match &item.axis {
            Some(axis) => format!("{} {axis}", item.joint),
            None => item.joint.clone(),
        };
        rows.heading(format!("{} ({}, {joint})", item.socket, item.accepts));
        if let (Some(part), Some(leaf)) = (&item.part_path, &item.part_leaf) {
            let Some(joint_path) = item.joint_path.clone() else {
                rows.problem("invalid attachment metadata");
                continue;
            };
            match (item.placement, item.rotate_deg) {
                (Some(_), Some(_)) if item.aligned => rows.note("aligned"),
                (Some(placement), Some(rotate)) => {
                    let (part, joint) = (part.clone(), joint_path.clone());
                    rows.action(
                        &format!("snap-{}", item.socket_path),
                        &format!("Snap {leaf}"),
                        move |ctx| {
                            ctx.trigger(MountSnapRequested {
                                entity,
                                part: part.clone(),
                                joint: joint.clone(),
                                placement,
                                rotate,
                            });
                        },
                    );
                    rows.note(format!(
                        "to ({:.2}, {:.2}, {:.2})",
                        placement[0], placement[1], placement[2]
                    ));
                }
                _ => rows.problem("invalid mount frame or plug metadata"),
            }
            let (component_path, socket_path) = (part.clone(), item.socket_path.clone());
            rows.action(
                &format!("remove-{}", item.socket_path),
                &format!("Remove {leaf}"),
                move |ctx| {
                    ctx.trigger(MountDetachRequested {
                        entity,
                        component_path: component_path.clone(),
                        joint_path: joint_path.clone(),
                        socket_path: Some(socket_path.clone()),
                    });
                },
            );
            continue;
        }
        rows.note("empty");
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(asset) = &item.attach_asset {
            let leaf = asset.rsplit('/').next().unwrap_or(asset);
            let Some(joint) = attach_joint_from(&item.joint, item.axis.as_deref()) else {
                rows.problem("invalid joint metadata; nothing can be attached");
                continue;
            };
            let (item, asset, host_path) = (item.clone(), asset.clone(), view.host_path.clone());
            rows.action(
                &format!("attach-{}", item.socket_path),
                &format!("Attach {leaf}"),
                move |ctx| {
                    ctx.trigger(AttachAtSocketRequested {
                        entity,
                        host_path: host_path.clone(),
                        socket_path: item.socket_path.clone(),
                        name: item.socket.clone(),
                        // Only a valid USD leaf identity: the attached component
                        // relation is authoritative.
                        joint_name: format!("constraint_{}", OpId::new().0),
                        asset: asset.clone(),
                        accepts: item.accepts.clone(),
                        joint: joint.clone(),
                        socket_frame: item.socket_frame,
                    });
                },
            );
        }
    }
}

fn joint_control_rows(rows: &mut Rows, joint: JointReadout) {
    match joint.measured {
        Some(measured) => rows.value(
            "measured",
            "Measured",
            format!("{measured:.3} rad ({:.1}°)", measured.to_degrees()),
        ),
        None => rows.note("measured: waiting for a sample"),
    }
    if let Some(commanded) = joint.commanded {
        rows.number(
            "setpoint",
            "Setpoint",
            commanded,
            Limits::range(-std::f64::consts::PI, std::f64::consts::PI).unit("rad"),
            move |ctx, value| send_port_write(ctx, joint.holder, JOINT_ANGLE_PORT, value),
        );
        rows.note(format!("{:.1}°", commanded.to_degrees()));
    }
    if joint.wired {
        rows.note("Driven by a wire — setpoint is transient");
    }
}

/// Part, shader and material rows of the selected object.
fn appearance_sections(
    cache: &mut EditablePartsCache,
    rows: &mut Rows,
    ctx: &mut PanelCtx,
    entity: Entity,
) {
    let parts = cache.parts(ctx, entity).to_vec();
    if parts.is_empty() {
        return;
    }
    let stored = ctx
        .resource::<lunco_scene_selection::SelectionTarget>()
        .and_then(|target| target.part)
        .filter(|part| parts.contains(part));
    // The default is only shown. Storing it would drill the selection, and the
    // parameters above would become the part's.
    let Some(part) = stored.or_else(|| default_part(ctx, &parts)) else {
        return;
    };
    let target = InspectorAppearanceTarget::for_part(ctx, part);
    let title = target
        .as_ref()
        .map_or("Appearance", InspectorAppearanceTarget::label);
    if rows.section("shader", title, true) {
        if parts.len() > 1 {
            let key = |part: &Entity| part.to_bits().to_string();
            let options: Vec<_> = parts
                .iter()
                .map(|part| (key(part), editable_part_label(ctx, *part)))
                .collect();
            let parts = parts.clone();
            rows.choice("part", "Part", &key(&part), options, move |ctx, chosen| {
                let chosen = parts.iter().copied().find(|part| key(part) == chosen);
                ctx.resource_scope::<lunco_scene_selection::SelectionTarget, _>(|_, target| {
                    target.part = chosen;
                });
            });
        }
        if let Some(target) = &target {
            shader_picker(rows, ctx, part, target);
        }
    }
    let Some(target) = target else {
        return;
    };
    shader_tools_section(rows, ctx, part, &target);

    // The chosen part's surfaces, from the selected root's material-bearing
    // entities.
    let (pbr_parts, shader_holder) = part_materials(ctx, part, &parts);
    if let Some(holder) = shader_holder
        && let Some(target) = InspectorAppearanceTarget::for_part(ctx, holder)
    {
        let title = format!("{} shader parameters", target.destination());
        if rows.section("shader-parameters", &title, true) {
            shader_parameter_rows(rows, ctx, holder, target);
        }
    }
    if !pbr_parts.is_empty() {
        let title = format!("{} material (PBR)", target.destination());
        if rows.section("material", &title, true) {
            material_pbr_rows(rows, ctx, part, pbr_parts, target);
        }
    }
}

/// The [`ShaderCatalog`](lunco_materials::ShaderCatalog) entries; a pick swaps the
/// part's `.wesl` shader.
fn shader_picker(
    rows: &mut Rows,
    ctx: &PanelCtx,
    part: Entity,
    target: &InspectorAppearanceTarget,
) {
    let entries: Vec<(String, String)> = ctx
        .resource::<lunco_materials::ShaderCatalog>()
        .into_iter()
        .flat_map(|catalog| &catalog.entries)
        .map(|entry| (entry.path.clone(), entry.label.clone()))
        .collect();
    if entries.is_empty() {
        return;
    }
    let current = current_shader_path(ctx, part).unwrap_or_default();
    let target = target.clone();
    rows.choice(
        "shader",
        "Shader",
        &current.clone(),
        entries,
        move |ctx, path| {
            if path != current {
                ctx.trigger(ShaderSwapRequested {
                    target: target.clone(),
                    path: path.to_owned(),
                });
            }
        },
    );
}

/// Text typed for a new or imported shader, until it is used.
#[derive(Resource, Clone)]
pub(crate) struct ShaderToolDraft {
    name: String,
    template: String,
    import: String,
}

impl Default for ShaderToolDraft {
    fn default() -> Self {
        Self {
            name: String::new(),
            template: "solid".to_owned(),
            import: String::new(),
        }
    }
}

impl lunco_core::SceneResource for ShaderToolDraft {}

fn change_shader_tools(ctx: &mut PanelCtx, change: impl FnOnce(&mut ShaderToolDraft)) {
    ctx.resource_scope::<ShaderToolDraft, _>(|_, draft| change(draft));
}

/// Front end of the live shader-authoring commands. Create and Import apply the
/// result to `part`.
fn shader_tools_section(
    rows: &mut Rows,
    ctx: &PanelCtx,
    part: Entity,
    target: &InspectorAppearanceTarget,
) {
    let title = format!("{} tools", target.label());
    if !rows.section("shader-tools", &title, false) {
        return;
    }
    let draft = ctx
        .resource::<ShaderToolDraft>()
        .cloned()
        .unwrap_or_default();
    rows.heading("New shader from template");
    rows.text("name", "Name", &draft.name, |ctx, name| {
        change_shader_tools(ctx, |draft| draft.name = name.trim().to_owned());
    });
    rows.choice(
        "template",
        "Template",
        &draft.template,
        lunco_materials::shader_template_kinds()
            .iter()
            .map(|(kind, label)| ((*kind).to_owned(), (*label).to_owned())),
        |ctx, template| change_shader_tools(ctx, |draft| draft.template = template.to_owned()),
    );
    let create_target = target.clone();
    rows.action("create", "Create & apply", move |ctx| {
        let draft = ctx
            .resource::<ShaderToolDraft>()
            .cloned()
            .unwrap_or_default();
        if draft.name.is_empty() {
            return report_shader_tool(ctx, "Enter a shader name first");
        }
        ctx.trigger(ShaderCreateRequested {
            target: create_target.clone(),
            name: draft.name,
            template: draft.template,
        });
        change_shader_tools(ctx, |draft| draft.name.clear());
    });
    rows.heading("Import .wesl from disk");
    rows.text("import", "File path", &draft.import, |ctx, path| {
        change_shader_tools(ctx, |draft| draft.import = path.trim().to_owned());
    });
    let import_target = target.clone();
    rows.action("import-apply", "Import & apply", move |ctx| {
        let source = ctx
            .resource::<ShaderToolDraft>()
            .map(|draft| draft.import.clone())
            .unwrap_or_default();
        if source.is_empty() {
            return report_shader_tool(ctx, "Enter the path of a .wesl file first");
        }
        ctx.trigger(ShaderImportRequested {
            target: import_target.clone(),
            source,
        });
    });
    rows.action("rescan", "Rescan twin folder", |ctx| {
        ctx.trigger(lunco_scene_catalog::catalog::RescanShaders {});
    });
    if let Some(path) = current_shader_path(ctx, part) {
        let shown = lunco_assets_core::asset_path::display_source_path(
            &path,
            ctx.resource::<lunco_assets_core::TwinRoots>(),
        );
        rows.value("current", "Current shader", shown);
        rows.action("delete", "Delete current shader", move |ctx| {
            match lunco_assets_core::asset_path::source_uri_for_address(
                &path,
                ctx.resource::<lunco_assets_core::TwinRoots>(),
            ) {
                Ok(path) => ctx.trigger(lunco_scene_authoring::properties::DeleteShader { path }),
                Err(error) => {
                    report_shader_tool(ctx, &format!("Cannot delete the shader: {error}"))
                }
            }
        });
    }
}

fn report_shader_tool(ctx: &mut PanelCtx, message: &str) {
    ctx.trigger(lunco_core::RuntimeError {
        name: "inspector-shader-tool".into(),
        message: message.to_owned(),
    });
}

fn appearance_draft<T: Send + Sync + Clone + 'static>(
    ctx: &PanelCtx,
    target: &InspectorAppearanceTarget,
) -> Option<T> {
    let key = target.draft_key()?;
    let (stored, value) = ctx.resource::<PreviewAppearanceDraft<T>>()?.0.as_ref()?;
    (*stored == key).then(|| value.clone())
}

/// One appearance editor: a live edit is submitted at once, a USD edit joins the
/// draft until the user applies or discards it.
struct AppearanceEditor<T: Send + Sync + 'static> {
    target: InspectorAppearanceTarget,
    original: T,
    submit: Box<dyn Fn(&mut PanelCtx, &T, &T) + Send + Sync>,
}

impl<T: Send + Sync + Clone + PartialEq + 'static> AppearanceEditor<T> {
    fn change(&self, ctx: &mut PanelCtx, change: impl FnOnce(&mut T)) {
        let mut value =
            appearance_draft(ctx, &self.target).unwrap_or_else(|| self.original.clone());
        change(&mut value);
        match self.target.draft_key() {
            Some(key) => ctx.set_resource(PreviewAppearanceDraft(
                (value != self.original).then_some((key, value)),
            )),
            None => (self.submit)(ctx, &self.original, &value),
        }
    }

    fn draft_rows(self: &std::sync::Arc<Self>, rows: &mut Rows, ctx: &PanelCtx) {
        let Some(draft) = appearance_draft::<T>(ctx, &self.target) else {
            return;
        };
        let editor = self.clone();
        rows.action("apply", "Apply to USD", move |ctx| {
            (editor.submit)(ctx, &editor.original, &draft);
            ctx.set_resource(PreviewAppearanceDraft::<T>(None));
        });
        rows.action("discard", "Discard", |ctx| {
            ctx.set_resource(PreviewAppearanceDraft::<T>(None));
        });
    }
}

fn exact3(values: [f32; 3]) -> [f64; 3] {
    values.map(exact)
}

/// The property edits that turn one PBR look into another.
fn pbr_edits(before: &PbrFields, after: &PbrFields) -> Vec<(&'static str, String)> {
    let mut edits = Vec::new();
    for (key, before, after) in [
        ("base_color", before.base, after.base),
        ("emissive", before.emissive, after.emissive),
    ] {
        if before != after {
            edits.push((key, format!("{},{},{}", after[0], after[1], after[2])));
        }
    }
    for (key, before, after) in [
        ("alpha", before.alpha, after.alpha),
        ("metallic", before.metallic, after.metallic),
        ("roughness", before.roughness, after.roughness),
        ("ior", before.ior, after.ior),
    ] {
        if before != after {
            edits.push((key, after.to_string()));
        }
    }
    if before.double_sided != after.double_sided {
        edits.push(("double_sided", after.double_sided.to_string()));
    }
    edits
}

fn material_pbr_rows(
    rows: &mut Rows,
    ctx: &PanelCtx,
    part: Entity,
    parts: Vec<Entity>,
    target: InspectorAppearanceTarget,
) {
    // USD edits address the selected prim's binding. Live group edits affect its
    // surfaces.
    let source = match target {
        InspectorAppearanceTarget::Live(_) => parts[0],
        InspectorAppearanceTarget::Usd { .. } => part,
    };
    let Some(look) = ctx.get::<PbrLook>(source) else {
        return rows.note("Select a surface to edit its material.");
    };
    let rgb = |c: LinearRgba| [c.red, c.green, c.blue];
    let original = PbrFields {
        base: rgb(look.base_color),
        alpha: look.base_color.alpha,
        emissive: rgb(look.emissive),
        metallic: look.metallic,
        roughness: look.perceptual_roughness,
        ior: look.ior,
        double_sided: look.double_sided,
    };
    let shown = appearance_draft(ctx, &target).unwrap_or_else(|| original.clone());
    if parts.len() > 1 && matches!(target, InspectorAppearanceTarget::Live(_)) {
        rows.note(format!("Applies to {} surfaces", parts.len()));
    }
    let editor = std::sync::Arc::new(AppearanceEditor {
        target: target.clone(),
        original,
        submit: Box::new(move |ctx, before, after| {
            ctx.trigger(PbrMaterialRequested {
                target: target.clone(),
                parts: parts.clone(),
                edits: pbr_edits(before, after),
            });
        }),
    });
    let colors: [(&str, &str, [f32; 3], fn(&mut PbrFields) -> &mut [f32; 3]); 2] = [
        ("base", "Base color", shown.base, |look| &mut look.base),
        ("emissive", "Emissive", shown.emissive, |look| {
            &mut look.emissive
        }),
    ];
    for (name, label, value, field) in colors {
        let editor = editor.clone();
        rows.color(name, label, &exact3(value), move |ctx, value| {
            let value = std::array::from_fn(|index| value[index] as f32);
            editor.change(ctx, |look| *field(look) = value);
        });
    }
    let numbers: [(&str, &str, f32, (f64, f64), fn(&mut PbrFields) -> &mut f32); 4] = [
        ("alpha", "Alpha", shown.alpha, (0.0, 1.0), |look| {
            &mut look.alpha
        }),
        ("metallic", "Metallic", shown.metallic, (0.0, 1.0), |look| {
            &mut look.metallic
        }),
        (
            "roughness",
            "Roughness",
            shown.roughness,
            (0.0, 1.0),
            |look| &mut look.roughness,
        ),
        ("ior", "IOR", shown.ior, (1.0, 2.33), |look| &mut look.ior),
    ];
    for (name, label, value, (min, max), field) in numbers {
        let editor = editor.clone();
        rows.number(
            name,
            label,
            exact(value),
            Limits::range(min, max),
            move |ctx, value| editor.change(ctx, |look| *field(look) = value as f32),
        );
    }
    let sided = editor.clone();
    rows.flag(
        "double-sided",
        "Double-sided",
        shown.double_sided,
        move |ctx, value| sided.change(ctx, |look| look.double_sided = value),
    );
    editor.draft_rows(rows, ctx);
}

/// The shader's WESL schema with its live inputs. Engine-driven values are
/// read-only.
fn shader_parameter_rows(
    rows: &mut Rows,
    ctx: &mut PanelCtx,
    entity: Entity,
    target: InspectorAppearanceTarget,
) {
    use lunco_materials::{ParamType, UiKind};

    let Some(look) = ctx.get::<ShaderLook>(entity).cloned() else {
        return;
    };
    let Some(schema) = shader_schema_of(ctx, &look.shader) else {
        return rows.note("Preparing shader parameters");
    };
    if schema.fields.is_empty() {
        return rows.note("No editable parameters.");
    }
    type Draft = std::collections::BTreeMap<String, ParamValue>;
    let draft: Draft = appearance_draft(ctx, &target).unwrap_or_default();
    let editor = std::sync::Arc::new(AppearanceEditor {
        target: target.clone(),
        original: Draft::new(),
        submit: Box::new(move |ctx, _, draft: &Draft| {
            ctx.trigger(ShaderParametersRequested {
                target: target.clone(),
                edits: draft
                    .iter()
                    .map(|(name, value)| (name.clone(), *value))
                    .collect(),
            });
        }),
    });
    for field in &schema.fields {
        // Unassigned fields in the material uniform block are zero-initialized.
        let original = look
            .live_value(&field.name)
            .or_else(|| look.values().get(&field.name).copied())
            .or(field.default)
            .unwrap_or_else(|| match field.ty {
                ParamType::F32 => ParamValue::F32(0.0),
                ParamType::I32 => ParamValue::I32(0),
                ParamType::U32 => ParamValue::U32(0),
                ParamType::Vec2 => ParamValue::Vec2([0.0; 2]),
                ParamType::Vec3 => ParamValue::Vec3([0.0; 3]),
                ParamType::Vec4 => ParamValue::Vec4([0.0; 4]),
            });
        if matches!(field.ui, UiKind::Engine) || look.has_live_value(&field.name) {
            let text = param_numbers(original)
                .iter()
                .map(f64::to_string)
                .collect::<Vec<_>>()
                .join(" ");
            rows.value(&field.name, &field.label, format!("{text} (driven)"));
            continue;
        }
        let value = draft.get(&field.name).copied().unwrap_or(original);
        let numbers = param_numbers(value);
        let set = {
            let (editor, name) = (editor.clone(), field.name.clone());
            move |ctx: &mut PanelCtx, numbers: &[f64]| {
                let value = param_from_numbers(original, numbers);
                editor.change(ctx, |draft| {
                    if value == original {
                        draft.remove(&name);
                    } else {
                        draft.insert(name.clone(), value);
                    }
                });
            }
        };
        let limits = match field.ui {
            UiKind::Slider { min, max } => Limits::range(exact(min), exact(max)),
            UiKind::Int { min, max } => Limits::range(f64::from(min), f64::from(max)).whole(),
            _ => Limits::free(0.01),
        };
        match (&field.ui, value) {
            (UiKind::Color, ParamValue::Vec3(color)) => {
                rows.color(&field.name, &field.label, &exact3(color), set);
            }
            (UiKind::Color, ParamValue::Vec4(_)) => {
                rows.vector(&field.name, &field.label, &numbers, "R G B A", limits, set);
            }
            (_, ParamValue::U32(_)) => {
                let limits = match field.ui {
                    UiKind::Int { min, max } => {
                        Limits::range(f64::from(min.max(0)), f64::from(max.max(0))).whole()
                    }
                    _ => Limits::free(1.0)
                        .within(Some(0.0), Some(f64::from(u32::MAX)))
                        .whole(),
                };
                rows.number(
                    &field.name,
                    &field.label,
                    numbers[0],
                    limits,
                    move |ctx, value| set(ctx, &[value]),
                );
            }
            (_, ParamValue::I32(_)) => rows.number(
                &field.name,
                &field.label,
                numbers[0],
                limits.whole(),
                move |ctx, value| set(ctx, &[value]),
            ),
            (_, ParamValue::F32(_)) => rows.number(
                &field.name,
                &field.label,
                numbers[0],
                limits,
                move |ctx, value| set(ctx, &[value]),
            ),
            (_, ParamValue::Vec2(_)) => {
                rows.vector(&field.name, &field.label, &numbers, "X Y", limits, set)
            }
            (_, ParamValue::Vec3(_)) => {
                rows.vector(&field.name, &field.label, &numbers, "X Y Z", limits, set)
            }
            (_, ParamValue::Vec4(_)) => {
                rows.vector(&field.name, &field.label, &numbers, "X Y Z W", limits, set)
            }
        }
    }
    editor.draft_rows(rows, ctx);
}

fn param_numbers(value: ParamValue) -> Vec<f64> {
    let list = |values: &[f32]| values.iter().copied().map(exact).collect();
    match value {
        ParamValue::F32(value) => vec![exact(value)],
        ParamValue::I32(value) => vec![f64::from(value)],
        ParamValue::U32(value) => vec![f64::from(value)],
        ParamValue::Vec2(values) => list(&values),
        ParamValue::Vec3(values) => list(&values),
        ParamValue::Vec4(values) => list(&values),
    }
}

/// `numbers` in the type of `like`. A shader uniform holds `f32`.
fn param_from_numbers(like: ParamValue, numbers: &[f64]) -> ParamValue {
    let at = |index: usize| numbers[index] as f32;
    match like {
        ParamValue::F32(_) => ParamValue::F32(at(0)),
        ParamValue::I32(_) => ParamValue::I32(numbers[0] as i32),
        ParamValue::U32(_) => ParamValue::U32(numbers[0] as u32),
        ParamValue::Vec2(_) => ParamValue::Vec2(std::array::from_fn(at)),
        ParamValue::Vec3(_) => ParamValue::Vec3(std::array::from_fn(at)),
        ParamValue::Vec4(_) => ParamValue::Vec4(std::array::from_fn(at)),
    }
}

/// Every tunable `parameter Real` of the entity's Modelica model.
fn modelica_parameters_section(rows: &mut Rows, ctx: &PanelCtx, entity: Entity) {
    let Some(model) = ctx.get::<lunco_modelica_runtime::ModelicaModel>(entity) else {
        return;
    };
    if !rows.section("modelica", "Modelica Parameters", true) {
        return;
    }
    let state = if model.last_error.is_some() {
        "Modelica error"
    } else if model.is_compiling {
        "Compiling"
    } else if model.is_compiled {
        "Compiled"
    } else {
        "Not compiled"
    };
    rows.value("state", &model.model_name, state);
    if !model.source_uri.is_empty() {
        rows.value("source", "Source", &model.source_uri);
    }
    if let Some(error) = &model.last_error {
        rows.problem(error);
    }
    if !model.model_name.is_empty() {
        let qualified = model.model_name.clone();
        rows.action("open", "Open model", move |ctx| {
            ctx.trigger(lunco_modelica_ui_core::OpenClass {
                qualified: qualified.clone(),
                action: lunco_modelica_ui_core::ClassAction::View,
            });
        });
    }
    if model.parameters.is_empty() {
        return rows.note("(no tunable parameters)");
    }
    let unavailable = if model.document.is_unassigned() {
        Some(
            "Edit this participant's authored USD parameters; it has no editable Modelica document.",
        )
    } else if !model.is_compiled || model.last_error.is_some() {
        Some("Compile the current Modelica source before editing its live parameters.")
    } else {
        None
    };
    if let Some(reason) = unavailable {
        rows.note(reason);
    }
    let mut parameters: Vec<_> = model.parameters.iter().collect();
    parameters.sort_by(|a, b| a.0.cmp(b.0));
    for (key, value) in parameters {
        let name = format!("parameter-{key}");
        if unavailable.is_some() {
            rows.value(&name, key, value.to_string());
            continue;
        }
        let parameter = key.clone();
        rows.number(&name, key, *value, Limits::free(0.01), move |ctx, value| {
            ctx.trigger(SetModelicaParameter {
                entity,
                key: parameter.clone(),
                value,
            });
        });
    }
}

/// Place ground stations (geodetic anchor) and satellites (Kepler elements), see
/// doc 43. Edits are journaled `SetAttribute` operations.
fn comms_orbit_section(rows: &mut Rows, ctx: &PanelCtx, entity: Entity) {
    use lunco_celestial::{GeodeticAnchor, KeplerOrbit};

    let anchor = ctx.get::<GeodeticAnchor>(entity).copied();
    let orbit = ctx.get::<KeplerOrbit>(entity).copied();
    if (anchor.is_none() && orbit.is_none()) || !rows.section("orbit", "Anchor & Orbit", true) {
        return;
    }
    if let Some(anchor) = anchor {
        rows.heading("Ground anchor");
        let at = anchor.geodetic;
        let fields: [(&str, &str, f64, Limits, fn(&mut GeodeticAnchor, f64)); 4] = [
            (
                "lat",
                "Latitude",
                at.lat_deg,
                Limits::free(0.01).within(Some(-90.0), Some(90.0)).unit("°"),
                |anchor, value| anchor.geodetic.lat_deg = value,
            ),
            (
                "lon",
                "Longitude",
                at.lon_deg,
                Limits::free(0.01)
                    .within(Some(-180.0), Some(180.0))
                    .unit("°"),
                |anchor, value| anchor.geodetic.lon_deg = value,
            ),
            (
                "height",
                "Height",
                at.height_m,
                Limits::free(1.0).unit("m"),
                |anchor, value| anchor.geodetic.height_m = value,
            ),
            (
                "body",
                "Body (NAIF)",
                f64::from(anchor.body),
                Limits::free(1.0)
                    .within(Some(f64::from(i32::MIN)), Some(f64::from(i32::MAX)))
                    .whole(),
                |anchor, value| anchor.body = value as i32,
            ),
        ];
        for (name, label, value, limits, set) in fields {
            rows.number(name, label, value, limits, move |ctx, edited| {
                let mut value = anchor;
                set(&mut value, edited);
                ctx.trigger(InspectorComponentEdit::Anchor { entity, value });
            });
        }
    }
    if let Some(orbit) = orbit {
        rows.heading("Kepler orbit");
        let e = orbit.elements;
        let angle = || Limits::free(0.1).unit("°");
        let fields: [(&str, &str, f64, Limits, fn(&mut KeplerOrbit, f64)); 6] = [
            (
                "a",
                "Semi-major axis",
                e.semi_major_axis_m,
                Limits::free(10_000.0).unit("m"),
                |orbit, value| orbit.elements.semi_major_axis_m = value,
            ),
            (
                "e",
                "Eccentricity",
                e.eccentricity,
                Limits::free(0.005).within(Some(0.0), Some(0.95)),
                |orbit, value| orbit.elements.eccentricity = value,
            ),
            (
                "i",
                "Inclination",
                e.inclination_deg,
                angle().within(Some(-180.0), Some(180.0)),
                |orbit, value| orbit.elements.inclination_deg = value,
            ),
            (
                "raan",
                "Ascending node Ω",
                e.raan_deg,
                angle(),
                |orbit, value| orbit.elements.raan_deg = value,
            ),
            (
                "argp",
                "Periapsis ω",
                e.arg_periapsis_deg,
                angle(),
                |orbit, value| orbit.elements.arg_periapsis_deg = value,
            ),
            (
                "m0",
                "Mean anomaly M₀",
                e.mean_anomaly_deg,
                angle(),
                |orbit, value| orbit.elements.mean_anomaly_deg = value,
            ),
        ];
        for (name, label, value, limits, set) in fields {
            rows.number(name, label, value, limits, move |ctx, edited| {
                let mut value = orbit;
                set(&mut value, edited);
                ctx.trigger(InspectorComponentEdit::Orbit { entity, value });
            });
        }
    }
}

/// The selected object's material-bearing entities, kept until the selection or
/// the projected stage changes.
#[derive(Default)]
pub(crate) struct EditablePartsCache {
    root: Option<Entity>,
    stage_revision: Option<u64>,
    parts: Vec<Entity>,
}

impl EditablePartsCache {
    fn parts(&mut self, ctx: &PanelCtx, root: Entity) -> &[Entity] {
        let stage_revision = ctx.get::<UsdPrimPath>(root).and_then(|_| {
            ctx.resource::<lunco_usd_bevy_scene::UsdStageRevision>()
                .map(|revision| revision.0)
        });
        if stage_revision.is_none()
            || self.root != Some(root)
            || self.stage_revision != stage_revision
        {
            *self = Self {
                root: Some(root),
                stage_revision,
                parts: editable_parts(ctx, root),
            };
        }
        &self.parts
    }
}

/// Map a socket's `lunco:mount:joint` token (+ optional axis) to the typed
/// [`AttachJoint`](lunco_usd_core::attach::AttachJoint) the attach lowering wants.
/// Unknown tokens are rejected; mount metadata must not silently become a
/// different joint.
#[cfg(not(target_arch = "wasm32"))]
fn attach_joint_from(
    joint: &str,
    axis: Option<&str>,
) -> Option<lunco_usd_core::attach::AttachJoint> {
    use lunco_usd_core::attach::{AttachJoint, Axis};
    match joint {
        "fixed" if axis.is_none() => Some(AttachJoint::Fixed),
        "revolute" => Some(AttachJoint::Revolute {
            axis: match axis? {
                "X" => Axis::X,
                "Y" => Axis::Y,
                "Z" => Axis::Z,
                _ => return None,
            },
        }),
        "prismatic" => Some(AttachJoint::Prismatic {
            axis: match axis? {
                "X" => Axis::X,
                "Y" => Axis::Y,
                "Z" => Axis::Z,
                _ => return None,
            },
        }),
        _ => None,
    }
}

/// Perform a new-attach: read the asset's plug frame off its (not-yet-loaded) file,
/// `from_mount` it onto `socket_frame`, and dispatch [`AttachComponent`] to the
/// host's document. The typed request observer performs the asset composition
/// work outside the publisher (a one-shot click, never per frame). Native-only.
#[cfg(not(target_arch = "wasm32"))]
fn attach_component_at_socket(
    world: &mut World,
    entity: Entity,
    host_path: String,
    socket_path: String,
    name: String,
    joint_name: String,
    asset: String,
    accepts: String,
    joint: lunco_usd_core::attach::AttachJoint,
    socket_frame: Transform,
) {
    use lunco_usd_core::attach::AttachSpec;
    // Ask `lunco-assets` where the reference lives — do NOT assume the shipped
    // library. A component authored by an open Twin is `twin://<authority>/…`, which
    // has no path under `assets/` at all; joining one produced a path that never
    // existed and the attach was skipped with a "no plug frame" warning.
    let Some(schemes) = world
        .get_resource::<lunco_assets_core::SchemeRegistry>()
        .cloned()
    else {
        report_inspector_error(
            world,
            format!("Asset scheme registry is unavailable for mount asset `{asset}`"),
        );
        return;
    };
    let fs_path = match schemes.local_path(&asset) {
        Ok(Some(path)) => path,
        Ok(None) => {
            report_inspector_error(
                world,
                format!("Mount asset `{asset}` resolves to no local file; attach was skipped"),
            );
            return;
        }
        Err(error) => {
            report_inspector_error(
                world,
                format!("Asset scheme registry unavailable for `{asset}`: {error}"),
            );
            return;
        }
    };
    let Some(plug) = lunco_usd_bevy_core::mount::read_asset_plug(&fs_path) else {
        report_inspector_error(
            world,
            format!(
                "Mount asset `{asset}` ({}) has no plug frame; attach was skipped",
                fs_path.display()
            ),
        );
        return;
    };
    if plug.kind != accepts {
        report_inspector_error(
            world,
            format!(
                "Mount asset `{asset}` advertises plug `{}` but socket accepts `{accepts}`; attach was skipped",
                plug.kind
            ),
        );
        return;
    }
    let Some(doc) = resolve_doc_for_entity(world, entity) else {
        report_inspector_error(world, "Selected mount host is not document-backed");
        return;
    };
    let spec = AttachSpec::from_mount(
        LayerId::root(),
        socket_path,
        host_path,
        name,
        joint_name,
        asset,
        joint,
        socket_frame,
        plug.frame,
    );
    let spec = match spec {
        Ok(spec) => spec,
        Err(error) => {
            report_inspector_error(world, format!("Mount frame is unsupported: {error}"));
            return;
        }
    };
    world.trigger(AttachComponent { doc_id: doc, spec });
}

/// The selected entity plus all of its descendants (subtree walk via
/// [`PanelCtx::get`]).
fn subtree(ctx: &PanelCtx, root: Entity) -> Vec<Entity> {
    let mut out = vec![root];
    let mut i = 0;
    while i < out.len() {
        let e = out[i];
        i += 1;
        if let Some(children) = ctx.get::<Children>(e) {
            out.extend(children.iter());
        }
    }
    out
}

/// Joint control over a revolute joint's `angle` port. Reads the
/// [`InspectorView`] snapshot; the setpoint is sent to the simulation as a
/// local-user `SetPorts` write.
/// Send one port write to the simulation as the local user. The port owner
/// validates the value against its engineering range and applies it at the
/// next input boundary.
fn send_port_write(ctx: &mut PanelCtx, target: Entity, port: &str, value: f64) {
    let Some(origin) = ctx
        .resource::<lunco_core_session::LocalSession>()
        .map(|session| lunco_core::CommandOrigin::LocalUser {
            session_id: session.0,
        })
    else {
        return;
    };
    ctx.trigger_command(
        lunco_cosim_core::commands::SetPorts {
            target,
            writes: vec![(port.to_owned(), value)],
            seq: 0,
            tick: 0,
            producer_id: None,
        },
        origin,
    );
}

/// Select the PBR surfaces and first [`ShaderLook`]-bearing entity below
/// `root` from the selected scene root's material-bearing entities.
///
/// Surfaces are addressed by ENTITY and classified by their appearance **intent**
/// ([`PbrLook`] / [`ShaderLook`]), never by a bound material: the material is
/// derived from the intent (`lunco-render-bevy` re-binds on `Changed<…Look>`), it is
/// *shared* across every entity with the same look — so an in-place asset write would
/// bleed onto all of them — and naming it would drag `bevy_pbr` into this crate.
fn part_materials(
    ctx: &PanelCtx,
    root: Entity,
    scene_parts: &[Entity],
) -> (Vec<Entity>, Option<Entity>) {
    let mut parts: Vec<Entity> = Vec::new();
    let mut shader_holder: Option<Entity> = None;
    for &e in scene_parts {
        if !is_same_or_descendant(ctx, root, e) {
            continue;
        }
        if ctx.get::<PbrLook>(e).is_some() {
            parts.push(e);
        }
        if shader_holder.is_none() && ctx.get::<ShaderLook>(e).is_some() {
            shader_holder = Some(e);
        }
    }
    (parts, shader_holder)
}

/// Whether `entity` is `root` or has `root` in its parent chain.
fn is_same_or_descendant(ctx: &PanelCtx, root: Entity, mut entity: Entity) -> bool {
    loop {
        if entity == root {
            return true;
        }
        let Some(parent) = ctx.get::<ChildOf>(entity).map(ChildOf::parent) else {
            return false;
        };
        entity = parent;
    }
}

/// Material-bearing entities in `root`'s subtree.
fn editable_parts(ctx: &PanelCtx, root: Entity) -> Vec<Entity> {
    let ents = subtree(ctx, root);
    let mut out = Vec::new();
    for e in ents {
        let has_shader = ctx.get::<ShaderLook>(e).is_some();
        let has_std = ctx.get::<PbrLook>(e).is_some();
        if has_shader || has_std {
            out.push(e);
        }
    }
    out
}

/// Resolve the label for one material-bearing entity when the Part control
/// needs to display it.
fn editable_part_label(ctx: &PanelCtx, entity: Entity) -> String {
    let label = lunco_core::entity_display_name(
        ctx.get::<Name>(entity),
        ctx.get::<lunco_core::markers::Callsign>(entity),
        ctx.get::<lunco_core::CatalogEntryId>(entity),
    );
    if label.is_empty() {
        "Unnamed entity".to_string()
    } else {
        label
    }
}

/// Default part to edit: the first part WITHOUT a shader (the PBR body).
fn default_part(ctx: &PanelCtx, parts: &[Entity]) -> Option<Entity> {
    parts
        .iter()
        .copied()
        .find(|entity| ctx.get::<ShaderLook>(*entity).is_none())
        .or_else(|| parts.first().copied())
}

#[derive(Clone, Debug)]
enum InspectorAppearanceTarget {
    Live(Entity),
    Usd {
        part: Entity,
        lease: PreviewPrimContext,
    },
}

impl InspectorAppearanceTarget {
    fn for_part(ctx: &PanelCtx, part: Entity) -> Option<Self> {
        if inspector_preview_root(ctx, part).is_some() {
            return Some(Self::Usd {
                part,
                lease: focused_preview_prim_context(ctx, part)?,
            });
        }
        Some(Self::Live(part))
    }

    fn destination(&self) -> &'static str {
        match self {
            Self::Live(_) => "Live",
            Self::Usd { .. } => "USD",
        }
    }

    fn draft_key(&self) -> Option<String> {
        match self {
            Self::Live(_) => None,
            Self::Usd { part, lease } => Some(format!(
                "{part}/{}/{}/{}",
                lease.preview.0,
                lease.generation,
                lease.edit_target.as_str()
            )),
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Live(_) => "Live shader",
            Self::Usd { .. } => "USD shader",
        }
    }
}

fn validated_preview_prim(
    world: &mut World,
    part: Entity,
    lease: &PreviewPrimContext,
) -> Option<UsdPrimPath> {
    let prim = world.get::<UsdPrimPath>(part);
    let valid = prim.is_some_and(|prim| {
        world
            .resource::<lunco_usd_viewport_core::UsdViewportState>()
            .focused_session()
            .is_some_and(|session| {
                session.id() == lease.preview
                    && session.projection_ready()
                    && session.doc() == lease.doc
                    && session.edit_target() == &lease.edit_target
                    && session.projected_generation() == lease.generation
                    && session
                        .stage_handle()
                        .is_some_and(|stage| stage.id() == prim.stage_handle.id())
                    && prim.path == lease.path
                    && std::iter::successors(Some(part), |entity| {
                        world.get::<ChildOf>(*entity).map(ChildOf::parent)
                    })
                    .any(|entity| entity == session.scene_root())
            })
    });
    if valid {
        return prim.cloned();
    }
    report_inspector_error(
        world,
        "The USD preview changed. Reopen the selected prim to edit its material.",
    );
    None
}

fn swap_shader_on_entity(world: &mut World, target: InspectorAppearanceTarget, path: &str) {
    match target {
        InspectorAppearanceTarget::Live(part) => {
            let Some(gid) = world
                .resource::<lunco_api::registry::ApiEntityRegistry>()
                .api_id_for(part)
            else {
                report_inspector_error(world, "The selected surface has no live API identity");
                return;
            };
            world.trigger(lunco_scene_authoring::properties::SetObjectProperty {
                entity_id: gid.get(),
                property: "shader".into(),
                value: path.into(),
                intent: EditIntent::Interactive,
            });
        }
        InspectorAppearanceTarget::Usd { part, lease } => {
            let Some(prim) = validated_preview_prim(world, part, &lease) else {
                return;
            };
            match lunco_scene_authoring::properties::shader_assignment_ops(
                world,
                &prim,
                lease.edit_target,
                path,
            ) {
                Ok(ops) => world.trigger(ApplyUsdOps {
                    doc_id: lease.doc,
                    parent_gen: Some(lease.generation),
                    label: "Assign USD shader".into(),
                    ops,
                }),
                Err(error) => report_inspector_error(world, error),
            }
        }
    }
}

/// The asset path of `part`'s current shader (read via [`PanelCtx`]), or `None` if
/// it isn't using one. The path IS the intent — no material lookup.
fn current_shader_path(ctx: &PanelCtx, part: Entity) -> Option<String> {
    let look = ctx.get::<ShaderLook>(part)?;
    (!look.shader.is_empty())
        .then(|| lunco_scene_authoring::shader_doc::canonical_shader_path(&look.shader))
}

/// Install through the typed command owner and bind only its successful source.
fn install_and_apply<E>(world: &mut World, target: InspectorAppearanceTarget, command: E)
where
    E: bevy::ecs::event::Event,
    for<'a> E::Trigger<'a>: Default,
{
    let id = world
        .resource_mut::<lunco_api::executor::ApiIdCounter>()
        .next_id();
    let mut context = lunco_core::ActiveCommandId::default();
    context.set_with_origin(
        id,
        Some(lunco_core::CommandOrigin::LocalUser {
            session_id: lunco_command_contracts::SessionId::LOCAL,
        }),
    );
    lunco_api::executor::trigger_command_with_context(world, command, context, None);
    let source = match world.resource::<lunco_core::CommandResults>().get(id) {
        Some(lunco_core::CommandOutcome::Succeeded(ack)) => ack
            .data
            .as_ref()
            .and_then(|data| data.get("source_uri"))
            .and_then(|value| value.as_str())
            .map(str::to_owned)
            .ok_or_else(|| "Shader installation omitted its source identity".to_owned()),
        Some(lunco_core::CommandOutcome::Failed(message)) => Err(message.clone()),
        Some(lunco_core::CommandOutcome::Rejected(reason)) => Err(reason.to_string()),
        _ => Err("Shader installation did not report completion".into()),
    };
    match source {
        Ok(path) => swap_shader_on_entity(world, target, &path),
        Err(error) => report_inspector_error(world, error),
    }
}

fn create_and_apply(
    world: &mut World,
    target: InspectorAppearanceTarget,
    name: &str,
    template: &str,
) {
    install_and_apply(
        world,
        target,
        lunco_scene_authoring::properties::CreateShader {
            name: name.to_owned(),
            template: template.to_owned(),
            source: String::new(),
            target: 0,
        },
    );
}

fn import_and_apply(world: &mut World, target: InspectorAppearanceTarget, source: &str) {
    install_and_apply(
        world,
        target,
        lunco_scene_authoring::properties::ImportShader {
            source_path: source.to_owned(),
            name: String::new(),
            target: 0,
        },
    );
}

/// A preview holds edited values until the user applies or discards them.
/// Keying the draft by preview, layer, generation and part fences selection and reload.
#[derive(Resource)]
pub(crate) struct PreviewAppearanceDraft<T: Send + Sync + 'static>(Option<(String, T)>);

impl<T: Send + Sync + 'static> Default for PreviewAppearanceDraft<T> {
    fn default() -> Self {
        Self(None)
    }
}
impl<T: Send + Sync + 'static> lunco_core::SceneResource for PreviewAppearanceDraft<T> {}

#[derive(Clone, PartialEq)]
pub(crate) struct PbrFields {
    base: [f32; 3],
    alpha: f32,
    emissive: [f32; 3],
    metallic: f32,
    roughness: f32,
    ior: f32,
    double_sided: bool,
}

/// Reflected schemas keyed by shader asset, so each loaded WESL source is
/// parsed once — not once per frame while the shader section is open. The
/// `(ptr, len)` pair fingerprints the source `Cow`; a hot-reload swaps the
/// allocation, so the entry re-parses. This crate cannot name the render
/// side's `ShaderSchemas` cache (the Cargo.toml render gate), so it keeps
/// its own.
#[derive(Resource, Default)]
pub(crate) struct ShaderSchemaCache {
    #[allow(clippy::type_complexity)]
    map: std::collections::HashMap<
        bevy::asset::AssetId<bevy::shader::Shader>,
        (
            (usize, usize),
            Option<std::sync::Arc<lunco_materials::ParamSchema>>,
        ),
    >,
}

/// Shared schema entries follow their shader asset's lifetime, including while
/// the Inspector is hidden. A modified asset must not reuse a cached schema.
pub(crate) fn retire_shader_schemas(
    mut events: MessageReader<AssetEvent<bevy::shader::Shader>>,
    mut cache: ResMut<ShaderSchemaCache>,
) {
    for event in events.read() {
        if let AssetEvent::Removed { id } | AssetEvent::Modified { id } = event {
            cache.map.remove(id);
        }
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;

    #[test]
    fn scene_lifecycle_shader_cache_follows_assets_without_painting() {
        use std::sync::Arc;
        let mut app = App::new();
        app.add_message::<AssetEvent<bevy::shader::Shader>>()
            .init_resource::<ShaderSchemaCache>()
            .add_systems(Update, retire_shader_schemas);
        let shader = bevy::asset::AssetId::default();
        let shared = bevy::asset::AssetId::Uuid {
            uuid: bevy::asset::uuid::Uuid::from_u128(1),
        };
        let schema = Arc::new(lunco_materials::ParamSchema::default());
        let weak = Arc::downgrade(&schema);
        let shared_schema = Arc::new(lunco_materials::ParamSchema::default());
        let shared_weak = Arc::downgrade(&shared_schema);
        app.world_mut()
            .resource_mut::<ShaderSchemaCache>()
            .map
            .extend([
                (shader, ((0, 0), Some(schema))),
                (shared, ((1, 1), Some(shared_schema))),
            ]);
        app.world_mut()
            .write_message(AssetEvent::Added { id: shader });
        app.update();
        assert!(weak.upgrade().is_some());
        app.world_mut()
            .write_message(AssetEvent::Modified { id: shader });
        app.update();
        assert!(
            weak.upgrade().is_none(),
            "modified shader releases its schema"
        );
        assert!(
            shared_weak.upgrade().is_some(),
            "unrelated live shader remains cached"
        );
        app.world_mut()
            .write_message(AssetEvent::Removed { id: shared });
        app.update();
        assert!(
            shared_weak.upgrade().is_none(),
            "removed shader releases its schema"
        );
        assert!(app.world().resource::<ShaderSchemaCache>().map.is_empty());
    }
}

/// The reflected [`ParamSchema`](lunco_materials::ParamSchema) of a shader asset
/// path — parsed from the loaded WESL source, so the editor derives its widgets from
/// the *shader* rather than from a material (or a hardcoded table).
///
/// `None` while the shader is still loading, or if it declares no `Material` struct.
fn shader_schema_of(
    ctx: &mut PanelCtx,
    path: &str,
) -> Option<std::sync::Arc<lunco_materials::ParamSchema>> {
    if path.is_empty() {
        return None;
    }
    let path = match lunco_assets_core::asset_path::load_asset_path(path, None, None, None) {
        Ok(path) => path,
        Err(error) => {
            warn!("invalid inspector shader address: {error}");
            return None;
        }
    };
    let handle = ctx
        .resource::<AssetServer>()?
        .load::<bevy::shader::Shader>(path);
    let id = handle.id();
    let cached = ctx.resource_scope(|ctx, cache: &mut ShaderSchemaCache| {
        let shaders = ctx.resource::<Assets<bevy::shader::Shader>>()?;
        let src = match &shaders.get(id)?.source {
            bevy::shader::Source::Wesl(s) => s.as_ref(),
            _ => return None,
        };
        let key = (src.as_ptr() as usize, src.len());
        if let Some((k, schema)) = cache.map.get(&id) {
            if *k == key {
                return schema.clone();
            }
        }
        let schema = lunco_materials::ParamSchema::parse(src).map(std::sync::Arc::new);
        cache.map.insert(id, (key, schema.clone()));
        schema
    });
    cached.unwrap_or_default()
}

fn apply_usd_path_attribute_change(
    world: &mut World,
    entity: Entity,
    prim_path: String,
    name: &str,
    type_name: &str,
    value: String,
) {
    if let Some((doc, edit_target, generation)) = authoring_context(world, entity) {
        let op = UsdOp::SetAttribute {
            edit_target,
            path: prim_path,
            name: name.to_string(),
            type_name: type_name.to_string(),
            value,
        };
        world.trigger(ApplyUsdOp {
            doc_id: doc,
            parent_gen: Some(generation),
            op,
        });
    }
}

/// Lower a staged non-component attribute edit to the generic direct command
/// used by Rhai and API callers. Component parameter edits use the proposal
/// path in [`usd_parameters_section`] so their review state stays visible.
fn apply_usd_attribute_batch_change(
    world: &mut World,
    entity: Entity,
    edits: Vec<(String, String, String)>,
) {
    let Some((doc, edit_target, generation)) = authoring_context(world, entity) else {
        return;
    };
    let Some(prim_path) = world
        .get::<UsdPrimPath>(entity)
        .map(|prim| prim.path.clone())
    else {
        return;
    };
    if edits.is_empty() {
        return;
    }
    let ops = edits
        .into_iter()
        .map(|(name, type_name, value)| UsdOp::SetAttribute {
            edit_target: edit_target.clone(),
            path: prim_path.clone(),
            name,
            type_name,
            value,
        })
        .collect();
    world.trigger(lunco_usd_core::commands::ApplyUsdOps {
        doc_id: doc,
        parent_gen: Some(generation),
        label: "Edit USD parameters".to_string(),
        ops,
    });
}

/// Dispatch a `UsdOp::SetVariantSelection` — choose which variant of `set` the
/// prim composes with from the typed request observer.
///
/// Coarse by nature: value resolution re-composes the prim's whole subtree, so
/// the projection rebuilds instead of replaying incrementally
/// (`op_needs_rebuild`). That is the point — a variant can add and remove
/// prims, not just change values. It still journals, replicates and undoes like
/// every other op, and the author is read-modify-write so selecting one set
/// never drops a sibling set's selection.
fn apply_usd_variant_selection(
    world: &mut World,
    entity: Entity,
    prim_path: String,
    set: String,
    variant: String,
) {
    if let Some((doc, edit_target, generation)) = authoring_context(world, entity) {
        let op = UsdOp::SetVariantSelection {
            edit_target,
            path: prim_path,
            variant_set: set,
            variant,
        };
        world.trigger(ApplyUsdOp {
            doc_id: doc,
            parent_gen: Some(generation),
            op,
        });
    }
}

/// Dispatch a `UsdOp::SetAttribute` to write changes back to the USD
/// document from the typed request observer.
fn apply_usd_attribute_change(
    world: &mut World,
    entity: Entity,
    name: &str,
    type_name: &str,
    value: String,
) {
    if let Some(prim) = world.get::<UsdPrimPath>(entity).cloned() {
        apply_usd_path_attribute_change(world, entity, prim.path, name, type_name, value);
    }
}
