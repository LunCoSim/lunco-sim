//! USD → celestial components (doc 49): maps the authored `lunco:anchor:*` /
//! `lunco:orbit:*` / `lunco:link:*` vocabulary to `lunco-celestial` components.
//! The pending projection queue admits live prims only. Render-only Editor
//! hierarchies are excluded through the shared `UsdPreviewOnly` ancestry guard.
//!
//! There is no comms vocabulary and no comms component — a connectivity endpoint
//! is a generic [`LinkNode`](lunco_celestial::LinkNode), and the domain (roles,
//! routing, link budget) is authored on top of it.
//!
//! ```usda
//! bool   lunco:linkNode = true                  # a generic connectivity endpoint
//! string lunco:link:class = "relay"             # authored role; the core never reads it
//! double lunco:link:maxRangeM = 100000000
//! double lunco:link:minElevationDeg = 5
//! bool   lunco:occluder = true       # this geometry blocks sight-lines; the box
//!                                    # is the prim's core UsdGeom `extent`
//! double lunco:anchor:lat = 40.4314    # + lon/height (shared with terrain
//! int    lunco:anchor:body = 399       #   georef; body defaults to Moon 301)
//! token  lunco:anchor:heightReference = "terrain"  # height above the ground of
//!                                      #   the elevation map, not the sphere
//! int    lunco:orbit:body = 301
//! double lunco:orbit:semiMajorAxisM = 6540000   # + eccentricity/inclinationDeg/
//!                                               #   raanDeg/argPeriapsisDeg/
//!                                               #   meanAnomalyDeg/epochJd
//! int    lunco:libration:primary = 399          # a libration point of a PAIR:
//! int    lunco:libration:secondary = 301        #   Earth-Moon L1 (a parked relay)
//! token  lunco:libration:point = "L1"           #   L1..L5
//! ```
//!
//! A scene root authoring an anchor is the scene's **site
//! anchor**: the local scene origin sits at that geodetic point (ENU axes) —
//! it grounds every scene-local endpoint (rover masts) on the body. A scene
//! containing the Moon and one lunar DEM derives this same site frame from
//! DEM coordinates when no root anchor is authored; omitted coordinates are zero.
//!
//! A scene that authors an anchor and an epoch but declares no celestial body
//! still has a date and a place: [`SiteSun`] gives its Sun direction.

mod annotation;
mod site_air;

use bevy::ecs::system::SystemParam;
use bevy::math::DVec3;
use bevy::prelude::*;
use lunco_hooks::HookValue as H;

use lunco_celestial::frames::LPoint;
use lunco_celestial::geo::{
    Geodetic, GeodeticAnchor, GeodeticAnchorRefused, GroundAnchor, SiteAnchor,
};
use lunco_celestial::kepler::{KeplerOrbit, KeplerianElements};
use lunco_celestial::transform::LibrationAnchor;
use lunco_usd_bevy_stage::read::UsdReadObject;
use lunco_usd_sim_core::PendingEntityWork;
use openusd::sdf::{Path as SdfPath, Value};

/// Update ordering for authored celestial/link projection.
///
/// The USD simulation host places this set before its general simulation
/// projection boundary. Keeping the boundary here makes this crate usable by
/// another headless host without depending on the vehicle/cosimulation crate.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CelestialProjectionSet {
    Projection,
}

/// Projects authored celestial and link facts independently of vehicle and
/// cosimulation projection. It waits for the scene epoch that the simulation's
/// [`SceneTimeSelectionPlugin`] selects; a presentation World mirrors that
/// selection.
pub struct CelestialProjectionPlugin;

/// Selects the scene epoch through the `scene.time.select` policy when a scene
/// transition completes. Only the simulation selects; it owns the scene clock.
pub struct SceneTimeSelectionPlugin;

impl Plugin for SceneTimeSelectionPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<lunco_time::SceneTimeState>()
            .add_observer(select_scene_time_on_transition_completed);
    }
}

/// Systems of a simulation step that read [`SiteSun`]. They run after the step
/// has published its own [`CelestialTime`](lunco_time::CelestialTime), so each
/// step aims the Sun at its own moment.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SiteSunSet;

/// The Sun of a scene that knows its date and its place but declares no
/// celestial body: the site anchor names the body, latitude and longitude, and
/// the shared celestial time names the moment.
#[derive(SystemParam)]
pub struct SiteSun<'w, 's> {
    scene_time: Option<Res<'w, lunco_time::SceneTimeState>>,
    time: Option<Res<'w, lunco_time::CelestialTime>>,
    ephemeris: Option<Res<'w, lunco_celestial::EphemerisResource>>,
    bodies: Option<Res<'w, lunco_celestial::CelestialBodyRegistry>>,
    sites: Query<
        'w,
        's,
        (
            &'static GeodeticAnchor,
            &'static lunco_environment::CelestialSourceClassification,
        ),
        With<SiteAnchor>,
    >,
}

/// What [`SiteSun`] knows about one scene root.
#[derive(Debug, Clone, PartialEq)]
pub enum SiteSunSample {
    /// The scene authors no epoch or no site anchor, or its declared bodies own
    /// the Sun.
    NotDeclared,
    /// The scene is choosing its epoch, and the simulation waits for it.
    Pending,
    /// Unit direction toward the Sun in site axes: East = +X, Up = +Y,
    /// North = −Z.
    Direction(DVec3),
    /// The scene declares a date and a place the ephemeris cannot answer for.
    Unavailable(String),
}

impl SiteSun<'_, '_> {
    /// The Sun of the scene mounted at `root` at the current celestial time.
    pub fn sample(&self, root: Entity) -> SiteSunSample {
        let Ok((anchor, source)) = self.sites.get(root) else {
            return SiteSunSample::NotDeclared;
        };
        let Some(scene_time) = self.scene_time.as_deref().filter(|_| !source.has_source) else {
            return SiteSunSample::NotDeclared;
        };
        if scene_time.holds_simulation() {
            return SiteSunSample::Pending;
        }
        if !scene_time
            .selection
            .is_some_and(|selection| selection.source == "authored")
        {
            return SiteSunSample::NotDeclared;
        }
        let (Some(time), Some(ephemeris), Some(bodies)) = (
            self.time.as_deref(),
            self.ephemeris.as_deref(),
            self.bodies.as_deref(),
        ) else {
            return SiteSunSample::Unavailable(
                "no ephemeris is installed to aim the Sun for the scene's epoch and anchor".into(),
            );
        };
        let Some(body) = bodies.get(anchor.body) else {
            return SiteSunSample::Unavailable(format!(
                "the site anchor names body {}, which the celestial catalog does not have",
                anchor.body
            ));
        };
        lunco_celestial::site_direction_to_body(
            ephemeris.provider.as_ref(),
            body,
            &anchor.geodetic,
            lunco_celestial::ephemeris_id::SUN,
            time.epoch_jd,
        )
        .map_or_else(
            || {
                SiteSunSample::Unavailable(format!(
                    "the ephemeris has no Sun direction from {} at the scene's epoch",
                    body.name
                ))
            },
            SiteSunSample::Direction,
        )
    }
}

