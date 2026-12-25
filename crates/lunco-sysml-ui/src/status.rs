//! What is known about each requirement: its evidence, its tests and how much of it
//! the model covers. These stay apart; [`Facts::overall`] sums them up.

use std::collections::{BTreeMap, BTreeSet};

use lunco_sysml_ir::VerificationVerdict;

use crate::verification::{SysmlVerificationRuns, VerificationRunOutcome};
use crate::view_model::{
    MAX_EVIDENCE_DETAILS_PER_REQUIREMENT, RequirementRole, RequirementView,
    RuntimeRequirementEvidence, SysmlRequirementsViewModel,
};

/// The analysed model and the results of its tests.
#[derive(Clone, Copy)]
pub(crate) struct Facts<'a> {
    pub model: &'a SysmlRequirementsViewModel,
    pub runs: &'a SysmlVerificationRuns,
}

/// How good a state is, as the class of a table row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tone {
    Good,
    Bad,
    Doubt,
    Quiet,
}

impl Tone {
    pub(crate) fn class(self) -> &'static str {
        match self {
            Self::Good => "good",
            Self::Bad => "bad",
            Self::Doubt => "doubt",
            Self::Quiet => "quiet",
        }
    }
}

/// How the tests of a requirement went, or one of them. What needs attention first
/// comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum TestState {
    Fail,
    Error,
    RunError,
    NoVerdict,
    NoRunner,
    NoVerify,
    NotRun,
    Stale,
    Cancelled,
    Partial,
    Inconclusive,
    Unverified,
    Queued,
    Running,
    Pass,
}

impl TestState {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Fail => "FAIL",
            Self::Error => "ERROR",
            Self::RunError => "RUN ERROR",
            Self::NoVerdict => "NO VERDICT",
            Self::NoRunner => "NO RUNNER",
            Self::NoVerify => "NO VERIFY",
            Self::NotRun => "NOT RUN",
            Self::Stale => "STALE",
            Self::Cancelled => "CANCELLED",
            Self::Partial => "PARTIAL",
            Self::Inconclusive => "INCONCLUSIVE",
            Self::Unverified => "UNVERIFIED",
            Self::Queued => "QUEUED",
            Self::Running => "RUNNING",
            Self::Pass => "PASS",
        }
    }

    pub(crate) fn explanation(self) -> &'static str {
        match self {
            Self::Fail => "A linked test failed on the current source.",
            Self::Error => "A linked verification had an evaluation error.",
            Self::RunError => "The runner could not give a result that can be trusted.",
            Self::NoVerdict => "A test ended without a verification verdict.",
            Self::NoRunner => "A verify link has no test in twin.toml.",
            Self::NoVerify => "The requirement has no resolved verify link.",
            Self::NotRun => "Tests are linked, but none has a result for the current source.",
            Self::Stale => "The result belongs to an older source.",
            Self::Cancelled => "The run was stopped before it gave a verdict.",
            Self::Partial => "Some linked tests passed; the others need a result.",
            Self::Inconclusive => "The evidence is not enough to pass or fail.",
            Self::Unverified => {
                "The verification did not establish whether the requirement is met."
            }
            Self::Queued => "The test waits for the ones before it.",
            Self::Running => "A linked test is running or queued.",
            Self::Pass => "All linked tests passed on the current source.",
        }
    }
}

impl From<&VerificationRunOutcome> for TestState {
    fn from(outcome: &VerificationRunOutcome) -> Self {
        match outcome {
            VerificationRunOutcome::Passed => Self::Pass,
            VerificationRunOutcome::Failed => Self::Fail,
            VerificationRunOutcome::Inconclusive => Self::Inconclusive,
            VerificationRunOutcome::Unverified => Self::Unverified,
            VerificationRunOutcome::Error => Self::Error,
            VerificationRunOutcome::Cancelled => Self::Cancelled,
            VerificationRunOutcome::NoVerdict => Self::NoVerdict,
            VerificationRunOutcome::RunError(_) => Self::RunError,
        }
    }
}

