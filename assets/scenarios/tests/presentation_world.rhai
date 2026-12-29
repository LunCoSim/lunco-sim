// Production gate: the scene-test host runs a presentation World on its own
// thread, fed by the simulation through the presentation channel. It follows
// each committed scene generation, binds the simulation identities to its own
// projection, mirrors every body of the latest snapshot and poses it through
// its own grids with the physics writeback conversion. A stalled
// presentation World must not hold simulation ticks, a runtime edit of the
// scene document must reach the presentation stage, and the forwarded start
// edge of a restart must retire the previous mount.
const TEST_KIND = "headless";
const VERDICT_CHANNEL = "PRESENTATION_WORLD";
// The presentation World runs at its own cadence in real time while the
// manually stepped simulation races ahead, so presentation waits are bounded in
// real seconds with `timestamp()`; every time in `clock_snapshot()` is simulated
// here.
const MAX_WAIT_SECONDS = 30.0;
const STALL_SECONDS = 2.0;
// Ticks the simulation must complete while the presentation World is held.
const TICKS_DURING_STALL = 30;
// Mirrored bodies drive cell-local f32 Transforms; their composed grid pose
// must match the f64 snapshot position within this distance.
const POSE_TOLERANCE_M = 0.001;
// A runtime edit of the scene document must reach the presentation stage.
const EDIT_PRIM = "/SandboxScene/Avatar";
const EDIT_ATTRIBUTE = "focalLength";
const EDITED_VALUE = 42.5;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["PresentationWorldStatus"], required_inputs: [] }
}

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
        && status.pose_failure == ()
        && status.posed_bodies == status.mirrored_bodies
        && status.pose_error_m != ()
        && status.pose_error_m < POSE_TOLERANCE_M
        && status.ease_alpha != ()
        && status.ease_alpha >= 0.0 && status.ease_alpha <= 1.0
        && status.eased_bodies + status.resting_bodies == status.mirrored_bodies
}

// Every forwarded scene transition that started has completed, none failed,
// the restart's start edge retired the mount it tore down, and the
// simulation lifecycle edge reached the presentation World.
fn transitions_settled(status) {
    status.transitions_started >= 1
        && status.transitions_completed == status.transitions_started
        && status.transitions_failed == 0
        && status.mounts_retired_at_transition >= 1
        && status.simulation_lifecycle != ()
}

fn unsettled(status) {
    let copy = status;
    copy.transitions_completed = 0;
    copy
}

fn displaced(status) {
    let copy = status;
    copy.pose_error_m = POSE_TOLERANCE_M * 10.0;
    copy
}

fn overeased(status) {
    let copy = status;
    copy.ease_alpha = 1.5;
    copy
}

fn describe(status) {
    if status == () { return "no status"; }
    status.to_string()
}

fn fail(message) {
    report_verdict([t_true(false, message)], "PRESENTATION WORLD", VERDICT_CHANNEL);
}

