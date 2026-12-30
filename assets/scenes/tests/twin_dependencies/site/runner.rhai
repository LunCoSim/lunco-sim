// A Twin uses files of other Twins by the names it gives them in `twin.toml`.
//
// This Twin declares `lander` and `engine`. The lander's own Twin also declares
// an `engine`, which is another Twin. Entries that cannot be used are reported,
// a name nobody declares is a missing layer, and the used Twins are read-only.
import "twin://lander/tools/lander" as lander;

const TEST_KIND = "headless";
const TIMEOUT_TICKS = 3000;

fn simulation_dependencies(me, ctx) {
    let tank = find_path("/World/Tank");
    #{ modelica_entities: [tank], entity_reads: [tank], entity_writes: [],
       query_reads: ["GetDiagnostics", "ReadTwinDependencies", "ValidateTwin"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.ticks = 0;
    this.operation = ();
    this.write = cmd("WriteUsdLayer", #{ path: "twin://uuid-2f6c1c0e6d0e4a539f0a7f3f4c1e9b21/lander.usda",
        text: "#usda 1.0\n(\n    defaultPrim = \"Lander\"\n)\n\ndef Xform \"Lander\"\n{\n}\n" });
    this.refused = ["twin://motor/models", "twin://lander/tools"]
        .map(|path| cmd("LoadTwinModelicaSourceRoot", #{ source_index: 9, path: path }));
    this.done = false;
    this.crew = ();
    emit("CREW_CALL", ());
}

fn on_event(me, evt, ctx) {
    if evt.name == "CREW_ANSWER" { this.crew = evt.value; }
}

fn composed(path) { find_path(path) >= 0 }

fn reported(findings, code, subject) {
    findings.filter(|f| f.code == code && f.subject == subject).len() == 1
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    let late = this.ticks > TIMEOUT_TICKS;
    if this.crew == () && !late { emit("CREW_CALL", ()); }
    if this.write.status == "pending" && !late {
        this.write = command_result(this.write.id);
        return;
    }
    let validation = query("ValidateTwin", if this.operation == () { #{ path: "twin://twin_dependencies" } }
        else { #{ operation_id: this.operation } });
    if validation != () && validation.state == "pending" && !late {
        this.operation = validation.operation_id;
        return;
    }
    let findings = query("GetDiagnostics", #{ scope: "runtime" }).diagnostics
        .filter(|f| f.source == "twin-dependencies");
    if findings.len() == 0 && !late { return; }
    let errors = if validation != () && validation.state == "ready" { validation.report.errors } else { [] };
    let tank = get(find_path("/World/Tank"), "ModelicaVariables.values");
    let missing = errors.filter(|e| e.contains("+motor/engine.usda"));
    let used = query("ReadTwinDependencies", #{}).dependencies;
    let engine = used.filter(|d| d.address == "lander+engine");
    report_verdict([
        t_true(composed("/World/Lander/Leg"), "a file of the lander's Twin references the file beside it"),
        t_true(composed("/World/Lander/Engine/Thruster"), "`engine` in the lander's Twin is the thruster"),
        t_true(composed("/World/Engine/Motor") && !composed("/World/Engine/Thruster"),
            "`engine` in this Twin is the motor"),
        t_true(tank != () && tank.propellant > 299.0 && tank.propellant <= 300.0,
            "a model of another Twin runs with the class beside it: " + tank),
        t_true(this.refused[0].ok != true && ("" + this.refused[0].error).contains("`motor` must be a usable entry"),
            "Modelica files of an undeclared Twin are refused: " + this.refused[0]),
        t_true(this.refused[1].ok != true && ("" + this.refused[1].error).contains("not declared in `[modelica].externals`"),
            "a Modelica folder that the manifest does not list is refused: " + this.refused[1]),
        t_true(lander::landed_mass_kg() == 500, "a script imports a tool of another Twin"),
        t_true(this.crew == 450, "a script of another Twin runs in this scene: " + this.crew),
        t_true(findings.len() == 3
            && reported(findings, "twin-dependency-missing", "gone")
            && reported(findings, "twin-dependency-wrong-uuid", "impostor")
            && reported(findings, "twin-dependency-cycle", "back"),
            "each unusable entry is reported once: " + findings),
        t_true(engine.len() == 1 && engine[0].twin == "thruster" && engine[0].owner == "griffin"
            && used.filter(|d| d.problem != ()).len() == 3,
            "the query lists each Twin in use and each unusable entry: " + used),
        t_true(missing.len() > 0 && missing[0].contains("`motor` must be a usable entry in [[dependencies]]"),
            "validation names the undeclared Twin and says where to declare it: " + errors),
        t_true(errors.filter(|e| e.contains("`gone` cannot be used") && e.contains("Correct `path`")).len() == 1,
            "validation reports the unusable entries: " + errors),
        t_true(errors.len() == findings.len() + missing.len(),
            "validation reports nothing else, so it finds every file of the declared Twins: " + errors),
        t_true(this.write.ok != true && ("" + this.write.error).contains("belongs to the Twin `griffin`"),
            "a used Twin is not written from here: " + this.write),
    ], "TWIN DEPENDENCIES", "TWIN_DEPENDENCIES");
    this.done = true;
}
