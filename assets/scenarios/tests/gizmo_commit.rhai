// @timing presentation
// Gizmo commit gate. The Twin's `scene.gizmo.commit` policy chooses how a
// finished gizmo drag commits: Kept is authored into the document
// (Persistent), Live only moves (Interactive), and Broken returns an invalid
// intent, so it stays live and raises `gizmo.commit-policy-failed`. A script's
// Persistent spawn returns the new prim's path as the first authored path.
const TEST_KIND = "editor";
const ROOT = "/GizmoCommit";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness", "InspectSelection", "ReadExposures", "QueryUsdPrim", "ListSpawnCatalog"],
       required_inputs: [] }
}

fn on_event(me, evt, ctx) {
    if evt.name == "gizmo.commit-policy-failed" { this.policy_failures.push(evt.value); }
}

fn cube(name) { find_path(ROOT + "/" + name) }
fn authored(name) {
    let prim = query("QueryUsdPrim", #{ path: ROOT + "/" + name, attrs: ["xformOp:translate"] });
    prim.attrs["xformOp:translate"]
}
fn live(name) { world_pos(cube(name)) }
fn distance(a, b) {
    let dx = a[0] - b[0]; let dy = a[1] - b[1]; let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}
fn projected() {
    viewport_position(cube("Kept")) != () && viewport_position(cube("Live")) != ()
        && viewport_position(cube("Broken")) != ()
}

// Select `name` with the gizmo, then drag from its gizmo centre 60 px right.
// The handle there may translate along any axis; checks compare 3D poses.
fn gizmo_drag(name) {
    seq([
        // Selection is applied by the window, which answers on a later update.
        wait_until(|m| {
            let selected = this.window_command("select", "SelectEntities",
                #{ entity_ids: [cube(name)], gizmo: true });
            if selected == () { return false; }
            if !selected.ok { throw "selection rejected: " + selected.error; }
            this.before_live = live(name);
            this.before_authored = authored(name);
            true
        }),
        next_input_frame(),
        next_input_frame(),
        // The window reports its camera to the simulation on a later update.
        wait_until(|m| viewport_position(cube(name)) != ()),
        once(|m| {
            this.at = viewport_position(cube(name));
            input_focus(true);
            input_pointer_move(this.at[0], this.at[1]);
        }),
        next_input_frame(),
        once(|m| input_pointer_press("primary", this.at[0], this.at[1])),
        next_input_frame(),
        once(|m| input_pointer_move(this.at[0] + 20.0, this.at[1])),
        next_input_frame(),
        once(|m| input_pointer_move(this.at[0] + 60.0, this.at[1])),
        next_input_frame(),
        once(|m| input_pointer_release("primary", this.at[0] + 60.0, this.at[1])),
        next_input_frame(),
        next_input_frame(),
        wait(0.3),
    ])
}

fn task(me, ctx) {
    seq([
        wait_until(|m| query("GetReadiness").ready && projected()),
        once(|m| {
            this.checks = [];
            this.policy_failures = [];
        }),
        gizmo_drag("Kept"),
        once(|m| {
            let moved = distance(live("Kept"), this.before_live);
            this.checks.push(t_true(moved > 0.1, "dragging Kept's gizmo moves it (" + moved + " m)"));
            let kept = authored("Kept");
            this.checks.push(t_true(distance(kept, live("Kept")) < 0.01,
                "the policy keeps Kept's move in the document (authored " + kept + ")"));
        }),
        gizmo_drag("Live"),
        once(|m| {
            let moved = distance(live("Live"), this.before_live);
            this.checks.push(t_true(moved > 0.1, "dragging Live's gizmo moves it (" + moved + " m)"));
            this.checks.push(t_true(distance(authored("Live"), this.before_authored) == 0.0,
                "the policy leaves Live's document unchanged"));
        }),
        gizmo_drag("Broken"),
        once(|m| {
            let moved = distance(live("Broken"), this.before_live);
            this.checks.push(t_true(moved > 0.1, "an invalid policy result keeps the move live (" + moved + " m)"));
            this.checks.push(t_true(distance(authored("Broken"), this.before_authored) == 0.0,
                "an invalid policy result leaves Broken's document unchanged"));
            this.checks.push(t_true(this.policy_failures.len() == 1
                    && this.policy_failures[0].contains("Sometimes"),
                "an invalid policy result raises one gizmo.commit-policy-failed: " + this.policy_failures));
        }),
        // The spawn catalog belongs to the window, which answers on a later update.
        wait_until(|m| {
            let catalog = this.window_query("catalog", "ListSpawnCatalog", #{});
            if catalog == () { return false; }
            if catalog.ok == false { throw "ListSpawnCatalog failed: " + catalog.error; }
            this.entry = ();
            for candidate in catalog.entries {
                if candidate.entry_id.contains("ball_static") { this.entry = candidate.entry_id; }
            }
            true
        }),
        once(|m| {
            if this.entry == () { throw "the ball_static catalog entry is missing"; }
            this.spawn_cmd = cmd("SpawnEntity", #{ entry_id: this.entry, position: [0.0, 1.0, -12.0], intent: "Persistent" });
        }),
        wait_until(|m| command_result(this.spawn_cmd.id).status != "pending"),
        once(|m| {
            let result = command_result(this.spawn_cmd.id);
            this.checks.push(t_true(result.ok, "a Persistent spawn is applied: " + result));
            this.spawned = if result.ok { result.data.paths[0] } else { "" };
            this.checks.push(t_true(this.spawned.contains("ball_static"),
                "the spawn result names the new prim first: " + this.spawned));
        }),
        wait_until(|m| this.spawned == "" || find_path(this.spawned) >= 0),
        wait_until(|m| {
            let id = find_path(this.spawned);
            let selected = this.window_command("select_spawned", "SelectEntities",
                #{ entity_ids: [id], gizmo: true });
            // The window rejects the id until it has projected the new prim.
            if selected == () || !selected.ok { return false; }
            this.checks.push(t_true(id >= 0, "a script can select the spawned prim by its path"));
            report_verdict(this.checks, "Gizmo commit", "GIZMO_COMMIT");
            true
        }),
    ])
}
