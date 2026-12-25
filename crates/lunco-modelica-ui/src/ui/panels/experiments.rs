//! Runs of a model as data: loading a run's setup back, running it again, saving
//! it as CSV. The Experiments panel that lists them is
//! `super::experiment_setup` and `super::graphs` draws them; the design is in
//! `docs/architecture/25-experiments.md`.

use bevy::prelude::*;
use lunco_doc::DocumentId;
use lunco_experiments::{ExperimentId, ExperimentRegistry};

#[derive(Event, Clone, Copy, Debug)]
pub(crate) struct LoadExperimentRequested {
    pub(crate) id: ExperimentId,
}

#[derive(Event, Clone, Copy, Debug)]
pub(crate) struct ExportExperimentRequested {
    pub(crate) id: ExperimentId,
}

#[derive(Event, Clone, Copy, Debug)]
pub(crate) struct RerunExperimentRequested {
    pub(crate) id: ExperimentId,
}

#[derive(Event, Clone, Debug)]
pub(crate) struct SetExperimentRunTargetRequested {
    pub(crate) doc: DocumentId,
    pub(crate) class: String,
}

pub(crate) fn on_load_experiment_requested(
    trigger: On<LoadExperimentRequested>,
    mut commands: Commands,
) {
    let id = trigger.id;
    commands.queue(move |world: &mut World| {
        if let Err(error) = load_run_into_draft(world, id) {
            reject_experiment_action(world, "experiment-setup-rejected", error);
        }
    });
}

pub(crate) fn on_export_experiment_requested(
    trigger: On<ExportExperimentRequested>,
    mut commands: Commands,
) {
    let id = trigger.id;
    commands.queue(move |world: &mut World| {
        export_experiment_csv(world, id);
    });
}

pub(crate) fn on_rerun_experiment_requested(
    trigger: On<RerunExperimentRequested>,
    mut commands: Commands,
) {
    let id = trigger.event().id;
    commands.queue(move |world: &mut World| {
        let (doc, model_ref) = match load_run_into_draft(world, id) {
            Ok(source) => source,
            Err(error) => {
                reject_experiment_action(world, "experiment-rerun-rejected", error);
                return;
            }
        };
        world
            .commands()
            .trigger(crate::ui::commands::FastRunActiveModel {
                doc_id: doc,
                class: Some(model_ref.0),
                t_end: None,
                dt: None,
                n_intervals: None,
                tolerance: None,
                solver: None,
                h0: None,
            });
    });
}

pub(crate) fn on_set_experiment_run_target_requested(
    trigger: On<SetExperimentRunTargetRequested>,
    mut commands: Commands,
) {
    let doc = trigger.doc;
    let class = trigger.class.clone();
    commands.queue(move |world: &mut World| {
        crate::sim_default::set_run_target_for_doc(world, doc, &class);
    });
}

/// Host adapter for the shared experiment trajectory cache.
pub fn populate_experiments_view_model(world: &mut World) {
    let twin = crate::ui::doc_pin::resolved_experiments_doc(world)
        .map(lunco_modelica_core::sim_target::twin_id_for_doc);
    let eligible = twin
        .as_ref()
        .and_then(|twin| {
            world.get_resource::<ExperimentRegistry>().map(|registry| {
                registry
                    .list_for_twin(twin)
                    .iter()
                    .filter(|run| crate::ui::doc_pin::run_is_in_active_scope(world, run.id))
                    .map(|run| run.id)
                    .collect()
            })
        })
        .unwrap_or_default();
    lunco_experiments_ui::populate_experiments_view_model(world, twin.as_ref(), &eligible);
}

