// GeoJSON (RFC 7946) for Twin scripts: field boundaries, routes, landing
// ellipses, survey points.
//
// `features(text)` reads and validates a document; `to_site(geometry)` turns a
// geometry's [lon, lat] positions into site-frame [x, y, z] points through the
// engine's own conversion (`site_positions`), one world read per call;
// `area_m2` and `length_m` measure the result. GeoJSON positions are WGS84
// [longitude, latitude, height?] by definition, so `to_site` refuses a scene
// whose site is not on Earth.
//
//   import "lunco://scripting/lib/geojson.rhai" as geojson;
//   let id = twin_read("data/field.geojson");
//   // ... when twin_read_result(id) is ok:
//   for feature in geojson::features(reply.text) {
//       let field = geojson::to_site(feature.geometry);
//       print(feature.properties.name + ": " + geojson::area_m2(field) + " m²");
//   }

/// The features of a GeoJSON document (its text): a FeatureCollection, one
/// Feature, or a bare geometry. Each is `#{ id, properties, geometry }`, the
/// geometry `#{ type, coordinates }` as written. Throws on the first problem,
/// naming the feature and position: wrong types, too few positions, an open
/// polygon ring, a position out of range (including [lat, lon] written in the
/// wrong order), or a `crs` other than WGS84 longitude/latitude.
fn features(text) {
    let document = parse_json(text);
    if type_of(document) != "map" { throw "GeoJSON must be an object"; }
    if "crs" in document && !crs_is_wgs84(document.crs) {
        throw "GeoJSON coordinates must be WGS84 longitude/latitude (RFC 7946); `crs` names another";
    }
    let found = [];
    if document.type == "FeatureCollection" {
        if type_of(document.features) != "array" { throw "a FeatureCollection needs a `features` array"; }
        let index = 0;
        for feature in document.features {
            found.push(feature_of(feature, "feature " + index));
            index += 1;
        }
    } else if document.type == "Feature" {
        found.push(feature_of(document, "the feature"));
    } else {
        check_geometry(document, "the geometry");
        found.push(#{ id: (), properties: #{}, geometry: document });
    }
    found
}

/// A geometry with every [lon, lat, height?] position replaced by a
/// site-frame [x, y, z] (height 0 when omitted), same nesting:
/// `#{ type, points }`. Throws when the site is not on Earth.
fn to_site(geometry) {
    let frame = site_frame();
    if frame == () { throw "the scene has no site frame to place GeoJSON in"; }
    if frame.body_id != 399 {
        throw "GeoJSON positions are on Earth (WGS84); this site is on " + frame.body;
    }
    #{ type: geometry.type, points: site_nested(geometry.coordinates, depth_of(geometry.type)) }
}

/// Ground area of a site-frame Polygon or MultiPolygon from `to_site`, in
/// square metres, measured in the horizontal (East, North) plane: each outer
/// ring minus its holes.
fn area_m2(site) {
    if site.type == "Polygon" { return polygon_area(site.points); }
    if site.type == "MultiPolygon" {
        let total = 0.0;
        for polygon in site.points { total += polygon_area(polygon); }
        return total;
    }
    throw "area_m2 needs a Polygon or MultiPolygon, not " + site.type;
}

/// Horizontal length of a site-frame LineString or MultiLineString from
/// `to_site`, or the perimeter of a Polygon's outer ring, in metres.
fn length_m(site) {
    if site.type == "LineString" { return path_length(site.points); }
    if site.type == "MultiLineString" {
        let total = 0.0;
        for line in site.points { total += path_length(line); }
        return total;
    }
    if site.type == "Polygon" { return path_length(site.points[0]); }
    throw "length_m needs a line or a Polygon, not " + site.type;
}

/// Every position of a geometry as `[lat, lon]`, the order `RasterLayer`
/// and `site_positions` take, flattened.
fn lat_lon_points(geometry) {
    positions_of(geometry.coordinates, depth_of(geometry.type)).map(|p| [p[1], p[0]])
}

// --- validation -----------------------------------------------------------

fn crs_is_wgs84(crs) {
    if type_of(crs) != "map" || type_of(crs.properties) != "map" { return false; }
    let name = crs.properties.name;
    name == "urn:ogc:def:crs:OGC:1.3:CRS84" || name == "urn:ogc:def:crs:OGC::CRS84" || name == "EPSG:4326"
}

fn feature_of(feature, label) {
    if type_of(feature) != "map" || feature.type != "Feature" { throw label + " is not a Feature"; }
    if !("geometry" in feature) || feature.geometry == () { throw label + " has no geometry"; }
    check_geometry(feature.geometry, label);
    let properties = if "properties" in feature && type_of(feature.properties) == "map" { feature.properties } else { #{} };
    let id = if "id" in feature { feature.id } else { () };
    #{ id: id, properties: properties, geometry: feature.geometry }
}

/// How deeply positions nest in a geometry type's coordinates.
fn depth_of(kind) {
    switch kind {
        "Point" => 0,
        "MultiPoint" | "LineString" => 1,
        "MultiLineString" | "Polygon" => 2,
        "MultiPolygon" => 3,
        _ => throw "geometry type `" + kind + "` is not supported (use Point, MultiPoint, LineString, MultiLineString, Polygon or MultiPolygon)"
    }
}

fn check_geometry(geometry, label) {
    if type_of(geometry) != "map" || type_of(geometry.type) != "string" { throw label + ": the geometry needs a `type`"; }
    let kind = geometry.type;
    let depth = depth_of(kind);
    let c = geometry.coordinates;
    if kind == "Point" { check_position(c, label); return; }
    if type_of(c) != "array" { throw label + ": " + kind + " coordinates must be an array"; }
    if kind == "MultiPoint" { for p in c { check_position(p, label); } return; }
    if kind == "LineString" { check_line(c, label); return; }
    if kind == "MultiLineString" { for line in c { check_line(line, label); } return; }
    if kind == "Polygon" { check_polygon(c, label); return; }
    for polygon in c { check_polygon(polygon, label); }
}

fn check_line(line, label) {
    if type_of(line) != "array" || line.len() < 2 { throw label + ": a line needs at least 2 positions"; }
    for p in line { check_position(p, label); }
}

fn check_polygon(rings, label) {
    if type_of(rings) != "array" || rings.is_empty() { throw label + ": a Polygon needs at least one ring"; }
    let index = 0;
    for ring in rings {
        let name = if index == 0 { "the outer ring" } else { "hole " + index };
        if type_of(ring) != "array" || ring.len() < 4 {
            throw label + ": " + name + " needs at least 4 positions (a closed triangle)";
        }
        for p in ring { check_position(p, label); }
        let first = ring[0];
        let last = ring[ring.len() - 1];
        if first[0] != last[0] || first[1] != last[1] {
            throw label + ": " + name + " is not closed (its last position must repeat the first)";
        }
        index += 1;
    }
}

fn is_number(value) { let t = type_of(value); t == "f64" || t == "i64" }

fn check_position(p, label) {
    if type_of(p) != "array" || p.len() < 2 || p.len() > 3 || !p.all(|v| is_number(v)) {
        throw label + ": a position is [longitude, latitude] or [longitude, latitude, height] numbers, not " + p;
    }
    let lon = p[0];
    let lat = p[1];
    if lat < -90 || lat > 90 {
        if lon >= -90 && lon <= 90 {
            throw label + ": position " + p + " has latitude " + lat + "; GeoJSON is [longitude, latitude], these look swapped";
        }
        throw label + ": position " + p + " has latitude " + lat + ", outside ±90";
    }
    if lon < -180 || lon > 180 { throw label + ": position " + p + " has longitude " + lon + ", outside ±180"; }
}

// --- site conversion and measures ---------------------------------------

/// Every position under `c`, flattened. Rhai passes arrays by value, so the
/// list is returned rather than filled in.
fn positions_of(c, depth) {
    if depth == 0 { return [c]; }
    let all = [];
    for child in c { all += positions_of(child, depth - 1); }
    all
}

/// Convert nested [lon, lat, h?] positions in one `site_positions` call per
/// innermost list.
fn site_nested(c, depth) {
    if depth == 0 { return site_positions([to_lat_lon(c)])[0]; }
    if depth == 1 { return site_positions(c.map(|p| to_lat_lon(p))); }
    c.map(|child| site_nested(child, depth - 1))
}

fn to_lat_lon(p) {
    if p.len() == 3 { [p[1], p[0], p[2]] } else { [p[1], p[0]] }
}

/// Shoelace area of a closed site-frame ring in the (East, North) = (x, -z)
/// plane, unsigned.
fn ring_area(ring) {
    let twice = 0.0;
    for i in 0..ring.len() - 1 {
        let a = ring[i];
        let b = ring[i + 1];
        twice += a[0] * (-b[2]) - b[0] * (-a[2]);
    }
    (twice / 2.0).abs()
}

fn polygon_area(rings) {
    let area = ring_area(rings[0]);
    for i in 1..rings.len() { area -= ring_area(rings[i]); }
    area
}

fn path_length(points) {
    let total = 0.0;
    for i in 0..points.len() - 1 {
        let dx = points[i + 1][0] - points[i][0];
        let dz = points[i + 1][2] - points[i][2];
        total += (dx * dx + dz * dz).sqrt();
    }
    total
}
