//! The Requirement Details panel: everything about the requirement or model element
//! chosen last. It is a [`lunco_ui::property_panel`].

use bevy::prelude::*;
use lunco_doc_bevy::DocumentRegistry;
use lunco_sysml::SysmlDocument;
use lunco_sysml_ir::VerificationVerdict;
use lunco_ui::property_panel::{Rows, publish_property_panel};
use lunco_workbench_core::PanelCtx;
use lunco_workbench_core::source::UnsavedSources;

use crate::requirements::{Chosen, run_blocker, short_name, source_request};
use crate::status::{EvidenceState, Facts, TestState};
use crate::verification::{
    CancelSysmlVerification, RunSysmlVerification, SysmlVerificationRuns, VerificationRunResult,
};
use crate::view_model::{
    AnalysisState, ModelElementView, RequirementRole, RequirementView, RuntimeRequirementEvidence,
    SysmlRequirementsViewModel,
};

/// Panel id, exposure namespace and form id.
pub(crate) const DETAILS: &str = "sysml_requirement_details";

/// So many parameters get a search field.
const MANY_PARAMETERS: usize = 12;

/// How much of what a test printed is shown.
const OUTPUT_LINES: usize = 40;

pub(crate) fn publish_details(world: &mut World) {
    let chosen = world.resource::<Chosen>().clone();
    let subject = match &chosen {
        Chosen::Nothing => "nothing".to_owned(),
        Chosen::Requirement(name) => format!("requirement {}", name.replace('/', " ")),
        Chosen::Element(name) => format!("element {}", name.replace('/', " ")),
    };
    publish_property_panel(world, DETAILS, subject, |rows, ctx| {
        let facts = Facts {
            model: ctx.resource_expect::<SysmlRequirementsViewModel>(),
            runs: ctx.resource_expect::<SysmlVerificationRuns>(),
        };
        match &facts.model.state {
            AnalysisState::NoActiveTwin => {
                return rows.note("Open a Twin with SysML sources to see its requirements.");
            }
            AnalysisState::Waiting => return rows.note("Reading the SysML sources…"),
            AnalysisState::NoSources => {
                return rows.note("This Twin has no .sysml or .kerml sources.");
            }
            AnalysisState::Failed(errors) => {
                return errors.iter().for_each(|error| rows.problem(error));
            }
            AnalysisState::Ready => {}
        }
        match &chosen {
            Chosen::Nothing => rows.note("Choose a requirement in SysML Requirements."),
            Chosen::Requirement(name) => match facts.model.requirement(name) {
                Some(requirement) => requirement_rows(rows, ctx, facts, requirement),
                None => rows.note(format!("{name} is not in the sources any more.")),
            },
            Chosen::Element(name) => match facts.model.element(name) {
                Some(element) => element_rows(rows, ctx, facts, element),
                None => rows.note(format!("{name} is not in the sources any more.")),
            },
        }
    });
}

/// A button that shows another element here.
fn element_action(rows: &mut Rows, name: &str, label: &str, element: &ModelElementView) {
    let chosen = Chosen::Element(element.qualified_name.clone());
    rows.hint(&element.qualified_name)
        .action(name, label, move |ctx| {
            let chosen = chosen.clone();
            ctx.resource_scope::<Chosen, _>(|_, shown| *shown = chosen);
        });
}

/// Where something is declared, with a button that opens the source there.
fn source_rows(
    rows: &mut Rows,
    model: &SysmlRequirementsViewModel,
    path: Option<&std::path::Path>,
    line: Option<usize>,
) {
    let Some(path) = path else {
        return;
    };
    let line_text = line.map_or(String::new(), |line| format!(":{line}"));
    rows.value("source", "Source", format!("{}{line_text}", path.display()));
    if let Some(request) = source_request(model, path, line) {
        rows.action("open-source", "Open the source", move |ctx| {
            ctx.trigger(request.clone());
        });
    }
}

