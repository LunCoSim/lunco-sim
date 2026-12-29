// A rover strapped to a loose deck stands on it with loaded springs, and opening the strap changes nothing at its wheels.
//
// The strap is a fixed joint with `physics:excludeFromArticulation`: it fastens
// two mechanisms without making them one. Without it the wheels ignore the deck,
// the springs hang unloaded and the rover jumps when it is released.
const ROOT = "/StrappedVehicle";

fn simulation_dependencies(me, ctx) {
    let bodies = [find_path(ROOT + "/Rover"), find_path(ROOT + "/Deck")];
    for corner in ["FL", "FR", "RL", "RR"] {
        let slider = find_path(ROOT + "/Rover/Suspension_" + corner + "_Slider");
        if slider != () && slider > 0 { bodies.push(slider); }
    }
    #{ modelica_entities: [], entity_reads: bodies, entity_writes: [find_path(ROOT + "/Strap")],
       query_reads: ["QueryPhysicsState", "ReadPorts"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.t = 0.0; this.done = false; this.opened = false; this.accepted = false;
    this.held = []; this.least = 1.0; this.change = 0.0; this.rise = 0.0; this.height = 0.0;
}

fn springs() {
    let pressed = [];
    for contact in query("QueryPhysicsState", #{ id: find_path(ROOT + "/Rover") }).wheel_contacts {
        pressed.push(contact.suspension_compression_m);
    }
    if pressed.len() > 0 { return pressed; }
    // Wheels that are bodies of their own ride on sliding joints instead of rays.
    for corner in ["FL", "FR", "RL", "RR"] {
        let slider = find_path(ROOT + "/Rover/Suspension_" + corner + "_Slider");
        if slider == () || slider <= 0 { continue; }
        let record = read_ports(slider, ["displacement"]);
        if record.ports == () { print("[strapped] " + corner + ": " + record); }
        if record.ports != () && record.ports.len() > 0 { pressed.push(record.ports[0].value); }
    }
    pressed
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.t += dt();
    if this.t < 2.0 { return; }
    let pressed = springs();
    let height = world_pos(find_path(ROOT + "/Rover"))[1] - world_pos(find_path(ROOT + "/Deck"))[1];
    if !this.opened {
        this.opened = true; this.held = pressed; this.height = height;
        for q in pressed { if q < this.least { this.least = q; } }
        let result = cmd("DetachJoint", #{ target: find_path(ROOT + "/Strap"), intent: "Interactive" });
        this.accepted = result != () && result.ok == true;
        return;
    }
    if pressed.len() == this.held.len() {
        for i in 0..pressed.len() { let d = (pressed[i] - this.held[i]).abs(); if d > this.change { this.change = d; } }
    }
    let d = (height - this.height).abs(); if d > this.rise { this.rise = d; }
    if this.t < 4.0 { return; }
    this.done = true;
    let strap = find_path(ROOT + "/Strap");
    print("[strapped] springs " + this.held + " m, then " + pressed + " m; changed at most " + this.change + " m, rover moved " + this.rise + " m, now at " + height + " m over the deck");
    report_verdict([
        t_true(this.held.len() == 4 && this.least > 0.002, "every wheel of the strapped rover carries load, the least pressed " + this.least + " m"),
        t_true(this.accepted && (strap == () || strap < 0), "the strap opens"),
        t_true(this.change < 0.25 * this.least, "a spring changed by " + this.change + " m after the release"),
        t_true(this.rise < 0.25 * this.least, "the rover moved " + this.rise + " m on the deck after the release")
    ], "STRAPPED VEHICLE", "STRAPPED_VEHICLE");
}
