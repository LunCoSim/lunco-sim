//! The SysML Requirements panel: a table of the requirements of the active Twin,
//! the problems of its sources, and the buttons that run its tests.

use bevy::prelude::*;
use lunco_command_contracts::Ack;
use lunco_core::{Command, on_command, register_commands};
use lunco_doc_bevy::DocumentRegistry;
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_sysml::SysmlDocument;
use lunco_ui::RuntimeUiForms;
use lunco_workbench_core::source::{OpenTwinSource, UnsavedSources};

use crate::status::{FILTERS, Facts, ORDERS, OverallState, mentions};
use crate::verification::{
    CancelSysmlVerification, CancelSysmlVerificationSuite, RunSysmlVerificationSuite,
    SysmlVerificationRuns, VerificationRunOutcome,
};
use crate::view_model::{AnalysisState, RequirementRole, SysmlRequirementsViewModel};

/// Panel id, exposure namespace and form id.
pub(crate) const REQUIREMENTS: &str = "sysml_requirements";

/// What the Requirement Details panel is about, by qualified name.
#[derive(Resource, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Chosen {
    #[default]
    Nothing,
    Requirement(String),
    /// Any other element of the model.
    Element(String),
}

/// Something wrong with the sources or with the tests that twin.toml registers.
struct Problem {
    /// The file and the line in it.
    place: (std::path::PathBuf, usize),
    text: String,
}

fn problems(model: &SysmlRequirementsViewModel) -> Vec<Problem> {
    let sources = model.parser_diagnostics.iter().map(|diagnostic| {
        let mut files = model.source_files.iter();
        let file = files.find(|file| file.logical_uri == diagnostic.logical_uri);
        Problem {
            place: (
                file.map(|file| file.relative_path.clone())
                    .unwrap_or_else(|| (&diagnostic.logical_uri).into()),
                diagnostic.line,
            ),
            text: diagnostic.message.clone(),
        }
    });
    let setup = model.verification_setup_errors.iter().map(|error| Problem {
        place: (lunco_twin::MANIFEST_FILENAME.into(), 1),
        text: error.clone(),
    });
    sources.chain(setup).collect()
}

/// Ask the source editor for a file of the Twin that the model is made of.
pub(crate) fn source_request(
    model: &SysmlRequirementsViewModel,
    path: &std::path::Path,
    line: Option<usize>,
) -> Option<OpenTwinSource> {
    Some(OpenTwinSource {
        twin_root: model.twin_root.as_ref()?.to_string_lossy().into_owned(),
        relative_path: path.to_string_lossy().into_owned(),
        pinned: false,
        focus: None,
        line: line.and_then(|line| u32::try_from(line).ok()),
    })
}

/// Why no test can be started now.
pub(crate) fn run_blocker(
    facts: Facts,
    documents: Option<&DocumentRegistry<SysmlDocument>>,
    unsaved: Option<&UnsavedSources>,
) -> Option<&'static str> {
    let unsaved = facts.model.source_files.iter().any(|file| {
        file.has_unsaved_document(documents)
            || unsaved.is_some_and(|unsaved| unsaved.0.contains(&file.absolute_path))
    });
    if facts.model.analysis_has_errors {
        Some("Fix the problems of the SysML sources before running tests.")
    } else if !facts.model.verification_setup_errors.is_empty() {
        Some("Fix the test setup in twin.toml before running tests.")
    } else if unsaved {
        Some("Save the SysML sources first: tests read the saved files.")
    } else if cfg!(target_arch = "wasm32") {
        Some("Tests run in the desktop application only.")
    } else if facts.runs.has_active_run() {
        Some("Wait until the tests that run now are finished.")
    } else {
        None
    }
}

/// What the user set in the panel.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct ListSettings {
    search: String,
    filter: String,
    order: String,
    definitions: bool,
}

impl ListSettings {
    fn read(forms: &mut RuntimeUiForms) -> Self {
        let mut field = |name: &str, first: &str| match forms.application_value(REQUIREMENTS, name)
        {
            Some(value) => value.to_owned(),
            None => {
                forms.publish_application(REQUIREMENTS, [(name, first.to_owned())]);
                first.to_owned()
            }
        };
        Self {
            search: field("search", "").trim().to_lowercase(),
            filter: field("filter", FILTERS[0].0),
            order: field("order", ORDERS[0].0),
            definitions: field("definitions", "false") == "true",
        }
    }
}

