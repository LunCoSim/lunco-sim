//! Render readiness and the recording contract: which surfaces a capture waits for and when they are drawn.

use super::*;

/// Twin-authored capture contract for runtime surfaces.
///
/// The global UI manifest describes reusable presentation assets only. The
/// active Twin's `runtime.ui.recording` policy returns stable surface IDs for
/// the current capture. The recorder consumes the readiness status below; it
/// does not know what a surface represents.
#[derive(Resource, Debug, Default)]
pub(crate) struct RuntimeUiRecordingContract {
    pub(crate) required_namespaces: HashSet<String>,
    pub(crate) manifest_id: Option<u64>,
    pub(crate) exposure_revision: u64,
    pub(crate) hook_generation: u64,
    pub(crate) recording_active: bool,
    pub(crate) error: Option<String>,
}

/// Host-provided capture mode for the generic runtime UI layer.
///
/// The host mirrors its recorder's active state into this resource. Keeping the
/// recorder type out of this crate prevents the reusable UI mechanism from
/// depending on screenshot/video implementation details.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RuntimeUiCaptureState {
    /// Whether the host is currently preparing an offline capture.
    pub active: bool,
}

/// Acknowledgement from the render extraction boundary. Main-world layout is
/// not enough to arm offline capture: the render world must have extracted at
/// least one visible UI node for every required surface in the current
/// presentation generation. This is the presentation event the recorder
/// consumes indirectly through [`StatusBus`].
#[derive(Resource, Clone, Copy, Debug, Default)]
pub(crate) struct RuntimeUiRenderState {
    pub extracted_generation: u64,
    pub extracted_surface_count: u32,
}

/// Monotonic identity for a required runtime UI presentation lifecycle.
///
/// Exposure revisions describe changing values inside an already-mounted
/// retained tree. They are deliberately not used as a render acknowledgement
/// key because a live surface can update every frame. This generation changes
/// only when a required surface becomes visible and ready, so a new render
/// submission can be matched to the presentation that needs to be captured.
#[derive(Resource, Debug, Default)]
pub(crate) struct RuntimeUiPresentationGeneration {
    pub(crate) next: u64,
}

impl RuntimeUiPresentationGeneration {
    pub(crate) fn start_if_visible(&mut self, surface: &mut RuntimeUiSurface, visible: bool) {
        if visible && !surface.presentation_visible {
            self.next = self
                .next
                .checked_add(1)
                .expect("runtime UI presentation generation exhausted");
            surface.presentation_generation = self.next;
        }
        surface.presentation_visible = visible;
    }
}

/// Render-world handoff for the presentation acknowledgement. The extraction
/// phase fills `extracted_generation`; the render schedule promotes it only
/// after the UI render set has submitted the frame. The next extraction copies
/// that submitted generation back to the simulation world.
#[derive(Resource, Debug, Default)]
pub(crate) struct RuntimeUiRenderAck {
    pub(crate) extracted_generation: u64,
    pub(crate) extracted_surface_count: u32,
    pub(crate) submitted_generation: u64,
    pub(crate) submitted_surface_count: u32,
    pub(crate) visible_exposure_revision: u64,
    pub(crate) visible_namespaces: HashSet<String>,
}

