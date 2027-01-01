// Production document-retirement gate and live Twin-switch assertions.
// External API drivers supply the outgoing IDs to verify_editor_retirement.
const TEST_KIND = "headless";
import "lunco://scripting/tools/modelica_editor" as modelica_editor;

fn exposure_present(namespace) {
    query("ReadExposures", #{surface: namespace}).surfaces.contains(namespace)
}

fn seed_telemetry_for_document() {
    for doc in query("ListOpenDocuments").open_documents {
        if doc.kind != "usd" || doc.runtime_context.kind != "local_twin" { continue; }
        let owner = find_path_in_document(doc.doc_id, "/World");
        if owner < 0 { throw "telemetry probe needs the admitted document's global /World identity"; }
        return cmd("ControlTelemetry", #{channel: "lifecycle_retirement_probe", entity: owner,
            reflect: "Transform.translation.x", unit: "m", rate_hz: 60.0});
    }
    throw "telemetry probe needs an admitted Twin document";
}

fn verify_exposure_published(namespace) {
    report_verdict([
        t_true(exposure_present(namespace), "outgoing authored surface is retained in the public registry"),
    ], "Exposure publication", "EXPOSURE_PUBLICATION")
}

fn verify_exposure_retired(namespace) {
    report_verdict([
        t_true(!exposure_present(namespace), "retired surface and its properties are removed from the public registry"),
        t_true(exposure_present("camera-status"), "explicit application camera surface survives"),
        t_true(exposure_present("engine-health"), "explicit application health surface survives"),
        t_true(exposure_present("application-cadence"), "explicit application cadence surface survives"),
    ], "Exposure retirement", "EXPOSURE_RETIREMENT")
}

fn scene_policy_hook() {
    policy_hook("runtime.ui.surface")
}

fn policy_hook(id) {
    for hook in list_hooks() {
        if hook.id == id { return hook; }
    }
    throw "hook contract is missing: " + id;
}

