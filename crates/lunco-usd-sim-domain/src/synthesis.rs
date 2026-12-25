//! Dynamic Modelica synthesis policies for composed USD domains.
//!
//! USD-derived topology and source facts are supplied by the parent domain
//! module. This module owns policy selection and validation of the generated
//! Modelica plan; runtime ECS projection remains in the parent module.

use super::*;
use lunco_modelica_ast::ModelicaDefinitionExt;

lunco_hooks::declare_hook! {
    id: "synth.acausal-network",
    owner: "lunco-usd-sim-domain",
    description: "Generate a validated Modelica composite from authored acausal network facts.",
    signature: [net: Map],
    output: Map,
    deterministic: true,
    required: false,
    installable: true,
}

lunco_hooks::declare_hook! {
    id: "synth.actuator-wrench",
    owner: "lunco-usd-sim-domain",
    description: "Generate a Modelica actuator wrench allocator from authored actuator facts.",
    signature: [net: Map],
    output: Map,
    deterministic: true,
    required: false,
    installable: true,
}

/// One deterministic Modelica composite unit inside a network root.
///
/// A unit is a connected component of the composed program graph. It is not a
/// second ECS participant: the selected synthesizer emits the units below one
/// generated root model, so the network root keeps one public boundary and one
/// runtime lifecycle while independent acausal subgraphs remain explicit in
/// the generated Modelica. This is the same composite-model shape used by
/// SSP/FMI toolchains.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SynthesisUnit {
    /// Stable generated Modelica class name for the composite unit.
    pub name: String,
    /// Modelica instance name chosen by the synthesis policy. Runtime signal
    /// mapping follows this exact name.
    pub instance: String,
    /// Composed USD members absorbed into the unit.
    pub component_paths: Vec<String>,
    /// Root boundary inputs consumed by this unit.
    pub inputs: BTreeSet<String>,
    /// Root boundary outputs produced by this unit.
    pub outputs: BTreeSet<String>,
}

/// Structural unit facts projected to the dynamic synthesis policy.
///
/// This is intentionally separate from [`SynthesisUnit`]: the latter is the
/// policy result and therefore owns generated Modelica identity, while these
/// facts contain only the USD-derived partition and public boundary. Keeping
/// the two shapes distinct prevents an empty or invented Rust instance name
/// from becoming an accidental policy default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct NetworkUnitFact {
    pub(super) name: String,
    pub(super) component_paths: Vec<String>,
    pub(super) inputs: BTreeSet<String>,
    pub(super) outputs: BTreeSet<String>,
}

/// Visual placement selected alongside a generated Modelica plan.
///
/// Positions are presentation facts, not simulation inputs. The selected
/// synthesizer returns them in its `layout` map. Keeping the positions in the
/// plan makes the policy result inspectable through the generated-source API
/// instead of leaving the visual decision implicit in a separate Rust pass.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SynthesisLayout {
    /// Generated child-unit class name to Modelica diagram position.
    pub unit_positions: BTreeMap<String, (i32, i32)>,
    /// Composed USD member path to Modelica diagram position, local to the
    /// generated unit that owns the member. Unit diagrams are independent
    /// coordinate systems; root diagrams use `unit_positions` instead.
    pub member_positions: BTreeMap<String, (i32, i32)>,
}

/// One authoring error that prevents a safe runtime projection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DomainProjectionError {
    /// USD prim or property carrying the invalid opinion.
    pub path: String,
    /// Actionable explanation suitable for the simulator console.
    pub message: String,
}

// A network root is ONE runtime compilation unit: one generated root model on
// one entity carrying one `ModelicaModel`. The synthesizer may partition the
// composed graph into several Modelica composite units, but it owns that
// topology operation and emits the units under the root. The runtime therefore
// never invents entities or a second definition of graph connectivity.

/// What a synthesizer hands back: the generated root, its public contract, and
/// the explicit composite units inside it.
#[derive(Clone, Debug, Default)]
pub struct SynthesisPlan {
    /// The Modelica source to compile.
    pub source: String,
    /// Strict syntax of the exact generated source for document admission.
    pub syntax: std::sync::Arc<StoredDefinition>,
    /// The interface extracted from the validated source. Keeping it beside
    /// the source makes validation and installation share one AST parse.
    pub interface: ModelInterface,
    /// Public causal inputs of the generated model.
    pub inputs: BTreeSet<String>,
    /// Generated input name to its authoritative USD/native source property.
    pub input_bindings: BTreeMap<String, String>,
    /// Public causal outputs of the generated model.
    pub outputs: BTreeSet<String>,
    /// Composed USD paths absorbed into this unit.
    pub component_paths: Vec<String>,
    /// Bundled Modelica source roots required by the policy-emitted source.
    pub source_roots: BTreeSet<String>,
    /// `(prim, source asset, class)` per member — attribution + class audit.
    pub members: Vec<(String, String, String)>,
    /// Causal output aliases emitted for composed members. This is collected
    /// from the USD/Modelica facts once and carried with the policy result so
    /// the runtime projection does not reread the stage or infer aliases from
    /// generated strings.
    pub member_output_aliases: Vec<(String, String, String)>,
    /// Connected composite units emitted below the root model.
    pub units: Vec<SynthesisUnit>,
    /// Presentation placements selected by the synthesizer.
    pub layout: SynthesisLayout,
    /// Communication period inherited from the composed Modelica members.
    pub communication_period_secs: Option<f64>,
    /// Strictest solver tolerance of the composed Modelica members.
    pub solver_tolerance: Option<f64>,
}

/// One way of turning a composed USD network root into ONE Modelica compilation unit.
///
/// The seam doc 37 §8 asks for. What ships is the acausal-network synthesizer
/// below; a `thermal`, `harness` or `comms-link` synthesizer is a registration,
/// not an edit to [`project_domain_islands`]. A generic network root may select one
/// through `LunCoDomainSynthesisAPI`; otherwise the projector derives the
/// built-in owner from the typed member role schemas.
///
/// Hook-backed entries use the existing `lunco_hooks` substrate: Rust supplies
/// the composed topology facts and Rhai returns the Modelica source, merge
/// units, instance names, and diagram placements. The registry keeps that
/// policy selection independent of
/// `project_domain_islands`, so changing dynamic building behaviour does not
/// require a Rust branch.
pub trait DomainSynthesizer: Send + Sync + 'static {
    /// Registry key, and the token a network root names.
    fn name(&self) -> &str;
    /// Turn one composed network root into a compilation unit.
    fn synthesize(
        &self,
        view: &dyn ComposedReader,
        root: &SdfPath,
        model_name: &str,
        ctx: &SynthContext<'_>,
    ) -> Result<SynthOutcome, Vec<DomainProjectionError>>;

    /// Snapshot required facts from a live reader and return pure synthesis
    /// work for the bounded worker pool. Every owner must implement this
    /// boundary so a newly registered policy cannot run expensive work inline.
    fn prepare_synthesis(
        self: std::sync::Arc<Self>,
        view: &dyn ComposedReader,
        root: &SdfPath,
        model_name: &str,
        ctx: &SynthContext<'_>,
    ) -> SynthesisWork;
}

/// Synthesis split between live USD fact extraction and immutable computation.
pub enum SynthesisWork {
    /// The owner completed the request while preparing its input.
    Immediate(Result<SynthOutcome, Vec<DomainProjectionError>>),
    /// The closure owns all inputs and is safe to run on a worker.
    Background(
        Box<dyn FnOnce() -> Result<SynthOutcome, Vec<DomainProjectionError>> + Send + 'static>,
    ),
}

impl SynthesisWork {
    /// Run the prepared request. Call this inside the owning worker task.
    pub fn run(self) -> Result<SynthOutcome, Vec<DomainProjectionError>> {
        match self {
            Self::Immediate(result) => result,
            Self::Background(work) => work(),
        }
    }
}

/// What a synthesizer concluded about a network root.
#[derive(Debug)]
pub enum SynthOutcome {
    /// Not a scope this synthesizer compiles (or nothing solvable is in it).
    NotMine,
    /// Cannot be decided yet — a member's source has not loaded, so the class it
    /// declares is not knowable. The projection simply waits and is re-triggered
    /// when the source lands.
    Pending,
    Ready(Box<SynthesisPlan>),
}

/// Read-only facts a synthesizer may need beyond the stage itself.
pub struct SynthContext<'a> {
    /// Class-per-source-asset, as declared BY THE FILE. See [`MemberClasses`].
    pub classes: &'a MemberClasses,
    /// Ordered component membership captured by the domain discovery index.
    /// Live readers reuse this snapshot instead of expanding the same USD
    /// collection again during projection.
    pub member_paths: Option<&'a [String]>,
    /// Twin lifecycle route that owns this generated-source revision.
    pub runtime_context: lunco_core::RuntimeExecutionContext,
    /// The owning App's hooks, which supply the synthesis policies.
    pub hooks: &'a lunco_hooks::HookRegistry,
}