impl Plugin for CelestialProjectionPlugin {
    fn build(&self, app: &mut App) {
        app.configure_sets(Update, CelestialProjectionSet::Projection)
            .configure_sets(FixedUpdate, SiteSunSet.after(lunco_time::StepTimeSet))
            .init_resource::<lunco_time::SceneTimeState>()
            .init_resource::<PendingCelestialProjection>()
            .add_observer(queue_celestial_projection_on_prim_insert)
            .add_observer(queue_celestial_projection_on_root_insert)
            .add_observer(forget_removed_celestial_projection_prim)
            .add_observer(queue_celestial_projection_after_root_invalidation)
            .add_systems(lunco_core::SceneTeardown, reset_celestial_projection_work)
            .add_systems(
                Update,
                project_celestial_comms_prims
                    .run_if(celestial_projection_due)
                    .run_if(lunco_time::scene_time_ready)
                    .after(lunco_usd_bevy_scene::UsdSceneSyncSet)
                    .in_set(CelestialProjectionSet::Projection),
            )
            .add_message::<lunco_usd_bevy_scene::UsdSceneChangeBatch>()
            .add_systems(
                Update,
                site_air::refresh_site_air
                    .after(lunco_usd_bevy_scene::UsdSceneSyncSet)
                    .in_set(CelestialProjectionSet::Projection),
            )
            .add_systems(
                Update,
                remove_nested_link_nodes
                    .run_if(any_nested_link_nodes)
                    .run_if(lunco_time::scene_time_ready)
                    .after(project_celestial_comms_prims)
                    .in_set(CelestialProjectionSet::Projection),
            )
            .add_systems(
                Update,
                report_globe_bodies_without_look.after(CelestialProjectionSet::Projection),
            );
    }
}

/// Report a drawn globe body (Earth or Moon) whose bound material has been
/// evaluated and authors no visual look. The celestial hierarchy needs both
/// looks, so it waits for them; this names the authored defect once, when the
/// declaration and its evaluated material first meet.
#[allow(clippy::type_complexity)]
fn report_globe_bodies_without_look(
    bodies: Query<
        (
            &lunco_usd_bevy_scene::UsdPrimPath,
            &lunco_celestial_spatial_core::CelestialBodyDecl,
        ),
        (
            With<lunco_usd_sim_shader::UsdShaderResolved>,
            Without<lunco_materials::ShaderLook>,
            Or<(
                Added<lunco_usd_sim_shader::UsdShaderResolved>,
                Added<lunco_celestial_spatial_core::CelestialBodyDecl>,
            )>,
        ),
    >,
    mut commands: Commands,
) {
    for (path, decl) in &bodies {
        if decl.naif != lunco_celestial::ephemeris_id::EARTH
            && decl.naif != lunco_celestial::ephemeris_id::MOON
        {
            continue;
        }
        lunco_core::trigger_runtime_error(
            &mut commands,
            "celestial-look-missing",
            format!(
                "{} declares body {}, but its bound material authors no visual look; the celestial hierarchy waits for one",
                path.path, decl.naif
            ),
        );
    }
}

fn scene_time_facts(
    event: &str,
    root_prim: Option<&str>,
    reader: Option<&ComposedReader<'_>>,
    root_path: Option<&SdfPath>,
    has_celestial_source: bool,
) -> H {
    let mut epoch_api = false;
    let mut epoch_status = "not_applied";
    let mut authored_epoch_jd = H::Unit;
    if let (Some(reader), Some(root_path)) = (reader, root_path) {
        epoch_api = reader.has_api_schema(root_path, "LunCoEpochAPI");
        if epoch_api {
            match read_real_strict(reader, root_path, "lunco:time:epochJd") {
                Ok(Some(epoch_jd)) => {
                    authored_epoch_jd = H::Float(epoch_jd);
                    epoch_status = if epoch_jd == 0.0 { "zero" } else { "valid" };
                }
                Ok(None) => epoch_status = "missing",
                Err(()) => epoch_status = "malformed",
            }
        }
    }
    let (computer_time_tdb_jd, computer_time_error) = match lunco_time::utc_now_tdb_jd() {
        Ok(epoch) => (H::Float(epoch), H::Unit),
        Err(error) => (H::Unit, H::str(error.to_string())),
    };
    H::map([
        ("event", H::str(event)),
        ("root_prim", root_prim.map_or(H::Unit, H::str)),
        ("epoch_api", H::Bool(epoch_api)),
        ("epoch_status", H::str(epoch_status)),
        ("authored_epoch_jd", authored_epoch_jd),
        ("has_celestial_source", H::Bool(has_celestial_source)),
        ("computer_time_tdb_jd", computer_time_tdb_jd),
        ("computer_time_error", computer_time_error),
    ])
}

fn public_scene_path(reference: &str, roots: Option<&lunco_assets_core::TwinRoots>) -> String {
    lunco_assets_core::asset_path::source_uri_for_address(reference, roots)
        .unwrap_or_else(|_| lunco_assets_core::redact_opaque_twin_authorities(reference))
}

fn select_scene_time_on_transition_completed(
    trigger: On<lunco_core::SceneTransitionCompleted>,
    mut commands: Commands,
    scene_time: Res<lunco_time::SceneTimeState>,
    roots: Query<(
        &lunco_usd_bevy_scene::UsdPrimPath,
        Has<lunco_usd_bevy_scene::UsdSceneRoot>,
    )>,
    stages: Res<Assets<lunco_usd_bevy_stage::UsdStageAsset>>,
    canonical: NonSend<lunco_usd_bevy_stage::canonical::CanonicalStages>,
    mut transport: ResMut<lunco_time::TimeTransport>,
    mut faults: ResMut<lunco_core::RuntimeFaults>,
    twin_roots: Option<Res<lunco_assets_core::TwinRoots>>,
    hooks: Res<lunco_hooks::HookRegistry>,
) {
    let transition_id = trigger.event().id;
    if scene_time.phase != lunco_time::SceneTimePhase::Loading
        || scene_time.transition_id != Some(transition_id)
    {
        return;
    }
    let (scene_path, transition_kind) = match &trigger.event().transition {
        lunco_core::SceneTransition::Load { path, .. } => (path.as_str(), "scene_load"),
        lunco_core::SceneTransition::Restart { path, .. } => (path.as_str(), "scene_restart"),
        lunco_core::SceneTransition::RuntimeReset { path, .. } => {
            (path.as_str(), "scene_runtime_reset")
        }
        lunco_core::SceneTransition::Clear => return,
    };
    let scene_path = public_scene_path(scene_path, twin_roots.as_deref());
    let mut scene_roots = roots.iter().filter(|(_, is_root)| *is_root);
    let Some((scene_root, _)) = scene_roots.next() else {
        let error = format!("settled scene `{scene_path}` has no USD scene root");
        transport.mode = lunco_time::TransportMode::Paused;
        faults.raise(
            "scene-time-root-missing",
            None,
            "scene.time.select",
            error.clone(),
        );
        error!("[usd-time] {error}");
        return;
    };
    if scene_roots.next().is_some() {
        let error = format!("settled scene `{scene_path}` has multiple USD scene roots");
        transport.mode = lunco_time::TransportMode::Paused;
        faults.raise(
            "scene-time-root-ambiguous",
            None,
            "scene.time.select",
            error.clone(),
        );
        error!("[usd-time] {error}");
        return;
    }
    let Some(stage_asset) = stages.get(&scene_root.stage_handle) else {
        let error = format!("settled scene `{scene_path}` has no loaded composed USD stage");
        transport.mode = lunco_time::TransportMode::Paused;
        faults.raise(
            "scene-time-stage-missing",
            None,
            "scene.time.select",
            error.clone(),
        );
        error!("[usd-time] {error}");
        return;
    };
    let (reader, _generation) = canonical.reader_for(scene_root.stage_handle.id(), stage_asset);
    let Some(root_path) = lunco_usd_bevy_stage::resolve_stage_prim_path(&reader, &scene_root.path)
    else {
        let error = format!("settled scene `{scene_path}` has no resolvable USD default root");
        transport.mode = lunco_time::TransportMode::Paused;
        faults.raise(
            "scene-time-root-unresolved",
            None,
            "scene.time.select",
            error.clone(),
        );
        error!("[usd-time] {error}");
        return;
    };
    let Ok(root_path_sdf) = SdfPath::new(&root_path) else {
        let error =
            format!("settled scene `{scene_path}` resolved an invalid USD root `{root_path}`");
        transport.mode = lunco_time::TransportMode::Paused;
        faults.raise(
            "scene-time-root-invalid",
            None,
            "scene.time.select",
            error.clone(),
        );
        error!("[usd-time] {error}");
        return;
    };
    let steps_per_second = match lunco_usd_avian_reader::scene_steps_per_second(&reader) {
        Ok(steps) => steps,
        Err(error) => {
            let error = format!("settled scene `{scene_path}`: {error}");
            transport.mode = lunco_time::TransportMode::Paused;
            faults.raise(
                "simulation-rate-invalid",
                None,
                "scene.time.select",
                error.clone(),
            );
            error!("[usd-time] {error}");
            return;
        }
    };
    let has_celestial_source = composed_stage_has_celestial_source(&reader);
    let facts = scene_time_facts(
        transition_kind,
        Some(&root_path),
        Some(&reader),
        Some(&root_path_sdf),
        has_celestial_source,
    );
    let context = lunco_core::RuntimeExecutionContext {
        target_twin_id: None,
        route: Some(lunco_core::RuntimeRoute::twin(
            lunco_core::RuntimeCycle::Lifecycle,
            transition_id.get(),
        )),
        phase: lunco_core::RuntimePhase::Preparation,
        clock: lunco_core::RuntimeClock::None,
        time_seconds: None,
        delta_seconds: None,
        sequence: None,
        producer: None,
    };
    let selection = match lunco_time::select_scene_time(
        &hooks,
        &facts,
        transition_id,
        context,
        steps_per_second,
    ) {
        Ok(selection) => selection,
        Err(error) => {
            transport.mode = lunco_time::TransportMode::Paused;
            faults.raise(
                "scene-time-policy-invalid",
                None,
                "scene.time.select",
                error.clone(),
            );
            error!("[usd-time] {error}");
            return;
        }
    };
    if let Some(message) = selection.warning.as_deref().filter(|s| !s.is_empty()) {
        warn!("[usd-time] {message}");
    }
    info!(
        "[usd-time] settled scene `{scene_path}` selected {} epoch JD {:.8}",
        selection.source, selection.epoch_jd
    );
    commands.trigger(lunco_time::ApplySceneTimeSelection { selection });
}

