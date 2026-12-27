> Status: Active · Audience: engine, scripting, and Twin authors

# Hook policies

A hook is a function-shaped decision seam. The Rust owner defines the smallest
fact boundary and a typed callable contract; an authored Rhai policy supplies
the implementation. Rust does not name a policy file, lesson, model, or
application choice.

## One declaration at the owner

The owner places `declare_hook!` beside the seam it exposes:

```rust
lunco_hooks::declare_hook! {
    id: CAMERA_PRESENTATION_HOOK,
    owner: "lunco-camera-core",
    description: "Choose the initial camera presentation action.",
    signature: [ctx: Map],
    output: String,
    deterministic: false,
    required: false,
    installable: true,
}
```

The macro submits one link-collected declaration. There is no application
registry or manually maintained list. The signature records named positional
parameters and closed `HookValueType` values (`Map`, `Bool`, `Int`, `Float`,
`String`, arrays, and explicit unions). The owner remains responsible for the
meaning of fields inside a `Map`; those facts are documented with the seam and
are not duplicated as a second Rust schema.

The hook substrate validates argument count and boundary types before invoking
the implementation, then validates its returned type. A missing implementation
is distinct from a fault in an installed function. The owner decides whether
an absent optional policy is valid; a required seam reports a structured fault.
No invalid result is converted into a guessed value.

The Rhai binding owns one `Dynamic`-to-`HookValue` traversal. It borrows native
maps, arrays and blobs through Rhai's read accessors, preserving container order
and scalar types while constructing the owned ABI result. It does not clone
input container trees. `dynamic_to_hook_with_native` lets an embedding owner
lower otherwise opaque native leaves during that same traversal; it cannot
replace the canonical scalar/container rules. An unhandled native type or
lowering error terminates conversion visibly. `lunco-scripting-rhai-core`
supplies finite `DVec3`/`DQuat` lowering to f64 arrays for world-bound command
and query parameters. Pure policy hooks retain the closed default ABI.
This is value conversion at the interpreter boundary, with no policy selection,
new execution context or additional scheduling path.

In the opposite direction, `hook_to_dynamic` constructs Rhai's native
`ImmutableString` directly from borrowed text. Short strings use its inline
storage without an intermediate owned `String`. Values remain owned by the
invocation, and nested containers retain their scalar types and map semantics.
Large maps collect directly into Rhai's native `BTreeMap`; duplicate keys
retain the last supplied value without a separate entry buffer. Small maps use
direct insertion.

## When behavior should be a hook

Hook candidacy is part of every design review. Use a hook when behavior is
expected to vary by application, Twin, authored scene, deployment, lifecycle
state, presentation mode, routing rule, or user policy. The owner publishes
facts and a typed result; Rhai selects the decision. This is not limited to a
single scalar choice: a hook can return a nested `Map`, an ordered `Array`, or
an `Array<Map>` describing a validated decision or action plan. The owner then
consumes that result through its generic engine mechanism. A hook whose output
has no consumer is an invalid design; an event-only notification must declare
`Unit` instead.

Keep continuous equations and state in Modelica, fast kinematics/dynamics and
invariants in Rust, and USD identity/topology in USD. Rhai owns the changeable
policy and scenario glue around those mechanisms. A new Rust branch is
justified only when it is the authoritative generic mechanism, a hot path, a
validation boundary, or a calculation that cannot be expressed safely by the
existing Rhai-facing surface. Each hook must document its owner, typed inputs
and output, installation scope, lifecycle, failure/required semantics, and a
production Rhai test.

## Runtime policy selection

Application policies are selected at simulation startup from the unique
authored TOML manifest marked `kind = "lunco.policy.v1"` and
`scope = "application"` in the runtime asset tree. Twin policies use the same
manifest kind with `scope = "twin"`; the explicit scope keeps Twin assets from
colliding with the application namespace during discovery. The repository
ships the application manifest at
`assets/scripting/policy/index.toml`, but its location is not a Rust path
contract. The manifest has one `[startup]` entry. That entry names a Rhai
function that returns hook identities in installation order. Application
startup receives only those identities; Rust validates and commits the
prepared definitions and callables. A Twin startup receives its full resolved
policy records and installs them through the private typed bootstrap binding.
Each
`[[policies]]` entry names a hook id, a relative Rhai source file, an entry
function, and its determinism/required declaration. A policy owned by an
optional runtime feature may set `skip_when_hook_unavailable = true`; the
selected composition then leaves it out when its hook owner is not linked and
reports the hook in `policy_status().unavailable`. This flag skips only an
absent owner. Missing source, Rhai compile errors, and invocation failures
remain visible; a required policy cannot be skipped. A Twin may provide an
independent `scope = "twin"` policy manifest under its own root; its records
are merged with application records (Twin entries replace the same hook id),
and its own startup function receives the Twin records that it owns when that
Twin becomes active. A Twin manifest with policy records must declare its own `[startup]`;
an empty Twin policy directory may omit it. The manifest is selected from the
already-indexed Twin file inventory, avoiding a second recursive filesystem
walk during activation; only indexed TOML candidates and their declared Rhai
sources are read through the asset/storage layer.

