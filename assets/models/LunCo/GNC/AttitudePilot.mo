within LunCo.GNC;
model AttitudePilot "Autopilot that turns a hull with four flaps in the air and with gas jets in space, and the hull, flaps and jets it works with"
  // A path model says where the nose and the back of the ship should point. Here the hull has inertia, the air pushes
  // it off that attitude, and an autopilot folds the flaps to bring it back. Axes of the ship: x across, to the right
  // as seen from the back with the nose up; y to the nose; z to the back, away from the stream.
  //
  // A flap spread flat catches the stream with its whole area; folded by an angle f it catches cos(f) of it and part of
  // that push points sideways. Folding both forward flaps raises less in front, so the nose drops into the stream;
  // folding one side lets that side fall; folding one forward and the opposite aft flap turns the nose sideways.
  //
  // Where the air is too thin, small nozzles blow cold gas in pulses: nothing else turns a ship there. The further the
  // ship is off, the longer each pulse; inside a dead band it drifts. All nozzles
  // sit on the back and the sides, away from the heat shield. While the main engines burn they steer, by swivelling.
  // A behaviour tree or another program says which of the three is in charge.
  //
  // Not modelled: the flap's own drag along the hull, stall, heating, and the effect of the small attitude error on
  // the path, which stays that of the path model.
  parameter Real length_m = 52.1 "Hull (m)";
  parameter Real hull_radius_m = 4.5;

  parameter Real turn_radius_m = 14 "Radius of gyration across the nose; assumed (m)";
  parameter Real roll_radius_m = 4.2 "About the nose; assumed (m)";
  parameter Real forward_m2 = 22 "Area of one forward flap; by eye (m2)";
  parameter Real aft_m2 = 48 "Area of one aft flap; by eye (m2)";
  parameter Real forward_arm_m = 21 "Forward flaps ahead of the centre of mass (m)";
  parameter Real aft_arm_m = 17 "Aft flaps behind it (m)";
  parameter Real side_arm_m = 6.5 "Middle of a flap beside the nose's axis (m)";
  parameter Real push = 1.6 "Force on a flap across the stream over dynamic pressure and area: 1.2 to 2 for a plate";
  parameter Real belly_m = 0.6 "Centre of pressure of the hull ahead of the centre of mass; assumed (m)";
  parameter Real belly_push = 1.1 "Force on the hull over dynamic pressure and side area; assumed";
  parameter Real spread_deg = 25 "Fold of all flaps in the middle of their travel (deg)";
  parameter Real fold_max_deg = 75;
  parameter Real fold_min_deg = -5;
  parameter Real fold_rate_dps = 20 "Fastest drive; assumed (deg/s)";
  parameter Real drive_s = 0.15 "Lag of the drives; assumed (s)";
  parameter Real bandwidth = 0.8 "Of the attitude loop (rad/s)";
  parameter Real damping = 0.8 "Of the attitude loop";
  parameter Real learn_s = 6 "Time in which the autopilot learns a steady push (s)";
  parameter Real parked_deg = 45 "Fold while there is no air to steer with (deg)";
  parameter Real jet_n = 10000 "Thrust of one nozzle; assumed (N)";
  parameter Real jet_isp_s = 90 "Specific impulse of the cold gas: tank vapour, warm methane about 100; assumed (s)";
  parameter Real jet_forward_m = 16 "Forward nozzles ahead of the centre of mass (m)";
  parameter Real jet_aft_m = 17 "Aft nozzles behind it (m)";
  parameter Real dead_deg = 0.6 "Error at which a pulse starts (deg)";
  parameter Real lead_s = 4 "Rate counts as this many seconds of error";
  parameter Real full_deg = 2 "Error from which pulses are as long as they get (deg)";
  parameter Real period_steps = 30 "Steps from one pulse to the next: 0.5 s; assumed";
  parameter Real least_pulse = 0.2 "Shortest pulse as a share of that: 0.1 s; assumed";
  parameter Real most_pulse = 0.7 "Longest pulse as a share of it, so that the feed line fills again; assumed";
  parameter Real step_s(unit = "s") = 1/60 "Step of the autopilot";
  parameter Real least_pa = 50 "Air load from which the flaps steer (Pa)";
  input Real mass_kg = 145000 "(kg)";
  input Real dynamic_pressure = 0 "(Pa)";
  input Real airspeed = 0 "(m/s)";
  input Real nose_x = 0 "Attitude wanted: nose";
  input Real nose_y = 1;
  input Real nose_z = 0;
  input Real back_x = 0 "Attitude wanted: back";
  input Real back_y = 0;
  input Real back_z = 1;
  input Real flaps_on = 1 "1: the flaps may steer, once the air is thick enough";
  input Real jets_on = 0 "1: the gas jets steer";
  input Real held_on = 0 "1: something stronger holds the ship on its path: the main engines, which swivel";
  input Real pace = 1 "Mission seconds per second of the scene: in time-lapse the turns of the path count at their true speed, the flaps and jets move at the scene's";
  input Real gust_x = 0 "Restless air, in the ship's axes: Gusts (m/s)";
  input Real gust_y = 0;
  input Real gust_z = 0;
  output Real forward_right_deg "Fold of each flap (deg)";
  output Real forward_left_deg;
  output Real aft_right_deg;
  output Real aft_left_deg;
  output Real pitch_deg "Hull off the attitude wanted: nose towards the back (deg)";
  output Real yaw_deg "Nose to the left (deg)";
  output Real roll_deg "About the nose (deg)";
  output Real busy_dps "Mean speed of the flaps (deg/s)";
  output Real jet_forward_back "Nozzles that blow now, 0 or 1: forward, out of the back";
  output Real jet_aft_back "Aft, out of the back";
  output Real jet_forward_right "Forward right with aft left";
  output Real jet_forward_left "Forward left with aft right";
  output Real jet_roll_right "On the right side, towards the back";
  output Real jet_roll_left "On the left side, towards the back";
  output Real jet_flow_kgs "Gas used now (kg/s)";
  output Real gas_used_kg(start = 0, fixed = true) "Gas used so far (kg)";
