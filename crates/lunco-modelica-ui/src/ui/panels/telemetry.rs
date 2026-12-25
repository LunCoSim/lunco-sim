//! Model State: the parameters, live inputs and variables of a Modelica model.
//!
//! The panel is a [`lunco_ui::property_panel`]. It follows the active model or the
//! model it is pinned to. Ticking a variable records and plots it, live and for
//! the finished runs of the model.

use std::collections::{BTreeMap, BTreeSet};

use bevy::prelude::*;
use lunco_modelica_document::ModelicaOp;
use lunco_modelica_runtime::{ModelicaModel, ModelicaVariables};
use lunco_ui::property_panel::{Limits, Rows, publish_property_panel};
use lunco_workbench_core::PanelCtx;

use crate::ui::doc_pin::{PinKind, pin_rows, resolved_telemetry_doc};
use crate::ui::panels::canvas_diagram::{
    ApplyOpsRequested, CanvasDiagramState, IconNodeData, active_class_for_doc_ctx,
    active_doc_from_world_ctx,
};
use crate::ui::viz::set_signal_plotted;
use crate::ui::workbench_state::WorkbenchState;

/// Panel id, exposure namespace and form id.
pub(crate) const MODEL_STATE: &str = "modelica_inspector";

/// The key of the plot that was last used.
const ACTIVE_PLOT: &str = "active";

pub(crate) fn install(app: &mut App) {
    app.init_resource::<TelemetryViewModel>().add_systems(
        Update,
        (populate_telemetry_view_model, publish_model_state)
            .chain()
            .run_if(super::panel_visible(MODEL_STATE))
            .run_if(lunco_exposure_core::publication_due()),
    );
}

fn publish_model_state(world: &mut World) {
    let doc = resolved_telemetry_doc(world);
    let subject = doc.map_or("none".to_owned(), |doc| doc.raw().to_string());
    publish_property_panel(world, MODEL_STATE, subject, |rows, ctx| {
        pin_rows(rows, ctx, PinKind::Telemetry);
        let Some(doc) = doc else {
            super::no_model_rows(rows, "Open or create a model to see its state.");
            return;
        };
        selected_component_rows(rows, ctx);
        parameter_rows(rows, ctx);
        let entity = crate::ui::context::simulator_for(ctx, doc).or_else(|| {
            ctx.resource::<WorkbenchState>()
                .and_then(|state| state.selected_entity)
        });
        run_rows(rows, ctx, doc, entity);
        variable_rows(rows, ctx, doc, entity);
    });
}

/// A field for a parameter, or its value when the source is read-only. The text may
/// be any Modelica expression.
fn parameter_row(
    rows: &mut Rows,
    read_only: bool,
    name: &str,
    shown: String,
    doc: lunco_doc::DocumentId,
    (class, component, param): (String, String, String),
) {
    if read_only {
        rows.value(name, name, shown);
        return;
    }
    let before = shown.clone();
    rows.text(name, name, &shown, move |ctx, value| {
        if value == before {
            return;
        }
        ctx.trigger(ApplyOpsRequested {
            doc,
            ops: vec![ModelicaOp::SetParameter {
                class: class.clone(),
                component: component.clone(),
                param: param.clone(),
                value: value.to_owned(),
            }],
        });
    });
}

