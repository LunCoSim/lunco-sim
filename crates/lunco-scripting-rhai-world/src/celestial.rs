//! Celestial data and geodesy for scripts.
//!
//! The math is Rust's (`lunco-celestial`); scripts call it. Points are
//! `#{ lat, lon, height }` maps or `[lat, lon]` / `[lat, lon, height]` arrays,
//! in degrees and metres; height defaults to 0. Site positions are `[x, y, z]`
//! in the scene's site frame (East = +X, Up = +Y, North = −Z).
//!
//! The batch forms (`site_positions`, `site_geolocations`) read the site frame
//! once and convert every point without touching the world again, so a
//! polygon or a raster grid costs one world access.
use bevy::math::DVec3;
use lunco_celestial::SiteFrame;
use lunco_celestial::{BodyDescriptor, Geodetic};
use lunco_scripting_bridge_spatial as spatial_bridge;
use rhai::{Array, Dynamic, Engine, EvalAltResult, Map};

fn fail(message: String) -> Box<EvalAltResult> {
    message.into()
}

fn number(value: &Dynamic) -> Option<f64> {
    value
        .as_float()
        .ok()
        .or_else(|| value.as_int().ok().map(|v| v as f64))
}

/// A point in degrees and metres, from a map or an array.
fn geodetic(point: &Dynamic) -> Result<Geodetic, String> {
    let (lat, lon, height) = if let Some(map) = point.read_lock::<Map>() {
        let field = |key: &str| map.get(key).map(number);
        let lat = field("lat").flatten().ok_or("needs a numeric `lat`")?;
        let lon = field("lon").flatten().ok_or("needs a numeric `lon`")?;
        let height = match field("height") {
            None => 0.0,
            Some(height) => height.ok_or("`height` is not a number")?,
        };
        (lat, lon, height)
    } else if let Some(array) = point.read_lock::<Array>() {
        let values: Option<Vec<f64>> = array.iter().map(number).collect();
        match values.as_deref() {
            Some([lat, lon]) => (*lat, *lon, 0.0),
            Some([lat, lon, height]) => (*lat, *lon, *height),
            _ => return Err("must be [lat, lon] or [lat, lon, height] numbers".into()),
        }
    } else {
        return Err(format!(
            "must be #{{ lat, lon, height }} or [lat, lon, height], not {}",
            point.type_name()
        ));
    };
    if !(lat.is_finite() && lon.is_finite() && height.is_finite()) {
        return Err("is not finite".into());
    }
    if lat.abs() > 90.0 {
        return Err(format!("has latitude {lat}, outside ±90°"));
    }
    Ok(Geodetic::new(lat, lon, height))
}

fn geodetic_map(g: Geodetic) -> Dynamic {
    let mut map = Map::new();
    map.insert("lat".into(), Dynamic::from_float(g.lat_deg));
    map.insert("lon".into(), Dynamic::from_float(g.lon_deg));
    map.insert("height".into(), Dynamic::from_float(g.height_m));
    map.into()
}

fn vec3(v: DVec3) -> Dynamic {
    Dynamic::from_array(vec![
        Dynamic::from_float(v.x),
        Dynamic::from_float(v.y),
        Dynamic::from_float(v.z),
    ])
}

fn body_map(body: &BodyDescriptor) -> Dynamic {
    let mut map = Map::new();
    map.insert("id".into(), Dynamic::from_int(i64::from(body.ephemeris_id)));
    map.insert("name".into(), body.name.clone().into());
    map.insert("radius_m".into(), Dynamic::from_float(body.radius_m));
    map.insert("gm".into(), Dynamic::from_float(body.gm));
    map.insert(
        "soi_radius_m".into(),
        body.soi_radius_m.map_or(Dynamic::UNIT, Dynamic::from_float),
    );
    map.insert(
        "parent_id".into(),
        body.parent_id
            .map_or(Dynamic::UNIT, |id| Dynamic::from_int(i64::from(id))),
    );
    map.insert("spins".into(), body.spins().into());
    map.into()
}

fn site_frame_map(frame: &SiteFrame) -> Dynamic {
    let mut map = Map::new();
    map.insert(
        "body_id".into(),
        Dynamic::from_int(i64::from(frame.body_id)),
    );
    map.insert("body".into(), frame.body_name.clone().into());
    map.insert("radius_m".into(), Dynamic::from_float(frame.radius_m));
    map.insert("lat".into(), Dynamic::from_float(frame.anchor.lat_deg));
    map.insert("lon".into(), Dynamic::from_float(frame.anchor.lon_deg));
    map.insert("height".into(), Dynamic::from_float(frame.anchor.height_m));
    map.into()
}

fn require_frame() -> Result<SiteFrame, Box<EvalAltResult>> {
    spatial_bridge::site_frame().ok_or_else(|| {
        fail("the scene has no site frame (exactly one SiteAnchor on a known body)".into())
    })
}

