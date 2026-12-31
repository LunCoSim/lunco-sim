// A mission given as data: steps set and watch ports, open a joint, have names, and one that never ends is reported.
const ROOT = "/MissionTimeline";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [find_path(ROOT + "/Weight"), find_path(ROOT + "/Slide"), find_path(ROOT + "/Counter"), find_path(ROOT + "/SlideBody")],
       entity_writes: [find_path(ROOT + "/Slide"), find_path(ROOT + "/Counter"), find_path(ROOT + "/Latch"),
                       find_path(ROOT + "/Good"), find_path(ROOT + "/Stuck")],
       query_reads: ["ReadPorts"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.t = 0.0; this.asked = false; this.done = false; this.accepted = [];
    this.steps = []; this.late = []; this.complete = 0; this.failed = 0; this.far = 0.0; this.count = 0.0; this.bad = ();
    subscribe("TIMELINE_STEP"); subscribe("TIMELINE_TIMEOUT"); subscribe("TASK_COMPLETE"); subscribe("TASK_FAILED");
}

fn port(name, port_name) {
    let record = read_ports(find_path(ROOT + "/" + name), [port_name]);
    let v = ();
    if record != () && record.ports != () { v = record.ports[0].value; }
    v
}

fn on_event(me, evt, ctx) {
    switch evt.name {
        "TIMELINE_STEP" => {
            this.steps.push(evt.value);
            if evt.value == "Drop the weight" { this.far = port("Slide", "displacement"); }
        },
        "TIMELINE_TIMEOUT" => this.late.push(evt.value),
        "TASK_COMPLETE" => this.complete += 1,
        "TASK_FAILED" => this.failed += 1,
        _ => {}
    }
}

