within LunCo.Electrical.Examples;
model PolarEdgeDataCenter
  "A 10 kW data center at a lunar pole, carried through a long eclipse by its battery"
  // Every rating here is an illustrative assumption, not a design value.
  model SurvivalHeater
    "Thermostat heater that disconnects at low voltage, as an empty battery cannot hold its power"
    extends LunCo.Icons.Heater;
    extends LunCo.Electrical.RegulatedLoad;
    parameter Real set_k(unit="K") = 268.15 "Centre of the 1 K thermostat band";
    parameter Real rated_power_w(unit="W") = 2000.0;
    LunCo.Thermal.HeatPort port "Receives all the electrical input as heat";
  equation
    requested_power_w = rated_power_w*max(0.0, min(1.0, 0.5 + set_k - port.T));
    port.Q = -power_draw_w;
  end SurvivalHeater;

  parameter Real bus_voltage_v(unit="V") = 120.0;
  parameter Real battery_kwh(unit="kW.h") = 200.0 "Storage, full at the start";
  parameter Real array_kw(unit="kW") = 16.0 "Sun-tracking array in full sunlight";
  parameter Real radiator_area_m2(unit="m2") = 24.0 "Emitting area, both faces counted";
  parameter Real full_kw(unit="kW") = 10.0 "Servers at full throughput";
  parameter Real idle_kw(unit="kW") = 3.0 "Servers awake with no work";
  parameter Real standby_kw(unit="kW") = 0.1 "Servers asleep";
  parameter Real throttle_start_k(unit="K") = 323.15;
  parameter Real throttle_stop_k(unit="K") = 343.15;
  input Real eclipse_demand = 0.0 "Share of full throughput asked for in the dark, 0..1";
  parameter Real reserve_soc = 0.45 "Servers sleep below this charge, which is kept for heating";
  parameter Real resume_soc = 0.55 "Servers wake above this charge";
  parameter Real eclipse_start_h(unit="h") = 24.0;
  parameter Real eclipse_hours(unit="h") = 100.0 "Longest infrequent eclipse NASA quotes for a south-pole habitat";
  parameter Real sun_elevation_deg(unit="deg") = 1.5 "Sun above the horizon at the pole";
  parameter Real loop_conductance_w_per_k(unit="W/K") = 1000.0 "Coolant loop to the radiator, fully open";
  parameter Real loop_closed_share = 0.005 "Heat still leaking through the closed loop, share of the open conductance";
  parameter Real loop_close_k(unit="K") = 278.15 "Loop closed at and below this server temperature";
  parameter Real loop_open_k(unit="K") = 293.15 "Loop fully open at and above this server temperature";
  parameter Real heater_w(unit="W") = 2000.0;
  parameter Real heater_set_k(unit="K") = 268.15 "Survival temperature held by the heater";
  // Every store of charge and heat is divided by this factor, so all of the model runs
  // faster by it while powers, temperatures and charge fractions keep their values.
  parameter Real speedup = 1.0 "Modelled seconds per second of simulation; above 1 to watch the week live";

  LunCo.Electrical.Battery battery(voltage_nom=bus_voltage_v, capacity=battery_kwh*1000.0/bus_voltage_v/speedup,
    R_internal=0.005, soc_init=1.0, soc_empty_threshold=0.01);
  LunCo.Electrical.SolarPanel array(area=array_kw*1000.0/(0.30*solar_constant), efficiency=0.30, v_mp=0.8*bus_voltage_v,
    irradiance=solar_constant, sun_visibility=sun,
    target_mount_x=0.0, target_mount_y=0.0, target_mount_z=1.0,
    panel_normal_x=0.0, panel_normal_y=0.0, panel_normal_z=1.0);
  LunCo.Electrical.ComputeLoad servers(voltage_off_v=0.85*bus_voltage_v, voltage_on_v=0.92*bus_voltage_v,
    standby_power_w=standby_kw*1000.0, idle_power_w=idle_kw*1000.0, full_power_w=full_kw*1000.0,
    throttle_start_k=throttle_start_k, throttle_stop_k=throttle_stop_k,
    demand=demand, temperature_k=rack.temp_k);
  LunCo.Thermal.HeatLoad server_heat(heat_w=servers.heat_w);
  LunCo.Thermal.ThermalMass rack(c_th=5.0e5/speedup, T_init=300.0) "Servers, coldplates and coolant";
  LunCo.Thermal.ThermalConductor coolant_loop(G=loop_conductance_w_per_k, conductance_scale=loop_opening);
  LunCo.Thermal.ThermalMass panel(c_th=2250.0*radiator_area_m2/speedup, T_init=290.0) "Radiator panel, 5 kg/m2 of two-sided panel";
  LunCo.Thermal.Radiator radiator(area=radiator_area_m2, emissivity=0.85, sink_temperature_k=surroundings.sink_temperature_k);
  LunCo.Thermal.LunarRadiativeSink surroundings(sun_elevation_sine=sin(sun_elevation_deg*pi/180.0), sun_visibility=sun);
  SurvivalHeater heater(voltage_off_v=0.85*bus_voltage_v, voltage_on_v=0.92*bus_voltage_v,
    set_k=heater_set_k, rated_power_w=heater_w);

  output Real modelled_h(unit="h") "Modelled time since the start";
  output Real sun "1 in sunlight, 0 in eclipse";
  output Real dark = 1.0 - sun "1 in eclipse, 0 in sunlight";
  output Real demand "Throughput asked of the servers, 0..1";
  output Real loop_opening "Coolant loop opening, share of the open conductance";
  output Real throughput = servers.throughput "Throughput delivered, 0..1";
  output Real charge = battery.soc_out "Battery state of charge, 0..1";
  output Real server_k(unit="K") = rack.temp_k;
  output Real radiator_k(unit="K") = panel.temp_k;
  output Real server_kw(unit="kW") = servers.power_draw_w/1000.0;
  output Real heater_kw(unit="kW") = heater.power_draw_w/1000.0;
  output Real rejected_kw(unit="kW") = radiator.heat_rejection_w/1000.0;
  output Real work_h(unit="h", start=0.0, fixed=true) "Work done, in hours at full throughput";
  output Real eclipse_work_h(unit="h", start=0.0, fixed=true) "Work done in the dark, in hours at full throughput";
  output Real unpowered_h(unit="h", start=0.0, fixed=true) "Hours with the servers cut off from the bus";
  output Real energy_error_kwh(unit="kW.h") "Solar energy less loads, losses and charge gained; zero when none is lost";
  output Real heat_error_kwh(unit="kW.h") "Heat put in less heat radiated and stored; zero when none is lost";