/// Resolve the active Twin's typed capture contract once per exposure/policy
/// revision. A normal interactive session has no contract; when the recorder
/// becomes active the Twin policy may select any currently visible surfaces by
/// stable authored ID.
pub(crate) fn update_runtime_ui_recording_contract(
    time: Res<Time<Real>>,
    exposures: Res<EngineExposures>,
    manifest_state: Res<RuntimeUiManifestState>,
    recording: Option<Res<RuntimeUiCaptureState>>,
    layout: Option<Res<WorkbenchSnapshot>>,
    gates: Option<Res<RuntimeUiGates>>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    mut contract: ResMut<RuntimeUiRecordingContract>,
    hooks: Res<lunco_hooks::HookRegistry>,
) {
    let recording_active = recording.is_some_and(|state| state.active);
    let manifest_id = manifest_state.applied;
    let hook_generation = hooks.generation();
    if contract.manifest_id == manifest_id
        && contract.exposure_revision == exposures.revision
        && contract.hook_generation == hook_generation
        && contract.recording_active == recording_active
        && !manifest_state.is_changed()
        && !layout.as_ref().is_some_and(|layout| layout.is_changed())
        && !gates.as_ref().is_some_and(|gates| gates.is_changed())
        && !workspace
            .as_ref()
            .is_some_and(|workspace| workspace.is_changed())
    {
        return;
    }

    contract.manifest_id = manifest_id;
    contract.exposure_revision = exposures.revision;
    contract.hook_generation = hook_generation;
    contract.recording_active = recording_active;
    contract.required_namespaces.clear();
    contract.error = None;
    // A take of the scene alone waits for no surface.
    let scene_alone = gates
        .as_ref()
        .is_some_and(|gates| gates.audience == RuntimeUiAudience::Scene);
    if !recording_active || scene_alone {
        return;
    }

    let Some(manifest) = manifest_state.manifest() else {
        return;
    };
    let all_surface_ids = manifest
        .surfaces
        .iter()
        .map(|surface| HookValue::str(surface.id.clone()))
        .collect();
    let visible_surface_ids = manifest
        .surfaces
        .iter()
        .filter(|surface| {
            manifest_state
                .hud_visibility(
                    surface,
                    &exposures,
                    layout.as_deref(),
                    gates.as_deref(),
                    workspace.as_deref(),
                )
                .visible()
        })
        .map(|surface| HookValue::str(surface.id.clone()))
        .collect();
    let facts = HookValue::map([
        ("all_surface_ids", HookValue::Array(all_surface_ids)),
        ("visible_surface_ids", HookValue::Array(visible_surface_ids)),
        ("recording_active", HookValue::Bool(true)),
    ]);

    let result = hooks.invoke_with_context(
        "runtime.ui.recording",
        &[facts],
        runtime_ui_recording_context(&time),
    );
    let Some(result) = result else {
        return;
    };
    let ids = match result {
        Ok(HookValue::Array(ids)) => ids,
        Ok(value) => {
            contract.error = Some(format!(
                "recording policy returned {value:?}; expected an array of surface IDs"
            ));
            return;
        }
        Err(error) => {
            contract.error = Some(format!("recording policy failed: {error}"));
            return;
        }
    };

    let mut selected = HashSet::new();
    for id in ids {
        let Some(id) = id.as_str() else {
            contract.error = Some("recording policy returned a non-string surface ID".into());
            contract.required_namespaces.clear();
            return;
        };
        let Some(surface) = manifest.surfaces.iter().find(|surface| surface.id == id) else {
            contract.error = Some(format!("recording policy selected unknown surface `{id}`"));
            contract.required_namespaces.clear();
            return;
        };
        if !manifest_state
            .hud_visibility(
                surface,
                &exposures,
                layout.as_deref(),
                gates.as_deref(),
                workspace.as_deref(),
            )
            .visible()
        {
            contract.error = Some(format!("recording policy selected hidden surface `{id}`"));
            contract.required_namespaces.clear();
            return;
        }
        if !selected.insert(id.to_owned()) {
            contract.error = Some(format!("recording policy selected `{id}` more than once"));
            contract.required_namespaces.clear();
            return;
        }
        contract.required_namespaces.insert(
            surface
                .workspace
                .as_ref()
                .and_then(|workspace_definition| {
                    selected_workspace_page_definition(workspace_definition, workspace.as_deref())
                })
                .map(|page| page.namespace.clone())
                .unwrap_or_else(|| surface.namespace.clone()),
        );
    }
}

pub(crate) fn runtime_ui_recording_context(
    time: &Time<Real>,
) -> lunco_core::RuntimeExecutionContext {
    lunco_core::RuntimeExecutionContext {
        target_twin_id: None,
        route: Some(lunco_core::RuntimeRoute::application(
            lunco_core::RuntimeCycle::Ui,
        )),
        phase: lunco_core::RuntimePhase::Preparation,
        clock: lunco_core::RuntimeClock::Application,
        time_seconds: Some(time.elapsed_secs_f64()),
        delta_seconds: Some(time.delta_secs_f64()),
        sequence: None,
        producer: None,
    }
}

/// Label of the runtime UI item in presentation readiness.
pub(crate) const RUNTIME_UI_READINESS_LABEL: &str = "runtime UI";

