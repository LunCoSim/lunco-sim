// A Twin scenario shows recorded signals on its guided HUD card.
//
// The Twin drops a rigid-body probe. The scenario puts a chart of the probe's
// height with a threshold line and a gauge of the same signal on one card, with
// no surface of its own and no code outside the Twin. Both must follow the fall
// in metres. Negative cases: a gauge without limits is refused and the card
// keeps its signals; a signal the probe does not record shows the reason on its
// card and raises `guided-hud-signal-missing`, while the recorded signals raise
// nothing. Clearing the cards removes them and the finding.
const TEST_KIND = "editor";
const TIMEOUT_ANSWERS = 1800;
const PROBE = "/GuidedHudSignals/Probe";
const LANDING = 5.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetDiagnostics"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.checks = [];
    this.stage = "refuse";
    this.first = ();
    this.last = ();
    this.done = false;
    hint("probe", "Watch the probe fall");
    guided_hud_signals("probe", [
        #{ kind: "chart", prim: PROBE, signal: "position.y", label: "Height",
           window_s: 20.0, threshold: LANDING, threshold_label: "Landing" },
        #{ kind: "gauge", prim: PROBE, signal: "position.y", label: "Height left",
           min: 0.0, max: 80.0, threshold: LANDING },
    ]);
    guided_hud_signals("lost", [
        #{ kind: "chart", prim: PROBE, signal: "no.such.signal", label: "Lost" },
    ]);
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.done = true;
    report_verdict(this.checks, "GUIDED HUD SIGNALS", "GUIDED_HUD_SIGNALS");
}

fn card(cards, hud) {
    for card in cards {
        if card.hud == hud { return card; }
    }
    ()
}

fn findings() {
    query("GetDiagnostics", #{ scope: "runtime" }).diagnostics
        .filter(|finding| finding.source == "guided-hud")
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.window_overdue(TIMEOUT_ANSWERS) {
        this.finish("timed out in stage " + this.stage + ": " + this.last);
        return;
    }
    if this.stage == "refuse" {
        let refused = this.window_command("refuse", "SetGuidedHudSignals",
            #{ hud: "probe", signals: [#{ kind: "gauge", prim: PROBE, signal: "position.y", label: "Bare" }] });
        if refused == () { return; }
        this.checks.push(t_true(refused.ok != true && refused.error.contains("min and max"),
            "a gauge without limits is refused: " + refused));
        this.stage = "show";
        return;
    }
    let seen = this.window_command("inspect", "InspectGuidedHud", #{});
    if seen == () { return; }
    if seen.ok != true { this.finish("the HUD cannot be inspected: " + seen); return; }
    let probe = card(seen.data.cards, "probe");
    let lost = card(seen.data.cards, "lost");
    this.last = seen.data.cards;
    if this.stage == "clear" {
        if probe != () && probe.signals.len() > 0 { return; }
        if findings().len() > 0 { return; }
        this.checks.push(t_true(probe != () && probe.hint == "Watch the probe fall",
            "clearing the signals keeps the hint: " + probe));
        this.checks.push(t_true(lost == () || !lost.available, "a card without content is not shown: " + lost));
        this.finish("");
        return;
    }
    if probe == () || lost == () || probe.signals.len() != 2 { return; }
    let chart = probe.signals[0];
    let gauge = probe.signals[1];
    if chart.value == () || gauge.value == () || lost.signals[0].missing == () { return; }
    if this.first == () { this.first = chart; return; }
    // The fall must be seen, not only one sample.
    if this.first.value - chart.value < 2.0 { return; }
    this.checks.push(t_true(chart.unit == "m" && gauge.unit == "m", "the values have their unit: " + chart.unit));
    // A full window keeps its number of points, so the time tells that it follows.
    this.checks.push(t_true(chart.points > 1 && chart.time[1] > this.first.time[1],
        "the chart follows the fall: " + this.first.time + " to " + chart.time));
    this.checks.push(t_true(chart.range[0] < LANDING && chart.range[1] > this.first.value,
        "the threshold and the fall are inside the chart: " + chart.range));
    this.checks.push(t_true((chart.time[1] - chart.time[0] - 20.0).abs() < 1e-6, "the chart shows its window: " + chart.time));
    this.checks.push(t_true(gauge.range == [0.0, 80.0] && (gauge.value - chart.value).abs() < 1e-9,
        "the gauge shows the same height between its limits: " + gauge));
    let found = findings();
    this.checks.push(t_true(found.len() == 1 && found[0].code == "guided-hud-signal-missing"
        && found[0].message.contains("no.such.signal"), "only the unrecorded signal is reported: " + found));
    clear_guided_hud_signals("probe");
    clear_guided_hud_signals("lost");
    this.stage = "clear";
}
