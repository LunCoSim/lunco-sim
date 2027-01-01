//! USD physics **facts** for the linter — the rules live in authored policy.
//!
//! # The split
//!
//! Reading a composed stage is code: schemas, ancestry, joint relationships and
//! collider subtrees can only be answered by something that holds the stage. That
//! is this file, and it is tested as code.
//!
//! Deciding what is WRONG is policy: `assets/scripting/policy/lint_usd.rhai`,
//! entry `lint_usd(facts)`, reached through the `lint.usd` hook
//! ([`lunco_lint::run_lint`]). A rule can be added, tightened or silenced by
//! editing that script and re-registering the hook, then invoking the explicit
//! lint command against the selected composed stage — with no rebuild. That is
//! deliberate: a rule you cannot try immediately is a rule nobody writes.
//!
//! # Why this exists at all
//!
//! Every rover mounted four motors from `components/mobility/motor.usda`; the
//! asset applied `PhysicsRigidBodyAPI`; no joint attached them. Each became a
//! free body and fell out of the vehicle on the first physics step. The rovers
//! still drove, steered and made top speed — nothing failed, nothing logged. The
//! facts below are exactly what a rule needs to say so.
//!
//! # The fact table
//!
//! Vehicle geometry is also described — only renderable gprims below an
//! assembly body — so policy can distinguish a real collider, an owner-level
//! wheel projector, and explicitly visual-only decoration without scanning
//! materials or controllers:
//!
//! ```text
//! #{
//!   stage: "<identifier>",
//!   bodies: [ #{ path, type, kinematic, simulated, collider, subtree_collider,
//!                host_body, jointed, collider_min, collider_max } ],
//!   joints: [ #{ path, type, bodies: [path, …], resolved_bodies: [path, …], missing: [path, …] } ],
//!   vehicle_parts: [ #{ path, type, vehicle, body, purpose, collision_api,
//!                        collision_state, wheel_projector, physical_wheel,
//!                        rigid_body_api, collision_attribute_authored,
//!                        visual_only, shape_valid, contract } ],
//!   telemetry_declarations: [ #{ path, targets[], target_exists,
//!                                direct_surface, source_valid } ],
//!   prims: [ #{ path, type, parent, schemas[], attributes[],
//!                connected_attributes[], connections[], reals, epoch_jd } ],
//!   stand_in_lights: [ #{ path, targets: [ #{ path, exists, volume } ] } ],
//!   volume_lights: [ #{ path, volume, authored_inputs[] } ],
//!   draw_choices: [ #{ path, merge, schema } ],
//!   atmospheres: [ #{ path, enabled, body_id, body_has_air } ],
//!   flat_domes: [ path ],
//!   site_gravity_anchors: [ #{ path, body_id, body_valid } ],
//!   celestial_bodies: [ #{ path, body_id, body_id_valid } ],
//!   mass_inertia: [ #{ path, diagonal_inertia_authored, principal_axes_authored } ],
//!   nested_gprims: [ #{ path, type, ancestor, ancestor_type } ],
//!   model_kinds: [ #{ path, kind, model_kind, in_model_hierarchy,
//!                     parent, parent_kind, parent_group_kind } ],
//!   unregistered_properties: [ #{ path, name } ],
//! }
//! ```
//!
//! `prims` lists only prims that apply a schema or carry a connection. The last
//! four tables answer questions about EVERY prim — shape nesting, model
//! hierarchy, the project property namespace — so each is its own compact list
//! holding only the prims the question concerns.
//!
//! `host_body` is the nearest ANCESTOR body (empty when there is none) and
//! `jointed` says whether any joint holds this body — together they are the
//! nested-body question. `missing` lists joint targets that resolve to no body at
//! all; a target that is not itself a body but sits under one is NOT missing,
//! because that is how a mounted mechanism names its host (see the joint loop).
//!
//! # Topology is not enough
//!
//! Everything above except the last two fields is TOPOLOGY — schemas, ancestry,
//! joint targets — and topology cannot answer the question that actually breaks
//! mechanisms: which part reaches the ground FIRST. A landing leg can apply every
//! right schema, name every real body, validate clean, and still ground its strut
//! instead of its footpad, at which point the spring leaves the load path and
//! reads 0 N at 0 stroke while carrying the vehicle. Nothing logs it; the vehicle
//! sits level at a plausible height.
//!
//! Drive facts retain dimensional coefficients independent of authored mass;
//! the native solver owns effective inertia and implicit integration.
//!
//! `collider_min` / `collider_max` are the world-space bounds of everything a body
//! can touch the world with — the union over its collider subtree, taken through
//! the composed transform, so a raked strut measures where its corner actually
//! hangs. `[]` when the subtree states no bounds, which a rule must read as
//! UNKNOWN and never as zero.

use std::collections::{HashMap, HashSet};

use bevy::math::Vec3;
use lunco_hooks::HookValue as H;
use lunco_usd_bevy_core::program::ProgramGraph;
use lunco_usd_bevy_stage::read::runtime_port_provider;
use lunco_usd_bevy_stage::{MaterialTerminal, StageView, UsdRead};
use openusd::sdf::Path as SdfPath;
use openusd_schemas::physics::tokens as ptok;

/// The lint domain these facts belong to: hook `lint.usd`, policy
/// `assets/scripting/policy/lint_usd.rhai`.
pub const USD_LINT_DOMAIN: &str = "usd";

/// The nearest ancestor of `path` that is a body, if any.
fn host_body(bodies: &HashSet<String>, path: &str) -> Option<String> {
    let mut cur = SdfPath::new(path).ok()?.parent();
    while let Some(p) = cur {
        if p.is_abs_root() {
            return None;
        }
        let s = p.to_string();
        if bodies.contains(&s) {
            return Some(s);
        }
        cur = p.parent();
    }
    None
}

/// Every applied API schema on `prim`, by name — `UsdRead` only answers the
/// yes/no question, and a rule that asks about a schema this crate has never
/// heard of needs the list.
fn applied_schemas(reader: &StageView<'_>, prim: &SdfPath) -> Vec<String> {
    reader
        .stage()
        .prim(prim.clone())
        .expect("validated USD path")
        .api_schemas()
        .map(|v| v.iter().map(|s| s.as_str().to_string()).collect())
        .unwrap_or_default()
}

/// Whether `s` lies inside a body nested under `root` — i.e. belongs to someone
/// else's body rather than to `root`'s.
///
/// OWNERSHIP STOPS AT A BODY BOUNDARY, and it is the same rule the loader applies
/// when it attaches native colliders to a body. A foot mounted on a leg is
/// the leg's neighbour, not the leg's geometry: counting it as the leg's would
/// make a leg look like it reaches as low as its own foot, which is exactly the
/// question `sprung-foot-not-lowest` asks.
fn inside_nested_body(bodies: &HashSet<String>, root: &str, s: &str) -> bool {
    for b in bodies {
        if b == root || !b.starts_with(&format!("{root}/")) {
            continue;
        }
        if s == b || s.starts_with(&format!("{b}/")) {
            return true;
        }
    }
    false
}

/// Whether `path` or any descendant carries `PhysicsCollisionAPI`.
///
/// `sorted` is every prim path in lexical order, so a subtree is one contiguous
/// run starting at `path + '/'` — binary search rather than a stage walk per body.
fn subtree_has_collider(reader: &StageView<'_>, sorted: &[String], path: &str) -> bool {
    let prefix = format!("{path}/");
    let start = sorted.partition_point(|s| s.as_str() < prefix.as_str());
    for s in &sorted[start..] {
        if !s.starts_with(&prefix) {
            break;
        }
        if let Ok(p) = SdfPath::new(s) {
            if reader.has_api_schema(&p, ptok::PHYSICS_COLLISION_API) {
                return true;
            }
        }
    }
    false
}

/// Prims that author a non-zero `physics:mass` below a rigid body with no
/// authored total of its own, with the number of enabled colliders that carry
/// it. UsdPhysics counts only enabled colliders toward a body's implicit mass,
/// so a part with none contributes nothing. Colliders inside a nested body
/// belong to that body. A `LunCoMassContributionAPI` prim is an explicit point
/// mass rather than a collider part (`point_mass`); it must contain no
/// colliders, whatever its body authors.
fn mass_part_facts(
    reader: &StageView<'_>,
    paths: &[SdfPath],
    sorted: &[String],
    bodies: &HashSet<String>,
) -> Vec<H> {
    let enabled_collider = |path: &SdfPath| {
        reader.has_api_schema(path, ptok::PHYSICS_COLLISION_API)
            && lunco_usd_avian_reader::read_authored_bool_or_default(
                reader,
                path,
                ptok::PHYSICS_COLLISION_ENABLED,
                true,
            ) != Ok(false)
    };
    let mut parts = Vec::new();
    for p in paths {
        let path = p.to_string();
        if bodies.contains(&path) {
            continue;
        }
        // An explicit point mass is projected by its own owner, not through colliders.
        let point_mass = reader.has_api_schema(p, "LunCoMassContributionAPI");
        let Some(body) = host_body(bodies, &path) else {
            continue;
        };
        // A body's own authored total overrides every mass in its subtree.
        let body_mass = SdfPath::new(&body)
            .ok()
            .and_then(|body| {
                lunco_usd_avian_reader::read_authored_real(reader, &body, ptok::PHYSICS_MASS).ok()
            })
            .flatten();
        if !point_mass && body_mass.is_some_and(|mass| mass != 0.0) {
            continue;
        }
        let mass = match lunco_usd_avian_reader::read_authored_real(reader, p, ptok::PHYSICS_MASS) {
            Ok(Some(mass)) if mass != 0.0 => mass,
            _ => continue,
        };
        let prefix = format!("{path}/");
        let start = sorted.partition_point(|s| s.as_str() < prefix.as_str());
        let below = sorted[start..]
            .iter()
            .take_while(|s| s.starts_with(&prefix))
            .filter(|s| !inside_nested_body(bodies, &body, s))
            .filter_map(|s| SdfPath::new(s).ok())
            .filter(|s| enabled_collider(s))
            .count();
        let colliders = below + usize::from(enabled_collider(p));
        parts.push(H::map([
            ("path", H::str(path)),
            ("body", H::str(body)),
            ("mass", H::Float(mass)),
            ("enabled_colliders", H::Int(colliders as i64)),
            ("point_mass", H::Bool(point_mass)),
        ]));
    }
    parts
}

/// A gprim's own bounds in its LOCAL frame, before any transform.
///
/// The authored `extent` wins when present — it is what USD itself treats as a
/// boundable's bounds. The schema's fallback `extent` does not: it is the box of
/// a default-sized gprim, whatever this one authors. Otherwise the size is derived from the gprim's defining
/// attributes, using USD's schema defaults for anything unauthored, so a
/// hand-written `def Cube "X" {}` measures the same here as it renders.
///
/// `None` for a prim with no bounds we can state honestly — a `Mesh` with no
/// `extent`, or a type this does not know. A rule must treat that as "unknown",
/// never as "zero-sized", which is why it is an Option rather than a default.
fn local_bounds(reader: &StageView<'_>, p: &SdfPath) -> Option<(Vec3, Vec3)> {
    if reader.has_authored_attribute(p, "extent")
        && let Some(e) = reader.value::<Vec<[f32; 3]>>(p, "extent")
        && e.len() == 2
    {
        return Some((Vec3::from(e[0]), Vec3::from(e[1])));
    }
    let f = |name: &str, default: f64| reader.value::<f64>(p, name).unwrap_or(default) as f32;
    // `uniform token axis` names the axis a Cylinder/Cone/Capsule is built along.
    let along = |half_axis: f32, half_radial: f32| -> Vec3 {
        match reader.value_str(p, "axis").as_deref().unwrap_or("Z") {
            "X" => Vec3::new(half_axis, half_radial, half_radial),
            "Y" => Vec3::new(half_radial, half_axis, half_radial),
            _ => Vec3::new(half_radial, half_radial, half_axis),
        }
    };
    let half = match reader.prim_type_name(p)?.as_str() {
        "Cube" => Vec3::splat(f("size", 2.0) / 2.0),
        "Sphere" => Vec3::splat(f("radius", 1.0)),
        "Cylinder" => along(f("height", 2.0) / 2.0, f("radius", 1.0)),
        "Cone" => along(f("height", 2.0) / 2.0, f("radius", 1.0)),
        // A capsule's hemispherical caps stand proud of its cylinder by `radius`.
        "Capsule" => {
            let r = f("radius", 0.5);
            along(f("height", 1.0) / 2.0 + r, r)
        }
        _ => return None,
    };
    Some((-half, half))
}

