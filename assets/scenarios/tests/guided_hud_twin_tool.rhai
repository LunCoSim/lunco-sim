// A Twin scenario publishes HUD cards to the window, which runs apart from it.
//
// The card keeps the publishing Twin and script. Only a publisher of this Twin
// may bind buttons to a tool the Twin owns, so the bind succeeds only when the
// Twin crossed with the command. Negative case: buttons for a callback the tool
// does not define are refused and leave no card.
const TEST_KIND = "editor";
const TIMEOUT_ANSWERS = 1800;
const TOOL = "hud_twin_probe";
const ACTIONS = [#{ id: "probe", label: "Probe", enabled: true }];

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ListToolLibraries", "ReadExposures"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.checks = [];
    this.stage = "library";
    this.done = false;
    hint("Unnamed card");
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.done = true;
    report_verdict(this.checks, "GUIDED HUD TWIN TOOL", "GUIDED_HUD_TWIN_TOOL");
}

fn card(cards, kind, hud) {
    for card in cards {
        if card.kind == kind && card.hud == hud { return card; }
    }
    ()
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.window_overdue(TIMEOUT_ANSWERS) { this.finish("timed out in stage " + this.stage); return; }
    // A Twin's tool libraries load beside its scene.
    if this.stage == "library" {
        for tool in query("ListToolLibraries", #{}).libraries {
            if tool.name == TOOL && tool.scope.starts_with("twin:") { this.stage = "bind"; }
        }
        return;
    }
    if this.stage == "bind" {
        let bound = this.window_command("bind", "SetGuidedHudActions",
            #{ hud: "twin-probe", tool: TOOL, hook: "on_action", actions: ACTIONS });
        if bound == () { return; }
        this.checks.push(t_true(bound.ok == true, "a Twin scenario binds its own Twin's tool: " + bound));
        this.stage = "missing";
        return;
    }
    if this.stage == "missing" {
        let refused = this.window_command("missing", "SetGuidedHudActions",
            #{ hud: "missing-probe", tool: TOOL, hook: "no_such_hook", actions: ACTIONS });
        if refused == () { return; }
        this.checks.push(t_true(refused.ok != true && refused.error.contains("no_such_hook"),
            "a callback the tool does not define is refused: " + refused));
        this.stage = "inspect";
        return;
    }
    let seen = this.window_command("inspect", "InspectGuidedHud", #{});
    if seen == () { return; }
    if seen.ok != true { this.finish("the HUD cannot be inspected: " + seen); return; }
    let cards = seen.data.cards;
    let named = card(cards, "scene", "twin-probe");
    this.checks.push(t_true(named != () && named.actions.len() == 1 && named.actions[0].id == "probe",
        "the named card shows its buttons: " + named));
    let own = card(cards, "script", ());
    this.checks.push(t_true(own != () && own.hint == "Unnamed card" && own.author.to_string() == me.to_string(),
        "the unnamed card belongs to this script: " + own));
    this.checks.push(t_true(card(cards, "scene", "missing-probe") == (), "the refused publication leaves no card"));
    this.finish("");
}
