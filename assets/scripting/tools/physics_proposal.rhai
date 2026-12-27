//! Collision and mass proposals for geometry that has no physics yet.
//!
//! `physics_proposal::plan(doc, edit_target, request)` reads one composed shape
//! and returns typed USD operations that make its parent Xform a rigid body with
//! a collider, a mass, a centre of mass and an inertia. It changes nothing:
//! review the plan, then send `plan.ops` through `assembly_edit::propose` or
//! `assembly_edit::batch` with `plan.generation`.
//!
//! The request is a map:
//!
//! * `path`: the shape, a Mesh, Cube or Cylinder below an Xform;
//! * `density_kg_m3`: the density of the solid. USD geometry does not state it,
//!   so a request without it is refused;
//! * `length_unit`: the unit of the stage, "m" or another length of
//!   `engineering_units`. A wrong unit changes the mass by its cube, so it is
//!   never assumed;
//! * `proxy_name`: optional, the name of the collider prim;
//! * `collider`: optional, for a Mesh: "box" or "convexHull". Without it a mesh
//!   that fills its box is given a box, any other mesh its convex hull.
//!
//! The mass covers this one shape as a solid. A hollow part needs its real mass.

import "assembly_builder" as assembly_builder;
import "assembly_edit" as assembly_edit;
import "engineering_units" as engineering_units;

const PI = 3.141592653589793;
// A box collider stands in for a mesh that fills at least this share of it.
const BOX_FILL = 0.95;
// The sum over the faces runs in one script call, inside its operation budget.
const MAX_CORNERS = 2000;
// Points closer than this share of the size of the mesh are one point.
const WELD = 1.0e-6;

fn ui_label() { "Physics proposal" }
fn ui_hint() { "Plan a collider and a mass for one shape: plan(doc, edit_target, #{ path, density_kg_m3, length_unit })" }

fn refuse(message) { #{ ok: false, error: message, ops: [] } }

// A finite positive number as a float, or ().
fn positive(value) {
    let number = f64_from(value);
    if number == () || !number.is_finite() || number <= 0.0 { return (); }
    number
}

fn zero3() { [[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0, 0.0]] }

fn diagonal3(a, b, c) { [[a, 0.0, 0.0], [0.0, b, 0.0], [0.0, 0.0, c]] }

fn multiply3(a, b) {
    let out = zero3();
    for i in 0..3 { for j in 0..3 { for k in 0..3 { out[i][j] += a[i][k] * b[k][j]; } } }
    out
}

fn transpose3(a) {
    let out = zero3();
    for i in 0..3 { for j in 0..3 { out[i][j] = a[j][i]; } }
    out
}

fn determinant3(a) {
    a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1])
        - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
        + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0])
}