/// A gprim's axis-aligned bounds in WORLD space.
///
/// The eight local corners are carried through the composed transform and
/// re-bounded, so a rotated or non-uniformly scaled part measures where it
/// actually sits — a landing strut raked 25° is exactly the case that matters,
/// and taking its local box as world would understate how low its corner hangs.
fn world_aabb(reader: &StageView<'_>, p: &SdfPath) -> Option<(Vec3, Vec3)> {
    let (lo, hi) = local_bounds(reader, p)?;
    let t = lunco_usd_bevy_stage::world_transform(reader, p).ok()?;
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for i in 0..8 {
        let c = Vec3::new(
            if i & 1 == 0 { lo.x } else { hi.x },
            if i & 2 == 0 { lo.y } else { hi.y },
            if i & 4 == 0 { lo.z } else { hi.z },
        );
        let w = t.transform_point(c);
        min = min.min(w);
        max = max.max(w);
    }
    Some((min, max))
}

/// The union of every collider's world bounds in `path`'s subtree (itself
/// included) — what the body can actually touch the world with.
fn collider_world_aabb(
    reader: &StageView<'_>,
    sorted: &[String],
    bodies: &HashSet<String>,
    path: &str,
) -> Option<(Vec3, Vec3)> {
    let prefix = format!("{path}/");
    let start = sorted.partition_point(|s| s.as_str() < prefix.as_str());
    let subtree = std::iter::once(path.to_string()).chain(
        sorted[start..]
            .iter()
            .take_while(|s| s.starts_with(&prefix))
            .cloned(),
    );
    let mut acc: Option<(Vec3, Vec3)> = None;
    for s in subtree {
        let Ok(p) = SdfPath::new(&s) else { continue };
        if !reader.has_api_schema(&p, ptok::PHYSICS_COLLISION_API) {
            continue;
        }
        if inside_nested_body(bodies, path, &s) {
            continue;
        }
        // Collision is opt-OUT: the API applied with `physics:collisionEnabled = 0`
        // is geometry the solver never sees, so it cannot be what grounds a leg.
        if reader.value::<bool>(&p, "physics:collisionEnabled") == Some(false) {
            continue;
        }
        let Some((lo, hi)) = world_aabb(reader, &p) else {
            continue;
        };
        acc = Some(match acc {
            None => (lo, hi),
            Some((a, b)) => (a.min(lo), b.max(hi)),
        });
    }
    acc
}

/// A world point as `[x, y, z]` for policy, or `[]` when there is none to state.
fn vec3_h(v: Option<Vec3>) -> H {
    match v {
        Some(v) => H::Array(vec![
            H::Float(v.x as f64),
            H::Float(v.y as f64),
            H::Float(v.z as f64),
        ]),
        None => H::Array(Vec::new()),
    }
}

/// Geometry types projected by the shared USD visual reader. Physics coverage
/// is about renderable vehicle parts, not every schema-bearing scope, material,
/// light, or controller prim.
fn is_vehicle_geometry_type(type_name: &str) -> bool {
    matches!(
        type_name,
        "Cube"
            | "Sphere"
            | "Cylinder"
            | "Cone"
            | "Capsule"
            | "Plane"
            | "Mesh"
            | "BasisCurves"
            | "NurbsCurves"
            | "NurbsPatch"
    )
}

/// Find the nearest path in candidates, including path itself.
fn nearest_path_in_set(candidates: &HashSet<String>, path: &SdfPath) -> Option<String> {
    let mut cur = Some(path.clone());
    while let Some(p) = cur {
        if p.is_abs_root() {
            return None;
        }
        let value = p.to_string();
        if candidates.contains(&value) {
            return Some(value);
        }
        cur = p.parent();
    }
    None
}