/// The parameters of the components selected on the active diagram.
fn selected_component_rows(rows: &mut Rows, ctx: &PanelCtx) {
    let Some(doc) = active_doc_from_world_ctx(ctx) else {
        return;
    };
    let Some(state) = ctx
        .resource::<CanvasDiagramState>()
        .and_then(|state| state.get_for_doc(doc))
    else {
        return;
    };
    let selected: Vec<_> = state
        .canvas
        .selection
        .iter()
        .filter_map(|item| match *item {
            lunco_canvas::SelectItem::Node(id) => {
                let node = state.canvas.scene.node(id)?;
                Some((
                    node.label.as_str(),
                    node.data.downcast_ref::<IconNodeData>()?,
                ))
            }
            _ => None,
        })
        .collect();
    if selected.is_empty()
        || !rows.section(
            "components",
            &format!("Selected components ({})", selected.len()),
            true,
        )
    {
        return;
    }
    let (Some(class), Some(document)) = (
        active_class_for_doc_ctx(ctx, doc),
        ctx.resource::<crate::ui::document_context::ModelicaDocuments>()
            .and_then(|documents| documents.host(doc))
            .map(|host| host.document()),
    ) else {
        rows.note("Open a model class on the canvas to edit parameters.");
        return;
    };
    for (instance, icon) in selected {
        let kind = &icon.qualified_type;
        let short = kind.rsplit('.').next().unwrap_or(kind);
        rows.heading(format!("{instance}: {short}"));
        if icon.parameters.is_empty() {
            rows.note("No parameters");
        }
        let descriptions = type_param_descriptions(document.index(), kind);
        for (param, value) in &icon.parameters {
            rows.hint(descriptions.get(param).map_or("", String::as_str));
            parameter_row(
                rows,
                document.is_read_only(),
                &format!("{instance}.{param}"),
                value.clone(),
                doc,
                (class.clone(), instance.to_owned(), param.clone()),
            );
        }
    }
}

/// The parameters of the active class and of the components in it.
fn parameter_rows(rows: &mut Rows, ctx: &PanelCtx) {
    let Some(model) = ctx.resource::<TelemetryViewModel>() else {
        return;
    };
    let Some((doc, class, _)) = &model.built_for else {
        return;
    };
    if model.rows.is_empty()
        || !rows.section(
            "parameters",
            &format!("Parameters ({})", model.rows.len()),
            true,
        )
    {
        return;
    }
    for param in &model.rows {
        let (component, name) = param.edit_target();
        rows.hint(&param.description);
        parameter_row(
            rows,
            model.read_only,
            &param.path(),
            format_param_value(&param.value),
            *doc,
            (class.clone(), component, name),
        );
    }
}

/// The run's time and controls, and the inputs of the compiled model.
fn run_rows(rows: &mut Rows, ctx: &PanelCtx, doc: lunco_doc::DocumentId, entity: Option<Entity>) {
    if !rows.section("run", "Simulation", true) {
        return;
    }
    let Some(model) = entity.and_then(|entity| ctx.get::<ModelicaModel>(entity)) else {
        rows.note(if entity.is_some() {
            "The running model went away. Compile again to see live values."
        } else {
            "Live values appear here once the model is compiled."
        });
        if let Some(doc_id) = crate::ui::doc_pin::active_doc_ctx(ctx) {
            rows.action("compile", "Compile", move |ctx| {
                ctx.trigger(crate::ui::commands::CompileFromView {
                    doc_id,
                    class: None,
                    run: false,
                });
            });
        }
        return;
    };
    rows.value("time", "Time", format!("{:.4} s", model.current_time));
    if model.paused {
        rows.action("play", "Play", move |ctx| {
            ctx.trigger(crate::ui::commands::CompileFromView {
                doc_id: doc,
                class: None,
                run: true,
            });
        });
    } else {
        rows.action("pause", "Pause", move |ctx| {
            ctx.trigger(crate::ui::commands::PauseActiveModel { doc_id: doc });
        });
    }
    // Only a scene restart rewinds a scene participant.
    if !crate::ui::context::runs_scene_participant(ctx, doc) {
        rows.action("reset", "Reset", move |ctx| {
            ctx.trigger(crate::ui::commands::ResetActiveModel { doc_id: doc });
        });
    }

    let mut inputs: Vec<_> = model.inputs.iter().collect();
    if inputs.is_empty() || !rows.section("inputs", "Inputs (live)", true) {
        return;
    }
    inputs.sort_by_key(|(name, _)| *name);
    for (name, value) in inputs {
        let facts = model
            .variable_metadata
            .as_ref()
            .and_then(|facts| facts.get(name));
        let limits = match facts.map(|facts| (facts.minimum, facts.maximum)) {
            Some((Some(min), Some(max))) => Limits::range(min, max),
            Some((min, max)) => Limits::free(0.1).within(min, max),
            None => Limits::free(0.1),
        };
        rows.hint(
            facts
                .and_then(|facts| facts.description.as_deref())
                .unwrap_or_default(),
        );
        let input = name.clone();
        rows.number(name, name, *value, limits, move |ctx, value| {
            ctx.trigger(crate::ui::commands::sim::SetModelInputRequested {
                doc,
                name: input.clone(),
                value,
            });
        });
    }
}