/// Volume, centroid and second moment about the centroid of the solid inside a
/// closed polygon mesh, in the units of `points`. Points at one position count as
/// one, so a mesh split along its texture seams is still closed.
fn mesh_solid(points, counts, indices, left_handed) {
    if points == () || counts == () || indices == () || points.len() < 4 {
        return refuse("the mesh has no points or no faces");
    }
    if points.len() > MAX_CORNERS || indices.len() > MAX_CORNERS {
        return refuse("the mesh has more than " + MAX_CORNERS + " points or face corners; propose from a simplified mesh");
    }
    for p in points {
        if !(p[0].is_finite() && p[1].is_finite() && p[2].is_finite()) { return refuse("the mesh has a point that is not finite"); }
    }
    let box = bounds(points);
    let weld = WELD * max(box.high[0] - box.low[0], max(box.high[1] - box.low[1], box.high[2] - box.low[2])).to_float();
    if !(weld > 0.0) { return refuse("all points of the mesh are at one position"); }
    let ids = #{};
    let welded = points.map(|p| {
        let key = `${round(p[0] / weld)},${round(p[1] / weld)},${round(p[2] / weld)}`;
        if !(key in ids) { ids[key] = ids.len(); }
        ids[key]
    });
    // Sum the tetrahedra between the first point and every triangle. An edge
    // stays in `open` until a neighbour uses it in the other direction; a solid
    // leaves none.
    let origin = vec3_from(points[0]);
    let corners = points.map(|p| vsub(vec3_from(p), origin));
    let open = #{};
    let cursor = 0;
    let volume = 0.0;
    let first = vec3(0.0, 0.0, 0.0);
    let xx = 0.0; let yy = 0.0; let zz = 0.0; let xy = 0.0; let xz = 0.0; let yz = 0.0;
    for count in counts {
        if count < 3 || cursor + count > indices.len() { return refuse("the mesh topology is inconsistent"); }
        for k in 0..count {
            let index = indices[cursor + k];
            if index < 0 || index >= points.len() { return refuse("a face names a point that does not exist"); }
        }
        for k in 0..count {
            let a = welded[indices[cursor + k]];
            let b = welded[indices[cursor + (k + 1) % count]];
            if a == b { continue; }
            let back = `${b}>${a}`;
            if back in open { open.remove(back); continue; }
            let key = `${a}>${b}`;
            if key in open { return refuse("the faces of the mesh do not have one winding, so it has no volume"); }
            open[key] = true;
        }
        let a = corners[indices[cursor]];
        for k in 2..count {
            let b = corners[indices[cursor + k - 1]];
            let c = corners[indices[cursor + k]];
            let s = vadd(vadd(a, b), c);
            let det = vdot(a, vcross(b, c));
            volume += det;
            first = vadd(first, vscale(s, det));
            xx += det * (s.x * s.x + a.x * a.x + b.x * b.x + c.x * c.x);
            yy += det * (s.y * s.y + a.y * a.y + b.y * b.y + c.y * c.y);
            zz += det * (s.z * s.z + a.z * a.z + b.z * b.z + c.z * c.z);
            xy += det * (s.x * s.y + a.x * a.y + b.x * b.y + c.x * c.y);
            xz += det * (s.x * s.z + a.x * a.z + b.x * b.z + c.x * c.z);
            yz += det * (s.y * s.z + a.y * a.z + b.y * b.z + c.y * c.z);
        }
        cursor += count;
    }
    if cursor != indices.len() { return refuse("the mesh topology is inconsistent"); }
    if !open.is_empty() { return refuse("the mesh is open, so it has no volume; close it or state the mass by hand"); }
    let side = if left_handed { -1.0 } else { 1.0 };
    volume *= side / 6.0;
    if !(volume > 0.0) { return refuse("the faces point inwards or enclose nothing, so the volume is not positive"); }
    let centre = vec3_array(vscale(first, side / (24.0 * volume)));
    let about = [[xx, xy, xz], [xy, yy, yz], [xz, yz, zz]];
    for i in 0..3 { for j in 0..3 { about[i][j] = side * about[i][j] / 120.0 - volume * centre[i] * centre[j]; } }
    #{ ok: true, volume: volume, centroid: vec3_array(vadd(origin, vec3_from(centre))), second: about }
}

/// The same three facts for a shape with a formula.
fn analytic_solid(type_name, attrs) {
    if type_name == "Cube" {
        let size = positive(attrs.size);
        if size == () { return refuse("a positive finite cube size is required"); }
        let volume = size * size * size;
        let m = volume * size * size / 12.0;
        return #{ ok: true, volume: volume, centroid: [0.0, 0.0, 0.0], second: diagonal3(m, m, m) };
    }
    let radius = positive(attrs.radius);
    let height = positive(attrs.height);
    let axis = ["X", "Y", "Z"].index_of(attrs.axis);
    if radius == () || height == () || axis < 0 { return refuse("positive finite cylinder dimensions and an axis are required"); }
    let volume = PI * radius * radius * height;
    let across = volume * radius * radius / 4.0;
    let moments = [across, across, across];
    moments[axis] = volume * height * height / 12.0;
    #{ ok: true, volume: volume, centroid: [0.0, 0.0, 0.0], second: diagonal3(moments[0], moments[1], moments[2]) }
}

/// The rotation-and-scale matrix and the offset of a composed local transform.
fn local_transform(attrs, label) {
    let order = if attrs["xformOpOrder"] == () { [] } else { attrs["xformOpOrder"] };
    let expected = ["xformOp:translate", "xformOp:rotateXYZ", "xformOp:scale"].filter(|name| order.contains(name));
    if order != expected { return refuse(label + ": only translate, rotateXYZ and scale, in this order, are supported"); }
    for name in order {
        let valid = assembly_builder::finite_vector3(attrs[name], label + " " + name);
        if !valid.ok { return valid; }
    }
    let q = quat_from(assembly_builder::mount_quat_from_xyz_deg(
        if order.contains("xformOp:rotateXYZ") { attrs["xformOp:rotateXYZ"] } else { [0.0, 0.0, 0.0] }));
    let scale = if order.contains("xformOp:scale") { attrs["xformOp:scale"] } else { [1.0, 1.0, 1.0] };
    let axes = [vec3(1.0, 0.0, 0.0), vec3(0.0, 1.0, 0.0), vec3(0.0, 0.0, 1.0)];
    let matrix = zero3();
    for j in 0..3 {
        let column = vec3_array(qrot(q, axes[j]));
        for i in 0..3 { matrix[i][j] = column[i] * scale[j]; }
    }
    #{ ok: true, matrix: matrix, scale: scale,
       offset: if order.contains("xformOp:translate") { attrs["xformOp:translate"] } else { [0.0, 0.0, 0.0] } }
}

