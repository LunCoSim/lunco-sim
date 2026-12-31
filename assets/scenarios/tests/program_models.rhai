// A battery changes between a detailed and a simple model while it discharges.
// The charge never jumps, a policy waits for the minimum time and for a pin, and
// a model that cannot continue leaves the running one in place.
const LOAD_A = 20.0;
const CAPACITY_AH = 50.0;

fn simulation_dependencies(me, ctx) {
    let battery = find_path("/World/Battery");
    #{ modelica_entities: [battery], entity_reads: [battery], entity_writes: [battery],
       query_reads: ["ProgramModels"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.battery = find_path("/World/Battery");
    this.ticks = 0;
    this.phase = 0;
    this.since = 0;
    this.done = false;
    this.soc = ();
    this.temperature = ();
    this.steady = true;
    this.steps = 0;
    this.changes = [];
    this.refusals = [];
    this.checks = [];
}

fn on_event(me, evt, ctx) {
    if evt.source != this.battery { return; }
    if evt.name == "PROGRAM_MODEL_CHANGED" { this.changes.push(evt.value); }
    if evt.name == "PROGRAM_MODEL_REFUSED" { this.refusals.push(evt.value); }
}

fn select(model, pin) {
    cmd("SelectProgramModel", #{ target: this.battery, model: model, pin: pin })
}

fn models() { query("ProgramModels", #{ api_id: this.battery }) }

fn check(ok, label) { this.checks.push(t_true(ok, label)); }

fn next() { this.phase += 1; this.since = 0; }

// Each tick takes the same charge, whichever model runs and also when it changes.
fn follow_charge() {
    let soc = port(this.battery, "soc");
    let temperature = port(this.battery, "temperature_k");
    if this.soc != () {
        let taken = LOAD_A * dt() / (CAPACITY_AH * 3600.0);
        if (this.soc - soc - taken).abs() > 1.0e-10 || (temperature - this.temperature).abs() > 1.0e-3 {
            this.steady = false;
            print("PROGRAM MODELS: tick " + this.ticks + " took " + (this.soc - soc) + ", not " + taken);
        }
        this.steps += 1;
    }
    this.soc = soc;
    this.temperature = temperature;
}

fn finish() {
    this.done = true;
    this.check(this.steady && this.steps > 300, "the charge falls evenly through every change, over " + this.steps + " ticks");
    print("PROGRAM MODELS: final charge " + this.soc + " temperature " + this.temperature
        + " voltage " + port(this.battery, "terminal_voltage_v"));
    report_verdict(this.checks, "PROGRAM MODELS", "PROGRAM_MODELS");
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    this.since += 1;
    if this.ticks == 1 { write_ports(this.battery, [["load_current_a", LOAD_A]]); return; }
    if this.ticks < 10 { return; }
    this.follow_charge();
    if this.phase == 0 && this.since == 60 {
        let now = this.models();
        this.check(now.models == ["Detailed", "Simple", "WithoutCharge", "WithoutLoad"] && now.running == "Detailed",
            "the program lists its models and starts with its own: " + now);
        let wrong = this.select("Missing", false);
        this.check(wrong.ok == false && wrong.error.contains("Detailed, Simple"),
            "an unknown model is refused with the names that exist: " + wrong.error);
        this.check(this.select("WithoutLoad", true).ok == true, "a model with other inputs can be asked for");
        this.next();
    } else if this.phase == 1 && this.since == 3 {
        this.check(this.refusals.len() == 1 && this.refusals[0].contains("load_current_a"),
            "it is refused with the input that differs: " + this.refusals);
        let now = this.models();
        this.check(now.running == "Detailed" && !now.pinned, "a refused selection does not pin");
        this.voltage = port(this.battery, "terminal_voltage_v");
        this.check(this.select("Simple", false).ok == true, "a policy selects the simple model");
        this.next();
    } else if this.phase == 2 && this.since == 3 {
        this.check(this.models().running == "Simple" && this.changes.len() == 1, "the simple model runs");
        let change = (port(this.battery, "terminal_voltage_v") - this.voltage).abs();
        this.check(change > 0.05, "its voltage follows its own law, " + change + " V apart");
        let early = this.select("Detailed", false);
        this.check(early.ok == false && early.error.contains("minimum"),
            "a policy cannot change it back before the minimum time: " + early.error);
        this.next();
    } else if this.phase == 3 && this.since == 70 {
        this.check(this.select("Detailed", false).ok == true, "after the minimum time it can");
        this.next();
    } else if this.phase == 4 && this.since == 3 {
        this.check(this.models().running == "Detailed" && this.changes.len() == 2, "the detailed model runs again");
        this.check(this.select("Simple", true).ok == true, "a person need not wait");
        this.next();
    } else if this.phase == 5 && this.since == 80 {
        let now = this.models();
        this.check(now.running == "Simple" && now.pinned, "the pinned model stays");
        let pinned = this.select("Detailed", false);
        this.check(pinned.ok == false && pinned.error.contains("pinned"),
            "a policy cannot change a pinned model: " + pinned.error);
        this.check(cmd("UnpinProgramModel", #{ target: this.battery }).ok == true
            && this.select("Detailed", false).ok == true, "without the pin it can");
        this.next();
    } else if this.phase == 6 && this.since == 80 {
        this.check(this.models().running == "Detailed" && this.refusals.len() == 1, "the detailed model runs a third time");
        this.check(this.select("WithoutCharge", false).ok == true, "a model that computes its charge offers the right ports");
        this.next();
    } else if this.phase == 7 && this.since == 30 {
        this.check(this.refusals.len() == 2 && this.refusals[1].contains("soc") && this.refusals[1].contains("`Detailed` goes on"),
            "it cannot take the charge over, and the event says so: " + this.refusals);
        let now = this.models();
        this.check(now.running == "Detailed" && now.selected == () && this.changes.len() == 4, "the detailed model goes on");
        this.finish();
    }
}