pub(crate) fn publish_requirements(
    model: Res<SysmlRequirementsViewModel>,
    runs: Res<SysmlVerificationRuns>,
    chosen: Res<Chosen>,
    documents: Option<Res<DocumentRegistry<SysmlDocument>>>,
    unsaved: Option<Res<UnsavedSources>>,
    mut forms: ResMut<RuntimeUiForms>,
    mut exposures: ResMut<EngineExposures>,
    mut shown: Local<Option<ListSettings>>,
) {
    let settings = ListSettings::read(forms.bypass_change_detection());
    let current = shown.as_ref() == Some(&settings)
        && !model.is_changed()
        && !runs.is_changed()
        && !chosen.is_changed()
        && !documents.as_ref().is_some_and(Res::is_changed)
        && !unsaved.as_ref().is_some_and(Res::is_changed);
    // The time a test runs goes on by itself.
    if current && !runs.has_active_run() {
        return;
    }
    let facts = Facts {
        model: &model,
        runs: &runs,
    };
    exposures.retain_across_scenes(REQUIREMENTS);
    let mut surface = exposures.writer(REQUIREMENTS);
    let (state, message) = match &model.state {
        AnalysisState::NoActiveTwin => (
            "none",
            "Open a Twin with SysML sources to see its requirements.".to_owned(),
        ),
        AnalysisState::Waiting => ("waiting", "Reading the SysML sources…".to_owned()),
        AnalysisState::NoSources => (
            "empty",
            "This Twin has no .sysml or .kerml sources.".to_owned(),
        ),
        AnalysisState::Failed(errors) => ("failed", errors.join("\n")),
        AnalysisState::Ready => ("ready", String::new()),
    };
    surface.property("state", state);
    surface.property("message", message);

    let in_scope: Vec<_> = model
        .requirements
        .iter()
        .filter(|requirement| settings.definitions || requirement.role == RequirementRole::Usage)
        .collect();
    let filters = FILTERS.iter().filter_map(|(key, label)| {
        let count = in_scope
            .iter()
            .filter(|requirement| facts.matches(requirement, key))
            .count();
        let offered = count > 0 || *key == settings.filter || *key == FILTERS[0].0;
        offered.then(|| ExposureValue::row(key, &[("label", &format!("{label} ({count})"))]))
    });
    surface.property("filters", ExposureValue::Array(filters.collect()));
    let orders = ORDERS
        .iter()
        .map(|(key, label)| ExposureValue::row(key, &[("label", label)]));
    surface.property("orders", ExposureValue::Array(orders.collect()));

    let mut listed: Vec<_> = in_scope
        .iter()
        .copied()
        .filter(|requirement| facts.matches(requirement, &settings.filter))
        .filter(|requirement| mentions(requirement, &settings.search))
        .collect();
    facts.sort(&mut listed, &settings.order);
    let mut verified = 0;
    let rows = listed
        .iter()
        .map(|requirement| {
            let overall = facts.overall(requirement);
            verified += usize::from(overall == OverallState::Verified);
            ExposureValue::row(
                &requirement.qualified_name,
                &[
                    ("name", &requirement.display_name),
                    ("status", overall.label()),
                    ("tests", &facts.tests(requirement).label()),
                    ("class", overall.tone().class()),
                ],
            )
        })
        .collect();
    surface.property("rows", ExposureValue::Array(rows));
    surface.property(
        "count",
        format!(
            "{} of {} · {verified} verified",
            listed.len(),
            in_scope.len()
        ),
    );

    let problems = problems(&model);
    surface.property("has_problems", !problems.is_empty());
    let rows = problems.iter().enumerate().map(|(index, problem)| {
        let (path, line) = &problem.place;
        ExposureValue::row(
            &index.to_string(),
            &[
                ("at", &format!("{}:{line}", path.display())),
                ("text", &problem.text),
            ],
        )
    });
    surface.property("problems", ExposureValue::Array(rows.collect()));

    let blocker = run_blocker(facts, documents.as_deref(), unsaved.as_deref());
    let running = runs.has_active_run();
    surface.property("running", running);
    surface.property(
        "progress",
        progress(facts).unwrap_or_else(|| match blocker {
            Some(blocker) if !running => blocker.to_owned(),
            _ => String::new(),
        }),
    );
    let all = facts.all_mapped_tests().len();
    surface.property("blocked", blocker.is_some() && !running && all > 0);
    let of_chosen = chosen_tests(facts, &chosen).len();
    let failed = facts.last_suite_failures().len();
    for (name, label, count) in [
        ("run_chosen", "Run its tests", of_chosen),
        ("run_all", "Run all tests", all),
        ("run_failed", "Run the failed again", failed),
    ] {
        surface.property(&format!("can_{name}"), count > 0 && blocker.is_none());
        surface.property(name, format!("{label} ({count})"));
    }
    let report = if running { None } else { report(facts) };
    surface.property("has_report", report.is_some());
    surface.property("report", report.unwrap_or_default());
    surface.visible(true);
    *shown = Some(settings);
}