/// Every variable of the model and of its finished runs, grouped by the component
/// it belongs to. A tick adds the live signal and the runs' variable to one plot.
fn variable_rows(
    rows: &mut Rows,
    ctx: &PanelCtx,
    doc: lunco_doc::DocumentId,
    entity: Option<Entity>,
) {
    if !rows.section("variables", "State and variables (tick to record)", true) {
        return;
    }
    let filter = rows.search(ctx, "filter", "Filter").to_lowercase();
    if !filter.is_empty() {
        rows.clear_search("filter", "Clear filter");
    }
    let plots = ctx.resource::<lunco_viz::VisualizationRegistry>();
    let pinned = ctx
        .resource::<lunco_experiments_ui::ExperimentVisibility>()
        .and_then(|visibility| visibility.target_plot);
    let mut titles: Vec<_> = plots
        .map(|plots| {
            plots
                .iter()
                .map(|(id, config)| (id.0, format!("{} (#{})", config.title, id.0)))
                .collect()
        })
        .unwrap_or_default();
    titles.sort();
    rows.hint("The active plot is the one used last").choice(
        "plot",
        "Plot in",
        &pinned.map_or(ACTIVE_PLOT.to_owned(), |id| id.0.to_string()),
        std::iter::once((ACTIVE_PLOT.to_owned(), "Active plot".to_owned())).chain(
            titles
                .into_iter()
                .map(|(id, title)| (id.to_string(), title)),
        ),
        |ctx, chosen| {
            let target = chosen.parse().ok().map(lunco_viz::VizId);
            ctx.resource_scope::<lunco_experiments_ui::ExperimentVisibility, _>(|_, visibility| {
                visibility.target_plot = target
            });
        },
    );
    let plot = pinned.unwrap_or_else(|| {
        ctx.resource::<lunco_experiments_ui::ActivePlot>()
            .copied()
            .unwrap_or_default()
            .or_default(crate::ui::viz::DEFAULT_MODELICA_GRAPH)
    });

    let model = entity.and_then(|entity| ctx.get::<ModelicaModel>(entity));
    let mut names = crate::ui::panels::experiments::all_experiment_variables_for_doc_ctx(ctx, doc);
    if let Some(model) = model {
        names.extend(model.inputs.keys().cloned());
        match entity.and_then(|entity| ctx.get::<ModelicaVariables>(entity)) {
            Some(variables) => names.extend(variables.values().keys().cloned()),
            None => rows.problem("The model's variables are missing."),
        }
    }
    let mut ticked: BTreeSet<String> = ctx
        .resource::<lunco_experiments_ui::PlotPanelStates>()
        .map(|states| states.picked(plot))
        .unwrap_or_default();
    if let Some(config) = plots.and_then(|plots| plots.get(plot)) {
        ticked.extend(
            config
                .inputs
                .iter()
                .filter(|binding| Some(binding.source.entity) == entity)
                .map(|binding| binding.source.path.clone()),
        );
    }

    let groups = grouped(&names, &filter);
    if groups.is_empty() {
        rows.note(if names.is_empty() {
            "No variables yet."
        } else {
            "No variables match the filter."
        });
    }
    for (group, names) in groups {
        let chosen = names.iter().filter(|name| ticked.contains(**name)).count();
        let title = if chosen > 0 {
            format!("{group} ({chosen}/{})", names.len())
        } else {
            format!("{group} ({})", names.len())
        };
        let open = !filter.is_empty() || chosen > 0;
        if !rows.section(&format!("variables.{group}"), &title, open) {
            continue;
        }
        for name in names {
            let short = name
                .strip_prefix(group)
                .and_then(|rest| rest.strip_prefix('.'))
                .unwrap_or(name);
            let description = model
                .and_then(|model| model.variable_metadata.as_ref()?.get(name))
                .and_then(|facts| facts.description.as_deref());
            let signal = name.to_owned();
            rows.hint(description.unwrap_or_default()).flag(
                name,
                short,
                ticked.contains(name),
                move |ctx, on| {
                    if let Some(entity) = entity {
                        ctx.resource_scope::<lunco_viz::VisualizationRegistry, _>(|_, plots| {
                            let signal = lunco_viz::SignalRef::new(entity, signal.clone());
                            set_signal_plotted(plots, plot, signal, on);
                        });
                    }
                    ctx.resource_scope::<lunco_experiments_ui::PlotPanelStates, _>(|_, states| {
                        states.set_var(plot, signal.clone(), on);
                    });
                },
            );
        }
    }
}