/// Open registry of synthesizers, by name. No enum: a new domain is a
/// registration from any plugin.
#[derive(Resource)]
pub struct SynthesizerRegistry(
    std::collections::BTreeMap<String, std::sync::Arc<dyn DomainSynthesizer>>,
);

impl Default for SynthesizerRegistry {
    fn default() -> Self {
        let mut registry = Self(Default::default());
        // The shipped network schema is an authored policy. Rust owns the
        // composed-USD facts and validates the policy result, but it must not
        // silently become the owner of source/layout generation when the Rhai
        // policy is absent.
        registry.register(HookSynthesizer {
            hook_id: format!("synth.{DEFAULT_DOMAIN_SYNTHESIZER}"),
            name: DEFAULT_DOMAIN_SYNTHESIZER.to_string(),
        });
        registry.register(ActuatorWrenchSynthesizer);
        registry
    }
}

impl SynthesizerRegistry {
    pub fn register(&mut self, synthesizer: impl DomainSynthesizer) {
        self.0.insert(
            synthesizer.name().to_string(),
            std::sync::Arc::new(synthesizer),
        );
    }
    pub fn get(&self, name: &str) -> Option<&std::sync::Arc<dyn DomainSynthesizer>> {
        self.0.get(name)
    }
    pub fn names(&self) -> Vec<&str> {
        self.0.keys().map(String::as_str).collect()
    }
}

/// A synthesizer whose EMIT policy is authored, not compiled in.
///
/// The house split, applied to synthesis: **facts in Rust, rules in rhai.** The
/// composed graph is read here — membership, connectors, causal edges, the
/// boundary, the class each member's file declares — and handed to a hook as a
/// map. What that graph becomes in Modelica is the hook's business: which source library
/// class stands in for a part, whether a fuse is inserted, whether a low-fidelity
/// variant omits parasitic resistance. None of that is a Rust concern, and none
/// of it should require a rebuild to change.
///
/// The hook receives one argument — [`network_facts`] — and returns a map with
/// required `source`, `units`, `layout`, `source_roots`, and
/// `member_output_aliases` keys. `layout` must contain both `units` and
/// `members`, even when a policy has no entries in one section. Unit positions
/// are root-diagram coordinates; member positions are local to their owning
/// unit diagram. Rust validates the policy-owned result but never fills an
/// omitted synthesis decision from a second emitter.
///
/// Registered through [`register_hook_synthesizer`]; the hook id is by convention
/// `synth.<name>`, reached exactly like `lint.usd`.
pub struct HookSynthesizer {
    name: String,
    hook_id: String,
}

enum HookSynthesisInput {
    Immediate(SynthOutcome),
    Ready(DomainNetwork),
}

impl HookSynthesizer {
    fn read_network(
        &self,
        view: &dyn ComposedReader,
        root: &SdfPath,
        ctx: &SynthContext<'_>,
    ) -> Result<HookSynthesisInput, Vec<DomainProjectionError>> {
        // The READER is not the policy's business — a rhai body that had to
        // re-walk USD would be a second, divergent definition of what a network
        // is, which is the exact failure the one-reader rule exists to prevent.
        let network_result = {
            let _span = bevy::log::info_span!("domain_network_read").entered();
            super::network::read_network_with_members(view, root, ctx.classes, ctx.member_paths)
        };
        let Some(network) = network_result? else {
            return Ok(HookSynthesisInput::Immediate(SynthOutcome::NotMine));
        };
        if network.pending_sources {
            return Ok(HookSynthesisInput::Immediate(SynthOutcome::Pending));
        }
        Ok(HookSynthesisInput::Ready(network))
    }

    fn finish_network(
        &self,
        hooks: &lunco_hooks::HookRegistry,
        network: DomainNetwork,
        model_name: &str,
        classes: &MemberClasses,
        runtime_context: lunco_core::RuntimeExecutionContext,
    ) -> Result<SynthOutcome, Vec<DomainProjectionError>> {
        let network_root = network.root.clone();
        let facts_result = {
            let _span = bevy::log::info_span!("domain_policy_facts").entered();
            network_facts(&network, model_name, Some(classes))
        };
        let facts = facts_result.map_err(|message| {
            vec![DomainProjectionError {
                path: network_root.clone(),
                message: format!(
                    "synthesizer `{}` could not build policy facts: {message}",
                    self.name
                ),
            }]
        })?;
        let result = {
            let _span = bevy::log::info_span!("domain_rhai_synthesis").entered();
            hooks.invoke_with_context(&self.hook_id, &[facts], runtime_context)
        }
        .ok_or_else(|| {
            vec![DomainProjectionError {
                path: network_root.clone(),
                message: format!(
                    "synthesizer `{}` is selected but its hook `{}` is not registered",
                    self.name, self.hook_id
                ),
            }]
        })?;
        let value = result.map_err(|error| {
            vec![DomainProjectionError {
                path: network_root.clone(),
                message: format!("synthesizer `{}` failed: {}", self.name, error.0),
            }]
        })?;
        let lunco_hooks::HookValue::Map(map) = &value else {
            return Err(vec![DomainProjectionError {
                path: network_root,
                message: format!(
                    "synthesizer `{}` must return a map with a Modelica `source` key",
                    self.name
                ),
            }]);
        };
        let _span = bevy::log::info_span!("domain_synthesis_decode_validate").entered();
        let Some(source) = map
            .iter()
            .find_map(|(key, value)| (key == "source").then(|| value.as_str()))
            .flatten()
        else {
            return Err(vec![DomainProjectionError {
                path: network_root,
                message: format!(
                    "synthesizer `{}` returned a map with no string `source` key",
                    self.name
                ),
            }]);
        };
        let units = parse_policy_units(
            hook_map_value(map, "units"),
            &network,
            &network_root,
            &self.name,
        )
        .map_err(|message| {
            vec![DomainProjectionError {
                path: network_root.clone(),
                message,
            }]
        })?;
        let layout = parse_policy_layout(
            hook_map_value(map, "layout"),
            &network,
            &units,
            &network_root,
            &self.name,
        )
        .map_err(|message| {
            vec![DomainProjectionError {
                path: network_root.clone(),
                message,
            }]
        })?;
        let source_roots =
            parse_policy_source_roots(hook_map_value(map, "source_roots"), &self.name).map_err(
                |message| {
                    vec![DomainProjectionError {
                        path: network_root.clone(),
                        message,
                    }]
                },
            )?;
        let member_output_aliases = parse_policy_member_output_aliases(
            hook_map_value(map, "member_output_aliases"),
            &network,
            Some(classes),
            &network_root,
            &self.name,
        )
        .map_err(|message| {
            vec![DomainProjectionError {
                path: network_root.clone(),
                message,
            }]
        })?;
        let (syntax, interface) =
            validate_generated_source(source, model_name, &network, &units, &member_output_aliases)
                .map_err(|message| {
                    vec![DomainProjectionError {
                        path: network_root.clone(),
                        message: format!(
                            "synthesizer `{}` returned invalid Modelica: {message}",
                            self.name
                        ),
                    }]
                })?;
        Ok(SynthOutcome::Ready(Box::new(SynthesisPlan {
            source: source.to_string(),
            syntax: std::sync::Arc::new(syntax),
            interface,
            inputs: network.inputs.clone(),
            input_bindings: BTreeMap::new(),
            outputs: network.outputs.keys().cloned().collect(),
            component_paths: network
                .components
                .iter()
                .map(|component| component.path.clone())
                .collect(),
            source_roots,
            members: network
                .components
                .iter()
                .map(|component| {
                    (
                        component.path.clone(),
                        component.source_asset.clone(),
                        component.model_class.clone(),
                    )
                })
                .collect(),
            member_output_aliases,
            units,
            layout,
            communication_period_secs: network.communication_period_secs,
            solver_tolerance: network.solver_tolerance,
        })))
    }
}

impl DomainSynthesizer for HookSynthesizer {
    fn name(&self) -> &str {
        &self.name
    }
    fn synthesize(
        &self,
        view: &dyn ComposedReader,
        root: &SdfPath,
        model_name: &str,
        ctx: &SynthContext<'_>,
    ) -> Result<SynthOutcome, Vec<DomainProjectionError>> {
        match self.read_network(view, root, ctx)? {
            HookSynthesisInput::Immediate(outcome) => Ok(outcome),
            HookSynthesisInput::Ready(network) => self.finish_network(
                ctx.hooks,
                network,
                model_name,
                ctx.classes,
                ctx.runtime_context,
            ),
        }
    }

