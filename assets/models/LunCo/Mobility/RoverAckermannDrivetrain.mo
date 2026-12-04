within LunCo.Mobility;
// Ackermann rover drivetrain: throttle in, common axle torque + steering out.
//
// The model owns the steering geometry. It publishes the final signed heading
// for each front knuckle, so the wheel endpoints receive a physical angle
// rather than a vehicle-class command. The drive state remains a shared
// motor/axle state and is published through generic torque ports.
//
// Continuous drivetrain equations are compiled by Rumoca via
// `info:sourceAsset`; ports wire natively via `inputs:x.connect`.
//
// Drive outputs are normalized demands (−1..1); heading outputs are radians.
// Authored USD connections publish them onto the generic wheel and joint ports.

model RoverAckermannDrivetrain
  extends LunCo.Icons.Mobility;
  parameter Real tau_m(unit="s") = 0.15
    "Command slew time constant; motor current and wheel inertia are solved downstream by DCMotor and the physics engine";
  parameter Real wheelbase = 2.45 "Front/rear axle spacing (m)";
  parameter Real track = 2.0 "Front wheel centre spacing (m)";
  parameter Real max_heading = 0.5 "Maximum front-wheel heading (rad)";
  final parameter Real max_center_heading = atan2(wheelbase*tan(max_heading),
    wheelbase + 0.5*track*tan(max_heading)) "Virtual bicycle heading at the inner knuckle stop";
  parameter Real forward_yaw_offset = 0.0 "Body-local travel heading relative to native -Z (rad)";

  input Real throttle "Normalized forward command, -1..1";
  input Real steer "Normalized right command, -1..1";
  input Real autopilot_enable "1 while Modelica waypoint guidance owns the drive";
  input Real program_active "1 while the authored program owns the drive";
  input Real autopilot_target_x "Waypoint X in the active physics frame (m)";
  input Real autopilot_target_z "Waypoint Z in the active physics frame (m)";
  input Real autopilot_speed "Forward throttle limit";
  input Real autopilot_radius "Horizontal arrival radius (m)";
  input Real autopilot_turn_only "1 for a steering-only heading maneuver";
  input Real autopilot_position_x "Authoritative rover position X (m)";
  input Real autopilot_position_z "Authoritative rover position Z (m)";
  input Real autopilot_yaw "Authoritative rover yaw (rad)";
  input Real autopilot_yaw_rate "Authoritative rover angular rate about Y (rad/s)";
  input Real piloted "1 while an external session owns manual control";

  RoverAutopilotGuidance guidance(
    turn_in_place=0.0,
    enabled=authority.guidance_gate,
    target_x=autopilot_target_x,
    target_z=autopilot_target_z,
    position_x=autopilot_position_x,
    position_z=autopilot_position_z,
    yaw=autopilot_yaw + forward_yaw_offset,
    yaw_rate=autopilot_yaw_rate,
    speed=autopilot_speed,
    radius=autopilot_radius,
    turn_only=autopilot_turn_only);
  RoverCommandAuthority authority(
    piloted=piloted, program_active=program_active, autopilot_enable=autopilot_enable);
  Real selected_throttle;
  Real selected_steer;

  // Common axle torque state, as a fraction of peak torque.
  Real t(start = 0) "Axle torque fraction";
  Real heading_command "Signed joint heading command (rad)";
  Real tangent_heading "Tangent of the signed joint heading";

  output Real drive_left "Normalized left-side drive, -1..1";
  output Real drive_right "Normalized right-side drive, -1..1";
  output Real heading_fl "Final left-front joint heading (rad)";
  output Real heading_fr "Final right-front joint heading (rad)";
  output Real guidance_throttle "Modelica waypoint throttle command";
  output Real guidance_steer "Modelica waypoint steer command";
  output Real guidance_heading_error "Modelica waypoint heading error (rad)";
equation
  assert(wheelbase>0 and track>0 and max_heading>=0 and max_heading<1.5707963267948966,
    "Ackermann steering requires positive wheelbase and track and a wheel limit below pi/2");
  selected_throttle = authority.direct_gate * throttle
    + authority.guidance_gate * guidance.throttle_cmd;
  selected_steer = authority.direct_gate * steer
    + authority.guidance_gate * guidance.steer_cmd;

  // First-order command slew toward the clamped throttle; heading is
  // geometry, not drive demand, so it bypasses the slew.
  der(t) = (max(-1.0, min(1.0, selected_throttle)) - t) / tau_m;
  drive_left = t;
  drive_right = t;
  heading_command = -max(-1.0, min(1.0, selected_steer)) * max_center_heading;
  tangent_heading = tan(heading_command);
  heading_fl = atan2(wheelbase * tangent_heading,
                     wheelbase - 0.5 * track * tangent_heading);
  heading_fr = atan2(wheelbase * tangent_heading,
                     wheelbase + 0.5 * track * tangent_heading);
  guidance_throttle = guidance.throttle_cmd;
  guidance_steer = guidance.steer_cmd;
  guidance_heading_error = guidance.heading_error_rad;
end RoverAckermannDrivetrain;
