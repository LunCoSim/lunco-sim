within LunCo.GNC;

// Two burns with a gate between them. The braking burn takes the vehicle over the
// landing point and ends at the gate, a height and a descent speed. From there a
// speed profile brings it down, slower as it comes lower. Scene axes: X east, Y up,
// Z south. Body +Y is the nose. Heights are of the pads above the landing point,
// which is given: the model does not look at the terrain.
model GatedLandingGuidance "Guidance and autopilot of a powered landing, from the braking burn through a gate to engine cutoff on the ground"
  extends LunCo.Icons.Guidance;
  parameter Real pad_x_m = 0 "Landing point, east (m)";
  parameter Real pad_y_m = 0 "Landing point, height of the ground (m)";
  parameter Real pad_z_m = 0 "Landing point, south (m)";
  parameter Real stand_m = 1.5 "Centre of mass above the pads (m)";
  parameter Real ignition_s = 0 "Free fall before the braking burn (s)";
  parameter Real burn_s = 30 "Planned length of the braking burn (s)";
  parameter Real gate_height_m = 60 "Height of the gate, where the landing burn takes over (m)";
  parameter Real gate_speed_mps = 9 "Descent speed there (m/s)";
  parameter Real final_decel = 0.75 "Planned deceleration of the landing burn (m/s2)";
  parameter Real touch_speed = 0.6 "Descent speed over the last 1.5 m (m/s)";
  parameter Real calm_s = 3 "Time the thrusters go on after touchdown (s)";
  parameter Real cutoff_height_m = 0.12 "Pad height at which the engines stop (m)";
  parameter Real hold_from_s = 10 "Before the end of the braking burn, when position hold takes over (s)";
  parameter Real hold_position = 0.03 "Position hold: slower than the vehicle can tilt (1/s2)";
  parameter Real hold_velocity = 0.28 "(1/s)";
  parameter Real attitude_frequency = 1.0 "Bandwidth of the attitude loop (rad/s)";
  parameter Real attitude_damping = 0.85 "Damping ratio of the attitude loop";
  parameter Real trim_full_rad = 0 "Angle of the braking thrust to the nose, about body X, for a braking engine that stands beside the axis (rad)";
  parameter Real gravity = 1.62 "Gravity at the site (m/s2)";
  parameter Real aim_x_start = 0 "Lean of the nose toward east at the start, as a direction cosine";
  parameter Real aim_z_start = 0 "The same toward south";
  parameter Real sample_s = 1/60 "Period at which the phases are decided: the simulation's step (s)";
  input Real position_x = 0 "Centre of mass in scene axes: the rigid body's position_x (m)";
  input Real position_y = 0;
  input Real position_z = 0;
  input Real velocity_x = 0 "(m/s)";
  input Real velocity_y = 0;
  input Real velocity_z = 0;
  input Real quat_w = 1 "Attitude in scene axes: the rigid body's quat_w";
  input Real quat_x = 0;
  input Real quat_y = 0;
  input Real quat_z = 0;
  input Real rate_x = 0 "Turning rate in scene axes: the rigid body's angular velocity (rad/s)";
  input Real rate_y = 0;
  input Real rate_z = 0;
  input Real mass_kg = 500 "Mass now (kg)";
  input Real inertia_long_kgm2 = 300 "Inertia about a transverse axis (kg.m2)";
  input Real inertia_roll_kgm2 = 200 "Inertia about the long axis (kg.m2)";
  Real settling "1 while the thrusters calm the standing vehicle, then 0";
  output Real phase_out "0 free fall, 1 braking burn, 2 landing burn, 3 on the ground";
  output Real trim_rad "Angle between the nose and the thrust now (rad)";
  output Real thrust_cmd_n "Thrust asked for (N)";
  output Real torque_x_cmd "Torque asked for, scene axes (N.m)";
  output Real torque_y_cmd;
  output Real torque_z_cmd;
  output Real height_m "Pads above the landing point (m)";
  output Real speed_mps;
  output Real descent_mps;
  output Real miss_m "Distance from the landing point, along the ground (m)";
  output Real tilt_deg "Nose from vertical (deg)";
  output Real touch_speed_mps "Descent speed at engine cutoff (m/s)";
  output Real touch_time_s "Time of engine cutoff (s)";
  discrete Real phase(start = 0, fixed = true);
  discrete Real start_time(start = 0, fixed = true);
  discrete Real touch_v(start = 0, fixed = true);
  discrete Real touch_t(start = 0, fixed = true);
  Real trim(start = 0, fixed = true);
  Real aim_x(start = aim_x_start, fixed = true) "Wanted nose direction, smoothed";
  Real aim_z(start = aim_z_start, fixed = true);
protected
  Real h, dx, dz, tgo;
  Real ax, ay, az "Wanted acceleration without gravity (m/s2)";
  Real v_ref;
  Real f "Size of the wanted thrust acceleration (m/s2)";
  Real lx, lz, lat;
  Real nx, ny, nz "Direction of the thrust in the scene";
  Real yx, yy, yz "Nose in the scene";
  Real ux, uy, uz "Wanted nose, unit length";
  Real ex, ey, ez, wn, side_x, heading;
algorithm
  // Engines stop at the ground, or when the vehicle stops coming down close to it: on uneven ground a pad stands first.
  when sample(0, sample_s) then
    phase := if pre(phase) < 0.5 and h < cutoff_height_m then 3
      elseif pre(phase) < 0.5 and time >= ignition_s then 1
      elseif pre(phase) > 0.5 and pre(phase) < 1.5 and (start_time + burn_s - time < 1.0 or h < gate_height_m) then 2
      elseif pre(phase) > 1.5 and pre(phase) < 2.5 and (h < cutoff_height_m or h < 1.0 and velocity_y > -0.2) then 3
      else pre(phase);
    start_time := if pre(phase) < 0.5 and phase > 0.5 then time else pre(start_time);
    touch_v := if pre(phase) < 2.5 and phase > 2.5 then -velocity_y else pre(touch_v);
    touch_t := if pre(phase) < 2.5 and phase > 2.5 then time else pre(touch_t);
  end when;