protected
  constant Real deg = 57.29577951308232;
  Real inertia_x = mass_kg*turn_radius_m^2;
  Real inertia_y = mass_kg*roll_radius_m^2;
  parameter Real side_m2 = 2*hull_radius_m*length_m*0.92;
  // Shares of a demand among forward right, forward left, aft right and aft left.
  parameter Real rx[4] = {1, 1, -1, -1};
  parameter Real ry[4] = {1, -1, 1, -1};
  parameter Real rz[4] = {1, -1, -1, 1};
  parameter Real area[4] = {forward_m2, forward_m2, aft_m2, aft_m2};
  parameter Real ahead[4] = {forward_arm_m, forward_arm_m, -aft_arm_m, -aft_arm_m};
  Real e[3](each start = 0, each fixed = true) "Hull off its attitude about x, y, z (rad)";
  Real w[3](each start = 0, each fixed = true) "Its rate (rad/s)";
  discrete Real i[3](each start = 0, each fixed = true) "What the autopilot has learnt (rad/s2)";
  discrete Real count(start = -1, fixed = true) "Steps into the period of the jets";
  discrete Real share[3](each start = 0, each fixed = true) "Of the period for which the jets blow, with the sign of the turn";
  discrete Real blow[3](each start = 0, each fixed = true) "Turn that the jets make now: -1, 0 or 1 about each axis";
  discrete Real ask[3](each start = 0, each fixed = true) "Turning asked for (rad/s2)";
  discrete Real demand[3](each start = 0, each fixed = true) "The same as a fold (deg)";
  discrete Real want[4](each start = parked_deg, each fixed = true) "Folds asked for (deg)";
  Real fold[4](each start = parked_deg, each fixed = true);
  Real nf[3], bf[3] "Attitude wanted, a moment ago";
  Real rf[3](each start = 0, each fixed = true) "Rate wanted, a moment ago";
  Real n[3], b[3], a[3], nl, bl, al, turn[3], move[4], q, live, held, jet[3], load[4], torque[3], slip, room[3];
algorithm
  // The autopilot is a computer: it reads, decides and holds its demand for one step.
  when sample(0, step_s) then
    for k in 1:3 loop
      i[k] := if live <= 0 then 0 elseif abs(pre(demand[k])) < 29.9 then pre(i[k]) + step_s*bandwidth/learn_s*(bandwidth*e[k] + w[k]) else pre(i[k]);
      ask[k] := -(bandwidth^2*e[k] + 2*damping*bandwidth*w[k]) - i[k];
      // What a fold of 30 deg does now gives the fold that makes the turning asked for.
      demand[k] := max(-30, min(30, 30*ask[k]/room[k]));
    end for;
    count := if pre(count) >= period_steps - 1 then 0 else pre(count) + 1;
    for k in 1:3 loop
      // Once a period the autopilot decides how long the next pulse is.
      share[k] := if count < 0.5 then LunCo.GNC.pulseShare(e[k] + lead_s*w[k], dead_deg/deg, full_deg/deg, least_pulse, most_pulse) else pre(share[k]);
      blow[k] := if jets_on < 0.5 or live > 0.5 then 0 elseif share[k]*period_steps > count + 0.5 then 1 elseif -share[k]*period_steps > count + 0.5 then -1 else 0;
    end for;
    for k in 1:4 loop
      want[k] := if live > 0 then max(fold_min_deg, min(fold_max_deg, spread_deg - rx[k]*demand[1] + ry[k]*demand[2] - rz[k]*demand[3])) else parked_deg;
    end for;
  end when;