On native hosts, the indexed candidate paths cross the shared bounded
`AsyncWorkAdmission` queue for manifest/source reads and parsing. The scripting
owner validates the active Twin id, root, and operation before activating that
typed bundle in `PreUpdate`'s `Lifecycle` lane. A `TwinAssetMounted` policy plan
for the active Twin waits for that activation; the mounted-root event and its
other consumers remain immediate. Closing or switching Twins cancels queued
preparation and fences already-running results. Native preparation holds the
Twin's `SimulationProgress` key until the policy bundle and its lifecycle hook
are committed, so the first authoritative tick and full-readiness result cannot
precede policy activation while the UI remains available. Browser builds
currently keep their WebStorage-backed synchronous read path because the shared
queue has no browser worker transport.

The Rhai policy bootstrap commits in `PreStartup`, before startup systems
consume authored policies. On native, runtime plugin construction starts one
bounded application-policy preparation on `AsyncComputeTaskPool`: manifest
discovery, asset reads, optional-owner filtering, hook compilation,
owner-contract and entry-arity validation, and evaluation of the authored hook
order happen there while the remaining plugins are installed. `PreStartup`
validates that typed selection and its manifest records, then commits the
already-validated callables in authored order before any `Startup` consumer. A
missing worker pool or failed preparation is reported through the application
policy status; activation does not silently repeat I/O, owner filtering,
compilation, hook validation, or selection on the app thread. The application
startup function sees hook identities, while a Twin
startup retains access to its full resolved records. For example, rendering
quality is owned by the
`lunco-render` seam: `render.quality_profile(id: String) -> Map` supplies the
complete typed settings for one stable profile id, while
`render.default_quality_profile() -> String` chooses the initial id for fresh
settings. The application manifest installs both from
`assets/scripting/policy/render_quality_profiles.rhai`; Rust validates map
shape, types, bounds, and shadow allocation before installing the catalog in
`Startup`. An active Twin can replace either hook through its policy manifest,
and a changed committed policy revision causes the catalog to be resolved
again. Replacing several hooks in one policy transaction therefore produces
one catalog/source admission pass, rather than one pass per low-level hook
registration.

Both rendering hooks are deterministic, required, and installable. The render
owner keeps the stable ids and typed field contract; Rhai owns all profile
values and the fresh-settings selection. A missing hook, invalid id, malformed
map, or rejected profile leaves the catalog unavailable with a visible
diagnostic. There is no Rust preset table or fallback profile. Existing valid
persisted custom settings remain authoritative if the catalog cannot load.
The production Rhai test verifies declarations, the High default, representative
values for each profile, and failure for an unknown id in
`assets/scripting/tests/test_hook_policies.rhai`.

`RenderQualityPolicyPlugin` invokes both profile hooks from
`Application/Presentation/Initialization` at startup and
`Application/Presentation/Preparation` when a committed policy revision makes
the catalog stale. Both calls sample `Time<Real>`; the refresh remains in the
host `Update` schedule. The render recovery owner invokes
`render.shadow_quality` from `Application/Presentation/Preparation` in
`PostUpdate` when its shadow configuration changes. Its focused owner test
checks the typed route, phase, clock, and time samples received by the hook.

The event-driven `usd.component_refresh` owner runs during Lifecycle
Preparation. A changed mounted-Twin document supplies its active or committed
Twin generation; a preview-only document supplies the Application route. The
owner rejects an installed policy call when a mounted Twin has no lifecycle
generation. Its Rust owner test checks both routes, and the production
hook-policy test verifies that the authored policy rejects an off-cycle call.