fn radius(radius_m: f64) -> Result<f64, Box<EvalAltResult>> {
    if radius_m.is_finite() && radius_m > 0.0 {
        Ok(radius_m)
    } else {
        Err(fail(format!(
            "radius {radius_m} must be a positive number of metres"
        )))
    }
}

fn site_positions(points: Array) -> Result<Array, Box<EvalAltResult>> {
    let frame = require_frame()?;
    points
        .iter()
        .enumerate()
        .map(|(index, point)| {
            geodetic(point)
                .map(|g| vec3(frame.position_of(&g)))
                .map_err(|error| fail(format!("point {index} {error}")))
        })
        .collect()
}

fn site_geolocations(positions: Array) -> Result<Array, Box<EvalAltResult>> {
    let frame = require_frame()?;
    positions
        .iter()
        .enumerate()
        .map(|(index, position)| {
            lunco_scripting_rhai_core::rhai_math::to_vec3(position)
                .filter(|p| p.is_finite())
                .map(|p| geodetic_map(frame.geodetic_of(p)))
                .ok_or_else(|| fail(format!("position {index} is not a finite [x, y, z]")))
        })
        .collect()
}

pub(super) fn register(engine: &mut Engine) {
    // Body catalog.
    engine.register_fn("celestial_bodies", || -> Array {
        spatial_bridge::celestial_bodies()
            .iter()
            .map(body_map)
            .collect()
    });
    engine.register_fn("celestial_body", |id: i64| -> Dynamic {
        spatial_bridge::celestial_bodies()
            .iter()
            .find(|body| i64::from(body.ephemeris_id) == id)
            .map_or(Dynamic::UNIT, body_map)
    });
    engine.register_fn("celestial_body", |name: &str| -> Dynamic {
        spatial_bridge::celestial_bodies()
            .iter()
            .find(|body| body.name.eq_ignore_ascii_case(name))
            .map_or(Dynamic::UNIT, body_map)
    });

    // The site frame and conversions through it.
    engine.register_fn("site_frame", || -> Dynamic {
        spatial_bridge::site_frame().map_or(Dynamic::UNIT, |frame| site_frame_map(&frame))
    });
    engine.register_fn("site_geolocation", |position: Dynamic| -> Dynamic {
        let Some(position) =
            lunco_scripting_rhai_core::rhai_math::to_vec3(&position).filter(|p| p.is_finite())
        else {
            return Dynamic::UNIT;
        };
        spatial_bridge::site_frame().map_or(Dynamic::UNIT, |frame| {
            geodetic_map(frame.geodetic_of(position))
        })
    });
    engine.register_fn("site_position", |point: Dynamic| -> Dynamic {
        let Ok(point) = geodetic(&point) else {
            return Dynamic::UNIT;
        };
        spatial_bridge::site_frame().map_or(Dynamic::UNIT, |frame| vec3(frame.position_of(&point)))
    });
    engine.register_fn("site_positions", site_positions);
    engine.register_fn("site_geolocations", site_geolocations);

    // Pure geodesy on a sphere of a given radius.
    engine.register_fn(
        "geodetic_to_body_fixed",
        |point: Dynamic, radius_m: f64| -> Result<Dynamic, Box<EvalAltResult>> {
            let point = geodetic(&point).map_err(|error| fail(format!("point {error}")))?;
            Ok(vec3(lunco_celestial::geodetic_to_body_fixed(
                &point,
                radius(radius_m)?,
            )))
        },
    );
    engine.register_fn(
        "body_fixed_to_geodetic",
        |position: Dynamic, radius_m: f64| -> Result<Dynamic, Box<EvalAltResult>> {
            let position = lunco_scripting_rhai_core::rhai_math::to_vec3(&position)
                .filter(|p| p.is_finite() && *p != DVec3::ZERO)
                .ok_or_else(|| fail("position must be a finite, non-zero [x, y, z]".into()))?;
            Ok(geodetic_map(lunco_celestial::body_fixed_to_geodetic(
                position,
                radius(radius_m)?,
            )))
        },
    );
    engine.register_fn(
        "great_circle_distance",
        |a: Dynamic, b: Dynamic, radius_m: f64| -> Result<f64, Box<EvalAltResult>> {
            let a = geodetic(&a).map_err(|error| fail(format!("first point {error}")))?;
            let b = geodetic(&b).map_err(|error| fail(format!("second point {error}")))?;
            Ok(lunco_celestial::great_circle_distance_m(
                &a,
                &b,
                radius(radius_m)?,
            ))
        },
    );
    engine.register_fn("wrap_lon", |lon_deg: f64| {
        lunco_celestial::wrap_lon_deg(lon_deg)
    });
}
