// Gate over `scenes/tests/shader_wire_lint.usda`: validation names every
// connection that drives no shader value, and accepts the form that works.
import "lunco://scripting/tools/asset_preflight" as preflight;

const TEST_KIND = "headless";
const FIXTURE = "lunco://scenes/fixtures/shader_wire_errors.usda";
const COMPONENT = "lunco://vessels/landers/descent_lander.usda";
const ON_SHADER = "shader-prim-wire-unread";
const UNDECLARED = "shader-parameter-wire-undeclared";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ValidateAsset"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.done = false;
    this.elapsed = 0.0;
    this.preflight = preflight::create([FIXTURE, COMPONENT]);
}

/// The message of the one finding of `rule` on `subject`, or "".
fn message(report, rule, subject) {
    let found = report.findings.filter(|f| f.rule == rule && f.subject == subject);
    if found.len() == 1 { found[0].message } else { "" }
}

fn count(report, rule) {
    report.findings.filter(|f| f.rule == rule).len()
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    this.preflight = preflight::advance(this.preflight);
    let failed = this.preflight.error;
    if failed == () && this.elapsed > 600.0 { failed = "validation did not finish"; }
    if failed == () && !this.preflight.done { return; }
    this.done = true;
    if failed != () {
        report_verdict([failed], "SHADER WIRE LINT", "SHADER_WIRE_LINT");
        return;
    }

    let fixture = this.preflight.reports[FIXTURE];
    let component = this.preflight.reports[COMPONENT];
    let on_shader = message(fixture, ON_SHADER, "/World/Looks/WiredOnShader/Surface");
    let unbound = message(fixture, ON_SHADER, "/World/Looks/Unbound/Surface");
    let preview = message(fixture, ON_SHADER, "/World/Looks/Preview/Surface");
    let undeclared = message(fixture, UNDECLARED, "/World/Undeclared");
    let vector = message(fixture, UNDECLARED, "/World/Vector");
    let spelling = message(fixture, UNDECLARED, "/World/Spelling");
    report_verdict([
        t_true(!fixture.ok, "a stage with wires that drive nothing must fail"),
        t_true(on_shader.contains("inputs:load_frac") && on_shader.contains("/World/SharedA, /World/SharedB"),
            "a wire on a Shader prim must name the geometry to put it on: " + on_shader),
        t_true(unbound.contains("no geometry of this stage does"),
            "a wire on an unused Shader prim must say so: " + unbound),
        t_true(preview.contains("inputs:roughness") && preview.contains("WESL source"),
            "a simulation wire on a preview surface must be reported: " + preview),
        t_true(count(fixture, ON_SHADER) == 3,
            "a connection inside a material network must not be reported"),
        t_true(undeclared.contains("float inputs:load_frac")
            && undeclared.contains("/World/Looks/NoConstant/Surface"),
            "a value that only the shader file declares must be reported: " + undeclared),
        t_true(vector.contains("only an `f32` value"),
            "a wire to a vector must be reported: " + vector),
        t_true(spelling.contains("name it `inputs:load_frac`"),
            "a different spelling must be reported: " + spelling),
        t_true(count(fixture, UNDECLARED) == 3,
            "simulation ports and the declared value must not be reported"),
        t_true(component.kind == "usd" && count(component, ON_SHADER) == 0
            && count(component, UNDECLARED) == 0,
            "the lander's driven materials must pass"),
    ], "SHADER WIRE LINT", "SHADER_WIRE_LINT");
}

fn on_stop(me, ctx) {
    if !this.done {
        report_verdict(["stopped before validation finished"],
            "SHADER WIRE LINT", "SHADER_WIRE_LINT");
    }
}