/// Write a completed experiment's full trajectory to a user-picked
/// CSV file. Format: header `time,<var1>,<var2>,…` followed by one
/// row per sample. All variables share the run's `times` vector
/// already, so no resampling is needed (unlike the live-cosim CSV
/// export in the Graphs panel which has to merge per-signal histories).
///
/// Captures the immutable result at admission. Encoding, destination selection,
/// and storage run through the shared asynchronous export owners.
fn export_experiment_csv(world: &mut World, id: ExperimentId) {
    use crate::ui::panels::csv_export;

    let (file_stem, result) = {
        let registry = match world.get_resource::<ExperimentRegistry>() {
            Some(r) => r,
            None => return,
        };
        let Some(exp) = registry.get(id) else { return };
        let Some(result) = &exp.result else {
            if let Some(mut console) = world.get_resource_mut::<lunco_ui::log::LogBuffer>() {
                console.error("CSV export: experiment has no result yet (still running or failed)");
            }
            return;
        };
        // Filename suggestion: <model>_<run>_<unix_ts>. Unix seconds
        // is unambiguous across timezones and easy to glob; the run
        // name is included for readability when filing multiple
        // exports of the same model.
        let model_short = exp
            .model_ref
            .0
            .rsplit('.')
            .next()
            .unwrap_or(&exp.model_ref.0);
        let ts = web_time::SystemTime::now()
            .duration_since(web_time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let raw = format!("{model_short}_{}_{ts}", exp.name);
        let safe_name: String = raw
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        (safe_name, result.clone())
    };

    csv_export::export_snapshot(world, format!("{file_stem}.csv"), move || {
        if result.times.iter().any(|time| !time.is_finite())
            || result.times.windows(2).any(|pair| pair[0] > pair[1])
        {
            return Err("CSV export sample timestamps must be finite and ordered".into());
        }
        let mut text = String::new();
        // Header row.
        text.push_str("time (s)");
        let mut var_order: Vec<&String> = result.series.keys().collect();
        var_order.sort();
        for v in &var_order {
            text.push(',');
            // Quote names that contain commas / quotes; Modelica
            // dotted paths normally don't, but be defensive.
            csv_export::push_csv_field(&mut text, v);
        }
        text.push('\n');
        // Data rows.
        for (i, t) in result.times.iter().enumerate() {
            text.push_str(&format!("{t}"));
            for v in &var_order {
                text.push(',');
                let val = result.series.get(*v).and_then(|col| col.get(i));
                match val {
                    Some(x) if x.is_finite() => text.push_str(&format!("{x}")),
                    _ => {} // empty cell for NaN / out-of-range
                }
            }
            text.push('\n');
        }
        Ok(text)
    });
}

fn reject_experiment_action(world: &mut World, name: &str, message: String) {
    bevy::log::warn!("[{name}] {message}");
    world.commands().trigger(lunco_core::RuntimeError {
        name: name.to_owned(),
        message,
    });
}

/// Copy saved setup only into its exact admitted document and current owner.
/// Validate ownership and target before changing the document's draft.
fn load_run_into_draft(
    world: &mut World,
    id: ExperimentId,
) -> Result<(DocumentId, lunco_experiments::ModelRef), String> {
    let source = world
        .get_resource::<lunco_experiments::ExperimentOrigins>()
        .and_then(|sources| sources.local_document(&id))
        .cloned()
        .ok_or_else(|| format!("experiment {id:?} has no source attribution"))?;
    let workspace = world
        .get_resource::<lunco_workspace::WorkspaceResource>()
        .map(|workspace| &workspace.0);
    let replication = lunco_core_session::current_replication_owner_in(world);
    if !source.is_in_active_scope(workspace, replication.as_ref()) {
        return Err(format!(
            "experiment {id:?} no longer belongs to the active document owner scope"
        ));
    }
    let (model_ref, bounds, inputs, overrides) = world
        .get_resource::<ExperimentRegistry>()
        .and_then(|registry| registry.get(id))
        .map(|run| {
            (
                run.model_ref.clone(),
                run.bounds.clone(),
                run.inputs.clone(),
                run.overrides.clone(),
            )
        })
        .ok_or_else(|| format!("experiment {id:?} is no longer in run history"))?;
    let host = world
        .get_resource::<crate::ui::document_context::ModelicaDocuments>()
        .and_then(|documents| documents.host(source.document))
        .ok_or_else(|| format!("experiment {id:?} source document is no longer open"))?;
    let class = lunco_modelica_core::sim_target::resolve_requested_class(
        &model_ref.0,
        &host.document().index().simulation_candidates(),
        host.document().index().within_path.as_deref(),
    )
    .map_err(|error| format!("experiment {id:?} target `{}` {error}", model_ref.0))?;
    let model_ref = lunco_experiments::ModelRef(class);
    let mut drafts = world
        .get_resource_mut::<lunco_modelica_runner::ExperimentDrafts>()
        .ok_or_else(|| "Modelica experiment draft registry is not installed".to_owned())?;
    let entry = drafts.entry(source.document, model_ref.clone());
    entry.bounds_override = Some(bounds);
    entry.inputs = inputs;
    entry.overrides = overrides;
    Ok((source.document, model_ref))
}

/// Every variable the completed runs of a document recorded.
pub fn all_experiment_variables_for_doc_ctx(
    ctx: &lunco_workbench_core::PanelCtx,
    doc_id: DocumentId,
) -> std::collections::BTreeSet<String> {
    let mut out: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let twin = lunco_modelica_core::sim_target::twin_id_for_doc(doc_id);
    if let Some(reg) = ctx.resource::<ExperimentRegistry>() {
        for exp in reg.list_for_twin(&twin) {
            if let Some(result) = &exp.result {
                for k in result.series.keys() {
                    out.insert(k.clone());
                }
            }
        }
    }
    out
}

/// The colours of runs and of their variables, by `Experiment.color_hint` or
/// by the variable's place among the ticked ones.
pub fn palette_color(idx: u8) -> (u8, u8, u8) {
    // 8-color qualitative palette; cycles via modulo so the registry
    // cap (20) doesn't matter for color reuse.
    const PALETTE: &[(u8, u8, u8)] = &[
        (66, 133, 244), // blue
        (219, 68, 55),  // red
        (244, 180, 0),  // amber
        (15, 157, 88),  // green
        (171, 71, 188), // purple
        (255, 112, 67), // orange
        (38, 166, 154), // teal
        (236, 64, 122), // pink
    ];
    PALETTE[idx as usize % PALETTE.len()]
}
