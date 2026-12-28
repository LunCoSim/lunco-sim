// Generic scene-level route program.
//
// A Route is a twin-authored Scope with one executable program and ordered
// route-point children. The program references its subject through
// `inputs:subject`; the
// subject does not own the route or this program. Route points are ordinary USD
// prims with a generic trigger-zone sensor. Their enter event advances the
// route. The authored Modelica program owns the continuous control law; this
// policy only publishes one target setpoint when the target changes.

// Declare this dependency so the asynchronous script asset graph loads it
// before the scenario's first lifecycle hook.
import "lunco://scripting/tools/waypoint_editor" as waypoint_editor;
import "lunco://scripting/tools/route_live_plan" as live_plan;

fn route_failure(message) {
    #{ ok: false, error: message }
}

fn has_schema(record, schema) {
    if record == () || record.ok == false || record.api_schemas == () { return false; }
    for value in record.api_schemas {
        if value == schema { return true; }
    }
    false
}

fn program_path(me) {
    let path = usd_path(me);
    if path == () { return (); }
    let own = query("QueryUsdPrim", #{ path: path, schemas: true, children: true });
    if has_schema(own, "LunCoProgramAPI") { return path; }
    if own == () || own.ok == false || own.children == () { return (); }
    for child in own.children {
        let record = query("QueryUsdPrim", #{ path: child, schemas: true });
        if has_schema(record, "LunCoProgramAPI") { return child; }
    }
    ()
}

fn parent_path(path) {
    if path == () || path == "" { return (); }
    let parts = path.split("/");
    if parts.len() <= 2 { return "/"; }
    let last = parts.len() - 1;
    let result = "";
    for i in 1..last {
        if i > 1 { result += "/"; }
        result += parts[i];
    }
    "/" + result
}

fn route_path(me) {
    parent_path(program_path(me))
}

// The live entity of the vehicle that the route program drives.
fn declared_subject(me) {
    let program = program_path(me);
    if program == () {
        throw "route program path is unavailable while resolving its Modelica dependency for "
            + "scenario entity " + me.to_string() + " at USD path " + usd_path(me).to_string();
    }
    let result = query("QueryUsdPrim", #{ path: program, rels: ["inputs:subject"] });
    if result == () || result.ok == false || result.relationships == () {
        throw "route subject relationship is unavailable while resolving its Modelica dependency";
    }
    let targets = result.relationships["inputs:subject"];
    if targets == () || targets.len() != 1 {
        throw "route program must have exactly one subject while resolving its Modelica dependency";
    }
    // Dependency planning declares the subject by its owning stage identity;
    // document association may still be settling at this lifecycle boundary.
    let subject = find_path_in_stage(me, targets[0]);
    if subject < 0 {
        throw "route subject has no live entity while resolving its Modelica dependency: "
            + targets[0];
    }
    subject
}

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [declared_subject(me)], entity_reads: [], entity_writes: [me],
       query_reads: ["QueryUsdPrim", "QueryUsdPrims", "ResolveUsdTarget", "SensorOccupants", "InspectSelection",
                     "InspectUsdDocument", "TerrainHeights", "QueryRuntimeMarkers"],
       required_inputs: [] }
}

// A route point is an ordinary direct child with the standard trigger-zone
// attribute. This keeps presentation prims and program implementations out of
// the ordered control set without relying on a prim-name convention.
fn is_route_point(path) {
    if path == () || path == "" { return false; }
    let trigger = query("QueryUsdPrim", #{
        path: path + "/Trigger",
        attrs: ["lunco:triggerZone"],
    });
    // Control and selection use the admitted composed stage, including its
    // references and variants. A missing trigger is not a route point.
    trigger != () && trigger.ok != false && trigger.attrs != ()
        && trigger.attrs["lunco:triggerZone"] != ()
}

fn route_children(me) {
    let route = route_path(me);
    let doc = route_document(me);
    if route == () || doc == () { return (); }
    // This is a live control/presentation read. A transient ribbon or marker
    // opinion can advance the document journal before the document-scoped
    // projection catches up; the composed path query is the authoritative
    // runtime topology during that handoff.
    let result = query("QueryUsdPrim", #{ path: route, children: true });
    if result == () || result.ok == false || result.children == () { return (); }
    let points = [];
    for path in result.children {
        if !is_route_point(path) { continue; }
        let point = query("QueryUsdPrim", #{ path: path });
        if point == () || point.ok == false { return (); }
        if point.active == true { points.push(path); }
    }
    points
}

// Route topology is authored USD structure, not a per-tick navigation input.
// The cache is owned by the task state and refreshed at the document revision
// boundary. The helper itself remains pure because Rhai maps are values.
fn route_children_for(me, state) {
    if state.route_points != () { return state.route_points; }
    route_children(me)
}

fn route_subject_state_for(me, state) {
    // Entity ids are projection identities, not authored identities. Rebind
    // them through the canonical relationship path after every projection
    // handoff instead of retaining an entity that may have been despawned.
    let route = state.route_path;
    let doc = state.route_document;
    if route == () || doc == () {
        return #{ subject: -1, retryable: true,
            error: "the route document is not synchronized" };
    }
    if state.subject_path != () {
        let cached = find_path_in_stage(me, state.subject_path);
        if cached >= 0 {
            return #{ subject: cached, path: state.subject_path,
                retryable: false, error: "" };
        }
    }
    let result = query("QueryUsdPrim", #{
        path: state.program_path,
        rels: ["inputs:subject"],
    });
    if result == () || result.ok == false || result.relationships == () {
        return #{ subject: -1, retryable: true,
            error: "the authored inputs:subject relationship is not synchronized" };
    }
    let targets = result.relationships["inputs:subject"];
    if targets == () || targets.len() == 0 {
        return #{ subject: -1, retryable: false,
            error: "the authored inputs:subject relationship is unavailable" };
    }
    let subject = find_path_in_stage(me, targets[0]);
    if subject < 0 {
        return #{ subject: -1, retryable: true,
            error: "the route subject has no live projection" };
    }
    #{ subject: subject, path: targets[0], retryable: false, error: "" }
}