fn requirement_rows(rows: &mut Rows, ctx: &PanelCtx, facts: Facts, requirement: &RequirementView) {
    let overall = facts.overall(requirement);
    rows.hint(&requirement.qualified_name)
        .value("name", "Requirement", &requirement.display_name);
    rows.hint(overall.explanation())
        .value("status", "Status", overall.label());
    let evidence = facts.evidence(requirement);
    rows.hint(evidence.explanation())
        .value("evidence", "Evidence", evidence.label());
    let tests = facts.tests(requirement);
    rows.hint(tests.state.explanation())
        .value("tests", "Tests", tests.label());

    if rows.section("statement", "Statement", true) {
        if requirement.statement.is_empty() {
            rows.note("The requirement has no text.");
        }
        for paragraph in &requirement.statement {
            rows.note(paragraph);
        }
        rows.value(
            "kind",
            "Kind",
            match requirement.role {
                RequirementRole::Definition => "Definition, to be used by requirements",
                RequirementRole::Usage => "Requirement of the model",
            },
        );
        source_rows(
            rows,
            facts.model,
            requirement.relative_path.as_deref(),
            requirement.line,
        );
        let definition = requirement.definition_handle.and_then(|handle| {
            let mut all = facts.model.requirements.iter();
            all.find(|definition| definition.handle == handle)
        });
        if let Some(definition) = definition {
            let chosen = Chosen::Requirement(definition.qualified_name.clone());
            rows.hint(&definition.qualified_name).action(
                "definition",
                &format!("Show its definition {}", definition.display_name),
                move |ctx| {
                    let chosen = chosen.clone();
                    ctx.resource_scope::<Chosen, _>(|_, shown| *shown = chosen);
                },
            );
        }
    }
    if rows.section("model", "In the model", true) {
        rows.hint("A formal criterion is a `require` constraint of the requirement.")
            .value(
                "criterion",
                "Formal criterion",
                if requirement.has_required_constraint {
                    "Yes"
                } else {
                    "Missing"
                },
            );
        for (index, subject) in requirement.subjects.iter().enumerate() {
            let name = format!("subject-{index}");
            let label = match &subject.type_name {
                Some(type_name) => format!("{} : {type_name}", subject.name),
                None => subject.name.clone(),
            };
            match &subject.target {
                Some(target) => {
                    element_action(rows, &name, &format!("Subject {label}"), target);
                }
                None if subject.ambiguous_target => {
                    rows.hint("Several elements have this type name.")
                        .value(&name, "Subject", label);
                }
                None => rows.value(&name, "Subject", label),
            }
        }
        if requirement.subjects.is_empty() {
            rows.value("subject", "Subject", "None declared");
        }
        for (index, element) in requirement.satisfied_by.iter().enumerate() {
            element_action(
                rows,
                &format!("satisfied-{index}"),
                &format!("Satisfied by {}", element.display_name),
                element,
            );
        }
        if requirement.satisfied_by.is_empty() {
            rows.value("satisfied", "Satisfied by", "No satisfy link");
        }
    }
    test_rows(rows, ctx, facts, requirement);
    for (index, record) in facts.evidence_records(requirement).iter().enumerate() {
        evidence_rows(rows, facts, index, record);
    }
}

