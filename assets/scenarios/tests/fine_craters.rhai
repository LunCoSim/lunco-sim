// Small craters that the terrain shader draws are in the ground that wheels touch.
//
// The rover drives over ground with craters of about its wheel's size. On its way the height that is drawn (the
// terrain's own function, which the shader shades) is compared with the height a ray meets in the contact ground.
const ROOT = "/FineCratersTest";

fn simulation_dependencies(me, ctx) {
    let rover = find_path(ROOT + "/Rover");
    #{ modelica_entities: [rover], entity_reads: [rover], entity_writes: [rover],
       query_reads: ["QueryPhysicsState", "ReadPorts", "TerrainHeight", "Raycast"], required_inputs: [] }
}
fn on_start(me, ctx) {
    this.t = 0.0; this.done = false; this.count = 0; this.off = 0.0; this.sum = 0.0;
    this.low = 1.0e9; this.high = -1.0e9; this.nose = [1.0, -1.0]; this.spring = [1.0, 0.0]; this.start = ();
}
fn on_tick(me, ctx) {
    if this.done { return; }
    this.t += dt();
    if this.t < 2.0 { return; }
    let rover = find_path(ROOT + "/Rover");
    drive(rover, 0.4, 0.0);
    let p = world_pos(rover); let f = world_forward(rover);
    if this.start == () { this.start = p; }
    if f[1] < this.nose[0] { this.nose[0] = f[1]; }
    if f[1] > this.nose[1] { this.nose[1] = f[1]; }
    for c in query("QueryPhysicsState", #{ id: rover }).wheel_contacts {
        let q = c.suspension_compression_m;
        if q < this.spring[0] { this.spring[0] = q; }
        if q > this.spring[1] { this.spring[1] = q; }
    }
    // A row of points across the way, ahead of the rover.
    for k in 0..5 {
        let side = -1.2 + 0.6*k;
        let x = p[0] + 2.6*f[0] - side*f[2]; let z = p[2] + 2.6*f[2] + side*f[0];
        let drawn = query("TerrainHeight", #{ x: x, z: z });
        let hit = query("Raycast", #{ origin: [x, p[1] + 3.0, z], dir: [0.0, -1.0, 0.0], max: 8.0 });
        if drawn == () || drawn.found != true || hit == () || hit.hit != true { continue; }
        let d = (drawn.height - hit.point[1]).abs();
        this.count += 1; this.sum += d;
        if d > this.off { this.off = d; }
        if drawn.height < this.low { this.low = drawn.height; }
        if drawn.height > this.high { this.high = drawn.height; }
    }
    if this.t < 14.0 { return; }
    this.done = true;
    let way = ((p[0] - this.start[0])*(p[0] - this.start[0]) + (p[2] - this.start[2])*(p[2] - this.start[2])).sqrt();
    let pitch = (this.nose[1] - this.nose[0])*57.3; let travel = this.spring[1] - this.spring[0];
    print("[craters] " + this.count + " places compared, drawn and contact height differ by at most " + this.off + " m, mean " + this.sum/this.count + " m; drawn relief " + (this.high - this.low) + " m; drove " + way + " m, pitch range " + pitch + " deg, springs moved " + travel + " m");
    report_verdict([
        t_true(this.count > 1000, "the contact ground was met ahead of the rover"),
        t_true(this.high - this.low > 0.08, "there are craters on the way"),
        t_true(this.off < 0.02, "the contact ground has the drawn shape, largest difference " + this.off + " m"),
        t_true(way > 4.0, "the rover drives, " + way + " m"),
        t_true(pitch > 2.0, "the rover pitches in the craters, " + pitch + " deg"),
        t_true(travel > 0.01, "its springs move, " + travel + " m")
    ], "FINE CRATERS", "FINE_CRATERS");
}
