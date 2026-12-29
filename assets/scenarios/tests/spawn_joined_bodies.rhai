// An assembly of two joined bodies spawns at the place it is given.
//
// The root of the catalog file authors its own transform: a translation, a
// rotation and a scale of one. `SpawnEntity` replaces the translation and the
// rotation, for a live and for a persistent spawn, and the bodies keep their
// authored arrangement below the root. The scene has no gravity, so the bodies
// stay where they were put.
const TEST_KIND = "headless";
const TITLE = "SPAWN JOINED BODIES";
const CHANNEL = "SPAWN_JOINED_BODIES";
const ENTRY = "joined_pair";
const SETTLE_TICKS = 30;
const LIMIT_S = 30.0;

// A quarter turn about +Y takes the arm's +X to -Z.
fn turned() { [0.0, 0.7071067811865476, 0.0, 0.7071067811865476] }

fn spawns() {
    [#{ intent: "Interactive", at: [30.0, 20.0, -40.0] },
     #{ intent: "Persistent", at: [-2500.0, 12.0, 35.0] }]
}

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ListSpawnCatalog", "QueryPhysicsState"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.checks = [];
    this.elapsed = 0.0;
    this.sent = false;
    this.ready = ();
    this.done = false;
}

fn listed() {
    for entry in query("ListSpawnCatalog").entries {
        if entry.entry_id == ENTRY { return true; }
    }
    false
}

fn bodies(name) {
    let found = [];
    for entity in list_entities() {
        if entity.name == name || entity.name.ends_with("/" + name) { found.push(entity.id); }
    }
    found
}

fn nearest_to(ids, at) {
    let best = 1e300;
    for id in ids {
        track_entity_read(id);
        let position = world_pos(id);
        if position != () { best = min(best, vlen(vsub(position, at))); }
    }
    best
}

fn is_out(id) { query("QueryPhysicsState", #{ id: id }).rigid_body_disabled }

// Joined bodies take part in physics together: a request names all of them.
fn together(hubs, arms) {
    let hub = hubs[0];
    let arm = arms[0];
    // Which arm belongs to this hub is a question of the shared root.
    if vlen(vsub(world_pos(arm), world_pos(hub))) > 3.0 { arm = arms[1]; }
    let part = cmd("SetSceneParticipation", #{ bodies: [#{ target: hub, active: false }] });
    let untouched = !is_out(hub) && !is_out(arm);
    let off = cmd("SetSceneParticipation", #{ bodies: [#{ target: hub, active: false }, #{ target: arm, active: false }] });
    let both_out = is_out(hub) && is_out(arm);
    let on = cmd("SetSceneParticipation", #{ bodies: [#{ target: hub, active: true }, #{ target: arm, active: true }] });
    let both_back = !is_out(hub) && !is_out(arm);
    [
        t_true(!part.ok && part.error.contains("Arm") && untouched,
            "a request for a part of the pair is refused and names the arm: " + part),
        t_true(off.ok && both_out, "both joined bodies leave physics together: " + off),
        t_true(on.ok && both_back, "both joined bodies return together: " + on),
    ]
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    if this.elapsed > LIMIT_S {
        this.done = true;
        fail_fast("the spawned bodies did not appear: " + bodies("Arm").len(), TITLE, CHANNEL);
        return;
    }
    if !this.sent {
        if !listed() { return; }
        this.sent = true;
        for request in spawns() {
            let result = cmd("SpawnEntity", #{ entry_id: ENTRY, position: request.at,
                rotation: turned(), intent: request.intent });
            this.checks.push(t_true(result.ok, request.intent + " spawn is accepted: " + result));
        }
        return;
    }
    if bodies("Hub").len() < 2 || bodies("Arm").len() < 2 { return; }
    if this.ready == () { this.ready = sim_tick(); }
    if sim_tick() - this.ready < SETTLE_TICKS { return; }
    this.done = true;
    for request in spawns() {
        let hub = nearest_to(bodies("Hub"), request.at);
        let arm = nearest_to(bodies("Arm"), [request.at[0], request.at[1], request.at[2] - 2.0]);
        this.checks.push(t_true(hub < 1e-3, `${request.intent}: the hub stands at the given place, off by ${hub} m`));
        this.checks.push(t_true(arm < 1e-3, `${request.intent}: the arm keeps its place on the hub, off by ${arm} m`));
    }
    this.checks += together(bodies("Hub"), bodies("Arm"));
    report_verdict(this.checks, TITLE, CHANNEL);
}