fn test_rows(rows: &mut Rows, ctx: &PanelCtx, facts: Facts, requirement: &RequirementView) {
    let blocker = run_blocker(
        facts,
        ctx.resource::<DocumentRegistry<SysmlDocument>>(),
        ctx.resource::<UnsavedSources>(),
    );
    if requirement.verification_cases.is_empty() && rows.section("no-tests", "Tests", true) {
        rows.note(match requirement.role {
            RequirementRole::Definition => "Tests verify the requirements that use it.",
            RequirementRole::Usage => "No verification has a verify link to it.",
        });
    }
    for (index, test) in requirement.verification_cases.iter().enumerate() {
        let mapping = facts
            .model
            .verification_cases
            .iter()
            .find(|case| case.name == *test);
        let state = match mapping {
            Some(_) => facts.test(test),
            None => TestState::NoRunner,
        };
        let title = format!("Test {} · {}", short_name(test), state.label());
        if !rows.section(&format!("test-{index}"), &title, true) {
            continue;
        }
        let Some(mapping) = mapping else {
            rows.note("twin.toml maps no scene to this verification.");
            let manifest = lunco_twin::MANIFEST_FILENAME.as_ref();
            let request = source_request(facts.model, manifest, None);
            if let Some(request) = request.filter(|_| facts.model.has_manifest) {
                rows.action("mapping", "Open twin.toml", move |ctx| {
                    ctx.trigger(request.clone());
                });
            }
            continue;
        };
        rows.hint(state.explanation())
            .value("scene", "Scene", mapping.scene.display().to_string());
        if let Some(element) = &mapping.source_element {
            element_action(rows, "verification", "Show the verification", element);
        }
        let (Some(twin_id), Some(source_revision)) =
            (facts.model.twin_id, facts.model.source_revision)
        else {
            continue;
        };
        let name = test.clone();
        match state {
            TestState::Running => {
                let output = facts.runs.active_output(twin_id, test);
                if let Some((_, elapsed)) = output {
                    rows.note(format!("Running for {:.0} s", elapsed.as_secs_f32()));
                }
                rows.action("stop", "Stop", move |ctx| {
                    ctx.trigger(CancelSysmlVerification {
                        twin_id,
                        name: name.clone(),
                    });
                });
                if let Some((output, _)) = output {
                    output_rows(rows, index, output);
                }
            }
            TestState::Queued => rows.note(state.explanation()),
            _ => {
                match blocker {
                    Some(blocker) => rows.note(blocker),
                    None => rows.action("run", "Run the test", move |ctx| {
                        ctx.trigger(RunSysmlVerification {
                            twin_id,
                            source_revision,
                            name: name.clone(),
                        });
                    }),
                }
                if let Some(result) = facts.runs.result(twin_id, test) {
                    result_rows(rows, index, result);
                }
            }
        }
    }
}

fn result_rows(rows: &mut Rows, index: usize, result: &VerificationRunResult) {
    let seconds = result.elapsed.as_secs_f32();
    rows.note(format!("{} · {seconds:.1} s", result.summary));
    if let Some(observed) = result
        .observed_source_revision
        .filter(|_| !result.source_revision_matches)
    {
        rows.problem(format!(
            "The test read source revision {observed} instead of {}.",
            result.source_revision
        ));
    }
    for diagnostic in &result.diagnostics {
        rows.problem(diagnostic);
    }
    output_rows(rows, index, &result.output);
}

/// The end of what a test printed.
fn output_rows(rows: &mut Rows, index: usize, output: &str) {
    if output.trim().is_empty() || !rows.section(&format!("output-{index}"), "Output", false) {
        return;
    }
    let lines: Vec<&str> = output.trim_end().lines().collect();
    let skipped = lines.len().saturating_sub(OUTPUT_LINES);
    if skipped > 0 {
        rows.note(format!("The last {OUTPUT_LINES} of {} lines", lines.len()));
    }
    for line in &lines[skipped..] {
        rows.note(line);
    }
}

