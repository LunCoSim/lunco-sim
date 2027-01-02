within LunCo.Electrical;
model ComputeLoad
  "Servers on a regulated input: draw follows the work done, and work slows as they heat up"
  extends LunCo.Icons.ElectricalControl;
  extends RegulatedLoad;
  // Defaults are illustrative, not data-sheet values. Work is taken as
  // proportional to the draw above idle.
  parameter Real standby_power_w(unit="W") = 100.0 "Asleep: supervision and memory only";
  parameter Real idle_power_w(unit="W") = 3000.0 "Awake with no work";
  parameter Real full_power_w(unit="W") = 10000.0 "Awake at full throughput";
  parameter Real throttle_start_k(unit="K") = 323.15 "Coldplate temperature where work starts to slow";
  parameter Real throttle_stop_k(unit="K") = 343.15 "Coldplate temperature where work stops";
  input Real demand "Requested share of full throughput, 0..1; zero puts the servers to sleep";
  input Real temperature_k(unit="K") "Coldplate temperature from the thermal network";
  output Real thermal_limit "Share of full throughput the temperature allows, 0..1";
  output Real throughput "Share of full throughput delivered, 0..1";
  output Real heat_w(unit="W") "Electrical input, all of it released as heat";
equation
  assert(standby_power_w >= 0.0 and idle_power_w >= standby_power_w and full_power_w >= idle_power_w,
    "ComputeLoad requires 0 <= standby_power_w <= idle_power_w <= full_power_w");
  assert(throttle_start_k > 0.0 and throttle_stop_k > throttle_start_k,
    "ComputeLoad requires 0 < throttle_start_k < throttle_stop_k");
  // A level check at every evaluated point. Its crossing is not a physical
  // event, so it is not monitored as a zero crossing.
  assert(noEvent(demand >= 0.0 and demand <= 1.0), "ComputeLoad demand must be in [0,1]");
  thermal_limit = if throttle_stop_k > throttle_start_k
    then max(0.0, min(1.0, (throttle_stop_k - temperature_k)/(throttle_stop_k - throttle_start_k)))
    else 0.0;
  throughput = powered*min(demand, thermal_limit);
  requested_power_w = if demand > 0.0
    then idle_power_w + (full_power_w - idle_power_w)*min(demand, thermal_limit)
    else standby_power_w;
  heat_w = power_draw_w;
end ComputeLoad;
