// The library mechanisms: what is loaded as intended reaches its end and holds there, and an overload is reported.
//
// Every motor below a prim whose name starts with `Good` must get there with an effort within its rating; every last
// motor below `Over` must stop, say so, and be held by its brake.
const ROOT = "/MechanismTest";
const KINDS = ["GantryMotor", "HoistMotor", "Motor"];

fn motors() {
    let list = [];
    for part in ["Good", "GoodCurved", "Over"] {
        for name in ["GantryMotor", "HoistMotor", "Motor"] {
            let path = "/MechanismTest/" + part + "/" + name;
            let id = find_path(path);
            if id != () && id > 0 { list.push(#{ path: path, id: id, over: part == "Over" && name != "GantryMotor" }); }
        }
    }
    list
}
fn drawn() {
    let list = [];
    for path in ["/MechanismTest/Good/Ropes", "/MechanismTest/Good/Platform/Ropes/Rope0"] { let id = find_path(path); if id != () && id > 0 { list.push(id); } }
    list
}
fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: motors().map(|m| m.id), entity_reads: drawn(), entity_writes: [], query_reads: ["ReadPorts"], required_inputs: [] }
}
fn on_start(me, ctx) { this.t = 0.0; this.done = false; this.motors = motors(); this.settled = -1.0; this.at = []; this.peak = 0.0; }

fn state(m) {
    let v = #{};
    for p in read_ports(m.id, ["position", "effort", "reached", "overload", "margin", "target"]).ports { if !(p.name in v) { v[p.name] = p.value; } }
    v
}
fn on_tick(me, ctx) {
    if this.done { return; }
    this.t += dt();
    let now = []; let over = true;
    for m in this.motors {
        // A platform goes down once its gantry is out.
        let gantry = m.path.contains("HoistMotor") && this.t < 7.0;
        if !gantry { write_ports(m.id, [["command", 1.0]]); }
        let s = state(m); now.push(s);
        if this.t < 8.0 { over = false; }                    // a new command takes a tick to be read
        if m.over { if s.overload < 0.5 { over = false; } } else if s.reached < 0.5 { over = false; }
        if !m.over && s.effort.abs() > this.peak { this.peak = s.effort.abs(); }
    }
    // Everything has ended: watch it for two more seconds.
    if over && this.settled < 0.0 { this.settled = this.t; this.at = now; }
    if this.t < 40.0 && (this.settled < 0.0 || this.t < this.settled + 2.0) { return; }
    this.done = true;
    let checks = [t_true(this.motors.len() >= 2, "the scene has motors, found " + this.motors.len())];
    for i in 0..this.motors.len() {
        let m = this.motors[i]; let s = now[i];
        print("[mechanism] " + m.path + " at " + s.position + " of " + s.target + ", effort " + s.effort + ", reached " + s.reached + ", overload " + s.overload + ", margin " + s.margin);
        if m.over {
            checks.push(t_true(s.overload > 0.5 && s.reached < 0.5, m.path + " reports its overload"));
        } else {
            checks.push(t_true(s.reached > 0.5 && s.overload < 0.5, m.path + " reaches its end, now at " + s.position));
            checks.push(t_true(s.margin >= 0.0, m.path + " has the margin the standard asks for, " + s.margin));
        }
        if this.settled >= 0.0 { let d = (s.position - this.at[i].position).abs(); checks.push(t_true(d < 0.01, m.path + " holds, it moved " + d)); }
    }
    // Ropes are drawn as long as the platform hangs low.
    let ropes = find_path("/MechanismTest/Good/Ropes"); let rope = find_path("/MechanismTest/Good/Platform/Ropes/Rope0");
    if ropes != () && ropes > 0 && rope != () && rope > 0 {
        let long = read_ports(ropes, ["length"]).ports[0].value; let drawn = read_ports(rope, ["scale_y"]).ports[0].value;
        checks.push(t_true(long > 3.5 && (long - drawn).abs() < 0.02, "ropes are drawn " + drawn + " m long and must be " + long));
    }
    print("[mechanism] settled at " + this.settled + " s, highest effort of the good ones " + this.peak);
    report_verdict(checks, "MECHANISM", "MECHANISM");
}
