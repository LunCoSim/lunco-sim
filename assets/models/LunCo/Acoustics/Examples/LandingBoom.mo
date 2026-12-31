within LunCo.Acoustics.Examples;
model LandingBoom "A stage that falls to a landing site and slows down, and its boom and engines at a camera beside the site"
  parameter Real height_m = 2500 "At the start (m)";
  parameter Real fall_mps = 390 "Speed downwards at the start; negative: it climbs (m/s)";
  parameter Real brake_mps2 = 35 "Deceleration (m/s2)";
  parameter Real slowest_mps = 60 "Speed that it keeps then (m/s)";
  parameter Real beside_m = 800 "Camera beside the site (m)";
  LunCo.Acoustics.SonicBoom boom(place_y_m = y, listener_z_m = beside_m);
  LunCo.Acoustics.RocketNoise noise(engines = 13, thrust_n = 2.6e7, place_y_m = y, listener_z_m = beside_m);
  output Real noise_pa = noise.pressure_pa "Engines at the camera now (Pa)";
  output Real heard = boom.heard "1 once the boom has arrived";
  output Real arrives_s = boom.arrives_s "Time until the boom arrives (s)";
  output Real since_s = boom.since_s "Time since it arrived (s)";
  output Real peak_pa = boom.peak_pa "Its first shock (Pa)";
  output Real duration_s = boom.duration_s "First shock to last (s)";
  output Real pressure_pa = boom.pressure_pa "At the camera now (Pa)";
  output Real closing_mach = boom.closing_mach "Closing speed over the speed of sound";
protected
  Real y(start = height_m, fixed = true) "Height (m)";
  Real v(start = fall_mps, fixed = true) "Fall (m/s)";
equation
  der(v) = if v > slowest_mps and y > 100 then -brake_mps2 else 0;
  der(y) = if y > 20 then -v else 0;
  annotation(experiment(StopTime = 30, Interval = 0.0166666666667));
end LandingBoom;
