// The `ui.theme.select` policy and `SetTheme`, as one windowed editor scene test.
//
// The Twin around this scene changes the accent and body text size in
// `theme.css` and the text color in `theme.light.css`. The application policy layers them over the
// system theme: the accent applies under both themes, the text color only under
// `light`, and every other color returns when the theme is switched back. A
// name the policy does not offer is rejected without changing anything. The
// window World owns the theme, so every wait counts its answers.
const TEST_KIND = "editor";

const TIMEOUT_ANSWERS = 900;
const TWIN_ACCENT = "#ff0000ff";
const TWIN_LIGHT_TEXT = "#004000ff";
const SYSTEM_TEXT = "#cdd6f4ff";
const SYSTEM_PANEL = "#181825ff";
const LIGHT_PANEL = "#e6e9efff";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["InspectTheme"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.checks = [];
    this.waited = 0;
    this.stage = "open";
    this.done = false;
    this.theme = ();
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.done = true;
    report_verdict(this.checks, "UI THEME POLICY", "UI_THEME_POLICY");
}

// The applied theme once it shows `selected` with `layers` stylesheets, or ().
fn applied(selected, layers) {
    let theme = this.window_query("theme", "InspectTheme", #{});
    if theme == () { return (); }
    this.waited += 1;
    this.theme = theme;
    if theme.ok == false || theme.selected != selected || theme.pending
        || theme.stylesheets.len() != layers { return (); }
    theme
}

// Ask for theme `name`; () while the window has not answered.
fn select(name) {
    let set = this.window_command("select", "SetTheme", #{ name: name, persist: false });
    if set != () { this.waited += 1; }
    set
}

fn expect(theme, label, accent, text, panel) {
    this.checks.push(t_true(theme.error == (), label + ": no theme error: " + theme.error));
    this.checks.push(t_true(theme.font_body == 18.0, label + ": body text size is " + theme.font_body));
    this.checks.push(t_true(theme.tokens.accent == accent, label + ": accent is " + theme.tokens.accent));
    this.checks.push(t_true(theme.tokens.text == text, label + ": text is " + theme.tokens.text));
    this.checks.push(t_true(theme.tokens.panel == panel, label + ": panel is " + theme.tokens.panel));
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.waited > TIMEOUT_ANSWERS {
        this.finish("timed out in stage " + this.stage + ": " + this.theme);
        return;
    }
    if this.stage == "open" {
        // The Twin's `theme.css` is the one layer of the default theme.
        let theme = this.applied("dark", 1);
        if theme == () { return; }
        this.checks.push(t_true(theme.choices == ["dark", "light"], "offered themes: " + theme.choices));
        this.expect(theme, "default", TWIN_ACCENT, SYSTEM_TEXT, SYSTEM_PANEL);
        this.stage = "to-light";
    } else if this.stage == "to-light" {
        let set = this.select("light");
        if set == () { return; }
        if set.ok != true { this.finish("SetTheme light was rejected: " + set); return; }
        this.stage = "light";
    } else if this.stage == "light" {
        let theme = this.applied("light", 3);
        if theme == () { return; }
        this.expect(theme, "light", TWIN_ACCENT, TWIN_LIGHT_TEXT, LIGHT_PANEL);
        this.stage = "unoffered";
    } else if this.stage == "unoffered" {
        let set = this.select("sepia");
        if set == () { return; }
        this.checks.push(t_true(set.ok != true, "an unoffered theme name is rejected: " + set));
        this.stage = "to-dark";
    } else if this.stage == "to-dark" {
        let back = this.select("dark");
        if back == () { return; }
        if back.ok != true { this.finish("SetTheme dark was rejected: " + back); return; }
        this.stage = "back";
    } else if this.stage == "back" {
        let theme = this.applied("dark", 1);
        if theme == () { return; }
        this.expect(theme, "switched back", TWIN_ACCENT, SYSTEM_TEXT, SYSTEM_PANEL);
        this.finish("");
    }
}