equation
  assert(burn_s > hold_from_s and gate_height_m > cutoff_height_m and gate_speed_mps > 0 and final_decel > 0 and touch_speed > 0,
    "GatedLandingGuidance needs a braking burn longer than hold_from_s, a gate above the cutoff height, and a positive gate speed, final deceleration and touch speed");
  assert(gravity > 0 and sample_s > 0, "GatedLandingGuidance needs a positive gravity and sample period");
  h = position_y - pad_y_m - stand_m;
  dx = position_x - pad_x_m;
  dz = position_z - pad_z_m;
  tgo = max(1.0, (if phase < 0.5 then burn_s else start_time + burn_s - time));
  v_ref = sqrt(touch_speed^2 + 2*final_decel*max(0, h - 1.5));
  lx = -hold_position*dx - hold_velocity*velocity_x;
  lz = -hold_position*dz - hold_velocity*velocity_z;
  lat = min(1, (0.12 + 0.014*max(0, h))/sqrt(lx^2 + lz^2 + 1e-9));
  // Braking: along the ground, Apollo's law: over the landing point, at rest, and with no sideways acceleration
  // left at the end, so that the vehicle comes upright by itself. Its last seconds would chase small errors faster
  // than the vehicle can tilt, so position hold, which asks for nearly the same there, takes over. In height, the acceleration, linear in time, that
  // ends at the gate with the wanted descent speed.
  // Then a speed profile for the height, and a pull to the landing point: firm while high, gentle near the ground.
  ax = if phase < 1.5 and tgo > hold_from_s then -12*dx/tgo^2 - 6*velocity_x/tgo
    elseif h > 4 then lx*lat else -0.15*velocity_x;
  az = if phase < 1.5 and tgo > hold_from_s then -12*dz/tgo^2 - 6*velocity_z/tgo
    elseif h > 4 then lz*lat else -0.15*velocity_z;
  ay = if phase < 1.5 then 6*(gate_height_m - h - velocity_y*tgo)/tgo^2 - 2*(-gate_speed_mps - velocity_y)/tgo
    else (if h > 1.5 then final_decel*min(1.3, (velocity_y/v_ref)^2) else 0) + 1.1*(-v_ref - velocity_y);
  f = sqrt(ax^2 + max(0.3, ay + gravity)^2 + az^2);
  der(aim_x) = (ax/f - aim_x)/0.3;
  der(aim_z) = (az/f - aim_z)/0.3;
  ux = if phase > 2.5 then 0 else aim_x;
  uz = if phase > 2.5 then 0 else aim_z;
  uy = sqrt(max(0.05, 1 - ux^2 - uz^2));
  yx = 2*(quat_x*quat_y - quat_w*quat_z);
  yy = 1 - 2*(quat_x^2 + quat_z^2);
  yz = 2*(quat_y*quat_z + quat_w*quat_x);
  // The thrust is what has to point the right way, so the vehicle leans a little while a braking engine off its axis burns.
  der(trim) = ((if phase < 1.5 then trim_full_rad else 0) - trim)/0.5;
  trim_rad = trim;
  nx = cos(trim)*yx - sin(trim)*2*(quat_x*quat_z + quat_w*quat_y);
  ny = cos(trim)*yy - sin(trim)*2*(quat_y*quat_z - quat_w*quat_x);
  nz = cos(trim)*yz - sin(trim)*(1 - 2*(quat_x^2 + quat_y^2));
  // Ask for the part of the demand that points there.
  thrust_cmd_n = if phase < 0.5 or phase > 2.5 then 0 else mass_kg*max(0, ax*nx + (ay + gravity)*ny + az*nz);
  ex = ny*uz - nz*uy;
  ey = nz*ux - nx*uz;
  ez = nx*uy - ny*ux;
  wn = rate_x*nx + rate_y*ny + rate_z*nz;
  // Roll: keep body +X to the east.
  side_x = 1 - 2*(quat_y^2 + quat_z^2);
  heading = atan2(-2*(quat_x*quat_z - quat_w*quat_y), max(0.05, side_x));
  // On the ground the attitude thrusters only damp the rocking from leg to leg.
  // The thrusters calm the vehicle while its legs settle, then shut down for good.
  settling = max(0, min(1, touch_t + calm_s + 1 - time));
  torque_x_cmd = if phase > 2.5 then -0.9*settling*inertia_long_kgm2*rate_x else inertia_long_kgm2*attitude_frequency*(attitude_frequency*ex - 2*attitude_damping*(rate_x - wn*nx));
  torque_z_cmd = if phase > 2.5 then -0.9*settling*inertia_long_kgm2*rate_z else inertia_long_kgm2*attitude_frequency*(attitude_frequency*ez - 2*attitude_damping*(rate_z - wn*nz));
  torque_y_cmd = if phase > 2.5 then 0 else inertia_long_kgm2*attitude_frequency*attitude_frequency*ey + inertia_roll_kgm2*(-0.25*heading - 1.0*wn);
  phase_out = phase;
  height_m = h;
  speed_mps = sqrt(velocity_x^2 + velocity_y^2 + velocity_z^2 + 1e-9);
  descent_mps = -velocity_y;
  miss_m = sqrt(dx^2 + dz^2 + 1e-9);
  tilt_deg = 57.29578*acos(max(-1, min(1, yy)));
  touch_speed_mps = touch_v;
  touch_time_s = touch_t;
end GatedLandingGuidance;