    fn prepare_synthesis(
        self: std::sync::Arc<Self>,
        view: &dyn ComposedReader,
        root: &SdfPath,
        model_name: &str,
        ctx: &SynthContext<'_>,
    ) -> SynthesisWork {
        let input = match self.read_network(view, root, ctx) {
            Ok(input) => input,
            Err(errors) => return SynthesisWork::Immediate(Err(errors)),
        };
        match input {
            HookSynthesisInput::Immediate(outcome) => SynthesisWork::Immediate(Ok(outcome)),
            HookSynthesisInput::Ready(network) => {
                let model_name = model_name.to_owned();
                let classes = ctx.classes.synthesis_snapshot_for_network(&network);
                let runtime_context = ctx.runtime_context;
                let hooks = ctx.hooks.clone();
                SynthesisWork::Background(Box::new(move || {
                    self.finish_network(&hooks, network, &model_name, &classes, runtime_context)
                }))
            }
        }
    }
}

/// Register an authored hook adapter under `name` when no domain owner has
/// already claimed it. A typed domain owner can invoke the same `synth.<name>`
/// hook without surrendering its composed-fact extraction and validation path.
///
/// The hook itself is registered by whatever compiled it — `lunco_hooks_rhai::register_rhai_hook`
/// for a rhai policy — so this crate needs no scripting dependency and any
/// language that implements [`lunco_hooks::ScriptHook`] can author one.
pub fn register_hook_synthesizer(registry: &mut SynthesizerRegistry, name: impl Into<String>) {
    let name = name.into();
    registry.0.entry(name.clone()).or_insert_with(|| {
        std::sync::Arc::new(HookSynthesizer {
            hook_id: format!("synth.{name}"),
            name,
        })
    });
}

/// Remove a policy-owned hook synthesizer. A removed selector has no runtime
/// owner; selecting it therefore reports the missing registration instead of
/// silently restoring a compiled policy.
pub fn unregister_hook_synthesizer(registry: &mut SynthesizerRegistry, name: &str) {
    registry.0.remove(name);
}

fn hook_map_value<'a>(
    map: &'a [(String, lunco_hooks::HookValue)],
    key: &str,
) -> Option<&'a lunco_hooks::HookValue> {
    map.iter()
        .find_map(|(candidate, value)| (candidate == key).then_some(value))
}

fn hook_map_string(
    map: &[(String, lunco_hooks::HookValue)],
    key: &str,
    context: &str,
) -> Result<String, String> {
    hook_map_value(map, key)
        .and_then(lunco_hooks::HookValue::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| format!("{context} must contain a non-empty string `{key}`"))
}

fn parse_policy_input_bindings(
    value: Option<&lunco_hooks::HookValue>,
) -> Result<BTreeMap<String, String>, String> {
    let Some(lunco_hooks::HookValue::Map(entries)) = value else {
        return Err("synthesis policy must return an input_bindings map".into());
    };
    let mut bindings = BTreeMap::new();
    for (name, value) in entries {
        if !is_modelica_identifier(name) {
            return Err(format!(
                "generated binding input `{name}` is not a Modelica identifier"
            ));
        }
        let source = value
            .as_str()
            .ok_or_else(|| format!("binding `{name}` must name a source property"))?;
        let path = SdfPath::new(source)
            .map_err(|error| format!("binding `{name}` source `{source}`: {error}"))?;
        if !path.is_property() || !source.starts_with('/') {
            return Err(format!(
                "binding `{name}` must name an absolute source property"
            ));
        }
        if bindings.insert(name.clone(), source.to_string()).is_some() {
            return Err(format!("generated binding input `{name}` is repeated"));
        }
    }
    Ok(bindings)
}

#[cfg(test)]
mod input_binding_tests {
    use super::*;

    #[test]
    fn generated_input_bindings_require_unique_identifiers_and_absolute_properties() {
        use lunco_hooks::HookValue;
        let pair = ("body_com_x".into(), HookValue::str("/Body.inputs:com_x"));
        let value = HookValue::Map(vec![pair.clone()]);
        assert_eq!(
            parse_policy_input_bindings(Some(&value)).unwrap()["body_com_x"],
            "/Body.inputs:com_x"
        );
        assert!(parse_policy_input_bindings(None).is_err());
        assert!(
            parse_policy_input_bindings(Some(&HookValue::Map(vec![pair.clone(), pair]))).is_err()
        );
        for (name, source) in [
            ("bad-name", "/Body.inputs:com_x"),
            ("body_com_x", "/Body"),
            ("body_com_x", "Body.inputs:com_x"),
        ] {
            assert!(
                parse_policy_input_bindings(Some(&HookValue::Map(vec![(
                    name.into(),
                    HookValue::str(source)
                )])))
                .is_err()
            );
        }
    }
}

fn hook_map_string_array(
    map: &[(String, lunco_hooks::HookValue)],
    key: &str,
    context: &str,
) -> Result<Vec<String>, String> {
    let Some(value) = hook_map_value(map, key) else {
        return Ok(Vec::new());
    };
    let lunco_hooks::HookValue::Array(values) = value else {
        return Err(format!("{context}.{key} must be an array of strings"));
    };
    values
        .iter()
        .enumerate()
        .map(|(index, value)| {
            value
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| format!("{context}.{key}[{index}] must be a string"))
        })
        .collect()
}

fn parse_policy_source_roots(
    value: Option<&lunco_hooks::HookValue>,
    policy_name: &str,
) -> Result<BTreeSet<String>, String> {
    let Some(value) = value else {
        return Err(format!(
            "synthesizer `{policy_name}` must return `source_roots`"
        ));
    };
    let lunco_hooks::HookValue::Array(values) = value else {
        return Err(format!(
            "synthesizer `{policy_name}` returned `source_roots`, which must be an array of strings"
        ));
    };
    let roots: Vec<String> = values
        .iter()
        .enumerate()
        .map(|(index, value)| {
            value.as_str().map(str::to_string).ok_or_else(|| {
                format!("synthesizer `{policy_name}` source_roots[{index}] must be a string")
            })
        })
        .collect::<Result<_, _>>()?;
    roots
        .into_iter()
        .map(|root| {
            if is_modelica_identifier(&root) {
                Ok(root)
            } else {
                Err(format!(
                    "synthesizer `{policy_name}` returned invalid source root `{root}`"
                ))
            }
        })
        .collect()
}

/// Parse the policy-owned telemetry promotion table. The policy must return the
/// table explicitly, even when it is empty; Rust only validates its references.
fn parse_policy_member_output_aliases(
    value: Option<&lunco_hooks::HookValue>,
    network: &DomainNetwork,
    classes: Option<&MemberClasses>,
    root: &str,
    policy_name: &str,
) -> Result<Vec<(String, String, String)>, String> {
    let Some(value) = value else {
        return Err(format!(
            "synthesizer `{policy_name}` must return `member_output_aliases`"
        ));
    };
    let lunco_hooks::HookValue::Array(entries) = value else {
        return Err(format!(
            "synthesizer `{policy_name}` returned `member_output_aliases`, which must be an array"
        ));
    };
    let known: BTreeSet<(String, String)> = generated_member_outputs(network, classes)?
        .into_iter()
        .map(|(member, output, _)| (member, output))
        .collect();
    let mut aliases = Vec::with_capacity(entries.len());
    let mut seen = BTreeSet::new();
    for (index, entry) in entries.iter().enumerate() {
        let context = format!("synthesizer `{policy_name}` member_output_aliases[{index}]");
        let lunco_hooks::HookValue::Map(map) = entry else {
            return Err(format!("{context} must be a map"));
        };
        let member = hook_map_string(map, "member_path", &context)?;
        let output = hook_map_string(map, "output", &context)?;
        let alias = hook_map_string(map, "alias", &context)?;
        if !known.contains(&(member.clone(), output.clone())) {
            return Err(format!(
                "{context} refers to `{member}.outputs:{output}`, which is not a declared member output in `{root}`"
            ));
        }
        if !is_modelica_identifier(&alias) {
            return Err(format!(
                "{context}.alias `{alias}` is not a valid Modelica identifier"
            ));
        }
        if network.inputs.contains(&alias) || network.outputs.contains_key(&alias) {
            return Err(format!(
                "{context}.alias `{alias}` collides with a root boundary port"
            ));
        }
        if !seen.insert(alias.clone()) {
            return Err(format!("{context}.alias `{alias}` is duplicated"));
        }
        aliases.push((member, output, alias));
    }
    Ok(aliases)
}

