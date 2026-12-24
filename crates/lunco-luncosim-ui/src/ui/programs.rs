//! Programs panel: discover source-backed programs and attach them through the
//! typed USD authoring command.
//!
//! The panel, `assets/ui/programs.html`, is a front end for [`lunco_usd_core::commands::AttachProgram`]. It never writes
//! ECS marker components and it never creates a second simulation path. A
//! discovered source with no contract is still attachable as an effects-only
//! program; the author must then declare ports and wires through the USD editor,
//! Rhai, or the HTTP command surface before it becomes a scalar co-simulation
//! participant.

use bevy::prelude::*;
use bevy_egui::{EguiContexts, egui};
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_ui::RuntimeUiForms;
use lunco_usd_bevy_scene::UsdPrimPath;
use lunco_usd_core::program::{ProgramAttachSpec, ProgramInput, ProgramOutput};
use lunco_usd_document::document::LayerId;
use lunco_workbench_core::{PanelId, WorkbenchSnapshot};
use serde::Deserialize;
use std::sync::Arc;

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct ProgramContractManifest {
    #[serde(rename = "kind")]
    _kind: String,
    programs: Vec<ProgramContract>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct ProgramContract {
    source_asset: String,
    #[serde(default)]
    inputs: Vec<ProgramInputContract>,
    #[serde(default)]
    outputs: Vec<ProgramOutputContract>,
    #[serde(default)]
    realtime_safe: bool,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct ProgramInputContract {
    name: String,
    type_name: String,
    #[serde(default)]
    default_value: Option<f64>,
    #[serde(default)]
    connection: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct ProgramOutputContract {
    name: String,
    type_name: String,
    #[serde(default)]
    connections: Vec<String>,
}

/// A discovered program source that can be offered by the palette.
#[derive(Debug, Clone, PartialEq)]
struct ProgramChoice {
    /// Stable source reference used for authored attachment.
    pub asset_path: String,
    /// Human-readable source location, separate from canonical identity.
    pub display_path: String,
    /// Display label derived from the discovered path.
    pub label: String,
    /// Source extension without the dot.
    pub extension: String,
    /// Optional authored port contract for this source.
    contract: Option<ProgramContract>,
}

impl ProgramChoice {
    fn language_label(&self) -> &'static str {
        match self.extension.as_str() {
            "mo" => "Modelica",
            "py" => "Python",
            "rhai" => "Rhai",
            _ => "Program",
        }
    }

    /// Whether this build has the program's language.
    fn runs_here(&self) -> bool {
        cfg!(feature = "python") || self.extension != "py"
    }

    fn source_asset(&self) -> String {
        lunco_assets_core::engine_asset_uri(&self.asset_path)
    }

    fn program_name(&self) -> String {
        self.asset_path
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .rsplit_once('.')
            .map(|(stem, _)| stem)
            .unwrap_or_default()
            .to_string()
    }

    fn attachment_spec(&self, host_path: &str) -> ProgramAttachSpec {
        let host = host_path.trim_end_matches('/');
        let mut spec = ProgramAttachSpec {
            edit_target: LayerId::root(),
            host_path: host.to_string(),
            name: self.program_name(),
            source_asset: self.source_asset(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            realtime_safe: false,
        };

        if let Some(contract) = &self.contract {
            spec.inputs = contract
                .inputs
                .iter()
                .map(|input| ProgramInput {
                    name: input.name.clone(),
                    type_name: input.type_name.clone(),
                    default_value: input.default_value,
                    connection: input
                        .connection
                        .as_deref()
                        .map(|connection| connection.replace("{host}", host)),
                })
                .collect();
            spec.outputs = contract
                .outputs
                .iter()
                .map(|output| ProgramOutput {
                    name: output.name.clone(),
                    type_name: output.type_name.clone(),
                    connections: output
                        .connections
                        .iter()
                        .map(|connection| connection.replace("{host}", host))
                        .collect(),
                })
                .collect();
            spec.realtime_safe = contract.realtime_safe;
        }

        spec
    }
}

/// Discovered model sources. The resource is rebuilt from the authoritative
/// asset manifest and open-Twin registry, never from a second hardcoded list.
#[derive(Resource, Default)]
struct ProgramCatalog {
    pub ready: bool,
    pub error: Option<String>,
    pub entries: Arc<Vec<ProgramChoice>>,
    contracts_ready: bool,
    contracts_error: Option<String>,
    contracts: Vec<ProgramContract>,
}

/// Which program the next scene click will attach.
#[derive(Resource, Default, Debug, Clone, PartialEq)]
enum AttachState {
    /// Scene clicks retain their normal behavior.
    #[default]
    Idle,
    /// The selected source will be attached to the next selectable USD prim.
    Pending(ProgramChoice),
}

/// Publish the program source projection from the shared catalog listing.
fn drain_program_catalog(
    mut scan: ResMut<lunco_scene_catalog::catalog::CatalogScan>,
    mut catalog: ResMut<ProgramCatalog>,
) {
    let Some(result) = lunco_scene_catalog::catalog::take_program_listing(&mut scan) else {
        return;
    };
    match result {
        Ok((manifest_ready, assets)) => {
            catalog.ready = manifest_ready;
            catalog.error = None;
            let mut entries: Vec<_> = assets
                .into_iter()
                .filter_map(|asset| {
                    let extension = asset.rel.rsplit_once('.')?.1.to_string();
                    Some(ProgramChoice {
                        asset_path: asset.source_uri,
                        display_path: asset.twin_display_name.as_ref().map_or_else(
                            || asset.rel.clone(),
                            |name| format!("{name} / {}", asset.rel),
                        ),
                        label: asset
                            .rel
                            .rsplit('/')
                            .next()
                            .unwrap_or(&asset.rel)
                            .rsplit_once('.')
                            .map_or_else(
                                || asset.rel.clone(),
                                |(stem, _)| lunco_core::humanize_identifier(stem),
                            ),
                        extension,
                        contract: None,
                    })
                })
                .collect();
            let mut counts = std::collections::HashMap::new();
            for entry in &entries {
                *counts.entry(entry.label.clone()).or_insert(0usize) += 1;
            }
            for entry in &mut entries {
                if counts.get(&entry.label).is_some_and(|count| *count > 1) {
                    entry.label = format!("{} · {}", entry.label, entry.display_path);
                }
            }
            entries.sort_by(|a, b| a.asset_path.cmp(&b.asset_path));
            catalog.entries = Arc::new(entries);
            apply_program_contracts(&mut catalog);
        }
        Err(error) => {
            catalog.ready = false;
            catalog.entries = Arc::default();
            catalog.error = Some(error.to_string());
        }
    }
}

/// Load authored program contracts through the shared text-asset catalog and
/// attach them to the discovered source choices. A source without a contract
/// remains a valid generic effects-only program; a malformed contract is
/// reported without preventing unrelated sources from being listed.
fn sync_program_contracts(
    text_catalog: Option<Res<lunco_assets_runtime::TextAssetCatalog>>,
    text_assets: Option<Res<Assets<lunco_assets_runtime::TextAsset>>>,
    asset_server: Option<Res<AssetServer>>,
    mut catalog: ResMut<ProgramCatalog>,
) {
    if catalog.contracts_ready {
        return;
    }
    let (Some(text_catalog), Some(text_assets), Some(asset_server)) =
        (text_catalog, text_assets, asset_server)
    else {
        return;
    };
    if !text_catalog.ready() {
        return;
    }

    let role = lunco_twin::DocumentRole::ProgramContracts;
    let outcome = match text_catalog.engine_document(role) {
        None => Err(format!(
            "{} declares no {role} document",
            lunco_twin::ENGINE_DOCUMENTS_FILENAME
        )),
        Some(entry) => match text_assets.get(&entry.handle) {
            Some(asset) => role
                .check_kind(&entry.declared, &asset.text)
                .and_then(|()| {
                    serde_json::from_str::<ProgramContractManifest>(&asset.text).map_err(|error| {
                        format!(
                            "{}: invalid program contract manifest: {error}",
                            entry.declared
                        )
                    })
                }),
            None if asset_server
                .get_load_state(entry.handle.id())
                .is_some_and(|state| state.is_failed()) =>
            {
                Err(format!("{}: the file cannot be read", entry.declared))
            }
            None => return,
        },
    };
    match outcome {
        Ok(manifest) => catalog.contracts = manifest.programs,
        Err(error) => catalog.contracts_error = Some(error),
    }
    catalog.contracts_ready = true;
    apply_program_contracts(&mut catalog);
}

fn apply_program_contracts(catalog: &mut ProgramCatalog) {
    for choice in Arc::make_mut(&mut catalog.entries) {
        choice.contract = catalog
            .contracts
            .iter()
            .find(|contract| {
                lunco_assets_core::engine_asset_rel(&contract.source_asset)
                    == lunco_assets_core::engine_asset_rel(&choice.asset_path)
            })
            .cloned();
    }
}

/// Retire Twin-derived program choices at the lifecycle boundary. The next
/// shared listing repopulates the picker for the surviving/opened Twin set.
fn clear_program_catalog_on_twin_closed(
    _trigger: On<lunco_workspace::TwinClosed>,
    mut catalog: ResMut<ProgramCatalog>,
) {
    catalog.ready = false;
    catalog.error = None;
    catalog.entries = Arc::default();
    catalog.contracts_ready = false;
    catalog.contracts_error = None;
    catalog.contracts.clear();
}

// ─────────────────────────────────────────────────────────────────────
// Panel
// ─────────────────────────────────────────────────────────────────────

/// Panel id, exposure namespace and form id.
const PROGRAMS: &str = "rover_models";

/// Choose the program that the next click on a USD body attaches.
#[Command(default, window)]
pub struct ChooseProgram {
    /// Asset path of the program. Empty stops attaching.
    pub source: String,
}

/// Drag a program from the Programs panel. The Connections view attaches it to the
/// prim it is dropped on.
#[Command(default, window)]
pub struct DragProgram {
    /// Asset path of the program.
    pub source: String,
}

#[on_command(ChooseProgram)]
fn on_choose_program(
    trigger: On<ChooseProgram>,
    catalog: Res<ProgramCatalog>,
    mut state: ResMut<AttachState>,
) -> Result<Ack, String> {
    let source = &trigger.event().source;
    *state = if source.is_empty() {
        AttachState::Idle
    } else {
        AttachState::Pending(catalog.attachable(source)?.clone())
    };
    Ok(Ack::new(OpId::new()))
}

#[on_command(DragProgram)]
fn on_drag_program(
    trigger: On<DragProgram>,
    catalog: Res<ProgramCatalog>,
    mut contexts: EguiContexts,
) -> Result<Ack, String> {
    let program = catalog.attachable(&trigger.event().source)?;
    let context = contexts.ctx_mut().map_err(|error| error.to_string())?;
    egui::DragAndDrop::set_payload(context, program.attachment_spec("{host}"));
    Ok(Ack::new(OpId::new()))
}

register_commands!(on_choose_program, on_drag_program);

impl ProgramCatalog {
    fn attachable(&self, source: &str) -> Result<&ProgramChoice, String> {
        let program = self
            .entries
            .iter()
            .find(|program| program.asset_path == source)
            .ok_or_else(|| format!("there is no program `{source}`"))?;
        if program.runs_here() {
            Ok(program)
        } else {
            Err(format!(
                "`{}` needs a build with the Python backend",
                program.label
            ))
        }
    }
}

fn programs_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|snapshot| snapshot.is_panel_visible(PanelId(PROGRAMS)))
}

/// Fill the `rover_models` namespace that `assets/ui/programs.html` shows.
fn publish_programs(
    mut exposures: ResMut<EngineExposures>,
    mut forms: ResMut<RuntimeUiForms>,
    catalog: Res<ProgramCatalog>,
    state: Res<AttachState>,
    mut shown: Local<Option<String>>,
) {
    let forms = forms.bypass_change_detection();
    let search = match forms.application_value(PROGRAMS, "search") {
        Some(text) => text.trim().to_lowercase(),
        None => {
            forms.publish_application(PROGRAMS, [("search", String::new())]);
            String::new()
        }
    };
    if shown.as_ref() == Some(&search) && !catalog.is_changed() && !state.is_changed() {
        return;
    }
    let chosen = match state.as_ref() {
        AttachState::Pending(choice) => Some(choice),
        AttachState::Idle => None,
    };
    let rows: Vec<_> = catalog
        .entries
        .iter()
        .filter(|program| {
            [
                program.label.as_str(),
                &program.display_path,
                program.language_label(),
            ]
            .iter()
            .any(|text| text.to_lowercase().contains(&search))
        })
        .map(|program| {
            let language = program.language_label();
            ExposureValue::row(
                &program.asset_path,
                &[
                    ("title", program.label.as_str()),
                    (
                        "text",
                        &if program.runs_here() {
                            language.to_owned()
                        } else {
                            format!("{language}, needs a build with the Python backend")
                        },
                    ),
                    ("hint", &program.display_path),
                    (
                        "chosen",
                        if chosen == Some(program) {
                            "true"
                        } else {
                            "false"
                        },
                    ),
                ],
            )
        })
        .collect();

    exposures.retain_across_scenes(PROGRAMS);
    let mut surface = exposures.writer(PROGRAMS);
    surface.property(
        "state",
        if catalog.error.is_some() {
            "failed"
        } else if !catalog.ready {
            "loading"
        } else if catalog.entries.is_empty() {
            "empty"
        } else if rows.is_empty() {
            "no_match"
        } else {
            "listed"
        },
    );
    surface.property("error", catalog.error.clone().unwrap_or_default());
    surface.property("contracts_failed", catalog.contracts_error.is_some());
    surface.property(
        "contracts_error",
        catalog.contracts_error.clone().unwrap_or_default(),
    );
    surface.property("attaching", chosen.is_some());
    surface.property(
        "chosen",
        chosen
            .map(|choice| choice.label.clone())
            .unwrap_or_default(),
    );
    surface.property("rows", ExposureValue::Array(rows));
    surface.visible(true);
    *shown = Some(search);
}

pub(super) fn install(app: &mut App) {
    register_all_commands(app);
    app.init_resource::<ProgramCatalog>()
        .init_resource::<AttachState>()
        .add_observer(clear_program_catalog_on_twin_closed)
        // Attach is bevy_picking-driven (observes the same `PointerClick`
        // as selection; egui occlusion handled by the framework).
        .add_observer(on_scene_click_attach)
        // A retired scene has nothing to attach to.
        .add_systems(
            lunco_core::SceneTeardown,
            |mut attach: ResMut<AttachState>| {
                attach.set_if_neq(AttachState::Idle);
            },
        )
        .add_systems(
            Update,
            (
                (drain_program_catalog, sync_program_contracts)
                    .chain()
                    .after(lunco_scene_catalog::catalog::drain_catalog_listing),
                attach_escape_system,
                publish_programs
                    .in_set(lunco_workbench_core::view_model::ViewModelSet)
                    .after(lunco_workbench_core::WorkbenchSnapshotPublishSet)
                    .run_if(programs_visible)
                    .run_if(bevy::time::common_conditions::on_real_timer(
                        std::time::Duration::from_secs_f32(
                            1.0 / lunco_exposure_core::EXPOSURE_UPDATE_HZ,
                        ),
                    )),
            ),
        );
}

// ─────────────────────────────────────────────────────────────────────
// Input system — applies the pending attachment on 3D click
// ─────────────────────────────────────────────────────────────────────

/// When `AttachState::Pending`, a primary scene click dispatches the typed USD
/// `AttachProgram` command for the selected USD prim. Raw scene files without a
/// doc-backed source are refused; no ECS-only attachment is created.
fn on_scene_click_attach(
    mut click: On<bevy::picking::events::PointerClick>,
    mut state: ResMut<AttachState>,
    keys: Res<ButtonInput<KeyCode>>,
    q_ground: Query<Entity, With<lunco_core::Ground>>,
    q_selectable: Query<Entity, With<lunco_core::SelectableRoot>>,
    q_parents: Query<&ChildOf>,
    q_prim: Query<&UsdPrimPath>,
    backed: Res<lunco_usd_bevy_twin::DocBackedTwinScenes>,
    mut commands: Commands,
) {
    use bevy::picking::pointer::PointerButton;
    let AttachState::Pending(choice) = state.clone() else {
        return;
    };
    click.propagate(false);
    if click.button != PointerButton::Primary
        || click.hit.position.is_none()
        || keys.pressed(KeyCode::ShiftLeft)
        || keys.pressed(KeyCode::ShiftRight)
    {
        return;
    }

    let target = find_selectable(click.entity, &q_selectable, &q_parents).unwrap_or(click.entity);
    if q_ground.get(target).is_ok() {
        return;
    }
    let Some(prim) = q_prim.get(target).ok() else {
        bevy::log::warn!("[AttachProgram] selected entity has no USD prim identity");
        *state = AttachState::Idle;
        return;
    };
    let Some(doc) = lunco_usd_bevy_twin::scene_document_for(&backed, prim.stage_handle.id()) else {
        bevy::log::warn!(
            "[AttachProgram] `{}` is not backed by an editable Twin document",
            prim.path
        );
        *state = AttachState::Idle;
        return;
    };

    commands.trigger(lunco_usd_core::commands::AttachProgram {
        doc_id: doc,
        spec: choice.attachment_spec(&prim.path),
    });
    *state = AttachState::Idle;
}

/// The `Cancel` intent drops a pending attachment.
fn attach_escape_system(mut state: ResMut<AttachState>, cancel: lunco_control_core::CancelIntent) {
    if matches!(*state, AttachState::Pending(_)) && cancel.just_pressed() {
        *state = AttachState::Idle;
    }
}

fn find_selectable(
    mut entity: Entity,
    q_selectable: &Query<Entity, With<lunco_core::SelectableRoot>>,
    q_parents: &Query<&ChildOf>,
) -> Option<Entity> {
    loop {
        if q_selectable.get(entity).is_ok() {
            return Some(entity);
        }
        match q_parents.get(entity) {
            Ok(child_of) => entity = child_of.parent(),
            Err(_) => return None,
        }
    }
}