type ComposedReader<'a> = dyn UsdReadObject + 'a;

fn composed_stage_has_celestial_source(reader: &ComposedReader<'_>) -> bool {
    !reader
        .prim_paths_matching(&[], &["LunCoCelestialBodyAPI"])
        .is_empty()
}

/// NAIF id of the default anchor body (the Moon).
const DEFAULT_ANCHOR_BODY: i32 = 301;

/// Read an authored real while preserving the distinction between an omitted
/// property (which may use the schema default) and a malformed opinion.  A
/// failed numeric conversion must never become a zero-valued placement input.
fn read_real_strict(
    reader: &ComposedReader<'_>,
    path: &SdfPath,
    attribute: &str,
) -> Result<Option<f64>, ()> {
    match reader.real(path, attribute) {
        Some(value) if value.is_finite() => Ok(Some(value)),
        Some(_) => Err(()),
        None if reader.has_authored_attribute(path, attribute) => Err(()),
        None => Ok(None),
    }
}

/// Read a schema-declared NAIF/body integer without turning a wrong USD type
/// into the Moon default.
fn read_i32_strict(
    reader: &ComposedReader<'_>,
    path: &SdfPath,
    attribute: &str,
) -> Result<Option<i32>, ()> {
    match reader.attr_value(path, attribute) {
        Some(Value::Int(value)) => Ok(Some(value)),
        Some(Value::Int64(value)) if i32::try_from(value).is_ok() => Ok(Some(value as i32)),
        None if reader.has_authored_attribute(path, attribute) => Err(()),
        Some(_) => Err(()),
        None => Ok(None),
    }
}

/// Read a value only when the scene authored this property.  Schema fallback
/// values are useful for ordinary fields, but they must not make a keyed
/// declaration look present (`trackedId = 0` is the classic example).
fn read_authored_i32(
    reader: &ComposedReader<'_>,
    path: &SdfPath,
    attribute: &str,
) -> Result<Option<i32>, ()> {
    if !reader.has_authored_attribute(path, attribute) {
        return Ok(None);
    }
    read_i32_strict(reader, path, attribute)?
        .ok_or(())
        .map(Some)
}

fn read_authored_bool(
    reader: &ComposedReader<'_>,
    path: &SdfPath,
    attribute: &str,
) -> Result<Option<bool>, ()> {
    if !reader.has_authored_attribute(path, attribute) {
        return Ok(None);
    }
    match reader.attr_value(path, attribute) {
        Some(Value::Bool(value)) => Ok(Some(value)),
        // Keep the shared reader's documented exporter tolerance for integer
        // booleans, but reject every other authored USD type.
        Some(Value::Int(value)) => Ok(Some(value != 0)),
        Some(Value::Int64(value)) => Ok(Some(value != 0)),
        _ => Err(()),
    }
}

fn read_authored_string(
    reader: &ComposedReader<'_>,
    path: &SdfPath,
    attribute: &str,
) -> Result<Option<String>, ()> {
    if !reader.has_authored_attribute(path, attribute) {
        return Ok(None);
    }
    match reader.attr_value(path, attribute) {
        Some(Value::String(value)) => Ok(Some(value)),
        _ => Err(()),
    }
}

fn read_authored_token(
    reader: &ComposedReader<'_>,
    path: &SdfPath,
    attribute: &str,
) -> Result<Option<String>, ()> {
    if !reader.has_authored_attribute(path, attribute) {
        return Ok(None);
    }
    match reader.attr_value(path, attribute) {
        Some(Value::Token(value)) => Ok(Some(value.to_string())),
        _ => Err(()),
    }
}

/// Decode a geodetic anchor as one validated projection unit.  Missing latitude
/// or longitude remains the documented zero default, but an authored invalid
/// value rejects the anchor instead of placing it at Greenwich/equator.
fn read_geodetic_anchor(
    reader: &ComposedReader<'_>,
    path: &SdfPath,
) -> Result<Option<GeodeticAnchor>, ()> {
    let declared = ["lat", "lon", "height", "body", "heightReference"]
        .iter()
        .any(|field| reader.has_authored_attribute(path, &format!("lunco:anchor:{field}")));
    if !declared {
        return Ok(None);
    }
    decode_geodetic_anchor(reader, path).map(Some)
}

/// Decode the schema's zero coordinate defaults only for an admitted anchor.
fn decode_geodetic_anchor(
    reader: &ComposedReader<'_>,
    path: &SdfPath,
) -> Result<GeodeticAnchor, ()> {
    let lat = read_real_strict(reader, path, "lunco:anchor:lat")?.unwrap_or(0.0);
    let lon = read_real_strict(reader, path, "lunco:anchor:lon")?.unwrap_or(0.0);
    let height = read_real_strict(reader, path, "lunco:anchor:height")?.unwrap_or(0.0);
    let body = read_i32_strict(reader, path, "lunco:anchor:body")?.unwrap_or(DEFAULT_ANCHOR_BODY);
    if body == 0 || !(-90.0..=90.0).contains(&lat) || !height.is_finite() {
        return Err(());
    }
    Ok(GeodeticAnchor {
        body,
        geodetic: Geodetic::new(lat, lon, height),
    })
}