fn map_point(frame, p) {
    [0, 1, 2].map(|i| frame.offset[i] + frame.matrix[i][0] * p[0] + frame.matrix[i][1] * p[1] + frame.matrix[i][2] * p[2])
}

/// Eigenvalues and right-handed eigenvectors (columns) of a symmetric matrix, by
/// Jacobi rotations.
fn principal(matrix) {
    let a = matrix;
    let v = diagonal3(1.0, 1.0, 1.0);
    let small = 1.0e-9 * (abs(a[0][0]) + abs(a[1][1]) + abs(a[2][2]));
    for sweep in 0..32 {
        let turned = false;
        for pair in [[0, 1], [0, 2], [1, 2]] {
            let p = pair[0];
            let q = pair[1];
            if abs(a[p][q]) <= small { continue; }
            turned = true;
            let theta = (a[q][q] - a[p][p]) / (2.0 * a[p][q]);
            let t = (if theta < 0.0 { -1.0 } else { 1.0 }) / (abs(theta) + sqrt(theta * theta + 1.0));
            let c = 1.0 / sqrt(t * t + 1.0);
            let r = diagonal3(1.0, 1.0, 1.0);
            r[p][p] = c;
            r[q][q] = c;
            r[p][q] = t * c;
            r[q][p] = -t * c;
            a = multiply3(transpose3(r), multiply3(a, r));
            v = multiply3(v, r);
        }
        if !turned { break; }
    }
    #{ values: [a[0][0], a[1][1], a[2][2]], axes: v }
}

/// The quaternion (w, x, y, z) of a rotation matrix.
fn quaternion(m) {
    let trace = m[0][0] + m[1][1] + m[2][2];
    if trace > 0.0 {
        let s = 2.0 * sqrt(trace + 1.0);
        return [s / 4.0, (m[2][1] - m[1][2]) / s, (m[0][2] - m[2][0]) / s, (m[1][0] - m[0][1]) / s];
    }
    let i = if m[0][0] >= m[1][1] && m[0][0] >= m[2][2] { 0 } else if m[1][1] >= m[2][2] { 1 } else { 2 };
    let j = (i + 1) % 3;
    let k = (i + 2) % 3;
    let s = 2.0 * sqrt(1.0 + m[i][i] - m[j][j] - m[k][k]);
    let out = [(m[k][j] - m[j][k]) / s, 0.0, 0.0, 0.0];
    out[i + 1] = s / 4.0;
    out[j + 1] = (m[j][i] + m[i][j]) / s;
    out[k + 1] = (m[k][i] + m[i][k]) / s;
    out
}

/// Mass, centre and principal inertia in the frame of the body. Lengths stay in
/// stage units, as UsdPhysics states them.
fn mass_properties(solid, frame, density_kg_m3, metres_per_unit) {
    let determinant = abs(determinant3(frame.matrix));
    if !(determinant > 0.0) { return refuse("the scale of the shape is zero"); }
    let density = density_kg_m3 * metres_per_unit * metres_per_unit * metres_per_unit;
    let second = multiply3(frame.matrix, multiply3(solid.second, transpose3(frame.matrix)));
    let spread = principal(second);
    let k = density * determinant;
    let v = spread.values;
    #{ ok: true, volume_m3: solid.volume * determinant * metres_per_unit * metres_per_unit * metres_per_unit,
       mass_kg: solid.volume * k, center_of_mass: map_point(frame, solid.centroid),
       diagonal_inertia: [k * (v[1] + v[2]), k * (v[0] + v[2]), k * (v[0] + v[1])],
       principal_axes: quaternion(spread.axes) }
}