fn on_start(me, ctx) {
    this.generation = execution_context().generation.to_string();
    this.since = timestamp();
    this.phase = "follow";
    this.read = ();
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    let status = query("PresentationWorldStatus");
    let tick = clock_snapshot().sim_tick;

    if this.phase == "follow" {
        if !following(status, this.generation) {
            if this.since.elapsed > MAX_WAIT_SECONDS {
                this.phase = "done";
                fail("the presentation World did not follow generation " + this.generation
                    + " within " + MAX_WAIT_SECONDS + " s: " + describe(status));
            }
            return;
        }
        if this.generation != "1" {
            this.phase = "done";
            report_verdict([
                t_true(this.generation == "2",
                    "the gate followed generation 1, restarted, and followed generation "
                        + this.generation),
                t_true(status.scene_roots == 1,
                    "the restart retired the previous presentation mount: " + describe(status)),
                t_true(transitions_settled(status),
                    "the simulation's transition and lifecycle edges reached the presentation World: "
                        + describe(status)),
                t_true(!transitions_settled(unsettled(status)),
                    "a transition that started without completing does not satisfy the gate"),
                t_true(!following(status, "1"),
                    "a status of the current generation does not satisfy an older one"),
                t_true(!following(displaced(status), this.generation),
                    "a pose error above " + POSE_TOLERANCE_M + " m does not satisfy the gate"),
                t_true(!following(overeased(status), this.generation),
                    "an easing fraction outside [0, 1] does not satisfy the gate"),
                t_true(status.mirrored_bodies == status.snapshot_bodies
                        && status.snapshot_bodies > 0,
                    "every snapshot body is mirrored after the restart: " + describe(status)),
            ], "PRESENTATION WORLD", VERDICT_CHANNEL);
            return;
        }
        // The window World owns the stall command: the simulation routes it
        // and reports it pending until the presentation World answers.
        let rejected = cmd("StallPresentationWorld", #{ seconds: 0.0 });
        if rejected == () || rejected.status != "pending" {
            this.phase = "done";
            fail("the window-owned stall command was not routed: " + rejected);
            return;
        }
        this.command = rejected.id;
        this.phase = "await_reject";
        this.since = timestamp();
        return;
    }

    if this.phase == "await_reject" || this.phase == "await_accept" {
        let result = command_result(this.command);
        if result.status == "pending" {
            if this.since.elapsed > MAX_WAIT_SECONDS {
                this.phase = "done";
                fail("the presentation World never answered the routed stall command");
            }
            return;
        }
        if this.phase == "await_reject" {
            if result.status != "rejected" {
                this.phase = "done";
                fail("a zero-length presentation stall was not rejected: " + result);
                return;
            }
            let stall = cmd("StallPresentationWorld", #{ seconds: STALL_SECONDS });
            this.command = stall.id;
            this.phase = "await_accept";
            this.since = timestamp();
            return;
        }
        if result.status != "applied" {
            this.phase = "done";
            fail("StallPresentationWorld was not applied: " + result);
            return;
        }
        this.stalls_before = status.stalls_completed;
        this.phase = "await_stall";
        this.since = timestamp();
        return;
    }

    if this.phase == "await_stall" {
        if status.stalled != true {
            if this.since.elapsed > MAX_WAIT_SECONDS {
                this.phase = "done";
                fail("the presentation World never entered the stall: " + describe(status));
            }
            return;
        }
        this.stall_tick = tick;
        this.stall_updates = status.updates;
        this.stall_snapshot = status.snapshot_tick;
        this.phase = "stalled";
        return;
    }

    if this.phase == "stalled" {
        if tick < this.stall_tick + TICKS_DURING_STALL { return; }
        let held = status.stalled == true && status.updates == this.stall_updates
            && status.snapshot_tick == this.stall_snapshot;
        if !held {
            this.phase = "done";
            fail("the presentation World updated within " + TICKS_DURING_STALL
                + " simulation ticks of a " + STALL_SECONDS + " s stall, so the stall did not"
                + " cover them: " + describe(status));
            return;
        }
        this.phase = "recover";
        this.recover_from = tick;
        this.since = timestamp();
        return;
    }

    if this.phase == "recover" {
        let caught_up = status.stalled == false
            && status.stalls_completed > this.stalls_before
            && following(status, this.generation)
            && status.snapshot_tick > this.recover_from;
        if !caught_up {
            if this.since.elapsed > MAX_WAIT_SECONDS {
                this.phase = "done";
                fail("the presentation World did not recover from the stall: " + describe(status));
            }
            return;
        }
        // A replayable runtime edit travels to the presentation stage as an op.
        this.ops_before = status.stage_ops_applied;
        this.replacements_before = status.stage_replacements;
        let edit = runtime_edit(#{ SetAttribute: #{ edit_target: "@runtime@",
            path: EDIT_PRIM, name: EDIT_ATTRIBUTE, type_name: "float",
            value: EDITED_VALUE.to_string() } });
        if edit != "" {
            this.phase = "done";
            fail(edit);
            return;
        }
        this.phase = "await_edit";
        this.since = timestamp();
        return;
    }

    if this.phase == "await_edit" || this.phase == "await_removal" {
        if this.read == () {
            // The presentation World serves this query: query() cannot wait
            // for it, and request_query() answers on a later update.
            let blocking = query("ReadPresentationAttribute",
                #{ path: EDIT_PRIM, name: EDIT_ATTRIBUTE });
            if blocking == () || blocking.status != "rejected" {
                this.phase = "done";
                fail("a blocking read of a window-served query was not rejected: " + blocking);
                return;
            }
            let read = request_query("ReadPresentationAttribute",
                #{ path: EDIT_PRIM, name: EDIT_ATTRIBUTE });
            let first = query_answer(read);
            if first.status != "pending" {
                this.phase = "done";
                fail("the window-served attribute read was not routed: " + first);
                return;
            }
            this.read = read;
            return;
        }
        let result = query_answer(this.read);
        if result.status == "pending" { return; }
        this.read = ();
        let mirrored = if this.phase == "await_edit" {
            result.ok == true && result.data == EDITED_VALUE
                && status.stage_ops_applied > this.ops_before
                && status.stage_replacements == this.replacements_before
        } else {
            !(result.ok == true && result.data == EDITED_VALUE)
                && status.stage_replacements > this.replacements_before
        };
        if !mirrored || status.stage_error != () {
            if this.since.elapsed > MAX_WAIT_SECONDS || status.stage_error != () {
                this.phase = "done";
                fail("the presentation stage did not mirror the " + this.phase
                    + " edit: " + result + " " + describe(status));
            }
            return;
        }
        if this.phase == "await_removal" {
            this.phase = "await_missing";
            this.read = request_query("ReadPresentationAttribute",
                #{ path: EDIT_PRIM, name: "lunco:noSuchAttribute" });
            return;
        }
        // Removing the opinion projects from the authored document layer, so
        // the presentation World takes the simulation's live stage instead.
        let removal = runtime_edit(#{ RemoveAttribute: #{ edit_target: "@runtime@",
            path: EDIT_PRIM, name: EDIT_ATTRIBUTE } });
        if removal != "" {
            this.phase = "done";
            fail(removal);
            return;
        }
        this.phase = "await_removal";
        this.since = timestamp();
        return;
    }

    if this.phase == "await_missing" {
        let result = query_answer(this.read);
        if result.status == "pending" { return; }
        if result.status != "rejected" {
            this.phase = "done";
            fail("a read of a missing presentation attribute was not rejected: " + result);
            return;
        }
        this.phase = "done";
        let restart = cmd("RestartScene", #{ reset_document: false });
        if restart == () || restart.ok != true {
            fail("RestartScene was rejected: " + restart.error);
        }
    }
}

// Apply one op to the scene document's runtime layer; an empty string when it
// was admitted.
fn runtime_edit(op) {
    let prim = query("QueryUsdPrim", #{ path: EDIT_PRIM, attrs: [EDIT_ATTRIBUTE] });
    if prim == () || prim.doc_id == () {
        return "the scene document of " + EDIT_PRIM + " was not found: " + prim;
    }
    let result = cmd("ApplyUsdOp", #{ doc_id: prim.doc_id,
        parent_gen: prim.document_generation, op: op });
    if result == () || result.ok != true {
        return "the runtime edit was not admitted: " + result;
    }
    ""
}
