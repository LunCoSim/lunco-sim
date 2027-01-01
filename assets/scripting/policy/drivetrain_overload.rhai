// Pause a vehicle whose gearbox torque exceeds its rating.
//
// The gearbox model owns detection and publishes `overload_ratio`. The vehicle
// exposes it as `gear_overload_<wheel>` and a LunCoEvent reports its crossing.
// This program belongs to a Scope below the vehicle body, so the vehicle keeps
// its own supervisor program.
fn simulation_dependencies(me, ctx) {
    let vehicle = parent(me);
    #{modelica_entities: [vehicle], entity_reads: [me, vehicle], entity_writes: [vehicle],
      query_reads: ["ListPorts"], required_inputs: []}
}

// Another vehicle's overload is not declared here and would stop this program.
fn on_start(me, ctx) { this.paused = false; subscribe_from("drivetrain_overload", parent(me)); }

fn on_event(me, evt, ctx) {
    let vehicle = parent(me);
    if this.paused || evt.name != "drivetrain_overload" || evt.source != vehicle { return; }
    let gears = "";
    for port in query("ListPorts", #{api_id: vehicle}).ports {
        if port.name.starts_with("gear_overload_") && port.value != () && port.value > 0.0 {
            gears += (if gears == "" { "" } else { ", " }) + port.name + "=" + port.value;
        }
    }
    let result = cmd("PauseSimulationObject", #{target: vehicle,
        condition: "drivetrain:gear-torque-over-rating",
        detail: "Gearbox output torque reached " + evt.value + " times its rating at tick "
          + evt.sim_tick + " (" + gears + "). The drivetrain model is not valid beyond the rating."});
    if result == () || result.ok != true { throw "Drivetrain overload pause rejected: " + result; }
    this.paused = true;
}