/// The names that contain the lower-case `filter`, by their first part.
fn grouped<'a>(names: &'a BTreeSet<String>, filter: &str) -> BTreeMap<&'a str, Vec<&'a str>> {
    let mut groups: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for name in names {
        if filter.is_empty() || name.to_lowercase().contains(filter) {
            let group = name.split('.').next().unwrap_or(name);
            groups.entry(group).or_default().push(name);
        }
    }
    groups
}

/// One row in the flattened parameter view. `chain` is the component
/// instance hierarchy from the active class down — `[]` for a direct
/// parameter, `["tank"]` for `tank.volume`, `["engine","combustor"]`
/// for `engine.combustor.eta`. `value` already accounts for
/// modification overrides on the parent's component declaration.
struct FlatParam {
    chain: Vec<String>,
    leaf: String,
    value: String,
    /// Modelica description-comment for this parameter
    /// (`parameter Real g = 9.81 "Gravity"`). Empty when none authored.
    /// Surfaced as hover help on the parameter row.
    description: String,
}

impl FlatParam {
    fn path(&self) -> String {
        if self.chain.is_empty() {
            self.leaf.clone()
        } else {
            format!("{}.{}", self.chain.join("."), self.leaf)
        }
    }

    fn edit_target(&self) -> (String, String) {
        if self.chain.is_empty() {
            return (self.leaf.clone(), String::new());
        }
        let mut nested_path = self.chain.iter().skip(1).cloned().collect::<Vec<_>>();
        nested_path.push(self.leaf.clone());
        (self.chain[0].clone(), nested_path.join("."))
    }
}

/// Map a class's directly-declared parameter/component names to their
/// Modelica description-comments. Resolves `type_name` against the
/// index by its exact resolved identity and harvests
/// non-empty descriptions. Shown as the hints of parameter rows.
pub(crate) fn type_param_descriptions(
    index: &lunco_modelica_index::index::ModelicaIndex,
    type_name: &str,
) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let type_path = index
        .classes
        .contains_key(type_name)
        .then(|| type_name.to_owned());
    if let Some(tp) = type_path {
        if let Some(keys) = index.components_by_class.get(&tp) {
            for key in keys {
                if let Some(comp) = index.components.get(key.0 as usize) {
                    if !comp.description.is_empty() {
                        out.insert(comp.name.clone(), comp.description.clone());
                    }
                }
            }
        }
    }
    out
}

/// The active class's flattened parameters. [`flatten_class_parameters`] walks the
/// document index recursively, so [`populate_telemetry_view_model`] runs it only
/// when the document, the class or the index generation changes.
#[derive(Resource, Default)]
struct TelemetryViewModel {
    /// `(doc, active class, index generation)` the rows were built for.
    built_for: Option<(lunco_doc::DocumentId, String, u64)>,
    /// Flattened parameter rows for the active class, in flatten order.
    rows: Vec<FlatParam>,
    /// Active document is read-only (bundled/locked) → edits disabled.
    read_only: bool,
}