/// What an anchor's authored height is measured from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeightReference {
    /// The body's reference surface.
    Surface,
    /// The ground of the scene's elevation map.
    Terrain,
}

/// Read `lunco:anchor:heightReference`; omission is the schema's `surface`.
fn read_height_reference(
    reader: &ComposedReader<'_>,
    path: &SdfPath,
) -> Result<HeightReference, String> {
    const ATTRIBUTE: &str = "lunco:anchor:heightReference";
    match read_authored_token(reader, path, ATTRIBUTE) {
        Ok(None) => Ok(HeightReference::Surface),
        Ok(Some(token)) => match token.as_str() {
            "surface" => Ok(HeightReference::Surface),
            "terrain" => Ok(HeightReference::Terrain),
            other => Err(format!(
                "`{ATTRIBUTE}` is \"{other}\"; expected \"surface\" or \"terrain\""
            )),
        },
        Err(()) => Err(format!("`{ATTRIBUTE}` is not a token")),
    }
}

/// Where a prim's `lunco:anchor:*` fields put it.
#[derive(Debug, Clone, Copy)]
enum AnchorPlacement {
    /// At a height above the body's reference surface.
    Body(GeodeticAnchor),
    /// At a height above the terrain.
    Ground(GroundAnchor),
}

/// Decode the placement of one prim. The scene root and a terrain prim define
/// the frame that the elevation map stands in, so neither can stand on it.
fn read_anchor_placement(
    reader: &ComposedReader<'_>,
    path: &SdfPath,
    is_scene_root: bool,
    is_terrain: bool,
) -> Result<Option<AnchorPlacement>, String> {
    let reference = read_height_reference(reader, path)?;
    if reference == HeightReference::Terrain && (is_scene_root || is_terrain) {
        return Err(
            "the scene root and a terrain prim cannot use `lunco:anchor:heightReference = \"terrain\"`: they define the frame of the elevation map"
                .to_owned(),
        );
    }
    let anchor = if is_scene_root {
        read_scene_site_anchor(reader, path)
    } else if is_terrain {
        Ok(None)
    } else {
        read_geodetic_anchor(reader, path)
    }
    .map_err(|()| "invalid or ambiguous geodetic site declaration".to_owned())?;
    Ok(anchor.map(|anchor| match reference {
        HeightReference::Surface => AnchorPlacement::Body(anchor),
        HeightReference::Terrain => AnchorPlacement::Ground(GroundAnchor {
            body: anchor.body,
            lat_deg: anchor.geodetic.lat_deg,
            lon_deg: anchor.geodetic.lon_deg,
            height_above_ground_m: anchor.geodetic.height_m,
        }),
    }))
}

/// A scene with one lunar DEM and a lunar body owns an ENU site frame even
/// when coordinates are omitted. Explicit root coordinates own that frame;
/// otherwise the DEM declaration supplies it, with zero coordinate defaults.
fn read_scene_site_anchor(
    reader: &ComposedReader<'_>,
    root: &SdfPath,
) -> Result<Option<GeodeticAnchor>, ()> {
    if let Some(anchor) = read_geodetic_anchor(reader, root)? {
        return Ok(Some(anchor));
    }
    let has_moon = reader
        .prim_paths_matching(&[], &["LunCoCelestialBodyAPI"])
        .iter()
        .any(|path| read_i32_strict(reader, path, "lunco:body") == Ok(Some(DEFAULT_ANCHOR_BODY)));
    if !has_moon {
        return Ok(None);
    }
    let root_prefix = format!("{root}/");
    let terrains: Vec<_> = reader
        .prim_paths_matching(&[], &["LunCoTerrainAPI"])
        .into_iter()
        .filter(|path| {
            (path == root || path.to_string().starts_with(&root_prefix))
                && matches!(
                    reader.text(path, "lunco:assetMode").as_deref(),
                    Some("dem" | "layered")
                )
        })
        .collect();
    match terrains.as_slice() {
        [] => Ok(None),
        [terrain] => {
            let anchor = decode_geodetic_anchor(reader, terrain)?;
            Ok((anchor.body == DEFAULT_ANCHOR_BODY).then_some(anchor))
        }
        _ => Err(()),
    }
}

/// Decode one authored Kepler orbit.  The semi-major axis is the schema's
/// explicit presence key; zero/omitted means no orbit.  Every remaining field
/// gets its USD schema default only when it is genuinely omitted, and the
/// elliptic-only solver contract is validated before insertion.
fn read_kepler_orbit(
    reader: &ComposedReader<'_>,
    path: &SdfPath,
) -> Result<Option<KeplerOrbit>, ()> {
    if !reader.has_authored_attribute(path, "lunco:orbit:semiMajorAxisM") {
        return Ok(None);
    }
    let Some(semi_major_axis_m) = read_real_strict(reader, path, "lunco:orbit:semiMajorAxisM")?
    else {
        return Ok(None);
    };
    if semi_major_axis_m == 0.0 {
        return Ok(None);
    }
    let body = read_i32_strict(reader, path, "lunco:orbit:body")?.unwrap_or(DEFAULT_ANCHOR_BODY);
    let eccentricity = read_real_strict(reader, path, "lunco:orbit:eccentricity")?.unwrap_or(0.0);
    let inclination_deg =
        read_real_strict(reader, path, "lunco:orbit:inclinationDeg")?.unwrap_or(0.0);
    let raan_deg = read_real_strict(reader, path, "lunco:orbit:raanDeg")?.unwrap_or(0.0);
    let arg_periapsis_deg =
        read_real_strict(reader, path, "lunco:orbit:argPeriapsisDeg")?.unwrap_or(0.0);
    let mean_anomaly_deg =
        read_real_strict(reader, path, "lunco:orbit:meanAnomalyDeg")?.unwrap_or(0.0);
    let epoch_jd =
        read_real_strict(reader, path, "lunco:orbit:epochJd")?.unwrap_or(lunco_time::J2000_JD);
    if body == 0
        || !semi_major_axis_m.is_finite()
        || semi_major_axis_m < 0.0
        || !eccentricity.is_finite()
        || !(0.0..1.0).contains(&eccentricity)
        || !inclination_deg.is_finite()
        || !raan_deg.is_finite()
        || !arg_periapsis_deg.is_finite()
        || !mean_anomaly_deg.is_finite()
        || !epoch_jd.is_finite()
    {
        return Err(());
    }
    Ok(Some(KeplerOrbit {
        body,
        elements: KeplerianElements {
            semi_major_axis_m,
            eccentricity,
            inclination_deg,
            raan_deg,
            arg_periapsis_deg,
            mean_anomaly_deg,
            epoch_jd,
        },
    }))
}