/// The tests of one requirement together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Tests {
    pub state: TestState,
    /// How many tests are in that state; for the ones that count up to all, how
    /// many passed.
    count: usize,
    mapped: usize,
}

impl Tests {
    pub(crate) fn label(&self) -> String {
        let label = self.state.label();
        match self.state {
            TestState::Pass | TestState::Partial | TestState::Running | TestState::Fail => {
                format!("{label} · {}/{}", self.count, self.mapped)
            }
            TestState::Inconclusive
            | TestState::Unverified
            | TestState::Error
            | TestState::RunError => format!("{label} · {}", self.count),
            _ => label.to_owned(),
        }
    }
}

/// What the structured checks of a requirement say. What needs attention first
/// comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum EvidenceState {
    Fail,
    Error,
    Inconclusive,
    Unverified,
    Stale,
    NoEvidence,
    Pass,
}

impl EvidenceState {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Fail => "FAIL",
            Self::Error => "ERROR",
            Self::Inconclusive => "INCONCLUSIVE",
            Self::Unverified => "UNVERIFIED",
            Self::Stale => "STALE",
            Self::NoEvidence => "NO EVIDENCE",
            Self::Pass => "PASS",
        }
    }

    pub(crate) fn explanation(self) -> &'static str {
        match self {
            Self::Fail => "Checks of the current source include failures.",
            Self::Error => "A check of the current source had an evaluation error.",
            Self::Inconclusive => "The checks of the current source neither pass nor fail.",
            Self::Unverified => "The checks of the current source do not verify it.",
            Self::Stale => "The only checks belong to an older source.",
            Self::NoEvidence => "No structured check reported on this requirement.",
            Self::Pass => "The checks of the current source have no failures.",
        }
    }
}

/// Everything known about a requirement in one word. What needs attention first
/// comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum OverallState {
    Failed,
    Error,
    RunError,
    InvalidModel,
    Inconclusive,
    Stale,
    Running,
    Incomplete,
    Verified,
}

impl OverallState {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Failed => "FAILED",
            Self::Error => "ERROR",
            Self::RunError => "RUN ERROR",
            Self::InvalidModel => "INVALID MODEL",
            Self::Inconclusive => "INCONCLUSIVE",
            Self::Stale => "STALE",
            Self::Running => "RUNNING",
            Self::Incomplete => "INCOMPLETE",
            Self::Verified => "VERIFIED",
        }
    }

    pub(crate) fn tone(self) -> Tone {
        match self {
            Self::Failed | Self::Error | Self::RunError | Self::InvalidModel => Tone::Bad,
            Self::Inconclusive | Self::Stale => Tone::Doubt,
            Self::Running | Self::Incomplete => Tone::Quiet,
            Self::Verified => Tone::Good,
        }
    }

    pub(crate) fn explanation(self) -> &'static str {
        match self {
            Self::Failed => "A check or a linked test of the current source failed.",
            Self::Error => "A check or a linked test had an evaluation error.",
            Self::RunError => "A linked test could not give a result that can be trusted.",
            Self::InvalidModel => "The source has errors, so nothing in it can be verified.",
            Self::Inconclusive => "The evidence does not establish whether it passed or failed.",
            Self::Stale => "The evidence or a test result belongs to an older source.",
            Self::Running => "A linked test is running or queued.",
            Self::Incomplete => {
                "A formal criterion, a mapped test, evidence or a passing test is missing."
            }
            Self::Verified => {
                "The model covers it, and the current evidence and all linked tests pass."
            }
        }
    }
}

/// How the list can be narrowed down: key and label.
pub(crate) const FILTERS: &[(&str, &str)] = &[
    ("all", "All"),
    ("missing_criteria", "Without a formal criterion"),
    ("missing_verify", "Without a verify link"),
    ("unmapped", "With tests that are not mapped"),
    ("not_run", "Tests not run"),
    ("needs_result", "Tests without a verdict"),
    ("failed_tests", "Failed tests"),
    ("stale_tests", "Outdated test results"),
    ("suite_failures", "Failed in the last run"),
    ("failed_evidence", "Failed evidence"),
    ("unverified_evidence", "Unverified evidence"),
    ("stale_evidence", "Outdated evidence"),
    ("missing_evidence", "Without evidence"),
];