fn route_subject_for(me, state) {
    route_subject_state_for(me, state).subject
}

// Route policy authors its explicit stop setpoint once. A disabled route must
// not repeat the same port writes on every fixed tick.
fn ensure_route_safe_stop(me, state) {
    if state.safe_stopped == true { return #{ ok: true, safe_stopped: true }; }
    let subject = route_subject_for(me, state);
    if subject < 0 {
        return #{ ok: false, retryable: true,
            error: "the route subject has no live projection" };
    }
    let result = modelica_waypoint_stop(subject);
    if result == () || result.ok != true {
        return route_failure("the subject rejected the route safe-stop command");
    }
    #{ ok: true, safe_stopped: true }
}

fn route_subject_path(me) {
    let route = route_path(me);
    let doc = route_document(me);
    if route == () || doc == () { return (); }
    let result = query("QueryUsdPrim", #{
        path: program_path(me),
        rels: ["inputs:subject"],
    });
    if result == () || result.ok == false || result.relationships == () { return (); }
    let targets = result.relationships["inputs:subject"];
    if targets == () || targets.len() != 1 { return (); }
    targets[0]
}

fn program_subject_path(doc, path) {
    if doc == () || path == () || path == "" { return (); }
    let result = query("QueryUsdPrim", #{
        path: path,
        rels: ["inputs:subject"],
    });
    if result == () || result.ok == false || result.relationships == () {
        return ();
    }
    let targets = result.relationships["inputs:subject"];
    if targets == () || targets.len() != 1 { return (); }
    targets[0]
}

// The pseudo-root is not a prim, so its root prims come from the document.
fn scope_children(doc, scope) {
    if scope == "/" {
        let root = query("InspectUsdDocument", #{ doc_id: doc, path: "/" });
        if root == () || root.ok == false || root.prim == () { return (); }
        return root.prim.children;
    }
    let result = query("QueryUsdPrim", #{
        path: scope,
        children: true,
    });
    if result == () || result.ok == false { return (); }
    result.children
}

fn discover_subject_programs(doc, scope, subject, depth) {
    let programs = [];
    if doc == () || scope == () || scope == "" || depth > 32 { return programs; }
    let children = scope_children(doc, scope);
    if children == () { return programs; }
    for child in children {
        let record = query("QueryUsdPrim", #{
            path: child,
            schemas: true,
        });
        if has_schema(record, "LunCoProgramAPI")
            && program_subject_path(doc, child) == subject {
            programs.push(child);
        }
        let nested = discover_subject_programs(doc, child, subject, depth + 1);
        for program in nested {
            if !programs.contains(program) { programs.push(program); }
        }
    }
    programs
}

// A route only interprets an intent edge from its exact, currently possessed
// subject. Events from the free avatar or another control surface must not
// stop a selected autopilot.
fn intent_targets_route_subject(me, evt, state) {
    let subject = route_subject_for(me, state);
    subject >= 0 && evt.source == subject
        && evt.value != () && evt.value["target_gid"] != ()
        && evt.value["target_gid"].to_string() == subject.to_string()
        && is_controlled(subject)
        && (state.selected || route_is_selected(me))
}

fn subject_selects_unique_program(subject, program) {
    let result = query("QueryUsdPrim", #{
        path: subject,
        rels: ["programs"],
    });
    if result == () || result.ok == false || result.relationships == () {
        return false;
    }
    let programs = result.relationships["programs"];
    programs != () && programs.len() == 1 && programs[0] == program
}

fn route_selection_matches(path, route) {
    if path == () || path == "" || route == () || route == "" {
        return false;
    }
    if path == route || path == program_path_from_route(route) {
        return true;
    }
    let prefix = route + "/";
    if !path.starts_with(prefix) { return false; }
    let remainder = path.sub_string(prefix.len());
    if remainder == "" || remainder.index_of("/") >= 0 { return false; }
    is_route_point(path)
}

