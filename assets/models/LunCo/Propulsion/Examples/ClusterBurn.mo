within LunCo.Propulsion.Examples;

// Three engines at full throttle, below the throttle floor from 20 s, off from 40 s.
// The default engine gives 400 N at 300 s, so three burn 1200/(300*9.80665) =
// 0.40789 kg/s.
model ClusterBurn "The engine cluster through a burn, with an engine out, and with a tank that runs dry"
  Real engines = if time < 40 then 3 else 0;
  Real throttle = if time < 20 then 1 else 0;
  LunCo.Propulsion.GimballedCluster whole(engines_cmd = engines, throttle_cmd = throttle);
  // One of the three does not light; the other two push 400 N each. The gimbal is
  // asked for 0.4 rad toward +X and 0.3 toward +Z and stops at 0.2618 in that direction.
  LunCo.Propulsion.GimballedCluster engine_out(engines_cmd = engines, throttle_cmd = throttle, failed_engines = 1,
    gimbal_x_cmd = 0.4, gimbal_z_cmd = 0.3, roll_cmd = 2);
  // 5 kg last about 12 s.
  LunCo.Propulsion.GimballedCluster small_tank(engines_cmd = engines, throttle_cmd = throttle, initial_propellant_kg = 5);
  Real impulse(start = 0, fixed = true, unit = "N.s") "Of the whole cluster";
  output Real thrust(unit = "N") = whole.thrust_n;
  output Real out_thrust(unit = "N") = engine_out.thrust_n;
  output Real out_gimbal_deg = engine_out.gimbal_deg;
  output Real out_torque_x(unit = "N.m") = engine_out.torque_x_nm;
  output Real out_torque_y(unit = "N.m") = engine_out.torque_y_nm;
  output Real out_torque_z(unit = "N.m") = engine_out.torque_z_nm;
  output Real dry_thrust(unit = "N") = small_tank.thrust_n;
  output Real dry_propellant(unit = "kg") = small_tank.propellant_kg;
  output Real burnt(unit = "kg") = whole.burnt_kg;
  output Real burnt_by_impulse(unit = "kg") = impulse/(300*9.80665) "What the impulse costs at the specific impulse";
  output Real mass_gap(unit = "kg") = whole.mass_kg + whole.burnt_kg - 500 "Mass that is lost or made";
equation
  der(impulse) = whole.thrust_n;
  annotation(experiment(StartTime = 0, StopTime = 50, Interval = 0.1));
end ClusterBurn;
