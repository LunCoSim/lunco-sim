within LunCo.Mobility;
// Per-side rover drivetrain: throttle + steer in, left/right axle torque out.
//
// This is the authored skid-steer law for rover assets. It integrates one
// motor state for each side and publishes solved drive demands to generic wheel
// torque ports. The vehicle composition selects this model through USD; Rust
// only realizes the resulting ports and wheel/contact mechanics.
//
// Continuous drivetrain equations are compiled by Rumoca via
// `info:sourceAsset`; ports wire natively via `inputs:x.connect`.
//
// The outputs are normalized per-side drive demands (−1..1): the duty fraction
// of bus voltage each DCMotor applies to its winding.
// Authored USD connections fan them onto generic wheel drive ports.

model RoverDrivetrain
  extends LunCo.Icons.Mobility;
  parameter Real tau_m(unit="s") = 0.15
    "Command slew time constant; motor current and wheel inertia are solved downstream by DCMotor and the physics engine";
  parameter Real steer_gain = 1.0 "Differential authority of steer vs throttle";
  parameter Real forward_yaw_offset = 0.0 "Body-local travel heading relative to native -Z (rad)";

  input Real throttle "Normalized forward command, -1..1";
  input Real steer "Normalized right command, -1..1";
  input Real autopilot_enable "1 while Modelica waypoint guidance owns the drive";
  input Real program_active "1 while the authored program owns the drive";
  input Real autopilot_target_x "Waypoint X in the active physics frame (m)";
  input Real autopilot_target_z "Waypoint Z in the active physics frame (m)";
  input Real autopilot_speed "Signed cruise throttle limit; negative requests reverse";
  input Real autopilot_radius "Horizontal arrival radius (m)";
  input Real autopilot_turn_only "1 for a steering-only heading maneuver";
  input Real autopilot_position_x "Authoritative rover position X (m)";
  input Real autopilot_position_z "Authoritative rover position Z (m)";
  input Real autopilot_velocity_x = 0.0 "Authoritative rover velocity X (m/s)";
  input Real autopilot_velocity_z = 0.0 "Authoritative rover velocity Z (m/s)";
  input Real autopilot_yaw "Authoritative rover yaw (rad)";
  input Real autopilot_yaw_rate "Authoritative rover angular rate about Y (rad/s)";
  input Real piloted "1 while an external session owns manual control";

  RoverAutopilotGuidance guidance(
    enabled=authority.guidance_gate,
    target_x=autopilot_target_x,
    target_z=autopilot_target_z,
    position_x=autopilot_position_x,
    position_z=autopilot_position_z,
    velocity_x=autopilot_velocity_x,
    velocity_z=autopilot_velocity_z,
    yaw=autopilot_yaw + forward_yaw_offset,
    yaw_rate=autopilot_yaw_rate,
    speed=autopilot_speed,
    radius=autopilot_radius,
    turn_only=autopilot_turn_only);
  RoverCommandAuthority authority(
    piloted=piloted, program_active=program_active, autopilot_enable=autopilot_enable);
  Real selected_throttle;
  Real selected_steer;

  // Per-side torque states, as fractions of peak torque.
  Real tl(start = 0) "Left-side torque fraction";
  Real tr(start = 0) "Right-side torque fraction";

  output Real drive_left "Normalized left-side drive, -1..1";
  output Real drive_right "Normalized right-side drive, -1..1";
  output Real guidance_travel_throttle "Signed waypoint travel demand, excluding pivot hold";
  output Real guidance_throttle "Modelica waypoint throttle command";
  output Real guidance_steer "Modelica waypoint steer command";
  output Real guidance_heading_error "Modelica waypoint heading error (rad)";
equation
  selected_throttle = authority.direct_gate * throttle
    + authority.guidance_gate * guidance.throttle_cmd;
  selected_steer = authority.direct_gate * steer
    + authority.guidance_gate * guidance.steer_cmd;

  // First-order command slew toward the authored skid law. `steer` adds on the left
  // and subtracts on the right, so +steer yaws right.
  der(tl) = (max(-1.0, min(1.0,
    selected_throttle + steer_gain * selected_steer)) - tl) / tau_m;
  der(tr) = (max(-1.0, min(1.0,
    selected_throttle - steer_gain * selected_steer)) - tr) / tau_m;
  drive_left = tl;
  drive_right = tr;
  guidance_travel_throttle = guidance.travel_throttle_cmd;
  guidance_throttle = guidance.throttle_cmd;
  guidance_steer = guidance.steer_cmd;
  guidance_heading_error = guidance.heading_error_rad;
end RoverDrivetrain;