protected
  constant Real pi = 3.141592653589793;
  constant Real solar_constant(unit="W/m2") = 1361.0;
  constant Real joules_per_kwh = 3.6e6;
  Boolean awake(start=true, fixed=true) "Servers may work; the gap between the two charges stops them cycling";
  Real net_energy_kwh(unit="kW.h", start=0.0, fixed=true);
  Real net_heat_kwh(unit="kW.h", start=0.0, fixed=true);
equation
  assert(battery_kwh > 0.0 and array_kw > 0.0 and radiator_area_m2 > 0.0 and heater_w > 0.0,
    "PolarEdgeDataCenter requires positive battery, array, radiator and heater sizes");
  assert(reserve_soc > 0.0 and resume_soc > reserve_soc and resume_soc < 1.0,
    "PolarEdgeDataCenter requires 0 < reserve_soc < resume_soc < 1");
  assert(loop_open_k > loop_close_k and loop_closed_share >= 0.0 and loop_closed_share <= 1.0,
    "PolarEdgeDataCenter requires loop_close_k < loop_open_k and loop_closed_share in [0,1]");
  assert(speedup > 0.0, "PolarEdgeDataCenter requires a positive speedup");
  modelled_h = time*speedup/3600.0;
  sun = if time >= eclipse_start_h*3600.0/speedup and time < (eclipse_start_h + eclipse_hours)*3600.0/speedup then 0.0 else 1.0;
  when {initial(), battery.soc <= reserve_soc, battery.soc >= resume_soc} then
    awake = battery.soc >= resume_soc;
  end when;
  demand = if awake then (if sun > 0.5 then 1.0 else eclipse_demand) else 0.0;
  loop_opening = loop_closed_share + (1.0 - loop_closed_share)
    *max(0.0, min(1.0, (rack.temp_k - loop_close_k)/(loop_open_k - loop_close_k)));

  connect(array.p, battery.p);
  connect(servers.p, battery.p);
  connect(heater.p, battery.p);
  connect(server_heat.port, rack.port);
  connect(heater.port, rack.port);
  connect(rack.port, coolant_loop.port_a);
  connect(coolant_loop.port_b, panel.port);
  connect(panel.port, radiator.port);

  der(work_h) = speedup*throughput/3600.0;
  der(eclipse_work_h) = speedup*throughput*(1.0 - sun)/3600.0;
  der(unpowered_h) = speedup*(1.0 - servers.powered)/3600.0;
  der(net_energy_kwh) = speedup*(array.power_out - servers.power_draw_w - heater.power_draw_w - battery.heat_w)/joules_per_kwh;
  der(net_heat_kwh) = speedup*(server_heat.heat_in_w + heater.power_draw_w - radiator.heat_rejection_w)/joules_per_kwh;
  energy_error_kwh = net_energy_kwh - (speedup*battery.stored_energy_j/joules_per_kwh - battery_kwh);
  heat_error_kwh = net_heat_kwh - speedup*(rack.c_th*(rack.temp_k - rack.T_init) + panel.c_th*(panel.temp_k - panel.T_init))/joules_per_kwh;
  annotation(experiment(StartTime=0, StopTime=604800, Interval=1800, Tolerance=1e-8),
    Documentation(info="<html>
<p>One day of sunlight, a 100-hour eclipse and two days of recovery. In sunlight the
servers run at full throughput. In the dark they run at <code>eclipse_demand</code> until the
charge falls to <code>reserve_soc</code>, then sleep while the heater holds them at
<code>heater_set_k</code> on the charge that is left. They wake at <code>resume_soc</code>.</p>
<p>Sweep <code>battery_kwh</code> and <code>eclipse_demand</code> for the work that survives the
eclipse, and <code>radiator_area_m2</code> for throttling in sunlight against heat lost in the
dark.</p>
<p>Not modelled: heat from the battery and power electronics, sunlight and dust on the
radiator, the penumbra, ageing, damage from freezing, and radiation upsets. Servers that froze
wake again when power returns. Charge a full battery cannot take is
dissipated outside the thermal network.</p>
</html>"));
end PolarEdgeDataCenter;
