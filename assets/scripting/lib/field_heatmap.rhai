// Display policy for a small, site-aligned field. The model or sensor owns
// the values. The scenario submits the returned objects as one runtime group.

fn finite(v) {
    type_of(v) == "i64" || (type_of(v) == "f64" && v.is_finite())
}

// First cell whose centre is at or beyond this site coordinate.
fn first_cell(position, step_m) {
    let index = position.to_float() / step_m;
    // Above 2^52 even a double cannot resolve the half-cell offset.
    if !index.is_finite() || abs(index) >= 4503599627370496.0 { throw "cell size too small for site coordinates"; }
    (index - 0.5).ceiling().to_int()
}

/// Use a site-frame Polygon from geojson::to_site. Each row crosses the outer
/// ring and its holes together. Half-open spans count a shared vertex once.
fn grid(polygon, cell_m, y_m) {
    if polygon.type != "Polygon" || type_of(polygon.points) != "array" || polygon.points.is_empty() { throw "expected a site Polygon"; }
    if !finite(cell_m) || cell_m <= 0 { throw "cell size must be positive and finite"; }
    if !finite(y_m) { throw "field elevation must be finite"; }
    let step_m = cell_m.to_float();
    let rings = polygon.points;
    for ring in rings {
        if ring.len() < 4 || ring[0] != ring[-1] { throw "expected a closed site ring"; }
        for p in ring {
            if p.len() != 3 || !finite(p[0]) || !finite(p[2]) { throw "expected finite site coordinates"; }
        }
    }
    let north = rings[0][0][2];
    let south = north;
    for p in rings[0] {
        north = min(north, p[2]);
        south = max(south, p[2]);
    }

    // Bound the row sweep and the snapshot, including one marker per cell.
    let cells = #{};
    let first = first_cell(north, step_m);
    let end = first_cell(south, step_m);
    if end - first > 256 { throw "field exceeds 256 rows, increase cell size"; }
    for row in first..end {
        let z = (row.to_float() + 0.5) * step_m;
        let crossings = [];
        for ring in rings {
            for i in 1..ring.len() {
                let a = ring[i-1];
                let b = ring[i];
                if (a[2] > z) != (b[2] > z) {
                    crossings.push(a[0] + (z - a[2]) / (b[2] - a[2]) * (b[0] - a[0]));
                }
            }
        }
        crossings.sort();
        for i in range(0, crossings.len(), 2) {
            let left = first_cell(crossings[i], step_m);
            let right = first_cell(crossings[i+1], step_m);
            if cells.len() + (right - left) > 256 { throw "field exceeds 256 cells, increase cell size"; }
            for col in left..right {
                cells["x" + col + "_z" + row] = [(col.to_float() + 0.5) * step_m, y_m.to_float(), z];
            }
        }
    }
    if cells.is_empty() { throw "no cell centre in field, decrease cell size"; }
    #{cell_m: step_m, centers: cells}
}

fn tile(key, center, width, thickness, color) {
    #{key: key, translation: center, size: [width, thickness, width], color: color,
      active: true, visible: true, collider: false}
}

/// A complete snapshot keyed by grid.centers. Both sources use the same
/// three linear RGB colors. White insets identify measurements independently.
fn frame(grid, samples, label, low, high) {
    if !finite(low) || !finite(high) || low >= high { throw "expected increasing finite thresholds"; }
    if type_of(label) != "string" || label == "" { throw "expected a scale label"; }
    if type_of(samples) != "map" || samples.len() != grid.centers.len() {
        throw "expected one sample per cell";
    }
    let objects = [];
    let side = grid.cell_m;
    let thickness = side * 0.002;
    for key in grid.centers.keys() {
        let sample = samples[key];
        if type_of(sample) != "map" || !finite(sample.value) { throw "missing or invalid value at " + key; }
        if sample.source != "modeled" && sample.source != "measured" { throw "invalid source at " + key; }
        let color = if sample.value < low { [0.04, 0.12, 0.80] }
            else if sample.value < high { [0.0, 0.52, 0.35] }
            else { [1.0, 0.62, 0.02] };
        let center = grid.centers[key];
        objects.push(tile(key, center, side, thickness, color));
        if sample.source == "measured" {
            center[1] += thickness;
            objects.push(tile(key + "_measured", center, side * 0.25, thickness, [1.0, 1.0, 1.0]));
        }
    }
    let legend = label + "\nBlue < " + low + "  ·  Teal " + low + " to < " + high + "  ·  Gold ≥ " + high
        + "\nPlain = modeled  ·  White square = measured";
    #{objects: objects, legend: legend}
}