fn program_path_from_route(route) {
    let result = query("QueryUsdPrim", #{ path: route, children: true });
    if result == () || result.ok == false || result.children == () { return (); }
    for child in result.children {
        let record = query("QueryUsdPrim", #{ path: child, schemas: true });
        if has_schema(record, "LunCoProgramAPI") { return child; }
    }
    ()
}

fn route_is_selected(me) {
    let program = program_path(me);
    let route = route_path(me);
    if program == () || route == () { return false; }
    // The attended control target is normally the program's subject, not the
    // invisible program scope. Selecting the rover must therefore arm its
    // unique route program just like selecting the program prim itself.
    let subject = route_subject_path(me);
    let doc = route_document(me);
    if subject == () || doc == () { return false; }
    // The generic scene selection is the live control-plane identity. It
    // survives source replacement without inventing a route-specific registry
    // and is also available to headless scene tests.
    let selection = query("InspectSelection", #{});
    if selection != () && selection.ok != false && selection.primary != () {
        let selected_path = usd_path(selection.primary);
        if selected_path == () {
            live_plan::track(selection.primary.to_int(),false);
            let parent_id = parent(selection.primary.to_int());
            if parent_id != () { selected_path = usd_path(parent_id); }
        }
        if selected_path == program { return true; }
        if selected_path == subject && subject_selects_unique_program(subject, program) {
            return true;
        }
        if route_selection_matches(selected_path, route) {
            return true;
        }
    }
    if selection != () && selection.ok != false && selection.paths != () {
        for selected_path in selection.paths {
            if selected_path == program { return true; }
            if selected_path == subject && subject_selects_unique_program(subject, program) {
                return true;
            }
            if route_selection_matches(selected_path, route) {
                return true;
            }
        }
    }
    // The subject-side inverse relationship is preferred when the Twin authors
    // it. During a source/variant projection handoff it can be temporarily
    // unavailable, so discover the same standard inputs:subject bindings from
    // the composed document. A subject with one executable program is the
    // unambiguous attended route; multiple programs still require program
    // selection.
    let result = query("QueryUsdPrim", #{
        path: subject,
        rels: ["programs"],
    });
    if result != () && result.ok != false && result.relationships != () {
        let programs = result.relationships["programs"];
        if programs != () && programs.len() == 1 && programs[0] == program {
            return true;
        }
        if programs != () && programs.len() > 1 { return false; }
    }
    let discovered = discover_subject_programs(doc, "/", subject, 0);
    discovered.len() == 1 && discovered[0] == program
}

fn route_enabled_from_usd(me) {
    let route = route_path(me);
    let doc = route_document(me);
    if route == () || doc == () { return false; }
    let result = query("QueryUsdPrim", #{
        path: program_path(me),
        attrs: ["inputs:enabled"],
    });
    if result == () || result.ok == false || result.attrs == () {
        return false;
    }
    let value = result.attrs["inputs:enabled"];
    value == () || value > 0.5
}

fn route_document(me) {
    let route = route_path(me);
    if route == () { return (); }
    let result = query("QueryUsdPrim", #{ path: route });
    if result == () || result.ok == false || result.doc_id == () { return (); }
    result.doc_id
}

fn same_document_id(a, b) {
    a != () && b != () && ("" + a) == ("" + b)
}

fn current_point(me, state) {
    let info = current_point_info(me, state);
    info.path
}

fn current_point_info(me, state) {
    let points = route_children_for(me, state);
    if points == () {
        let index = if state.route_index == () { 0 } else { state.route_index };
        return #{ path: (), index: index };
    }
    // Keep the cursor attached to the USD prim path, not to an ordinal. A
    // delete or insertion before the current point must not silently retarget
    // the rover; if the current point itself disappears, the same ordinal is
    // the expected next target.
    if state.current_path != () {
        for i in 0..points.len() {
            if points[i] == state.current_path {
                return #{ path: state.current_path, index: i };
            }
        }
    }
    let index = if state.route_index == () { 0 } else { state.route_index };
    if index < 0 { index = 0; }
    if index >= points.len() {
        return #{ path: (), index: points.len() };
    }
    #{ path: points[index], index: index }
}

fn current_zone(me, state) {
    let point = current_point(me, state);
    let doc = state.route_document;
    if point == () || doc == () { return (); }
    let result = query("QueryUsdPrim", #{
        doc_id: doc,
        path: point + "/Trigger",
        attrs: ["lunco:triggerZone"],
    });
    if result == () || result.ok == false || result.attrs == () {
        return ();
    }
    result.attrs["lunco:triggerZone"]
}

fn route_entrant_matches(subject, entrant) {
    if entrant == () { return false; }
    let current = entrant.to_int();
    if current < 0 { return false; }
    for depth in 0..32 {
        if current == subject { return true; }
        let next = parent(current);
        if next == () || next < 0 { return false; }
        current = next;
    }
    false
}

fn route_resume_index(me, state) {
    let points = route_children_for(me, state);
    if points == () { return 0; }
    let index = 0;
    while index < points.len() && state.visited_points[points[index]] == true {
        index += 1;
    }
    index
}

fn next_route_visit_point(me, state) {
    let points = route_children_for(me, state);
    if points == () { return (); }
    let cursor = if state.enabled {
        current_point_info(me, state)
    } else {
        let index = route_resume_index(me, state);
        let path = if index < points.len() { points[index] } else { () };
        #{ path: path, index: index }
    };
    if cursor.index < 0 || cursor.index >= points.len() {
        return #{ path: (), index: cursor.index };
    }
    #{ path: points[cursor.index], index: cursor.index }
}

fn mark_route_point_visited(state, point) {
    if state.visited_points[point] == true { return state; }
    state.visited_points[point] = true;
    if !state.marker_sync_pending && state.route_marker_colors.contains(point) {
        let marker = waypoint_editor::sync_marker_snapshot(state.route_document,
            #{ok:true, paths:[point], marker_colors:[state.route_marker_colors[point]],
                marker_ids:if state.live_route != () {state.live_route.marker_ids} else {()}}, state.visited_points);
        if marker.ok == true { return state; }
        if marker.retryable != true {
            emit("route_presentation_unavailable", marker.error);
            return state;
        }
    }
    state.marker_sync_pending = true;
    state
}

fn mark_route_zone_visited(me, state, zone) {
    let next = next_route_visit_point(me, state);
    if next == () || next.path == () { return state; }
    let point = next.path;
    if state.live_route != () && state.live_route.bindings.contains(point)
        && state.live_route.bindings[point].native_key != () { return state; }
    let record = query("QueryUsdPrim", #{
        path: point + "/Trigger",
        attrs: ["lunco:triggerZone"],
    });
    if record != () && record.ok != false && record.attrs != ()
        && record.attrs["lunco:triggerZone"] == zone {
        state = mark_route_point_visited(state, point);
    }
    state
}

