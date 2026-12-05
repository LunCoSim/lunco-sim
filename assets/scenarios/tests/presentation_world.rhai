// Production gate: the scene-test host steps a presentation World beside the
// simulation World on one thread. It follows each committed scene generation,
// binds the simulation identities to its own projection, and mirrors every
// body of the latest snapshot. A restart must retire the previous mount.
const TEST_KIND = "headless";
const VERDICT_CHANNEL = "PRESENTATION_WORLD";
const MAX_WAIT_TICKS = 600;

fn following(status, generation) {
    status != () && status.ok == true && status.follow_error == ()
        && status.simulation_generation != ()
        && status.followed_generation != ()
        && status.simulation_generation.to_string() == generation
        && status.followed_generation.to_string() == generation
        && status.scene_roots == 1
        && status.projected_prims > 0
        && status.identities_pending == 0
        && status.identities_bound > 0
        && status.snapshot_tick != ()
        && status.snapshot_bodies > 0
        && status.mirrored_bodies == status.snapshot_bodies
        && status.unmatched_bodies == 0
}

fn describe(status) {
    if status == () { return "no status"; }
    status.to_string()
}

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["PresentationWorldStatus"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.generation = execution_context().generation.to_string();
    this.waited = 0;
    this.done = false;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.waited += 1;
    let status = query("PresentationWorldStatus");
    if !following(status, this.generation) {
        if this.waited > MAX_WAIT_TICKS {
            this.done = true;
            report_verdict([t_true(false, "the presentation World did not follow generation "
                + this.generation + " within " + MAX_WAIT_TICKS + " ticks: " + describe(status))],
                "PRESENTATION WORLD", VERDICT_CHANNEL);
        }
        return;
    }
    this.done = true;
    if this.generation == "1" {
        let restart = cmd("RestartScene", #{ reset_document: false });
        if restart == () || restart.ok != true {
            report_verdict([t_true(false, "RestartScene was rejected: " + restart.error)],
                "PRESENTATION WORLD", VERDICT_CHANNEL);
        }
        return;
    }
    report_verdict([
        t_true(this.generation == "2",
            "the gate followed generation 1, restarted, and followed generation " + this.generation),
        t_true(status.scene_roots == 1,
            "the restart retired the previous presentation mount: " + describe(status)),
        t_true(!following(status, "1"),
            "a status of the current generation does not satisfy an older one"),
        t_true(status.mirrored_bodies == status.snapshot_bodies && status.snapshot_bodies > 0,
            "every snapshot body is mirrored after the restart: " + describe(status)),
    ], "PRESENTATION WORLD", VERDICT_CHANNEL);
}
