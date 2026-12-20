// TEST-ONLY: selected-part agent policy over the production Editor owners.
const TEST_KIND = "editor";
const PART = "/SelectionAiWorkflow/Part";
const OTHER = "/SelectionAiWorkflow/Other";
const ORIGINAL_PREVIEW = 12201;
const FORK_PREVIEW = 12202;

fn has_operation(operations, name) {
    for operation in operations {
        if operation.operation == name { return true; }
    }
    false
}

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ListOpenDocuments", "QueryUsdPrim", "InspectUsdDocument", "InspectUsdEditSession", "InspectUsdViewport", "ReadExposures", "InspectUsdSelection", "InspectUsdInspectionPresets", "ResolveUsdTarget"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.phase = 0;
    this.beats = 0;
    this.done = false;
    this.original = ();
    this.fork = ();
    this.initial_ids = [];
    this.checks = [];
    this.inspection_preset = "selection-workflow";
    this.preset_checked = false;
    this.preset_saved = false;
    this.preset_applied = false;
    this.view = ();
}

// Answers of several window queries, collected until all have arrived.
fn gather(key, requests) {
    if !("gathered" in this) { this.gathered = #{}; }
    if !(key in this.gathered) { this.gathered[key] = #{}; }
    for name in requests.keys() {
        if name in this.gathered[key] { continue; }
        let request = requests[name];
        let answer = this.window_query(key + "." + name, request[0], request[1]);
        if answer != () { this.gathered[key][name] = answer; }
    }
    if this.gathered[key].len() < requests.len() { return (); }
    let answers = this.gathered[key];
    this.gathered.remove(key);
    answers
}

// The window applies a command on a later update; its result settles then.
fn settled(id) { command_result(id).status != "pending" }

fn ready(viewport, preview, doc) {
    let generation = assembly_edit::describe(doc).generation;
    for p in viewport.previews {
        if p.preview.to_string() == preview.to_string()
            && p.doc_id == doc && p.projection_ready
            && p.projected_generation == generation { return true; }
    }
    false
}

fn has_preset(presets, name) {
    for preset in presets {
        if preset.name == name { return true; }
    }
    false
}

fn shows_preset(viewport, view_id) {
    for preview in viewport.previews {
        for view in preview.views {
            if view.view.to_string() == view_id.to_string() {
                return view.active_preset == this.inspection_preset;
            }
        }
    }
    false
}

fn selection_doc(selection) {
    selection.doc_id
}

fn primary_view(viewport, preview, doc) {
    for p in viewport.previews {
        if p.preview.to_string() == preview.to_string()
            && p.doc_id == doc && p.views != () && p.views.len() > 0 {
            return p.views[0].view;
        }
    }
    ()
}

fn correction(context, generation) {
    assembly_edit::propose(selection_doc(context), "Assembly", "Raise selected test part",
        [#{ SetTranslate: #{ edit_target: context.edit_target,
            path: context.primary.path, value: [0.0, 1.0, 0.0] } }], generation)
}