/// The box around `points` as the shape frame has them.
fn bounds(points) {
    let low = points[0];
    let high = points[0];
    for p in points { for i in 0..3 { low[i] = min(low[i], p[i]); high[i] = max(high[i], p[i]); } }
    #{ low: low, high: high }
}

/// A collider for a mesh: its box, or its convex hull on the mesh itself.
fn mesh_collider(edit_target, source, solid, frame, request, proxy_path) {
    let box = bounds(source.attrs.points);
    let size = [0, 1, 2].map(|i| (box.high[i] - box.low[i]).to_float());
    let fill = solid.volume / (size[0] * size[1] * size[2]);
    let kind = if request.collider != () { request.collider } else if fill >= BOX_FILL { "box" } else { "convexHull" };
    if kind != "box" && kind != "convexHull" { return refuse("collider must be \"box\" or \"convexHull\""); }
    if kind == "convexHull" {
        let schemas = source.api_schemas;
        for schema in ["PhysicsCollisionAPI", "PhysicsMeshCollisionAPI"] {
            if !schemas.contains(schema) { schemas.push(schema); }
        }
        return #{ ok: true, kind: kind, path: source.path, box_fill: fill, ops: [
            #{ SetApiSchemas: #{ edit_target: edit_target, path: source.path, schemas: schemas } },
            #{ SetAttribute: #{ edit_target: edit_target, path: source.path, name: "physics:collisionEnabled", type_name: "bool", value: "true" } },
            #{ SetAttribute: #{ edit_target: edit_target, path: source.path, name: "physics:approximation", type_name: "token", value: "\"convexHull\"" } },
        ] };
    }
    // The box keeps the axes of the mesh, so it carries the rotation of the mesh.
    let rotation = source.attrs["xformOp:rotateXYZ"];
    let centre = map_point(frame, [0, 1, 2].map(|i| (box.low[i] + box.high[i]) / 2.0));
    let parent = assembly_builder::parent_path(proxy_path);
    let shape = assembly_builder::cube_shape_plan(edit_target, parent, proxy_path.split("/").pop(), 1.0, (), true);
    if !shape.ok { return shape; }
    let pose = assembly_builder::place_plan(edit_target, proxy_path, centre, rotation,
        [0, 1, 2].map(|i| size[i] * abs(frame.scale[i])));
    if !pose.ok { return pose; }
    let ops = shape.ops + pose.ops;
    for item in [["purpose", "proxy"], ["visibility", "invisible"]] {
        ops.push(#{ SetAttribute: #{ edit_target: edit_target, path: proxy_path, name: item[0], type_name: "token", value: "\"" + item[1] + "\"" } });
    }
    #{ ok: true, kind: kind, path: proxy_path, box_fill: fill, ops: ops }
}

// Why no body can be made at `path`, or (). The body and everything above it
// must keep lengths, and no body may already move this part of the scene.
fn body_obstacle(doc, path) {
    let at = path;
    while at != "/" && at != "" {
        let prim = assembly_builder::composed_query(doc, #{ path: at, children: false, schemas: true,
            attrs: ["xformOp:translate", "xformOp:rotateXYZ", "xformOp:scale", "xformOpOrder"] });
        if !assembly_builder::query_ok(prim) { return at + " is unavailable"; }
        if prim.api_schemas.contains("PhysicsRigidBodyAPI") {
            return at + " is already a rigid body; its mass covers this shape";
        }
        let frame = local_transform(prim.attrs, at);
        if !frame.ok { return frame.error; }
        for factor in frame.scale { if abs(factor - 1.0) > 1.0e-9 { return at + " is scaled, so lengths below it are not lengths of the stage"; } }
        at = assembly_builder::parent_path(at);
    }
    ()
}