/// Report visible runtime UI surfaces that are not yet mounted and laid out as
/// a presentation-readiness fact. The mount pass mounts every surface whose
/// exposure is visible and which its setting, gates and placement allow, so an
/// unmounted surface is one presentation does not want now. A mounted surface
/// counts while the presentation system shows it and it has no layout yet.
pub(crate) fn report_runtime_ui_mount_readiness(
    manifest_state: Res<RuntimeUiManifestState>,
    exposures: Res<EngineExposures>,
    roots: Query<(&RuntimeUiSurface, &Visibility, Option<&ComputedNode>)>,
    readiness: Option<ResMut<lunco_readiness::presentation::PresentationReadiness>>,
    hooks: Res<lunco_hooks::HookRegistry>,
) {
    use lunco_readiness::presentation::kinds::UI_MOUNT;
    let Some(mut readiness) = readiness else {
        return;
    };
    let mut waiting = Vec::new();
    if manifest_state.rebuild_pending {
        waiting.push("applying the runtime UI manifest".to_owned());
    }
    for (surface, visibility, node) in &roots {
        let visible = exposures
            .surfaces
            .get(&surface.namespace)
            .is_some_and(|exposure| exposure.visible);
        let laid_out = node.is_some_and(|node| {
            node.size.x.is_finite()
                && node.size.y.is_finite()
                && node.size.x > 0.0
                && node.size.y > 0.0
        });
        if visible && surface.mounted && matches!(*visibility, Visibility::Visible) && !laid_out {
            waiting.push(surface.layout_id.clone());
        }
    }
    if waiting.is_empty() {
        if readiness.is_pending(UI_MOUNT, RUNTIME_UI_READINESS_LABEL) {
            readiness.resolve(UI_MOUNT, RUNTIME_UI_READINESS_LABEL);
        }
    } else {
        waiting.sort();
        readiness.report(
            &hooks,
            UI_MOUNT,
            RUNTIME_UI_READINESS_LABEL,
            &format!("not yet mounted: {}", waiting.join(", ")),
        );
    }
}

