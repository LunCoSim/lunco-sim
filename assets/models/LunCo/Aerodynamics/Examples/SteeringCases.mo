within LunCo.Aerodynamics.Examples;

// Fins, flaps and turning damping against numbers worked out by hand, in an air of
// 1.225 kg/m3. The hull is the default one, 9 m wide and 70 m long.
model SteeringCases "Control surfaces and the damping of a turning body against numbers worked out by hand"
  constant Real half = 0.7071067811865476;
  // Tail first straight down at 100 m/s: all the flow is along the nose,
  // 0.5*1.225*100^2 = 6125 Pa.
  LunCo.Aerodynamics.SlenderBodyDrag upright(density = 1.225, velocity_y = -100.0);
  // Grid fins of 60 m2, 38 m ahead: authority 6125*60*38 = 13 965 000 N.m. Half of it
  // about world X needs 183 750 N toward +Z at the nose: (0, 38, 0) x (0, 0, F).
  // A demand of 3 about world Z counts as 1 and pushes toward -X.
  LunCo.Aerodynamics.ControlSurfaces fins(area = 60.0, arm = 38.0, pressure = upright.dynamic_pressure_along,
    tilt_x_cmd = 0.5, tilt_z_cmd = 3.0, roll_cmd = -1.0);
  // Belly first: a quarter turn about world X puts the nose along world -Z. Falling at
  // 80 m/s, all the flow is across, 3920 Pa, and flaps of 40 m2, 18 m ahead, give up to
  // 2 822 400 N.m. Pitching the nose up is a torque about +X. A demand
  // about world Z lies along the nose and gives nothing.
  LunCo.Aerodynamics.SlenderBodyDrag flat(density = 1.225, velocity_y = -80.0, quat_w = half, quat_x = -half);
  LunCo.Aerodynamics.ControlSurfaces flaps(area = 40.0, arm = 18.0, pressure = flat.dynamic_pressure_across,
    quat_w = half, quat_x = -half, tilt_x_cmd = 1.0, tilt_z_cmd = 1.0);
  // No air, no torque.
  LunCo.Aerodynamics.ControlSurfaces in_vacuum(tilt_x_cmd = 1.0, roll_cmd = 1.0);
  // Turning at 0.1 rad/s about world X and world Y while it falls tail first at 100 m/s:
  // 0.25*1.225*0.7*9*70^3/12*100 = 5 514 797 N.m.s across the nose, a twentieth about it.
  LunCo.Aerodynamics.SlenderBodyDrag turning(density = 1.225, velocity_y = -100.0, rate_x = 0.1, rate_y = 0.1);
  output Real worst "Largest relative difference from the numbers worked out by hand";
  output Real no_air(unit = "N.m") "Torque of the surfaces without air";
equation
  no_air = abs(in_vacuum.torque_x) + abs(in_vacuum.torque_y) + abs(in_vacuum.torque_z) + abs(in_vacuum.force_z);
  worst = max({abs(fins.authority/13965000.0 - 1), abs(fins.torque_x/6982500.0 - 1), abs(fins.force_z/183750.0 - 1),
    abs(fins.torque_z/13965000.0 - 1), abs(fins.force_x/(-367500.0) - 1), abs(fins.torque_y/(-2094750.0) - 1),
    abs(flaps.torque_x/2822400.0 - 1), abs(flaps.force_y/156800.0 - 1), abs(flaps.torque_z)/2822400.0,
    abs(turning.torque_x/(-551479.6875) - 1), abs(turning.torque_y/(-27573.984375) - 1), abs(turning.torque_z)/551479.6875});
  assert(worst < 1e-6, "ControlSurfaces or SlenderBodyDrag differs from the numbers worked out by hand");
  annotation(experiment(StartTime = 0, StopTime = 1, Interval = 0.1));
end SteeringCases;
