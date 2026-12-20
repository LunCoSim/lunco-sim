// @timing presentation
// The navigation body owns the touchdown reference. Its visual footprint is
// a disposable surface annotation, prepared by the shared curve-view owner.
fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [me,
        find_path(usd_path(me) + "/SurfaceMark/Geometry")], entity_writes: [],
      query_reads: ["QueryUsdPrim", "TerrainHeight", "GroundHeight", "InspectUsdCurveView", "SceneCameraAudit"],
      required_inputs: []}
}

// The footprint radius is authored on the marker's Dome. The record's doc_id
// is () until the mounted stage is associated with its document.
fn footprint_source(path) {
    let source = query("QueryUsdPrim", #{path: path + "/Dome", attrs: ["radius"]});
    if source == () || source.ok == false || source.attrs.radius == ()
        || !source.attrs.radius.is_finite() || source.attrs.radius <= 0.0 {
        throw "Landing annotation requires a finite positive authored footprint radius";
    }
    source
}

fn on_start(me, ctx) {
    subscribe("usd.document.projected");
    this.path = usd_path(me);
    this.rendered = ();
    let source = footprint_source(this.path);
    // A stage can be mounted before its document association; the matching
    // projection event binds the annotation to that document.
    this.doc = source.doc_id;
    this.radius = source.attrs.radius;
    this.root = this.path + "/SurfaceMark";
    this.curve = this.root + "/Geometry";
    this.refresh = this.doc != ();
}

fn on_event(me, evt, ctx) {
    if evt.name != "usd.document.projected" || evt.value == () {return;}
    if this.doc == () {
        let source = footprint_source(this.path);
        if source.doc_id == () || ("" + source.doc_id) != ("" + evt.value.doc_id) {return;}
        this.doc = source.doc_id;
        this.refresh = true;
        return;
    }
    if evt.value.doc_id != this.doc {return;}
    for path in evt.value.changed_prim_paths {
        if path == this.path {this.refresh = true;}
    }
}

// The window owns the cameras and curve views, so it answers on a later frame.
fn host_audited(me) {
    if this.rendered != () {return true;}
    let audit = this.window_query("audit", "SceneCameraAudit", #{});
    if audit == () {return false;}
    if audit.ok == false || audit.candidates == () {throw "Landing annotation host audit unavailable";}
    this.rendered = false;
    for camera in audit.candidates {
        if camera.render_camera == true {this.rendered = true;}
    }
    true
}

fn submit(me) {
    if !this.rendered {return true;}
    let root = find_path_in_document(this.doc, this.root);
    let curve = find_path_in_document(this.doc, this.curve);
    if root < 0 || curve < 0 {return false;}
    // USD identity precedes asynchronous mesh and material projection.
    if get(curve, "PbrLook") == () {return false;}
    let pose = world_pos3(me);
    let rotation = world_rotation_quat(me);
    if pose == () || rotation == () {throw "Landing annotation frame is unavailable";}
    let terrain = query("TerrainHeight", #{x: pose.x, z: pose.z});
    let ground = if terrain != () && terrain.found == true {terrain.height} else {
        let hit = query("GroundHeight", #{x: pose.x, z: pose.z, from: pose.y});
        if hit == () || hit.hit != true {return false;}
        hit.height
    };
    if ground == () || !ground.is_finite() {throw "Landing annotation support is invalid";}
    let points = [];
    // A closed stroke of width radius around a half-radius circle fills the
    // footprint. Terrain fragments supply its elevation and occlusion.
    for i in 0..65 {
        let angle = to_float(i) * 6.283185307179586 / 64.0;
        let world = vec3(pose.x + this.radius * 0.5 * cos(angle), ground,
            pose.z + this.radius * 0.5 * sin(angle));
        let local = qrot(quat_inverse(rotation), world - pose);
        points.push([local.x, local.y, local.z]);
    }
    let result = this.window_command("update", "UpdateUsdCurveView", #{doc_id: this.doc,
        root_entity_id: root, curve_entity_id: curve, points: points, width_m: this.radius});
    if result == () {return false;}
    if result.ok != true {throw "Landing annotation projection failed: " + result;}
    true
}

fn published(me) {
    if !this.rendered {return true;}
    let curve = find_path_in_document(this.doc, this.curve);
    if curve < 0 {return false;}
    let view = this.window_query("view", "InspectUsdCurveView", #{doc_id: this.doc, entity_id: curve});
    if view == () || view.state == "pending" {return false;}
    if view.state != "ready" {throw "Landing annotation publication failed: " + view;}
    true
}

fn publication_task() {
    par_race([
        seq([wait_until(Fn("host_audited")),
            wait_until(Fn("submit")),
            wait_until(Fn("published")),
            once(|m| {if this.rendered {emit("landing_annotation_ready", #{path: this.path});} true})]),
        seq([wait(30.0), once(|m| {throw "Landing annotation support/publication timed out";})]),
    ])
}

fn task(me, ctx) {
    forever(seq([
        wait_until(|m| this.refresh),
        once(|m| {this.refresh=false;this.radius=footprint_source(this.path).attrs.radius;true}),
        publication_task(),
    ]))
}