The USD scene lifecycle owns required deterministic
`usd.scene_composition(facts: Map) -> Map`. Incomplete fetched closures for an
initial scene stage reach it after structural projection drains and before the
scene transition releases its simulation hold. Incomplete closures for a
newly mounted reference reach it before its native arc is authored,
before layer bytes are installed in the live stage, and before ECS projection.
`facts` contains the mounted root `scene_path` and authored-order
`missing_dependencies: [{referring_layer, dependency}]`. Calls use
`Application/Lifecycle/Preparation` for engine assets and the active or
committed `Twin/Lifecycle/Preparation` generation for Twin assets, with no
elapsed clock. The shipped `usd_scene_composition.rhai` returns
`#{action: "allow_partial"}`, preserving partial-stage projection and the
unresolved-arc warning. A Twin policy can replace the hook and return
`reject_scene`. Rejection of an initial stage tears down that stage and fails
the transition; rejection of a mounted reference prevents that reference from
being projected. A primary-scene reference also retains its progress hold and
raises a runtime fault, while preview and additive references remain local
diagnostics. An unavailable, faulting, malformed, or unknown action fails
admission visibly. Complete closures skip the hook. The production
hook-policy test verifies the reflected contract and shipped default result.

The application startup policy is run once when the simulation starts. It may
install a generic lifecycle hook such as `twin.lifecycle`. The active Twin
invokes that hook for `startup`, `reload`, and `close`; the application policy
is therefore the broad default, while a Twin startup policy can replace the
hook for its own authored behavior. A missing optional lifecycle policy is a
valid unconfigured state, and a lifecycle fault is reported without crashing
or silently selecting another implementation.

At `assets_mounted`, the scripting owner supplies the indexed Twin, an optional
session `scene_override`, and the admitted `scene_loading` value and source.
The application policy returns an ordered typed command plan. When an explicit
scene is requested, validation requires exactly one `OpenTwinScene` for that
Twin and relative path; when no override exists and automatic default loading
is disabled, the plan cannot open the authored default. The Rust command
boundary binds the mounted workspace Twin to reflected command identity fields.
The scene command resolves its stable source URI to the current private mount
lease and performs the document-first mount. The decision is
fixed at Twin-open admission and retired with that Twin; the hook is installed
at application scope and may be replaced by the active Twin. A malformed plan
or missing required explicit-scene action reports a lifecycle fault and queues
no actions. `scene_loading_settings.rhai` exercises the production policy.
For an ephemeral workspace the application hook handles explicit scene opens,
but does not select Twin tools, timelines, source sets, or authored policy
overrides; there is no Twin manifest.

Every `twin.lifecycle` invocation carries `Twin/Lifecycle` with generation
zero, `RuntimeClock::None`, and the phase `Start`, `Event`, or `Stop`. The
typed runtime retains the workspace Twin identity for ownership checks, while
the Rhai-facing context and `policy_status()` omit it. `TwinId` is allocated
for each workspace mount; application-level selection and API flows may use
that ID, but Twin policy facts and actions do not. Twin-scoped Rhai query,
command, hook, and policy-status results also omit workspace selector fields
recursively. Compound reflected `get()` and `get_setting()` reads apply the
same projection, while direct reads of selector fields return no value in Twin
scope. Mount-local authorities in script values and diagnostics are translated
to stable source identities. Only the application-facing API and application
scripts retain workspace selectors; no script scope receives a mount lease.

