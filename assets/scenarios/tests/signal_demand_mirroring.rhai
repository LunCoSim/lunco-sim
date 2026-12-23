// @timing presentation
// TEST-ONLY. Run in a rendered production session against
// scenes/tests/modelica_initialization_network.usda, which shows no plots of
// its own, so every demand comes from this test.
// The window mirrors only the signal histories it shows: a graph HUD plot
// demands its signal, the simulation backfills the whole history and then
// follows it, and a closed plot releases the demand. A hidden plot releases it
// too, but keeps the curve it had, so showing it again never starts empty.
fn on_start(me, ctx) {
    this.failures = [];
    this.receipt_id = ();
    this.receipt = ();
}
fn demanded() { query("PresentationWorldStatus", #{}).signals_demanded.to_float() }
fn sampled_channel() {
    for channel in query("ListTelemetryChannels", #{name: "x"}).channels {
        if channel.active && channel.source != () && channel.samples.to_float() > 2.0 { return channel; }
    }
    throw "signal demand gate requires an active sampled Modelica channel x";
}
fn show(me) {
    this.baseline = demanded();
    this.failures += [t_true(this.baseline == 0.0,
        "no signal is demanded while no plot shows one, so no samples cross")];
    this.channel = sampled_channel();
    this.failures += [t_true(cmd("SetGraphHud", #{visible: true, signals: [
        #{target_gid: this.channel.source, signal: this.channel.name, caption: "demand"}]}).ok,
        "a graph HUD plots one simulation signal")];
}
fn shown(me) { demanded() > this.baseline }
fn request_hud(me) {
    if this.receipt_id == () { this.receipt_id = request_query("InspectGraphHud", #{}); }
}
fn hud_ready(me) {
    let answer = query_answer(this.receipt_id);
    if answer.status == "pending" { return false; }
    this.receipt = if answer.ok == true { answer.data } else { #{error: answer} };
    this.receipt_id = ();
    true
}
fn check_shown(me) {
    let huds = if this.receipt.huds == () { [] } else { this.receipt.huds };
    let samples = if huds.len() == 1 && huds[0].signals.len() == 1 { huds[0].signals[0].samples } else { () };
    this.failures += [
        t_true(demanded() == this.baseline + 1.0, "the shown signal is the one new demand"),
        t_true(samples != () && samples.to_float() > 2.0,
            "the window plot holds the simulation history sent on demand"),
    ];
    this.hud = if huds.len() == 1 { huds[0].hud } else { () };
    this.held = samples;
}
fn held_samples() {
    let huds = if this.receipt.huds == () { [] } else { this.receipt.huds };
    if huds.len() == 1 && huds[0].signals.len() == 1 { huds[0].signals[0].samples } else { () }
}
fn conceal(me) { cmd("SetGraphHud", #{hud: this.hud, visible: false}); }
fn check_concealed(me) {
    let samples = this.held_samples();
    this.failures += [t_true(samples != () && this.held != () && samples.to_float() >= this.held.to_float(),
        "a hidden plot keeps its curve after its demand is released: " + samples + " of " + this.held)];
}
fn reveal(me) { cmd("SetGraphHud", #{hud: this.hud, visible: true}); }
fn check_revealed(me) {
    let samples = this.held_samples();
    this.failures += [t_true(samples != () && this.held != () && samples.to_float() >= this.held.to_float(),
        "a plot shown again has its whole history: " + samples + " of " + this.held)];
}
fn hide(me) {
    this.failures += [t_true(this.hud != () && cmd("RemoveGraphHud", #{hud: this.hud}).ok,
        "the graph HUD closes")];
}
fn released(me) { demanded() == this.baseline }
fn finished(me) {
    this.failures += [t_true(demanded() == this.baseline,
        "a signal no longer shown is released and its samples stop crossing")];
    report_verdict(this.failures, "SIGNAL DEMAND MIRRORING", "SIGNAL_DEMAND_MIRRORING");
}
fn task(me, ctx) {
    seq([
        wait_until(|m| !clock_snapshot().barrier_held), wait(1.0),
        once(Fn("show")), wait_until(Fn("shown")), wait(0.5),
        once(Fn("request_hud")), wait_until(Fn("hud_ready")), once(Fn("check_shown")),
        once(Fn("conceal")), wait_until(Fn("released")),
        once(Fn("request_hud")), wait_until(Fn("hud_ready")), once(Fn("check_concealed")),
        once(Fn("reveal")), wait_until(Fn("shown")), wait(0.5),
        once(Fn("request_hud")), wait_until(Fn("hud_ready")), once(Fn("check_revealed")),
        once(Fn("hide")), wait_until(Fn("released")), once(Fn("finished"))
    ])
}
