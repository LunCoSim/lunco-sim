// Readings that a device prints as text lines, written to a typed feed boundary.
//
// `WatchSerialLines` hands over what the device printed; these functions turn it
// into the live inputs of a feed model such as `LunCo.Sensors.SoilProbe.ProbeFeed`.
// They only carry frames: calibration, order and stale detection stay in the
// model, which applies the same rules to its simulated source. A consumer reads
// the boundary's outputs, so switching `simulated` changes nothing for it.
//
// A source is a map the Twin declares:
//   prefix  serial port, as in WatchSerialLines; it must match one port
//   baud    line speed; `parity` is optional
//   target  path of the prim that carries the boundary
//   mode    `feed_mode` of the live frames, such as 2 for a bench device

/// Start reading a source. Returns the command result.
fn watch(source) {
    let request = #{ prefix: source.prefix, baud: source.baud };
    if source.contains("parity") { request.parity = source.parity; }
    cmd("WatchSerialLines", request)
}

/// Stop reading a source. Returns the command result.
fn unwatch(source) {
    cmd("UnwatchSerialLines", #{ prefix: source.prefix })
}

/// The number a line holds, or `()` when it is anything else.
fn number(text) {
    let value = ();
    try { value = text.parse_float(); } catch { return (); }
    if value.is_nan || value.is_infinite { return (); }
    value
}

/// The port writes for one port of a `serial.lines` event. Several lines in one
/// event count as frames, and the last one is the reading.
fn frame_writes(source, port) {
    let writes = [["line_id", port.connection.to_float()], ["line_frames", port.count.to_float()]];
    if port.lines.len() == 0 { return writes; }
    let line = port.lines[port.lines.len() - 1];
    let value = if line.error == "" { number(line.text) } else { () };
    writes += [["frame_counts", if value == () { 0.0 } else { value }],
        ["frame_readable", if value == () { 0.0 } else { 1.0 }],
        ["frame_time_s", line.time_s], ["feed_mode", source.mode.to_float()]];
    writes
}

/// Write the data of a `serial.lines` event to the boundary of `source`.
/// Returns `#{ ok, error }`; an event of another source is ignored. A device
/// that is absent writes nothing, and the model reports it as stale.
fn apply(source, data) {
    if data.prefix != source.prefix || data.ports.len() == 0 { return #{ ok: true, error: "" }; }
    if data.ports.len() > 1 {
        return #{ ok: false, error: source.prefix + " matches " + data.ports.len()
            + " serial ports; name the one of this source" };
    }
    let port = data.ports[0];
    if port.error != "" { return #{ ok: false, error: port.error }; }
    let target = find_path(source.target);
    if target <= 0 { return #{ ok: false, error: source.target + " is not in the scene" }; }
    let result = cmd("SetPorts", #{ target: target, writes: frame_writes(source, port) });
    #{ ok: result.ok == true, error: if result.ok == true { "" } else { result.to_string() } }
}
