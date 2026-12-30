within LunCo.GNC.Examples;

// A rigid body with six degrees of freedom over flat ground on the Moon, flown by
// GatedLandingGuidance on four small engines of GimballedCluster. The guidance asks
// for a torque; the gimbal that gives it follows from the thrust there is. The body is
// frozen when the engines stop, so what the legs do is left out.
model LanderInFlight "A small lander of 500 kg in closed loop"
  parameter Real x0 = -150, y0 = 700, z0 = 0 "Start (m)";
  parameter Real vx0 = 12, vy0 = -32, vz0 = 0 "(m/s)";
  parameter Real pad_x = 0, pad_z = 0 "Landing point (m)";
  parameter Real failed = 0 "Engines that do not light";
  constant Real g = 1.62;
  LunCo.GNC.GatedLandingGuidance guidance(pad_x_m = pad_x, pad_z_m = pad_z, gravity = g,
    position_x = p[1], position_y = p[2], position_z = p[3], velocity_x = v[1], velocity_y = v[2], velocity_z = v[3],
    quat_w = q[1], quat_x = q[2], quat_y = q[3], quat_z = q[4], rate_x = w[1], rate_y = w[2], rate_z = w[3],
    mass_kg = engines.mass_kg, inertia_long_kgm2 = engines.inertia_long_kgm2, inertia_roll_kgm2 = engines.inertia_roll_kgm2);
  LunCo.Propulsion.GimballedCluster engines(engines_cmd = if guidance.phase_out > 0.5 and guidance.phase_out < 2.5 then 4 else 0,
    throttle_cmd = guidance.thrust_cmd_n/(4*400), gimbal_x_cmd = asked_z/lever, gimbal_z_cmd = -asked_x/lever,
    roll_cmd = asked_y/(0.0523*0.4*max(100, engines.thrust_n)), failed_engines = failed);
  Real p[3](start = {x0, y0, z0}, each fixed = true) "Place (m)";
  Real v[3](start = {vx0, vy0, vz0}, each fixed = true) "Velocity (m/s)";
  Real q[4](start = {1, 0, 0, 0}, each fixed = true) "Attitude, w x y z";
  Real spin[3](each start = 0, each fixed = true) "Angular momentum (N.m.s)";
  Real w[3] "Turning rate (rad/s)";
protected
  Real bx[3], n[3], bz[3] "Body axes in the scene";
  Real force[3], torque[3], along, flying, lever;
  Real asked_x, asked_y, asked_z "Torque asked for, body axes (N.m)";
equation
  n = {2*(q[2]*q[3] - q[1]*q[4]), 1 - 2*(q[2]^2 + q[4]^2), 2*(q[3]*q[4] + q[1]*q[2])};
  bx = {1 - 2*(q[3]^2 + q[4]^2), 2*(q[2]*q[3] + q[1]*q[4]), 2*(q[2]*q[4] - q[1]*q[3])};
  bz = {2*(q[2]*q[4] + q[1]*q[3]), 2*(q[3]*q[4] - q[1]*q[2]), 1 - 2*(q[2]^2 + q[3]^2)};
  asked_x = guidance.torque_x_cmd*bx[1] + guidance.torque_y_cmd*bx[2] + guidance.torque_z_cmd*bx[3];
  asked_y = guidance.torque_x_cmd*n[1] + guidance.torque_y_cmd*n[2] + guidance.torque_z_cmd*n[3];
  asked_z = guidance.torque_x_cmd*bz[1] + guidance.torque_y_cmd*bz[2] + guidance.torque_z_cmd*bz[3];
  lever = 0.8*max(100, engines.thrust_n);
  force = engines.force_x_n*bx + engines.force_y_n*n + engines.force_z_n*bz;
  torque = engines.torque_x_nm*bx + engines.torque_y_nm*n + engines.torque_z_nm*bz;
  along = spin[1]*n[1] + spin[2]*n[2] + spin[3]*n[3];
  w = (spin - along*n)/engines.inertia_long_kgm2 + along*n/engines.inertia_roll_kgm2;
  flying = if guidance.phase_out < 2.5 then 1 else 0;
  der(p) = flying*v;
  der(v) = flying*(force/engines.mass_kg - {0, g, 0});
  der(spin) = flying*torque;
  der(q[1]) = flying*(-0.5*(w[1]*q[2] + w[2]*q[3] + w[3]*q[4]) + (1 - q*q)*q[1]);
  der(q[2]) = flying*(0.5*(w[1]*q[1] + w[2]*q[4] - w[3]*q[3]) + (1 - q*q)*q[2]);
  der(q[3]) = flying*(0.5*(w[2]*q[1] + w[3]*q[2] - w[1]*q[4]) + (1 - q*q)*q[3]);
  der(q[4]) = flying*(0.5*(w[3]*q[1] + w[1]*q[3] - w[2]*q[2]) + (1 - q*q)*q[4]);
end LanderInFlight;