pub fn insert_celestial_comms_components(
    reader: &ComposedReader<'_>,
    entity: Entity,
    prim_path_str: &str,
    sdf_path: &SdfPath,
    is_scene_root: bool,
    commands: &mut Commands,
) {
    // --- Celestial body declaration (LunCoCelestialBodyAPI) ---
    //
    // The scene declares which bodies exist. A prim with a non-zero
    // `lunco:body` value participates in celestial projection and its presence
    // activates the scene's celestial hierarchy.
    match read_i32_strict(reader, sdf_path, "lunco:body") {
        Ok(Some(naif)) if naif != 0 => {
            commands
                .entity(entity)
                .try_insert(lunco_celestial_spatial_core::CelestialBodyDecl { naif });
            info!("[usd-celestial] scene declares celestial body {naif} at {prim_path_str}");
        }
        Ok(Some(_)) | Ok(None) => {}
        Err(()) => {
            warn!(
                "[usd-celestial] {} has malformed `lunco:body`; celestial body declaration refused",
                prim_path_str
            );
        }
    }

    // --- Geodetic anchor (ground stations + scene site anchor) ---
    // Terrain owns the same authored lat/lon as a DEM georeference, but that
    // data is not a second ECS placement. `TerrainGeoref` is projected by the
    // terrain bridge and the terrain remains in its site scene branch; giving
    // it `GeodeticAnchor` here would make the celestial placement pass detach
    // it from the scene and double-place the surface relative to the rover.
    // The scene root owns placement even when that root is itself terrain.
    let is_terrain = reader.has_api_schema(sdf_path, "LunCoTerrainAPI");
    let placement = read_anchor_placement(reader, sdf_path, is_scene_root, is_terrain);
    if is_scene_root {
        let anchored = matches!(placement, Ok(Some(AnchorPlacement::Body(_))));
        if let Some(air) = site_air::read_root_air(reader, sdf_path, anchored) {
            commands.entity(entity).try_insert(air);
        }
    }
    match placement {
        Ok(Some(AnchorPlacement::Ground(anchor))) => {
            commands
                .entity(entity)
                .try_insert(anchor)
                .try_remove::<(GeodeticAnchor, GeodeticAnchorRefused)>();
        }
        Ok(Some(AnchorPlacement::Body(anchor))) => {
            commands
                .entity(entity)
                .try_insert(anchor)
                .try_remove::<(GroundAnchor, GeodeticAnchorRefused)>();
            // Root prim anchor = the scene's site frame.
            if is_scene_root {
                commands.entity(entity).try_insert(SiteAnchor);
                info!(
                    "[usd-celestial] site anchor {}: body {} lat {:.4} lon {:.4} h {:.1} m",
                    prim_path_str,
                    anchor.body,
                    anchor.geodetic.lat_deg,
                    anchor.geodetic.lon_deg,
                    anchor.geodetic.height_m
                );
            }
        }
        Ok(None) => {
            commands
                .entity(entity)
                .try_remove::<(GroundAnchor, GeodeticAnchorRefused)>();
        }
        Err(reason) => {
            warn!("[usd-celestial] {prim_path_str} anchor refused: {reason}");
            commands
                .entity(entity)
                .try_insert(GeodeticAnchorRefused { reason })
                .try_remove::<GroundAnchor>();
        }
    }

    // Epoch selection runs once from the completed scene transition, after the
    // composed root and all scene prim projections have settled.
    let epoch_api = reader.has_api_schema(sdf_path, "LunCoEpochAPI");
    if epoch_api && !is_scene_root {
        warn!(
            "[usd-celestial] {} applies LunCoEpochAPI outside the selected scene root; the authored epoch has no effect",
            prim_path_str
        );
    }

    // --- Keplerian orbit (satellites) ---
    match read_kepler_orbit(reader, sdf_path) {
        Ok(Some(orbit)) => {
            let body = orbit.body;
            let elements = orbit.elements;
            commands.entity(entity).try_insert(orbit);
            info!(
                "[usd-celestial] orbit {}: body {} a {:.0} km e {:.2} i {:.1}°",
                prim_path_str,
                body,
                elements.semi_major_axis_m / 1000.0,
                elements.eccentricity,
                elements.inclination_deg
            );
        }
        Ok(None) => {}
        Err(()) => warn!(
            "[usd-celestial] {} has malformed Kepler orbit attributes; orbit ignored",
            prim_path_str
        ),
    }

    annotation::project(reader, entity, prim_path_str, sdf_path, commands);

    // --- Libration point (a relay parked at L1/L2 of a pair) ---
    //
    // The third placement kind, beside geodetic (on a body) and Kepler (around one).
    // Keyed on `primary`, since an L-point is defined by a PAIR — the pair IS the
    // placement, so a prim naming only one body is not half-placed, it is unplaced.
    let libration = match read_authored_i32(reader, sdf_path, "lunco:libration:primary") {
        Ok(None) => Ok(None),
        Ok(Some(primary)) if primary != 0 => (|| {
            let secondary =
                read_authored_i32(reader, sdf_path, "lunco:libration:secondary")?.ok_or(())?;
            if secondary == 0 {
                return Err(());
            }
            let token = read_authored_token(reader, sdf_path, "lunco:libration:point")?
                .unwrap_or_else(|| "L1".to_string());
            let point = LPoint::from_token(&token).ok_or(())?;
            Ok(LibrationAnchor {
                primary,
                secondary,
                point,
            })
        })()
        .map(Some),
        Ok(Some(_)) | Err(()) => Err(()),
    };
    match libration {
        Ok(Some(anchor)) => {
            info!(
                "[usd-celestial] libration {}: {:?} of pair {}/{}",
                prim_path_str, anchor.point, anchor.primary, anchor.secondary
            );
            commands.entity(entity).try_insert(anchor);
        }
        Ok(None) => {}
        Err(()) => warn!(
            "[usd-celestial] {} has malformed libration attributes; anchor ignored",
            prim_path_str
        ),
    }

    // --- Solar-pose tracking marker (generic celestial placement) ---
    // A scene-local subsystem prim (a rover-mounted antenna, a panel) opts in so
    // the pose system tracks its solar-frame position; anchored/orbiting prims
    // are tracked automatically. Authored subsystems read it through the
    // `SolarPose` query — no domain component, no domain vocabulary.
    let solar_tracked = match read_authored_bool(reader, sdf_path, "lunco:solarTracked") {
        Ok(Some(value)) => value,
        Ok(None) => false,
        Err(()) => {
            warn!(
                "[usd-celestial] {} has malformed `lunco:solarTracked`; tracking ignored",
                prim_path_str
            );
            false
        }
    };
    if solar_tracked {
        commands
            .entity(entity)
            .try_insert(lunco_celestial_spatial_core::SolarTracked);
    }

    // --- Connectivity node (generic link kernel) ---
    // Marks a prim as a link endpoint: the kernel pairs it with every other
    // node, applies the `link.connected` verdict, and publishes link state. Pose
    // tracking follows automatically. `class` is an authored role the routing /
    // verdict policy reads — the core never interprets it.
    let link_node = match read_authored_bool(reader, sdf_path, "lunco:linkNode") {
        Ok(Some(value)) => value,
        Ok(None) => false,
        Err(()) => {
            warn!(
                "[usd-celestial] {} has malformed `lunco:linkNode`; link node ignored",
                prim_path_str
            );
            false
        }
    };
    if link_node {
        let link = (|| {
            let defaults = lunco_celestial_spatial_core::LinkNode::default();
            let max_range_m = read_real_strict(reader, sdf_path, "lunco:link:maxRangeM")?
                .unwrap_or(defaults.max_range_m);
            let min_elevation_deg =
                read_real_strict(reader, sdf_path, "lunco:link:minElevationDeg")?
                    .unwrap_or(defaults.min_elevation_deg);
            if !max_range_m.is_finite()
                || max_range_m <= 0.0
                || !min_elevation_deg.is_finite()
                || !(-90.0..=90.0).contains(&min_elevation_deg)
            {
                return Err(());
            }
            let class = read_authored_string(reader, sdf_path, "lunco:link:class")?
                .filter(|class| !class.is_empty());
            Ok(lunco_celestial_spatial_core::LinkNode {
                max_range_m,
                min_elevation_deg,
                class,
            })
        })();
        match link {
            Ok(link) => {
                commands.entity(entity).try_insert(link);
            }
            Err(()) => warn!(
                "[usd-celestial] {} has invalid link node attributes; node ignored",
                prim_path_str
            ),
        }
    }

    // --- Separate rover radio endpoint ---
    // A Wi-Fi endpoint shares the generic link geometry observation but is
    // intentionally not part of `LinkState`: the latter remains governed by
    // the authored direct-link policy.
    let wifi_node = match read_authored_bool(reader, sdf_path, "lunco:wifiNode") {
        Ok(Some(value)) => value,
        Ok(None) => false,
        Err(()) => {
            warn!(
                "[usd-celestial] {} has malformed `lunco:wifiNode`; Wi-Fi node ignored",
                prim_path_str
            );
            false
        }
    };
    if wifi_node {
        let wifi = (|| {
            let max_range_m =
                read_real_strict(reader, sdf_path, "lunco:wifi:maxRangeM")?.unwrap_or(5_000.0);
            if !max_range_m.is_finite() || max_range_m <= 0.0 {
                return Err(());
            }
            Ok(lunco_celestial_spatial_core::WifiNode { max_range_m })
        })();
        match wifi {
            Ok(wifi) => {
                commands.entity(entity).try_insert(wifi);
            }
            Err(()) => warn!(
                "[usd-celestial] {} has invalid Wi-Fi node attributes; node ignored",
                prim_path_str
            ),
        }
    }

    // --- Sight-line occluder (generic geometry, not a comms concept) ---
    // Marks THIS prim's geometry as opaque to link sight-lines: any link whose
    // segment crosses its box is severed. Author it on the geometry prim that
    // actually blocks (the child `Cube`, not its parent `Xform`), so the box
    // inherits that prim's pose, scale and extent.
    //
    // The BOX IS THE PRIM'S `extent` — core UsdGeom, no invented size vocabulary.
    // If a Cube omits its computed extent from the layer, the projector derives
    // it from the standard `size` attribute. Other geometry must author `extent`.
    //
    // NOT derived from `PhysicsCollisionAPI`: opacity is a material property, not
    // a collision one (a handrail collides but does not block; a radome may block
    // but not collide). See `LinkOccluder`.
    let occluder = match read_authored_bool(reader, sdf_path, "lunco:occluder") {
        Ok(Some(value)) => value,
        Ok(None) => false,
        Err(()) => {
            warn!(
                "[usd-celestial] {} has malformed `lunco:occluder`; occluder ignored",
                prim_path_str
            );
            false
        }
    };
    if occluder {
        match read_occluder_box(reader, sdf_path) {
            Ok(occluder) => {
                commands.entity(entity).try_insert((
                    occluder,
                    // LinkOccluder is tested against LinkNode::SolarFramePose.
                    // The marker makes that frame an explicit projection
                    // contract for every authored blocker, including a
                    // scene-local wall.
                    lunco_celestial_spatial_core::SolarTracked,
                ));
            }
            Err(()) => warn!(
                "[usd-celestial] {} has malformed UsdGeom `extent`; occluder ignored",
                prim_path_str
            ),
        }
    }
}

