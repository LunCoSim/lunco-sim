# lunco-hardware

Physical sensors as ports, and read-only watches of devices and web services
outside the simulation. Motors and brakes are not here: their equations are
authored in Modelica and `lunco-cosim` applies the solved torque.

- `src/lib.rs`: `LunCoHardwarePlugin` and `AngularVelocitySensor`, which writes
  an Avian body's angular velocity to a `Port`.
- `src/external.rs`: `WatchModbus`, `WatchSerialLines`, `WatchJson`, their
  `Unwatch…` commands, and `OpenWebPage`.

```rust
app.add_plugins(LunCoHardwarePlugin);
```

## External watches

| Command | Reads | Event |
|---|---|---|
| `WatchModbus` | Modbus RTU registers on every serial port whose name starts with `prefix`: holding (function 0x03), or input (0x04) with `registers = "input"` | `modbus.snapshot` |
| `WatchSerialLines` | The text lines a device prints, each once, with receive time, number and connection. Without new lines an event still reports the port twice a second | `serial.lines` |
| `WatchJson` | HTTPS JSON from a host the Twin declares | `fetch.json` |

- A port is a `/dev/` path or a `COM` name. Prefer a stable
  `/dev/serial/by-id/usb-…` link; it is found again after a replug.
- Parity is `none`, `even` or `odd`. An unknown parity or register kind, or a
  period outside 20–60000 ms, is rejected.
- A watch holds its serial port exclusively. A second reader gets an error that
  names the port in that port's snapshot entry.
- A port the user may not open reports the owning group and the `usermod -aG`
  command to join it.
- `WatchJson` and `OpenWebPage` reach only hosts declared in `twin.toml`
  `[network]` (`fetch_hosts`, `page_hosts`): exact host, https, no redirects. A
  Twin script is held to its own Twin, any other caller to the active Twin. A
  malformed entry is a `twin-network-host-invalid` finding.
- Each watch has its own thread. It ends with its `Unwatch…` command, on
  reconfiguration, or when the Twin whose script started it closes.
- The Rhai tool `assets/scripting/tools/serial_feed.rhai` writes serial lines
  to a feed model's live inputs.

A reading is a session input, like an external `SetPorts`. `admit_samples`
gives it the next fixed tick in `PendingSessionInputs`; the commit records it in
a running session capture as `external_event` and publishes the event on that
tick. Scripts decide what it means.

While the simulation is paused or no scene is loaded, readings wait, at most 16
for each watch. The readers go on: a later Modbus event carries the newest
registers, and a later line event the last 256 lines, with a gap in the line
numbers if more were printed. A waiting reading is dropped when its watch ends,
so it cannot reach a Twin opened later.

## Verify

```bash
"$LUNCOSIM_BIN" test --scene scenes/tests/hardware_watch_lifecycle.usda
"$LUNCOSIM_BIN" test --scene scenes/tests/soil_probe_feed.usda
```

The editor test `twin_network_hosts` covers the declared hosts.