/// The proposal for one shape; see the head of this file.
fn plan(doc, edit_target, request) {
    if doc == () || edit_target == () || !map_is(request) { return refuse("a document, an edit target and a request map are required"); }
    let path = request.path;
    if !string_is(path) || !path.starts_with("/") { return refuse("path must name one shape by its absolute USD path"); }
    let density = positive(request.density_kg_m3);
    if density == () { return refuse(path + ": density_kg_m3 is missing or not positive; geometry alone has no mass"); }
    if !string_is(request.length_unit) { return refuse(path + ": length_unit is missing; the mass depends on its cube"); }
    let metre = engineering_units::ucum_unit("m");
    let unit = engineering_units::ucum_unit(request.length_unit);
    let metres = if unit == () { () } else { engineering_convert_or_none(1.0, unit, metre) };
    if metres == () { return refuse(path + ": length_unit " + request.length_unit + " is not a known length"); }

    let source = ();
    try {
        source = assembly_builder::composed_query(doc, #{ path: path, children: false, schemas: true, attrs: ["points", "faceVertexCounts", "faceVertexIndices", "holeIndices", "orientation", "subdivisionScheme",
            "size", "radius", "height", "axis", "xformOp:translate", "xformOp:rotateXYZ", "xformOp:scale", "xformOpOrder"] });
    } catch (error) {
        return refuse(path + ": the shape cannot be read into a script: " + error);
    }
    if !assembly_builder::query_ok(source) { return refuse(path + " is not in the composed document"); }
    if source.type_name == "NurbsPatch" {
        return refuse(path + ": a NurbsPatch is a surface without a volume; state its mass by hand and use nurbs::propose_collision_proxy for its collider");
    }
    if !["Mesh", "Cube", "Cylinder"].contains(source.type_name) {
        return refuse(path + ": a Mesh, Cube or Cylinder is required, not " + source.type_name);
    }
    let body = assembly_builder::parent_path(path);
    if body == "/" || body == "" { return refuse(path + ": the shape needs an Xform above it to be the body"); }
    let obstacle = body_obstacle(doc, body);
    if obstacle != () { return refuse(obstacle); }
    let frame = local_transform(source.attrs, path);
    if !frame.ok { return frame; }

    let warnings = [];
    let name = if request.proxy_name == () { path.split("/").pop() + "Collider" } else { request.proxy_name };
    let proxy_path = body + "/" + name;
    let a = source.attrs;
    let solid = ();
    let collider = ();
    if source.type_name == "Mesh" {
        if a.holeIndices != () && !a.holeIndices.is_empty() { return refuse(path + ": a mesh with hole faces has no closed volume"); }
        solid = mesh_solid(a.points, a.faceVertexCounts, a.faceVertexIndices, a.orientation == "leftHanded");
        if solid.ok {
            if a.subdivisionScheme != "none" {
                warnings.push("the mass is that of the authored points; the mesh does not state subdivisionScheme = \"none\"");
            }
            collider = mesh_collider(edit_target, source, solid, frame, request, proxy_path);
        }
    } else {
        solid = analytic_solid(source.type_name, a);
        if solid.ok {
            collider = assembly_builder::collision_proxy_plan(doc, edit_target, path, proxy_path);
            collider.kind = source.type_name;
        }
    }
    if !solid.ok { return refuse(path + ": " + solid.error); }
    if !collider.ok { return refuse(path + ": " + collider.error); }
    let mass = mass_properties(solid, frame, density, metres);
    if !mass.ok { return refuse(path + ": " + mass.error); }

    // The body plan checks that a shape exists below the body; the collider is
    // part of this same plan, so the shape stands for it.
    let rigid = assembly_builder::existing_rigid_body_plan(doc, edit_target, body, mass.mass_kg,
        mass.center_of_mass, mass.diagonal_inertia, [path]);
    if !rigid.ok { return refuse(rigid.error); }
    let ops = rigid.ops;
    // The body plan states its two schemas only; the ones the Xform has stay.
    let schemas = assembly_builder::composed_query(doc, #{ path: body, children: false, schemas: true }).api_schemas;
    if !schemas.is_empty() {
        for schema in ["PhysicsRigidBodyAPI", "PhysicsMassAPI"] { if !schemas.contains(schema) { schemas.push(schema); } }
        ops.push(#{ SetApiSchemas: #{ edit_target: edit_target, path: body, schemas: schemas } });
    }
    ops += collider.ops;
    // The moments are along the principal axes, so USD wants both or neither.
    ops.push(#{ SetAttribute: #{ edit_target: edit_target, path: body, name: "physics:principalAxes",
        type_name: "quatf", value: assembly_edit::quat4_literal(mass.principal_axes) } });
    #{ ok: true, kind: "physics_proposal", source_path: path, body_path: body, generation: source.generation,
       collider: #{ kind: collider.kind, path: collider.path, box_fill: collider.box_fill },
       density_kg_m3: density, mass_kg: mass.mass_kg, volume_m3: mass.volume_m3, center_of_mass: mass.center_of_mass,
       diagonal_inertia: mass.diagonal_inertia, principal_axes: mass.principal_axes, warnings: warnings, ops: ops }
}