/// The occluding box from the prim's UsdGeom `extent` (`float3[2]` — min, max).
/// A cube may omit its computed extent; in that case the standard `size` attribute
/// is the authoritative source for the local box. Both are pre-scale, in the
/// prim's local space; the kernel applies the `Transform` scale.
fn read_occluder_box(
    reader: &ComposedReader<'_>,
    sdf_path: &SdfPath,
) -> Result<lunco_celestial_spatial_core::LinkOccluder, ()> {
    use bevy::math::DVec3;
    if !reader.has_authored_attribute(sdf_path, "extent") {
        // `extent` is a computed/cacheable UsdGeom attribute. Its schema fallback
        // is not an authored opinion and is therefore not valid geometry for a
        // custom `size` (the shipped wall is size 1, while Cube's fallback extent
        // describes size 2). Derive only the standard cube case; every other
        // occluder must author the standard extent explicitly.
        if reader.type_name(sdf_path).as_deref() != Some("Cube") {
            return Err(());
        }
        let Some(size) = reader.real(sdf_path, "size") else {
            return Err(());
        };
        if !size.is_finite() || size <= 0.0 {
            return Err(());
        }
        return Ok(lunco_celestial_spatial_core::LinkOccluder {
            half_extents: DVec3::splat(size * 0.5),
            center: DVec3::ZERO,
        });
    }
    let Some(value) = reader.attr_value(sdf_path, "extent") else {
        return Err(());
    };
    let (min, max) = match value {
        Value::Vec3fVec(values) if values.len() == 2 => (
            DVec3::new(
                f64::from(values[0].x),
                f64::from(values[0].y),
                f64::from(values[0].z),
            ),
            DVec3::new(
                f64::from(values[1].x),
                f64::from(values[1].y),
                f64::from(values[1].z),
            ),
        ),
        Value::Vec3dVec(values) if values.len() == 2 => (
            DVec3::new(values[0].x, values[0].y, values[0].z),
            DVec3::new(values[1].x, values[1].y, values[1].z),
        ),
        _ => return Err(()),
    };
    let half_extents = (max - min) * 0.5;
    if !min.is_finite()
        || !max.is_finite()
        || !half_extents.is_finite()
        || half_extents.x <= 0.0
        || half_extents.y <= 0.0
        || half_extents.z <= 0.0
    {
        return Err(());
    }
    Ok(lunco_celestial_spatial_core::LinkOccluder {
        half_extents,
        center: (max + min) * 0.5,
    })
}

/// Marks the scene root after celestial-source classification has been
/// published. Static-light resolution waits for this marker. Other prims'
/// projection work is tracked by the owner's pending-entity queue.
#[derive(Component)]
pub struct CelestialProjected;

#[derive(Resource)]
struct PendingCelestialProjection(PendingEntityWork);

impl Default for PendingCelestialProjection {
    fn default() -> Self {
        Self(PendingEntityWork::with_initial_discovery())
    }
}

fn queue_celestial_projection_on_prim_insert(
    trigger: On<Insert<lunco_usd_bevy_scene::UsdPrimPath>>,
    mut pending: ResMut<PendingCelestialProjection>,
) {
    pending.0.queue(trigger.entity);
}

fn queue_celestial_projection_on_root_insert(
    trigger: On<Insert<lunco_usd_bevy_scene::UsdSceneRoot>>,
    mut pending: ResMut<PendingCelestialProjection>,
) {
    pending.0.queue(trigger.entity);
}

fn forget_removed_celestial_projection_prim(
    trigger: On<Remove<lunco_usd_bevy_scene::UsdPrimPath>>,
    mut pending: ResMut<PendingCelestialProjection>,
) {
    pending.0.forget(trigger.entity);
}

fn queue_celestial_projection_after_root_invalidation(
    trigger: On<Remove<CelestialProjected>>,
    prims: Query<(), With<lunco_usd_bevy_scene::UsdPrimPath>>,
    mut pending: ResMut<PendingCelestialProjection>,
) {
    if prims.contains(trigger.entity) {
        pending.0.queue(trigger.entity);
    }
}

fn reset_celestial_projection_work(mut pending: ResMut<PendingCelestialProjection>) {
    pending.0.clear();
}

fn celestial_projection_due(pending: Res<PendingCelestialProjection>) -> bool {
    pending.0.has_work()
}