/// Parse a policy result and validate the root interface shared by every
/// generated Modelica synthesizer. Returning the AST keeps callers from
/// parsing the same generated source twice before they inspect policy-specific
/// structure.
fn parse_validated_root_interface(
    source: &str,
    model_name: &str,
    inputs: &BTreeSet<String>,
    outputs: &BTreeSet<String>,
    aliases: &[(String, String, String)],
) -> Result<StoredDefinition, String> {
    let uri = format!("generated://{model_name}.mo");
    let ast = rumoca_phase_parse::parse_to_ast(source, &uri)
        .map_err(|error| format!("strict Modelica parse failed: {error:?}"))?;
    let root = ast
        .class_by_path(model_name)
        .ok_or_else(|| format!("root class `{model_name}` is missing"))?;

    let mut expected_root_outputs = outputs.clone();
    expected_root_outputs.extend(aliases.iter().map(|(_, _, alias)| alias.clone()));
    for component in root.components.values() {
        match &component.causality {
            Causality::Input(_) if !inputs.contains(component.name.as_str()) => {
                return Err(format!(
                    "root declares undeclared boundary input `{}`",
                    component.name
                ));
            }
            Causality::Output(_) if !expected_root_outputs.contains(component.name.as_str()) => {
                return Err(format!(
                    "root declares undeclared boundary output `{}`",
                    component.name
                ));
            }
            _ => {}
        }
    }

    for input in inputs {
        let Some(component) = root.components.get(input) else {
            return Err(format!("root boundary input `{input}` is missing"));
        };
        if !matches!(component.causality, Causality::Input(_)) {
            return Err(format!("root boundary `{input}` is not declared as input"));
        }
    }
    for output in outputs {
        let Some(component) = root.components.get(output) else {
            return Err(format!("root boundary output `{output}` is missing"));
        };
        if !matches!(component.causality, Causality::Output(_)) {
            return Err(format!(
                "root boundary `{output}` is not declared as output"
            ));
        }
    }
    for (_, _, alias) in aliases {
        let Some(component) = root.components.get(alias) else {
            return Err(format!(
                "promoted output `{alias}` is missing from the root"
            ));
        };
        if !matches!(component.causality, Causality::Output(_)) {
            return Err(format!(
                "promoted output `{alias}` is not declared as output"
            ));
        }
    }
    Ok(ast)
}

/// Validate the policy's actual Modelica source against the Rust-owned graph
/// facts. The exact named root, boundary declarations, units and member
/// identities must match the graph. This validator is an AST
/// mechanism, not a knowledge of the shipped emitter, so future Rhai policies
/// can change layout, equations, and partition without Rust changes.
fn validate_generated_source(
    source: &str,
    model_name: &str,
    network: &DomainNetwork,
    units: &[SynthesisUnit],
    aliases: &[(String, String, String)],
) -> Result<(StoredDefinition, ModelInterface), String> {
    let outputs: BTreeSet<String> = network.outputs.keys().cloned().collect();
    let ast =
        parse_validated_root_interface(source, model_name, &network.inputs, &outputs, aliases)?;
    let root = ast
        .class_by_path(model_name)
        .ok_or_else(|| format!("root class `{model_name}` is missing"))?;

    let expected_members: BTreeMap<String, String> = network
        .components
        .iter()
        .map(|component| {
            instance_identifier(&network.root, &component.path)
                .map(|instance| (instance, component.model_class.clone()))
        })
        .collect::<Result<_, _>>()?;
    let expected_unit_instances: BTreeSet<String> =
        units.iter().map(|unit| unit.instance.clone()).collect();
    if expected_unit_instances.len() != units.len() {
        return Err("generated unit instances must be unique".into());
    }
    for unit in units {
        let instance = &unit.instance;
        if network.inputs.contains(instance)
            || outputs.contains(instance)
            || aliases.iter().any(|(_, _, alias)| alias == instance)
        {
            return Err(format!(
                "generated unit instance `{instance}` collides with a root interface name"
            ));
        }
        let Some(component) = root.components.get(instance) else {
            return Err(format!("root unit instance `{instance}` is missing"));
        };
        if component.type_name.to_string() != unit.name {
            return Err(format!(
                "root unit `{instance}` has type `{}`, expected `{}`",
                component.type_name, unit.name
            ));
        }
    }
    for component in root.components.values() {
        let name = component.name.as_str();
        if expected_members.contains_key(name)
            || expected_members
                .values()
                .any(|class| class == &component.type_name.to_string())
        {
            return Err(format!(
                "root directly declares native member `{name}`; members must live inside generated units"
            ));
        }
        if component.type_name.to_string().starts_with("Unit_")
            && !expected_unit_instances.contains(name)
        {
            return Err(format!("root contains undeclared generated unit `{name}`"));
        }
    }

    for unit in units {
        let class = ast
            .class_by_path(&unit.name)
            .ok_or_else(|| format!("generated unit class `{}` is missing", unit.name))?;
        let mut expected_unit_outputs = unit.outputs.clone();
        expected_unit_outputs.extend(
            aliases
                .iter()
                .filter(|(member, _, _)| unit.component_paths.iter().any(|path| path == member))
                .map(|(_, _, alias)| alias.clone()),
        );
        for component in class.components.values() {
            match &component.causality {
                Causality::Input(_) if !unit.inputs.contains(component.name.as_str()) => {
                    return Err(format!(
                        "unit `{}` declares undeclared boundary input `{}`",
                        unit.name, component.name
                    ));
                }
                Causality::Output(_)
                    if !expected_unit_outputs.contains(component.name.as_str()) =>
                {
                    return Err(format!(
                        "unit `{}` declares undeclared boundary output `{}`",
                        unit.name, component.name
                    ));
                }
                _ => {}
            }
        }
        for input in &unit.inputs {
            let Some(component) = class.components.get(input) else {
                return Err(format!(
                    "unit `{}` is missing boundary input `{input}`",
                    unit.name
                ));
            };
            if !matches!(component.causality, Causality::Input(_)) {
                return Err(format!(
                    "unit `{}` boundary `{input}` is not declared as input",
                    unit.name
                ));
            }
        }
        for output in &unit.outputs {
            let Some(component) = class.components.get(output) else {
                return Err(format!(
                    "unit `{}` is missing boundary output `{output}`",
                    unit.name
                ));
            };
            if !matches!(component.causality, Causality::Output(_)) {
                return Err(format!(
                    "unit `{}` boundary `{output}` is not declared as output",
                    unit.name
                ));
            }
        }
        for member_path in &unit.component_paths {
            let instance = instance_identifier(&network.root, member_path)?;
            let expected_type = network
                .components
                .iter()
                .find(|component| component.path == *member_path)
                .map(|component| component.model_class.as_str())
                .ok_or_else(|| {
                    format!(
                        "unit `{}` references unknown member `{member_path}`",
                        unit.name
                    )
                })?;
            let Some(component) = class.components.get(&instance) else {
                return Err(format!(
                    "unit `{}` is missing member instance `{instance}`",
                    unit.name
                ));
            };
            if component.type_name.to_string() != expected_type {
                return Err(format!(
                    "unit `{}` member `{instance}` has type `{}`, expected `{expected_type}`",
                    unit.name, component.type_name
                ));
            }
        }
        let expected_instances: BTreeSet<String> = unit
            .component_paths
            .iter()
            .map(|path| instance_identifier(&network.root, path))
            .collect::<Result<_, _>>()?;
        let native_types: BTreeSet<String> = network
            .components
            .iter()
            .map(|component| component.model_class.clone())
            .collect();
        for component in class.components.values() {
            let is_native = native_types.contains(&component.type_name.to_string());
            if is_native && !expected_instances.contains(&component.name) {
                return Err(format!(
                    "unit `{}` contains unassigned native member `{}`",
                    unit.name, component.name
                ));
            }
        }
        for (member, _, alias) in aliases {
            if !unit.component_paths.iter().any(|path| path == member) {
                continue;
            }
            let Some(component) = class.components.get(alias) else {
                return Err(format!(
                    "unit `{}` is missing promoted output `{alias}` for member `{member}`",
                    unit.name
                ));
            };
            if !matches!(component.causality, Causality::Output(_)) {
                return Err(format!(
                    "unit `{}` promoted output `{alias}` is not declared as output",
                    unit.name
                ));
            }
        }
    }
    let interface = model_interface_for_class(&ast, model_name)
        .ok_or_else(|| format!("root class `{model_name}` has no source interface"))?;
    Ok((ast, interface))
}

