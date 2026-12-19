model LunarNight
  "Parked skid rover in darkness, initialized from the thermal_with_battery scene"
  parameter Real initial_soc(unit="1");
  parameter Real initial_k(unit="K");
  parameter Real stop_x(unit="m");
  parameter Real stop_z(unit="m");
  parameter Boolean sheltered = abs(stop_x) <= 2 and stop_z <= -1 and stop_z >= -9
    "Planning assumption: a powered shelter occupies this part of the test pad";

  LunCo.Electrical.Battery battery(capacity=5, voltage_nom=28, R_internal=0.01,
    ocv_span_fraction=0.25, soc_init=initial_soc);
  LunCo.Electrical.EquipmentLoad standby(operating_power_w=0.14);
  LunCo.Thermal.ThermalMass pack(c_th=45000, T_init=initial_k);
  LunCo.Thermal.HeatLoad loss(heat_w=battery.heat_w);
  LunCo.Thermal.LunarRadiativeSink outside(sun_elevation_sine=-1, sun_visibility=0);
  LunCo.Thermal.Radiator box(area=0.2, emissivity=0.85,
    sink_temperature_k=if sheltered then 273.15 else outside.sink_temperature_k);

  output Real in_bay = if sheltered then 1 else 0;
  output Real soc = battery.soc_out;
  output Real temperature_k(unit="K") = pack.temp_k;
  output Real within_limits = if standby.powered > 0 and soc >= 0.2
    and temperature_k >= 253.15 and temperature_k <= 323.15 then 1 else 0;
equation
  connect(battery.p, standby.p);
  connect(loss.port, pack.port);
  connect(pack.port, box.port);
end LunarNight;
