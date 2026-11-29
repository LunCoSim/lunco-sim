//! Typed boundary between application-authored provisioning policy and native execution.
use bevy::prelude::*;
use lunco_assets_datasets::{DatasetEntry, DatasetRegistry, SceneDatasetRequirements};
use lunco_core_runtime::AsyncWorkPriority;
use lunco_hooks::{HookValue, RegisteredHook};
use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
};

/// Application-owned scheduling and acquisition/preparation plan.
pub const DATASET_PLAN_HOOK: &str = "assets.provision.plan";
lunco_hooks::declare_hook! {
    id: DATASET_PLAN_HOOK,
    owner: "lunco-assets",
    description: "Order explicitly requested dataset jobs and choose their declared acquisition and preparation stages.",
    signature: [facts: Map],
    output: ArrayOfMap,
    deterministic: false,
    required: true,
    installable: true,
}

/// Exact application policy selected at the host boundary. An active Twin
/// cannot substitute its policy for unrelated application or other Twin jobs.
#[derive(Resource, Default)]
pub struct DatasetPlanPolicy {
    plan: Option<Arc<RegisteredHook>>,
    transfer: Option<Arc<RegisteredHook>>,
}
impl DatasetPlanPolicy {
    /// Replace the captured application policy when its registration changes.
    pub fn set(
        &mut self,
        plan: Option<Arc<RegisteredHook>>,
        transfer: Option<Arc<RegisteredHook>>,
    ) {
        self.plan = plan;
        self.transfer = transfer;
    }
    pub(crate) fn identity(&self) -> (Option<usize>, Option<usize>) {
        (
            self.plan.as_ref().map(|p| Arc::as_ptr(p) as usize),
            self.transfer.as_ref().map(|p| Arc::as_ptr(p) as usize),
        )
    }
    pub(crate) fn transfer(&self) -> Option<Arc<RegisteredHook>> {
        self.transfer.clone()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Intent {
    Obtain,
    Prepare { force: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    Acquire(Vec<String>),
    Prepare { force: bool },
}
impl Step {
    fn value(&self) -> HookValue {
        match self {
            Self::Acquire(sources) => HookValue::map([
                ("kind", HookValue::str("acquire")),
                (
                    "sources",
                    HookValue::Array(sources.iter().map(HookValue::str).collect()),
                ),
            ]),
            Self::Prepare { force } => HookValue::map([
                ("kind", HookValue::str("prepare")),
                ("force", HookValue::Bool(*force)),
            ]),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Request {
    pub entry: DatasetEntry,
    pub intent: Intent,
    pub remaining: Option<VecDeque<Step>>,
    pub started: bool,
    pub priority: AsyncWorkPriority,
}
impl Request {
    pub(crate) fn new(entry: DatasetEntry, intent: Intent) -> Self {
        Self {
            entry,
            intent,
            remaining: None,
            started: false,
            priority: AsyncWorkPriority::Background,
        }
    }
}

/// Invoke once at the owner admission boundary, never from a network worker.
/// The result must be a complete permutation of pending, authorized requests.
pub(crate) fn plan_requests(
    policy: &DatasetPlanPolicy,
    requests: &VecDeque<Request>,
    registry: &DatasetRegistry,
    requirements: Option<&SceneDatasetRequirements>,
) -> Result<VecDeque<Request>, String> {
    let policy = policy
        .plan
        .as_ref()
        .ok_or("assets.provision.plan is not installed")?;
    let required = |id: &str| requirements.is_some_and(|r| r.artifacts.contains_key(id));
    let facts = HookValue::map([(
        "requests",
        HookValue::Array(
            requests
                .iter()
                .map(|request| {
                    let entry = registry.entry(&request.entry.id).unwrap_or(&request.entry);
                    HookValue::map([
                        ("id", HookValue::str(&entry.id)),
                        ("required_for_scene", HookValue::Bool(required(&entry.id))),
                        ("processed", HookValue::Bool(entry.spec.process.is_some())),
                        ("inputs_ready", HookValue::Bool(entry.inputs_ready())),
                        (
                            "intent",
                            HookValue::str(match request.intent {
                                Intent::Obtain => "obtain",
                                Intent::Prepare { .. } => "prepare",
                            }),
                        ),
                        (
                            "force",
                            HookValue::Bool(matches!(
                                request.intent,
                                Intent::Prepare { force: true }
                            )),
                        ),
                        (
                            "inputs",
                            HookValue::Array(
                                entry
                                    .inputs
                                    .iter()
                                    .map(|input| {
                                        HookValue::map([
                                            ("id", HookValue::str(&input.id)),
                                            ("state", HookValue::str(input.state.kind())),
                                        ])
                                    })
                                    .collect(),
                            ),
                        ),
                        (
                            "remaining",
                            request
                                .remaining
                                .as_ref()
                                .filter(|_| request.started)
                                .map_or(HookValue::Unit, |steps| {
                                    HookValue::Array(steps.iter().map(Step::value).collect())
                                }),
                        ),
                    ])
                })
                .collect(),
        ),
    )]);
    let context = lunco_core::RuntimeExecutionContext {
        route: Some(lunco_core::RuntimeRoute::application(
            lunco_core::RuntimeCycle::Lifecycle,
        )),
        phase: lunco_core::RuntimePhase::Preparation,
        ..lunco_core::RuntimeExecutionContext::unclassified()
    };
    let result = policy
        .invoke(&lunco_hooks::HookInvocation::with_context(
            &[facts],
            context,
        ))
        .map_err(|e| format!("{DATASET_PLAN_HOOK}: {e}"))?;
    let HookValue::Array(items) = result else {
        return Err("plan must return an array".into());
    };
    if items.len() != requests.len() {
        return Err("plan must include every queued request exactly once".into());
    }
    let mut seen = HashSet::new();
    let mut planned = VecDeque::new();
    for item in items {
        validate_fields(&item, &["id", "priority", "steps"])?;
        let id = item
            .get("id")
            .and_then(HookValue::as_str)
            .ok_or("plan needs a dataset id")?;
        if !seen.insert(id.to_owned()) {
            return Err(format!("duplicate planned dataset '{id}'"));
        }
        let mut request = requests
            .iter()
            .find(|r| r.entry.id == id)
            .cloned()
            .ok_or_else(|| format!("unrequested dataset '{id}'"))?;
        let entry = registry
            .entry(id)
            .ok_or_else(|| format!("retired dataset '{id}'"))?;
        let priority = match item.get("priority").and_then(HookValue::as_str) {
            Some("required") if required(id) => AsyncWorkPriority::SimulationRequired,
            Some("interactive") => AsyncWorkPriority::Interactive,
            Some("background") => AsyncWorkPriority::Background,
            _ => return Err(format!("invalid priority for '{id}'")),
        };
        let HookValue::Array(values) = item.get("steps").ok_or("plan needs steps")? else {
            return Err("steps must be an array".into());
        };
        let steps = values
            .iter()
            .map(parse_step)
            .collect::<Result<VecDeque<_>, _>>()?;
        if steps.is_empty() {
            return Err(format!("empty plan for '{id}'"));
        }
        if let Some(remaining) = request.remaining.as_ref().filter(|_| request.started) {
            if remaining != &steps {
                return Err(format!(
                    "plan cannot change an admitted continuation '{id}'"
                ));
            }
        } else {
            validate_steps(entry, request.intent, &steps)?;
        }
        request.entry = entry.clone();
        request.remaining = Some(steps);
        request.priority = priority;
        planned.push_back(request);
    }
    Ok(planned)
}

fn validate_fields(value: &HookValue, allowed: &[&str]) -> Result<(), String> {
    let HookValue::Map(fields) = value else {
        return Err("expected a plan map".into());
    };
    let mut seen = HashSet::new();
    if fields.len() != allowed.len()
        || fields
            .iter()
            .any(|(name, _)| !allowed.contains(&name.as_str()) || !seen.insert(name))
    {
        return Err(format!("plan map requires exactly {:?}", allowed));
    }
    Ok(())
}

fn parse_step(value: &HookValue) -> Result<Step, String> {
    match value.get("kind").and_then(HookValue::as_str) {
        Some("acquire") => {
            validate_fields(value, &["kind", "sources"])?;
            let Some(HookValue::Array(sources)) = value.get("sources") else {
                return Err("acquire needs source ids".into());
            };
            let ids = sources
                .iter()
                .map(|id| {
                    id.as_str()
                        .map(str::to_owned)
                        .ok_or("source id must be a string".to_owned())
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Step::Acquire(ids))
        }
        Some("prepare") => {
            validate_fields(value, &["kind", "force"])?;
            let Some(HookValue::Bool(force)) = value.get("force") else {
                return Err("prepare needs a force flag".into());
            };
            Ok(Step::Prepare { force: *force })
        }
        _ => Err("unknown provisioning step".into()),
    }
}

fn validate_steps(
    entry: &DatasetEntry,
    intent: Intent,
    steps: &VecDeque<Step>,
) -> Result<(), String> {
    let mut steps = steps.iter();
    let first = steps.next().ok_or("missing provisioning stage")?;
    match intent {
        Intent::Prepare { force } => {
            if entry.spec.process.is_none()
                || first != &(Step::Prepare { force })
                || steps.next().is_some()
            {
                return Err(
                    "explicit preparation must execute exactly its requested recipe".into(),
                );
            }
        }
        Intent::Obtain => {
            match first {
                Step::Acquire(ids) => {
                    let expected: HashSet<_> = entry
                        .inputs
                        .iter()
                        .filter(|input| {
                            entry.spec.process.is_none()
                                || input.state != lunco_assets_datasets::DatasetInputState::Ready
                        })
                        .map(|input| input.id.as_str())
                        .collect();
                    let actual: HashSet<_> = ids.iter().map(String::as_str).collect();
                    if expected != actual || ids.len() != expected.len() {
                        return Err("acquisition plan must cover exactly the sources requiring materialization".into());
                    }
                    if entry.spec.process.is_some()
                        && steps.next() != Some(&Step::Prepare { force: false })
                    {
                        return Err("missing preparation stage".into());
                    }
                }
                Step::Prepare { force: false }
                    if entry.spec.process.is_some() && entry.inputs_ready() => {}
                _ => return Err("obtain plan does not deliver the requested artifact".into()),
            }
            if steps.next().is_some() {
                return Err("unexpected additional provisioning stage".into());
            }
        }
    }
    Ok(())
}