/// Read a policy-owned unit partition and prove that it is only rearranging
/// the composed graph. USD facts stay authoritative for membership and public
/// boundaries; Rhai chooses how those members are merged into Modelica units.
fn parse_policy_units(
    value: Option<&lunco_hooks::HookValue>,
    network: &DomainNetwork,
    root: &str,
    policy_name: &str,
) -> Result<Vec<SynthesisUnit>, String> {
    let Some(value) = value else {
        return Err(format!("synthesizer `{policy_name}` must return `units`"));
    };
    let lunco_hooks::HookValue::Array(raw_units) = value else {
        return Err(format!(
            "synthesizer `{policy_name}` returned `units`, which must be an array"
        ));
    };
    let known_components: BTreeSet<String> = network
        .components
        .iter()
        .map(|component| component.path.clone())
        .collect();
    let known_inputs = &network.inputs;
    let known_outputs: BTreeSet<_> = network.outputs.keys().map(String::as_str).collect();
    let mut seen_components = BTreeSet::new();
    let mut seen_names = BTreeSet::new();
    let mut seen_instances = BTreeSet::new();
    let mut units = Vec::with_capacity(raw_units.len());

    for (index, raw_unit) in raw_units.iter().enumerate() {
        let context = format!("synthesizer `{policy_name}` units[{index}]");
        let lunco_hooks::HookValue::Map(map) = raw_unit else {
            return Err(format!("{context} must be a map"));
        };
        let name = hook_map_string(map, "name", &context)?;
        if !is_modelica_identifier(&name) {
            return Err(format!(
                "{context}.name `{name}` is not a valid Modelica identifier"
            ));
        }
        if !seen_names.insert(name.clone()) {
            return Err(format!("{context}.name `{name}` is duplicated"));
        }
        let instance = hook_map_string(map, "instance", &context)?;
        if !is_modelica_identifier(&instance) {
            return Err(format!(
                "{context}.instance `{instance}` is not a valid Modelica identifier"
            ));
        }
        if !seen_instances.insert(instance.clone()) {
            return Err(format!("{context}.instance `{instance}` is duplicated"));
        }
        if known_inputs.contains(&instance) || known_outputs.contains(instance.as_str()) {
            return Err(format!(
                "{context}.instance `{instance}` collides with a network boundary name"
            ));
        }
        let component_paths = hook_map_string_array(map, "components", &context)?;
        if component_paths.is_empty() {
            return Err(format!("{context}.components must not be empty"));
        }
        for path in &component_paths {
            if !known_components.contains(path) {
                return Err(format!(
                    "{context}.components contains `{path}`, which is not in `{root}`"
                ));
            }
            if !seen_components.insert(path.clone()) {
                return Err(format!(
                    "component `{path}` occurs in more than one policy unit"
                ));
            }
        }
        let inputs = hook_map_string_array(map, "inputs", &context)?
            .into_iter()
            .collect::<BTreeSet<_>>();
        for input in &inputs {
            if !known_inputs.contains(input) {
                return Err(format!(
                    "{context}.inputs contains `{input}`, which is not a network boundary input"
                ));
            }
        }
        let outputs = hook_map_string_array(map, "outputs", &context)?
            .into_iter()
            .collect::<BTreeSet<_>>();
        for output in &outputs {
            if !known_outputs.contains(output.as_str()) {
                return Err(format!(
                    "{context}.outputs contains `{output}`, which is not a network boundary output"
                ));
            }
        }
        units.push(SynthesisUnit {
            name,
            instance,
            component_paths,
            inputs,
            outputs,
        });
    }

    if seen_components != known_components {
        let missing = known_components
            .difference(&seen_components)
            .map(String::as_str)
            .collect::<Vec<_>>();
        return Err(format!(
            "synthesizer `{policy_name}` units do not cover every composed component; missing: {}",
            missing.join(", ")
        ));
    }
    if units.is_empty() {
        return Err(format!(
            "synthesizer `{policy_name}` returned an empty unit partition for `{root}`"
        ));
    }
    Ok(units)
}

fn parse_policy_coordinate(
    map: &[(String, lunco_hooks::HookValue)],
    key: &str,
    context: &str,
) -> Result<i32, String> {
    let value = hook_map_value(map, key)
        .and_then(lunco_hooks::HookValue::as_i64)
        .ok_or_else(|| format!("{context} must contain integer `{key}`"))?;
    i32::try_from(value)
        .map_err(|_| format!("{context}.{key} is outside Modelica coordinate range"))
}

/// Read the policy-owned unit/member diagram placements. Both sections and
/// every placement are required; Rust validates the result but never fills in
/// omitted coordinates from a second presentation policy.
pub(super) fn parse_policy_layout(
    value: Option<&lunco_hooks::HookValue>,
    network: &DomainNetwork,
    units: &[SynthesisUnit],
    root: &str,
    policy_name: &str,
) -> Result<SynthesisLayout, String> {
    let Some(value) = value else {
        return Err(format!("synthesizer `{policy_name}` must return `layout`"));
    };
    let lunco_hooks::HookValue::Map(map) = value else {
        return Err(format!(
            "synthesizer `{policy_name}` returned `layout`, which must be a map"
        ));
    };
    let known_units: BTreeSet<_> = units.iter().map(|unit| unit.name.as_str()).collect();
    let known_members: BTreeSet<_> = network
        .components
        .iter()
        .map(|component| component.path.as_str())
        .collect();

    let mut layout = SynthesisLayout::default();
    for (section, key, known, target) in [
        ("unit", "units", known_units, &mut layout.unit_positions),
        (
            "member",
            "members",
            known_members,
            &mut layout.member_positions,
        ),
    ] {
        let Some(value) = hook_map_value(map, key) else {
            return Err(format!(
                "synthesizer `{policy_name}` layout must contain `{key}`"
            ));
        };
        let lunco_hooks::HookValue::Array(placements) = value else {
            return Err(format!(
                "synthesizer `{policy_name}` layout.{key} must be an array"
            ));
        };
        let mut provided = BTreeSet::new();
        for (index, placement) in placements.iter().enumerate() {
            let context = format!("synthesizer `{policy_name}` layout.{key}[{index}]");
            let lunco_hooks::HookValue::Map(placement) = placement else {
                return Err(format!("{context} must be a map"));
            };
            let identity_key = if section == "unit" { "name" } else { "path" };
            let identity = hook_map_string(placement, identity_key, &context)?;
            if !known.contains(identity.as_str()) {
                return Err(format!(
                    "{context}.{identity_key} `{identity}` is not part of `{root}`"
                ));
            }
            if !provided.insert(identity.clone()) {
                return Err(format!(
                    "{context}.{identity_key} `{identity}` is duplicated"
                ));
            }
            let x = parse_policy_coordinate(placement, "x", &context)?;
            let y = parse_policy_coordinate(placement, "y", &context)?;
            target.insert(identity, (x, y));
        }
        let provided: BTreeSet<_> = target.keys().map(String::as_str).collect();
        if provided != known {
            let missing = known.difference(&provided).copied().collect::<Vec<_>>();
            return Err(format!(
                "synthesizer `{policy_name}` layout.{key} is missing: {}",
                missing.join(", ")
            ));
        }
    }
    let mut occupied_units = BTreeMap::<(i32, i32), &str>::new();
    for (identity, position) in &layout.unit_positions {
        if let Some(previous) = occupied_units.insert(*position, identity.as_str()) {
            return Err(format!(
                "synthesizer `{policy_name}` layout.units places `{identity}` on top of `{previous}` at ({}, {})",
                position.0, position.1
            ));
        }
    }
    for unit in units {
        let mut occupied_members = BTreeMap::<(i32, i32), &str>::new();
        for identity in &unit.component_paths {
            let Some(position) = layout.member_positions.get(identity) else {
                return Err(format!(
                    "synthesizer `{policy_name}` layout.members is missing `{identity}` in unit `{}`",
                    unit.name
                ));
            };
            if let Some(previous) = occupied_members.insert(*position, identity.as_str()) {
                return Err(format!(
                    "synthesizer `{policy_name}` layout.members places `{identity}` on top of `{previous}` in unit `{}` at ({}, {})",
                    unit.name, position.0, position.1
                ));
            }
        }
    }
    Ok(layout)
}

