// @timing presentation
// Run on the mounted Crater Cup Twin through RunScenarioAsset.
const TEST_SCENE = "scenes/luncosim/crater_cup.usda";
const OXYGEN = "/World/ProductTank1/Insulation";
const SOLAR = "/World/SolarField/Wing0_3";
const SAMPLE = "/World/Sample1";
const SCOUT = "/World/Scout/RoofPanel";

fn simulation_dependencies(me, ctx) {
    #{entity_reads: [find_path(OXYGEN), find_path(SOLAR), find_path(SAMPLE), find_path(SCOUT)],
      entity_writes: [], modelica_entities: [],
      query_reads: ["GetReadiness", "InspectSignalGrid", "InspectWorkbench"], required_inputs: []}
}

fn aim_at(path) {
    this.point = viewport_position(find_path(path));
    if this.point == () { throw "Cannot project " + path; }
    input_pointer_move(this.point[0], this.point[1]);
}

fn click(me) {
    input_click("primary", this.point[0], this.point[1]);
}

// What the window shows: its workbench, plot grids and guidance. The
// window answers on a later update: () until every answer is in.
fn window_view() {
    if !("reading" in this) { this.reading = #{}; }
    for source in [["bench", "InspectWorkbench"], ["grids", "InspectSignalGrid"]] {
        if source[0] in this.reading { continue; }
        let answer = this.window_query(source[0], source[1], #{});
        if answer == () { continue; }
        if answer.ok == false { throw answer.error; }
        this.reading[source[0]] = answer;
    }
    if !("guidance" in this.reading) {
        let answer = this.window_command("guidance", "InspectGuidedHud", #{});
        if answer != () {
            if !answer.ok { throw answer.error; }
            this.reading.guidance = answer.data;
        }
    }
    if this.reading.len() < 3 { return (); }
    let view = this.reading;
    this.remove("reading");
    view
}

// Checks the window once `holds` accepts what it shows, or after two seconds
// without that. Returns false until then.
fn check_window(holds, message) {
    let view = this.window_view();
    if view == () { return false; }
    if !("since" in this) { this.since = clock_snapshot().world_sim_s; }
    let shown = holds.call(view);
    if !shown && clock_snapshot().world_sim_s - this.since < 2.0 { return false; }
    this.remove("since");
    this.checks.push(t_true(shown, message));
    true
}

fn guided(view, text) {
    view.guidance.cards.len() > 0 && view.guidance.cards[0].hint.contains(text)
}

fn plots_rendered(view) {
    view.bench.rendered_panels.some(|panel| panel.id == "signal_grid")
}

fn shows_plots(view, title, count) {
    plots_rendered(view) && view.grids.grids.some(|grid|
        grid.grid == 1 && grid.title == title && grid.plots.len() == count
        && grid.time_span_s != () && grid.time_span_s[1] > grid.time_span_s[0])
}

// The dashboard card, whose buttons control the plots, stays beside them.
fn dashboard_shown(view) {
    view.guidance.cards.some(|card| card.visible && card.actions.some(|action| action.id == "cup.graph"))
}

// Turn the plan view to an object, as a user pans to it before a click.
fn look_at(path) {
    let moved = cmd("SetPivotCamera", #{pivot: world_pos(find_path(path)), duration_s: 0.0});
    if cmd_refused(moved) { throw "The view cannot turn to " + path + ": " + moved; }
}

fn task(me, ctx) {
    seq([
        wait_until(|m| query("GetReadiness", #{}).ready
            && current_camera_name() == "/World/Avatar"
            && viewport_position(find_path(OXYGEN)) != ()),
        once(|m| { this.checks = []; }),
        wait_until(|m| { let view = this.window_view(); view != () && view.guidance.cards.len() > 0 }),
        wait_until(|m| this.check_window(|view| shows_plots(view, "overview", 2),
            "live plant plots appear before any click")),
        wait_until(|m| this.check_window(|view| dashboard_shown(view),
            "the dashboard stays on screen beside the live plots")),
        once(|m| this.aim_at(OXYGEN)),
        wait(0.25), once(Fn("click")),
        wait_until(|m| this.check_window(|view| shows_plots(view, "Oxygen receiver", 3),
            "one receiver click renders three live gas traces")),
        once(|m| look_at(SOLAR)), wait(0.6),
        wait_until(|m| viewport_position(find_path(SOLAR)) != ()),
        once(|m| this.aim_at(SOLAR)),
        wait(0.25), once(Fn("click")),
        wait_until(|m| this.check_window(|view| shows_plots(view, "Photovoltaic field", 2),
            "clicking the array switches to its live power and temperature")),
        once(|m| look_at(SAMPLE)), wait(0.6),
        wait_until(|m| viewport_position(find_path(SAMPLE)) != ()),
        once(|m| this.aim_at(SAMPLE)),
        wait(0.25), once(Fn("click")),
        wait_until(|m| this.check_window(|view| guided(view, "Push the sample") && !plots_rendered(view),
            "an information-only object replaces the readout and hides the plots")),
        once(|m| look_at(SCOUT)), wait(0.6),
        wait_until(|m| viewport_position(find_path(SCOUT)) != ()),
        once(|m| this.aim_at(SCOUT)),
        wait(0.25),
        repeat(2, seq([once(|m| input_pointer_press("primary", this.point[0], this.point[1])), wait(0.05),
                       once(|m| input_pointer_release("primary", this.point[0], this.point[1])), wait(0.05)])),
        wait_until(|m| this.check_window(|view| current_camera_name().ends_with("/MastCam")
            && shows_plots(view, "scout", 2), "a double click on Scout opens its mounted camera and live plots")),
        once(|m| report_verdict(this.checks, "CRATER CUP PLOTS", "CRATER_CUP_PLOTS"))
    ])
}
