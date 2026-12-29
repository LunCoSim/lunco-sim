// ── Objectives: a DECLARATIVE mission (KSP-contract style) ────────────────────
//
// A task DOES things; a mission WATCHES — a set of objectives, each a completion
// condition (not imperative steps), evaluated every tick. Objectives can require
// others (branching/unlock), dwell (hold the condition N seconds), fail on a
// condition, and fire on_complete. The engine emits OBJECTIVE_COMPLETE(id) /
// OBJECTIVE_FAILED(id) and MISSION_COMPLETE / MISSION_FAILED. Declare by defining
// `fn mission(me, ctx)` (sugar, auto-run) or assigning `this.mission` in on_start:
//
//   fn mission(me, ctx) {
//       [
//           objective("reach_base", #{ done: |m| arrived(m, BASE), dwell: 3.0,
//                                      on_complete: |m| emit("AT_BASE", 1) }),
//           objective("sample", #{ requires: ["reach_base"],
//                                  done: |m| has_sample(m),
//                                  fail: |m| get(m, "Battery.level") < 0.1 }),
//       ]
//   }
// A scenario may run a `task` (behaviour) AND a `mission` (success tracking).

/// One objective. `spec` keys (all optional but usually `done` or
/// `requires_event`): `text` (human label for the HUD, defaults to `id`), `done`
/// (|m| bool completion), `requires_event` (event NAME whose arrival completes
/// the objective — e.g. `"cmd:AcquireControl"` to advance when the user acquires
/// a vessel; latched, so it may combine with `done`), `requires_event_source`
/// (optional entity path that must emit the event), `dwell` (secs the condition
/// must hold), `fail` (|m| bool failure), `requires` (array of objective ids that
/// must complete first), `on_complete` (|m| side-effect when it completes).
fn objective(id, spec) {
    #{
        id: id,
        text: if spec.text != () { spec.text } else { id },
        done: spec.done,
        requires_event: spec.requires_event,
        requires_event_source: spec.requires_event_source,
        dwell: spec.dwell,
        fail: spec.fail,
        requires: if spec.requires != () { spec.requires } else { [] },
        on_complete: spec.on_complete,
        state: "pending",   // pending → active → complete | failed
        t0: (),             // dwell entry time
        __evfired: false,   // requires_event latch (event seen at least once)
    }
}

/// True if any buffered event this tick has name `want` and, when supplied, was
/// emitted by the entity at `source_path`.
fn __obj_saw_event(me, evs, want, source_path) {
    let source = if source_path != () { find_path_in_stage(me, source_path) } else { () };
    for e in evs {
        if e.name == want && (source_path == () || e.source == source) { return true; }
    }
    false
}

/// State of objective `id` within mission list `m`, or () if absent.
fn __obj_state(m, id) {
    for o in m { if o.id == id { return o.state; } }
    ()
}

/// True once every id in `requires` is complete.
fn __obj_ready(m, requires) {
    for rid in requires { if __obj_state(m, rid) != "complete" { return false; } }
    true
}

/// Advance one ACTIVE objective: fail check → completion (with optional dwell).
/// Completion requires the `done` closure (if any) AND the `requires_event`
/// latch (if any); an objective with neither completes immediately (narration).
fn __advance_objective(me, o, now, progress) {
    if o.fail != () && o.fail.call(me) {
        o.state = "failed";
        if progress != () && progress.save { mission_checkpoint_write(progress.id, "objective:" + o.id, "failed"); }
        emit("OBJECTIVE_FAILED", o.id);
        return o;
    }
    let met = o.done == () || o.done.call(me);
    if o.requires_event != () { met = met && (o.__evfired == true); }
    if !met { o.t0 = (); return o; }          // condition broke → reset dwell
    if o.dwell != () {
        if o.t0 == () { o.t0 = now; }
        if (now - o.t0) < o.dwell { return o; }
    }
    o.state = "complete";
    if progress != () && progress.save { mission_checkpoint_write(progress.id, "objective:" + o.id, "complete"); }
    emit("OBJECTIVE_COMPLETE", o.id);
    if o.on_complete != () { o.on_complete.call(me); }
    o
}