/// Whether the runtime body-collider reader sees a proxy description for body.
/// The walk stops at nested bodies, exactly as collider ownership does, so a
/// child wheel or articulated link cannot make its host body's render mesh
/// look intentionally excluded from collision.
fn body_has_proxy(
    reader: &StageView<'_>,
    sorted: &[String],
    bodies: &HashSet<String>,
    body: &str,
) -> Result<bool, String> {
    let prefix = body.to_string() + "/";
    let start = sorted.partition_point(|s| s.as_str() < prefix.as_str());
    for s in &sorted[start..] {
        if !s.starts_with(&prefix) {
            break;
        }
        if inside_nested_body(bodies, body, s) {
            continue;
        }
        let Ok(p) = SdfPath::new(s) else { continue };
        if is_vehicle_geometry_type(&reader.prim_type_name(&p).unwrap_or_default())
            && reader.purpose(&p)? == openusd_schemas::geom::Purpose::Proxy
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Composed collision coverage facts for every renderable part below a
/// vehicle assembly. The runtime has two legitimate owners beyond an ordinary
/// PhysicsCollisionAPI: a raycast wheel projector and standard purpose metadata.
/// Physical wheels still require their explicit USD body and collision contract.
fn vehicle_part_facts(
    reader: &StageView<'_>,
    paths: &[SdfPath],
    bodies: &HashSet<String>,
    vehicle_roots: &HashSet<String>,
    proxy_bodies: &HashSet<String>,
    physical_wheels: &HashSet<String>,
) -> Result<Vec<H>, String> {
    let mut facts = Vec::new();
    for path in paths {
        let Some(type_name) = reader.prim_type_name(path) else {
            continue;
        };
        if !is_vehicle_geometry_type(&type_name) {
            continue;
        }
        let Some(vehicle) = nearest_path_in_set(vehicle_roots, path) else {
            continue;
        };
        let body = nearest_path_in_set(bodies, path).unwrap_or_default();
        let collision_api = reader.has_api_schema(path, ptok::PHYSICS_COLLISION_API);
        let wheel_projector = reader.has_api_schema(path, "PhysxVehicleWheelAPI");
        let physical_wheel = physical_wheels.contains(path.as_str());
        let rigid_body_api = reader.has_api_schema(path, ptok::PHYSICS_RIGID_BODY_API);
        let collision_attribute_authored =
            reader.has_authored_attribute(path, ptok::PHYSICS_COLLISION_ENABLED);
        let collision_state = if collision_api {
            match lunco_usd_avian_reader::read_authored_bool_or_default(
                reader,
                path,
                ptok::PHYSICS_COLLISION_ENABLED,
                true,
            ) {
                Ok(true) => "enabled",
                Ok(false) => "disabled",
                Err(()) => "malformed",
            }
        } else {
            match reader.boolean(path, ptok::PHYSICS_COLLISION_ENABLED) {
                Some(true) => "enabled_without_api",
                Some(false) => "disabled",
                None if reader.has_authored_attribute(path, ptok::PHYSICS_COLLISION_ENABLED) => {
                    "malformed"
                }
                None => "missing",
            }
        };
        let purpose = reader.purpose(path)?;
        let render_excluded_by_proxy =
            purpose == openusd_schemas::geom::Purpose::Render && proxy_bodies.contains(&body);
        let visual_only = (purpose == openusd_schemas::geom::Purpose::Guide && !collision_api)
            || collision_state == "disabled"
            || render_excluded_by_proxy;
        let covered =
            wheel_projector || (collision_api && collision_state == "enabled" && !visual_only);
        let shape_valid = if covered && collision_api {
            matches!(
                lunco_usd_avian_reader::collider::build_collider_from_usd(reader, path),
                Ok(
                    lunco_usd_avian_reader::collider::ColliderBuildOutcome::Built(_)
                        | lunco_usd_avian_reader::collider::ColliderBuildOutcome::DeferredMeshAsset
                )
            )
        } else {
            true
        };
        let contract = if physical_wheel {
            if !rigid_body_api {
                "physical-missing-rigid-body"
            } else if !collision_api {
                "physical-missing-collider-api"
            } else if collision_state != "enabled" {
                "physical-invalid-collision"
            } else if !shape_valid {
                "physical-unsupported-collider"
            } else {
                "physical-collider"
            }
        } else if wheel_projector && rigid_body_api {
            "raycast-rigid-body"
        } else if wheel_projector
            && (collision_api || collision_attribute_authored)
            && collision_state != "disabled"
        {
            "raycast-collider"
        } else if wheel_projector {
            "projector"
        } else if visual_only {
            "visual-only"
        } else if !collision_api {
            "missing-collider-api"
        } else if collision_state != "enabled" {
            "malformed-collision-enabled"
        } else if !shape_valid {
            "unsupported-collider"
        } else {
            "collider"
        };
        facts.push(H::map([
            ("path", H::str(path.to_string())),
            ("type", H::str(type_name)),
            ("vehicle", H::str(vehicle)),
            ("body", H::str(body)),
            ("purpose", H::str(purpose.as_token())),
            ("collision_api", H::Bool(collision_api)),
            ("collision_state", H::str(collision_state)),
            ("wheel_projector", H::Bool(wheel_projector)),
            ("physical_wheel", H::Bool(physical_wheel)),
            ("rigid_body_api", H::Bool(rigid_body_api)),
            (
                "collision_attribute_authored",
                H::Bool(collision_attribute_authored),
            ),
            (
                "render_excluded_by_proxy",
                H::Bool(render_excluded_by_proxy),
            ),
            ("visual_only", H::Bool(visual_only)),
            ("shape_valid", H::Bool(shape_valid)),
            ("contract", H::str(contract)),
        ]));
    }
    Ok(facts)
}

/// Generic USD facts for the authored telemetry contract. The runtime accepts
/// an omitted target only when the declaration prim itself publishes the
/// requested port; a metadata Scope must name its measured prim explicitly.
fn telemetry_declaration_facts(reader: &StageView<'_>, paths: &[SdfPath]) -> Vec<H> {
    let known: HashSet<String> = paths.iter().map(ToString::to_string).collect();
    paths
        .iter()
        .filter(|path| reader.boolean(path, "lunco:telemetry") == Some(true))
        .map(|path| {
            let targets: Vec<String> = reader
                .rel_targets(path, "lunco:telemetry:target")
                .into_iter()
                .map(|target| target.to_string())
                .collect();
            let port = reader.text(path, "lunco:telemetry:port");
            let reflect = reader.text(path, "lunco:telemetry:reflect");
            let direct_surface = port.as_deref().is_some_and(|port| {
                !port.is_empty()
                    && reader.attr_names(path).iter().any(|name| {
                        name == &format!("outputs:{port}") || name == &format!("inputs:{port}")
                    })
            });
            let source_valid = port.as_ref().is_some_and(|value| !value.is_empty())
                || reflect.as_ref().is_some_and(|value| !value.is_empty());
            let target_exists = targets.iter().all(|target| known.contains(target));
            H::map([
                ("path", H::str(path.to_string())),
                (
                    "targets",
                    H::Array(targets.into_iter().map(H::str).collect()),
                ),
                ("target_exists", H::Bool(target_exists)),
                ("direct_surface", H::Bool(direct_surface)),
                ("source_valid", H::Bool(source_valid)),
            ])
        })
        .collect()
}

/// The semantic drive facts consumed by `lint_usd`.
///
/// This deliberately calls the same composed USD joint reader that the runtime
/// projection uses. The linter must report the motor model the loader will
/// actually install, not re-interpret raw `drive:*` attributes through a
/// second unit-conversion or defaulting path.
fn drive_facts(reader: &StageView<'_>, joint_paths: &[SdfPath]) -> Vec<H> {
    let mut drives = Vec::new();
    for path in joint_paths {
        let Some(spec) = lunco_usd_avian_reader::joint::read_joint_spec_for_lint(reader, path)
        else {
            continue;
        };
        let Some(drive) = spec.drive else {
            continue;
        };

        let realization = match drive
            .drive_type
            .unwrap_or(openusd_schemas::physics::DriveType::Force)
        {
            openusd_schemas::physics::DriveType::Force => "force_based",
            openusd_schemas::physics::DriveType::Acceleration => "acceleration_based",
        };
        let stiffness = drive.stiffness.unwrap_or(0.0);
        let damping = drive.damping.unwrap_or(0.0);
        drives.push(H::map([
            ("path", H::str(path.to_string())),
            ("joint_type", H::str(spec.joint_type)),
            ("body0", H::str(spec.body0_path)),
            ("body1", H::str(spec.body1_path)),
            ("realization", H::str(realization)),
            ("valid", H::Bool(drive.motor_model().is_ok())),
            ("stiffness", H::Float(stiffness)),
            ("damping", H::Float(damping)),
            (
                "max_force",
                drive.max_force.map(H::Float).unwrap_or(H::Unit),
            ),
        ]));
    }
    drives
}

/// Authored joint armatures, judged by the same reader and validation the
/// runtime projection uses before installing the rotor inertia.
fn armature_facts(reader: &StageView<'_>, joint_paths: &[SdfPath]) -> Vec<H> {
    joint_paths
        .iter()
        .filter_map(|path| {
            let spec = lunco_usd_avian_reader::joint::read_joint_spec_for_lint(reader, path)?;
            let armature = spec.armature?;
            let error = spec.armature().err();
            Some(H::map([
                ("path", H::str(path.to_string())),
                ("joint_type", H::str(spec.joint_type)),
                ("armature", H::Float(armature)),
                ("valid", H::Bool(error.is_none())),
                ("error", error.map(H::str).unwrap_or(H::Unit)),
            ]))
        })
        .collect()
}

/// Whether the registry gives a body air.
fn has_air(body: i32) -> bool {
    lunco_celestial::CelestialBodyRegistry::default_system()
        .get(body)
        .is_some_and(|body| body.air.is_some())
}

/// The site anchor selects body-surface gravity, so lint needs to compare its
/// body identity with the composed celestial declarations. Keep value
/// extraction beside the other composed-stage facts; the Rhai policy owns the
/// diagnostic and repair guidance.
fn site_gravity_facts(reader: &StageView<'_>, paths: &[SdfPath]) -> (Vec<H>, Vec<H>) {
    let anchors = reader
        .default_prim()
        .and_then(|name| SdfPath::new(&format!("/{name}")).ok())
        .filter(|root| {
            ["lat", "lon", "height", "body"]
                .iter()
                .any(|field| reader.has_authored_attribute(root, &format!("lunco:anchor:{field}")))
        })
        .map(|root| {
            let body_authored = reader.has_authored_attribute(&root, "lunco:anchor:body");
            let body_id = if body_authored {
                reader.value::<i32>(&root, "lunco:anchor:body")
            } else {
                Some(lunco_celestial::ephemeris_id::MOON)
            };
            vec![H::map([
                ("path", H::str(root.to_string())),
                (
                    "body_id",
                    body_id.map(|id| H::Int(i64::from(id))).unwrap_or(H::Unit),
                ),
                ("body_valid", H::Bool(body_id.is_some_and(|id| id != 0))),
                ("body_has_air", H::Bool(body_id.is_some_and(has_air))),
            ])]
        })
        .unwrap_or_default();

    let bodies = paths
        .iter()
        .filter(|path| reader.has_api_schema(path, "LunCoCelestialBodyAPI"))
        .map(|path| {
            let body_id = reader.value::<i32>(path, "lunco:body");
            H::map([
                ("path", H::str(path.to_string())),
                (
                    "body_id",
                    body_id.map(|id| H::Int(i64::from(id))).unwrap_or(H::Unit),
                ),
                ("body_id_valid", H::Bool(body_id.is_some_and(|id| id != 0))),
            ])
        })
        .collect();
    (anchors, bodies)
}

/// The property namespace of the project schema family. A name under it is a
/// contract some LunCoSim reader consumes, so the registry is expected to
/// declare it.
const PROJECT_PROPERTY_NAMESPACE: &str = "lunco:";

/// Real-valued scalar value types, the ones [`UsdRead::real`] converts.
fn is_real_scalar_type(type_name: &str) -> bool {
    matches!(type_name, "double" | "float" | "int" | "int64")
}

/// Every property name under [`PROJECT_PROPERTY_NAMESPACE`] that a schema of
/// the stage's own registry declares, attributes and relationships alike.
fn registered_project_properties(reader: &StageView<'_>) -> HashSet<String> {
    let registry = reader.stage().schema_registry();
    let mut declared = HashSet::new();
    for info in registry.schema_infos() {
        let identifier = info.identifier();
        let Some(definition) = registry
            .concrete_prim_definition(identifier)
            .or_else(|| registry.api_prim_definition(identifier))
        else {
            continue;
        };
        for name in definition.property_names() {
            if name.as_str().starts_with(PROJECT_PROPERTY_NAMESPACE) {
                declared.insert(name.as_str().to_string());
            }
        }
    }
    declared
}

/// The inertia opinions of every `PhysicsMassAPI` prim that authors one.
///
/// UsdPhysics states `physics:diagonalInertia` along `physics:principalAxes`,
/// so the two are a pair. Each side is "authored" when a layer holds a value
/// opinion for it, the same test the mass reader applies.
fn mass_inertia_facts(reader: &StageView<'_>, paths: &[SdfPath]) -> Vec<H> {
    paths
        .iter()
        .filter(|path| reader.has_api_schema(path, "PhysicsMassAPI"))
        .filter_map(|path| {
            let diagonal_inertia =
                reader.has_authored_attribute(path, ptok::PHYSICS_DIAGONAL_INERTIA);
            let principal_axes = reader.has_authored_attribute(path, ptok::PHYSICS_PRINCIPAL_AXES);
            (diagonal_inertia || principal_axes).then(|| {
                H::map([
                    ("path", H::str(path.to_string())),
                    ("diagonal_inertia_authored", H::Bool(diagonal_inertia)),
                    ("principal_axes_authored", H::Bool(principal_axes)),
                ])
            })
        })
        .collect()
}

/// Every `Boundable` prim that sits below a `Gprim`, with its nearest such
/// ancestor.
///
/// Type derivation is the stage registry's, so a `PointInstancer` under a
/// `Mesh` is listed as a `Mesh` under a `Mesh` is. USD cannot compute the outer
/// shape's extent or control the two prims' visibility separately.
fn nested_gprim_facts(reader: &StageView<'_>, paths: &[SdfPath]) -> Result<Vec<H>, String> {
    let is_a = |path: &SdfPath, schema: &str| -> Result<bool, String> {
        reader
            .stage()
            .prim(path)
            .map_err(|error| format!("{path}: {error}"))?
            .is_a(schema)
            .map_err(|error| format!("{path}: schema type is unreadable: {error}"))
    };
    let mut gprims = HashSet::new();
    for path in paths {
        if is_a(path, "Gprim")? {
            gprims.insert(path.to_string());
        }
    }
    let mut nested = Vec::new();
    for path in paths {
        let Some(ancestor) = path
            .parent()
            .and_then(|parent| nearest_path_in_set(&gprims, &parent))
        else {
            continue;
        };
        if !is_a(path, "Boundable")? {
            continue;
        }
        let ancestor_type = SdfPath::new(&ancestor)
            .ok()
            .and_then(|ancestor| reader.prim_type_name(&ancestor))
            .unwrap_or_default();
        nested.push(H::map([
            ("path", H::str(path.to_string())),
            (
                "type",
                H::str(reader.prim_type_name(path).unwrap_or_default()),
            ),
            ("ancestor", H::str(ancestor)),
            ("ancestor_type", H::str(ancestor_type)),
        ]));
    }
    Ok(nested)
}

/// Every prim that authors `kind`, with its place in the model hierarchy.
///
/// `model_kind` and `parent_group_kind` are the stage kind registry's reading
/// of the two kinds; `in_model_hierarchy` is the stage's own `IsModel`: a model
/// kind whose every ancestor is a group kind. The pseudo-root is a group, so a
/// root prim reports `parent = "/"` and `parent_group_kind = true`.
fn model_kind_facts(reader: &StageView<'_>, paths: &[SdfPath]) -> Result<Vec<H>, String> {
    let kinds = reader.stage().schema_registry().kinds();
    let mut facts = Vec::new();
    for path in paths {
        let Some(kind) = reader.kind(path).filter(|kind| !kind.is_empty()) else {
            continue;
        };
        let in_model_hierarchy = reader
            .stage()
            .prim(path)
            .map_err(|error| format!("{path}: {error}"))?
            .is_model()
            .map_err(|error| format!("{path}: model hierarchy is unreadable: {error}"))?;
        let parent = path.parent().filter(|parent| !parent.is_abs_root());
        let parent_kind = parent
            .as_ref()
            .and_then(|parent| reader.kind(parent))
            .unwrap_or_default();
        facts.push(H::map([
            ("path", H::str(path.to_string())),
            ("model_kind", H::Bool(kinds.is_model(&kind))),
            ("kind", H::str(kind)),
            ("in_model_hierarchy", H::Bool(in_model_hierarchy)),
            (
                "parent",
                H::str(
                    parent
                        .as_ref()
                        .map_or_else(|| "/".to_string(), ToString::to_string),
                ),
            ),
            (
                "parent_group_kind",
                H::Bool(parent.is_none() || kinds.is_group(&parent_kind)),
            ),
            ("parent_kind", H::str(parent_kind)),
        ]));
    }
    Ok(facts)
}

/// Everything policy needs to judge a stage's physics authoring.
///
/// Pure — no ECS, no side effects — so it can be built from a live scene, from
/// `ValidateAsset`'s pre-flight compose, or from a test fixture, and all three
/// then get identical findings from identical rules.
pub fn physics_facts(reader: &StageView<'_>) -> Result<H, String> {
    let paths: Vec<SdfPath> = reader.prim_paths();
    let telemetry_declarations = telemetry_declaration_facts(reader, &paths);
    let root_spawnable = reader
        .default_prim()
        .and_then(|name| SdfPath::new(&format!("/{name}")).ok())
        .and_then(|root| reader.value::<bool>(&root, "lunco:spawnable"))
        .map(H::Bool)
        .unwrap_or(H::Unit);

    // `physics:collisionEnabled = true` is only meaningful on a prim that
    // applies PhysicsCollisionAPI. Terrain is the deliberate projector
    // exception: its owning LunCoTerrainAPI admits the terrain surface. Wheels
    // are not an exception. Their dedicated wheel-realization rule owns the
    // diagnostic because the correct repair differs by realization: raycast
    // wheels must remove collision authoring, while physical wheels must add
    // PhysicsCollisionAPI. Catching wheels in both rules would suggest the
    // wrong repair and duplicate one authored mistake.
    let collision_enabled_without_api: Vec<H> = paths
        .iter()
        .filter(|p| {
            reader.boolean(p, ptok::PHYSICS_COLLISION_ENABLED) == Some(true)
                && !reader.has_api_schema(p, ptok::PHYSICS_COLLISION_API)
                && !reader.has_api_schema(p, "LunCoTerrainAPI")
                && !reader.has_api_schema(p, "PhysxVehicleWheelAPI")
        })
        .map(|p| H::str(p.to_string()))
        .collect();

    let mut bodies: HashSet<String> = HashSet::new();
    let mut joint_paths: Vec<SdfPath> = Vec::new();
    for p in &paths {
        if reader.has_api_schema(p, ptok::PHYSICS_RIGID_BODY_API) {
            bodies.insert(p.to_string());
        }
        let is_joint = reader
            .prim_type_name(p)
            .map(|t| t.starts_with("Physics") && t.ends_with("Joint"))
            .unwrap_or(false);
        if is_joint {
            joint_paths.push(p.clone());
        }
    }

    // Joint facts first: which bodies are attached, and which targets do not
    // name a body at all.
    let mut attached: HashSet<String> = HashSet::new();
    let mut joints: Vec<H> = Vec::new();
    for jp in &joint_paths {
        let mut targets: Vec<String> = Vec::new();
        for rel in ["physics:body0", "physics:body1"] {
            for t in reader.rel_targets(jp, rel) {
                let s = t.to_string();
                if !s.is_empty() {
                    targets.push(s);
                }
            }
        }
        // A joint endpoint that is not itself a body RESOLVES TO ITS NEAREST
        // ANCESTOR BODY — the UsdPhysics rule, and the one
        // `joint_endpoint_that_is_not_a_body_resolves_to_its_nearest_ancestor_body`
        // pins in the loader. It is how every mounted mechanism works:
        // `components/comms/antenna.usda` names its own root Xform, because a
        // component cannot know the host it will be parented under. So `missing`
        // is "resolves to NO body", not "is not a body" — the latter reported all
        // 73 shipped antennas, landers and masts as broken mechanisms while the
        // asset's own doc comment described the construction as intended.
        let resolved: Vec<String> = targets
            .iter()
            .map(|t| {
                if bodies.contains(t) {
                    t.clone()
                } else {
                    host_body(&bodies, t).unwrap_or_else(|| t.clone())
                }
            })
            .collect();
        let missing = targets
            .iter()
            .filter(|t| !bodies.contains(*t) && host_body(&bodies, t).is_none())
            .cloned();
        // The RESOLVED endpoints, so `jointed` answers "is this body held" rather
        // than "was this body's path typed into a joint".
        attached.extend(resolved.iter().cloned());
        joints.push(H::map([
            ("path", H::str(jp.to_string())),
            (
                "type",
                H::str(reader.prim_type_name(jp).unwrap_or_default()),
            ),
            (
                "bodies",
                H::Array(targets.iter().cloned().map(H::str).collect()),
            ),
            (
                "resolved_bodies",
                H::Array(resolved.iter().cloned().map(H::str).collect()),
            ),
            ("missing", H::Array(missing.map(H::str).collect())),
        ]));
    }

    // A wheel becomes the physical realization only when a standard revolute
    // joint names it as body1. Keep this derived set identical to the runtime
    // discriminator; a wheel's parent or a name such as `Wheel_FL` is not enough.
    let physical_wheels: HashSet<String> = joint_paths
        .iter()
        .filter(|jp| reader.prim_type_name(jp).as_deref() == Some("PhysicsRevoluteJoint"))
        .flat_map(|jp| reader.rel_targets(jp, "physics:body1"))
        .filter(|target| reader.has_api_schema(target, "PhysxVehicleWheelAPI"))
        .map(|target| target.to_string())
        .collect();

    // Authored never-collide pairs. The rel is a promise the loader keeps at
    // RUNTIME, where a target that never spawns is a warning 10 seconds into a
    // run; here it is decidable from the stage alone. `owner` is the body each
    // end belongs to. Native collider endpoints retain source identity, while two
    // surfaces attached to the same body cannot collide with one another.
    let known: HashSet<String> = paths.iter().map(|p| p.to_string()).collect();
    let mut filtered_pairs: Vec<H> = Vec::new();
    for p in &paths {
        if !reader.has_api_schema(p, ptok::PHYSICS_FILTERED_PAIRS_API) {
            continue;
        }
        let path = p.to_string();
        let owner_of = |s: &str| {
            if bodies.contains(s) {
                s.to_string()
            } else {
                host_body(&bodies, s).unwrap_or_default()
            }
        };
        let targets: Vec<String> = reader
            .rel_targets(p, ptok::PHYSICS_FILTERED_PAIRS)
            .into_iter()
            .map(|t| t.to_string())
            .filter(|t| !t.is_empty())
            .collect();
        let missing = targets.iter().filter(|t| !known.contains(*t)).cloned();
        let owners = targets.iter().map(|t| owner_of(t));
        filtered_pairs.push(H::map([
            ("path", H::str(path.clone())),
            ("owner", H::str(owner_of(&path))),
            (
                "targets",
                H::Array(targets.iter().cloned().map(H::str).collect()),
            ),
            ("target_owners", H::Array(owners.map(H::str).collect())),
            ("missing", H::Array(missing.map(H::str).collect())),
        ]));
    }

    // Collision groups. A group whose collection includes nothing that exists, or
    // that filters against a prim which is not a group, is authoring that reads as
    // protection and is not — decidable here, and at runtime only a warning in a
    // log nobody is watching.
    let mut collision_groups: Vec<H> = Vec::new();
    let group_paths: HashSet<String> = paths
        .iter()
        .filter(|p| reader.prim_type_name(p).as_deref() == Some(ptok::PHYSICS_COLLISION_GROUP))
        .map(|p| p.to_string())
        .collect();
    for p in &paths {
        let path = p.to_string();
        if !group_paths.contains(&path) {
            continue;
        }
        let includes: Vec<String> = reader
            .rel_targets(p, "collection:colliders:includes")
            .into_iter()
            .map(|t| t.to_string())
            .collect();
        let filtered: Vec<String> = reader
            .rel_targets(p, ptok::PHYSICS_FILTERED_GROUPS)
            .into_iter()
            .map(|t| t.to_string())
            .collect();
        // An include is a SUBTREE root, so "exists" means some prim is it or under
        // it — an include naming a prim that was renamed matches nothing at all.
        let missing_includes = includes
            .iter()
            .filter(|t| {
                !known
                    .iter()
                    .any(|k| k == *t || k.starts_with(&format!("{t}/")))
            })
            .cloned();
        let missing_filtered = filtered
            .iter()
            .filter(|t| !group_paths.contains(*t))
            .cloned();
        collision_groups.push(H::map([
            ("path", H::str(path)),
            (
                "merge",
                H::str(
                    reader
                        .text(p, ptok::PHYSICS_MERGE_GROUP)
                        .unwrap_or_default(),
                ),
            ),
            (
                "invert",
                H::Bool(
                    reader
                        .boolean(p, ptok::PHYSICS_INVERT_FILTERED_GROUPS)
                        .unwrap_or(false),
                ),
            ),
            (
                "includes",
                H::Array(includes.iter().cloned().map(H::str).collect()),
            ),
            (
                "filtered",
                H::Array(filtered.iter().cloned().map(H::str).collect()),
            ),
            (
                "missing_includes",
                H::Array(missing_includes.map(H::str).collect()),
            ),
            (
                "missing_filtered",
                H::Array(missing_filtered.map(H::str).collect()),
            ),
        ]));
    }

    let mut sorted: Vec<String> = paths.iter().map(|p| p.to_string()).collect();
    sorted.sort();

    let vehicle_roots: HashSet<String> = paths
        .iter()
        .filter(|p| {
            reader.kind(p).as_deref() == Some("assembly")
                && reader.has_api_schema(p, ptok::PHYSICS_RIGID_BODY_API)
        })
        .map(ToString::to_string)
        .collect();
    let proxy_bodies: HashSet<String> = bodies
        .iter()
        .map(|body| {
            body_has_proxy(reader, &sorted, &bodies, body)
                .map(|has_proxy| has_proxy.then(|| body.clone()))
        })
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .collect();
    let vehicle_parts = vehicle_part_facts(
        reader,
        &paths,
        &bodies,
        &vehicle_roots,
        &proxy_bodies,
        &physical_wheels,
    )?;
    let (site_gravity_anchors, celestial_bodies) = site_gravity_facts(reader, &paths);

    let mass_parts = mass_part_facts(reader, &paths, &sorted, &bodies);
    let mass_inertia = mass_inertia_facts(reader, &paths);
    let nested_gprims = nested_gprim_facts(reader, &paths)?;
    let model_kinds = model_kind_facts(reader, &paths)?;
    let registered_properties = registered_project_properties(reader);
    let mut unregistered_properties: Vec<H> = Vec::new();

    let mut body_facts: Vec<H> = Vec::new();
    let mut unsupported_program_prims: Vec<H> = Vec::new();
    let mut connector_programs: Vec<H> = Vec::new();
    let mut stand_in_lights: Vec<H> = Vec::new();
    let mut volume_lights: Vec<H> = Vec::new();
    let mut draw_choices: Vec<H> = Vec::new();
    let mut atmospheres: Vec<H> = Vec::new();
    let mut flat_domes: Vec<H> = Vec::new();
    let is_volume = |prim: &SdfPath| {
        matches!(
            reader.bound_terminal(prim),
            Ok(Some(shader)) if shader.terminal == MaterialTerminal::Volume
        )
    };
    for p in &paths {
        if reader.has_api_schema(p, "VolumeLightAPI") {
            let authored_inputs = reader
                .attr_names(p)
                .into_iter()
                .filter(|name| name.starts_with("inputs:"))
                .filter(|name| reader.has_authored_attribute(p, name))
                .map(H::str)
                .collect();
            volume_lights.push(H::map([
                ("path", H::str(p.to_string())),
                ("volume", H::Bool(is_volume(p))),
                ("authored_inputs", H::Array(authored_inputs)),
            ]));
        }
        if reader.has_authored_attribute(p, "lunco:draw:merge") {
            draw_choices.push(H::map([
                ("path", H::str(p.to_string())),
                (
                    "merge",
                    H::str(reader.text(p, "lunco:draw:merge").unwrap_or_default()),
                ),
                ("schema", H::Bool(reader.has_api_schema(p, "LunCoDrawAPI"))),
            ]));
        }
        if reader.has_api_schema(p, "LunCoAtmosphereAPI") {
            let body_id = reader.value::<i32>(p, "lunco:atmosphere:body");
            atmospheres.push(H::map([
                ("path", H::str(p.to_string())),
                (
                    "enabled",
                    H::Bool(
                        reader
                            .boolean(p, "lunco:atmosphere:enabled")
                            .unwrap_or(true),
                    ),
                ),
                ("body_id", body_id.map_or(H::Unit, |id| H::Int(id.into()))),
                ("body_has_air", H::Bool(body_id.is_some_and(has_air))),
            ]));
        }
        if reader.type_name(p).as_deref() == Some("DomeLight")
            && !reader.has_authored_attribute(p, "inputs:texture:file")
        {
            flat_domes.push(H::str(p.to_string()));
        }
        let stands_for = reader.rel_targets(p, "lunco:light:standsFor");
        if !stands_for.is_empty() {
            let targets = stands_for
                .into_iter()
                .map(|target| {
                    let exists = reader.has_prim(&target);
                    let volume = exists && is_volume(&target);
                    H::map([
                        ("path", H::str(target.to_string())),
                        ("exists", H::Bool(exists)),
                        ("volume", H::Bool(volume)),
                    ])
                })
                .collect();
            stand_in_lights.push(H::map([
                ("path", H::str(p.to_string())),
                ("targets", H::Array(targets)),
            ]));
        }
        if reader.prim_type_name(p).as_deref() == Some("LunCoProgram") {
            unsupported_program_prims.push(H::str(p.to_string()));
        }
        let path = p.to_string();
        if !bodies.contains(&path) {
            continue;
        }
        let own_collider = reader.has_api_schema(p, ptok::PHYSICS_COLLISION_API);
        let aabb = collider_world_aabb(reader, &sorted, &bodies, &path);
        body_facts.push(H::map([
            ("path", H::str(path.clone())),
            ("type", H::str(reader.prim_type_name(p).unwrap_or_default())),
            (
                "kinematic",
                H::Bool(
                    reader
                        .boolean(p, ptok::PHYSICS_KINEMATIC_ENABLED)
                        .unwrap_or(false),
                ),
            ),
            (
                "simulated",
                H::Bool(
                    reader
                        .boolean(p, ptok::PHYSICS_RIGID_BODY_ENABLED)
                        .unwrap_or(true),
                ),
            ),
            ("collider", H::Bool(own_collider)),
            (
                "subtree_collider",
                H::Bool(own_collider || subtree_has_collider(reader, &sorted, &path)),
            ),
            (
                "host_body",
                H::str(host_body(&bodies, &path).unwrap_or_default()),
            ),
            ("jointed", H::Bool(attached.contains(&path))),
            // WHERE the body can touch the world, not just whether it can. Every
            // other fact here is topological — schemas, ancestry, joint targets —
            // and topology cannot answer the question that actually breaks
            // mechanisms: which part reaches the ground FIRST. `[]` when nothing
            // in the subtree has statable bounds, so a rule can tell "no collider"
            // from "collider of unknown size" instead of reading both as zero.
            // A shaping transform on the BODY prim itself. Harmless for a lone
            // test rig; a design fault on anything that hosts a part, because a
            // child cannot be placed in a frame that stretches it.
            (
                "scale_nonuniform",
                H::Bool(
                    reader
                        .value_vec3(p, "xformOp:scale")
                        .is_some_and(|v| v[0] != v[1] || v[1] != v[2]),
                ),
            ),
            ("collider_min", vec3_h(aabb.map(|b| b.0))),
            ("collider_max", vec3_h(aabb.map(|b| b.1))),
        ]));
    }

    // The GENERIC projection: every prim that applies any schema at all, with its
    // type, its parent, applied schemas, and property names. `bodies`/`joints` above are
    // pre-chewed answers to the questions we already know we ask; this is what
    // lets a NEW rule ask a NEW question — "PhysicsMassAPI on a prim inside no
    // body", "a motor with no shaft binding", "a collider outside every
    // body" — without a Rust change, which is the whole point of putting rules in
    // rhai. Bounded by schema'd prims (hundreds), not by prim count (thousands).
    let mut prims: Vec<H> = Vec::new();
    let mut collections: Vec<H> = Vec::new();
    let mut expansions: Vec<(openusd::usd::MembershipQuery, Option<String>)> = Vec::new();
    let mut network_roots: Vec<H> = Vec::new();
    for p in &paths {
        if lunco_usd_bevy_core::program::is_domain_network_root(reader, p) {
            let (members, collection_error) = match reader.collection_members(p, "components") {
                Ok(members) => (members, String::new()),
                Err(error) => (Vec::new(), error),
            };
            let member_names: HashSet<String> = members.iter().map(ToString::to_string).collect();
            let (synthesizer, synthesizer_error) =
                if reader.has_api_schema(p, "LunCoDomainSynthesisAPI") {
                    (
                        reader
                            .text(p, "lunco:synthesizer")
                            .filter(|name| !name.is_empty())
                            .unwrap_or_default(),
                        String::new(),
                    )
                } else {
                    match lunco_usd_bevy_core::program::derive_synthesizer_name(reader, p) {
                        Ok(name) => (name, String::new()),
                        Err(error) => (String::new(), error),
                    }
                };
            let mut modelica_members = HashSet::new();
            let mut graph_edges = Vec::<(String, String)>::new();
            let mut dangling_connectors = Vec::new();
            let mut modelica_member_count = 0_i64;
            let mut invalid_program_sources = Vec::new();
            let mut invalid_causal_properties = Vec::new();
            let mut boundary_sources: HashMap<String, Vec<String>> = HashMap::new();
            let root_attributes = reader.attr_names(p);
            let boundary = lunco_usd_bevy_core::program::ModelicaNetworkBoundaryIndex::new(
                p,
                &root_attributes,
                &members,
            );
            for attr in &root_attributes {
                let connections = reader.connections(p, attr);
                if (boundary.is_network_boundary_output(reader, attr) && connections.len() != 1)
                    || (attr.starts_with("inputs:") && connections.len() > 1)
                {
                    invalid_causal_properties.push(format!("{p}.{attr}"));
                }
                if let Some(name) = attr.strip_prefix("inputs:") {
                    if let [source] = connections.as_slice() {
                        boundary_sources
                            .entry(source.to_string())
                            .or_default()
                            .push(name.to_string());
                    }
                }
            }
            let ambiguous_boundary_sources =
                boundary_sources
                    .into_iter()
                    .filter_map(|(source, boundaries)| {
                        (boundaries.len() > 1).then(|| {
                            format!("{} inputs {} resolve to {source}", p, boundaries.join(", "))
                        })
                    });
            for member in &members {
                if !reader.has_api_schema(member, "LunCoProgramAPI") {
                    continue;
                }
                let member_name = member.to_string();
                // ONE definition of the authored program contract, shared with
                // the runtime projector. The class itself is resolved from the
                // loaded source by lunco-usd-sim; lint must not invent one from
                // the asset path.
                let Ok(_) = lunco_usd_bevy_core::program::modelica_source_ref(reader, member)
                else {
                    invalid_program_sources.push(member_name.clone());
                    continue;
                };
                modelica_member_count += 1;
                modelica_members.insert(member_name.clone());
                for attr in reader.attr_names(member) {
                    if (attr.starts_with("inputs:") || attr.starts_with("outputs:"))
                        && reader.connections(member, &attr).len() > 1
                    {
                        invalid_causal_properties.push(format!("{member_name}.{attr}"));
                    }
                    let Some(connector) = attr.strip_prefix("connectors:") else {
                        continue;
                    };
                    for target in reader.connections(member, &attr) {
                        let target_string = target.to_string();
                        let Some((target_prim, target_connector)) =
                            target_string.split_once(".connectors:")
                        else {
                            dangling_connectors
                                .push(format!("{member_name}.connectors:{connector}"));
                            continue;
                        };
                        if !member_names.contains(target_prim) {
                            dangling_connectors
                                .push(format!("{member_name}.connectors:{connector}"));
                            continue;
                        }
                        let target_exists = SdfPath::new(target_prim).ok().is_some_and(|path| {
                            reader
                                .attr_names(&path)
                                .iter()
                                .any(|name| name == &format!("connectors:{target_connector}"))
                        });
                        if !target_exists {
                            dangling_connectors
                                .push(format!("{member_name}.connectors:{connector}"));
                            continue;
                        }
                        graph_edges.push((member_name.clone(), target_prim.to_string()));
                    }
                }
            }
            let mut graph = ProgramGraph::default();
            for member in &modelica_members {
                graph.add_node(member.clone());
            }
            for (left, right) in graph_edges {
                if modelica_members.contains(&right) {
                    graph.connect(left, right);
                }
            }
            // A causal edge also couples two members in one generated Modelica
            // composite unit. Read it through the same graph helper as the
            // runtime synthesizer; lint must not maintain a second connectivity
            // algorithm.
            for member in &modelica_members {
                let Ok(member_path) = SdfPath::new(member) else {
                    continue;
                };
                for attr in reader.attr_names(&member_path) {
                    if !attr.starts_with("inputs:") {
                        continue;
                    }
                    let connections = reader.connections(&member_path, &attr);
                    let [source] = connections.as_slice() else {
                        continue;
                    };
                    let source = source.to_string();
                    let Some((source_prim, _)) = source.split_once(".outputs:") else {
                        continue;
                    };
                    if modelica_members.contains(source_prim) {
                        graph.connect(member.clone(), source_prim.to_string());
                    }
                }
            }
            let units = graph.connected_components();
            network_roots.push(H::map([
                ("path", H::str(p.to_string())),
                (
                    "parent",
                    H::str(
                        p.parent()
                            .map(|parent| parent.to_string())
                            .unwrap_or_default(),
                    ),
                ),
                (
                    "members",
                    H::Array(
                        members
                            .into_iter()
                            .map(|member| H::str(member.to_string()))
                            .collect(),
                    ),
                ),
                // The selected domain synthesizer owns the interpretation of
                // this CollectionAPI:components scope.  The default empty
                // value is the documented acausal-network synthesizer; an
                // authored name is a different domain contract and must not
                // be judged by the generic Modelica cardinality rules below.
                ("synthesizer", H::str(synthesizer)),
                ("synthesizer_error", H::str(synthesizer_error)),
                (
                    "units",
                    H::Array(
                        units
                            .into_iter()
                            .map(|members| {
                                H::map([(
                                    "members",
                                    H::Array(members.into_iter().map(H::str).collect()),
                                )])
                            })
                            .collect(),
                    ),
                ),
                ("modelica_member_count", H::Int(modelica_member_count)),
                ("collection_error", H::str(collection_error)),
                (
                    "dangling_connectors",
                    H::Array(dangling_connectors.into_iter().map(H::str).collect()),
                ),
                (
                    "invalid_program_sources",
                    H::Array(invalid_program_sources.into_iter().map(H::str).collect()),
                ),
                (
                    "invalid_causal_properties",
                    H::Array(invalid_causal_properties.into_iter().map(H::str).collect()),
                ),
                (
                    "ambiguous_boundary_sources",
                    H::Array(ambiguous_boundary_sources.map(H::str).collect()),
                ),
            ]));
        }
        let schemas = applied_schemas(reader, p);
        let attributes = reader.attr_names(p);
        // Asked of every prim, schema or none: a name in the project namespace
        // that no registered schema declares.
        for name in &attributes {
            if name.starts_with(PROJECT_PROPERTY_NAMESPACE) && !registered_properties.contains(name)
            {
                unregistered_properties.push(H::map([
                    ("path", H::str(p.to_string())),
                    ("name", H::str(name.clone())),
                ]));
            }
        }
        let connected: Vec<(&String, Vec<String>)> = attributes
            .iter()
            .map(|name| (name, reader.connections(p, name)))
            .filter(|(_, sources)| !sources.is_empty())
            .collect();
        let sight_line = reader.prim_type_name(p).as_deref() == Some("LunCoSightLine");
        if schemas.is_empty() && connected.is_empty() && !sight_line {
            continue;
        }
        if schemas.iter().any(|schema| schema == "LunCoProgramAPI") {
            // DECLARED vs WIRED, kept as two fields. A bare `connectors:p` is an
            // INTERFACE — the USD spelling of Modelica's `Pin p` — and a catalogue
            // part cannot know whether the vehicle composing it will wire that pin:
            // `power = "infinite"` on every rover wires none of them. Only an
            // authored `.connect` is a claim about topology, and only that claim
            // can be wrong.
            let mut connectors: Vec<H> = Vec::new();
            let mut connected: Vec<H> = Vec::new();
            for name in reader.attr_names(p) {
                let Some(short) = name.strip_prefix("connectors:") else {
                    continue;
                };
                connectors.push(H::str(short));
                if !reader.connections(p, &name).is_empty() {
                    connected.push(H::str(short));
                }
            }
            if !connectors.is_empty() {
                let source_asset = lunco_usd_bevy_core::program::modelica_source_ref(reader, p)
                    .map(|source_ref| source_ref.asset)
                    .unwrap_or_default();
                connector_programs.push(H::map([
                    ("path", H::str(p.to_string())),
                    ("source_asset", H::str(source_asset)),
                    ("connectors", H::Array(connectors)),
                    ("connected", H::Array(connected)),
                ]));
            }
        }
        for schema in &schemas {
            let Some(name) = schema.strip_prefix("CollectionAPI:") else {
                continue;
            };
            // Every light carries two built-in collections of the whole stage.
            // Equal queries list the same members, so one expansion answers for
            // all of them.
            let error = match reader.collection_membership_query(p, name) {
                Err(error) => Some(error),
                Ok(query) => match expansions.iter().find(|(done, _)| *done == query) {
                    Some((_, error)) => error.clone(),
                    None => {
                        let error = reader.expand_collection_membership(&query).err();
                        expansions.push((query, error.clone()));
                        error
                    }
                },
            };
            collections.push(H::map([
                ("path", H::str(p.to_string())),
                (
                    "parent",
                    H::str(
                        p.parent()
                            .map(|parent| parent.to_string())
                            .unwrap_or_default(),
                    ),
                ),
                ("name", H::str(name)),
                ("error", error.map_or(H::Unit, H::str)),
            ]));
        }
        let parent = p.parent().map(|x| x.to_string()).unwrap_or_default();
        let connected_attributes = connected
            .iter()
            .map(|(name, _)| H::str(name.as_str()))
            .collect();
        // Connection provenance is a composed-stage fact.  Rhai policy can
        // report the exact sink/source and type problem without holding an
        // OpenUSD stage or rebuilding connection semantics itself.
        let connections = connected
            .into_iter()
            .map(|(name, sources)| {
                let target_type = reader.attr_type_name(p, name).unwrap_or_default();
                let source_facts = sources
                    .into_iter()
                    .map(|source| {
                        let parsed = SdfPath::new(&source);
                        let (path_valid, source_prim, source_name) = match parsed {
                            Ok(path) => match path.split_property() {
                                Some((prim, name)) => (true, prim, name.to_string()),
                                None => (false, path, String::new()),
                            },
                            Err(_) => (false, SdfPath::abs_root(), String::new()),
                        };
                        let prim_exists = path_valid && reader.has_prim(&source_prim);
                        let property_exists = prim_exists
                            && reader
                                .attr_names(&source_prim)
                                .iter()
                                .any(|name| name == &source_name);
                        let provider = prim_exists
                            .then(|| runtime_port_provider(reader, &source_prim))
                            .flatten();
                        let runtime_provider = provider.is_some();
                        let runtime_provider_name = provider.unwrap_or_default();
                        let source_type = if property_exists {
                            reader.attr_type_name(&source_prim, &source_name)
                        } else {
                            None
                        };
                        H::map([
                            ("path", H::str(source)),
                            ("path_valid", H::Bool(path_valid)),
                            ("prim_exists", H::Bool(prim_exists)),
                            ("property_exists", H::Bool(property_exists)),
                            ("runtime_provider", H::Bool(runtime_provider)),
                            ("runtime_provider_name", H::str(runtime_provider_name)),
                            (
                                "types_agree",
                                H::Bool(source_type.as_deref().is_some_and(|source| {
                                    openusd::sdf::ValueTypeName::from(source).agrees_with(
                                        &openusd::sdf::ValueTypeName::from(target_type.as_str()),
                                    )
                                })),
                            ),
                            ("type", H::str(source_type.unwrap_or_default())),
                        ])
                    })
                    .collect();
                H::map([
                    ("name", H::str(name.clone())),
                    ("target_type", H::str(target_type)),
                    ("sources", H::Array(source_facts)),
                ])
            })
            .collect::<Vec<_>>();
        // Authored real scalars by attribute name, so a rule can compare
        // parameters across wired prims. The value type is checked first: an
        // array attribute is never resolved for this.
        let reals = attributes
            .iter()
            .filter(|name| {
                reader
                    .attr_type_name(p, name)
                    .is_some_and(|type_name| is_real_scalar_type(&type_name))
                    && reader.has_authored_attribute(p, name)
            })
            .filter_map(|name| Some((name.clone(), H::Float(reader.real(p, name)?))))
            .collect::<Vec<_>>();
        let epoch_jd = reader
            .value::<f64>(p, "lunco:time:epochJd")
            .map(H::Float)
            .unwrap_or(H::Unit);
        // A sight line's relationship targets, each with whether it names a
        // composed prim; the target itself need not apply any schema.
        let sight_targets = if sight_line {
            reader
                .rel_targets(p, "lunco:sight:target")
                .into_iter()
                .map(|target| {
                    let exists = reader
                        .stage()
                        .prim(target.clone())
                        .is_ok_and(|prim| prim.is_valid().unwrap_or(false));
                    H::map([
                        ("path", H::str(target.to_string())),
                        ("exists", H::Bool(exists)),
                    ])
                })
                .collect()
        } else {
            Vec::new()
        };
        prims.push(H::map([
            ("path", H::str(p.to_string())),
            ("type", H::str(reader.prim_type_name(p).unwrap_or_default())),
            ("parent", H::str(parent)),
            (
                "schemas",
                H::Array(schemas.into_iter().map(H::str).collect()),
            ),
            (
                "attributes",
                H::Array(attributes.iter().cloned().map(H::str).collect()),
            ),
            ("connected_attributes", H::Array(connected_attributes)),
            ("connections", H::Array(connections)),
            ("reals", H::Map(reals)),
            ("epoch_jd", epoch_jd),
            ("sight_targets", H::Array(sight_targets)),
        ]));
    }

    // The stage's step rate as the time owner selects it. An invalid rate is
    // reported by the `physics-scene-step-rate-invalid` rule; the remaining
    // stage facts describe the default rate the runtime would not reach.
    let step_rate = lunco_usd_avian_reader::scene_steps_per_second(reader);
    let fixed_hz = f64::from(
        *step_rate
            .as_ref()
            .unwrap_or(&(lunco_core_runtime::DEFAULT_SIMULATION_HZ as u32)),
    );
    // An invalid count is not applied, so the solver keeps the standard one.
    let authored_substeps = lunco_usd_avian_reader::scene_physics_substeps(reader);
    let substeps = authored_substeps
        .as_ref()
        .ok()
        .copied()
        .flatten()
        .unwrap_or(lunco_physics::DEFAULT_SUBSTEP_COUNT);
    Ok(H::map([
        (
            "stage",
            H::map([
                (
                    "default_prim",
                    reader.default_prim().map(H::str).unwrap_or(H::Unit),
                ),
                ("root_spawnable", root_spawnable),
                (
                    "meters_per_unit_authored",
                    H::Bool(
                        reader
                            .stage()
                            .root_layer()
                            .data()
                            .has_field(&SdfPath::abs_root(), "metersPerUnit")
                            || reader.stage().session_layer().is_some_and(|layer| {
                                layer
                                    .data()
                                    .has_field(&SdfPath::abs_root(), "metersPerUnit")
                            }),
                    ),
                ),
                (
                    "meters_per_unit",
                    lunco_usd_bevy_stage::stage_convention(reader)
                        .map_or(H::Unit, |convention| H::Float(convention.length(1.0))),
                ),
                ("fixed_hz", H::Float(fixed_hz)),
                (
                    "step_rate_error",
                    step_rate
                        .as_ref()
                        .err()
                        .map_or(H::Unit, |error| H::str(error)),
                ),
                ("physics_substeps", H::Int(i64::from(substeps))),
                (
                    "physics_substeps_error",
                    authored_substeps
                        .as_ref()
                        .err()
                        .map_or(H::Unit, |error| H::str(error)),
                ),
                (
                    "substep_dt",
                    H::Float(1.0 / (fixed_hz * f64::from(substeps))),
                ),
            ]),
        ),
        ("bodies", H::Array(body_facts)),
        ("mass_parts", H::Array(mass_parts)),
        ("mass_inertia", H::Array(mass_inertia)),
        ("nested_gprims", H::Array(nested_gprims)),
        ("model_kinds", H::Array(model_kinds)),
        ("unregistered_properties", H::Array(unregistered_properties)),
        ("joints", H::Array(joints)),
        ("drives", H::Array(drive_facts(reader, &joint_paths))),
        ("armatures", H::Array(armature_facts(reader, &joint_paths))),
        ("filtered_pairs", H::Array(filtered_pairs)),
        ("collision_groups", H::Array(collision_groups)),
        ("collections", H::Array(collections)),
        ("network_roots", H::Array(network_roots)),
        ("prims", H::Array(prims)),
        ("stand_in_lights", H::Array(stand_in_lights)),
        ("volume_lights", H::Array(volume_lights)),
        ("draw_choices", H::Array(draw_choices)),
        ("atmospheres", H::Array(atmospheres)),
        ("flat_domes", H::Array(flat_domes)),
        ("site_gravity_anchors", H::Array(site_gravity_anchors)),
        ("celestial_bodies", H::Array(celestial_bodies)),
        ("vehicle_parts", H::Array(vehicle_parts)),
        (
            "collision_enabled_without_api",
            H::Array(collision_enabled_without_api),
        ),
        (
            "unsupported_program_prims",
            H::Array(unsupported_program_prims),
        ),
        ("connector_programs", H::Array(connector_programs)),
        ("telemetry_declarations", H::Array(telemetry_declarations)),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_usd_bevy_stage::compose::compose_file_to_stage;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Compose a fixture through the real composer, so facts are read off
    /// composed opinions and not off a parse of the text.
    fn facts(usda: &str) -> H {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join(format!(
            "fixture_{}.usda",
            N.fetch_add(1, Ordering::Relaxed)
        ));
        lunco_storage::write_file_sync(&f, usda.as_bytes()).unwrap();
        let stage = compose_file_to_stage(&f).expect("compose stage");
        let view = StageView::new(&stage);
        physics_facts(&view).expect("valid native physics facts")
    }

    fn entries(facts: &H, key: &str) -> Vec<H> {
        let H::Map(m) = facts else {
            panic!("facts is not a map: {facts:?}")
        };
        match m.iter().find(|(k, _)| k == key).map(|(_, v)| v) {
            Some(H::Array(a)) => a.clone(),
            other => panic!("facts.{key} is {other:?}"),
        }
    }

    #[test]
    fn collision_enabled_without_api_is_reported_for_non_terrain_non_wheel_prims() {
        let f = facts(
            r#"#usda 1.0
def Scope "Root"
{
    def Cube "Missing" { bool physics:collisionEnabled = true }
    def Cube "Terrain" (prepend apiSchemas = ["LunCoTerrainAPI"])
    { bool physics:collisionEnabled = true }
    def Cylinder "Wheel" (prepend apiSchemas = ["PhysxVehicleWheelAPI"])
    { bool physics:collisionEnabled = true }
    def Cube "Collider" (prepend apiSchemas = ["PhysicsCollisionAPI"])
    { bool physics:collisionEnabled = true }
}
"#,
        );
        assert_eq!(
            entries(&f, "collision_enabled_without_api"),
            vec![H::str("/Root/Missing")]
        );
    }

    #[test]
    fn vehicle_part_facts_require_a_collision_owner_or_explicit_visual_only_intent() {
        let f = facts(
            r#"#usda 1.0
def Xform "Vehicle" (
    kind = "assembly"
    prepend apiSchemas = ["PhysicsRigidBodyAPI"]
)
{
    def Cube "Hull" (prepend apiSchemas = ["PhysicsCollisionAPI"]) {}
    def Cylinder "Decoration"
    {
        bool physics:collisionEnabled = false
    }
    def Cylinder "Missing" {}
    def Cube "Proxy" (prepend apiSchemas = ["PhysicsCollisionAPI"])
    {
        uniform token purpose = "proxy"
    }
    def Cube "Render"
    {
        uniform token purpose = "render"
    }
    def Cylinder "Wheel" (prepend apiSchemas = ["PhysxVehicleWheelAPI"])
    {
        bool physics:collisionEnabled = true
    }
    def Cylinder "PhysicalWheel" (prepend apiSchemas = ["PhysxVehicleWheelAPI", "PhysicsRigidBodyAPI", "PhysicsCollisionAPI"])
    {
        bool physics:collisionEnabled = true
    }
    def PhysicsRevoluteJoint "PhysicalWheelJoint"
    {
        rel physics:body0 = </Vehicle>
        rel physics:body1 = </Vehicle/PhysicalWheel>
    }
}
"#,
        );
        let parts = entries(&f, "vehicle_parts");
        let contract = |path| field(vehicle_part(&parts, path), "contract");
        assert_eq!(contract("/Vehicle/Hull"), &H::str("collider"));
        assert_eq!(contract("/Vehicle/Decoration"), &H::str("visual-only"));
        assert_eq!(
            contract("/Vehicle/Missing"),
            &H::str("missing-collider-api")
        );
        assert_eq!(contract("/Vehicle/Proxy"), &H::str("collider"));
        assert_eq!(contract("/Vehicle/Render"), &H::str("visual-only"));
        assert_eq!(
            field(
                vehicle_part(&parts, "/Vehicle/Render"),
                "render_excluded_by_proxy"
            ),
            &H::Bool(true)
        );
        assert_eq!(contract("/Vehicle/Wheel"), &H::str("raycast-collider"));
        assert_eq!(
            contract("/Vehicle/PhysicalWheel"),
            &H::str("physical-collider")
        );
        assert_eq!(
            field(
                vehicle_part(&parts, "/Vehicle/PhysicalWheel"),
                "physical_wheel"
            ),
            &H::Bool(true)
        );
    }

    #[test]
    fn vehicle_part_facts_reject_an_unsupported_enabled_collider() {
        let f = facts(
            r#"#usda 1.0
def Xform "Vehicle" (
    kind = "assembly"
    prepend apiSchemas = ["PhysicsRigidBodyAPI"]
)
{
    def NurbsPatch "Unsupported" (prepend apiSchemas = ["PhysicsCollisionAPI"])
    {
        bool physics:collisionEnabled = true
    }
}
"#,
        );
        let parts = entries(&f, "vehicle_parts");
        let part = vehicle_part(&parts, "/Vehicle/Unsupported");
        assert_eq!(field(part, "shape_valid"), &H::Bool(false));
        assert_eq!(field(part, "contract"), &H::str("unsupported-collider"));
    }

    fn field<'a>(item: &'a H, key: &str) -> &'a H {
        let H::Map(m) = item else {
            panic!("not a map: {item:?}")
        };
        m.iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
            .expect("field present")
    }

    fn body<'a>(facts: &'a [H], path: &str) -> &'a H {
        facts
            .iter()
            .find(|b| field(b, "path") == &H::str(path))
            .unwrap_or_else(|| panic!("no body fact for {path}"))
    }

    fn prim<'a>(facts: &'a [H], path: &str) -> &'a H {
        facts
            .iter()
            .find(|p| field(p, "path") == &H::str(path))
            .unwrap_or_else(|| panic!("no prim fact for {path}"))
    }

    fn vehicle_part<'a>(facts: &'a [H], path: &str) -> &'a H {
        facts
            .iter()
            .find(|part| field(part, "path") == &H::str(path))
            .unwrap_or_else(|| panic!("no vehicle part fact for {path}"))
    }

    const ROVER_WITH_LOOSE_MOTOR: &str = "#usda 1.0\n\
        def Xform \"Rover\" ( prepend apiSchemas = [\"PhysicsRigidBodyAPI\"] )\n\
        {\n\
            def Cube \"Chassis\" ( prepend apiSchemas = [\"PhysicsCollisionAPI\"] ) {}\n\
            def Xform \"Motor_FL\" ( prepend apiSchemas = [\"PhysicsRigidBodyAPI\"] ) {}\n\
            def Cylinder \"Wheel_FL\" ( prepend apiSchemas = [\"PhysicsRigidBodyAPI\", \"PhysicsCollisionAPI\"] ) {}\n\
            def PhysicsRevoluteJoint \"constraint_wheel_fl\"\n\
            {\n\
                rel physics:body0 = </Rover>\n\
                rel physics:body1 = </Rover/Wheel_FL>\n\
            }\n\
        }\n";

    /// The motor bug, as facts: inside a body, named by no joint. This pair of
    /// fields is what the `nested-body-no-joint` rule reads.
    #[test]
    fn a_mounted_body_reports_its_host_and_that_nothing_joints_it() {
        let f = facts(ROVER_WITH_LOOSE_MOTOR);
        let bodies = entries(&f, "bodies");
        let motor = body(&bodies, "/Rover/Motor_FL");
        assert_eq!(field(motor, "host_body"), &H::str("/Rover"));
        assert_eq!(field(motor, "jointed"), &H::Bool(false));
        assert_eq!(field(motor, "subtree_collider"), &H::Bool(false));
    }

    #[test]
    fn generic_prim_facts_preserve_authored_epoch_values() {
        let f = facts(
            "#usda 1.0\n\
             def Scope \"AuthoredEpoch\" ( prepend apiSchemas = [\"LunCoEpochAPI\"] )\n\
             { double lunco:time:epochJd = 2461395.5 }\n\
             def Scope \"ZeroEpoch\" ( prepend apiSchemas = [\"LunCoEpochAPI\"] )\n\
             { double lunco:time:epochJd = 0.0 }\n\
             def Scope \"MissingEpoch\" ( prepend apiSchemas = [\"LunCoEpochAPI\"] ) {}\n",
        );
        let prims = entries(&f, "prims");
        assert_eq!(
            field(prim(&prims, "/AuthoredEpoch"), "epoch_jd"),
            &H::Float(2461395.5)
        );
        assert_eq!(
            field(prim(&prims, "/ZeroEpoch"), "epoch_jd"),
            &H::Float(0.0)
        );
        assert_eq!(field(prim(&prims, "/MissingEpoch"), "epoch_jd"), &H::Unit);
    }

    #[test]
    fn connector_program_fact_keeps_acausal_capability_out_of_runtime_ports() {
        let f = facts(
            "#usda 1.0\n\
             def Scope \"Battery\" ( prepend apiSchemas = [\"LunCoProgramAPI\"] )\n\
             {\n\
                 uniform token info:implementationSource = \"sourceAsset\"\n\
                 uniform asset info:sourceAsset = @models/Battery.mo@\n\
                 token connectors:p\n\
             }\n",
        );
        let programs = entries(&f, "connector_programs");
        assert_eq!(programs.len(), 1);
        assert_eq!(field(&programs[0], "path"), &H::str("/Battery"));
        // The composed stage anchors the authored path to the layer it is in.
        let H::Str(source) = field(&programs[0], "source_asset") else {
            panic!("source_asset is not a string")
        };
        assert!(source.ends_with("/models/Battery.mo"), "{source}");
        assert_eq!(
            field(&programs[0], "connectors"),
            &H::Array(vec![H::str("p")])
        );
        assert_eq!(
            field(&programs[0], "connected"),
            &H::Array(Vec::new()),
            "a bare `connectors:p` DECLARES an interface; nothing is wired yet"
        );
    }

    #[test]
    fn targetless_metadata_telemetry_has_no_direct_surface() {
        let f = facts(
            "#usda 1.0\n\
             def Scope \"Telemetry\" ( prepend apiSchemas = [\"LunCoTelemetryAPI\"] )\n\
             {\n\
                 bool lunco:telemetry = true\n\
                 token lunco:telemetry:port = \"ghost\"\n\
             }\n",
        );
        let declarations = entries(&f, "telemetry_declarations");
        assert_eq!(declarations.len(), 1);
        assert_eq!(field(&declarations[0], "targets"), &H::Array(Vec::new()));
        assert_eq!(field(&declarations[0], "target_exists"), &H::Bool(true));
        assert_eq!(field(&declarations[0], "direct_surface"), &H::Bool(false));
        assert_eq!(field(&declarations[0], "source_valid"), &H::Bool(true));
    }

    /// DECLARED and WIRED must be separable, or the rule that reads them cannot
    /// tell a catalogue part advertising a pin from a phantom wire. Every motor we
    /// ship declares `connectors:p` unconditionally and is wired only by the
    /// vehicle's `power = "battery"` variant.
    #[test]
    fn a_connected_connector_is_reported_separately_from_a_declared_one() {
        let f = facts(
            "#usda 1.0\n\
             def Scope \"Battery\" ( prepend apiSchemas = [\"LunCoProgramAPI\"] )\n\
             {\n\
                 uniform asset info:sourceAsset = @models/Battery.mo@\n\
                 token connectors:p\n\
             }\n\
             def Scope \"Motor\" ( prepend apiSchemas = [\"LunCoProgramAPI\"] )\n\
             {\n\
                 uniform asset info:sourceAsset = @models/DCMotor.mo@\n\
                 token connectors:p.connect = </Battery.connectors:p>\n\
             }\n",
        );
        let programs = entries(&f, "connector_programs");
        let motor = programs
            .iter()
            .find(|p| field(p, "path") == &H::str("/Motor"))
            .expect("motor fact");
        assert_eq!(field(motor, "connected"), &H::Array(vec![H::str("p")]));
    }

    /// Drive facts preserve the dimensional native motor law independently
    /// of whether endpoint mass properties are authored or computed.
    #[test]
    fn drive_facts_preserve_the_runtime_motor_realization() {
        let f = facts(
            "#usda 1.0\n\
             ( metersPerUnit = 1 )\n\
             def Xform \"Rig\" ( prepend apiSchemas = [\"PhysicsRigidBodyAPI\", \"PhysicsMassAPI\"] )\n\
             {\n\
                 float physics:mass = 100.0\n\
                 def Xform \"Massed\" ( prepend apiSchemas = [\"PhysicsRigidBodyAPI\", \"PhysicsMassAPI\"] )\n\
                 {\n\
                     float physics:mass = 10.0\n\
                 }\n\
                 def Xform \"Unmassed\" ( prepend apiSchemas = [\"PhysicsRigidBodyAPI\"] ) {}\n\
                 def PhysicsPrismaticJoint \"Implicit\" ( prepend apiSchemas = [\"PhysicsDriveAPI:linear\"] )\n\
                 {\n\
                     rel physics:body0 = </Rig>\n\
                     rel physics:body1 = </Rig/Massed>\n\
                     uniform token drive:linear:physics:type = \"force\"\n\
                     float drive:linear:physics:stiffness = 4000.0\n\
                     float drive:linear:physics:damping = 2200.0\n\
                 }\n\
                 def PhysicsPrismaticJoint \"Conditional\" ( prepend apiSchemas = [\"PhysicsDriveAPI:linear\"] )\n\
                 {\n\
                     rel physics:body0 = </Rig>\n\
                     rel physics:body1 = </Rig/Unmassed>\n\
                     uniform token drive:linear:physics:type = \"force\"\n\
                     float drive:linear:physics:stiffness = 4000.0\n\
                     float drive:linear:physics:damping = 2200.0\n\
                 }\n\
             }\n",
        );
        let drives = entries(&f, "drives");
        assert_eq!(
            drives.len(),
            2,
            "both authored drives must be projected: {drives:?}"
        );
        let implicit = drives
            .iter()
            .find(|drive| field(drive, "path") == &H::str("/Rig/Implicit"))
            .expect("massed drive fact");
        assert_eq!(field(implicit, "realization"), &H::str("force_based"));
        let conditional = drives
            .iter()
            .find(|drive| field(drive, "path") == &H::str("/Rig/Conditional"))
            .expect("unmassed drive fact");
        assert_eq!(field(conditional, "realization"), &H::str("force_based"));
        let stage = match &f {
            H::Map(entries) => entries
                .iter()
                .find(|(key, _)| key == "stage")
                .map(|(_, value)| value)
                .expect("stage facts"),
            _ => panic!("facts are not a map"),
        };
        assert_eq!(
            field(stage, "physics_substeps"),
            &H::Int(lunco_physics::DEFAULT_SUBSTEP_COUNT as i64)
        );
    }

    /// A MOUNTED MECHANISM names a plain Xform, because a component referenced
    /// onto a rover, lander or mast cannot know any of their paths. UsdPhysics
    /// resolves that endpoint to the nearest ancestor body, so it is not
    /// `missing`, and the body it resolves to IS held.
    #[test]
    fn a_joint_endpoint_under_a_body_is_not_missing_and_joints_that_body() {
        let f = facts(
            "#usda 1.0\n\
             def Xform \"Host\" ( prepend apiSchemas = [\"PhysicsRigidBodyAPI\", \"PhysicsCollisionAPI\"] )\n\
             {\n\
                 def Xform \"Mount\"\n\
                 {\n\
                     def Xform \"Head\" ( prepend apiSchemas = [\"PhysicsRigidBodyAPI\", \"PhysicsCollisionAPI\"] ) {}\n\
                     def PhysicsRevoluteJoint \"YawJoint\"\n\
                     {\n\
                         rel physics:body0 = </Host/Mount>\n\
                         rel physics:body1 = </Host/Mount/Head>\n\
                     }\n\
                 }\n\
             }\n",
        );
        let joints = entries(&f, "joints");
        assert_eq!(joints.len(), 1);
        assert_eq!(
            field(&joints[0], "missing"),
            &H::Array(Vec::new()),
            "</Host/Mount> is not a body but hangs under one, so the endpoint resolves"
        );
        let bodies = entries(&f, "bodies");
        assert_eq!(
            field(body(&bodies, "/Host"), "jointed"),
            &H::Bool(true),
            "the joint names the Xform and therefore holds the body it resolves to"
        );
    }

    /// The real form of the mistake: an endpoint under NO body at all. Nothing
    /// resolves, the joint is dropped, and this must stay a finding.
    #[test]
    fn a_joint_endpoint_under_no_body_is_still_missing() {
        let f = facts(
            "#usda 1.0\n\
             def Xform \"Anchor\" ( prepend apiSchemas = [\"PhysicsRigidBodyAPI\", \"PhysicsCollisionAPI\"] ) {}\n\
             def Cube \"NotABody\" ( prepend apiSchemas = [\"PhysicsCollisionAPI\"] ) {}\n\
             def PhysicsFixedJoint \"BadJoint\"\n\
             {\n\
                 rel physics:body0 = </Anchor>\n\
                 rel physics:body1 = </NotABody>\n\
             }\n",
        );
        let joints = entries(&f, "joints");
        assert_eq!(
            field(&joints[0], "missing"),
            &H::Array(vec![H::str("/NotABody")])
        );
    }

    /// The SAME nesting with a joint is the normal wheel mount and must be
    /// distinguishable, or a rule would fire on every rover in the repository.
    #[test]
    fn a_jointed_nested_body_is_marked_jointed() {
        let f = facts(ROVER_WITH_LOOSE_MOTOR);
        let bodies = entries(&f, "bodies");
        let wheel = body(&bodies, "/Rover/Wheel_FL");
        assert_eq!(field(wheel, "host_body"), &H::str("/Rover"));
        assert_eq!(field(wheel, "jointed"), &H::Bool(true));
    }

    /// A body's collider may live on a CHILD — the compound case every vehicle
    /// uses — and the fact must follow the subtree, not the prim.
    #[test]
    fn subtree_collider_sees_a_child_collider() {
        let f = facts(ROVER_WITH_LOOSE_MOTOR);
        let bodies = entries(&f, "bodies");
        let rover = body(&bodies, "/Rover");
        assert_eq!(field(rover, "collider"), &H::Bool(false));
        assert_eq!(field(rover, "subtree_collider"), &H::Bool(true));
        assert_eq!(field(rover, "host_body"), &H::str(""));
    }

    /// A RAKED LEG, measured. This is the geometry the descent lander flies and
    /// the arithmetic a clearance rule stands on, so it is pinned here rather than
    /// trusted: a 0.15 x 7.05 x 0.15 strut raked 25° about Z, and the footpad that
    /// has to be the thing which reaches the ground.
    ///
    /// The strut's LOCAL box is only 0.075 deep, but rotated its bottom corner
    /// hangs 0.075*sin25 = 0.032 m below its tip — which is exactly why bounds are
    /// taken in world space over the eight transformed corners. Take the local box
    /// as world and the corner disappears, along with the bug.
    const RAKED_LEG: &str = r#"#usda 1.0
