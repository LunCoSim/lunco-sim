// UCUM-compatible unit vocabulary for authored policy.
//
// Rust receives only resolved EngineeringUnit values. This library is the
// replaceable vocabulary/catalog edge: a Twin may import it, extend it with
// project units, or replace it with definitions resolved from its SysML
// library. No relation policy belongs here.

fn _dimension(l, m, t, i, temperature, amount, luminous) {
    [l, m, t, i, temperature, amount, luminous]
}

fn _unit(symbol, dimensions, scale, offset, exact) {
    engineering_unit_with_exactness(symbol, dimensions, scale, offset, exact)
}

// One vocabulary table: [symbol, dimension, scale, offset, exact, angle power].
// Lookup and enumeration both read it, so a unit added here is resolvable and
// offered as a plot alternative in the same edit.
fn _catalog() {
    let length = _dimension(1, 0, 0, 0, 0, 0, 0);
    let mass = _dimension(0, 1, 0, 0, 0, 0, 0);
    let time = _dimension(0, 0, 1, 0, 0, 0, 0);
    let temperature = _dimension(0, 0, 0, 0, 1, 0, 0);
    let none = _dimension(0, 0, 0, 0, 0, 0, 0);
    let pressure = _dimension(-1, 1, -2, 0, 0, 0, 0);
    let energy = _dimension(2, 1, -2, 0, 0, 0, 0);
    let power = _dimension(2, 1, -3, 0, 0, 0, 0);
    [
        ["1", none, 1.0, 0.0, true, 0],
        ["%", none, 0.01, 0.0, true, 0],
        ["m", length, 1.0, 0.0, true, 0],
        ["cm", length, 0.01, 0.0, true, 0],
        ["mm", length, 0.001, 0.0, true, 0],
        ["km", length, 1000.0, 0.0, true, 0],
        ["s", time, 1.0, 0.0, true, 0],
        ["ms", time, 0.001, 0.0, true, 0],
        ["kg", mass, 1.0, 0.0, true, 0],
        ["g", mass, 0.001, 0.0, true, 0],
        ["K", temperature, 1.0, 0.0, true, 0],
        ["Cel", temperature, 1.0, 273.15, true, 0],
        ["A", _dimension(0, 0, 0, 1, 0, 0, 0), 1.0, 0.0, true, 0],
        ["mol", _dimension(0, 0, 0, 0, 0, 1, 0), 1.0, 0.0, true, 0],
        ["cd", _dimension(0, 0, 0, 0, 0, 0, 1), 1.0, 0.0, true, 0],
        ["N", _dimension(1, 1, -2, 0, 0, 0, 0), 1.0, 0.0, true, 0],
        ["Pa", pressure, 1.0, 0.0, true, 0],
        ["kPa", pressure, 1000.0, 0.0, true, 0],
        ["J", energy, 1.0, 0.0, true, 0],
        ["kJ", energy, 1000.0, 0.0, true, 0],
        ["MJ", energy, 1.0e6, 0.0, true, 0],
        ["W.h", energy, 3600.0, 0.0, true, 0],
        ["kW.h", energy, 3.6e6, 0.0, true, 0],
        ["W", power, 1.0, 0.0, true, 0],
        ["kW", power, 1000.0, 0.0, true, 0],
        ["MW", power, 1.0e6, 0.0, true, 0],
        ["V", _dimension(2, 1, -3, -1, 0, 0, 0), 1.0, 0.0, true, 0],
        ["Hz", _dimension(0, 0, -1, 0, 0, 0, 0), 1.0, 0.0, true, 0],
        ["rad", none, 1.0, 0.0, true, 1],
        ["deg", none, 0.017453292519943295, 0.0, false, 1],
    ]
}

fn ucum_unit(symbol) {
    let name = if symbol == "degC" || symbol == "°C" { "Cel" } else { symbol };
    for entry in _catalog() {
        if entry[0] != name { continue; }
        let unit = _unit(entry[0], entry[1], entry[2], entry[3], entry[4]);
        return if entry[5] == 0 { unit } else { unit.with_angle_power(entry[5]) };
    }
    ()
}

/// Catalog symbols that measure the same quantity as `symbol`, in catalog
/// order. Empty when `symbol` is not in the catalog.
fn compatible_units(symbol) {
    let from = ucum_unit(symbol);
    if from == () { return []; }
    let symbols = [];
    for entry in _catalog() {
        if engineering_convert_or_none(1.0, from, ucum_unit(entry[0])) != () { symbols.push(entry[0]); }
    }
    symbols
}

/// Presentation units for a value stored in `unit`: each entry converts a
/// stored value `v` to `v * scale + offset` in `symbol`. The producer's
/// `display_unit` comes first, followed by the other compatible units. A unit
/// outside the catalog has no alternatives; an unconvertible display unit is
/// an authoring error.
fn plot_units(unit, display_unit) {
    if ucum_unit(unit) == () { return []; }
    let first = if display_unit == () { unit } else { display_unit };
    if convert_ucum(0.0, unit, first) == () {
        throw "display unit " + first + " cannot present values stored in " + unit;
    }
    let ordered = [first];
    for symbol in compatible_units(unit) {
        if symbol != first { ordered.push(symbol); }
    }
    let units = [];
    for symbol in ordered {
        let offset = convert_ucum(0.0, unit, symbol);
        units.push(#{ symbol: symbol, scale: convert_ucum(1.0, unit, symbol) - offset, offset: offset });
    }
    units
}

fn quantity_from_ucum(value, symbol) {
    let unit = ucum_unit(symbol);
    if unit == () { return (); }
    quantity(value, unit)
}

fn convert_ucum(value, from, to) {
    let from_unit = ucum_unit(from);
    let to_unit = ucum_unit(to);
    if from_unit == () || to_unit == () { return (); }
    engineering_convert_or_none(value, from_unit, to_unit)
}

fn linear_scale(symbol) {
    let unit = ucum_unit(symbol);
    if unit == () { return (); }
    engineering_unit_scale(unit)
}