fn mark_initial_route_occupancy(me, state) {
    let subject = route_subject_for(me, state);
    let next = next_route_visit_point(me, state);
    if next == () || subject < 0 {
        return route_failure("the route or its subject has no live projection");
    }
    if next.path == () { return #{ ok: true, state: state }; }
    let point = next.path;
    let sensor = if state.live_route != () && state.live_route.bindings.contains(point) {
        state.live_route.bindings[point].sensor_id
    } else { find_path_in_stage(me, point + "/Trigger") };
    if sensor < 0 {
        return route_failure("the route sensor has no live projection: " + point);
    }
    live_plan::track(sensor,false);
    let contacts = query("SensorOccupants", #{ sensor: sensor });
    if contacts == () || contacts.ok == false || contacts.entrants == () {
        return route_failure("the route sensor occupancy is unavailable: " + point);
    }
    for entrant in contacts.entrants {
        if route_entrant_matches(subject, entrant) {
            state = mark_route_point_visited(state, point);
            break;
        }
    }
    #{ ok: true, state: state }
}

// Composed mission limits. Omitted inputs select the documented route defaults.
fn route_drive_settings(me) {
    let record = query("QueryUsdPrim", #{path: program_path(me),
        attrs: ["inputs:cruise_throttle", "inputs:arrival_radius"]});
    if record == () || record.ok == false || record.attrs == () {
        return route_failure("route program drive settings are unavailable");
    }
    let throttle = record.attrs["inputs:cruise_throttle"];
    let radius = record.attrs["inputs:arrival_radius"];
    if throttle == () { throttle = 0.6; }
    if radius == () { radius = 2.5; }
    if !throttle.is_finite() || throttle <= 0.0 || throttle > 1.0 {
        return route_failure("inputs:cruise_throttle must be finite and in (0, 1]");
    }
    if !radius.is_finite() || radius <= 0.0 {
        return route_failure("inputs:arrival_radius must be finite and positive");
    }
    #{ok:true, throttle:throttle, radius:radius}
}

// Each leg may select forward or reverse travel into its destination point.
fn route_drive_direction(point) {
    let record = query("QueryUsdPrim", #{path:point, attrs:["inputs:drive_direction"]});
    if record == () || record.ok == false || record.attrs == () {
        return route_failure("route point drive direction is unavailable");
    }
    let direction = record.attrs["inputs:drive_direction"];
    if direction == () { return #{ok:true, value:1.0}; }
    if !direction.is_finite() || (direction != 1.0 && direction != -1.0) {
        return route_failure("inputs:drive_direction must be +1 or -1");
    }
    #{ok:true, value:direction}
}

fn drive_current_point(me, state) {
    if !state.enabled {
        let result = ensure_route_safe_stop(me, state);
        if result.ok == true { state.safe_stopped = true; }
        return #{ result: result, state: state };
    }
    let subject_state = route_subject_state_for(me, state);
    let subject = subject_state.subject;
    if subject < 0 {
        let failure = route_failure(subject_state.error);
        failure.retryable = subject_state.retryable;
        return #{ result: failure, state: state };
    }
    let point = current_point(me, state);
    if point == () {
        let stopped = ensure_route_safe_stop(me, state);
        if stopped.ok == true && !state.completed {
            state.completed = true;
            state.enabled = false;
            emit("route_completed");
        }
        if stopped.ok == true { state.safe_stopped = true; }
        return #{ result: stopped, state: state };
    }
    if state.commanded_path == point && state.commanded_revision == state.route_geometry_revision {
        return #{ result: #{ ok: true }, state: state };
    }
    let target = if state.live_route != () && state.live_route.bindings.contains(point) {
        state.live_route.bindings[point].point_id
    } else { find_path_in_stage(me, point) };
    if target >= 0 { live_plan::track(target,false); }
    let position = if target >= 0 { world_pos(target) } else { () };
    if position == () {
        return #{
            result: route_failure("the current route point has no live projection"),
            state: state,
        };
    }
    let settings = route_drive_settings(me);
    if settings.ok != true { return #{result:settings, state:state}; }
    let direction = if state.live_route != () && state.live_route.bindings.contains(point)
        && state.live_route.bindings[point].native_key != () { #{ok:true,value:1.0} }
    else { route_drive_direction(point) };
    if direction.ok != true { return #{result:direction, state:state}; }
    let command = modelica_waypoint(subject, position,
        settings.throttle * direction.value, settings.radius, 0.0);
    if command == () || command.ok != true {
        return #{
            result: route_failure("the subject rejected the route target"),
            state: state,
        };
    }
    emit("route_leg_started", #{point:point, direction:direction.value,
        throttle:settings.throttle, radius:settings.radius});
    state.commanded_path = point;
    state.commanded_revision = state.route_geometry_revision;
    state.safe_stopped = false;
    #{ result: #{ ok: true }, state: state }
}

fn route_revision_for(state) {
    if state.route_document == () { return (); }
    usd_document_generation(state.route_document)
}

fn refresh_route_view(me, state, snapshot) {
    let doc = state.route_document;
    let revision = route_revision_for(state);
    if doc == () {
        return #{ result: route_failure("the route document is unavailable"), state: state };
    }
    if revision == () {
        return #{
            result: route_failure("the route document generation is unavailable"),
            state: state,
        };
    }
    // Route topology is read only at the projected document boundary or when
    // visited-marker presentation is explicitly dirty.
    let read = if snapshot == () {
        if state.live_route != () { state.live_route } else { waypoint_editor::route_positions(doc, state.route_path) }
    } else { snapshot };
    if read == () || read.ok != true {
        return #{
            result: if read == () {
                route_failure("the route stage is not synchronized")
            } else { read },
            state: state,
        };
    }
    let view_key = waypoint_editor::route_view_key(read);
    if view_key == () {
        return #{
            result: route_failure("the route view key cannot be derived"),
            state: state,
        };
    }
    let style_key = waypoint_editor::route_style_key(read);
    let style_changed = state.route_style_key != style_key;
    if style_changed || state.route_points != read.paths {
        state.marker_sync_pending = true;
        state.route_marker_colors = #{};
        for i in 0..read.paths.len() { state.route_marker_colors[read.paths[i]] = read.marker_colors[i]; }
    }
    if state.route_view_key == view_key && !style_changed && !state.marker_sync_pending
        && !state.ribbon_sync_pending {
        return #{ result: #{ ok: true, revision: revision, view_key: view_key }, state: state };
    }
    // A document generation may replace children, the subject relationship, or
    // authored enablement. Drop all derived facts before reading the snapshot.
    state.subject_id = ();
    state.subject_path = ();
    state.route_points = read.paths;
    state.safe_stopped = false;
    // Only route geometry and the route's own color affect the ribbon.
    let ribbon_color_changed = state.route_style_key == () || state.route_style_key.color != read.color;
    if state.route_view_key != view_key || ribbon_color_changed || state.ribbon_sync_pending {
        let result = waypoint_editor::update_ribbon_view(
            doc, state.route_path, read.points, read.color,
        );
        // Presentation admission does not gate authoritative route progression.
        let presentation_ready = result != () && result.ok == true;
        if !presentation_ready {
            let presentation_error = if result == () || result.error == () {
                "route presentation is not ready"
            } else { result.error };
            if result == () || result.retryable != true {
                emit("route_presentation_unavailable", presentation_error);
            }
        }
        state.ribbon_sync_pending = result != ()
            && (result.pending == true || result.retryable == true);
    }
    if state.marker_sync_pending {
        let marker = waypoint_editor::sync_marker_snapshot(
            doc, read, state.visited_points,
        );
        if marker == () || marker.ok != true {
            state.marker_sync_pending = marker != () && marker.retryable == true;
            if !state.marker_sync_pending {
                emit("route_presentation_unavailable",
                    if marker == () { "route-point update returned no result" } else { marker.error });
            }
        } else {
            state.marker_sync_pending = false;
        }
    }
    if state.route_view_key != view_key { state.route_geometry_revision += 1; }
    state.route_view_key = view_key;
    state.route_style_key = style_key;
    let subject_state = route_subject_state_for(me, state);
    state.subject_id = subject_state.subject;
    if subject_state.path != () { state.subject_path = subject_state.path; }
    #{
        result: #{
            ok: true,
            revision: revision,
            view_key: view_key,
            pending: state.ribbon_sync_pending,
        },
        state: state,
    }
}

