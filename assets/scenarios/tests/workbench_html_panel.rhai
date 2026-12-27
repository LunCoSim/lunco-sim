// Dock panels declared as HTML, as one windowed editor scene test.
//
// The Twin around this scene declares two panels in its runtime UI manifest and
// a perspective that docks `field-notes` in one slot with the compiled Entities
// panel. The test requires the panel in the dock before it has data, its HTML
// inside the measured tab body once a value is published, a pressed button that
// emits its semantic action, and one body at a time as the tabs of the shared
// slot are switched. `field-log` is named by no perspective, so it must stay
// closed until it is focused by id. Last, every panel that a tutorial step
// focuses must be drawn where its spotlight points: `FocusPanel` accepts an
// unknown id, so a lesson with a retired panel would only log a warning.
// Screenshots are saved under
// target/scene-tests/. The steps are the task nodes of `prelude/ui_test.rhai`.
const TEST_KIND = "editor";

// Window answers a wait may take, and those after which a view is settled.
const PATIENCE = 1800;
const SETTLE = 30;
const NOTES = "field-notes";
const LOG = "field-log";
const ENTITIES = "entity_list";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["InspectWorkbench"], required_inputs: [] }
}

fn with_id(items, id) {
    for item in items { if item.id == id { return item; } }
    ()
}

fn on_event(me, evt, ctx) {
    if evt.name == "runtime.ui.action" && evt.value.action == "field.mark" { this.actions.push(evt.value.action); }
}

// The panels the lessons under `assets/tutorials` focus.
fn tutorial_panels() {
    ["command_deck", ENTITIES, "lunco.workbench.twin_browser", "sandbox_inspector", "spawn_palette", "telemetry_browser",
     "rhai_editor", "rhai_repl", "sysml_requirements", "sysml_requirement_details", "modelica_welcome", "modelica_component_palette",
     "modelica_diagram_inspector", "modelica_inspector", "modelica_experiments", "modelica_journal", "modelica_console",
     "modelica_diagnostics"]
}

// Focus the panel and require a tab body large enough to point at.
fn is_pointed_at(id) {
    seq([
        ui_do("FocusPanel", #{ id: id }),
        ui_see_docked(id, "the spotlight finds " + id, |view, bench| {
            let body = with_id(bench.rendered_panels, id);
            body != () && body.width > 100.0 && body.height > 40.0
        }),
    ])
}

fn task(me, ctx) {
    seq([
        once(|m| { this.actions = []; this.ui_patience = PATIENCE; }),
        ui_step("the declared panel is a capability", [
            ui_see_docked(NOTES, "the declared panel is a workbench capability with its authored title", |view, bench| {
                let notes = with_id(bench.panels, NOTES);
                !bench.preparing && with_id(bench.perspectives, "twin/field") != () && notes != () && notes.title == "Field notes"
            }),
        ]),
        ui_step("it docks before it has data", [
            ui_do("ActivatePerspective", #{ id: "twin/field" }),
            ui_do("FocusPanel", #{ id: NOTES }),
            ui_see_docked(NOTES, "its tab body is drawn", |view, bench| with_id(bench.rendered_panels, NOTES) != ()),
            ui_pause(SETTLE),
            ui_see_docked(NOTES, "HTML and egui panels share the authored layout, and no HTML is drawn before the panel has data",
                |view, bench| bench.docked_panels.contains(NOTES) && bench.docked_panels.contains(ENTITIES) && ui_visible(view).is_empty()),
        ]),
        ui_step("a published value shows its HTML", [
            ui_do("SetRuntimeUiValues", #{ namespace: NOTES, values: #{ headline: #{ Text: "Plot 7 needs water" } } }),
            ui_see(NOTES, "the headline shows the value", |view| ui_text(view, "field-headline") == "Plot 7 needs water"),
            ui_pause(SETTLE),
            ui_see_docked(NOTES, "the HTML lies inside the tab body", |view, bench| {
                let body = with_id(bench.rendered_panels, NOTES);
                body != () && ui_shown(view, "field-headline") && ui_shown(view, "field-mark")
                    && ui_inside(ui_node(view, "field-headline").rect, body) && ui_inside(ui_node(view, "field-mark").rect, body)
            }),
            ui_shot("target/scene-tests/workbench_html_panel.png"),
        ]),
        ui_step("a press emits the action", [
            ui_press(NOTES, "field-mark"),
            ui_see(NOTES, "the action arrives", |view| !this.actions.is_empty()),
            ui_pause(SETTLE),
            ui_see(NOTES, "the press emits the semantic action once", |view| this.actions == ["field.mark"]),
        ]),
        ui_step("one body shows at a time", [
            ui_do("FocusPanel", #{ id: ENTITIES }),
            ui_see_docked(NOTES, "the HTML leaves the screen with its tab and stays docked", |view, bench|
                ui_visible(view).is_empty() && with_id(bench.rendered_panels, ENTITIES) != ()
                    && with_id(bench.rendered_panels, NOTES) == () && bench.docked_panels.contains(NOTES)),
            ui_do("FocusPanel", #{ id: NOTES }),
            ui_see_docked(NOTES, "the tab returns with its published value", |view, bench|
                ui_text(view, "field-headline") == "Plot 7 needs water" && with_id(bench.rendered_panels, NOTES) != ()
                    && with_id(bench.rendered_panels, ENTITIES) == ()),
        ]),
        ui_step("a panel no perspective places opens by id", [
            ui_do("SetRuntimeUiValues", #{ namespace: LOG, values: #{ entry: #{ Text: "Pump started" } } }),
            ui_pause(SETTLE),
            ui_see_docked(LOG, "it stays closed although it has data", |view, bench|
                ui_visible(view).is_empty() && !bench.docked_panels.contains(LOG)),
            ui_do("FocusPanel", #{ id: LOG }),
            ui_see(LOG, "its entry shows", |view| ui_text(view, "field-entry") == "Pump started"),
            ui_pause(SETTLE),
            ui_see_docked(LOG, "focusing a closed panel by id opens it inside its tab body", |view, bench| {
                let body = with_id(bench.rendered_panels, LOG);
                body != () && ui_shown(view, "field-entry") && ui_inside(ui_node(view, "field-entry").rect, body)
            }),
            ui_shot("target/scene-tests/workbench_html_panel_log.png"),
        ]),
        ui_step("a lesson finds its panels", tutorial_panels().map(|id| is_pointed_at(id)) + [
            ui_do("FocusPanel", #{ id: "no_such_panel" }),
            ui_pause(SETTLE),
            ui_see_docked("no_such_panel", "an unknown panel has no place to point at", |view, bench|
                with_id(bench.rendered_panels, "no_such_panel") == ()),
        ]),
        ui_finish("WORKBENCH HTML PANEL", "WORKBENCH_HTML_PANEL"),
    ])
}