/// How the list can be ordered: key and label. The first one puts requirements with
/// passing evidence before the others.
pub(crate) const ORDERS: &[(&str, &str)] = &[
    ("passed_first", "Passed first"),
    ("name", "By name"),
    ("status", "By status"),
    ("evidence", "By evidence"),
    ("tests", "By tests"),
    ("coverage", "By coverage"),
    ("source", "By source"),
];

impl Facts<'_> {
    pub(crate) fn is_mapped(&self, test: &str) -> bool {
        let mut cases = self.model.verification_cases.iter();
        cases.any(|case| case.name == test)
    }

    /// The linked tests that twin.toml maps to a scene.
    pub(crate) fn mapped_tests(&self, requirement: &RequirementView) -> BTreeSet<String> {
        let tests = requirement.verification_cases.iter();
        tests.filter(|test| self.is_mapped(test)).cloned().collect()
    }

    pub(crate) fn all_mapped_tests(&self) -> BTreeSet<String> {
        let requirements = self.model.requirements.iter();
        requirements
            .flat_map(|requirement| self.mapped_tests(requirement))
            .collect()
    }

    /// The state of one mapped test.
    pub(crate) fn test(&self, name: &str) -> TestState {
        let Some(twin) = self.model.twin_id else {
            return TestState::NotRun;
        };
        if self.runs.is_running(twin, name) {
            return TestState::Running;
        }
        if self.runs.is_queued(twin, name) {
            return TestState::Queued;
        }
        match self.runs.result(twin, name) {
            None => TestState::NotRun,
            Some(result) if Some(result.source_revision) != self.model.source_revision => {
                TestState::Stale
            }
            Some(result) => (&result.outcome).into(),
        }
    }

    pub(crate) fn tests(&self, requirement: &RequirementView) -> Tests {
        let linked = requirement.verification_cases.len();
        let states: Vec<TestState> = requirement
            .verification_cases
            .iter()
            .filter(|test| self.is_mapped(test))
            .map(|test| match self.test(test) {
                TestState::Queued => TestState::Running,
                state => state,
            })
            .collect();
        let mapped = states.len();
        let count = |wanted| states.iter().filter(|state| **state == wanted).count();
        let passed = count(TestState::Pass);
        let decisive = [
            TestState::Fail,
            TestState::Error,
            TestState::Inconclusive,
            TestState::Unverified,
            TestState::RunError,
            TestState::NoVerdict,
            TestState::Running,
            TestState::Stale,
        ];
        let state = if let Some(state) = decisive.into_iter().find(|state| count(*state) > 0) {
            state
        } else if linked == 0 {
            TestState::NoVerify
        } else if mapped < linked {
            TestState::NoRunner
        } else if passed == mapped {
            TestState::Pass
        } else if passed > 0 {
            TestState::Partial
        } else if count(TestState::Cancelled) > 0 {
            TestState::Cancelled
        } else {
            TestState::NotRun
        };
        Tests {
            state,
            count: match state {
                TestState::Partial | TestState::Running => passed,
                state => count(state),
            },
            mapped,
        }
    }

    /// Checks reported by the running scene and by the tests, one record for each
    /// channel, verification and source revision.
    pub(crate) fn evidence_records(
        &self,
        requirement: &RequirementView,
    ) -> Vec<RuntimeRequirementEvidence> {
        let mut records =
            BTreeMap::<(String, Option<String>, u64), RuntimeRequirementEvidence>::new();
        let mut add = |incoming: &RuntimeRequirementEvidence| {
            let key = (
                incoming.channel.clone(),
                incoming.verification.clone(),
                incoming.source_revision,
            );
            let Some(existing) = records.get_mut(&key) else {
                records.insert(key, incoming.clone());
                return;
            };
            existing.checks = existing.checks.max(incoming.checks);
            existing.failures = existing.failures.max(incoming.failures);
            existing.inconclusive = existing.inconclusive.max(incoming.inconclusive);
            existing.unverified = existing.unverified.max(incoming.unverified);
            existing.errors = existing.errors.max(incoming.errors);
            existing.sim_tick = existing.sim_tick.max(incoming.sim_tick);
            for detail in &incoming.details {
                if existing.details.contains(detail) {
                    continue;
                }
                if existing.details.len() >= MAX_EVIDENCE_DETAILS_PER_REQUIREMENT {
                    // A check that did not pass takes the place of one that did.
                    let passed = existing
                        .details
                        .iter()
                        .rposition(|kept| kept.verdict == VerificationVerdict::Pass);
                    match passed {
                        Some(passed) if detail.verdict != VerificationVerdict::Pass => {
                            existing.details.remove(passed);
                        }
                        _ => continue,
                    }
                }
                existing.details.push(detail.clone());
            }
        };
        requirement.runtime_evidence.iter().for_each(&mut add);
        let twin = self.model.twin_id;
        requirement
            .verification_cases
            .iter()
            .filter_map(|test| self.runs.result(twin?, test))
            .flat_map(|result| &result.evidence)
            .filter(|evidence| evidence.requirement == requirement.qualified_name)
            .for_each(add);
        records.into_values().collect()
    }

    /// The state of one record.
    pub(crate) fn record(&self, evidence: &RuntimeRequirementEvidence) -> EvidenceState {
        if Some(evidence.source_revision) != self.model.source_revision {
            EvidenceState::Stale
        } else if evidence.errors > 0 {
            EvidenceState::Error
        } else if evidence.failures > 0 {
            EvidenceState::Fail
        } else if evidence.inconclusive > 0 {
            EvidenceState::Inconclusive
        } else if evidence.unverified > 0 {
            EvidenceState::Unverified
        } else {
            EvidenceState::Pass
        }
    }

    pub(crate) fn evidence(&self, requirement: &RequirementView) -> EvidenceState {
        let records = self.evidence_records(requirement);
        let states: Vec<EvidenceState> = records
            .iter()
            .filter(|record| record.checks > 0)
            .map(|record| self.record(record))
            .collect();
        [
            EvidenceState::Error,
            EvidenceState::Fail,
            EvidenceState::Inconclusive,
            EvidenceState::Unverified,
            EvidenceState::Pass,
            EvidenceState::Stale,
        ]
        .into_iter()
        .find(|state| states.contains(state))
        .unwrap_or(EvidenceState::NoEvidence)
    }

    pub(crate) fn overall(&self, requirement: &RequirementView) -> OverallState {
        if self.model.analysis_has_errors {
            return OverallState::InvalidModel;
        }
        let evidence = self.evidence(requirement);
        let tests = self.tests(requirement).state;
        if evidence == EvidenceState::Fail || tests == TestState::Fail {
            OverallState::Failed
        } else if evidence == EvidenceState::Error || tests == TestState::Error {
            OverallState::Error
        } else if evidence == EvidenceState::Inconclusive || tests == TestState::Inconclusive {
            OverallState::Inconclusive
        } else if tests == TestState::RunError {
            OverallState::RunError
        } else if tests == TestState::Running {
            OverallState::Running
        } else if evidence == EvidenceState::Stale || tests == TestState::Stale {
            OverallState::Stale
        } else if requirement.has_required_constraint
            && evidence == EvidenceState::Pass
            && tests == TestState::Pass
        {
            OverallState::Verified
        } else {
            OverallState::Incomplete
        }
    }

    /// Whether the requirement is one of those that `filter`, a key of [`FILTERS`],
    /// leaves in the list.
    pub(crate) fn matches(&self, requirement: &RequirementView, filter: &str) -> bool {
        let usage = requirement.role == RequirementRole::Usage;
        let linked = requirement.verification_cases.len();
        match filter {
            "missing_criteria" => !requirement.has_required_constraint,
            "missing_verify" => usage && linked == 0,
            "unmapped" => self.mapped_tests(requirement).len() < linked,
            "not_run" => self.tests(requirement).state == TestState::NotRun,
            "needs_result" => matches!(
                self.tests(requirement).state,
                TestState::Partial
                    | TestState::NotRun
                    | TestState::Cancelled
                    | TestState::Inconclusive
                    | TestState::Unverified
                    | TestState::Error
                    | TestState::NoVerdict
                    | TestState::RunError
            ),
            "failed_tests" => self.tests(requirement).state == TestState::Fail,
            "stale_tests" => self.tests(requirement).state == TestState::Stale,
            "suite_failures" => self.failed_in_last_suite(requirement),
            "failed_evidence" => self.evidence(requirement) == EvidenceState::Fail,
            "unverified_evidence" => self.evidence(requirement) == EvidenceState::Unverified,
            "stale_evidence" => self.evidence(requirement) == EvidenceState::Stale,
            "missing_evidence" => self.evidence(requirement) == EvidenceState::NoEvidence,
            _ => true,
        }
    }

    /// The tests that failed when several were run last.
    pub(crate) fn last_suite_failures(&self) -> Vec<String> {
        let suite = self
            .model
            .twin_id
            .and_then(|twin| self.runs.last_suite(twin));
        suite
            .into_iter()
            .flat_map(|suite| &suite.cases)
            .filter(|case| case.outcome == VerificationRunOutcome::Failed)
            .map(|case| case.name.clone())
            .collect()
    }

    fn failed_in_last_suite(&self, requirement: &RequirementView) -> bool {
        let failed = self.last_suite_failures();
        let mut tests = requirement.verification_cases.iter();
        tests.any(|test| failed.contains(test))
    }

    fn coverage_rank(&self, requirement: &RequirementView) -> u8 {
        let linked = requirement.verification_cases.len();
        if !requirement.has_required_constraint {
            0
        } else if linked == 0 {
            1
        } else if self.mapped_tests(requirement).len() < linked {
            2
        } else {
            3
        }
    }

    /// Put requirements in the order that `order`, a key of [`ORDERS`], names.
    /// Equal ones are ordered by name.
    pub(crate) fn sort(&self, requirements: &mut [&RequirementView], order: &str) {
        let rank = |requirement: &RequirementView| -> (u8, String) {
            let number = match order {
                "status" => self.overall(requirement) as u8,
                "evidence" => self.evidence(requirement) as u8,
                "tests" => self.tests(requirement).state as u8,
                "coverage" => self.coverage_rank(requirement),
                "passed_first" => u8::from(self.evidence(requirement) != EvidenceState::Pass),
                "source" => {
                    let path = requirement.relative_path.as_deref().unwrap_or("".as_ref());
                    let line = requirement.line.unwrap_or_default();
                    return (0, format!("{}:{line:08}", path.display()));
                }
                _ => 0,
            };
            (number, String::new())
        };
        requirements.sort_by_cached_key(|requirement| {
            (rank(requirement), requirement.display_name.to_lowercase())
        });
    }
}

/// Whether what the user typed is in the name, the statement, the file or a test of
/// the requirement. `typed` is in lower case.
pub(crate) fn mentions(requirement: &RequirementView, typed: &str) -> bool {
    let path = requirement.relative_path.as_deref();
    let path = path.map(|path| path.to_string_lossy());
    [
        requirement.qualified_name.as_str(),
        &requirement.display_name,
        path.as_deref().unwrap_or_default(),
    ]
    .into_iter()
    .chain(requirement.statement.iter().map(String::as_str))
    .chain(requirement.verification_cases.iter().map(String::as_str))
    .any(|text| text.to_lowercase().contains(typed))
}