// The runtime program HUD emits generic semantic actions. This route policy
// owns the route-specific scope binding; the editor library remains generic.
fn runtime_program_action(me, payload, state) {
    if type_of(payload) != "map" || type_of(payload["action"]) != "string" {
        return state;
    }
    let action = payload["action"];
    let route = route_path(me);
    let doc = route_document(me);
    if route == () || doc == () { return state; }
    if action == "program.toggle" {
        if !route_is_selected(me) { return state; }
        return apply_toggle_transition(me, state, !state.enabled);
    }
    if action == "program.add" {
        if !is_unattended() { cmd("FocusPanel", #{ id: "rhai_repl" }); }
        notify_kind("Add a program with program_editor::add(doc, host, name, source)", "info");
        return state;
    }
    if action == "program.path.add" {
        if !is_unattended() { cmd("FocusPanel", #{ id: "rhai_repl" }); }
        notify_kind("Add a path point with Alt-click on the scene", "info");
        return state;
    }
    let select_prefix = "program.select.path.";
    let edit_prefix = "program.edit.path.";
    let path = if action.starts_with(select_prefix) {
        action.sub_string(select_prefix.len())
    } else if action.starts_with(edit_prefix) {
        action.sub_string(edit_prefix.len())
    } else {
        ()
    };
    if path == () || path == "" {
        return state;
    }
    let record = program_editor::program_record(doc, path);
    if !record.ok { return state; }
    if action.starts_with(edit_prefix) {
        program_editor::edit(path);
    } else {
        program_editor::select(path);
    }
    state
}

fn advance_on_sensor(me, evt, state) {
    // Discrete controls arrive through the shared semantic intent path. Action
    // toggles route guidance; any other pressed/pulsed control intent from the
    // possessed route subject yields an active route to its operator.
    if evt.name == "intent.edge" && intent_targets_route_subject(me, evt, state)
        && evt.value != ()
        && (evt.value["edge"] == "pressed" || evt.value["edge"] == "pulse") {
        let intent = evt.value["intent"];
        if intent == "action" {
            return #{ kind: "toggle", enabled: !state.enabled };
        }
        if state.enabled || state.start_requested {
            return #{ kind: "manual_override" };
        }
    }
    // Selection is transient runtime state. Reconcile it at the event edge as
    // well as in the task so a program-selection event and an operator action
    // cannot cross in the same simulation update.
    let selected = state.selected || route_is_selected(me);
    if !selected { return; }
    if evt.name == "route_start" {
        return #{ kind: "start" };
    }
    if !state.enabled { return (); }
    if !evt.name.starts_with("enter:") && evt.name != "SENSOR_ENTER" { return; }
    let subject = route_subject_for(me, state);
    // Avian sensors report the collider that crossed the zone. A nested body
    // is still an entrant of the authored route subject; follow the generic
    // ECS parent chain instead of requiring every collider to be duplicated
    // as a route-specific relationship.
    if subject < 0 || !route_entrant_matches(subject, evt.value) { return; }
    let cursor = current_point_info(me, state);
    let point = cursor.path;
    if point == () { return; }
    if state.live_route != () && state.live_route.bindings.contains(point)
        && state.live_route.bindings[point].native_key != () {
        return if evt.name == "SENSOR_ENTER" && evt.source == state.live_route.bindings[point].sensor_id {
            #{kind:"advance", index:cursor.index+1}
        } else { () };
    }
    if evt.name == "SENSOR_ENTER" { return (); }
    let zone = current_zone(me, state);
    if zone == () || zone == "" { return; }
    let expected = "enter:" + zone;
    if evt.name == expected {
        return #{ kind: "advance", index: cursor.index + 1 };
    }
    ()
}

fn start_route(me, state) {
    let subject_state = route_subject_state_for(me, state);
    let subject = subject_state.subject;
    if subject < 0 {
        let failure = route_failure(subject_state.error);
        failure.retryable = subject_state.retryable;
        return failure;
    }
    let owner = owner_of(subject);
    let local = local_session_id();
    if owner != () && (local == () || owner != local) {
        return route_failure("the route subject is controlled by another session");
    }
    // Program execution is not avatar possession. The route writes its
    // authored guidance setpoint through the generic control surface while
    // SessionRegistry remains free to represent only the user's possession.
    // Releasing the avatar changes authority and presentation without replacing
    // the active route command or its target.
    #{ ok: true, subject: subject }
}

fn begin_route_run(me, state, started) {
    state.selected = true;
    state.enabled = true;
    state.safe_stopped = false;
    state.route_index = route_resume_index(me, state);
    state.current_path = ();
    state.commanded_path = ();
    state.commanded_revision = ();
    state.completed = false;
    state.marker_sync_pending = true;
    state.route_error = "";
    state.start_requested = false;
    emit("route_started");
    state
}

fn apply_toggle_transition(me, state, enabled) {
    if enabled {
        let started = start_route(me, state);
        if started.ok == true {
            return begin_route_run(me, state, started);
        } else if started.retryable == true {
            state.start_requested = true;
        } else if state.route_error != started.error {
            notify_kind("Route program stopped: " + started.error, "error");
            state.route_error = started.error;
        }
        return state;
    }
    state.enabled = false;
    state.start_requested = false;
    let stopped = ensure_route_safe_stop(me, state);
    if stopped.ok == true { state.safe_stopped = true; }
    emit("route_stopped");
    state
}

fn on_start(me, ctx) {
    // The events `on_event` acts on. Driving inputs count only from the vehicle
    // that the route drives.
    subscribe_from("intent.edge", declared_subject(me));
    for name in ["route.live.edit", "usd.document.projected", "scene_view.removed", "program.selected",
        "runtime.ui.action", "cmd:ReleaseControl", "route_start", "SENSOR_ENTER"] {
        subscribe(name);
    }
    subscribe_prefix("enter:");
    this.live_route = ();
    this.live_route_pending = ();
    this.route_occupancy_pending = false;
    this.route_path = route_path(me);
    this.program_path = program_path(me);
    this.route_document = route_document(me);
    this.route_points = ();
    this.route_index = 0;
    this.current_path = ();
    this.subject_id = ();
    this.subject_path = ();
    this.safe_stopped = true;
    this.commanded_path = ();
    this.commanded_revision = ();
    this.completed = false;
    this.visited_points = #{};
    this.marker_sync_pending = true;
    this.enabled = route_enabled_from_usd(me);
    this.selected = route_is_selected(me);
    this.route_revision = ();
    this.route_view_key = ();
    this.route_geometry_revision = 0;
    this.route_style_key = ();
    this.route_marker_colors = #{};
    this.ribbon_sync_pending = false;
    this.route_error = "";
    this.start_requested = false;
    // The mounted USD stage can be projected before it is associated with a
    // document. The matching projection event binds the route and performs
    // the initial occupancy and presentation reads.
    if this.route_document == () { return this; }
    let occupancy = mark_initial_route_occupancy(me, this);
    if occupancy.ok == true {
        this = occupancy.state;
    } else {
        emit("route_presentation_unavailable", occupancy.error);
    }
    this.route_index = route_resume_index(me, this);
    let refreshed = refresh_route_view(me, this, ());
    this = refreshed.state;
    let view = refreshed.result;
    if view.ok != true {
        if view.retryable != true {
            emit("route_presentation_unavailable", view.error);
        }
    } else {
        this.route_revision = view.revision;
        this.route_view_key = view.view_key;
    }
    if this.selected {
        let stopped = ensure_route_safe_stop(me, this);
        if stopped.ok == true { this.safe_stopped = true; }
    }
    // Hot-swapped programs expose their lifecycle boundary on the same typed
    // event bus consumed by the Twin. UI/tests can wait for this authored
    // readiness edge before sending a one-shot command or pointer gesture.
    if this.route_document != () {
        publish_route_plan(this);
        emit("program.ready", #{
            path: this.program_path,
            generation: this.route_revision,
        });
    }
}

fn bind_projected_route(me, state, expected_doc) {
    let route = route_path(me);
    let program = program_path(me);
    let doc = route_document(me);
    if route == () || program == () || doc == () || !same_document_id(doc, expected_doc) {
        return #{ ok: false, state: state };
    }
    state.route_path = route;
    state.program_path = program;
    state.route_document = doc;
    state.route_points = ();
    state.route_revision = ();
    state.route_view_key = ();
    state.route_style_key = ();
    state.enabled = route_enabled_from_usd(me);
    state.selected = route_is_selected(me);
    state.route_index = route_resume_index(me, state);
    let occupancy = mark_initial_route_occupancy(me, state);
    if occupancy.ok == true {
        state = occupancy.state;
        state.route_index = route_resume_index(me, state);
    }
    #{ ok: true, state: state }
}

fn projected_paths_touch_route(paths, route, structural) {
    if paths == () || route == () { return false; }
    let prefix = route + "/";
    for path in paths {
        if path == route || route.starts_with(path + "/") { return true; }
        if !path.starts_with(prefix) { continue; }
        let parts = path.sub_string(prefix.len()).split("/");
        if parts.len() == 1 || (parts.len() == 2 && (parts[1] == "Trigger"
            || (structural && parts[1] == "Dome"))) {
            return true;
        }
    }
    false
}

fn advance_route(me,state,index) {
    emit("route_point_reached",state.route_index);
    state.route_index=index;
    state.current_path=();
    state.commanded_path=();
    state.commanded_revision=();
    let points=route_children_for(me,state);
    if points!=() && state.route_index>=points.len() {
        state.safe_stopped=false;
        state.enabled=false;
        let stopped=ensure_route_safe_stop(me,state);
        if stopped.ok==true {state.safe_stopped=true;}
        if stopped.ok==true && !state.completed {
            state.completed=true;
            emit("route_completed");
        }
    }
    state
}

fn publish_route_plan(state) {
    if state.route_document == () || state.route_path == () { return; }
    // Only the active route actor writes this publication. It is a detached
    // view of the acknowledged plan, not another mutable route store.
    let plan = if state.live_route == () { () } else {
        #{ok:true,paths:state.live_route.paths,points:state.live_route.points,
            color:state.live_route.color,marker_colors:state.live_route.marker_colors,
            bindings:state.live_route.bindings,marker_ids:state.live_route.marker_ids}
    };
    publish_scenario_state("route-plan",#{route_document:state.route_document,
        route_path:state.route_path,live_route:plan,
        live_route_pending:if state.live_route_pending == () {()} else {true}});
}

fn accept_live_route_edit(me, state, result) {
    if result.ok != true {
        notify_kind("Live route change rejected: " + result.error, "error");
        emit("route.live.rejected", #{route:state.route_path,error:result.error});
        publish_route_plan(state);
        return state;
    }
    if result.pending == true {
        state.live_route_pending = result;
        publish_route_plan(state);
        return state;
    }
    state.live_route_pending = ();
    state.live_route = result.plan;
    state.route_points = result.plan.paths;
    if result.action == "delete" { state.visited_points.remove(result.key); }
    // The same invalidation drives both guidance and the coalesced ribbon.
    if result.action != "color" {
        state.commanded_path = ();
        state.route_occupancy_pending = true;
    }
    let refreshed = refresh_route_view(me,state,result.plan);
    state = refreshed.state;
    if refreshed.result.ok == true {
        state.route_revision = refreshed.result.revision;
        state.route_view_key = refreshed.result.view_key;
    }
    publish_route_plan(state);
    emit("route.live.changed", #{doc_id:state.route_document,route:state.route_path,
        action:result.action,key:result.key,point_count:state.live_route.paths.len()});
    state
}

fn on_event(me, evt, ctx) {
    if evt.name == "route.live.edit" && evt.value != ()
        && same_document_id(evt.value.doc_id,this.route_document) && evt.value.route == this.route_path {
        if this.live_route_pending != () {
            notify_kind("A live route change is still being admitted", "warning");
            return;
        }
        if evt.value.action == "reset" {
            let cleared = live_plan::reset(this.route_document,this.route_path,this.live_route);
            if cleared.ok != true { notify_kind(cleared.error,"error"); return; }
            this.live_route = ();
            this.route_points = ();
            this.route_view_key = ();
            this.ribbon_sync_pending = true;
            this.marker_sync_pending = true;
            this.commanded_path = ();
            this.visited_points = #{};
            this.route_index = 0;
            this.current_path = ();
            this.enabled = false;
            this.safe_stopped = false;
            this.route_occupancy_pending = true;
            publish_route_plan(this);
            emit("route.live.reset", #{doc_id:this.route_document,route:this.route_path});
            return;
        }
        let plan = if this.live_route != () { this.live_route } else { live_plan::seed(this.route_document,this.route_path) };
        if plan.ok != true { notify_kind(plan.error,"error"); return; }
        this = accept_live_route_edit(me,this,live_plan::edit(plan,evt.value));
        return;
    }
    if evt.name == "usd.document.projected" && evt.value != () {
        let projected_doc = evt.value["doc_id"];
        let first_projected_binding = this.route_document == ();
        if first_projected_binding {
            // A scenario can start before its live stage is associated with
            // the document. Bind at the projection event that makes that
            // identity authoritative, then publish readiness for observers.
            let bound = bind_projected_route(me, this, projected_doc);
            if bound.ok != true { return; }
            this = bound.state;
            publish_route_plan(this);
            emit("program.ready", #{
                path: this.program_path,
                generation: route_revision_for(this),
            });
        }
        if !same_document_id(projected_doc, this.route_document) { return; }
        let full_stage = evt.value.projection_mode == "full_stage";
        let structural = evt.value.projection_mode == "subtree";
        if !first_projected_binding && !full_stage && !projected_paths_touch_route(
            evt.value["changed_prim_paths"], this.route_path, structural,
        ) {
            this.route_revision = evt.value["generation"];
            return;
        }
        if this.live_route != () {
            let restored = live_plan::reset(this.route_document,this.route_path,this.live_route);
            if restored.ok != true {
                notify_kind("Authored route changed; live route could not be restored: " + restored.error,"error");
                this.enabled = false;
                return;
            }
            this.live_route = ();
            this.live_route_pending = ();
            this.visited_points = #{};
            this.route_index = 0;
            this.current_path = ();
            this.enabled = false;
            this.safe_stopped = false;
            this.route_occupancy_pending = true;
            publish_route_plan(this);
            notify_kind("Authored route changed; the live route plan was reset", "info");
            this.route_view_key = ();
        }
        if full_stage || structural {
            this.marker_sync_pending = true;
            this.ribbon_sync_pending = true;
        }
        // Projection is the authoritative invalidation boundary for route
        // topology. Only route-owned transform/order changes or Trigger
        // admission reach this read; marker decoration and unrelated document
        // edits do not rescan the route from the fixed simulation cycle.
        let generation = evt.value["generation"];
        let read = waypoint_editor::route_positions(
            this.route_document, this.route_path,
        );
        if read == () || read.ok != true {
            this.route_revision = ();
            return;
        }
        let view_key = waypoint_editor::route_view_key(read);
        if view_key == () {
            this.route_revision = ();
            return;
        }
        if view_key == this.route_view_key
            && waypoint_editor::route_style_key(read) == this.route_style_key
            && !this.marker_sync_pending
            && !this.ribbon_sync_pending {
            this.route_revision = generation;
            return;
        }
        this.route_revision = ();
        let refreshed = refresh_route_view(me, this, read);
        this = refreshed.state;
        let view = refreshed.result;
        if view.ok == true {
            this.route_revision = view.revision;
            this.route_view_key = view.view_key;
        } else if view.retryable != true && this.route_error != view.error {
            emit("route_presentation_unavailable", view.error);
        }
        return;
    }
    // The window dropped the ribbon with the prim that held it; draw it again.
    if evt.name == "scene_view.removed" && evt.value == "route.ribbon" {
        this.ribbon_sync_pending = true;
        return;
    }
    if evt.name == "program.selected" {
        this.selected = evt.value != () && evt.value["path"] == this.program_path;
        if !this.selected && this.enabled {
            let subject = route_subject_for(me, this);
            if subject >= 0 {
                let stopped = ensure_route_safe_stop(me, this);
                if stopped.ok == true { this.safe_stopped = true; }
            }
            this.enabled = false;
            emit("route_stopped");
        }
        return;
    }
    if evt.name == "runtime.ui.action" {
        this = runtime_program_action(me, evt.value, this);
        return;
    }
    if evt.name == "cmd:ReleaseControl" && this.enabled {
        // Releasing the avatar ends only the manual override. Clear the route's
        // command cache so its next program step republishes the active
        // waypoint without claiming the user's session.
        this.commanded_path = ();
        this.commanded_revision = ();
        return;
    }
    // A live enter uses the same visit path as the startup contact snapshot.
    // Visitation is runtime state regardless of whether guidance is enabled.
    if evt.name == "SENSOR_ENTER" && this.live_route != () {
        let next = next_route_visit_point(me,this);
        if next != () && next.path != () && this.live_route.bindings.contains(next.path) {
            let binding = this.live_route.bindings[next.path];
            if binding.native_key != () && evt.source == binding.sensor_id {
                let subject = route_subject_for(me,this);
                if subject >= 0 && route_entrant_matches(subject,evt.value) {
                    this = mark_route_point_visited(this,next.path);
                }
            }
        }
    }
    if evt.name.starts_with("enter:") {
        let subject = route_subject_for(me, this);
        let zone = evt.name.sub_string(6);
        if subject >= 0 && route_entrant_matches(subject, evt.value) {
            this = mark_route_zone_visited(me, this, zone);
        }
    }
    let transition = advance_on_sensor(me, evt, this);
    if transition == () { return; }
    if transition.kind == "toggle" {
        this = apply_toggle_transition(me, this, transition.enabled);
    } else if transition.kind == "manual_override" {
        this = apply_toggle_transition(me, this, false);
    } else if transition.kind == "start" {
        let started = start_route(me, this);
        if started.ok == true {
            this = begin_route_run(me, this, started);
        } else if started.retryable == true {
            this.start_requested = true;
        } else if this.route_error != started.error {
            notify_kind("Route program stopped: " + started.error, "error");
            this.route_error = started.error;
        }
    } else if transition.kind == "advance" {
        this = advance_route(me,this,transition.index);
    }
}

// The action stays live so route edits are visible without rebuilding the
// subject. The route revision is the invalidation boundary for the disposable
// ribbon; sensor transitions and admitted contact snapshots determine progression.
// The task driver resolves this named callback against the scenario AST and
// binds its persistent state map as `this`, exactly like an anonymous closure.
fn route_task_tick(m) {
    if this.live_route_pending != () {
        let result = live_plan::finish_pending(this.live_route_pending);
        if result.pending == true { return false; }
        this.live_route_pending = ();
        this = accept_live_route_edit(m,this,result);
    }
    // A route without its mounted document is waiting for
    // `usd.document.projected`; do not retry document reads on every task pass.
    if this.route_document == () { return false; }
    // A start request is independent of the disposable ribbon view. Do
    // not let a concurrent ribbon rebuild consume the one-shot action;
    // retry the typed start transaction until its authored markers are
    // visible in the canonical USD projection.
    if this.start_requested && !this.enabled {
        if !this.selected { this.selected = route_is_selected(m); }
        if !this.selected { return false; }
        let started = start_route(m, this);
        if started.ok != true { return false; }
        this = begin_route_run(m, this, started);
    }
    // The ribbon is a presentation of the authored program, not the
    // control authority. Keep it synchronized for every live program so
    // selecting a different program cannot make the previous view stale.
    // Only navigation below is gated by the active-program selection.
    // Document-projection events normally refresh route topology and the
    // disposable view. This branch retries only an explicitly pending or
    // retryable projection handoff; stable routes do no per-tick scene query.
    if this.route_revision == () || this.marker_sync_pending || this.ribbon_sync_pending {
        let refreshed = refresh_route_view(m, this, ());
        this = refreshed.state;
        let view = refreshed.result;
        if view.ok != true {
            if view.retryable == true { return false; }
            if this.route_error != view.error {
                emit("route_presentation_unavailable", view.error);
            }
            return false;
        }
        this.route_revision = view.revision;
        this.route_view_key = view.view_key;
    }
    // An admitted plan edit can put the next sensor over an already-present
    // subject. Sample only that sensor at this change boundary; normal
    // progression remains event-driven and does not poll contacts each tick.
    if this.route_occupancy_pending {
        let occupancy = mark_initial_route_occupancy(m,this);
        this.route_occupancy_pending = false;
        if occupancy.ok == true {
            this = occupancy.state;
            if this.enabled {
                let cursor = current_point_info(m,this);
                if cursor.path != () && this.visited_points[cursor.path] == true {
                    this = advance_route(m,this,cursor.index+1);
                }
            }
        } else {
            emit("route_presentation_unavailable",occupancy.error);
        }
    }
    // Selection state is a transient runtime value and may appear one
    // frame after a program hot-reload. Reconcile it at the same cadence
    // as the route view before driving; no route-specific Rust state is
    // needed.
    if !this.selected {
        this.selected = route_is_selected(m);
        if !this.selected { return false; }
    }
    if !this.enabled {
        // An inactive program is a passive policy instance. Another
        // program may be selected for the same subject, so it must not
        // overwrite that program's command surface with its stop setpoint.
        if !this.selected { return; }
        let safe_stop = ensure_route_safe_stop(m, this);
        if safe_stop.ok == true { this.safe_stopped = true; }
        if safe_stop.ok != true { return false; }
        return;
    }
    let cursor = current_point_info(m, this);
    if cursor.path != () {
        this.current_path = cursor.path;
        this.route_index = cursor.index;
    }
    let driven = drive_current_point(m, this);
    this = driven.state;
    let drive_result = driven.result;
    if drive_result != () && drive_result.ok == false {
        if drive_result.retryable == true { return false; }
        if this.route_error != drive_result.error {
            notify_kind("Route program stopped: " + drive_result.error, "error");
            this.route_error = drive_result.error;
        }
    } else {
        this.route_error = "";
    }
}

fn task(me, ctx) {
    forever(step(Fn("route_task_tick"), Fn("route_task_never_done")))
}

fn route_task_never_done(me) {
    false
}

fn on_stop(me, ctx) {
    if this.live_route != () {
        let cleared = live_plan::reset(this.route_document,this.route_path,this.live_route);
        if cleared.ok != true { notify_kind(cleared.error,"error"); }
    }
    ensure_route_safe_stop(me, this);
}
