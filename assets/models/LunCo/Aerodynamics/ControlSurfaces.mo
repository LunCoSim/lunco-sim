within LunCo.Aerodynamics;

// All the fins or flaps of a stage as one. They stand `arm` ahead of the centre of
// mass on the nose's axis and push across the body, so a demand for torque gives the
// force that makes it: force = torque x nose/arm. The share of the full force is
// commanded, not an angle: how far a fin has to turn for it, and where it stalls, is
// the vehicle's own data and is not modelled. Nor is the drag of a turned surface.
// Wire `pressure` to SlenderBodyDrag.dynamic_pressure_along for grid fins, which work
// in the flow along the body, or to dynamic_pressure_across for flaps that a stage
// falling belly first holds into the flow across it.
model ControlSurfaces "Steering torque and force of a stage's fins or flaps, by the pressure of the air"
  parameter Real area(unit = "m2") = 10.0 "Force at full demand over the dynamic pressure: lift coefficient times area of the surfaces that work together";
  parameter Real arm(unit = "m") = 10.0 "Surfaces ahead of the centre of mass along the nose; negative behind it";
  parameter Real roll_share = 0.15 "Torque about the nose at full demand, as a share of the tilting torque. Default: an assumption, a hull whose radius is about a seventh of the arm";
  input Real pressure(unit = "Pa") = 0.0 "Dynamic pressure of the flow the surfaces work in";
  input Real quat_w = 1.0 "Attitude of the body in world axes, a unit quaternion: the rigid body's quat_w";
  input Real quat_x = 0.0;
  input Real quat_y = 0.0;
  input Real quat_z = 0.0;
  input Real tilt_x_cmd = 0.0 "Tilting torque wanted about world X, -1..1 of the authority. A part of the demand along the nose is left out";
  input Real tilt_y_cmd = 0.0;
  input Real tilt_z_cmd = 0.0;
  input Real roll_cmd = 0.0 "Torque wanted about the nose, -1..1";
  output Real force_x(unit = "N") "Force of the surfaces in world axes";
  output Real force_y(unit = "N");
  output Real force_z(unit = "N");
  output Real torque_x(unit = "N.m") "Torque about the centre of mass in world axes";
  output Real torque_y(unit = "N.m");
  output Real torque_z(unit = "N.m");
  output Real authority(unit = "N.m") "Largest tilting torque about one axis now";
protected
  Real nose_x, nose_y, nose_z "Direction of the nose in world axes";
  Real x, y, z "Demand within its limits";
  Real along "Its part along the nose";
  Real tilt_x, tilt_y, tilt_z "Its part across the nose";
  Real roll "Torque about the nose, N.m";
  Real push "Force at full demand, N, with the sign of the arm";
equation
  assert(area >= 0.0 and roll_share >= 0.0 and abs(arm) > 0.0,
    "ControlSurfaces requires a nonnegative area and roll share, and an arm that is not zero");
  nose_x = 2*(quat_x*quat_y - quat_w*quat_z);
  nose_y = 1 - 2*(quat_x^2 + quat_z^2);
  nose_z = 2*(quat_y*quat_z + quat_w*quat_x);
  authority = max(0.0, pressure)*area*abs(arm);
  push = authority/arm;
  x = max(-1.0, min(1.0, tilt_x_cmd));
  y = max(-1.0, min(1.0, tilt_y_cmd));
  z = max(-1.0, min(1.0, tilt_z_cmd));
  along = x*nose_x + y*nose_y + z*nose_z;
  tilt_x = x - along*nose_x;
  tilt_y = y - along*nose_y;
  tilt_z = z - along*nose_z;
  roll = authority*roll_share*max(-1.0, min(1.0, roll_cmd));
  torque_x = authority*tilt_x + roll*nose_x;
  torque_y = authority*tilt_y + roll*nose_y;
  torque_z = authority*tilt_z + roll*nose_z;
  // With F = push*(t x n) and t across the nose, arm*n x F gives the torque back.
  force_x = push*(tilt_y*nose_z - tilt_z*nose_y);
  force_y = push*(tilt_z*nose_x - tilt_x*nose_z);
  force_z = push*(tilt_x*nose_y - tilt_y*nose_x);
end ControlSurfaces;
