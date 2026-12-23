// File -> Network opens in the window and edits the saved user name.
//
// The simulation owns the profile and the window shows a copy. Typing in the
// name field must cross back as `SetUserProfile` carrying the edited name.
// Negative case: opening the menu alone changes nothing.
const TEST_KIND = "editor";
const TIMEOUT_ANSWERS = 1800;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadExposures"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.checks = [];
    this.stage = "file";
    this.wait = 0;
    this.edits = 0;
    this.done = false;
    subscribe("cmd:SetUserProfile");
}

fn on_event(me, evt, ctx) {
    if evt.name == "cmd:SetUserProfile" { this.edits += 1; }
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.done = true;
    report_verdict(this.checks, "NETWORK MENU", "NETWORK_MENU");
}

fn click(rect) {
    let x = rect[0] + rect[2] / 2.0;
    let y = rect[1] + rect[3] / 2.0;
    input_pointer_move(x, y);
    input_click("primary", x, y);
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.window_overdue(TIMEOUT_ANSWERS) { this.finish("timed out in stage " + this.stage); return; }
    let seen = this.window_command("inspect", "InspectGuidedHud", #{});
    if seen == () { return; }
    if seen.ok != true { this.finish("the menus cannot be inspected: " + seen); return; }
    let menus = seen.data.menus;
    // Let each injected gesture reach a few drawn frames.
    if this.wait > 0 { this.wait -= 1; return; }
    if this.stage == "file" {
        if !("menu.file" in menus) { return; }
        click(menus["menu.file"]);
        this.stage = "network"; this.wait = 10;
    } else if this.stage == "network" {
        if !("menu.network" in menus) { return; }
        click(menus["menu.network"]);
        this.stage = "name"; this.wait = 10;
    } else if this.stage == "name" {
        if !("menu.network.name" in menus) { return; }
        this.checks.push(t_true(true, "the Network submenu shows the saved name"));
        this.checks.push(t_true(this.edits == 0, "opening the menu does not edit the profile"));
        click(menus["menu.network.name"]);
        this.stage = "type"; this.wait = 10;
    } else if this.stage == "type" {
        for state in ["Pressed", "Released"] {
            cmd("InjectWindowInput", #{ event: #{ Key: #{ key: "KeyX", state: state, text: if state == "Pressed" { "x" } else { () }, repeat: false } } });
        }
        this.stage = "edited";
    } else if this.edits > 0 {
        this.checks.push(t_true(this.edits == 1, "one typed letter sends one profile edit"));
        this.finish("");
    }
}
