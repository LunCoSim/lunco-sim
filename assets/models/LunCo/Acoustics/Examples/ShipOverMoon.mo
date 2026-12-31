within LunCo.Acoustics.Examples;
model ShipOverMoon "A camera on the Moon while a ship comes down from 120 m to 6 m, and the same landing in the camera's silence"
  parameter Real camera_m = 120;
  Real height_m = max(6, 120 - 4*time);
  Real thrust_n = if time < 36 then 6e5 else 0;
  LunCo.Acoustics.GroundShake ground(thrust_n = thrust_n, height_m = height_m, distance_m = camera_m);
  LunCo.Acoustics.TripodShake camera(swing_hz = 4, gas_pa = ground.gas_pa, ground_mps2 = ground.ground_mps2);
  output Real shake_deg = sqrt(camera.turn_x_deg^2 + camera.turn_y_deg^2);
  output Real high_mps2(start = 0, fixed = true) "Mean ground acceleration from 5 to 10 s, ship high";
  output Real low_mps2(start = 0, fixed = true) "Mean from 30 to 35 s, ship low";
  output Real after_deg(start = 0, fixed = true) "Mean shake from 55 to 60 s, engines off";
equation
  der(high_mps2) = if time > 5 and time < 10 then ground.ground_mps2/5 else 0;
  der(low_mps2) = if time > 30 and time < 35 then ground.ground_mps2/5 else 0;
  der(after_deg) = if time > 55 then shake_deg/5 else 0;
  annotation(experiment(StartTime = 0, StopTime = 60, Interval = 0.05));
end ShipOverMoon;