/// The mapped tests of the requirement that is shown in the details.
fn chosen_tests(facts: Facts, chosen: &Chosen) -> Vec<String> {
    let Chosen::Requirement(name) = chosen else {
        return Vec::new();
    };
    let requirement = facts.model.requirement(name);
    requirement
        .map(|requirement| facts.mapped_tests(requirement).into_iter().collect())
        .unwrap_or_default()
}

fn progress(facts: Facts) -> Option<String> {
    let twin = facts.model.twin_id?;
    let running = facts.runs.active_case().filter(|(of, _)| *of == twin);
    let running = running.map(|(_, name)| {
        let elapsed = facts.runs.active_output(twin, name);
        let seconds = elapsed.map_or(0.0, |(_, elapsed)| elapsed.as_secs_f32());
        format!("Running {} · {seconds:.0} s", short_name(name))
    });
    let Some((started, total, _, stopping)) = facts.runs.suite_progress(twin) else {
        return running;
    };
    Some(if stopping {
        "Stopping…".to_owned()
    } else {
        let running = running.unwrap_or_else(|| "Preparing the next test".to_owned());
        format!("{running} · {started} of {total}")
    })
}

/// How the last run of several tests went, and where the evidence is from.
fn report(facts: Facts) -> Option<String> {
    let mut said = Vec::new();
    if let Some(suite) = facts
        .model
        .twin_id
        .and_then(|twin| facts.runs.last_suite(twin))
    {
        let count = |wanted: fn(&VerificationRunOutcome) -> bool| {
            let cases = suite.cases.iter();
            cases.filter(|case| wanted(&case.outcome)).count()
        };
        let passed = count(|outcome| *outcome == VerificationRunOutcome::Passed);
        let failed = count(|outcome| *outcome == VerificationRunOutcome::Failed);
        let other = suite.cases.len() - passed - failed;
        let mut text = format!("Last run: {passed} passed, {failed} failed");
        if other > 0 {
            text.push_str(&format!(", {other} without a verdict"));
        }
        if suite.stopped {
            text.push_str(", stopped");
        }
        if Some(suite.source_revision) != facts.model.source_revision {
            text.push_str(", on an older source");
        }
        said.push(text);
    }
    if facts.model.stale_verification {
        said.push("The evidence belongs to an older source; run the tests again.".to_owned());
    } else if let (Some(channel), Some(tick)) = (
        &facts.model.verification_channel,
        facts.model.verification_sim_tick,
    ) {
        said.push(format!("Latest evidence: {channel}, tick {tick}"));
    }
    (!said.is_empty()).then(|| said.join("\n"))
}

/// The last part of a qualified name.
pub(crate) fn short_name(qualified: &str) -> &str {
    qualified.rsplit("::").next().unwrap_or(qualified)
}

/// Show a requirement of the active Twin in the Requirement Details panel.
#[Command(default, window)]
pub struct SelectSysmlRequirement {
    /// Qualified name of the requirement, such as `Rover::powerBudget`.
    pub requirement: String,
}