// The gate runs physics at 64x, so the bound counts window answers, not
// simulation time.
fn overdue(limit) {
    if this.window_query("beat", "ReadExposures", #{ surface: "engine-health" }) != () {
        this.beats += 1;
    }
    this.beats > limit
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.overdue(1800) {
        this.checks.push(t_true(false, "selection workflow timeout phase " + this.phase));
        this.done = true;
        report_verdict(this.checks, "SELECTION AI WORKFLOW", "SELECTION_AI_WORKFLOW");
        return;
    }
    let viewport = this.window_query("viewport", "InspectUsdViewport", #{});
    if viewport == () { return; }
    if viewport.ok == false { throw "InspectUsdViewport failed: " + viewport.error; }
    if this.phase == 0 {
        let docs = query("ListOpenDocuments");
        for record in docs.open_documents {
            this.initial_ids.push(record.doc_id);
            if record.kind == "usd" {
                let inspected = assembly_edit::inspect(record.doc_id, PART);
                if inspected.prim != () && inspected.prim.exists { this.original = record.doc_id; }
            }
        }
        if this.original == () { return; }
        assembly_edit::fork_document(this.original, "Selection workflow disposable fork");
        this.phase = 1;
        return;
    }
    if this.phase == 1 {
        for record in query("ListOpenDocuments").open_documents {
            if record.kind == "usd" && !this.initial_ids.contains(record.doc_id) {
                this.fork = record.doc_id;
            }
        }
        if this.fork == () { return; }
        assembly_ui::open_session(ORIGINAL_PREVIEW, this.original, "@root@");
        assembly_ui::open_session(FORK_PREVIEW, this.fork, "@root@");
        this.phase = 2;
        return;
    }
    if this.phase == 2 {
        if !ready(viewport, ORIGINAL_PREVIEW, this.original) || !ready(viewport, FORK_PREVIEW, this.fork) { return; }
        this.view = primary_view(viewport, FORK_PREVIEW, this.fork);
        if this.view == () { return; }
        this.original_generation = assembly_edit::describe(this.original).generation;
        this.fork_generation = assembly_edit::describe(this.fork).generation;
        let empty = this.window_query("selection2", "InspectUsdSelection", #{});
        if empty == () { return; }
        // The preset commands have no result; the presets query reports them.
        if !this.preset_saved {
            assembly_edit::save_inspection_preset(this.view, this.inspection_preset);
            this.preset_saved = true;
        }
        let stored = this.window_query("saved_presets", "InspectUsdInspectionPresets", #{});
        if stored == () || stored.presets == ()
            || !has_preset(stored.presets, this.inspection_preset) { return; }
        this.checks.push(t_true(true,
            "inspection camera preset save is admitted through the typed view owner"));
        this.checks.push(t_true(empty.selection_state == "no_selection"
            && empty.requires_single_target, "no selection cannot imply a target"));
        let empty_authoring = assembly_builder::selected_authoring_context(empty);
        this.checks.push(t_true(!empty_authoring.ok,
            "selected authoring context rejects no selection"));
        assembly_ui::select_prim(FORK_PREVIEW, PART, false, false);
        this.phase = 3;
        return;
    }
    if this.phase == 3 {
        let answers = this.gather("phase3", #{
            selected: ["InspectUsdSelection", #{}],
            presets: ["InspectUsdInspectionPresets", #{}],
            hidden: ["InspectUsdSelection", #{ preview: ORIGINAL_PREVIEW }],
            fork: ["InspectUsdSelection", #{ preview: FORK_PREVIEW }],
        });
        if answers == () { return; }
        let selected = answers.selected;
        if selected.primary == () || selected.primary.path != PART { return; }
        this.context = selected;
        let presets = answers.presets;
        if presets.presets == () { return; }
        for preset in presets.presets {
            if preset.name == this.inspection_preset { this.preset_checked = true; }
        }
        if !this.preset_checked { return; }
        if !this.preset_applied {
            let applied = assembly_edit::apply_inspection_preset(this.view, this.inspection_preset);
            if applied.ok == false { throw "preset application rejected: " + applied.error; }
            this.preset_applied = true;
        }
        if !this.shows_preset(viewport, this.view) { return; }
        this.checks.push(t_true(true,
            "inspection camera preset applies to the addressed preview view"));
        this.checks.push(t_true(selection_doc(selected) == this.fork
            && selected.preview.to_string() == FORK_PREVIEW.to_string()
            && selected.selection_mode == "single" && !selected.requires_single_target,
            "selected part has exact fork and preview identity"));
        let hidden = answers.hidden;
        this.checks.push(t_true(selection_doc(hidden) == this.original
            && hidden.preview.to_string() == ORIGINAL_PREVIEW.to_string() && !hidden.focused
            && hidden.selection_state == "no_selection", "hidden same-name document stays isolated"));
        let selected_authoring = assembly_builder::selected_authoring_context(answers.fork);
        let selected_authoring_message = if selected_authoring.ok {
            "selected authoring context preserves exact identity and edit target"
        } else {
            "selected authoring context: " + selected_authoring.error
        };
        this.checks.push(t_true(selected_authoring.ok
                && selected_authoring.kind == "selected_authoring_context"
                && selected_authoring.path == PART
                && selected_authoring.selection_identity == selected.primary.identity
                && selected_authoring.edit_target == selected.edit_target,
            selected_authoring_message));
        this.checks.push(t_true(has_operation(
                selected.primary.supported_operations, "UpdateComponent"),
            "component selection advertises the generic recipe-driven update plan"));
        let component_context = component_editor::selected_update_context(answers.fork, ());
        let component_context_message = if component_context.ok {
            "selected component context preserves the exact Editor checkpoint"
        } else {
            "selected component context: " + component_context.error
        };
        this.checks.push(t_true(component_context.ok
                && component_context.kind == "component_update_context"
                && component_context.path == PART
                && component_context.generation == selected_authoring.generation,
            component_context_message));
        let selected_doc = selection_doc(selected);
        let proposal = correction(selected, assembly_edit::describe(selected_doc).generation);
        let review = assembly_edit::review_session(selected_doc);
        if proposal.ok == false || review.proposals.len() != 1 {
            this.checks.push(t_true(false, "correction proposal was not created"));
            this.done = true;
            report_verdict(this.checks, "SELECTION AI WORKFLOW", "SELECTION_AI_WORKFLOW");
            return;
        }
        this.proposal = review.proposals[0].id;
        assembly_ui::select_prim(12202, OTHER, false, false);
        this.phase = 4;
        return;
    }
    if this.phase == 4 {
        let current = this.window_query("selection4", "InspectUsdSelection", #{});
        if current == () || current.primary == () || current.primary.path != OTHER { return; }
        this.checks.push(t_true(current.primary.identity != this.context.primary.identity,
            "selection changed during planning is detectable"));
        this.checks.push(t_true(!has_operation(
                current.primary.supported_operations, "UpdateComponent"),
            "non-component selection does not advertise component regeneration"));
        // Agent policy: never silently retarget or commit after context changes.
        assembly_edit::review_proposal(this.proposal, #{ Reject: () });
        this.checks.push(t_true(assembly_edit::describe(this.fork).generation == this.fork_generation,
            "uncommitted proposal did not mutate either selected part"));
        assembly_ui::select_prim(12202, PART, true, false);
        this.phase = 5;
        return;
    }
    if this.phase == 5 {
        let multiple = this.window_query("selection5", "InspectUsdSelection", #{});
        if multiple == () || multiple.selected.len() != 2 { return; }
        this.checks.push(t_true(multiple.selection_mode == "multiple"
            && multiple.requires_single_target, "ambiguous singular request requires clarification"));
        assembly_ui::select_prim(12202, PART, false, false);
        this.phase = 6;
        return;
    }
    if this.phase == 6 {
        let current = this.window_query("selection6", "InspectUsdSelection", #{});
        if current == () || current.selected.len() != 1 || current.primary.path != PART { return; }
        let current_doc = selection_doc(current);
        let document = assembly_edit::describe(current_doc);
        let proposal = correction(current, document.generation);
        let session = assembly_edit::review_session(current_doc);
        if proposal.ok == false || session.proposals.len() != 1 {
            this.checks.push(t_true(false, "exact correction proposal is not reviewable"));
            this.done = true;
            report_verdict(this.checks, "SELECTION AI WORKFLOW", "SELECTION_AI_WORKFLOW");
            return;
        }
        this.checks.push(t_true(true, "proposal is reviewable before mutation"));
        assembly_edit::commit_proposal(session.proposals[0].id);
        this.phase = 7;
        return;
    }
    if this.phase == 7 {
        if !ready(viewport, 12202, this.fork) { return; }
        let retained = this.window_query("selection7", "InspectUsdSelection",
            #{ preview: FORK_PREVIEW });
        if retained == () { return; }
        this.checks.push(t_true(retained.selection_mode == "single"
            && retained.primary.path == PART && retained.primary.identity == this.context.primary.identity,
            "a committed edit preserves the selected preview path and document identity through projection"));
        let committed_generation = assembly_edit::describe(this.fork).generation;
        let changed = query("QueryUsdPrim", #{ doc_id: this.fork, path: PART });
        let untouched = query("QueryUsdPrim", #{ doc_id: this.original, path: PART });
        let diff = authoring_inspection::candidate_diff(
            this.original, this.fork, [PART, "/SelectionAiWorkflow/RemovedPart"]);
        this.checks.push(t_true(diff.paths.len() == 2 && diff.paths[0].changed
            && !diff.paths[1].changed, "candidate diff preserves changed and absent paths"));
        let invalid_diff = authoring_inspection::candidate_diff(this.original, this.fork, []);
        this.checks.push(t_true(invalid_diff.ok == false,
            "candidate diff rejects an unbounded path request"));
        let groups = authoring_inspection::group_diagnostics([#{
            domain: "usd", code: "missing_source", severity: "error",
            subject: PART, message: "test finding",
        }]);
        this.checks.push(t_true(groups.ok && groups.groups.len() == 1
            && groups.groups[0].owner == "Composition",
            "diagnostics group by owning domain and severity"));
        let snapshot = authoring_inspection::inspection_snapshot(
            this.fork, "/SelectionAiWorkflow", PART);
        let snapshot_message = if snapshot.ok == false {
            "inspection snapshot: " + snapshot.error
        } else if snapshot.path != PART {
            "inspection snapshot returned the wrong USD path"
        } else if snapshot.collision == () {
            "inspection snapshot omitted the collision surface"
        } else if snapshot.provenance == () {
            "inspection snapshot omitted the provenance surface"
        } else {
            "inspection snapshot combines composed geometry and provenance"
        };
        this.checks.push(t_true(snapshot.ok && snapshot.path == PART
            && snapshot.collision != () && snapshot.frames != ()
            && snapshot.materials != () && snapshot.provenance != (),
            snapshot_message));
        let inspection = authoring_inspection::inspection_mode(
            this.fork, "/SelectionAiWorkflow", PART, true);
        let inspection_off = authoring_inspection::inspection_mode(
            this.fork, "/SelectionAiWorkflow", PART, false);
        let navigation = authoring_inspection::navigate_diagnostic(
            12202, this.view, #{ subject: PART });
        this.inspection = inspection;
        this.inspection_off = inspection_off;
        this.navigation = navigation;
        this.committed_generation = committed_generation;
        this.phase = 71;
        return;
    }
    if this.phase == 71 {
        let inspection = this.inspection;
        let inspection_off = this.inspection_off;
        let navigation = this.navigation;
        if inspection.ok && (!this.settled(inspection.layers.id)
            || !this.settled(inspection_off.layers.id)) { return; }
        let framed = false;
        let navigated = this.window_query("selection71", "InspectUsdSelection",
            #{ preview: FORK_PREVIEW });
        if navigation.ok {
            // The window frames the authored subject, which now sits at y = 1.
            for preview in viewport.previews {
                for view in preview.views {
                    if view.view.to_string() == this.view.to_string()
                        && (view.target[1] - 1.0).abs() < 0.001 { framed = true; }
                }
            }
            if !framed || navigated == () { return; }
        }
        this.checks.push(t_true(inspection.ok && command_result(inspection.layers.id).ok
                && inspection_off.ok && command_result(inspection_off.layers.id).ok,
            "unified inspection mode controls reusable diagnostic layers"));
        this.checks.push(t_true(navigation.ok && framed && navigated.primary.path == PART
                && navigation.path == PART,
            "diagnostics navigate through canonical selection and preview framing"));
        let committed_generation = this.committed_generation;
        let changed = query("QueryUsdPrim", #{ doc_id: this.fork, path: PART });
        let untouched = query("QueryUsdPrim", #{ doc_id: this.original, path: PART });
        this.checks.push(t_true(changed.attrs["xformOp:translate"][1] == 1.0,
            "correction reached selected document projection"));
        this.checks.push(t_true(untouched.attrs["xformOp:translate"][1] == 0.0
            && assembly_edit::describe(this.original).generation == this.original_generation,
            "same-name part in other document is unchanged"));
        let stale = assembly_edit::batch(this.fork, "Reject stale correction",
            [#{ SetTranslate: #{ edit_target: "@root@", path: PART, value: [0.0, 9.0, 0.0] } }], this.fork_generation);
        this.checks.push(t_true(stale.ok == false && assembly_edit::describe(this.fork).generation == committed_generation,
            "stale generation fails without mutation"));
        cmd("UndoDocument", #{ doc_id: this.fork });
        this.phase = 8;
        return;
    }
    if this.phase == 8 {
        let generation = assembly_edit::describe(this.fork).generation;
        if !ready(viewport, 12202, this.fork) { return; }
        let restored = query("QueryUsdPrim", #{ doc_id: this.fork, path: PART });
        this.checks.push(t_true(restored.attrs["xformOp:translate"][1] == 0.0,
            "undo restores the selected part through the same projection"));
        this.pre_disable_generation = generation;
        let disabled = assembly_edit::active(this.fork, "@root@", PART, false, generation);
        this.checks.push(t_true(disabled.ok != false, "deactivate the selected part in its preview"));
        this.phase = 81;
        return;
    }
    if this.phase == 81 {
        let generation = assembly_edit::describe(this.fork).generation;
        if generation <= this.pre_disable_generation || !ready(viewport, FORK_PREVIEW, this.fork) { return; }
        let absent = this.window_query("selection81", "InspectUsdSelection",
            #{ preview: FORK_PREVIEW });
        if absent == () { return; }
        this.checks.push(t_true(absent.primary == () && absent.stale_selection_count > 0,
            "the removed projection reports its saved selection as stale"));
        this.pre_enable_generation = generation;
        let enabled = assembly_edit::active(this.fork, "@root@", PART, true, generation);
        this.checks.push(t_true(enabled.ok != false, "reactivate the selected part in its preview"));
        this.phase = 82;
        return;
    }
    if this.phase == 82 {
        let generation = assembly_edit::describe(this.fork).generation;
        if generation <= this.pre_enable_generation || !ready(viewport, FORK_PREVIEW, this.fork) { return; }
        let retained = this.window_query("selection82", "InspectUsdSelection",
            #{ preview: FORK_PREVIEW });
        if retained == () { return; }
        this.checks.push(t_true(retained.primary != ()
            && retained.primary.identity == this.context.primary.identity
            && retained.stale_selection_count == 0,
            "the new projected entity restores the original selected document and path"));
        let deleted = assembly_edit::delete_inspection_preset(this.inspection_preset);
        this.checks.push(t_true(deleted.ok != false,
            "inspection camera preset deletion is admitted through the typed settings owner"));
        assembly_edit::preview_close(12202);
        this.phase = 9;
        return;
    }
    if this.phase == 9 {
        let answers = this.gather("phase9", #{
            closed: ["InspectUsdSelection", #{ preview: 12202 }],
            presets: ["InspectUsdInspectionPresets", #{}],
        });
        if answers == () { return; }
        let closed = answers.closed;
        if closed.ok != false || answers.presets.presets == ()
            || has_preset(answers.presets.presets, this.inspection_preset) { return; }
        this.checks.push(t_true(closed.ok == false, "closed preview context is rejected"));
        let presets = answers.presets;
        let still_present = false;
        if presets.presets != () {
            for preset in presets.presets {
                if preset.name == this.inspection_preset { still_present = true; }
            }
        }
        this.checks.push(t_true(!still_present,
            "inspection camera preset deletion is reflected in persisted settings"));
        assembly_edit::close_document(this.fork);
        assembly_edit::preview_close(12201);
        this.done = true;
        report_verdict(this.checks, "SELECTION AI WORKFLOW", "SELECTION_AI_WORKFLOW");
    }
}