/// Producer for [`TelemetryViewModel`]. Exclusive (needs `&mut World` for
/// `active_class_for_doc`); runs before the rows are published. Cheap
/// on the common no-change frame: it resolves the active doc / class /
/// index generation and early-returns when they match the last build,
/// re-flattening only on an actual change.
fn populate_telemetry_view_model(world: &mut World) {
    use crate::ui::panels::canvas_diagram::{active_class_for_doc, active_doc_from_world};

    let clear = |world: &mut World| {
        let mut vm = world.resource_mut::<TelemetryViewModel>();
        if vm.built_for.is_some() {
            vm.built_for = None;
            vm.rows.clear();
        }
    };

    let Some(doc_id) = active_doc_from_world(world) else {
        clear(world);
        return;
    };
    let Some(active) = active_class_for_doc(world, doc_id) else {
        clear(world);
        return;
    };
    let Some(generation) = world
        .get_resource::<crate::ui::document_context::ModelicaDocuments>()
        .and_then(|r| r.host(doc_id))
        .map(|h| h.document().index().generation)
    else {
        clear(world);
        return;
    };

    let key = (doc_id, active, generation);
    if world.resource::<TelemetryViewModel>().built_for.as_ref() == Some(&key) {
        return; // unchanged — skip the recursive flatten entirely.
    }

    let (rows, read_only) = {
        let registry = world.resource::<crate::ui::document_context::ModelicaDocuments>();
        let Some(host) = registry.host(doc_id) else {
            return;
        };
        let doc = host.document();
        (
            flatten_class_parameters(doc.index(), &key.1),
            doc.is_read_only(),
        )
    };

    let mut vm = world.resource_mut::<TelemetryViewModel>();
    vm.rows = rows;
    vm.read_only = read_only;
    vm.built_for = Some(key);
}

