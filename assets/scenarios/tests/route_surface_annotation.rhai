// A route over a terrain is painted on it.
// Pause the explicit view writer while checking disposable publication; restore its pause state.
// Leaves authored route facts unchanged.
const TEST_KIND = "editor";
const ROUTE = "/CameraFlatTerrain/Route";
// A program runs on the prim that holds it.
const VIEW_OWNER = ROUTE;
import "lunco://scripting/tools/waypoint_editor" as waypoint_editor;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [find_path(VIEW_OWNER)], entity_writes: [find_path(VIEW_OWNER)],
       query_reads: ["QueryUsdPrim", "QueryUsdPrims", "ResolveUsdTarget", "InspectSceneViewObject", "InspectUsdCurveView", "ScriptInspect", "ReadExposures"],
       required_inputs: [] }
}

fn on_start(me, ctx) {
    this.done = false;
    this.ready = false;
    this.last = ();
    this.checks = [];
    this.view_owner = ();
}

// The route's own program draws the ribbon first. Answers `false` until it has.
fn take_over_the_view() {
    let writer = query("ScriptInspect", #{ target: find_path(VIEW_OWNER) });
    if writer == () || writer.scripted != true { return false; }
    let owner = query("QueryUsdPrim", #{ path: ROUTE });
    if owner == () || owner.doc_id == () { throw "route document is unavailable: " + owner.to_string(); }
    let route = waypoint_editor::route_positions(owner.doc_id, ROUTE);
    if route.ok != true || route.points.len() < 2 { throw "gate needs at least two authored route points"; }
    this.doc = owner.doc_id;
    this.route_path = ROUTE;
    this.points = route.points;
    this.paths = route.paths;
    this.curve = waypoint_editor::ribbon_entity(this.doc, this.route_path);
    if this.curve < 0 { return false; }
    this.root = this.curve;
    this.phase = 0;
    this.owner_was_paused = writer.paused;
    let paused = cmd("SetScenarioPaused", #{ target: find_path(VIEW_OWNER), paused: true });
    if paused.ok != true { throw "view_owner could not be paused"; }
    this.view_owner = find_path(VIEW_OWNER);
    true
}

fn restore_view_owner(state) {
    if state.view_owner != () {
        let restored = cmd("SetScenarioPaused", #{ target: state.view_owner, paused: state.owner_was_paused });
        if restored.ok != true { throw "view_owner pause state could not be restored"; }
        state.view_owner = ();
    }
    state
}

fn on_stop(me, ctx) {
    if this.view_owner != () { submit_view(this, this.points); }
    this = restore_view_owner(this);
}

fn inspect_view() {
    this.window_query("curve", "InspectUsdCurveView", #{ doc_id: this.doc, entity_id: this.curve })
}

fn submit_view(state, points) {
    cmd("UpdateUsdCurveView", #{ doc_id: state.doc, root_entity_id: state.root,
        curve_entity_id: state.curve, points: points, width_m: waypoint_editor::route_ribbon_width() })
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.window_overdue(3600) {
        this.checks.push(t_true(false, "surface annotation gate timed out in phase " + (if this.ready { this.phase } else { "setup" }) + ": " + this.last));
        if this.ready {
            submit_view(this, this.points);
            this = restore_view_owner(this);
        }
        report_verdict(this.checks, "ROUTE SURFACE ANNOTATION", "ROUTE_SURFACE_ANNOTATION");
        this.done = true;
        return;
    }
    if !this.ready {
        this.ready = this.take_over_the_view();
        return;
    }
    let view = this.inspect_view();
    if view != () { this.last = view; }
    if this.phase == 4 && view != () {
        this.retained_bindings = this.retained_bindings
            && to_int(view.displayed_surface_binding_count) > 0;
        this.retained_texture = this.retained_texture
            && view.surface_texture == this.surface_texture;
    }
    if view == () || view.state == "pending" { return; }
    if this.phase == 0 {
        if view.state != "ready" || view.projection != "terrain_surface" { return; }
        this.checks.push(t_true(view.local_visibility == "hidden"
            && to_int(view.result_segment_count) == this.points.len() - 1
            && to_int(view.surface_binding_count) > 0,
            "sparse route is painted on terrain while its independent mesh is hidden"));
        // A five-kilometre closed path stays inside the supplied terrain while
        // exercising dense spatial subdivision and the GPU node-walk ABI.
        let centre = this.points[0];
        let outer = [centre[0] + 300.0, centre[1], centre[2] + 300.0];
        let long_path = [outer];
        for i in 0..2001 {
            let angle = to_float(i) * 6.283185307179586 / 100.0;
            long_path.push([centre[0] + 40.0 * cos(angle), centre[1], centre[2] + 40.0 * sin(angle)]);
        }
        long_path.push(outer);
        this.long_path = long_path;
        this.previous_revision = view.requested_revision;
        this.surface_texture = view.surface_texture;
        this.retained_bindings = true;
        this.retained_texture = true;
        this.checks.push(t_true(submit_view(this, long_path).ok, "long-path presentation accepted"));
        this.phase = 4; return;
    }
    if this.phase == 4 {
        if to_int(view.requested_revision) <= to_int(this.previous_revision) || view.state == "pending" { return; }
        this.checks.push(t_true(view.state == "ready" && view.projection == "terrain_surface"
            && to_int(view.result_segment_count) == 2002 && view.applied_revision == view.requested_revision,
            "all five-kilometre path legs publish without density retirement"));
        this.checks.push(t_true(this.retained_bindings && this.retained_texture,
            "snapshot replacement keeps the displayed terrain bindings and texture identity"));
        this.long_ready_beat = this.window_beats;
        print("[route-gate] long path published");
        this.phase = 5; return;
    }
    if this.phase == 5 {
        if this.window_beats - this.long_ready_beat < 600 { return; }
        this.full_uploads = view.index_full_uploads;
        this.previous_revision = view.requested_revision;
        this.patch_batches = view.uploaded_patch_batches;
        this.long_path[1][0] += 0.1;
        this.checks.push(t_true(submit_view(this, this.long_path).ok, "local long-path edit accepted"));
        this.phase = 6; return;
    }
    if this.phase == 6 {
        if to_int(view.requested_revision) <= to_int(this.previous_revision) || view.state != "ready" { return; }
        this.checks.push(t_true(view.index_full_uploads == this.full_uploads
            && to_int(view.index_updated_segments) == 4 && to_int(view.index_touched_nodes) > 0 && to_int(view.index_patch_bytes) < 65536
            && view.surface_texture == this.surface_texture,
            "one vertex edits local index ranges without full upload or texture replacement"));
        print("[route-gate] local edit work " + [view.index_updated_segments, view.index_touched_nodes, view.index_patch_bytes, view.index_full_uploads].to_string());
        this.upload_sequence = view.index_upload_sequence;
        this.local_ready_beat = this.window_beats;
        this.phase = 7; return;
    }
    if this.phase == 7 {
        if this.window_beats - this.local_ready_beat < 60 { return; }
        this.checks.push(t_true(view.uploaded_patch_sequence != ()
            && to_int(view.uploaded_patch_sequence) >= to_int(this.upload_sequence)
            && view.uploaded_patch_batches != ()
            && (this.patch_batches == () || to_int(view.uploaded_patch_batches) > to_int(this.patch_batches))
            && to_int(view.uploaded_patch_bytes) < 65536,
            "render adapter writes only bounded dirty texel ranges"));
        // A finite route outside the DEM must fail at its surface owner.
        let invalid = submit_view(this, [[1.0e12, 0.0, 1.0e12], [1.0e12 + 10.0, 0.0, 1.0e12]]);
        this.previous_revision = view.requested_revision;
        this.checks.push(t_true(invalid.ok == true, "negative fixture was admitted for bounded preparation"));
        this.phase = 1;
        return;
    }
    if this.phase == 1 {
        if to_int(view.requested_revision) <= to_int(this.previous_revision) { return; }
        this.checks.push(t_true(view.state == "failed" && view.local_visibility == "hidden"
            && view.error.contains("terrain coverage"),
            "missing surface coverage gives a terminal failure without fabricated geometry"));
        submit_view(this, this.points);
        this.previous_revision = view.requested_revision;
        this.phase = 2;
        return;
    }
    if this.phase == 2 {
        if to_int(view.requested_revision) <= to_int(this.previous_revision) { return; }
        if view.state != "ready" { return; }
        let current = waypoint_editor::route_positions(this.doc, this.route_path);
        this.checks.push(t_true(current.ok == true && current.paths == this.paths
            && current.points == this.points,
            "presentation preparation and failure leave authored waypoint topology and positions unchanged"));
        this.checks.push(t_true(view.projection == "terrain_surface"
            && to_int(view.result_segment_count) == this.points.len() - 1
            && view.applied_revision == view.requested_revision && to_int(view.surface_binding_count) > 0,
            "current surface publication restores the sparse route"));
        this = restore_view_owner(this);
        this.phase = 3;
        return;
    }
    if this.phase == 3 {
        let writer = query("ScriptInspect", #{ target: find_path(VIEW_OWNER) });
        this.checks.push(t_true(writer != () && writer.paused == this.owner_was_paused,
            "the explicit view writer retains its original pause state after the gate"));
        report_verdict(this.checks, "ROUTE SURFACE ANNOTATION", "ROUTE_SURFACE_ANNOTATION");
        this.done = true;
    }
}
