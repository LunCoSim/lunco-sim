// Negative case of `workbench_html_panel`: the Twin declares an HTML panel
// under the id of the compiled Ports panel. Its manifest must be refused with a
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
    let ports = bench.panels.filter(|panel| panel.id == "port_inspector");
    report_verdict([
        t_true(fault != () && fault.kind == "runtime-ui-manifest-invalid" && fault.detail.contains("`port_inspector`"),
            "the taken id is refused by name: " + fault),
        t_true(ports.len() == 1 && ports[0].title != "My ports", "the compiled panel keeps its id: " + ports),
        t_true(!bench.preparing, "a refused manifest does not hold the workbench"),
    ], "WORKBENCH HTML PANEL INVALID", "WORKBENCH_HTML_PANEL_INVALID");
}