/// Recursively flatten a class's parameters using only the local
/// [`ModelicaIndex`] — no engine session, no async lookup. Always
/// synchronous with the latest parse, never lags behind an edit,
/// never depends on the rumoca-compile bookkeeping for the active
/// document.
///
/// Walk order per class:
/// 1. Each `extends` base (resolved against `index.classes`) is
///    flattened first; its rows merge into the deriving class's set
///    so inherited parameters surface alongside locally-declared ones.
/// 2. Then the class's own components: Parameter/Constant declarations
///    emit rows; component instances recurse into their type's class
///    entry. Modifications on the parent's component declaration
///    (`Tank tank(volume = 4000)`) shadow the type's declared default.
///
/// Type / base resolution: try the name verbatim against
/// `index.classes`, then qualified by `index.within_path` if any.
/// Names that don't resolve in this document's index are silently
/// skipped — typically source library or other-doc types. Those rows are absent
/// rather than misleadingly empty; user can drill into the component
/// via the canvas to see its params.
///
/// Cycle / fanout safety: bounded by `MAX_DEPTH` and a `visited` set
/// on class qualified-names that guards both the component-recursion
/// path and the extends-recursion path. Dedupe-by-leaf within a class
/// so an `extends` and a direct declaration of the same param don't
/// double-emit (deriving class wins, Modelica-correct).
fn flatten_class_parameters(
    index: &lunco_modelica_index::index::ModelicaIndex,
    class: &str,
) -> Vec<FlatParam> {
    const MAX_DEPTH: usize = 4;

    /// Modelica-style class lookup, scope-walked. Tries the type
    /// name verbatim first, then walks up the enclosing-package chain
    /// of `scope` (e.g. `AnnotatedRocketStage.RocketStage` →
    /// `AnnotatedRocketStage.Tank` resolves `Tank` to its sibling),
    /// then falls back to `within_path` if any.
    fn resolve_class<'a>(
        index: &'a lunco_modelica_index::index::ModelicaIndex,
        scope: &str,
        type_name: &str,
    ) -> Option<&'a String> {
        if let Some((k, _)) = index.classes.get_key_value(type_name) {
            return Some(k);
        }
        let mut cur = scope;
        loop {
            let candidate = if cur.is_empty() {
                type_name.to_string()
            } else {
                format!("{cur}.{type_name}")
            };
            if let Some((k, _)) = index.classes.get_key_value(&candidate) {
                return Some(k);
            }
            if cur.is_empty() {
                break;
            }
            cur = lunco_modelica_ast::modelica_parent_path(cur).unwrap_or("");
        }
        if let Some(w) = index.within_path.as_ref() {
            let q = format!("{w}.{type_name}");
            if let Some((k, _)) = index.classes.get_key_value(&q) {
                return Some(k);
            }
        }
        None
    }

    fn walk(
        index: &lunco_modelica_index::index::ModelicaIndex,
        owner_class: &str,
        type_path: &str,
        chain: &mut Vec<String>,
        modifier_scopes: &mut Vec<(String, String)>,
        visited: &mut std::collections::HashSet<String>,
        out: &mut Vec<FlatParam>,
    ) {
        if chain.len() > MAX_DEPTH || !visited.insert(type_path.to_string()) {
            return;
        }

        // Snapshot the count before this class's recursion so we can
        // dedupe new entries by leaf name against this class's own
        // contributions (and inherited entries from earlier in the
        // walk). Modelica resolution is "deriving class wins"; we
        // achieve that by emitting `extends` first and skipping any
        // later entry whose leaf name already appeared.
        let pre_len = out.len();

        // 1) Inherited members from extends bases. Each base is
        // resolved like a component type. Recurse with the same chain
        // (no new prefix — extends is "as if declared here").
        if let Some(class_entry) = index.classes.get(type_path) {
            for base in &class_entry.extends {
                if let Some(base_path) = resolve_class(index, type_path, base) {
                    walk(
                        index,
                        owner_class,
                        base_path,
                        chain,
                        modifier_scopes,
                        visited,
                        out,
                    );
                }
            }
        }

        // 2) Direct components on this class.
        let Some(keys) = index.components_by_class.get(type_path) else {
            visited.remove(type_path);
            return;
        };
        for key in keys {
            let Some(comp) = index.components.get(key.0 as usize) else {
                continue;
            };
            match comp.variability {
                lunco_modelica_index::index::Variability::Parameter
                | lunco_modelica_index::index::Variability::Constant => {
                    // Modification override on the parent's component
                    // declaration shadows this class's declared default.
                    // For depth 0 (the root call) chain.last() is None,
                    // so no override applies — value is the binding text.
                    // Modelica merges modifier scopes from outside inward: an
                    // outer instance modifier overrides an inner declaration.
                    let override_value = modifier_scopes.iter().enumerate().find_map(
                        |(scope_index, (declaring_class, parent_comp))| {
                            let mut nested_path = chain
                                .iter()
                                .skip(scope_index + 1)
                                .cloned()
                                .collect::<Vec<_>>();
                            nested_path.push(comp.name.clone());
                            index
                                .find_component(declaring_class, parent_comp)
                                .and_then(|c| c.modifications.get(&nested_path.join(".")).cloned())
                        },
                    );
                    let value = override_value
                        .or_else(|| comp.binding.clone())
                        .unwrap_or_default();
                    // Dedupe-by-leaf within this class's contribution so
                    // an inherited param is not re-emitted by a direct
                    // declaration of the same name.
                    let already_seen = out[pre_len..]
                        .iter()
                        .any(|fp| fp.chain == *chain && fp.leaf == comp.name);
                    if !already_seen {
                        out.push(FlatParam {
                            chain: chain.clone(),
                            leaf: comp.name.clone(),
                            value,
                            description: comp.description.clone(),
                        });
                    }
                }
                _ => {
                    // Component instance — recurse into its type with
                    // an extended chain. Parent for override lookup at
                    // the next level is THIS class, since modifications
                    // live on the parent's declaration.
                    let Some(child_type) = resolve_class(index, type_path, &comp.type_name) else {
                        // Unresolvable type (source library / cross-doc) — skip.
                        continue;
                    };
                    chain.push(comp.name.clone());
                    modifier_scopes.push((type_path.to_string(), comp.name.clone()));
                    walk(
                        index,
                        type_path,
                        child_type,
                        chain,
                        modifier_scopes,
                        visited,
                        out,
                    );
                    modifier_scopes.pop();
                    chain.pop();
                }
            }
        }

        visited.remove(type_path);
    }

    let mut out = Vec::new();
    let mut chain: Vec<String> = Vec::new();
    let mut modifier_scopes: Vec<(String, String)> = Vec::new();
    let mut visited: std::collections::HashSet<String> = std::collections::HashSet::new();
    walk(
        index,
        class,
        class,
        &mut chain,
        &mut modifier_scopes,
        &mut visited,
        &mut out,
    );

    // Drop sub-component rows whose value is a bare identifier matching
    // a top-level parameter — those are bindings (e.g. `airframe.g` ←
    // outer `g`), not independent knobs. Editing them is a no-op because
    // they're rebound at compile time; surfacing them just clutters the
    // panel and confuses users (issue: typing -10 in `airframe.g`
    // doesn't change anything since the row is bound to `g`).
    let top_level: std::collections::HashSet<String> = out
        .iter()
        .filter(|fp| fp.chain.is_empty())
        .map(|fp| fp.leaf.clone())
        .collect();
    out.retain(|fp| {
        if fp.chain.is_empty() {
            return true;
        }
        let v = fp.value.trim();
        let is_bare_ident = !v.is_empty() && v.chars().all(|c| c.is_alphanumeric() || c == '_');
        !(is_bare_ident && top_level.contains(v))
    });
    out
}