fn runtime_policy_ready() {
    let result = invoke_hook("camera.default_presentation", [#{}]);
    result.ok && result.value == "none"
}

fn verify_runtime_policy_applied() {
    let unbind = unbind_policy("camera.default_presentation");
    report_verdict([
        t_true(!unbind.ok && unbind.status == "rejected", "application caller cannot unbind a Twin-owned policy"),
        t_true(runtime_policy_ready(), "Twin-owned inline policy is callable"),
        t_true(policy_hook("camera.default_presentation").policy_file == (), "inline policy owns its Twin layer"),
    ], "Runtime policy binding", "RUNTIME_POLICY_BINDING")
}

fn verify_runtime_policy_retired(application_file) {
    let hook = policy_hook("camera.default_presentation");
    report_verdict([
        t_true(hook.installed, "application camera policy survives Twin closure"),
        t_true(hook.policy_file == application_file, "closed Twin cannot retain or recreate its inline policy"),
    ], "Runtime policy retirement", "RUNTIME_POLICY_RETIREMENT")
}

fn seed_scene_policy() {
    cmd("SetRhaiPolicy", #{
        name: "RetirementProbe", seam: "runtime.ui.surface", entry: "retirement_probe",
        source: "fn retirement_probe(facts) { #{ visible: true, properties: #{ retirement_probe: true } } }",
        deterministic: false,
    });
}

fn scene_policy_ready() {
    let result = invoke_hook("runtime.ui.surface", [#{}]);
    result.ok && result.value.properties.retirement_probe == true
}

fn verify_scene_policy_applied() {
    let replacement = bind_policy("runtime.ui.surface", "wrong_owner", "fn wrong_owner(facts) { #{} }");
    report_verdict([
        t_true(!replacement.ok && replacement.status == "rejected" && replacement.installed,
            "inline application mutation cannot replace a scene-authored policy"),
        t_true(scene_policy_ready(), "mounted scene policy is callable"),
        t_true(scene_policy_hook().policy_file == (), "scene policy owns the effective hook"),
    ], "Scene policy projection", "SCENE_POLICY_PROJECTION")
}

fn verify_scene_policy_retired(application_file) {
    let hook = scene_policy_hook();
    report_verdict([
        t_true(hook.installed, "application policy remains installed after scene retirement"),
        t_true(hook.policy_file == application_file, "scene retirement restores the retained application binding"),
    ], "Scene policy retirement", "SCENE_POLICY_RETIREMENT")
}

fn document_present(id) {
    let docs = query("ListOpenDocuments");
    if docs == () || docs.open_documents == () {
        throw "ListOpenDocuments did not publish its document inventory";
    }
    for doc in docs.open_documents {
        if doc.doc_id.to_string() == id.to_string() { return true; }
    }
    false
}

fn retirement_checks(retired_ids, retained_ids) {
    if retired_ids.is_empty() { throw "retirement requires an outgoing document"; }
    let checks = [];
    for id in retired_ids {
        checks.push(t_true(!document_present(id),
            "outgoing document " + id.to_string() + " is retired"));
    }
    for id in retained_ids {
        checks.push(t_true(document_present(id),
            "current document " + id.to_string() + " remains open"));
    }
    checks
}

fn verify_editor_retirement(retired_ids, retained_ids) {
    let checks = retirement_checks(retired_ids, retained_ids);
    let viewport = query("InspectUsdViewport");
    if viewport == () || viewport.previews == () { throw "USD viewport inventory missing"; }
    for preview in viewport.previews {
        let retired = false;
        for id in retired_ids {
            if preview.doc_id.to_string() == id.to_string() { retired = true; }
        }
        checks.push(t_true(!retired, "preview belongs to a current document"));
    }
    report_verdict(checks, "Twin editor retirement", "TWIN_SESSION_RETIREMENT")
}

fn verify_twin_browser_retirement(retired_ids, retained_ids, replacement_root) {
    replacement_root.replace("\\", "/");
    let checks = retirement_checks(retired_ids, retained_ids);
    let twin = query("ListTwin");
    if twin == () || twin.open != true { throw "replacement Twin inventory missing"; }
    let browser_root = twin.root;
    browser_root.replace("\\", "/");
    checks.push(t_true(browser_root == replacement_root, "browser inventory belongs to the replacement Twin"));
    checks.push(t_true(!twin.files.is_empty(), "replacement publishes its indexed files"));
    for file in twin.files {
        let path = file.absolute_path;
        path.replace("\\", "/");
        checks.push(t_true(path.starts_with(replacement_root + "/"),
            "indexed file belongs to the replacement root"));
    }
    let docs = query("ListOpenDocuments");
    let current_owner = ();
    for doc in docs.open_documents {
        if doc.runtime_context.kind == "local_twin" {
            if current_owner == () { current_owner = doc.runtime_context.twin; }
            checks.push(t_true(doc.runtime_context.twin == current_owner,
                "current documents share the replacement Twin owner"));
        } else {
            // Workspace restoration also admits private editor buffers.
            checks.push(t_true(doc.runtime_context.kind == "application",
                "private restored buffer keeps its application owner"));
        }
    }
    checks.push(t_true(current_owner != (), "replacement publishes Twin-owned documents"));
    report_verdict(checks, "Twin browser inventory retirement", "TWIN_BROWSER_RETIREMENT")
}

fn verify_session_preserved(ids) {
    if ids.is_empty() { throw "preservation requires an open document"; }
    let checks = [];
    for id in ids {
        checks.push(t_true(document_present(id), "rejected replacement preserves its document"));
    }
    report_verdict(checks, "Rejected Twin replacement", "TWIN_SESSION_PRESERVED")
}

fn application_telemetry_current(keys) {
    let channels = query("ListTelemetryChannels").channels;
    for key in keys {
        let recorded = false;
        for channel in channels {
            if channel.key == key && channel.samples.to_float() > 0.0 { recorded = true; }
        }
        if !recorded { return false; }
        let history = query("QueryTelemetryHistory", #{key: key, limit: 1});
        if history.samples.is_empty() { return false; }
        let clock = clock_snapshot();
        if history.samples[-1].t > clock.world_sim_s + 2.0 * clock.fixed_dt_s { return false; }
    }
    true
}

fn queue_scene_interactions_and_restart() {
    let context = #{Map: #{button: #{String: "secondary"}, pointer_intents: #{Array: []}}};
    let click = cmd("RunRhaiTool", #{tool: "gizmo", args: context});
    if click.status != "pending" { throw "click invocation must be deferred"; }
    if command_result(click.id).status != "pending" { throw "native command ID must retain its pending result"; }
    let requests = [click.id];
    for invocation in 0..2 {
        let result = cmd("RunRhaiToolHook", #{
            tool: "scene_interaction", hook: "on_pointer", args: context,
        });
        if result.status != "pending" { throw "tool invocation must be deferred"; }
        requests.push(result.id);
    }
    let application = cmd("RunRhai", #{code: "print(\"application invocation survived reload\");"});
    if application.status != "pending" { throw "application script must be deferred"; }
    requests.push(application.id);
    print(requests);
    cmd("RestartScene", #{});
    ()
}

fn verify_command_identifier_rejection() {
    let rejected = false;
    try { command_result(-1); } catch(error) { rejected = true; }
    report_verdict([t_true(rejected, "command result lookup rejects negative identifiers")],
        "Command identifier validation", "COMMAND_IDENTIFIER_VALIDATION")
}

fn interaction_results_ready(ids) {
    for id in ids { if command_result(id).status == "pending" { return false; } }
    true
}

fn verify_scene_interaction_retirement(ids) {
    if ids.len() != 4 { throw "interaction retirement needs three scene calls and an application call"; }
    let checks = [];
    for i in 0..3 {
        let result = command_result(ids[i]);
        checks.push(t_true(result.ok == false && result.status != "pending",
            "scene gesture receives a terminal failure at reload"));
        checks.push(t_true(result.error != () && result.error.contains("scene"),
            "scene gesture rejection reports its retired owner"));
    }
    let retained = command_result(ids[3]);
    checks.push(t_true(retained.ok == true && retained.status != "pending",
        "application script invocation survives reload"));
    report_verdict(checks, "Queued scene interaction retirement", "SCENE_INTERACTION_RETIREMENT")
}

fn verify_telemetry_retirement(retired_keys, application_keys) {
    if retired_keys.is_empty() { throw "telemetry retirement requires sampled outgoing channels"; }
    let channels = query("ListTelemetryChannels").channels;
    let checks = [];
    for key in retired_keys {
        let present = false;
        for channel in channels { if channel.key == key { present = true; } }
        checks.push(t_true(!present, "outgoing channel is absent: " + key));
        let history = query("QueryTelemetryHistory", #{key: key, limit: 1});
        checks.push(t_true(history.ok == false, "outgoing history cannot be read: " + key));
    }
    for key in application_keys {
        let present = false;
        for channel in channels { if channel.key == key && channel.samples.to_float() > 0.0 { present = true; } }
        checks.push(t_true(present, "application history survives: " + key));
        checks.push(t_true(application_telemetry_current([key]),
            "application sampling uses the replacement clock: " + key));
    }
    let browser = query("InspectTelemetryCatalog", #{signal: "lifecycle_retirement_probe"});
    checks.push(t_true(browser.descriptors.len() == 0, "browser has no outgoing probe"));
    report_verdict(checks, "Twin telemetry retirement", "TWIN_TELEMETRY_RETIREMENT")
}

fn verify_modelica_telemetry_recorded(class_name) {
    let recorded = false;
    for channel in query("ListTelemetryChannels").channels {
        if channel.model_class == class_name && channel.samples.to_float() > 0.0 { recorded = true; }
    }
    report_verdict([t_true(recorded, "outgoing solver publishes retained telemetry")],
        "Twin Modelica telemetry baseline", "TWIN_MODELICA_TELEMETRY_BASELINE")
}

fn verify_paused_modelica_reload(doc, key, value) {
    let state = query("SnapshotVariables", #{doc_id: doc});
    let checks = [t_true(document_present(doc), "reload preserves the editable document"),
        t_true(state.paused && state.compiled, "reload preserves the paused solver"),
        t_range(state.variables.x, value - 1e-10, value + 1e-10, "paused solver retains its value")];
    let present = false;
    for channel in query("ListTelemetryChannels").channels {
        if channel.key == key {
            present = true;
            checks.push(t_true(channel.samples.to_float() == 1.0,
                "reload retains one fresh paused sample"));
            let history = query("QueryTelemetryHistory", #{key: key});
            checks.push(t_true(history.count.to_float() == 1.0, "outgoing history was discarded"));
            if history.count.to_float() == 1.0 {
                checks.push(t_range(history.samples[0].t, state.t - 1e-10, state.t + 1e-10,
                    "fresh history uses the surviving solver clock"));
                checks.push(t_range(history.samples[0].v, value - 1e-10, value + 1e-10,
                    "fresh history uses the surviving solver value"));
            }
        }
    }
    checks.push(t_true(present, "paused telemetry republishes without a solver tick"));
    report_verdict(checks, "Paused Modelica telemetry reload", "PAUSED_MODELICA_TELEMETRY_RELOAD")
}

fn verify_closed_modelica_telemetry(doc, keys, retained_keys) {
    if keys.is_empty() { throw "document closure requires recorded telemetry"; }
    let checks = [t_true(!document_present(doc), "closed document is absent")];
    let channels = query("ListTelemetryChannels").channels;
    for key in keys {
        let present = false;
        for channel in channels { if channel.key == key { present = true; } }
        checks.push(t_true(!present, "closed document channel is absent: " + key));
        checks.push(t_true(query("QueryTelemetryHistory", #{key: key}).ok == false,
            "closed document history is absent: " + key));
    }
    for key in retained_keys {
        let present = false;
        for channel in channels {
            if channel.key == key && channel.samples.to_float() > 0.0 { present = true; }
        }
        checks.push(t_true(present, "unrelated telemetry remains: " + key));
    }
    report_verdict(checks, "Closed Modelica telemetry retirement", "CLOSED_MODELICA_TELEMETRY")
}

fn verify_experiment_playback_retirement(doc, run, retired_keys, current_keys, document_open) {
    if retired_keys.is_empty() { throw "playback retirement requires recorded outgoing channels"; }
    let checks = [t_true(document_present(doc) == document_open, "playback document has the expected lifetime")];
    let channels = query("ListTelemetryChannels").channels;
    for key in retired_keys {
        let present = false;
        for channel in channels { if channel.key == key { present = true; } }
        checks.push(t_true(!present, "outgoing playback channel is absent: " + key));
        checks.push(t_true(query("QueryTelemetryHistory", #{key: key}).ok == false,
            "outgoing playback history is absent: " + key));
    }
    for key in current_keys {
        let present = false;
        for channel in channels { if channel.key == key && channel.samples.to_float() > 0.0 { present = true; } }
        checks.push(t_true(present, "new playback publishes through a fresh owner: " + key));
    }
    let result = query("GetExperimentResult", #{experiment_id: run, variables: ["playback_probe_value"]});
    checks.push(t_true(result.series.playback_probe_value.len() == 11,
        "completed experiment history survives transient playback retirement"));
    report_verdict(checks, "Experiment playback retirement", "EXPERIMENT_PLAYBACK_RETIREMENT")
}

fn verify_telemetry_preserved(keys) {
    if keys.is_empty() { throw "telemetry preservation requires a sampled channel"; }
    let channels = query("ListTelemetryChannels").channels;
    let checks = [];
    for key in keys {
        let present = false;
        for channel in channels { if channel.key == key && channel.samples.to_float() > 0.0 { present = true; } }
        checks.push(t_true(present, "rejected replacement preserves channel " + key));
    }
    report_verdict(checks, "Rejected replacement preserves telemetry", "TWIN_TELEMETRY_PRESERVED")
}

fn verify_hidden_editor_scene_retirement() {
    let diagram = query("InspectConnectionDiagram");
    let selected = query("InspectSelection");
    report_verdict([
        t_true(!diagram.built, "hidden Connections graph retires on reload"),
        t_true(diagram.source == (), "outgoing Connections source is absent"),
        t_true(diagram.view_id == (), "outgoing view document is absent"),
        t_true(diagram.definitions.is_empty() && diagram.nodes.is_empty(), "outgoing graph data is released"),
        t_true(selected.selected.is_empty() && selected.paths.is_empty(), "scene selection is cleared"),
        t_true(selected.stale_count.to_float() == 0.0, "selection retains no retired entity")
    ], "Hidden editor scene retirement", "HIDDEN_EDITOR_SCENE_RETIREMENT")
}

fn verify_editor_diagram_reopened(outgoing_view) {
    let diagram = query("InspectConnectionDiagram");
    let old_view = false;
    for definition in diagram.definitions { if definition.name == "RetirementProbe" { old_view = true; } }
    report_verdict([
        t_true(diagram.built && diagram.source != (), "reopened Connections publishes the current scene"),
        t_true(diagram.view_id.to_string() != outgoing_view.to_string(), "reopened Connections has a fresh view document"),
        t_true(!old_view, "outgoing transient named view is absent")
    ], "Editor diagram after reload", "EDITOR_DIAGRAM_AFTER_RELOAD")
}

fn verify_additive_workspace(ids, active_root) {
    let checks = [];
    for id in ids {
        checks.push(t_true(document_present(id), "additive opening preserves the existing document"));
    }
    let twin = query("ListTwin");
    checks.push(t_true(twin.open == true && twin.root == active_root,
        "additive opening preserves the active Twin"));
    report_verdict(checks, "Additive Twin workspace", "TWIN_ADDITIVE_WORKSPACE")
}

fn verify_catalog_retirement(retired_paths) {
    if retired_paths.is_empty() { throw "catalog retirement requires an outgoing source"; }
    let metadata = query("ListUsdAssetMetadata");
    let palette = query("ListSpawnCatalog");
    let present = #{};
    for entry in metadata.entries { present[entry.path] = true; }
    for entry in palette.entries { present[entry.source.path] = true; }
    let checks = [];
    for retired in retired_paths {
        checks.push(t_true(!present.contains(retired), "retired catalog source is absent: " + retired));
    }
    report_verdict(checks, "Twin catalog retirement", "TWIN_CATALOG_RETIREMENT")
}

fn verify_spawn_catalog_source(spawnable_paths, non_spawnable_paths) {
    let source_identity = twin_source_identity();
    if source_identity.is_empty() || spawnable_paths.is_empty() {
        throw "catalog source check requires an open Twin and a positive asset";
    }
    let palette = query("ListSpawnCatalog");
    let checks = [];
    for relative in spawnable_paths + non_spawnable_paths {
        let path = "twin://" + source_identity + "/" + relative;
        let found = false;
        for entry in palette.entries {
            if entry.source.path == path { found = true; }
        }
        checks.push(t_true(found == spawnable_paths.contains(relative),
            "catalog admission matches authored loadability for " + path));
    }
    report_verdict(checks, "Twin Spawn source context", "TWIN_SPAWN_SOURCE_CONTEXT")
}

fn sysml_registry_retired(id) {
    let inspection = query("InspectSysmlDocument", #{ doc_id: id });
    inspection != () && inspection.ok == false && inspection.status == "not_found"
        && inspection.error.contains("SysML document") && inspection.error.contains("is not open")
}

fn verify_sysml_retirement(ids) {
    if ids.is_empty() { throw "SysML retirement requires a document"; }
    let checks = [];
    for id in ids {
        checks.push(t_true(sysml_registry_retired(id), "SysML domain registry released its retired document"));
    }
    report_verdict(checks, "SysML registry retirement", "TWIN_SYSML_RETIREMENT")
}

// The active scripting identity is a stable source address and remains the
// same when that Twin is reopened under a new internal mount lease.
fn verify_twin_source_scope(previous_identity) {
    let source_identity = twin_source_identity();
    let current = query("AnalyzeSysml", #{path: "twin://" + source_identity, tables: []});
    let checks = [t_true(source_identity != "" && current != () && current.state == "ready" && current.ok == true,
        "the active stable source identity resolves its SysML source set")];
    if previous_identity != "" && previous_identity == source_identity {
        checks.push(t_true(true,
            "reopening the same Twin preserves its stable source identity"));
    } else if previous_identity != "" {
        let rejected = query("AnalyzeSysml", #{path: "twin://" + previous_identity, tables: []});
        checks.push(t_true(rejected.ok == false && rejected.status == "rejected"
            && rejected.error != () && rejected.analysis == (),
            "a closed Twin's stable source identity is no longer admitted"));
    }
    report_verdict(checks, "Twin scripting source scope", "TWIN_SCRIPT_SOURCE_SCOPE")
}

fn verify_modelica_retirement(ids) {
    if ids.is_empty() { throw "Modelica retirement requires a document"; }
    let checks = [];
    for id in ids {
        let result = query("ListCompileCandidates", #{ doc_id: id });
        checks.push(t_true(result.ok == false && result.status == "not_found"
            && result.error.contains("doc_id " + id.to_string() + " not in registry"),
            "closed Modelica document is absent from the Models registry"));
    }
    report_verdict(checks, "Twin Models registry retirement", "TWIN_MODELICA_RETIREMENT")
}

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ListOpenDocuments", "InspectSysmlDocument", "AnalyzeSysml", "GetExperimentResult",
                     "ListCompileCandidates", "ListTelemetryChannels", "ListTwin",
                     "QueryTelemetryHistory", "ReadExposures", "SnapshotVariables"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.done = false;
    this.checks = [];
    this.sysml = ();
    cmd("NewDocument", #{ kind: "sysml" });
    let created = modelica_editor::new_scratch(
        "model RetirementProbe Real x; equation x = 1; end RetirementProbe;",
        "RetirementProbe");
    if created == () || created.ok != true || created.doc_id == () {
        throw "Modelica scratch creation did not return its document identity";
    }
    this.doc = created.doc_id;
}

fn ready_to_close(me) {
    if !document_present(this.doc) { return false; }
    for doc in query("ListOpenDocuments").open_documents {
        if doc.kind == "sysml" { this.sysml = doc.doc_id; }
    }
    this.sysml != ()
}

fn close_probe(me) {
    this.checks.push(t_true(document_present(this.doc), "scratch document opened"));
    cmd("CloseDocument", #{ doc_id: this.doc });
    cmd("CloseDocument", #{ doc_id: this.sysml });
}

fn probe_retired(me) { !document_present(this.doc) && !document_present(this.sysml) }

fn finish_probe(me) {
    this.checks.push(t_true(!document_present(this.doc),
        "generic CloseDocument retires the headless Modelica document"));
    // Closing a retired ID must be harmless and cannot recreate its registry.
    cmd("CloseDocument", #{ doc_id: this.doc });
    cmd("CloseDocument", #{ doc_id: this.sysml });
    this.checks.push(t_true(!document_present(this.sysml),
        "generic CloseDocument retires dirty SysML documents and repeated close is harmless"));
    this.checks.push(t_true(sysml_registry_retired(this.sysml), "closed SysML document is absent from its domain registry"));
    this.checks.push(t_true(!document_present(this.doc), "repeated close remains retired"));
    this.done = true;
    report_verdict(this.checks, "Twin document close", "TWIN_DOCUMENT_CLOSE");
}

fn timeout(me) {
    if this.done { return; }
    this.done = true;
    this.checks.push(t_true(false, "document lifecycle did not complete"));
    report_verdict(this.checks, "Twin document close", "TWIN_DOCUMENT_CLOSE");
}

fn task(me, ctx) {
    par_race([
        seq([wait_until(Fn("ready_to_close")), once(Fn("close_probe")),
             wait_until(Fn("probe_retired")), once(Fn("finish_probe"))]),
        seq([wait(10.0), once(Fn("timeout"))]),
    ])
}