initial equation
  nf = n;
  bf = b;
equation
  q = max(0, dynamic_pressure);
  live = (if flaps_on > 0.5 and held_on < 0.5 then 1 else 0)*min(1, max(0, q/least_pa - 1));
  held = if held_on > 0.5 then 1 else 0;
  nl = max(1e-6, sqrt(nose_x^2 + nose_y^2 + nose_z^2));
  n = {nose_x/nl, nose_y/nl, nose_z/nl};
  bl = back_x*n[1] + back_y*n[2] + back_z*n[3];
  al = max(1e-6, sqrt((back_x - bl*n[1])^2 + (back_y - bl*n[2])^2 + (back_z - bl*n[3])^2));
  b = {(back_x - bl*n[1])/al, (back_y - bl*n[2])/al, (back_z - bl*n[3])/al};
  a = cross(n, b);
  // How fast the wanted attitude turns, about the ship's own axes.
  der(nf) = (n - nf)/0.2;
  der(bf) = (b - bf)/0.2;
  turn = {(n - nf)*b/0.2, (b - bf)*a/0.2, -((n - nf)*a)/0.2};
  der(rf) = (turn - rf)/0.3;
  for k in 1:4 loop
    // Force on a flap, along the back, for what it still shows to the stream; a gust adds to the stream.
    load[k] = push*q*area[k]*cos(fold[k]/deg);
  end for;
  slip = 1/max(30, airspeed);
  // Pushes from below the centre of mass forward raise the nose towards the back.
  torque[1] = sum(load[k]*ahead[k] for k in 1:4) + belly_push*q*side_m2*(belly_m + 0.12*length_m*(2*gust_z + 0.5*gust_y)*slip) - 0.3*q*side_m2*length_m*e[1]*0.12;
  torque[2] = -sum(load[k]*ry[k]*side_arm_m for k in 1:4) + q*side_m2*hull_radius_m*0.35*gust_x*slip;
  torque[3] = -sum(push*q*area[k]*sin(fold[k]/deg)*0.5*ry[k]*ahead[k] for k in 1:4) + 0.5*q*side_m2*0.12*length_m*(gust_x + 0.5*gust_y)*slip;
  for k in 1:3 loop
    der(e[k]) = w[k];
    // The turns of the path have to be made too. Engines steer hard enough to hold the ship on it. With no engines, no
    // jets and hardly any air nothing does, and the ship drifts.
    der(w[k]) = (1 - held)*((live*torque[k] + jet[k])/(if k == 2 then inertia_y else inertia_x) - (turn[k] - rf[k])/(0.3*max(1, pace)^2)) - held*(2*w[k] + e[k]);
  end for;
  room[1] = max(1e-3, 2*push*q*sin(spread_deg/deg)*(forward_m2*forward_arm_m + aft_m2*aft_arm_m)*30/deg/inertia_x);
  room[2] = max(1e-3, 2*push*q*sin(spread_deg/deg)*(forward_m2 + aft_m2)*side_arm_m*30/deg/inertia_y);
  room[3] = max(1e-3, push*q*cos(spread_deg/deg)*(forward_m2*forward_arm_m + aft_m2*aft_arm_m)*30/deg/inertia_x);
  for k in 1:4 loop
    // A drive slows as it nears its place and never passes its fastest rate.
    move[k] = fold_rate_dps*tanh((want[k] - fold[k])/(drive_s*max(0.01, fold_rate_dps)));
    der(fold[k]) = move[k];
  end for;
  jet = {blow[1]*jet_n*0.5*(jet_forward_m + jet_aft_m), blow[2]*jet_n*hull_radius_m, blow[3]*jet_n*(jet_forward_m + jet_aft_m)};
  // A jet pushes against the way it blows: out of the back in front turns the nose away from the back.
  jet_forward_back = if blow[1] < -0.5 then 1 else 0;
  jet_aft_back = if blow[1] > 0.5 then 1 else 0;
  jet_roll_right = if blow[2] > 0.5 then 1 else 0;
  jet_roll_left = if blow[2] < -0.5 then 1 else 0;
  jet_forward_right = if blow[3] > 0.5 then 1 else 0;
  jet_forward_left = if blow[3] < -0.5 then 1 else 0;
  jet_flow_kgs = jet_n/(jet_isp_s*9.80665)*(abs(blow[1]) + abs(blow[2]) + 2*abs(blow[3]));
  der(gas_used_kg) = jet_flow_kgs;
  busy_dps = (abs(move[1]) + abs(move[2]) + abs(move[3]) + abs(move[4]))/4;
  forward_right_deg = fold[1];
  forward_left_deg = fold[2];
  aft_right_deg = fold[3];
  aft_left_deg = fold[4];
  pitch_deg = e[1]*deg;
  roll_deg = e[2]*deg;
  yaw_deg = e[3]*deg;
end AttitudePilot;
