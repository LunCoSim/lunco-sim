model SceneStartState
  "Continues an integrated value from one scene into the next, and carries the body state that the next scene was asked to start with."
  parameter Real level_start = 1;
  parameter Real level_rate = 2 "Growth per second";
  parameter Integer run = 0 "Names the opening that set these values";
  parameter Real x = 0;
  parameter Real y = 0;
  parameter Real z = 0;
  parameter Real qx = 0;
  parameter Real qy = 0;
  parameter Real qz = 0;
  parameter Real qw = 1;
  parameter Real vx = 0;
  parameter Real vy = 0;
  parameter Real vz = 0;
  parameter Real wx = 0;
  parameter Real wy = 0;
  parameter Real wz = 0;
  output Real level(start = level_start, fixed = true);
  output Real first_level = level_start;
  output Real opened_by = run;
  output Real expected_x = x;
  output Real expected_y = y;
  output Real expected_z = z;
  output Real expected_qx = qx;
  output Real expected_qy = qy;
  output Real expected_qz = qz;
  output Real expected_qw = qw;
  output Real expected_vx = vx;
  output Real expected_vy = vy;
  output Real expected_vz = vz;
  output Real expected_wx = wx;
  output Real expected_wy = wy;
  output Real expected_wz = wz;
equation
  der(level) = level_rate;
end SceneStartState;
