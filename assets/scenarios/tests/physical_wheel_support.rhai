// Production contact-publication regression on the existing physical controls fixture.
fn simulation_dependencies(me, ctx) {
    let entities = [find_path("/PhysicalRoverControls/Ground")];
    for path in ["/PhysicalRoverControls/SkidPhysical", "/PhysicalRoverControls/AckermannPhysical"] {
        entities.push(find_path(path));
        entities += vessel_descendants(find_path(path));
    }
    #{ modelica_entities: [], entity_reads: entities, entity_writes: [],
       query_reads: ["QueryPhysicsState", "ReadPorts"], required_inputs: [] }
}
fn settled(path) {
    let state = query("QueryPhysicsState", #{ id: find_path(path) });
    state != () && state.support_contact_count == 4
}
fn on_start(me, ctx) { this.elapsed = 0.0; this.done = false; }
fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    if this.elapsed < 3.0 { return; }
    // Physics admits the two rovers some time after the scene starts.
    if this.elapsed < 20.0 && !(settled("/PhysicalRoverControls/SkidPhysical")
        && settled("/PhysicalRoverControls/AckermannPhysical")) { return; }
    this.done = true;
    let failures = [];
    let now = sim_tick().to_float();
    for path in ["/PhysicalRoverControls/SkidPhysical", "/PhysicalRoverControls/AckermannPhysical"] {
        let state = query("QueryPhysicsState", #{ id: find_path(path) });
        let loaded_count = 0;
        let ports_available = true;
        for corner in ["FL", "FR", "RL", "RR"] {
            let wheel = find_path(path + "/Suspension_" + corner + "/Wheel_" + corner);
            let ports = query("ReadPorts", #{ api_id: wheel, port_names: ["contact", "contact_force"] });
            let touching = (); let force = ();
            if ports != () && ports.ports != () {
                for port in ports.ports {
                    if port.name == "contact" { touching = port.value; }
                    if port.name == "contact_force" { force = port.value; }
                }
            }
            if touching == () || force == () { ports_available = false; }
            else if touching > 0.0 && force > 0.0 { loaded_count += 1; }
        }
        let loaded = ports_available && state != () && state.support_contact_count != () && state.support_contact_count == loaded_count;
        let fresh = state != () && state.support_sample_tick != ()
            && state.support_sample_tick.to_float() <= now
            && now - state.support_sample_tick.to_float() <= 1.0;
        failures.push(t_true(loaded, path + " aggregate disagrees with native wheel contact/load ports"));
        failures.push(t_true(fresh, path + " has no fresh native contact sample"));
        print("[physical-support] " + path + " count=" + state.support_contact_count + " sample=" + state.support_sample_tick + " tick=" + sim_tick());
    }
    // Unavailable evidence must stay unavailable on an uninstrumented body.
    let ground = query("QueryPhysicsState", #{ id: find_path("/PhysicalRoverControls/Ground") });
    failures.push(t_true(ground != () && ground.support_contact_count == () && ground.support_sample_tick == (),
        "uninstrumented ground fabricated a support sample"));
    report_verdict(failures, "PHYSICAL WHEEL SUPPORT", "PHYSICAL_WHEEL_SUPPORT");
}