(
    upAxis = "Y"
    metersPerUnit = 1
)
def Xform "Lander" (prepend apiSchemas = ["PhysicsRigidBodyAPI"])
{
    def Cube "Leg" (prepend apiSchemas = ["PhysicsRigidBodyAPI", "PhysicsCollisionAPI"])
    {
        double size = 1.0
        double3 xformOp:translate = (4.009, -1.807, 0)
        double3 xformOp:rotateXYZ = (0, 0, 25.0)
        double3 xformOp:scale = (0.15, 7.05, 0.15)
        uniform token[] xformOpOrder = ["xformOp:translate", "xformOp:rotateXYZ", "xformOp:scale"]
    }
    def Cylinder "Pad" (prepend apiSchemas = ["PhysicsRigidBodyAPI", "PhysicsCollisionAPI"])
    {
        uniform token axis = "Y"
        double radius = 0.4
        double height = 0.3
        double3 xformOp:translate = (5.5634, -5.1359, 0)
        uniform token[] xformOpOrder = ["xformOp:translate"]
    }
}
"#;

    fn low_y(item: &H) -> f32 {
        match field(item, "collider_min") {
            H::Array(v) if v.len() == 3 => match v[1] {
                H::Float(y) => y as f32,
                _ => panic!("collider_min.y is not a float"),
            },
            other => panic!("no collider bounds: {other:?}"),
        }
    }

    #[test]
    fn a_raked_struts_bounds_include_the_corner_its_rotation_swings_down() {
        let f = facts(RAKED_LEG);
        let bodies = entries(&f, "bodies");
        let leg = low_y(body(&bodies, "/Lander/Leg"));
        let pad = low_y(body(&bodies, "/Lander/Pad"));

        // centre_y - (half_thickness*sin25 + half_length*cos25)
        let expected =
            -1.807 - (0.075 * 25f32.to_radians().sin() + 3.525 * 25f32.to_radians().cos());
        assert!(
            (leg - expected).abs() < 1e-3,
            "strut low point {leg}, expected {expected}"
        );

        // The pad's own bottom face — a cylinder is centred on its origin.
        assert!((pad - (-5.1359 - 0.15)).abs() < 1e-3, "pad low point {pad}");

        // And the fact these two numbers exist to state: the FOOT reaches lower.
        assert!(
            pad < leg,
            "pad {pad} must reach below the strut corner {leg}"
        );
    }

    /// A body whose subtree has no collider states no bounds — `[]`, so a rule can
    /// tell "nothing to touch the world with" from "a collider of unknown size".
    /// Reading either as zero would put a phantom part at the origin.
    #[test]
    fn a_body_with_no_collider_states_no_bounds() {
        let f = facts(ROVER_WITH_LOOSE_MOTOR);
        let bodies = entries(&f, "bodies");
        let motor = body(&bodies, "/Rover/Motor_FL");
        assert_eq!(field(motor, "collider_min"), &H::Array(Vec::new()));
    }

    /// A part with no body of its own produces no body fact at all — the shape
    /// every internal part should have.
    #[test]
    fn a_massy_part_without_a_body_is_not_in_the_table() {
        let f = facts(
            "#usda 1.0\n\
             def Xform \"Rover\" ( prepend apiSchemas = [\"PhysicsRigidBodyAPI\"] )\n\
             {\n\
                 def Cube \"Chassis\" ( prepend apiSchemas = [\"PhysicsCollisionAPI\"] ) {}\n\
                 def Xform \"Motor_FL\" ( prepend apiSchemas = [\"PhysicsMassAPI\"] )\n\
                 {\n\
                     float physics:mass = 8.0\n\
                 }\n\
             }\n",
        );
        let bodies = entries(&f, "bodies");
        assert_eq!(bodies.len(), 1, "only the rover is a body: {bodies:?}");
    }

    /// A joint target that names a non-body is reported as `missing`, which is
    /// what the `joint-target-not-a-body` rule reads.
    #[test]
    fn joint_targets_that_are_not_bodies_are_listed_as_missing() {
        let f = facts(
            "#usda 1.0\n\
             def Xform \"Rig\"\n\
             {\n\
                 def Cube \"A\" ( prepend apiSchemas = [\"PhysicsRigidBodyAPI\", \"PhysicsCollisionAPI\"] ) {}\n\
                 def Cube \"B\" ( prepend apiSchemas = [\"PhysicsCollisionAPI\"] ) {}\n\
                 def PhysicsFixedJoint \"Weld\"\n\
                 {\n\
                     rel physics:body0 = </Rig/A>\n\
                     rel physics:body1 = </Rig/B>\n\
                 }\n\
             }\n",
        );
        let joints = entries(&f, "joints");
        assert_eq!(joints.len(), 1);
        assert_eq!(
            field(&joints[0], "missing"),
            &H::Array(vec![H::str("/Rig/B")]),
            "B applies no PhysicsRigidBodyAPI"
        );
    }

    /// Kinematic and disabled bodies are flagged as such: a rule about "will
    /// fall out of the world" must be able to exclude the things that cannot.
    #[test]
    fn kinematic_and_disabled_bodies_are_flagged() {
        let f = facts(
            "#usda 1.0\n\
             def Xform \"Rig\"\n\
             {\n\
                 def Cube \"Anchor\" ( prepend apiSchemas = [\"PhysicsRigidBodyAPI\"] )\n\
                 {\n\
                     bool physics:kinematicEnabled = true\n\
                 }\n\
                 def Cube \"Prop\" ( prepend apiSchemas = [\"PhysicsRigidBodyAPI\"] )\n\
                 {\n\
                     bool physics:rigidBodyEnabled = false\n\
                 }\n\
             }\n",
        );
        let bodies = entries(&f, "bodies");
        assert_eq!(
            field(body(&bodies, "/Rig/Anchor"), "kinematic"),
            &H::Bool(true)
        );
        assert_eq!(
            field(body(&bodies, "/Rig/Prop"), "simulated"),
            &H::Bool(false)
        );
    }

    #[test]
    fn empty_collection_uses_the_default_synthesizer_without_an_error() {
        let f = facts(
            r#"#usda 1.0
               def Xform "Empty" ( prepend apiSchemas = ["CollectionAPI:components"] )
               {
                   uniform token collection:components:expansionRule = "explicitOnly"
               }
            "#,
        );
        let scopes = entries(&f, "network_roots");
        let scope = scopes
            .iter()
            .find(|scope| field(scope, "path") == &H::str("/Empty"))
            .expect("empty collection fact");
        assert_eq!(field(scope, "synthesizer"), &H::str("acausal-network"));
        assert_eq!(field(scope, "synthesizer_error"), &H::str(""));
    }

    #[test]
    fn force_actuator_collection_uses_the_wrench_synthesizer() {
        let f = facts(
            r#"#usda 1.0
               def Scope "Actuators" ( prepend apiSchemas = ["CollectionAPI:components"] )
               {
                   uniform token collection:components:expansionRule = "explicitOnly"
                   prepend rel collection:components:includes = [</Actuators/Nozzle>]
                   def Cube "Nozzle" ( prepend apiSchemas = ["LunCoForceActuatorAPI"] ) {}
               }
            "#,
        );
        let scopes = entries(&f, "network_roots");
        let scope = scopes
            .iter()
            .find(|scope| field(scope, "path") == &H::str("/Actuators"))
            .expect("actuator collection fact");
        assert_eq!(field(scope, "synthesizer"), &H::str("actuator-wrench"));
        assert_eq!(field(scope, "synthesizer_error"), &H::str(""));
    }

    fn listed<'a>(facts: &'a [H], path: &str) -> Option<&'a H> {
        facts
            .iter()
            .find(|item| field(item, "path") == &H::str(path))
    }

    /// The moments are stated along the principal axes, so a rule needs each
    /// side's authored state. A mass with no inertia opinion, and an inertia
    /// on a prim that applies no `PhysicsMassAPI`, are not in the table.
    #[test]
    fn mass_inertia_facts_state_which_side_of_the_pair_is_authored() {
        let f = facts(
            r#"#usda 1.0
def Xform "Rig"
{
    def Xform "Unpaired" (prepend apiSchemas = ["PhysicsRigidBodyAPI", "PhysicsMassAPI"])
    {
        float physics:mass = 2.0
        float3 physics:diagonalInertia = (0.1, 0.2, 0.3)
    }
    def Xform "Paired" (prepend apiSchemas = ["PhysicsRigidBodyAPI", "PhysicsMassAPI"])
    {
        float physics:mass = 2.0
        float3 physics:diagonalInertia = (0.1, 0.2, 0.3)
        quatf physics:principalAxes = (1, 0, 0, 0)
    }
    def Xform "MassOnly" (prepend apiSchemas = ["PhysicsRigidBodyAPI", "PhysicsMassAPI"])
    {
        float physics:mass = 2.0
    }
    def Xform "NoMassApi"
    {
        float3 physics:diagonalInertia = (0.1, 0.2, 0.3)
    }
}
"#,
        );
        let inertia = entries(&f, "mass_inertia");
        let unpaired = listed(&inertia, "/Rig/Unpaired").expect("unpaired inertia fact");
        assert_eq!(field(unpaired, "diagonal_inertia_authored"), &H::Bool(true));
        assert_eq!(field(unpaired, "principal_axes_authored"), &H::Bool(false));
        let paired = listed(&inertia, "/Rig/Paired").expect("paired inertia fact");
        assert_eq!(field(paired, "diagonal_inertia_authored"), &H::Bool(true));
        assert_eq!(field(paired, "principal_axes_authored"), &H::Bool(true));
        assert!(listed(&inertia, "/Rig/MassOnly").is_none());
        assert!(listed(&inertia, "/Rig/NoMassApi").is_none());
    }

    /// A shape below a shape is listed with its NEAREST shape ancestor, through
    /// any number of plain prims between them. Shapes side by side are not.
    #[test]
    fn nested_gprim_facts_name_the_nearest_gprim_ancestor() {
        let f = facts(
            r#"#usda 1.0
def Xform "Rig"
{
    def Cylinder "Tire"
    {
        def Cylinder "Hub" {}
        def Xform "Spokes"
        {
            def Cube "Spoke" {}
        }
    }
    def Xform "Frame"
    {
        def Cube "Left" {}
        def Cube "Right" {}
    }
}
"#,
        );
        let nested = entries(&f, "nested_gprims");
        assert_eq!(nested.len(), 2, "{nested:?}");
        let hub = listed(&nested, "/Rig/Tire/Hub").expect("hub fact");
        assert_eq!(field(hub, "type"), &H::str("Cylinder"));
        assert_eq!(field(hub, "ancestor"), &H::str("/Rig/Tire"));
        assert_eq!(field(hub, "ancestor_type"), &H::str("Cylinder"));
        let spoke = listed(&nested, "/Rig/Tire/Spokes/Spoke").expect("spoke fact");
        assert_eq!(field(spoke, "ancestor"), &H::str("/Rig/Tire"));
    }

    /// A model kind is in the model hierarchy only when every ancestor is a
    /// group kind. The fact carries the stage's own answer and the parent's
    /// kind, so a rule can name the prim that breaks the chain.
    #[test]
    fn model_kind_facts_report_the_model_hierarchy_of_every_authored_kind() {
        let f = facts(
            r#"#usda 1.0
def Xform "World" (kind = "assembly")
{
    def Xform "Rig"
    {
        def Xform "Part" (kind = "component") {}
    }
    def Xform "Direct" (kind = "component")
    {
        def Xform "Detail" (kind = "subcomponent") {}
    }
}
"#,
        );
        let kinds = entries(&f, "model_kinds");
        assert_eq!(kinds.len(), 4, "{kinds:?}");
        assert!(listed(&kinds, "/World/Rig").is_none());

        let world = listed(&kinds, "/World").expect("root fact");
        assert_eq!(field(world, "kind"), &H::str("assembly"));
        assert_eq!(field(world, "model_kind"), &H::Bool(true));
        assert_eq!(field(world, "in_model_hierarchy"), &H::Bool(true));
        assert_eq!(field(world, "parent"), &H::str("/"));
        assert_eq!(field(world, "parent_group_kind"), &H::Bool(true));

        let part = listed(&kinds, "/World/Rig/Part").expect("stranded component fact");
        assert_eq!(field(part, "model_kind"), &H::Bool(true));
        assert_eq!(field(part, "in_model_hierarchy"), &H::Bool(false));
        assert_eq!(field(part, "parent"), &H::str("/World/Rig"));
        assert_eq!(field(part, "parent_kind"), &H::str(""));
        assert_eq!(field(part, "parent_group_kind"), &H::Bool(false));

        let direct = listed(&kinds, "/World/Direct").expect("component fact");
        assert_eq!(field(direct, "in_model_hierarchy"), &H::Bool(true));
        assert_eq!(field(direct, "parent_kind"), &H::str("assembly"));
        assert_eq!(field(direct, "parent_group_kind"), &H::Bool(true));

        let detail = listed(&kinds, "/World/Direct/Detail").expect("subcomponent fact");
        assert_eq!(field(detail, "model_kind"), &H::Bool(false));
        assert_eq!(field(detail, "parent_kind"), &H::str("component"));
        assert_eq!(field(detail, "parent_group_kind"), &H::Bool(false));
    }

    /// The project namespace is checked on every prim, schema or none, against
    /// the attributes and relationships the stage registry declares.
    #[test]
    fn unregistered_property_facts_list_only_undeclared_project_names() {
        let f = facts(
            r#"#usda 1.0
def Scope "Plain"
{
    custom string lunco:notDeclaredAnywhere = "x"
    uniform bool lunco:spawnable = true
    rel lunco:telemetry:target = </Plain>
    double inputs:gain = 1.0
}
"#,
        );
        let unregistered = entries(&f, "unregistered_properties");
        assert_eq!(unregistered.len(), 1, "{unregistered:?}");
        assert_eq!(field(&unregistered[0], "path"), &H::str("/Plain"));
        assert_eq!(
            field(&unregistered[0], "name"),
            &H::str("lunco:notDeclaredAnywhere")
        );
    }

    /// Authored wheel values are in the stage's length unit, so a rule that
    /// compares them with SI program parameters needs the composed unit.
    #[test]
    fn stage_facts_state_the_composed_length_unit() {
        let f = facts(
            r#"#usda 1.0
(
    metersPerUnit = 0.01
    upAxis = "Y"
)
def Xform "Rig" {}
"#,
        );
        assert_eq!(
            field(field(&f, "stage"), "meters_per_unit"),
            &H::Float(0.01)
        );
    }

    /// Authored real scalars reach policy by attribute name, in either
    /// precision. A schema fallback and a non-scalar value do not.
    #[test]
    fn generic_prim_facts_carry_authored_real_scalars() {
        let f = facts(
            r#"#usda 1.0
def Cylinder "Wheel" (prepend apiSchemas = ["PhysxVehicleWheelAPI"])
{
    float physxVehicleWheel:moi = 2.0
    double inputs:ratio = 200.0
    int inputs:count = 3
    double3 xformOp:translate = (1, 2, 3)
    token inputs:mode = "drive"
}
"#,
        );
        let prims = entries(&f, "prims");
        let reals = field(prim(&prims, "/Wheel"), "reals");
        assert_eq!(field(reals, "physxVehicleWheel:moi"), &H::Float(2.0));
        assert_eq!(field(reals, "inputs:ratio"), &H::Float(200.0));
        assert_eq!(field(reals, "inputs:count"), &H::Float(3.0));
        let H::Map(reals) = reals else {
            panic!("reals is not a map: {reals:?}")
        };
        assert_eq!(reals.len(), 3, "{reals:?}");
    }
}
