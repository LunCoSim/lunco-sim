// Negative case of `workbench_html_panel`: the Twin declares an HTML panel
// under the id of the compiled viewport panel. Its manifest must be refused with a
// presentation fault that names the id, and the compiled panel must keep its
// place.
const TEST_KIND = "editor";
const TIMEOUT_ANSWERS = 1200;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness", "InspectWorkbench"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.waited = 0;
    this.done = false;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    let bench = this.window_query("bench", "InspectWorkbench", #{});
    if bench == () { return; }
    this.waited += 1;
    let fault = query("GetReadiness").presentation_fault;
    if (fault == () || bench.preparing) && this.waited < TIMEOUT_ANSWERS { return; }
    this.done = true;
    let taken = bench.panels.filter(|panel| panel.id == "workbench::viewport");
    report_verdict([
        t_true(fault != () && fault.kind == "runtime-ui-manifest-invalid" && fault.detail.contains("`workbench::viewport`"),
            "the taken id is refused by name: " + fault),
        t_true(taken.len() == 1 && taken[0].title != "My viewport", "the compiled panel keeps its id: " + taken),
        t_true(!bench.preparing, "a refused manifest does not hold the workbench"),
    ], "WORKBENCH HTML PANEL INVALID", "WORKBENCH_HTML_PANEL_INVALID");
}