fn project_celestial_comms_prims(
    mut commands: Commands,
    parents: Query<&ChildOf>,
    preview_roots: Query<(), With<lunco_usd_bevy_scene::UsdPreviewOnly>>,
    query: Query<(
        Entity,
        &lunco_usd_bevy_scene::UsdPrimPath,
        Has<lunco_usd_bevy_scene::UsdSceneRoot>,
        Has<CelestialProjected>,
    )>,
    mut pending: ResMut<PendingCelestialProjection>,
    stages: Res<Assets<lunco_usd_bevy_stage::UsdStageAsset>>,
    canonical: NonSend<lunco_usd_bevy_stage::canonical::CanonicalStages>,
    asset_server: Option<Res<AssetServer>>,
    twin_roots: Option<Res<lunco_assets_core::TwinRoots>>,
) {
    let mut entities = pending.0.take_queued();
    if pending.0.take_initial_discovery() {
        entities.extend(query.iter().map(|(entity, ..)| entity));
    }
    let mut entities: Vec<_> = entities.into_iter().collect();
    entities.sort_unstable();

    for entity in entities {
        // Editor stages retain their authored local frame. Projecting an
        // anchor or celestial/link state here would activate domain placement
        // inside a render-only hierarchy (including its root prim).
        if lunco_usd_bevy_scene::is_preview_only(entity, &parents, &preview_roots) {
            continue;
        }
        let Ok((entity, prim_path, is_scene_root, root_already_projected)) = query.get(entity)
        else {
            continue;
        };
        if is_scene_root && root_already_projected {
            continue;
        }
        let id = prim_path.stage_handle.id();
        let Some(stage_asset) = stages.get(&prim_path.stage_handle) else {
            pending.0.queue(entity);
            continue;
        };
        // An ordinary scene mount keeps the empty path as a documented
        // defaultPrim sentinel until the visual projector writes the concrete
        // root path. Resolve it here from the same loaded plan before projecting
        // the root's celestial and link facts.
        let (reader, _generation) = canonical.reader_for(id, stage_asset);
        let Some(resolved_path) =
            lunco_usd_bevy_stage::resolve_stage_prim_path(&reader, &prim_path.path)
        else {
            warn!(
                stage = ?id,
                "USD stage root has no defaultPrim; celestial projection skipped"
            );
            pending.0.queue(entity);
            continue;
        };
        let Ok(sdf_path) = SdfPath::new(&resolved_path) else {
            pending.0.queue(entity);
            continue;
        };
        if is_scene_root {
            commands
                .entity(entity)
                .try_insert(lunco_environment::CelestialSourceClassification {
                    has_source: composed_stage_has_celestial_source(&reader),
                });
        }
        // Most scene prims carry only standard transform/material properties.
        // Avoid both a per-prim marker command and the authored-field decoder
        // when this prim cannot carry celestial or link facts. EpochAPI still
        // needs its misplaced-root diagnostic.
        if !is_scene_root
            && !reader.any_attr_with_prefix(&sdf_path, "lunco:")
            && !reader.has_api_schema(&sdf_path, "LunCoEpochAPI")
        {
            continue;
        }
        insert_celestial_comms_components(
            &reader,
            entity,
            &resolved_path,
            &sdf_path,
            is_scene_root,
            &mut commands,
        );
        commands
            .entity(entity)
            .try_remove::<lunco_celestial_spatial_core::AuthoredBodyAlbedo>();
        let albedo = reader
            .asset_identifier(&sdf_path, "lunco:body:albedoMap")
            .map_err(|error| error.to_string())
            .and_then(|identifier| {
                identifier
                    .filter(|identifier| !identifier.is_empty())
                    .map(|identifier| {
                        let server = asset_server
                            .as_deref()
                            .ok_or_else(|| "albedo consumer has no asset server".to_owned())?;
                        lunco_usd_bevy_stage::asset::resolve_stage_asset_path(
                            server,
                            id,
                            &identifier,
                            twin_roots.as_deref(),
                            reader.native_asset_paths(),
                        )
                        .map_err(|error| error.to_string())
                    })
                    .transpose()
            });
        match albedo {
            Ok(Some(path)) => {
                commands.entity(entity).try_insert(
                    lunco_celestial_spatial_core::AuthoredBodyAlbedo {
                        asset: path.to_string(),
                    },
                );
            }
            Ok(None) => {}
            Err(error) => {
                warn!("[usd-celestial] {resolved_path} albedo rejected: {error}");
                lunco_core::trigger_runtime_error(&mut commands, "usd-body-albedo-rejected", error);
            }
        }
        if is_scene_root {
            commands.entity(entity).try_insert(CelestialProjected);
        }
    }
}

fn remove_nested_link_nodes(
    mut commands: Commands,
    nodes: Query<(Entity, &lunco_celestial_spatial_core::LinkNode)>,
    parents: Query<&ChildOf>,
) {
    for (entity, _) in &nodes {
        let mut cursor = entity;
        while let Ok(child_of) = parents.get(cursor) {
            cursor = child_of.parent();
            if nodes.get(cursor).is_ok() {
                commands
                    .entity(cursor)
                    .try_remove::<lunco_celestial_spatial_core::LinkNode>();
                commands
                    .entity(cursor)
                    .try_remove::<lunco_celestial_spatial_core::LinkState>();
                break;
            }
        }
    }
}