/// The composed network, as a map an authored policy can read.
///
/// Deliberately the WHOLE graph, flat and self-describing: member identity,
/// class, input and parameter values (`modifications`), acausal edges, causal edges, and the wrapper boundary.
/// Unit facts contain only the USD-derived partition and boundary; generated
/// Modelica instance names and presentation layout are policy outputs. A
/// policy that needs another authored fact is a reason to extend this function
/// — not a reason for the policy to go read USD itself.
pub fn network_facts(
    network: &DomainNetwork,
    model_name: &str,
    classes: Option<&MemberClasses>,
) -> Result<lunco_hooks::HookValue, String> {
    use lunco_hooks::HookValue as H;
    let units = partition_network(network);
    let member_outputs = generated_member_outputs(network, classes)?;
    let source_roots: BTreeSet<String> = network
        .components
        .iter()
        .filter_map(|component| component.model_class.split('.').next())
        .map(str::to_string)
        .collect();
    let component_paths: BTreeSet<_> = network
        .components
        .iter()
        .map(|component| component.path.as_str())
        .collect();
    let boundary_prefix = format!("{}.inputs:", network.root);
    let mut connections = BTreeSet::new();
    let mut causal_links = BTreeSet::new();
    let mut boundary_links = BTreeSet::new();
    for component in &network.components {
        let target_instance = instance_identifier(&network.root, &component.path)?;
        for (connector, targets) in &component.connectors {
            for target in targets {
                let Some((target_path, target_connector)) = target.split_once(".connectors:")
                else {
                    continue;
                };
                if !component_paths.contains(target_path) {
                    continue;
                }
                let left = (
                    component.path.clone(),
                    connector.clone(),
                    target_path.to_string(),
                    target_connector.to_string(),
                );
                let right = (
                    target_path.to_string(),
                    target_connector.to_string(),
                    component.path.clone(),
                    connector.clone(),
                );
                connections.insert(left.min(right));
            }
        }
        for (input, target) in &component.inputs {
            if let Some((source_path, output)) = target.split_once(".outputs:") {
                if component_paths.contains(source_path) {
                    causal_links.insert((
                        source_path.to_string(),
                        output.to_string(),
                        component.path.clone(),
                        target_instance.clone(),
                        input.clone(),
                    ));
                    continue;
                }
            }
            if let Some(boundary) = target.strip_prefix(&boundary_prefix).or_else(|| {
                network
                    .input_sources
                    .iter()
                    .find_map(|(name, source)| (source == target).then_some(name.as_str()))
            }) {
                boundary_links.insert((
                    boundary.to_string(),
                    component.path.clone(),
                    target_instance.clone(),
                    input.clone(),
                ));
            }
        }
    }
    let connection_facts = connections
        .into_iter()
        .map(|(left_path, left_connector, right_path, right_connector)| {
            Ok(H::map([
                ("left_path", H::str(left_path.clone())),
                (
                    "left_instance",
                    H::str(instance_identifier(&network.root, &left_path)?),
                ),
                ("left_connector", H::str(left_connector)),
                ("right_path", H::str(right_path.clone())),
                (
                    "right_instance",
                    H::str(instance_identifier(&network.root, &right_path)?),
                ),
                ("right_connector", H::str(right_connector)),
            ]))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let causal_link_facts = causal_links
        .into_iter()
        .map(
            |(source_path, source_output, target_path, target_instance, target_input)| {
                Ok(H::map([
                    ("source_path", H::str(source_path.clone())),
                    (
                        "source_instance",
                        H::str(instance_identifier(&network.root, &source_path)?),
                    ),
                    ("source_output", H::str(source_output)),
                    ("target_path", H::str(target_path)),
                    ("target_instance", H::str(target_instance)),
                    ("target_input", H::str(target_input)),
                ]))
            },
        )
        .collect::<Result<Vec<_>, String>>()?;
    let boundary_link_facts = boundary_links
        .into_iter()
        .map(|(input, target_path, target_instance, target_input)| {
            H::map([
                ("input", H::str(input)),
                ("target_path", H::str(target_path)),
                ("target_instance", H::str(target_instance)),
                ("target_input", H::str(target_input)),
            ])
        })
        .collect::<Vec<_>>();
    let boundary_output_facts = network
        .outputs
        .iter()
        .map(|(name, target)| {
            let (source_path, source_output) = target.split_once(".outputs:").ok_or_else(|| {
                format!(
                    "network output `{name}` points to malformed target `{target}`; expected `.outputs:`"
                )
            })?;
            Ok(H::map([
                ("name", H::str(name.clone())),
                ("source_path", H::str(source_path)),
                (
                    "source_instance",
                    H::str(instance_identifier(&network.root, source_path)?),
                ),
                ("source_output", H::str(source_output)),
            ]))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let member_output_facts = member_outputs
        .iter()
        .map(|(member_path, output, alias)| {
            Ok(H::map([
                ("member_path", H::str(member_path.clone())),
                (
                    "member_instance",
                    H::str(instance_identifier(&network.root, member_path)?),
                ),
                ("output", H::str(output.clone())),
                ("alias", H::str(alias.clone())),
            ]))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let components: Vec<H> = network
        .components
        .iter()
        .map(|component| {
            let mut modifications = BTreeMap::new();
            for (name, value) in &component.constants {
                modifications.insert(name.clone(), H::Float(*value));
            }
            for (name, value) in &component.parameters {
                let value = match value {
                    ModelicaParameterValue::Real(value) => H::Float(*value),
                    ModelicaParameterValue::Integer(value) => H::Int(i64::from(*value)),
                    ModelicaParameterValue::Boolean(value) => H::Bool(*value),
                    ModelicaParameterValue::String(value) => H::str(value.clone()),
                };
                if modifications.insert(name.clone(), value).is_some() {
                    return Err(format!(
                        "component `{}` supplies `{name}` as both an input value and a Modelica parameter",
                        component.path
                    ));
                }
            }
            Ok(H::map([
                ("path", H::str(component.path.clone())),
                (
                    "instance",
                    H::str(instance_identifier(&network.root, &component.path)?),
                ),
                ("class", H::str(component.model_class.clone())),
                ("source_asset", H::str(component.source_asset.clone())),
                (
                    "modifications",
                    H::Array(
                        modifications
                            .iter()
                            .map(|(name, value)| {
                                H::map([
                                    ("name", H::str(name.clone())),
                                    ("value", value.clone()),
                                ])
                            })
                            .collect(),
                    ),
                ),
                (
                    "connectors",
                    H::Map(
                        component
                            .connectors
                            .iter()
                            .map(|(name, targets)| {
                                (
                                    name.clone(),
                                    H::Array(targets.iter().cloned().map(H::str).collect()),
                                )
                            })
                            .collect(),
                    ),
                ),
                (
                    "declared_connectors",
                    H::Array(
                        component
                            .declared_connectors
                            .iter()
                            .cloned()
                            .map(H::str)
                            .collect(),
                    ),
                ),
                (
                    "connector_types",
                    H::Map(
                        component
                            .connector_types
                            .iter()
                            .map(|(name, type_name)| {
                                (name.clone(), H::str(type_name.clone()))
                            })
                            .collect(),
                    ),
                ),
                (
                    "inputs",
                    H::Map(
                        component
                            .inputs
                            .iter()
                            .map(|(name, target)| (name.clone(), H::str(target.clone())))
                            .collect(),
                    ),
                ),
                (
                    "declared_outputs",
                    H::Array(
                        component
                            .declared_outputs
                            .iter()
                            .cloned()
                            .map(H::str)
                            .collect(),
                    ),
                ),
                ("topology_role", H::str(component.topology_role.clone())),
            ]))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(H::map([
        ("model_name", H::str(model_name.to_string())),
        ("root", H::str(network.root.clone())),
        (
            "source_roots",
            H::Array(source_roots.into_iter().map(H::str).collect()),
        ),
        ("components", H::Array(components)),
        (
            "inputs",
            H::Array(network.inputs.iter().cloned().map(H::str).collect()),
        ),
        (
            "input_sources",
            H::Map(
                network
                    .input_sources
                    .iter()
                    .map(|(name, source)| (name.clone(), H::str(source.clone())))
                    .collect(),
            ),
        ),
        (
            "outputs",
            H::Map(
                network
                    .outputs
                    .iter()
                    .map(|(name, target)| (name.clone(), H::str(target.clone())))
                    .collect(),
            ),
        ),
        ("connections", H::Array(connection_facts)),
        ("causal_links", H::Array(causal_link_facts)),
        ("boundary_links", H::Array(boundary_link_facts)),
        ("boundary_outputs", H::Array(boundary_output_facts)),
        ("member_outputs", H::Array(member_output_facts)),
        (
            "units",
            H::Array(
                units
                    .into_iter()
                    .map(|unit| {
                        H::map([
                            ("name", H::str(unit.name)),
                            (
                                "components",
                                H::Array(unit.component_paths.into_iter().map(H::str).collect()),
                            ),
                            (
                                "inputs",
                                H::Array(unit.inputs.into_iter().map(H::str).collect()),
                            ),
                            (
                                "outputs",
                                H::Array(unit.outputs.into_iter().map(H::str).collect()),
                            ),
                        ])
                    })
                    .collect(),
            ),
        ),
    ]))
}

/// Partition a composed network once, at the synthesizer boundary.
///
/// Acausal connector edges and internal causal output-to-input edges both keep
/// components in one composite unit. Boundary connections do not: they are
/// the public FMI/SSP-style interface of the containing network root. The
/// returned order and generated names are stable across runs and independent
/// of USD collection ordering.
pub(super) fn partition_network(network: &DomainNetwork) -> Vec<NetworkUnitFact> {
    let paths: BTreeSet<String> = network
        .components
        .iter()
        .map(|component| component.path.clone())
        .collect();
    let mut graph = ProgramGraph::default();
    for path in &paths {
        graph.add_node(path.clone());
    }
    for component in &network.components {
        for target in component.connectors.values().flatten() {
            if let Some((target_prim, _)) = target.split_once(".connectors:") {
                if paths.contains(target_prim) {
                    graph.connect(component.path.clone(), target_prim.to_string());
                }
            }
        }
        for target in component.inputs.values() {
            if let Some((target_prim, _)) = target.split_once(".outputs:") {
                if paths.contains(target_prim) {
                    graph.connect(component.path.clone(), target_prim.to_string());
                }
            }
        }
    }

    let component_by_path: BTreeMap<_, _> = network
        .components
        .iter()
        .map(|component| (component.path.as_str(), component))
        .collect();
    graph
        .connected_components()
        .into_iter()
        .map(|component_paths| {
            let members: BTreeSet<_> = component_paths.iter().map(String::as_str).collect();
            let inputs = network
                .components
                .iter()
                .filter(|component| members.contains(component.path.as_str()))
                .flat_map(|component| component.inputs.values())
                .filter_map(|target| network_boundary_for_target(network, target))
                .collect();
            let outputs = network
                .outputs
                .iter()
                .filter_map(|(name, target)| {
                    let (target_prim, _) = target.split_once(".outputs:")?;
                    members.contains(target_prim).then(|| name.clone())
                })
                .collect();
            let first = component_paths
                .first()
                .expect("connected component always has a seed");
            let relative = first
                .strip_prefix(&network.root)
                .unwrap_or(first)
                .trim_matches('/');
            let name = format!("Unit_{}", modelica_path_identifier(relative));
            debug_assert!(
                component_paths
                    .iter()
                    .all(|path| component_by_path.contains_key(path.as_str()))
            );
            NetworkUnitFact {
                name,
                component_paths,
                inputs,
                outputs,
            }
        })
        .collect()
}

fn network_boundary_for_target(network: &DomainNetwork, target: &str) -> Option<String> {
    let prefix = format!("{}.inputs:", network.root);
    target
        .strip_prefix(&prefix)
        .map(str::to_string)
        .or_else(|| {
            network
                .input_sources
                .iter()
                .find_map(|(boundary, source)| (source == target).then(|| boundary.clone()))
        })
}

/// Synthesize a normalized actuator command map from composed USD geometry.
///
/// This is deliberately a separate synthesizer from `acausal-network`: force
/// actuator prims are physical USD members, not Modelica component facets. The
/// authored geometry supplies each actuator's moment contribution and an
/// explicit relationship to the generated network's command output. Modelica
/// owns the runtime clamp and matrix operation. Non-finite or zero-authority
/// geometry is an authoring error. Underactuated arrangements retain their
/// authored wrench space and do not select a different allocation policy.
pub struct ActuatorWrenchSynthesizer;

struct ActuatorWrenchNetwork {
    root: String,
    model_name: String,
    inputs: BTreeSet<String>,
    outputs: BTreeSet<String>,
    actuators: BTreeMap<String, (String, lunco_cosim_core::ForceActuator)>,
    body: String,
}

impl ActuatorWrenchSynthesizer {
    fn read_network(
        &self,
        view: &dyn ComposedReader,
        root: &SdfPath,
        model_name: &str,
        ctx: &SynthContext<'_>,
    ) -> Result<Option<ActuatorWrenchNetwork>, Vec<DomainProjectionError>> {
        if !is_runtime_domain_network_root(view, root) {
            return Ok(None);
        }

        let root_string = root.to_string();
        let members = if let Some(cached_members) = ctx.member_paths {
            cached_members
                .iter()
                .map(|path| {
                    SdfPath::new(path).map_err(|error| {
                        vec![DomainProjectionError {
                            path: root_string.clone(),
                            message: format!(
                                "cached actuator collection contains invalid path {path}: {error}"
                            ),
                        }]
                    })
                })
                .collect::<Result<Vec<_>, _>>()?
        } else {
            view.collection_members(root, "components")
                .map_err(|error| {
                    vec![DomainProjectionError {
                        path: root_string.clone(),
                        message: format!("could not read actuator collection: {error}"),
                    }]
                })?
        };

        let mut actuators = BTreeMap::new();
        let mut body = None;
        for path in members {
            if path.is_property() || path.is_variant_selection() {
                continue;
            }
            let command_targets = view.rel_targets(&path, "lunco:forceActuator:commandSource");
            if command_targets.len() != 1 {
                return Err(vec![DomainProjectionError {
                    path: path.to_string(),
                    message: "actuator-wrench collection members must target exactly one \
                              scalar output with lunco:forceActuator:commandSource"
                        .into(),
                }]);
            }
            let command_target = &command_targets[0];
            let Some((command_root, command_property)) = command_target.split_property() else {
                return Err(vec![DomainProjectionError {
                    path: format!("{path}.lunco:forceActuator:commandSource"),
                    message: format!(
                        "command source `{command_target}` must target a scalar output property"
                    ),
                }]);
            };
            let Some(command) = command_property.strip_prefix("outputs:") else {
                return Err(vec![DomainProjectionError {
                    path: format!("{path}.lunco:forceActuator:commandSource"),
                    message: format!(
                        "command source `{command_target}` must target an `outputs:` property"
                    ),
                }]);
            };
            if command_root != *root || command.is_empty() || !is_modelica_identifier(command) {
                return Err(vec![DomainProjectionError {
                    path: format!("{path}.lunco:forceActuator:commandSource"),
                    message: format!(
                        "command source `{command_target}` must target a valid Modelica output \
                         on network root `{root}`"
                    ),
                }]);
            }
            let command = command.to_string();
            let Some(actuator) = lunco_usd_actuation::force_actuator_from_usd(view, &path) else {
                return Err(vec![DomainProjectionError {
                    path: path.to_string(),
                    message: "actuator-wrench member is not a valid force actuator with a \
                              rigid-body owner, finite direction, and positive maxForce"
                        .into(),
                }]);
            };
            let member_body = lunco_usd_actuation::actuator_body_path(view, &path)
                .ok_or_else(|| {
                    vec![DomainProjectionError {
                        path: path.to_string(),
                        message: "force actuator has no rigid-body owner".into(),
                    }]
                })?
                .to_string();
            if body.as_ref().is_some_and(|owner| owner != &member_body) {
                return Err(vec![DomainProjectionError {
                    path: root_string.clone(),
                    message:
                        "actuator-wrench members must share the same rigid body and COM reference"
                            .into(),
                }]);
            }
            body = Some(member_body);
            if actuators
                .insert(command.clone(), (path.to_string(), actuator))
                .is_some()
            {
                return Err(vec![DomainProjectionError {
                    path: format!("{root}.lunco:forceActuator:commandSource"),
                    message: format!("actuator output `{command}` is authored more than once"),
                }]);
            }
        }
        if actuators.is_empty() {
            return Err(vec![DomainProjectionError {
                path: root_string.clone(),
                message: "actuator collection contains no force actuators".into(),
            }]);
        }

        let mut inputs = BTreeSet::new();
        let mut outputs = BTreeSet::new();
        for attr in view.attr_names(root) {
            if let Some(name) = attr.strip_prefix("inputs:") {
                let name = strip_connection_suffix(name);
                if !name.is_empty() {
                    inputs.insert(name);
                }
            } else if let Some(name) = attr.strip_prefix("outputs:") {
                let name = strip_connection_suffix(name);
                if !name.is_empty() {
                    outputs.insert(name);
                }
            }
        }
        for name in inputs.iter().chain(outputs.iter()) {
            if !is_modelica_identifier(name) {
                return Err(vec![DomainProjectionError {
                    path: root_string.clone(),
                    message: format!("public port `{name}` is not a valid Modelica identifier"),
                }]);
            }
        }
        let actuator_outputs: BTreeSet<_> = actuators.keys().cloned().collect();
        if actuator_outputs != outputs {
            return Err(vec![DomainProjectionError {
                path: root_string,
                message: format!(
                    "actuator command outputs {:?} do not match the authored network outputs {:?}",
                    actuator_outputs, outputs
                ),
            }]);
        }

        Ok(Some(ActuatorWrenchNetwork {
            root: root.to_string(),
            model_name: model_name.to_string(),
            inputs,
            outputs,
            actuators,
            body: body.ok_or_else(|| {
                vec![DomainProjectionError {
                    path: root.to_string(),
                    message: "actuator collection has no rigid-body owner".into(),
                }]
            })?,
        }))
    }

    fn finish_network(
        &self,
        hooks: &lunco_hooks::HookRegistry,
        network: ActuatorWrenchNetwork,
        runtime_context: lunco_core::RuntimeExecutionContext,
    ) -> Result<SynthOutcome, Vec<DomainProjectionError>> {
        let ActuatorWrenchNetwork {
            root: root_string,
            model_name,
            inputs,
            outputs,
            actuators,
            body,
        } = network;
        let columns = actuators
            .values()
            .map(|(_, actuator)| *actuator)
            .collect::<Vec<_>>();
        let wrench_matrix = actuator_wrench_matrix(&columns).map_err(|message| {
            vec![DomainProjectionError {
                path: root_string.clone(),
                message,
            }]
        })?;
        let component_paths = actuators
            .values()
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>();
        let facts = lunco_hooks::HookValue::Map(vec![
            (
                "center_of_mass_sources".into(),
                lunco_hooks::HookValue::Map(
                    ["x", "y", "z"]
                        .into_iter()
                        .map(|axis| {
                            (
                                axis.into(),
                                lunco_hooks::HookValue::str(format!("{body}.inputs:com_{axis}")),
                            )
                        })
                        .collect(),
                ),
            ),
            (
                "model_name".to_string(),
                lunco_hooks::HookValue::str(&model_name),
            ),
            (
                "root".to_string(),
                lunco_hooks::HookValue::str(root_string.clone()),
            ),
            (
                "inputs".to_string(),
                lunco_hooks::HookValue::Array(
                    inputs
                        .iter()
                        .cloned()
                        .map(lunco_hooks::HookValue::str)
                        .collect(),
                ),
            ),
            (
                "outputs".to_string(),
                lunco_hooks::HookValue::Array(
                    outputs
                        .iter()
                        .cloned()
                        .map(lunco_hooks::HookValue::str)
                        .collect(),
                ),
            ),
            (
                "actuator_paths".to_string(),
                lunco_hooks::HookValue::Array(
                    component_paths
                        .iter()
                        .cloned()
                        .map(lunco_hooks::HookValue::str)
                        .collect(),
                ),
            ),
            (
                "wrench_matrix".to_string(),
                lunco_hooks::HookValue::Array(
                    (0..6)
                        .map(|row| {
                            lunco_hooks::HookValue::Array(
                                wrench_matrix
                                    .iter()
                                    .map(|column| lunco_hooks::HookValue::Float(column[row]))
                                    .collect(),
                            )
                        })
                        .collect(),
                ),
            ),
            (
                "actuator_count".to_string(),
                lunco_hooks::HookValue::Int(wrench_matrix.len() as i64),
            ),
        ]);
        let value = hooks
            .invoke_with_context("synth.actuator-wrench", &[facts], runtime_context)
            .ok_or_else(|| {
                vec![DomainProjectionError {
                path: root_string.clone(),
                message:
                    "actuator-wrench is selected but its Rhai synthesis policy is not registered"
                        .into(),
            }]
            })?
            .map_err(|error| {
                vec![DomainProjectionError {
                    path: root_string.clone(),
                    message: format!("actuator-wrench synthesis policy failed: {}", error.0),
                }]
            })?;
        let lunco_hooks::HookValue::Map(map) = value else {
            return Err(vec![DomainProjectionError {
                path: root_string,
                message: "actuator-wrench synthesis policy must return a map with a Modelica `source` key".into(),
            }]);
        };
        let Some(source) = map
            .iter()
            .find_map(|(key, value)| (key == "source").then(|| value.as_str()))
            .flatten()
        else {
            return Err(vec![DomainProjectionError {
                path: root_string,
                message: "actuator-wrench synthesis policy returned no string `source` key".into(),
            }]);
        };
        let input_bindings = parse_policy_input_bindings(hook_map_value(&map, "input_bindings"))
            .map_err(|message| {
                vec![DomainProjectionError {
                    path: root_string.clone(),
                    message,
                }]
            })?;
        let expected_sources: BTreeSet<_> = ["x", "y", "z"]
            .into_iter()
            .map(|axis| format!("{body}.inputs:com_{axis}"))
            .collect();
        if input_bindings.len() != 3
            || input_bindings.values().cloned().collect::<BTreeSet<_>>() != expected_sources
            || input_bindings
                .keys()
                .any(|name| inputs.contains(name) || outputs.contains(name))
        {
            return Err(vec![DomainProjectionError {
                path: root_string.clone(),
                message: "actuator-wrench policy must bind three distinct generated COM inputs to the owning body's native COM sources without overriding authored ports".into(),
            }]);
        }
        let inputs: BTreeSet<_> = inputs
            .into_iter()
            .chain(input_bindings.keys().cloned())
            .collect();
        let syntax = parse_validated_root_interface(source, &model_name, &inputs, &outputs, &[])
            .map_err(|message| {
                vec![DomainProjectionError {
                    path: root_string.clone(),
                    message: format!(
                        "actuator-wrench synthesis policy returned invalid Modelica: {message}"
                    ),
                }]
            })?;
        let interface = model_interface_for_class(&syntax, &model_name).ok_or_else(|| {
            vec![DomainProjectionError {
                path: root_string.clone(),
                message: format!("root class `{model_name}` has no source interface"),
            }]
        })?;
        let source_roots = parse_policy_source_roots(
            hook_map_value(&map, "source_roots"),
            ACTUATOR_WRENCH_DOMAIN_SYNTHESIZER,
        )
        .map_err(|message| {
            vec![DomainProjectionError {
                path: root_string.clone(),
                message,
            }]
        })?;
        // Force actuators are Avian/USD members, not Modelica component
        // members. Do not invent a generated unit class for them: the policy
        // emits one ordinary root model whose real Modelica child is the
        // allocator, and the source UI must not promise a drill-down class
        // that does not exist.
        Ok(SynthOutcome::Ready(Box::new(SynthesisPlan {
            source: source.to_string(),
            syntax: std::sync::Arc::new(syntax),
            interface,
            inputs,
            input_bindings,
            outputs,
            component_paths,
            source_roots,
            members: Vec::new(),
            member_output_aliases: Vec::new(),
            units: Vec::new(),
            layout: SynthesisLayout::default(),
            communication_period_secs: None,
            solver_tolerance: None,
        })))
    }
}

impl DomainSynthesizer for ActuatorWrenchSynthesizer {
    fn name(&self) -> &str {
        ACTUATOR_WRENCH_DOMAIN_SYNTHESIZER
    }

    fn synthesize(
        &self,
        view: &dyn ComposedReader,
        root: &SdfPath,
        model_name: &str,
        ctx: &SynthContext<'_>,
    ) -> Result<SynthOutcome, Vec<DomainProjectionError>> {
        let Some(network) = self.read_network(view, root, model_name, ctx)? else {
            return Ok(SynthOutcome::NotMine);
        };
        self.finish_network(ctx.hooks, network, ctx.runtime_context)
    }

    fn prepare_synthesis(
        self: std::sync::Arc<Self>,
        view: &dyn ComposedReader,
        root: &SdfPath,
        model_name: &str,
        ctx: &SynthContext<'_>,
    ) -> SynthesisWork {
        let network = match self.read_network(view, root, model_name, ctx) {
            Ok(Some(network)) => network,
            Ok(None) => return SynthesisWork::Immediate(Ok(SynthOutcome::NotMine)),
            Err(errors) => return SynthesisWork::Immediate(Err(errors)),
        };
        let runtime_context = ctx.runtime_context;
        let hooks = ctx.hooks.clone();
        SynthesisWork::Background(Box::new(move || {
            self.finish_network(&hooks, network, runtime_context)
        }))
    }
}
fn strip_connection_suffix(name: &str) -> String {
    name.strip_suffix(".connect").unwrap_or(name).to_string()
}

/// Return maximum body-local wrench columns about the body origin. The runtime
/// Modelica allocator shifts them to the live COM before its bounded solve.
pub(super) fn actuator_wrench_matrix(
    actuators: &[lunco_cosim_core::ForceActuator],
) -> Result<Vec<[f64; 6]>, String> {
    let columns: Vec<[f64; 6]> = actuators
        .iter()
        .map(|actuator| {
            let direction = actuator
                .direction_local
                .try_normalize()
                .ok_or("actuator direction has no finite physical wrench authority")?;
            let force = direction * actuator.max_force_n;
            let torque = actuator.local_position.cross(direction) * actuator.max_force_n;
            Ok([force.x, force.y, force.z, torque.x, torque.y, torque.z])
        })
        .collect::<Result<_, String>>()?;
    if columns.iter().flatten().any(|value| !value.is_finite()) {
        return Err("actuator-wrench geometry produced a non-finite torque column".into());
    }

    let squared_norm = columns
        .iter()
        .flatten()
        .map(|value| value * value)
        .sum::<f64>();
    if !squared_norm.is_finite() || squared_norm == 0.0 {
        return Err("actuator-wrench geometry has no finite physical wrench authority".into());
    }

    Ok(columns)
}

/// Stable Modelica name for a causal output promoted from a generated member.
///
/// The wrapper is the only runtime solver participant, so member outputs that
/// remain visible in USD need a first-class boundary name. The prefix keeps
/// these derived names separate from authored network outputs; the escaped
/// instance identifier keeps the mapping injective for arbitrary USD paths.
pub(crate) fn generated_member_output_name(
    root: &str,
    member: &str,
    output: &str,
) -> Result<String, String> {
    Ok(format!(
        "__member_{}_{}",
        super::instance_identifier(root, member)?,
        modelica_identifier(output)
    ))
}

pub(super) fn generated_member_outputs(
    network: &DomainNetwork,
    classes: Option<&MemberClasses>,
) -> Result<Vec<(String, String, String)>, String> {
    let mut member_outputs = Vec::new();
    for component in &network.components {
        let modelica_outputs =
            classes.and_then(|classes| classes.output_names(&component.source_asset));
        for output in component
            .declared_outputs
            .iter()
            .filter(|output| modelica_outputs.is_none_or(|outputs| outputs.contains(*output)))
        {
            member_outputs.push((
                component.path.clone(),
                output.clone(),
                generated_member_output_name(&network.root, &component.path, output)?,
            ));
        }
    }
    Ok(member_outputs)
}
