// Reference data drives a scene through ordinary ports.
//
// "Weather" replays a time series with a gap between 2 s and 6 s, and "Site"
// publishes a constant. "Station" is live: this scenario writes it as a sensor
// bridge would, then stops. "Relay" takes a scaled and offset wire, and a
// Modelica model takes the same value unscaled. While the simulation runs the
// relay is wired to another source and then to none. The session capture must
// name the file that was replayed.
const SHA256 = "130147a71f355f3014550e079bbe77ec94b0bf46cabbc326217d9facf5d35e27";
const EPOCH_S = 1782864000.0;
const TIMEOUT_TICKS = 3000;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [find_path("/World/Model")],
       entity_reads: [find_path("/World/Weather"), find_path("/World/Site"), find_path("/World/Station"), find_path("/World/Relay")],
       entity_writes: [find_path("/World/Station")],
       query_reads: ["ListOpenDocuments", "ReadSessionInputStream"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.phase = "replay";
    this.ticks = 0;
    this.replayed = 0;
    this.errors = #{};
    this.checks = [];
    this.done = false;
    let started = cmd("StartSessionInputCapture", #{});
    if started == () || started.ok != true { throw("the capture did not start: " + started); }
    for document in query("ListOpenDocuments").open_documents {
        if document.kind == "usd" && document.title == "dataset_participant" { this.doc = document.doc_id; }
    }
}

// Seconds of the simulation's UTC after the fixture's first sample.
fn now_s() { parse_float(utc().sub_string(14, 2)) * 60.0 + parse_float(utc().sub_string(17, 6)) }

fn port(prim, name) { get(find_path("/World/" + prim), name) }

fn near(value, expected, tolerance) { value != () && abs(value - expected) <= tolerance }

// Keep the first contradiction of each rule, so a failure names its instant.
fn hold(rule, ok, detail) {
    if !ok && !this.errors.contains(rule) { this.errors[rule] = detail; }
}

fn rule(name) {
    this.checks.push(t_true(!this.errors.contains(name), name + ": " + this.errors[name]));
}

fn wire_relay(sources) {
    let edited = cmd("ApplyUsdOps", #{ doc_id: this.doc, ops: [#{ SetConnection: #{
        edit_target: "@runtime@", path: "/World/Relay", name: "inputs:level",
        type_name: "double", sources: sources }}] });
    if edited.ok != true { throw("the relay was not rewired: " + edited); }
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    if this.ticks > TIMEOUT_TICKS {
        this.checks.push(t_true(false, "timed out in phase " + this.phase));
        this.finish();
        return;
    }
    let now = now_s();
    let level = port("Weather", "level");
    if level == () { return; }
    // Models and wires reach their first exchange.
    if now < 0.1 { return; }
    let step = 2.5 * clock_snapshot().simulation_dt_s;
    // The file's own terms, at every tick.
    let expected = if now <= 2.0 { 1.0 + now } else if now < 6.0 { 3.0 } else if now <= 10.0 { 1.0 + now } else { 11.0 };
    let valid = now <= 2.0 || (now >= 6.0 && now <= 11.5);
    let edge = abs(now - 2.0) < step || abs(now - 6.0) < step || abs(now - 11.5) < step;
    let at = "at " + now + " s: ";
    if !edge {
        this.hold("the series is read at the simulation's UTC", near(level, expected, step), at + level + ", expected " + expected);
        this.hold("a gap and the end of the data are not valid", port("Weather", "valid") == (if valid { 1.0 } else { 0.0 }), at + port("Weather", "valid"));
        this.hold("a value and its age name the current instant",
            near(port("Weather", "sample_time") + port("Weather", "age_s"), EPOCH_S + now, step),
            at + port("Weather", "sample_time") + " + " + port("Weather", "age_s"));
        this.hold("a constant is published beside the series", port("Site", "albedo") == 0.12 && port("Site", "valid") == 1.0, at + port("Site", "albedo"));
        this.hold("a model receives the series", near(port("Model", "y"), expected, 2.0 * step), at + port("Model", "y"));
        if this.phase != "rewired" && this.phase != "released" {
            this.hold("a wire scales and offsets the series", near(port("Relay", "level"), 2.0 * expected + 0.5, 4.0 * step), at + port("Relay", "level"));
        }
        this.replayed += 1;
    }

    if this.phase == "replay" {
        this.hold("a live source without a sample is not valid",
            port("Station", "valid") == 0.0 && port("Station", "level") == 4.0 && port("Station", "sample_time") == (),
            at + port("Station", "valid") + ", " + port("Station", "level"));
        if now < 3.0 { return; }
        let written = cmd("SetPorts", #{ target: find_path("/World/Station"),
            writes: [["level", 9.0], ["sample_time", EPOCH_S + now]] });
        if written.ok != true { throw("the live sample was refused: " + written); }
        this.written_s = now;
        this.phase = "live";
        return;
    }
    if this.phase == "live" {
        if now < this.written_s + 0.5 { return; }
        this.hold("a live sample is published while it is fresh",
            port("Station", "level") == 9.0 && port("Station", "valid") == 1.0,
            at + port("Station", "level") + ", " + port("Station", "valid"));
        this.wire_relay(["/World/Station.outputs:level"]);
        this.phase = "rewired";
        return;
    }
    if this.phase == "rewired" {
        if now < this.written_s + 2.5 { return; }
        this.hold("a live sample goes stale without holding the simulation",
            port("Station", "level") == 9.0 && port("Station", "valid") == 0.0,
            at + port("Station", "level") + ", " + port("Station", "valid"));
        this.hold("a wire moves to another source while running", near(port("Relay", "level"), 18.5, 0.0),
            at + port("Relay", "level"));
        this.wire_relay([]);
        cmd("SetPorts", #{ target: find_path("/World/Station"), writes: [["level", 5.0], ["sample_time", EPOCH_S + now]] });
        this.phase = "released";
        return;
    }
    if now < 12.5 { return; }
    this.hold("a removed wire no longer drives its input",
        port("Station", "level") == 5.0 && port("Relay", "level") == 0.0,
        at + port("Station", "level") + ", " + port("Relay", "level"));
    this.finish();
}

fn finish() {
    this.done = true;
    let stopped = cmd("StopSessionInputCapture", #{});
    let artifacts = [];
    for record in query("ReadSessionInputStream", #{}).records {
        if record.payload.kind == "source_artifact" { artifacts.push(record.payload.value); }
    }
    for name in ["the series is read at the simulation's UTC", "a gap and the end of the data are not valid",
        "a value and its age name the current instant", "a constant is published beside the series",
        "a model receives the series", "a wire scales and offsets the series",
        "a live source without a sample is not valid", "a live sample is published while it is fresh",
        "a live sample goes stale without holding the simulation", "a wire moves to another source while running",
        "a removed wire no longer drives its input"] {
        this.rule(name);
    }
    this.checks += [
        t_true(this.replayed > 400, "the series is compared on every tick of the run: " + this.replayed),
        t_true(stopped.ok == true, "the capture completes: " + stopped),
        t_true(artifacts.len() == 1 && artifacts[0].sha256 == SHA256
                && artifacts[0].artifact.ends_with("fixtures/dataset_participant/level.json"),
            "the capture names the replayed file and its content once: " + artifacts),
    ];
    report_verdict(this.checks, "DATASET PARTICIPANT", "DATASET_PARTICIPANT");
}