fn any_nested_link_nodes(
    nodes: Query<Entity, With<lunco_celestial_spatial_core::LinkNode>>,
    parents: Query<&ChildOf>,
) -> bool {
    for entity in &nodes {
        let mut cursor = entity;
        while let Ok(child_of) = parents.get(cursor) {
            cursor = child_of.parent();
            if nodes.get(cursor).is_ok() {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_usd_bevy_stage::canonical::CanonicalStage;
    use lunco_usd_compose::recipe::StageRecipe;

    #[test]
    fn a_globe_body_without_a_look_is_reported_once_its_material_is_evaluated() {
        use lunco_celestial::ephemeris_id::{EARTH, MOON, SUN};
        use lunco_celestial_spatial_core::CelestialBodyDecl;
        use lunco_usd_bevy_scene::UsdPrimPath;
        use lunco_usd_sim_shader::UsdShaderResolved;

        #[derive(Resource, Default)]
        struct Reported(Vec<String>);

        let mut app = App::new();
        app.init_resource::<Reported>()
            .add_observer(
                |error: On<lunco_core::RuntimeError>, mut reported: ResMut<Reported>| {
                    assert_eq!(error.name, "celestial-look-missing");
                    reported.0.push(error.message.clone());
                },
            )
            .add_systems(Update, report_globe_bodies_without_look);
        let prim = |path: &str| UsdPrimPath {
            stage_handle: Handle::default(),
            path: path.into(),
        };
        // Still pending: the material has not been evaluated.
        let pending = app
            .world_mut()
            .spawn((prim("/Pending"), CelestialBodyDecl { naif: EARTH }))
            .id();
        app.world_mut().spawn((
            prim("/Moon"),
            CelestialBodyDecl { naif: MOON },
            UsdShaderResolved,
            lunco_materials::ShaderLook::default(),
        ));
        // The Sun is a light, not a drawn globe.
        app.world_mut().spawn((
            prim("/Sun"),
            CelestialBodyDecl { naif: SUN },
            UsdShaderResolved,
        ));
        app.update();
        assert!(app.world().resource::<Reported>().0.is_empty());

        app.world_mut()
            .entity_mut(pending)
            .insert(UsdShaderResolved);
        app.update();
        app.update();
        let reported = &app.world().resource::<Reported>().0;
        assert_eq!(reported.len(), 1, "{reported:?}");
        assert!(reported[0].starts_with("/Pending declares body 399"));
    }

    #[test]
    fn preview_prims_do_not_enter_celestial_projection() {
        use lunco_usd_bevy_scene::{UsdPreviewOnly, UsdPrimPath, UsdSceneRoot};
        let mut app = App::new();
        app.init_resource::<Assets<lunco_usd_bevy_stage::UsdStageAsset>>()
            .init_resource::<PendingCelestialProjection>()
            .insert_non_send(lunco_usd_bevy_stage::canonical::CanonicalStages::default())
            .add_systems(Update, project_celestial_comms_prims);
        let preview = app.world_mut().spawn(UsdPreviewOnly).id();
        let prim = || UsdPrimPath {
            stage_handle: Handle::default(),
            path: "/World".into(),
        };
        let root = app
            .world_mut()
            .spawn((prim(), UsdSceneRoot, ChildOf(preview)))
            .id();
        app.world_mut().spawn((prim(), ChildOf(root)));
        let live = app.world_mut().spawn((prim(), UsdSceneRoot)).id();
        app.update();
        // Only the live stage waits for loading. Preview hierarchy must never
        // gain site anchors, celestial bodies, link state or clock authority.
        let queued = app
            .world_mut()
            .resource_mut::<PendingCelestialProjection>()
            .0
            .take_queued();
        assert_eq!(queued.into_iter().collect::<Vec<_>>(), vec![live]);
    }

    pub(crate) fn view(source: &str) -> (CanonicalStage, SdfPath) {
        let stage = CanonicalStage::from_recipe(&StageRecipe::from_source("scene.usda", source))
            .expect("test stage must compose");
        let path = SdfPath::new("/World/Body").expect("test path");
        (stage, path)
    }

    #[test]
    fn scene_site_anchor_uses_lunar_dem_coordinates_and_omission_defaults() {
        for (attrs, expected) in [
            ("", Some((0.0, 0.0))),
            (
                "double lunco:anchor:lat = 23\n double lunco:anchor:lon = -47",
                Some((23.0, -47.0)),
            ),
            ("string lunco:anchor:lat = \"bad\"", None),
        ] {
            let source = format!(
                r#"#usda 1.0
 def Xform "World" {{
    def Xform "Moon" (prepend apiSchemas = ["LunCoCelestialBodyAPI"]) {{ int lunco:body = 301 }}
    def Xform "Terrain" (prepend apiSchemas = ["LunCoTerrainAPI"]) {{
        token lunco:assetMode = "dem"
        {attrs}
    }}
 }}"#
            );
            let (stage, _) = view(&source);
            let root = SdfPath::new("/World").unwrap();
            let anchor = read_scene_site_anchor(&stage.view(), &root);
            if let Some((lat, lon)) = expected {
                let anchor = anchor.unwrap().unwrap();
                assert_eq!(anchor.body, 301);
                assert_eq!(
                    (anchor.geodetic.lat_deg, anchor.geodetic.lon_deg),
                    (lat, lon)
                );
            } else {
                assert!(anchor.is_err());
            }
        }
    }

    #[test]
    fn malformed_anchor_values_are_not_replaced_with_zeroes() {
        let (stage, path) = view(
            r#"#usda 1.0
def Xform "World"
{
    def Xform "Body"
    {
        string lunco:anchor:lat = "north"
        double lunco:anchor:lon = 12.0
    }
}
"#,
        );
        assert!(
            read_geodetic_anchor(&stage.view(), &path).is_err(),
            "a malformed latitude must not become latitude zero"
        );
    }

    #[test]
    fn height_reference_selects_the_placement() {
        let read = |attrs: &str, is_scene_root: bool, is_terrain: bool| {
            let source = format!(
                r#"#usda 1.0
def Xform "World"
{{
    def Xform "Body"
    {{
        double lunco:anchor:lat = 12.0
        double lunco:anchor:height = 2.0
        {attrs}
    }}
}}
"#
            );
            let (stage, path) = view(&source);
            read_anchor_placement(&stage.view(), &path, is_scene_root, is_terrain)
        };
        assert!(matches!(
            read("", false, false),
            Ok(Some(AnchorPlacement::Body(_)))
        ));
        let terrain = r#"token lunco:anchor:heightReference = "terrain""#;
        let Ok(Some(AnchorPlacement::Ground(anchor))) = read(terrain, false, false) else {
            panic!("`terrain` stands the prim on the ground");
        };
        assert_eq!(anchor.lat_deg, 12.0);
        assert_eq!(anchor.height_above_ground_m, 2.0);
        assert!(read(terrain, true, false).is_err());
        assert!(read(terrain, false, true).is_err());
        let unknown = r#"token lunco:anchor:heightReference = "sealevel""#;
        assert!(
            read(unknown, false, false)
                .unwrap_err()
                .contains("sealevel")
        );
    }

    #[test]
    fn omitted_anchor_is_not_invented() {
        let (stage, path) = view(
            r#"#usda 1.0
def Xform "World"
{
    def Xform "Body" {}
}
"#,
        );
        assert!(matches!(
            read_geodetic_anchor(&stage.view(), &path),
            Ok(None)
        ));
    }

    #[test]
    fn malformed_orbit_eccentricity_is_not_clamped() {
        let (stage, path) = view(
            r#"#usda 1.0
def Xform "World"
{
    def Xform "Body"
    {
        double lunco:orbit:semiMajorAxisM = 7000000.0
        double lunco:orbit:eccentricity = 1.2
    }
}
"#,
        );
        assert!(
            read_kepler_orbit(&stage.view(), &path).is_err(),
            "the elliptic-only solver contract must reject e >= 1"
        );
    }

    #[test]
    fn omitted_orbit_elements_keep_only_documented_defaults() {
        let (stage, path) = view(
            r#"#usda 1.0
def Xform "World"
{
    def Xform "Body"
    {
        double lunco:orbit:semiMajorAxisM = 7000000.0
    }
}
"#,
        );
        let orbit = read_kepler_orbit(&stage.view(), &path)
            .expect("valid orbit")
            .expect("semi-major axis opts in");
        assert_eq!(orbit.body, DEFAULT_ANCHOR_BODY);
        assert_eq!(orbit.elements.semi_major_axis_m, 7000000.0);
        assert_eq!(orbit.elements.eccentricity, 0.0);
        assert_eq!(orbit.elements.epoch_jd, lunco_time::J2000_JD);
    }

    #[test]
    fn authored_usd_extent_is_used_for_occluder_geometry() {
        let (stage, path) = view(
            r#"#usda 1.0
def Xform "World"
{
    def Cube "Body"
    {
        float3[] extent = [(-2, -3, -4), (2, 3, 4)]
    }
}
"#,
        );
        let occluder = read_occluder_box(&stage.view(), &path).expect("valid extent");
        assert_eq!(occluder.center, bevy::math::DVec3::ZERO);
        assert_eq!(occluder.half_extents, bevy::math::DVec3::new(2.0, 3.0, 4.0));
    }

    #[test]
    fn malformed_usd_extent_is_not_replaced_with_a_unit_cube() {
        let (stage, path) = view(
            r#"#usda 1.0
def Xform "World"
{
    def Cube "Body"
    {
        float3[] extent = [(-2, -3, -4)]
    }
}
"#,
        );
        assert!(read_occluder_box(&stage.view(), &path).is_err());
    }

    #[test]
    fn omitted_cube_extent_uses_the_authored_standard_size() {
        let (stage, path) = view(
            r#"#usda 1.0
def Xform "World"
{
    def Cube "Body"
    {
        double size = 1.0
    }
}
"#,
        );
        let occluder = read_occluder_box(&stage.view(), &path).expect("valid cube size");
        assert_eq!(occluder.center, bevy::math::DVec3::ZERO);
        assert_eq!(occluder.half_extents, bevy::math::DVec3::splat(0.5));
    }

    #[test]
    fn omitted_extent_on_non_cube_is_rejected() {
        let (stage, path) = view(
            r#"#usda 1.0
def Xform "World"
{
    def Xform "Body" {}
}
"#,
        );
        assert!(read_occluder_box(&stage.view(), &path).is_err());
    }
}
