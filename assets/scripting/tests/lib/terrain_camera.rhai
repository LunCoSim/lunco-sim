// Terrain rows carry raw ECS output/source identities, independently of API ids.
fn main_cover(status, camera, source) {
    if camera == () || status.viewport_camera != camera { return (); }
    let selected = ();
    for row in status.camera_cover {
        if row.camera == camera && (source == () || row.source == source) {
            if selected != () { throw "main viewport terrain cover is ambiguous"; }
            selected = row;
        }
    }
    selected
}

fn above_ground(camera, tolerance) {
    camera != () && camera.collision_radius_m != () && camera.collision_skin_m != ()
        && camera.clearance_m >= max(0.0, camera.collision_radius_m + camera.collision_skin_m - tolerance)
}

// The clearance of a camera that rests on level ground, and its tolerance.
fn resting_clearance(cover) { cover.collision_radius_m + cover.collision_skin_m }

fn clearance_tolerance(camera) {
    max(0.005, 4.0 * get(camera, "CameraCollisionEnvelope.sweep_tolerance_m"))
}

fn settled(status, cover) { cover != () && cover.ready && status.stream.pending == 0 }

fn hold(camera, intent, held) {
    let result = cmd("SimulateIntent", #{ intent: intent, held: held, target: camera });
    if cmd_refused(result) { throw intent + " was rejected: " + result; }
}

fn distance(a, b) {
    let dx = a[0] - b[0]; let dy = a[1] - b[1]; let dz = a[2] - b[2];
    sqrt(dx * dx + dy * dy + dz * dz)
}