The generic asset layer owns asynchronous reads of each scope's declared JSON
documents ([declared documents](13-twin-and-workflow.md#declared-documents)) and
publishes `JsonAssetScopeLoading` and `JsonAssetScopeChanged` events for the
engine library and each opened Twin. The application manifest installs the optional,
installable `application.asset.lifecycle(event: String, ctx: Map) -> Map` hook
before those events can fire; the shipped application manifest requires this
policy to install successfully. Its context carries the stable `provider`, the
`scope`, optional `twin_id` and `twin_display_name`, and a `payload`: loading events
provide `has_documents`; changed events provide the complete array of
`{role, declared, asset_uri, text, error}` records for that scope, one per
declared role. `declared` names the declaration (`twin.toml [documents]
tutorial_catalog = "…"`) for messages; `text` or `error` is the read result.
The installed Rhai policy selects the `tutorial_catalog` record and checks its
`kind`. Both contexts include the
asset owner's canonical `asset_root_uri` for scope-relative references.
`parse_json(text)` is shared by the world-bound Rhai engine and Rhai policy
hooks. Rhai returns `#{ menus: [...], dataset_text_artifacts: [...] }`. The
optional `dataset_text_artifacts` array contains declared dataset ids to read.
The scene completion context provides the loaded `path` and `root_prim`; the
Rhai policy chooses which artifacts that scene uses. Rust validates the
complete action map, then the generic asset runtime resolves registry ids to
canonical `lunco://` or `twin://` URIs and loads text through the shared
`TextAsset` loader. Missing or unreadable requested datasets are reported;
unrequested datasets remain quiet. If the policy returns a malformed result or
fails, its provider contribution is cleared and a shared runtime notification
shows the owning asset scope and diagnostic. `SceneTransitionStarted` retires
outstanding reads and `SceneTeardown` removes domain data derived from the
outgoing scene.

Rust validates the generic menu tree and replaces that provider's contribution.
The UI host retains typed action descriptions in the provider's immutable tree
and resolves the current tool endpoint while an open menu is rendered. An
action is enabled only when that endpoint is registered; the host checks it
again on selection. This lets asynchronous asset policies publish menus before
their tool sources finish loading without accepting a click that cannot run.
Empty-viewport actions use the same live check, and quick-open re-resolves the
current provider when activated. Each installation has a fresh widget identity;
replacement retires that root and its queued invocations. Twin-owned menu trees
and quick-open entries are visible only for their exact active Twin. Selection
creates an owner-bound invocation child, so application menus remain available
during scene preparation and reset. Provider replacement or Twin closure
revokes old input and queued work. Execution ownership and clocks remain separate from the exact
`target_twin_id` carried by nested commands. Selected actions route through the
shared Rhai tool queue. Twin contributions are cleared on `TwinClosed`, and a
late contribution for an already-closed Twin is discarded. An absent optional
hook clears its contribution; a fault or malformed action map is warned and
queues no asset reads. The authored scenario catalog uses this generic path;
Rust contains no lesson catalog or launch policy.

The required application-scoped `application.scenarios.menu(ctx: Map) -> Map`
hook is owned by the workbench integration. Its typed facts contain the
committed scene URI, open and active Twin identities, admitted library/Twin
scene inventory, scene descriptions and test classification, the saved
`AssetVisibilitySettings` value, scene-inventory readiness/errors, and cached
Twin-download summaries. The Rhai policy owns grouping and labels, selected
scene markers, restart, section dividers, the Library-test visibility checkbox,
Twin test submenus, downloaded-Twin entries, and empty-viewport scene actions.
It orders same-label menu contributions so Restart and Twin content precede
Tutorials, with the Library grouped below Tutorials. The
application asset-catalog policy contributes the authored Tutorials submenu
through the same replaceable `WorkbenchMenus` host.

The result provides the Scenarios menu tree, typed empty-viewport actions and
guidance, and quick-open scene destinations. All three are refreshed from the
same facts when workspace/Twin, committed scene, asset inventory, download
registry, or saved visibility preference changes; no menu polling or startup-
only snapshot is used. The UI host consumes only generic presentation and
typed tool actions. The visibility checkbox sends `SetShowTestAssets`, which
updates the existing persisted settings section; Rhai decides where and how
that preference is presented under **Settings → Sim Core**. Twin test scenes
remain available in each Twin's **Test Scenes** submenu while the preference
controls Library tests.

The policy is required because there is no native Scenarios fallback. A hook
fault or malformed menu result reports a runtime error and clears its provider
contribution. The production `application_json_catalogs` scene gate exercises
current-scene selection, Twin/library grouping, hidden and visible tests,
viewport actions, and quick-open destinations through the production Rhai
interpreter.

Physics owns the required deterministic
`physics.initialization(facts: Map) -> String` seam for pre-admission decisions
and the required deterministic `physics.body_escape(ctx: Map) -> String` seam.
The application initialization policy is installed at startup and remains
active across Twin reloads; a mounted Twin may replace it with its own policy.
The initialization facts contain the selector, stable USD subject path, finite
pose, assembly member count, and validation status. A measured
`terrain_penetration` also supplies `penetration_m`, measured from rigid
collider overlap or support-probe displacement against composed support
geometry. The policy returns
`accept` to admit the authored pose unchanged, `pause` to disable the complete
validated articulated object and remove it from readiness, or `reject` to keep
the object held. A pause publishes `PHYSICS_INITIALIZATION_PAUSED` warning
telemetry for Recent status and a runtime diagnostic for the physics panel.
Paused joints leave the shared native admission batch so
independent valid assemblies can finish. The shipped Application policy
accepts support overlap up to 0.05 m for small wheel-rest contact and pauses
deeper measured penetrations; it never raises, reseats, or edits authored
poses. Missing, faulting, rejected, or malformed decisions remain visible and
fail closed.

The `physics.body_escape(ctx: Map) -> String` policy is installed by the
application bootstrap during `PreStartup` and replaceable by an active Twin.
The escape map contains `kind` (`finite_world_exit`
or `non_finite_state`), `path` and `global_id` (each a string or `Unit` when
unavailable), `position_m`, `velocity_mps`, `world_min_m`, and `world_max_m`
(three-float arrays for a bounded world, otherwise `Unit`). The application
Rhai policy returns `pause_object` for either condition; Rust applies it to the
dynamic joint-connected island, its joints, and its colliders so the stopped
object cannot affect other bodies. Physics and world time continue for
everything else. An authored policy can return `pause_world` when a Twin
intentionally needs that response. Missing, faulting, or malformed policies
fail closed with a visible runtime fault and physics hold.

The initialization selector is authored through
`LunCoPhysicsInitializationAPI`; Rust dispatches selected decisions and
measured terrain failures through the one declared seam with a
`Twin/Lifecycle/Preparation` context and no elapsed clock. Facts contain stable
USD identity and measured support status, never ECS entity ids. Missing schema
or selector, a missing or non-deterministic policy, wrong context, or a
malformed or rejected result leaves the body held and publishes a runtime
diagnostic. The built-in `strict-authored` path admits a supported finite pose
without invoking Rhai; a measured penetration invokes the Application policy.
`assets/scripting/tests/test_hook_policies.rhai` covers the required contract
and rejects an off-cycle invocation. The physics owner stamps each real call
with its core simulation route, `Behavior` phase, fixed clock sample, and
`SimTick`; `escape_containment` proves the installed policy accepts that
context, contains the escaped object, and keeps the real solver moving an
unaffected control body.

The lifecycle dispatcher validates the returned map, retains the typed result
as the current lifecycle record, and exposes it through `policy_status()` and
the API status view. On `assets_mounted`, the application policy receives the
human-readable `display_name`, `active`, the parsed `manifest` as a typed map
(or `Unit` for a plain folder), indexed relative `files`, `scene_override`,
and the admitted `scene_loading` value and source. It returns an ordered
`actions` array whose entries contain a reflected `command` name and typed
`params` map. Twin policy actions cannot supply `twin_id` or mount authority.
The generic executor binds the known workspace Twin to reflected command
identity fields, validates the plan shape and scene-selection invariants, and
dispatches each entry through the ordinary typed command bridge. The queue is
applied only while that Twin remains active. A malformed plan faults the
lifecycle result and queues no actions; an individual command rejection is
logged and later actions continue. This lets Rhai own the choice and ordering
while domain owners retain path validation and asynchronous loading mechanics.
The application policy selects an explicit or enabled default USD scene, Twin
tool libraries, timelines, SysML/KerML source files, and Modelica roots from
the typed manifest and indexed inventory.
If a lifecycle seam is only a notification, its contract should instead return
`Unit`.

For example, a Twin can keep its lifecycle policy beside its authored Twin:

```toml
# <twin-root>/<policy-manifest>.toml
[startup]
source = "startup.rhai"
entry = "install_twin_policies"

[[policies]]
hook = "twin.lifecycle"
source = "lifecycle.rhai"
entry = "twin_lifecycle"
```

That startup receives the one Twin-owned record and can install it through the
same typed bootstrap binding. It does not need to repeat application defaults
that it does not replace.

The startup function is the only bootstrap convention in each scope. It is
authored behavior and can choose installation order/reporting, while Rust
retains the generic typed installer, owner-contract validation, and cleanup
boundary. There is no second hardcoded list of policy files or source roles in
the engine. The required `scripting.source.classify` policy classifies
engine-library sources as preludes or unrelated scenario content; admission,
asset publication, and runtime preparation run in that order. During a policy
replacement, a temporarily unavailable classifier leaves the current admitted
sources intact and closes script execution until the authored policy returns.
Twin tool libraries and timelines are selected by the `twin.lifecycle` action
plan. Their owners resolve action-relative paths against the mounted workspace
Twin and keep the exact mount lease inside Rust.

### Tool layers and shutdown

Tools use the same lifecycle distinction as policies. Each App owns one
`lunco_tools::ToolRegistry` resource; script engines and workers capture a
clone of it. The registry keeps four independent layers: `standard` for shared `lunco://` libraries,
`core` for always-on native substrate tools, `application` for App-owned
dynamic registrations, and `twin:<id>` for authored Twin libraries. Resolution
is broad-to-narrow, with the active Twin winning over application, core, and
standard definitions of the same short library name. Discovery reports the
winning owner instead of flattening the source provenance.

The standard and Twin layers are selected by policy and are therefore
revocable. When `scripting.source.classify` stops admitting a standard tool,
the source owner retires that standard registration; when `TwinClosed` fires,
the Twin layer is removed and the lower layers become visible again. No
snapshot restore is used, so a Twin shutdown cannot resurrect an older tool
over a newer application registration. A rebuilt Rhai engine observes the
registry generation and removes retired static modules from subsequent script
execution.

The same process supports a large behavior surface: each subsystem declares
its own seam beside its owner, and the link-collected catalog exposes all
declared signatures to Rhai and API clients. A policy can compose existing
commands, queries, events, and tool libraries, or return a structured plan for
the owner’s generic executor. It must not reimplement USD composition, physics,
continuous math, or a second command bus inside Rhai. Product-specific choices
remain authored in policy files, while Rust keeps the small fact/validation/
execution boundary reusable across many policies.

When a composed USD scene authors `LunCoPolicy` prims, those policies form a
scene-owned layer above the application and Twin manifest layers. Removing a
USD policy restores the lower compiled layer; a malformed authored override
remains unavailable and blocks that seam rather than silently falling through.
Full scene teardown reconciles that USD layer to empty before replacement
projection, including policy-owned synthesizer selectors. Its source handles
and prepared-fact caches reset at the registered scene-resource boundary; the
next pass refreshes even when an admitted source retains its identity.
The synthesizer bridge follows effective-registry changes and records its actual
registrations independently of policy definitions, so earlier Twin retirement
cannot erase the information needed to unregister an outgoing selector.

Inline `bind_policy` and `unbind_policy` mutate the caller's existing application
or Twin layer through `ScriptedPolicyRegistry`. Twin callers must hold the exact
active Twin and committed scene generation. Application callers cannot replace
or unbind an effective Twin policy, and USD-authored policies require editing
their USD owner. A failed inline compilation removes the prior implementation
in the calling layer; unbinding a Twin implementation retains its scope claim
until that layer reloads or closes. Twin closure restores the retained
application layer. Application-owned inline bindings keep their explicit
application lifetime.

Policy loading is dynamic. A source or manifest error is recorded in
`PolicyLoadReport` and exposed through `policy_status()`. A failed replacement
is removed rather than leaving an older implementation active. Optional hooks
therefore leave the owner in its documented unconfigured state; only a
manifest-declared `required = true` failure blocks that seam. Deterministic
hooks can be installed from an authored manifest only when the manifest opts
into `deterministic = true`; an inline binding cannot claim convergence.

### Control release

`control.input.release(ctx: Map) -> Map` chooses the setpoints of a vessel when a
session gives up control of it.

| Fact | Contract |
|---|---|
| Owner | `lunco-cosim` |
| Input | `target` (global id), `claimed` (a session owns the target now), `inputs` (present value of each command input), `rest` (its authored rest value) and `program` (setpoints that the vessel's own program keeps, on any of its ports) |
| Output | a map of declared input names to finite setpoints; an empty map writes nothing |
| Consumer | `lunco-cosim` validates the map as a `SetPorts` write and commits it as program setpoints at the release's tick |
| Installation | the application manifest installs `assets/scripting/policy/control_release.rhai`; a mounted Twin may replace it |
| Lifecycle | once per committed control release (a released claim, a possession handoff or a lost connection), after the session's holds are cleared, in the core simulation route and `Behavior` phase. It does not run on a network client, which receives the resulting input values from the host (`VesselInputsMsg`), or for the `ReleasePort` and `ReleaseControl` commands, which only clear holds |
| Failure | optional and deterministic. Without a policy the release only clears holds. A fault, an undeclared input or a value that is not finite raises a runtime error, writes nothing, and the release stands |
| Test | `assets/scenarios/tests/parking_tall_vehicle.rhai` (a released vessel parks) and `tutorial_first_drive.rhai` (a guided one drives on) |

The shipped policy parks every vessel that has a `brake` command input: it sets
`brake` to 1.0, and `throttle` and `steer` to their rest values. It writes nothing
when another session has claimed the vessel, when its program or a command input
keeps `autopilot_enable` above 0.5, or when it has no `brake` input.

## Runtime execution context

Scheduled owners pass a typed `RuntimeExecutionContext` with each hook call.
The immutable Rhai `runtime_context` map describes the owner's route, cycle,
phase, clock sample, sequence, and event producer where applicable. A hook
whose policy is valid in one cycle should reject other contexts. For example,
`readiness.action` runs as `Core/Simulation/Behavior` with fixed-clock time and
the latest `SimTick`; its policy rejects lifecycle, UI, and REPL calls. Test
both the production owner path and an intentional off-cycle call in authored
Rhai.

The camera runtime invokes `camera.default_presentation` as
`Application/Presentation/Preparation`, sampling elapsed and delta time from
`Time<Real>`. Standalone-camera selection and authored-camera validation both
use this owner context. The Rhai policy rejects calls from another route or
cycle; the `RuntimeCycleSet::Presentation` labels do not create a separate
schedule or cadence. The production hook-policy test checks off-cycle
rejection. `test_camera_presentation_owner.rhai` reads the active camera
through `ReadExposures`; `test_camera_avatar_fallback.rhai`,
`test_camera_transient_avatar.rhai`, and `test_camera_explicit_selection.rhai`
verify avatar availability and explicit-selection priority in the windowed application.

With no CameraTrack or explicit operator/director selection, the shipped
`camera.default_presentation` policy prefers the unique `LocalEmbodiment`
camera, then the first authored camera under the active scene root in stable
USD-path order. Rust validates and realizes the closed `avatar`, `first`, or
`none` result. Independently, `camera.scene_avatar` supplies a scene-owned
transient avatar and typed controls when no authored avatar exists; its
Application/Presentation/Preparation invocation never changes director or
operator ownership. See [the view contract](17-view-and-intent.md).

The runtime UI recording-contract selector invokes `runtime.ui.recording` as
`Application/Ui/Preparation` with the `Time<Real>` Application clock. It runs
after retained UI placement when its owner revisions change; its production
hook-policy test rejects REPL invocation, and the focused owner test verifies
the scheduled call's context and selected visible surface.

The `lunco-luncosim-exposures` owner captures immutable UI facts and their
`Application/Ui/Preparation` context at the bounded `Time<Real>` cadence.
Camera decisions capture `Application/Presentation/Initialization` at startup
and `Application/Presentation/Event` on camera changes or policy replacement.
The owner captures the single `runtime.ui.surface` registration and prepares complete views
through `AsyncWorkAdmission`. `RegisteredHook::invoke` applies the same context,
argument and result validation to captured and registry-dispatched calls.
No live World, USD reader or authoritative mutation crosses this boundary.
One invocation consumes one fact snapshot and returns a map containing boolean
`visible` and a typed `properties` map. The owner validates the entire decision
before publication. Camera visibility and properties use the same decision.
Malformed decisions fail the surface without publishing partial properties.
The Rhai adapter converts the rich facts once per admitted snapshot; the shipped
policy never passes the rich participant/output fact map to a by-value helper.
`SetRhaiPolicy` submits scope, policy identity, source, entry and execution
metadata through one `ApplyUsdOps` intent. Dependency preparation and undo
therefore cover the complete policy; parallel single-property commands cannot
expose or retain a partially created implementation. The authored
`runtime_policy_transaction.rhai` gate exercises creation and one-step undo in
a referenced production scene.

File-backed policies use the asset-typed `info:sourceAsset`. Both prepared and
live stages use the same `UsdReadObject::asset_identifier` policy reader, so
relative paths retain the contributing layer's anchor through composition.
Identifier errors are reported and exclude that authored implementation from
installation; the containing scene is never substituted as its source anchor.

Retained views, bounded admission, source fencing and failure recovery follow
[the publication contract](runtime-authored-ui.md). `runtime_ui_preparation`
exercises failure and recovery while physics is held in both headless and
windowed production sessions; `route_lifecycle` checks the authored
`program-browser` consumer.

The default runtime UI policies pass only status, progress blockers and input
maps to their internal helpers. The public typed fact map remains available to
the policy; helper evaluation does not copy unrelated participant/output trees.

The `synth.acausal-network` and `synth.actuator-wrench` source generators run
as `Twin/Lifecycle/Preparation` with the active-or-committed scene generation
and no clock sample. The domain owner captures that context before async
dispatch. Immutable prepared plans run fully on workers; live canonical readers
are reduced to typed fact snapshots on their owning thread, then both policies
run on workers. The typed class facts are limited to the admitted network's
members; asset handles and unresolved-source state stay with the main-thread
owner. Each `DomainSynthesizer` must implement this preparation boundary, so
adding an owner cannot silently reintroduce synchronous policy execution.
Their policies reject calls from other cycles; production tests
exercise an off-cycle call and verify source publication through the
generated-source query. Async results also carry the same Twin generation and
are discarded when it changes, even if their USD stage revision still matches.

The domain synthesizer registry owns the typed adapter selected for a composed
network. Installing or reloading a `synth.<name>` hook updates the policy behind
that adapter and does not replace an existing typed owner. The actuator-wrench
adapter must keep its USD geometry and wrench-matrix path while the Rhai hook
emits the Modelica source.

The acausal-network fact snapshot also carries each USD-connected port's
declared Modelica type from the exact loaded member source. Presentation policy
uses those types to lay out connector domains; it does not infer electrical,
thermal, fluid, or other domains from component names. Causal links retain their
scalar Modelica bindings and equality equations. The policy draws directed
orthogonal lines from the same typed link facts and bundles each component
pair. High-fanout sources and shared external inputs use trunks; local input
captions omit generated path prefixes. Exact variable bindings remain in
generated source.
Physical connector edges remain Modelica `connect()` equations. A common
power-rail annotation is reserved for a unit whose connected ports are all
`LunCo.Electrical.Pin`.

## Native providers

An approved Twin may implement an existing installable hook with a native
shared library. The provider is listed explicitly in `twin.toml` under
`[[native_plugins]]`; it is never discovered from USD, a Rhai source file, or a
directory scan. The loader validates the provider descriptor against the
link-collected hook catalog and registers the callback through the same
`HookInvocation` path used by Rust and Rhai, including owner-supplied runtime
context. See
[`native-hook-providers.md`](native-hook-providers.md) for the ABI, lifecycle,
failure, and future terrain-kernel boundary.

Native code is trusted process code, not a sandbox. A plugin may provide an
expensive generic computation, but it must return typed data or an action plan;
the Rust owner validates and applies that result. It must not mutate ECS or USD
behind the owner’s boundary, and a domain-specific plugin must not become a
second dispatch registry. A future Chrono terrain provider belongs at the
consumed `lunco-terrain-bake` kernel contract, not in the terrain runtime
projection.

## Rhai and API surfaces

Rhai uses native values at the hook boundary:

```rhai
let hooks = list_hooks();
let result = invoke_hook("camera.default_presentation", [#{
    local_avatar_camera_count: 1,
    camera_track_count: 0,
    authored_camera_count: 1,
}]);
```

`list_hooks()` reports `parameters: [{name, type}]`, `output`, owner,
determinism, requirement, policy binding, and installed backend. With
native-provider support enabled, `policy_status().native_plugins` also reports
loaded provider ids and admission failures. The API
`DiscoverSchema.hooks` exposes the same catalog with
`parameters: [{name, type_name}]`. `bind_policy`, `unbind_policy`, and
`invoke_hook` return structured operation results so denied, rejected,
unavailable, and faulted states remain visible. `policy_status()` also reports
the last Twin lifecycle event, status, typed result, runtime context, and any
delivery error.
Its `unavailable` list identifies feature-gated policies whose hook owner is
absent from the selected runtime composition; `failed` remains reserved for
policies that were selected but could not compile or activate.
JSON is only the outer API transport representation; internal hook calls use
`HookValue`, not JSON maps.

The scripting authoring catalog and `ScriptComplete` consume this same
link-collected catalog. They must not introduce a second hook list or infer a
signature from policy source text.

## Testing boundary

The production Rhai scene-test surface verifies catalog reflection, dynamic
binding, invocation, missing-policy diagnostics, deterministic-binding
rejection, and exact unbinding in
`assets/scripting/tests/test_hook_policies.rhai`. Rust tests remain limited to
the low-level owned-value conversion and registry mechanism; they do not repeat
observable policy behavior or load authored scene fixtures.