/// Convert a parameter's raw AST literal into a human-friendly
/// decimal form. Modelica authors routinely write `3.0e6` /
/// `1.0e-4`; that exponent form is fine for source but unreadable
/// in a parameter editor. If the string parses cleanly as a number
/// we reformat without scientific notation; anything that doesn't
/// parse (expressions, strings, booleans, enum literals) is left
/// untouched.
fn format_param_value(raw: &str) -> String {
    let trimmed = raw.trim();
    let Ok(v) = trimmed.parse::<f64>() else {
        return raw.to_string();
    };
    if !v.is_finite() {
        return raw.to_string();
    }
    if v == 0.0 {
        return "0".to_string();
    }
    // Pick a precision that preserves the value but trims trailing
    // zeros. `{:.*}` with 12 decimals + trim handles both very large
    // (3e6 → "3000000") and small (1e-4 → "0.0001") cleanly.
    let mag = v.abs();
    let decimals = if mag >= 1.0 {
        // Show up to 6 fractional digits for "normal" sized values.
        6
    } else {
        // Small values need more decimals to retain significance.
        let zeros = (-mag.log10()).ceil() as usize;
        (zeros + 6).min(20)
    };
    let s = format!("{:.*}", decimals, v);
    let s = if s.contains('.') {
        let t = s.trim_end_matches('0');
        let t = t.trim_end_matches('.');
        t.to_string()
    } else {
        s
    };
    s
}

#[cfg(test)]
mod nested_parameter_edit_target_tests {
    use super::FlatParam;

    #[test]
    fn direct_parameter_targets_its_own_binding() {
        let row = FlatParam {
            chain: Vec::new(),
            leaf: "throughput".to_string(),
            value: "12".to_string(),
            description: String::new(),
        };
        assert_eq!(row.edit_target(), ("throughput".to_string(), String::new()));
    }

    #[test]
    fn nested_parameter_targets_the_root_component_with_qualified_path() {
        let row = FlatParam {
            chain: vec!["engine".to_string(), "combustor".to_string()],
            leaf: "efficiency".to_string(),
            value: "0.8".to_string(),
            description: String::new(),
        };
        assert_eq!(
            row.edit_target(),
            ("engine".to_string(), "combustor.efficiency".to_string())
        );
    }

    #[test]
    fn nested_modifier_override_is_shown_on_the_parameter_row() {
        let source = r#"
model Combustor
  parameter Real eta = 0.5;
end Combustor;
model Engine
  Combustor combustor(eta = 0.65);
end Engine;
model Plant
  Engine engine(combustor(eta = 0.75));
end Plant;
"#;
        let ast = rumoca_phase_parse::parse_to_ast(source, "nested_telemetry.mo").unwrap();
        let mut index = lunco_modelica_index::index::ModelicaIndex::new();
        index.rebuild_from_ast(&ast);
        let rows = super::flatten_class_parameters(&index, "Plant");
        let efficiency = rows
            .iter()
            .find(|row| row.path() == "engine.combustor.eta")
            .unwrap();
        assert_eq!(efficiency.value, "0.75");
    }

    #[test]
    fn variables_are_grouped_by_component_and_filtered() {
        let names = ["tank.level", "tank.Inflow", "time_constant"]
            .map(str::to_owned)
            .into();
        let all = super::grouped(&names, "");
        assert_eq!(all["tank"], ["tank.Inflow", "tank.level"]);
        assert_eq!(all.len(), 2);
        assert_eq!(super::grouped(&names, "inflow")["tank"], ["tank.Inflow"]);
        assert!(super::grouped(&names, "pump").is_empty());
    }
}