fn run(name, steps) {
    let timeline = #{ name: name, steps: steps };
    if name == "Good" { timeline.step_port = ROOT + "/Counter.displacement"; }
    let reply = cmd("RunTimeline", #{ target: find_path(ROOT + "/" + name), timeline: timeline });
    this.accepted.push(reply != () && reply.ok == true);
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.t += dt();
    if this.t > 0.5 && !this.asked {
        this.asked = true;
        this.run("Good", [
            #{ name: "Move the slide", set_ports: ROOT + "/Slide", ports: #{ displacement: 1.0 } },
            #{ wait_ports: [[ROOT + "/Slide.displacement", ">", 0.9], [ROOT + "/Slide.displacement", "<=", 1.1]], hold: 0.5, timeout: 20.0 },
            #{ name: "Drop the weight", release: ROOT + "/Latch" },
            #{ wait_ports: [[ROOT + "/Weight.position_y", "<", 4.0]], timeout: 10.0 },
        ]);
        this.run("Stuck", [
            #{ name: "Never", wait_ports: [[ROOT + "/Slide.displacement", ">", 5.0]], timeout: 2.0 },
            #{ name: "Must not start", wait: 0.1 },
        ]);
        // Rejected before anything runs.
        this.bad = cmd("RunTimeline", #{ target: find_path(ROOT + "/Stuck"),
            timeline: #{ steps: [#{ wait: 1.0, timeout: -1.0 }] } });
    }
    let n = port("Counter", "displacement"); if n != () && n > this.count { this.count = n; }
    if this.t < 14.0 && !(this.complete > 0 && this.failed > 0 && this.count > 1.8) { return; }
    this.done = true;
    import "lunco://scripting/lib/shot_list.rhai" as shots;
    let views = #{
        Slide: #{ camera: ROOT + "/Cam", eye_on: ROOT + "/SlideBody", eye: [0.0, 1.0, 5.0], eye_rate: [0.0, 0.5, 0.0], look_on: ROOT + "/SlideBody", look: [0.0, 0.0, 0.0] },
        Round: #{ camera: ROOT + "/Cam", orbit: #{ radius: 10.0, angle: 0.0, turn: PI() / 4.0, height: 2.0 }, look: [0.0, 1.0, 0.0] },
    };
    let cuts = [
        #{ view: "Slide", steps: ["Move the slide"], to: 3.0 },
        #{ view: "Slide", steps: ["Drop the weight"], when: [[ROOT + "/Slide.displacement", "<", 0.0]] },
        #{ view: "Round" },
    ];
    let slide = shots::place(views.Slide, 2.0, 0.0, [0.0, 0.0, 0.0], ());
    let round = shots::place(views.Round, 2.0, 0.0, [100.0, 0.0, 0.0], ());
    // A camera on the ground that looks north, 10 m ahead, and one on a body turned a quarter about Y.
    let ahead = [0.0, 0.0, -10.0]; let here = [0.0, 0.0, 0.0];
    let legs = shots::shaken_as(here, ahead, #{ shake_x_m: 0.01, shake_y_m: 0.0, turn_x_deg: 1.0, turn_y_deg: 0.0 }, ());
    let hull = shots::shaken_as(here, ahead, #{ shake_x_m: 0.01, shake_y_m: 0.0, shake_z_m: 0.0, turn_x_deg: 0.0, turn_z_deg: 0.0 }, [0.0, 0.70710678, 0.0, 0.70710678]);
    let still = shots::shaken(here, ahead, ROOT + "/NoSuchModel", ());
    let at = world_pos(find_path(ROOT + "/SlideBody"));
    print("[timeline] shots " + slide + " " + round);
    print("[timeline] " + this.steps + " late " + this.late + " slide " + this.far + " counter " + this.count + " after " + this.t + " s");
    report_verdict([
        t_true(this.accepted == [true, true], "both timelines are accepted"),
        t_true(this.bad != () && this.bad.ok == false, "a negative time limit is refused"),
        t_true(this.steps.contains("Move the slide") && this.steps.contains("Drop the weight"), "each named step is announced, got " + this.steps),
        t_true(this.far != () && this.far > 0.9, "the weight is held until the slide has arrived, it was at " + this.far),
        t_true(port("Weight", "position_y") < 4.0, "the latch opened and the weight fell"),
        t_true(this.complete == 1, "the good timeline completes once, got " + this.complete),
        t_true(this.late == ["Never"], "the step that does not end is reported by name, got " + this.late),
        t_true(this.failed == 1 && !this.steps.contains("Must not start"), "that timeline ends there"),
        t_true(this.count > 1.8, "the step number reaches the port, got " + this.count),
        t_true(shots::problems(views, cuts) == [], "a good shot list has no problems, got " + shots::problems(views, cuts)),
        t_true(shots::problems(#{ A: #{ camera: "/A" } }, [#{ view: "B", form: 1.0 }]).len() == 3, "a view without a place, an unknown view and an unknown field are told"),
        t_true([shots::choose(cuts, "Move the slide", 1.0), shots::choose(cuts, "Move the slide", 3.0), shots::choose(cuts, "Drop the weight", 0.0)]
            == ["Slide", "Round", "Round"], "step, time and ports choose the shot"),
        t_true((slide.eye[1] - slide.look[1] - 2.0).abs() < 0.001 && (slide.look[0] - at[0]).abs() < 0.01, "a view goes with its prim, got " + slide),
        t_true((round.eye[0] - 110.0).abs() < 0.001 && round.eye[2].abs() < 0.001 && round.look == [100.0, 1.0, 0.0], "a view goes round the origin, got " + round),
        t_true((legs.eye[0] - 0.01).abs() < 1.0e-9 && (legs.look[1] - 0.1745).abs() < 0.001, "a camera on the ground shakes to its right and nods up, got " + legs),
        t_true((hull.eye[2] + 0.01).abs() < 1.0e-6 && hull.eye[0].abs() < 1.0e-6, "a camera on a body shakes in the body's axes, got " + hull),
        t_true(still.eye == here && still.look == ahead, "without a model's values it stands still, got " + still),
    ], "MISSION TIMELINE", "MISSION_TIMELINE");
}