/// Mirror the Twin-owned recording contract onto the workbench status bus.
///
/// Readiness is evaluated at the end of Bevy's UI lifecycle. The root must have
/// passed target-camera propagation and layout, and the retained presentation
/// must have been submitted by the render world. The recorder can therefore
/// consume one semantic state transition instead of guessing how many render
/// passes a retained UI needs.
pub(crate) fn report_runtime_ui_readiness(
    exposures: Res<EngineExposures>,
    contract: Res<RuntimeUiRecordingContract>,
    mut presentation_generation: ResMut<RuntimeUiPresentationGeneration>,
    mut roots: Query<(
        Entity,
        &mut RuntimeUiSurface,
        &Visibility,
        Option<&TemplateProperties>,
        Option<&UiTargetCamera>,
        Option<&ComputedUiTargetCamera>,
        Option<&ComputedUiRenderTargetInfo>,
        Option<&ComputedNode>,
    )>,
    pending_images: Query<(Entity, &RuntimeUiImagePending)>,
    parents: Query<&ChildOf>,
    render_state: Option<Res<RuntimeUiRenderState>>,
    bus: Option<ResMut<lunco_status_core::status_bus::StatusBus>>,
) {
    let Some(mut bus) = bus else { return };

    if let Some(error) = &contract.error {
        bus.push(
            lunco_status_core::status_bus::RUNTIME_UI_SOURCE,
            lunco_status_core::status_bus::StatusLevel::Error,
            format!("runtime UI recording policy rejected: {error}"),
        );
        bus.remove_progress(lunco_status_core::status_bus::RUNTIME_UI_SOURCE);
        return;
    }

    let mut required = 0usize;
    let mut ready = 0usize;
    let mut current_generation = 0u64;
    let mut pending_details = Vec::new();
    let mut image_waits = HashMap::<Entity, Vec<String>>::new();
    for (entity, pending) in &pending_images {
        let mut current = entity;
        loop {
            if roots.contains(current) {
                image_waits
                    .entry(current)
                    .or_default()
                    .push(pending.0.clone());
                break;
            }
            let Ok(parent) = parents.get(current) else {
                break;
            };
            current = parent.parent();
        }
    }
    for (
        entity,
        mut surface,
        visibility,
        properties,
        target_camera,
        computed_camera,
        render_target,
        computed_node,
    ) in &mut roots
    {
        let exposure_visible = exposures
            .surfaces
            .get(&surface.namespace)
            .is_some_and(|exposure| exposure.visible);
        let capture_required = contract.required_namespaces.contains(&surface.namespace);
        if !capture_required || !exposure_visible {
            // Only write a real transition: an identical write marks every
            // ordinary surface changed on every frame.
            if surface.presentation_ready || surface.presentation_visible {
                surface.presentation_ready = false;
                surface.presentation_visible = false;
            }
            continue;
        }
        required += 1;
        let target_ready = target_camera.is_some()
            && computed_camera.is_some_and(|camera| camera.get().is_some())
            && render_target.is_some_and(|target| {
                let size = target.physical_size();
                size.x > 0 && size.y > 0
            });
        let layout_ready = computed_node.is_some_and(|node| {
            node.size.x.is_finite()
                && node.size.y.is_finite()
                && node.size.x > 0.0
                && node.size.y > 0.0
        });
        let initial_presentation_ready = surface.mounted
            && surface.applied_placement.is_some()
            && properties.is_some()
            && surface.has_projected_exposure
            && target_ready
            && layout_ready;
        let presentation_ready = !image_waits.contains_key(&entity)
            && (surface.presentation_ready || initial_presentation_ready);
        if surface.presentation_ready != presentation_ready {
            surface.presentation_ready = presentation_ready;
        }
        let surface_ready =
            surface.presentation_ready && matches!(*visibility, Visibility::Visible);
        if !surface_ready {
            if let Some(images) = image_waits.get(&entity) {
                pending_details.push(format!(
                    "{}: waiting for images {images:?}",
                    surface.layout_id
                ));
            }
            pending_details.push(format!(
                "{}: mounted={} placement={} properties={} projected={} target={} layout={}",
                surface.layout_id,
                surface.mounted,
                surface.applied_placement.is_some(),
                properties.is_some(),
                surface.has_projected_exposure,
                target_ready,
                layout_ready,
            ));
        }
        if surface.presentation_visible != surface_ready {
            presentation_generation.start_if_visible(&mut surface, surface_ready);
        }
        if surface_ready {
            ready += 1;
            current_generation = current_generation.max(surface.presentation_generation);
        }
    }

    let render_ready = required == 0
        || render_state.is_some_and(|state| {
            state.extracted_generation == current_generation
                && state.extracted_surface_count == required as u32
        });
    if required == 0 || (ready == required && render_ready) {
        bus.remove_progress(lunco_status_core::status_bus::RUNTIME_UI_SOURCE);
    } else {
        let message = if ready < required {
            format!(
                "mounting recorded UI surfaces {ready}/{required}: {}",
                pending_details.join("; ")
            )
        } else {
            "waiting for recorded UI render extraction".to_string()
        };
        bus.set_progress(
            lunco_status_core::status_bus::RUNTIME_UI_SOURCE,
            message,
            ready as u64,
            required as u64,
        );
    }
}

