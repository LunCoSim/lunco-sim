within LunCo.GNC.Examples;
model TurnedByFlapsAndJets "A falling ship held by its flaps through a turn, a steady push and gusts, one whose flaps do not move, and one in space that has only gas jets"
  Real roll = if time < 20 then 0 else min(1, (time - 20)/8)*0.8;
  LunCo.Aerodynamics.Gusts air(strength_mps = 4, airspeed = 300);
  LunCo.GNC.AttitudePilot ship(dynamic_pressure = 4000, airspeed = 300, nose_x = 0, nose_y = 1, nose_z = 0,
    back_x = sin(roll), back_y = 0, back_z = cos(roll), gust_x = air.gust_x, gust_y = air.gust_y, gust_z = air.gust_z);
  LunCo.GNC.AttitudePilot stuck(fold_rate_dps = 0, dynamic_pressure = 4000, airspeed = 300, gust_x = air.gust_x, gust_y = air.gust_y, gust_z = air.gust_z);
  // The same turn in space, once with jets and once with nothing that could turn the ship.
  Real slow = if time < 5 then 0 else min(1, (time - 5)/40)*0.8;
  LunCo.GNC.AttitudePilot space(jets_on = 1, back_x = sin(slow), back_y = 0, back_z = cos(slow));
  LunCo.GNC.AttitudePilot adrift(jets_on = 0, back_x = sin(slow), back_y = 0, back_z = cos(slow));
  output Real space_deg = max({abs(space.pitch_deg), abs(space.roll_deg), abs(space.yaw_deg)});
  output Real space_held_deg(start = 0, fixed = true) "Largest error of the ship with jets";
  output Real adrift_deg = abs(adrift.roll_deg) "Error of the ship without: the whole turn";
  output Real gas_kg = space.gas_used_kg;
  output Real off_deg = max({abs(ship.pitch_deg), abs(ship.roll_deg), abs(ship.yaw_deg)});
  output Real held_deg(start = 0, fixed = true) "Largest error of the steered ship after 10 s";
  output Real lost_deg(start = 0, fixed = true) "Largest error of the ship with stuck flaps";
  output Real busy_dps(start = 0, fixed = true) "Mean speed of the flaps from 10 to 60 s";
equation
  der(held_deg) = if time > 10 then max(0, off_deg - held_deg)*20 else 0;
  der(lost_deg) = max(0, min(90, abs(stuck.pitch_deg)) - lost_deg)*20;
  der(space_held_deg) = max(0, space_deg - space_held_deg)*20;
  der(busy_dps) = if time > 10 then ship.busy_dps/50 else 0;
  annotation(experiment(StartTime = 0, StopTime = 60, Interval = 0.05));
end TurnedByFlapsAndJets;
