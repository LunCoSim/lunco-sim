// Theme size tokens and rem, as one windowed editor scene test.
//
// The Twin around this scene ships one full-window board whose stylesheet
// uses no pixel size and no breakpoint: padding, gaps, radii and text sizes
// are theme tokens, and the cards are 12rem by 4rem. At 1280x720, 1920x1080
// and 2560x1440 the cards must keep the theme size (rem is the theme's body
// text size), wrap into as many columns as the board width holds, stay inside
// the window, and the title token must be larger than the body token. The
// board's title is a script-owned screen value, its only producer. Two bars
// size themselves with lengths that mix units (`calc()`, `min()`, `clamp()`)
// and must follow the board and window at every size. A
// screenshot of each size is saved under target/scene-tests/. The window World
// serves the surface, so every wait counts its answers, not simulation ticks.
const TEST_KIND = "editor";

const TIMEOUT_ANSWERS = 1800;
const SURFACE = "sizes-board";
const SIZES = [[1280.0, 720.0], [1920.0, 1080.0], [2560.0, 1440.0]];
const BODY = 16.0;
const SPACE_PANEL = 8.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: [], required_inputs: [] }
}

// A window command's result, or () while it is pending.
fn ask(key, name, params) {
    let result = this.window_command(key, name, params);
    if result != () { this.waited += 1; }
    result
}

// The surface listing (empty while the command is refused), or () while the
// window has not answered.
fn inspect() {
    let result = this.ask("nodes", "InspectRuntimeUiNodes", #{ surface: SURFACE });
    if result == () { return (); }
    if result.ok == true { result.data } else { #{ nodes: [], issues: [], window: () } }
}

fn node(view, id) {
    for row in view.nodes { if row.id == id { return row; } }
    ()
}

fn near(a, b) { (a - b).abs() < 1.0 }

fn on_start(me, ctx) {
    this.checks = [];
    this.waited = 0;
    this.size = 0;
    this.since = ();
    this.done = false;
    this.titled = false;
    this.shooting = false;
    this.window_size = ();
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.done = true;
    report_verdict(this.checks, "RUNTIME UI THEME SIZES", "RUNTIME_UI_THEME_SIZES");
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.waited > TIMEOUT_ANSWERS {
        this.finish("timed out at size " + this.size + "; window " + this.window_size);
        return;
    }
    if this.size >= SIZES.len() { this.finish(""); return; }
    // The board's only producer is this script's screen value.
    if !this.titled {
        let titled = this.ask("title", "SetRuntimeUiValues", #{ namespace: SURFACE, values: #{ title: #{ Text: "Field overview" } } });
        this.titled = titled != () && titled.ok == true;
        return;
    }
    let wanted = SIZES[this.size];
    let label = wanted[0].to_int() + "x" + wanted[1].to_int();
    if this.since == () {
        let set = this.ask("size", "SetWindowSize", #{ width: wanted[0], height: wanted[1] });
        if set == () { return; }
        if set.ok != true { this.finish("SetWindowSize was rejected: " + set); return; }
        this.since = this.waited;
        return;
    }
    if this.shooting {
        let shot = this.ask("shot", "CaptureScreenshot", #{ save_to_file: true, path: "target/scene-tests/theme_sizes_" + label + ".png" });
        if shot == () { return; }
        this.checks.push(t_true(shot.ok == true, label + ": screenshot saved: " + shot));
        this.shooting = false;
        this.size += 1;
        this.since = ();
        return;
    }
    let view = this.inspect();
    if view == () { return; }
    this.window_size = view.window;
    let root = node(view, "sizes-root");
    let fits = view.window != () && near(view.window[0], wanted[0]) && near(view.window[1], wanted[1]);
    // Give the layout a few frames at the new size.
    if !fits || root == () || this.waited < this.since + 30 {
        if this.waited > this.since + 600 {
            this.checks.push(t_true(false, "the window did not reach " + label + ": " + view.window));
            this.size += 1;
            this.since = ();
        }
        return;
    }
    let first = node(view, "card-1");
    let wrong_size = [];
    let in_first_row = 0;
    for i in 1..13 {
        let card = node(view, "card-" + i);
        if card == () || !near(card.rect[2], 12.0 * BODY) || !near(card.rect[3], 4.0 * BODY) {
            wrong_size.push("card-" + i + " " + if card == () { "missing" } else { card.rect.to_string() });
            continue;
        }
        if near(card.rect[1], first.rect[1]) { in_first_row += 1; }
    }
    this.checks.push(t_true(wrong_size.is_empty(), label + ": cards are 12rem x 4rem of the theme body size: " + wrong_size));
    // Columns the board holds: its inner width plus one gap, per card plus gap.
    let columns = ((root.rect[2] - 2.0 * SPACE_PANEL + BODY) / (13.0 * BODY)).floor().to_int();
    let expected = if columns > 12 { 12 } else { columns };
    this.checks.push(t_true(in_first_row == expected,
        label + ": the cards wrap into the " + expected + " columns the board holds, got " + in_first_row));
    let outside = view.issues.filter(|issue| issue.id.starts_with("card-"));
    this.checks.push(t_true(outside.is_empty(), label + ": no card is clipped or outside the window: " + outside.map(|i| i.detail)));
    // calc(100% - 4rem) follows the board's inner width; min(40%, 40rem) takes
    // whichever is smaller; clamp(1rem, 5vh, 3rem) follows the window height
    // until it reaches 3rem.
    let inner = root.rect[2] - 2.0 * SPACE_PANEL;
    let bar = node(view, "calc-bar");
    this.checks.push(t_true(bar != () && near(bar.rect[2], inner - 4.0 * BODY),
        label + ": calc(100% - 4rem) is the board's inner width " + inner + " less 4rem: " + bar));
    let narrow = node(view, "calc-min");
    let narrow_width = if 0.4 * inner < 40.0 * BODY { 0.4 * inner } else { 40.0 * BODY };
    let vh = 0.05 * wanted[1];
    let narrow_height = if vh < BODY { BODY } else if vh > 3.0 * BODY { 3.0 * BODY } else { vh };
    this.checks.push(t_true(narrow != () && near(narrow.rect[2], narrow_width) && near(narrow.rect[3], narrow_height),
        label + ": min(40%, 40rem) x clamp(1rem, 5vh, 3rem) is " + narrow_width + " x " + narrow_height + ": " + narrow));
    let title = node(view, "sizes-title");
    let body = node(view, "card-1-text");
    this.checks.push(t_true(title != () && body != () && title.rect[3] > body.rect[3],
        label + ": the title token is larger than the body token: " + title + " / " + body));
    this.shooting = true;
}