/// Observe the actual Bevy UI extraction boundary. `ExtractedUiNodes` is
/// populated only after target-camera propagation, layout, HUI/Flair styling,
/// and the UI extraction systems have all run. A positive acknowledgement here
/// lets the main-world readiness gate arm capture without a warm-up frame or a
/// discarded probe.
pub(crate) fn acknowledge_runtime_ui_render_extraction(
    mut main_world: ResMut<MainWorld>,
    extracted_nodes: Res<bevy::ui_render::ExtractedUiNodes>,
    mut render_ack: ResMut<RuntimeUiRenderAck>,
) {
    // EngineExposures already owns the invalidation boundary for visibility;
    // do not clone every visible namespace on every render extraction.
    let exposure_revision = main_world
        .get_resource::<EngineExposures>()
        .map_or(0, |exposures| exposures.revision);
    if render_ack.visible_exposure_revision != exposure_revision {
        render_ack.visible_namespaces = main_world
            .get_resource::<EngineExposures>()
            .map(|exposures| {
                exposures
                    .surfaces
                    .iter()
                    .filter(|(_, exposure)| exposure.visible)
                    .map(|(namespace, _)| namespace.clone())
                    .collect()
            })
            .unwrap_or_default();
        render_ack.visible_exposure_revision = exposure_revision;
    }
    let required_namespaces = main_world
        .get_resource::<RuntimeUiRecordingContract>()
        .map(|contract| contract.required_namespaces.clone())
        .unwrap_or_default();

    let (required_roots, presentation_ready_roots, presentation_generation) = {
        let mut roots = main_world.query::<(Entity, &RuntimeUiSurface)>();
        let mut required_roots = EntityHashSet::default();
        let mut presentation_ready_roots = 0;
        let mut presentation_generation = 0;
        for (entity, surface) in roots.iter(&main_world) {
            if required_namespaces.contains(&surface.namespace)
                && render_ack.visible_namespaces.contains(&surface.namespace)
            {
                required_roots.insert(entity);
                if surface.presentation_ready && surface.presentation_visible {
                    presentation_ready_roots += 1;
                    presentation_generation =
                        presentation_generation.max(surface.presentation_generation);
                }
            }
        }
        (
            required_roots,
            presentation_ready_roots,
            presentation_generation,
        )
    };

    // The acknowledgement exists only for authored surfaces that participate
    // in offline capture. Normal runtime HUDs are visible without this
    // cross-world proof, and scenes without an active recording surface have
    // no presentation contract to validate. Avoid traversing every extracted
    // UI node in those steady-state frames.
    if required_roots.is_empty() {
        render_ack.extracted_generation = 0;
        render_ack.extracted_surface_count = 0;
        return;
    }

    let mut extracted_roots = EntityHashSet::default();
    let mut parents = main_world.query::<&ChildOf>();
    for (main_entity, _) in &extracted_nodes.uinodes {
        let mut current = main_entity.id();
        loop {
            if required_roots.contains(&current) {
                extracted_roots.insert(current);
                break;
            }
            let Ok(child_of) = parents.get(&main_world, current) else {
                break;
            };
            current = child_of.parent();
        }
    }

    let all_extracted = presentation_ready_roots == required_roots.len()
        && extracted_roots.len() == required_roots.len();
    render_ack.extracted_generation = if all_extracted {
        presentation_generation
    } else {
        0
    };
    render_ack.extracted_surface_count = if all_extracted {
        required_roots.len() as u32
    } else {
        0
    };
}

/// Copy the previous render submission acknowledgement into the simulation
/// world. This runs in extraction before this frame's UI nodes are built, so a
/// recorder start can only observe a completed prior presentation.
pub(crate) fn publish_runtime_ui_render_ack(
    mut main_world: ResMut<MainWorld>,
    render_ack: Res<RuntimeUiRenderAck>,
) {
    if let Some(mut state) = main_world.get_resource_mut::<RuntimeUiRenderState>() {
        state.extracted_generation = render_ack.submitted_generation;
        state.extracted_surface_count = render_ack.submitted_surface_count;
    }
}

/// Mark the UI presentation generation submitted once Bevy's render schedule
/// has completed its render set.
pub(crate) fn acknowledge_runtime_ui_render_submission(mut render_ack: ResMut<RuntimeUiRenderAck>) {
    render_ack.submitted_generation = render_ack.extracted_generation;
    render_ack.submitted_surface_count = render_ack.extracted_surface_count;
}

/// Install the cross-world presentation acknowledgement after Bevy has
/// extracted all authored UI nodes for the current render frame.
pub(crate) fn install_runtime_ui_render_readiness(app: &mut App) {
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render_app.init_resource::<RuntimeUiRenderAck>();
    render_app.add_systems(
        ExtractSchedule,
        publish_runtime_ui_render_ack.before(bevy::ui_render::RenderUiSystems::ExtractCameraViews),
    );
    render_app.add_systems(
        ExtractSchedule,
        acknowledge_runtime_ui_render_extraction
            .after(bevy::ui_render::RenderUiSystems::ExtractDebug),
    );
    render_app.add_systems(
        Render,
        acknowledge_runtime_ui_render_submission.after(RenderSystems::Render),
    );
}