fn evidence_rows(rows: &mut Rows, facts: Facts, index: usize, record: &RuntimeRequirementEvidence) {
    let state = facts.record(record);
    let title = format!("Evidence {} · {}", record.channel, state.label());
    let open = !matches!(state, EvidenceState::Pass | EvidenceState::Stale);
    if !rows.section(&format!("evidence-{index}"), &title, open) {
        return;
    }
    let counts = [
        (record.checks, "checks"),
        (record.failures, "failed"),
        (record.inconclusive, "inconclusive"),
        (record.unverified, "unverified"),
        (record.errors, "errors"),
    ];
    let counts: Vec<String> = counts
        .iter()
        .filter(|(count, what)| *count > 0 || *what == "checks")
        .map(|(count, what)| format!("{count} {what}"))
        .collect();
    rows.value("counts", "Checks", counts.join(", "));
    let verification = record.verification.as_deref().unwrap_or("Not given");
    rows.value("verification", "Verification", verification);
    rows.value("tick", "Simulation tick", record.sim_tick.to_string());
    if record.details.is_empty() {
        rows.note("The channel reported counts only.");
    }
    for check in &record.details {
        let verdict = match check.verdict {
            VerificationVerdict::Pass => "PASS",
            VerificationVerdict::Fail => "FAIL",
            VerificationVerdict::Inconclusive => "INCONCLUSIVE",
            VerificationVerdict::Unverified => "UNVERIFIED",
            VerificationVerdict::Error => "ERROR",
        };
        let about = [&check.id, &check.kind, &check.component, &check.path];
        let about: Vec<&str> = about.into_iter().flatten().map(String::as_str).collect();
        rows.heading(format!("{verdict} {}", about.join(" · ")));
        if let Some(error) = &check.error {
            rows.problem(error);
        }
        if let Some(actual) = &check.actual {
            rows.note(format!("Actual: {actual}"));
        }
        if let Some(expected) = &check.expected {
            rows.note(format!("Expected: {expected}"));
        }
    }
    let shown = record.details.len();
    if shown > 0 && u64::try_from(shown).is_ok_and(|shown| shown < record.checks) {
        rows.note(format!(
            "{shown} of {} checks; those that did not pass come first.",
            record.checks
        ));
    }
}

fn element_rows(rows: &mut Rows, ctx: &PanelCtx, facts: Facts, element: &ModelElementView) {
    let model = facts.model;
    rows.hint(&element.qualified_name)
        .value("name", "Element", &element.display_name);
    rows.value("kind", "Kind", kind_label(&element.kind));
    source_rows(
        rows,
        model,
        element.relative_path.as_deref(),
        Some(element.line),
    );
    let owner = element.owner_handle.and_then(|owner| {
        model
            .model_elements
            .iter()
            .find(|other| other.handle == owner)
    });
    if let Some(owner) = owner {
        element_action(rows, "owner", &format!("In {}", owner.display_name), owner);
    }
    let children = model.structure(element.handle);
    if !children.is_empty()
        && rows.section("contains", &format!("Contains {}", children.len()), true)
    {
        for (index, child) in children.iter().enumerate() {
            let child = &child.element;
            let label = format!("{} · {}", child.display_name, kind_label(&child.kind));
            element_action(rows, &format!("child-{index}"), &label, child);
        }
    }
    let Some(parameters) = model.model_attributes.get(&element.handle) else {
        return;
    };
    let title = format!("Parameters ({})", parameters.len());
    if !rows.section("parameters", &title, true) {
        return;
    }
    let typed = if parameters.len() > MANY_PARAMETERS {
        rows.search(ctx, "search", "Find").trim().to_lowercase()
    } else {
        String::new()
    };
    for (index, parameter) in parameters.iter().enumerate() {
        let type_name = parameter.type_name.as_deref().unwrap_or("no type");
        let value = match (&parameter.value, &parameter.expression) {
            (Some(value), _) => value.as_str(),
            (None, Some(_)) => "Unresolved",
            (None, None) => "Unassigned",
        };
        let found = [parameter.name.as_str(), type_name, value]
            .iter()
            .any(|text| text.to_lowercase().contains(&typed));
        if !found {
            continue;
        }
        let expression = parameter
            .expression
            .as_deref()
            .unwrap_or("no initial value");
        rows.hint(&format!("{type_name} = {expression}")).value(
            &format!("parameter-{index}"),
            &parameter.name,
            value,
        );
    }
}

pub(crate) fn kind_label(kind: &str) -> &str {
    match kind {
        "PartDefinition" => "Part definition",
        "PartUsage" => "Part",
        "PortDefinition" => "Port definition",
        "PortUsage" => "Port",
        "ItemDefinition" => "Item definition",
        "ItemUsage" => "Item",
        "InterfaceDefinition" => "Interface definition",
        "InterfaceUsage" => "Interface",
        "ConnectionDefinition" => "Connection definition",
        "ConnectionUsage" => "Connection",
        kind => kind,
    }
}
