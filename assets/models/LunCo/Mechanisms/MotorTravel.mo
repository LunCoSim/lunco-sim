within LunCo.Mechanisms;
model MotorTravel "Motor of a joint: runs it to its end and back, measures the effort and stops at an overload"
  // Lengths are m and efforts N on a sliding joint, rad and N.m on a turning one.
  // The drive of the joint is the motor and its brake: its maxForce is what the brake holds. The motor alone gives `rated`.
  // The brake is on whenever the motor stands at its goal, so a load from outside, as in flight, is no overload.
  parameter Real travel = 1 "Way from the start to the end, with its sign";
  parameter Real speed = 0.1 "Speed of the travel (1/s)";
  parameter Real accel = 0.1 "Acceleration at the start (1/s2)";
  parameter Real rated = 1000 "Effort the motor can give";
  parameter Real trip_s = 0.5 "An effort above the rating for this long stops the motor (s)";
  parameter Real lands_from = 2 "Share of the travel from which such a stop means standing on the ground; 2 for never";
  parameter Real weight = 0 "Expected load against the motor, for the margin";
  parameter Real friction = 0 "Expected friction, for the margin";
  parameter Real inertia = 0 "Mass or moment of inertia it moves, for the margin";
  input Real command = 0 "0 at the start, 1 at the end";
  input Real reset = 0 "1 clears an overload";
  input Real position = 0 "Measured travel of the joint";
  input Real load = 0 "Measured effort along the joint";
  output Real target "Where the drive of the joint is told to go";
  output Real effort "What the motor or the brake gives now";
  output Real reached "1 at the end it was commanded to, or on the ground; never before a command";
  output Real home "1 back at the start, without a command";
  output Real overload "1 after a stop by too much effort";
  output Real margin "Margin of the motor over the expected load; 0 or more is enough";
  Real x(start = 0, fixed = true);
  Real v(start = 0, fixed = true);
  Real o(start = 0, fixed = true) "Passes 0.5 after trip_s of overload and stays at 1";
protected
  Real goal, want, landed, there;
  Real strained "1 while the motor runs against more than it can give";
equation
  assert(speed > 0 and accel > 0 and rated > 0 and trip_s > 0, "MotorTravel needs a positive speed, accel, rated and trip_s");
  goal = travel*max(0, min(1, command));
  strained = if abs(load) > rated and abs(goal - x) > 0.001*abs(travel) then 1 else 0;
  // Speeds up by `accel` and brakes by half of it; within the last bit, 0.16*accel, it eases in without overshoot.
  want = if o > 0.5 then 0 else max(-speed, min(speed, (goal - x)*sqrt(accel/(abs(goal - x) + 0.16*accel))));
  der(x) = v;
  // Against too much effort it stops at once, before it winds up against what is in the way.
  der(v) = if o > 0.5 or strained > 0.5 then -10*v else max(-accel, min(accel, 10*(want - v)));
  target = x;
  effort = load;
  der(o) = if reset > 0.5 then (if o > 0 then -2/trip_s else 0)
    elseif o > 0.5 then (if o < 1 then 0.5/trip_s else 0)
    elseif strained > 0.5 then 0.5/trip_s
    elseif o > 0 then -0.5/trip_s else 0;
  landed = if o > 0.5 and position/travel > lands_from then 1 else 0;
  overload = if o > 0.5 and landed < 0.5 then 1 else 0;
  there = if o < 0.5 and abs(goal - x) < 0.001*abs(travel) and abs(goal - position) < 0.02*abs(travel) then 1 else 0;
  // Two signals: with one, whoever waits for the end would be told so before the motor has even started.
  reached = if landed > 0.5 or (there > 0.5 and command > 0.001) then 1 else 0;
  home = if there > 0.5 and command <= 0.001 then 1 else 0;
  // NASA-STD-5017B, equation 4-1 with the factors of table 1 for a design by analysis: 3 on friction, 1.5 on a fixed
  // load, 1.25 on what the acceleration takes.
  margin = rated/max(1e-9, 3*friction + 1.5*abs(weight) + 1.25*inertia*accel) - 1;
end MotorTravel;
