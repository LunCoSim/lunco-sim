within LunCo.Propulsion.Examples;

model JetFromDenseAirToVacuum
  "One nozzle while the air around it thins from two atmospheres to vacuum"
  // Round numbers for a methane engine nozzle at sea level, not a named engine.
  parameter Real exit_radius_m = 0.65;
  parameter Real exit_mach = 3.6;
  parameter Real flow_kgs = 700.0;
  parameter Real vacuum_thrust_n = 2.5e6;
  parameter Real observation_m = 60.0;
  parameter Real pressure_scale_s = 7.0 "Time in which the air pressure falls to 1/e";
  constant Real pi = 3.141592653589793;
  Real ambient_pressure_pa = 2.0*101325.0*exp(-time/pressure_scale_s);
  Real thrust_n = vacuum_thrust_n - ambient_pressure_pa*pi*exit_radius_m^2;
  LunCo.Propulsion.PlumePhotometry plume(
    thrust_n = thrust_n,
    maximum_thrust_n = vacuum_thrust_n,
    propellant_flow_kgs = flow_kgs,
    exhaust_velocity_mps = thrust_n/flow_kgs,
    nozzle_exit_radius_m = exit_radius_m,
    nozzle_exit_mach = exit_mach,
    ambient_pressure_pa = ambient_pressure_pa,
    geometry_capacity_m = observation_m);
  parameter Real vacuum_geometry[10] = LunCo.Propulsion.computeFreeJetGeometry(
    exit_radius_m, exit_mach, 1.2, observation_m, 0.08)
    "The vacuum shape: the pressure ratio is left at its default of 0";
  output Real end_radius_m = plume.profile_radius_m_4;
  output Real pressure_ratio = ambient_pressure_pa/plume.exit_pressure_pa;
  output Real light_reach = if plume.profile_emission_w_m3_0 > 0.0
    then plume.profile_emission_w_m3_4/plume.profile_emission_w_m3_0 else 0.0
    "Light at the far end against light at the nozzle";
  output Real vacuum_difference = abs(end_radius_m - vacuum_geometry[5])/vacuum_geometry[5];
  discrete output Real first_radius_m(start = 0.0, fixed = true);
  discrete output Real first_light_reach(start = 0.0, fixed = true);
  discrete output Real last_radius_m(start = 0.0, fixed = true);
  discrete output Real largest_step(start = 0.0, fixed = true)
    "Largest change of the end radius in one tenth of a second, in exit radii";
  discrete output Real worst_residual(start = 0.0, fixed = true)
    "Largest mass, energy or thrust residual against its own scale";
equation
  when sample(0.1, 0.1) then
    first_radius_m = if pre(first_radius_m) > 0.0 then pre(first_radius_m) else end_radius_m;
    first_light_reach = if pre(first_radius_m) > 0.0 then pre(first_light_reach) else light_reach;
    assert(end_radius_m >= pre(last_radius_m) - 1.0e-9,
      "The jet must widen as the air thins");
    largest_step = if pre(last_radius_m) > 0.0
      then max(pre(largest_step), (end_radius_m - pre(last_radius_m))/exit_radius_m)
      else pre(largest_step);
    last_radius_m = end_radius_m;
    worst_residual = max(pre(worst_residual), max(plume.mass_residual_kgs/flow_kgs,
      max(plume.energy_residual_w/max(1.0, plume.jet_power_w),
        plume.thrust_residual_n/vacuum_thrust_n)));
  end when;
  annotation(experiment(StopTime = 100.0, Interval = 0.02));
end JetFromDenseAirToVacuum;