/// Tick one objective: latch any matching event, unlock from pending when its
/// requires are met, then advance if active. Returns the updated objective.
fn __tick_objective(me, o, m, now, evs, progress) {
    if o.state == "complete" || o.state == "failed" { return o; }
    if o.state == "pending" && __obj_ready(m, o.requires) { o.state = "active"; }
    // Events only belong to an objective after its prerequisites unlock. An
    // early global event must not be latched and replayed as a later success.
    if o.state == "active" {
        if o.requires_event != () && __obj_saw_event(me, evs, o.requires_event, o.requires_event_source) { o.__evfired = true; }
        o = __advance_objective(me, o, now, progress);
    }
    o
}

/// Mission roll-up as `#{ all_done, any_failed }`. PURE (no `this`): the runtime
/// binds `this` only in the directly-called driver, not in functions it calls, so
/// the MISSION_COMPLETE/FAILED emit + one-shot guard live in `__run_mission`.
fn __mission_status(m) {
    let all_done = true;
    let any_failed = false;
    for o in m {
        if o.state == "failed" { any_failed = true; }
        if o.state != "complete" { all_done = false; }
    }
    #{ all_done: all_done, any_failed: any_failed }
}

/// Engine driver — evaluate `this.mission` once per fixed step alongside the
/// native task tree; no-op when no mission was declared. `evs` is the transient
/// name/source projection from the native scenario event buffer; it is not copied
/// into persistent `this` state. Emits MISSION_COMPLETE / MISSION_FAILED once
/// when the mission resolves.
fn __run_mission(me, evs, ctx) {
    if this.mission == () || this.__mission_ready != true { return; }
    let now = elapsed_seconds();
    let m = this.mission;
    let progress = this.__mission_progress;
    for i in 0..m.len() {
        m[i] = __tick_objective(me, m[i], m, now, evs, progress);
    }
    this.mission = m;
    // Auto-publish the objectives checklist to the tutorial HUD when it changes,
    // so a declarative `mission(me, ctx)` renders on screen with no extra scripting.
    let hud = __mission_hud(m);
    if this.__hud_obj != hud { this.__hud_obj = hud; cmd("SetObjectives", #{ text: hud }); }
    let s = __mission_status(m);
    if this.__mission_done != true {
        if s.any_failed { this.__mission_done = true; emit("MISSION_FAILED", 0); }
        else if s.all_done { this.__mission_done = true; emit("MISSION_COMPLETE", 0); }
    }
}

/// Format a mission's objectives into the HUD checklist block (glyph per state).
fn __mission_hud(m) {
    let out = "";
    for o in m {
        if out != "" { out += "\n"; }
        out += __obj_glyph(o.state) + " " + o.text;
    }
    out
}

/// Restore only terminal objective transitions. Dwell timers and event latches
/// are deliberately transient: replaying an event or pretending a partially
/// held condition survived a restart would make a mission non-deterministic.
fn __restore_mission(id, m) {
    for i in 0..m.len() {
        let saved = mission_checkpoint_read(id, "objective:" + m[i].id);
        if saved == () { continue; }
        if saved != "complete" && saved != "failed" {
            throw "Invalid saved state for objective " + m[i].id + ": " + saved;
        }
        m[i].state = saved;
    }
    m
}

/// Engine driver — called once after setup; seeds `this.mission` from a user
/// `mission(me, ctx)` if defined and not already set. A mission may define
/// `mission_progress()` to opt into saving or restoring terminal objectives.
fn __init_mission(me, ctx) {
    if this.__mission_ready == true { return; }
    if this.mission == () && is_def_fn("mission", 2) { this.mission = mission(me, ctx); }
    if this.mission != () {
        if is_def_fn("mission_progress", 0) {
            let progress = mission_progress();
            if type_of(progress) != "map" || type_of(progress.id) != "string"
                || type_of(progress.save) != "bool"
                || type_of(progress.restore) != "bool" {
                throw "mission_progress() requires a nonempty id and boolean save and restore fields";
            }
            let id = progress.id;
            id.trim();
            if id == "" { throw "mission_progress() requires a nonempty id"; }
            this.__mission_progress = progress;
            if progress.restore { this.mission = __restore_mission(progress.id, this.mission); }
        }
        let s = __mission_status(this.mission);
        if s.all_done || s.any_failed { this.__mission_done = true; }
    }
    this.__mission_ready = true;
}

// ── Timeline (Layer 2: a mission as DATA, interpreted onto Layer 1) ──────────
//
// Layer 1 steps carry rhai CLOSURES; a TIMELINE step is pure DATA (a map of
// fields), so a whole mission is serialisable — authorable as a `const`, stored
// in the Twin, or driven over the API by `RunTimeline` (which generates the
// generic task tree below). `compile_timeline` lowers data steps to explicit
// task leaves once in the task declaration; the native task kernel owns
// progression.
//
// Data step vocabulary. The command boundary requires exactly one of these
// operation words per step; that operation word is the discriminator, not an
// inferred combination of optional fields:
//   #{ move_to: [x,y,z], speed: 1.0, radius: 2.0 }  drive until arrived (speed/radius optional)
//   #{ move_to_entity: "/path", speed, radius }   drive to another entity, tracked live
//   #{ possess: "/path" }                         take control of a vessel (AcquireControl)
//   #{ brake: true, secs: 1.0 }                   hold the brake for N seconds
//   #{ cmd: "Name", params: #{...} }              fire any command once, then advance
//   #{ emit: "NAME", value: v }                   emit a telemetry marker once
//   #{ wait: 5.0 }                                dwell N seconds
//   #{ wait_event: "NAME" }                       hold until an event arrives
//   #{ set_ports: "/path", ports: #{ doors: 1.0 } }  write inputs of one prim together
//   #{ wait_ports: [["/path.port", ">", 0.5]], hold: 0.0 }
//                                                 hold until every condition is true, and stays
//                                                 so for `hold` seconds; < <= > >= are known.
//                                                 `or_ports` is a second list that is enough too
//   #{ release: "/path/of/a/Joint" }              open a strap, latch or hitch
// Every step may add `name: "Doors"`: TIMELINE_STEP is sent with it when the step
// starts. Every step may add `timeout: 30.0` (simulated seconds): a step that is
// not done by then sends TIMELINE_TIMEOUT with its name and the timeline ends as
// failed. A write or release that LunCoSim rejects also ends it, with
// TIMELINE_REJECTED.
// Any drive/brake step may add `subject: "/path"` to act on that entity instead
// of the timeline's host (so one scenario can orchestrate a separate vessel).
// A timeline may name a `step_port: "/Prim/Path.port"`, an input that receives the
// number of the running step (from 1), for displays, recordings and other models.
// Unknown steps are rejected by the Rust command boundary before execution.
//
// `RunTimeline` owns progression internally. Scenario rhai supplies declarative
// steps and reacts to events; it does not install a per-tick hook.

/// Resolve a step's subject entity: an explicit `subject` path, else host `m`.
fn timeline_subject(m, s) {
    if s.subject == () { return m; }
    let g = find(s.subject);
    if g != () { return g; }
    emit("TIMELINE_INVALID_SUBJECT", s.subject);
    ()
}

/// Enumerate the operation words present on one data step. A timeline step is
/// a tagged union: exactly one operation word is required. This check is shared
/// by authored timelines and generated `RunTimeline` data, so the direct Rhai
/// path cannot silently choose a branch because two fields happen to be set.
fn __timeline_operations(s) {
    let out = [];
    if s.move_to != () { out.push("move_to"); }
    if s.move_to_entity != () { out.push("move_to_entity"); }
    if s.possess != () { out.push("possess"); }
    if s.brake != () { out.push("brake"); }
    if s.cmd != () { out.push("cmd"); }
    if s.emit != () { out.push("emit"); }
    if s.wait != () { out.push("wait"); }
    if s.wait_event != () { out.push("wait_event"); }
    if s.set_ports != () { out.push("set_ports"); }
    if s.wait_ports != () { out.push("wait_ports"); }
    if s.release != () { out.push("release"); }
    out
}

/// Split `/Prim/Path.port` into the prim's path and the port's name.
fn __timeline_port(text) {
    let at = if type_of(text) == "string" { text.index_of(".") } else { -1 };
    if at < 2 { throw "timeline port must be written as /Prim/Path.port, got " + text; }
    #{ prim: text.sub_string(0, at), port: text.sub_string(at + 1) }
}

/// The live prim a step reads or writes. A simulation script may only touch what
/// it has declared; a timeline declares it from its data when it gets there.
fn __timeline_prim(path, writes) {
    let id = find_path(path);
    if id == () || id <= 0 || execution_context().clock != "simulation" { return id; }
    if writes { track_entity_write(id); } else { track_entity_read(id); }
    id
}

/// Value of `"/Prim/Path.port"`, or () while it has none. A joint has a commanded
/// and a measured `angle`: the measured one counts.
fn port_value(text) {
    let at = __timeline_port(text);
    let id = __timeline_prim(at.prim, false);
    if id == () || id <= 0 { return (); }
    let record = read_ports(id, [at.port]);
    let v = ();
    if record != () && record.ports != () {
        for p in record.ports { if v == () || p.direction != "in" { v = p.value; } }
    }
    v
}

/// Does `[ "/Prim/Path.port", ">", value ]` hold now? A port that is not there yet does not.
fn __timeline_condition(c) {
    if type_of(c) != "array" || c.len() != 3 { throw "timeline condition must be [port, comparison, value]"; }
    let v = port_value(c[0]);
    if v == () { return false; }
    switch c[1] {
        "<" => v < c[2], "<=" => v <= c[2], ">" => v > c[2], ">=" => v >= c[2],
        _ => throw "timeline condition does not know the comparison " + c[1]
    }
}

/// True when a command was accepted; else say which one was not, which ends the timeline.
fn __timeline_accepted(what, reply) {
    if reply != () && reply.ok == true { return true; }
    print("timeline: " + what + " was rejected: " + reply);
    emit("TIMELINE_REJECTED", what);
    false
}

/// Say which step starts, and write its number to the timeline's port.
fn __timeline_announce(name, number, step_port) {
    emit("TIMELINE_STEP", name);
    if step_port == () { return; }
    let at = __timeline_port(step_port);
    write_ports(__timeline_prim(at.prim, true), [[at.port, number]]);
}

fn __timeline_late(label, limit) {
    print("timeline: step '" + label + "' was not done in " + limit + " s");
    emit("TIMELINE_TIMEOUT", label);
}

/// End `body` as failed when it takes longer than `limit` seconds. The watch runs
/// beside it: a parallel group fails as soon as one part fails.
fn __timeline_limited(label, body, limit) {
    let finished = false;
    let begin = once(|m| { finished = false; });
    let end = once(|m| { finished = true; });
    let over = par_race([wait(limit), wait_until(|m| finished)]);
    let verdict = check(|m| { if !finished { __timeline_late(label, limit); } finished });
    let work = seq([begin, body, end]);
    let watch = seq([over, verdict]);
    par_all([work, watch])
}

/// Give a step its name and its time limit.
fn __timeline_framed(s, leaf, number, step_port) {
    let name = s.name;
    let body = leaf;
    if name != () {
        let announce = once(|m| __timeline_announce(name, number, step_port));
        body = seq([announce, leaf]);
    }
    if s.timeout == () { return body; }
    let label = if name != () { name } else { __timeline_operations(s)[0] };
    __timeline_limited(label, body, s.timeout)
}

/// Whether all conditions, each `["/Prim/Path.port", ">", value]`, hold now.
fn ports_hold(conditions) {
    for c in conditions { if !__timeline_condition(c) { return false; } }
    true
}

/// Lower ONE data step to an explicit task leaf (closures capture its fields).
fn timeline_step(s) {
    let ops = __timeline_operations(s);
    if ops.len() == 0 { throw "timeline step requires one operation word"; }
    if ops.len() != 1 { throw "timeline step requires exactly one operation word"; }

    if s.move_to != () {
        let wp  = s.move_to;
        let spd = if s.speed  != () { s.speed  } else { 1.0 };
        let rad = if s.radius != () { s.radius } else { 2.0 };
        return step(
            |m| { let subject = timeline_subject(m, s); if subject != () { nav_to(subject, wp, spd, rad); } },
            |m| { let subject = timeline_subject(m, s); subject != () && arrived(subject, wp, rad) });
    }
    if s.move_to_entity != () {
        let tgt = s.move_to_entity;
        let spd = if s.speed  != () { s.speed  } else { 1.0 };
        let rad = if s.radius != () { s.radius } else { 2.0 };
        return step(
            |m| {
                let subject = timeline_subject(m, s);
                let g = find(tgt);
                if subject != () && g != () { nav_to(subject, world_pos(g), spd, rad); }
            },
            |m| {
                let subject = timeline_subject(m, s);
                let g = find(tgt);
                subject != () && g != () && arrived(subject, world_pos(g), rad)
            });
    }
    if s.possess != () {
        let tgt = s.possess;
        return once(|m| cmd("AcquireControl", #{ target: find(tgt) }));
    }
    if s.brake != () {
        let secs = if s.secs != () { s.secs } else { 1.0 };
        return act_for(
            |m| { let subject = timeline_subject(m, s); if subject != () { brake(subject); } },
            secs
        );
    }
    if s.cmd != () {
        let name = s.cmd;
        let params = if s.params != () { s.params } else { #{} };
        return once(|m| cmd(name, params));
    }
    if s.emit != () {
        let name = s.emit;
        let val = s.value;
        return once(|m| emit(name, val));
    }
    if s.wait != () { return wait(s.wait); }
    if s.wait_event != () { return wait_for(s.wait_event); }
    if s.set_ports != () {
        if type_of(s.ports) != "map" { throw "timeline set_ports needs a map `ports`"; }
        let path = s.set_ports;
        let ports = s.ports;
        let writes = [];
        for name in ports.keys() { writes.push([name, ports[name]]); }
        return check(|m| __timeline_accepted("set_ports " + path, write_ports(__timeline_prim(path, true), writes)));
    }
    if s.wait_ports != () {
        for c in s.wait_ports { __timeline_port(c[0]); }
        if s.or_ports != () { for c in s.or_ports { __timeline_port(c[0]); } }
        let hold = if s.hold != () { s.hold } else { 0.0 };
        let since = ();
        return wait_until(|m| {
            if !ports_hold(s.wait_ports) && (s.or_ports == () || !ports_hold(s.or_ports)) { since = (); return false; }
            let now = clock_snapshot().world_sim_s;
            if since == () { since = now; }
            now - since >= hold
        });
    }
    if s.release != () {
        return check(|m| __timeline_accepted("release " + s.release,
            cmd("DetachJoint", #{ target: __timeline_prim(s.release, true), intent: "Interactive" })));
    }
    throw "timeline step operation is not implemented"
}

/// Lower a whole data timeline (array of data steps) to task leaves. Call ONCE
/// in `task(me, ctx)` and return the tree to the native task kernel.
fn compile_timeline(steps) { compile_timeline(steps, ()) }

/// The same, with an input (`/Prim/Path.port`, or `()`) that receives the number
/// of the running named step, counted from 1.
fn compile_timeline(steps, step_port) {
    let out = []; let number = 0;
    for s in steps {
        if s.name != () { number += 1; }
        out.push(__timeline_framed(s, timeline_step(s), number, step_port));
    }
    out
}