/// Run tests that the active Twin's twin.toml maps to its SysML verifications, one
/// after another, each in a scene run without a window. Their verdicts and evidence
/// show in the SysML panels.
#[Command(default, window)]
pub struct RunSysmlTests {
    /// `chosen` for the tests of the requirement in Requirement Details, `failed`
    /// for those that failed in the last run, `all` for every mapped test.
    pub tests: String,
}

/// Stop the SysML tests that run or wait.
#[Command(default, window)]
pub struct StopSysmlTests {}

/// Open the source of a problem that the SysML Requirements panel lists.
#[Command(default, window)]
pub struct OpenSysmlProblem {
    /// Which one, counted from 0.
    pub problem: u64,
}

#[on_command(SelectSysmlRequirement)]
fn on_select_requirement(
    trigger: On<SelectSysmlRequirement>,
    model: Res<SysmlRequirementsViewModel>,
    mut chosen: ResMut<Chosen>,
) -> Result<Ack, String> {
    let name = &trigger.event().requirement;
    model
        .requirement(name)
        .ok_or_else(|| format!("the active Twin has no requirement `{name}`"))?;
    chosen.set_if_neq(Chosen::Requirement(name.clone()));
    Ok(Ack::default())
}

#[on_command(RunSysmlTests)]
fn on_run_tests(
    trigger: On<RunSysmlTests>,
    model: Res<SysmlRequirementsViewModel>,
    runs: Res<SysmlVerificationRuns>,
    chosen: Res<Chosen>,
    documents: Option<Res<DocumentRegistry<SysmlDocument>>>,
    unsaved: Option<Res<UnsavedSources>>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let facts = Facts {
        model: &model,
        runs: &runs,
    };
    let (Some(twin_id), Some(source_revision)) = (model.twin_id, model.source_revision) else {
        return Err("the active Twin has no analysed SysML sources".to_owned());
    };
    let names = match trigger.event().tests.as_str() {
        "chosen" => chosen_tests(facts, &chosen),
        "failed" => facts.last_suite_failures(),
        "all" => facts.all_mapped_tests().into_iter().collect(),
        other => {
            return Err(format!(
                "`{other}` is not a choice of tests: use chosen, failed or all"
            ));
        }
    };
    if names.is_empty() {
        return Err("there is no mapped test to run".to_owned());
    }
    if let Some(blocker) = run_blocker(facts, documents.as_deref(), unsaved.as_deref()) {
        return Err(blocker.to_owned());
    }
    commands.trigger(RunSysmlVerificationSuite {
        twin_id,
        source_revision,
        names,
    });
    Ok(Ack::default())
}

#[on_command(StopSysmlTests)]
fn on_stop_tests(
    _trigger: On<StopSysmlTests>,
    model: Res<SysmlRequirementsViewModel>,
    runs: Res<SysmlVerificationRuns>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let twin_id = model.twin_id.ok_or("no Twin is open")?;
    if runs.suite_progress(twin_id).is_some() {
        commands.trigger(CancelSysmlVerificationSuite { twin_id });
    } else if let Some((_, name)) = runs.active_case().filter(|(of, _)| *of == twin_id) {
        commands.trigger(CancelSysmlVerification {
            twin_id,
            name: name.to_owned(),
        });
    } else {
        return Err("no SysML test is running".to_owned());
    }
    Ok(Ack::default())
}

#[on_command(OpenSysmlProblem)]
fn on_open_problem(
    trigger: On<OpenSysmlProblem>,
    model: Res<SysmlRequirementsViewModel>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let index = trigger.event().problem;
    let listed = problems(&model);
    let problem = usize::try_from(index)
        .ok()
        .and_then(|index| listed.get(index))
        .ok_or_else(|| format!("the SysML sources have no problem {index}"))?;
    let (path, line) = &problem.place;
    let request = source_request(&model, path, Some(*line)).ok_or("the Twin has no folder")?;
    commands.trigger(request);
    Ok(Ack::default())
}

register_commands!(
    on_select_requirement,
    on_run_tests,
    on_stop_tests,
    on_open_problem
);

pub(crate) fn install(app: &mut App) {
    register_all_commands(app);
}
