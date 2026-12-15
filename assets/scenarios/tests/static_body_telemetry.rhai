// Native physics telemetry is published only for bodies that move. `Probe`
// (dynamic) and `Sled` (kinematic) publish their kinematics; `Shelf`
// (`physics:rigidBodyEnabled = false`) and the standalone `Fence*` colliders
// are static and publish no physics channel.

fn root() { "/StaticBodyTelemetry/" }

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ListTelemetryChannels"], required_inputs: [] }
}

fn physics_groups() {
    let groups = #{};
    for channel in query("ListTelemetryChannels", #{}).channels {
        if channel.provenance != "avian" || channel.group_path == () { continue; }
        let prim = channel.group_path;
        if !prim.starts_with(root()) { continue; }
        let name = prim.sub_string(root().len());
        groups[name] = if groups.contains(name) { groups[name] + 1 } else { 1 };
    }
    groups
}

fn on_start(me, ctx) {
    this.done = false;
    this.ticks = 0;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    let groups = physics_groups();
    let moving = groups.contains("Probe") && groups.contains("Sled");
    if !moving && this.ticks < 600 { return; }
    // Give a static body several recording intervals to appear if it would.
    if moving && this.ticks < 120 { return; }
    let statics = groups.keys().filter(|name| name == "Shelf" || name.starts_with("Fence"));
    report_verdict([
        t_true(groups.contains("Probe"), "the dynamic body publishes physics channels: " + groups),
        t_true(groups.contains("Sled"), "the kinematic body publishes physics channels: " + groups),
        t_true(statics.is_empty(), "static bodies publish no physics channels: " + statics),
    ], "STATIC BODY TELEMETRY", "STATIC_BODY_TELEMETRY");
    this.done = true;
}
