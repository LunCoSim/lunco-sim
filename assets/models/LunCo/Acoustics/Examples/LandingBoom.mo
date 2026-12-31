within LunCo.Acoustics.Examples;
model LandingBoom "A stage that falls to a landing site, slows down and lights its engines, as a camera beside the site hears it"
  parameter Real height_m = 2500 "At the start (m)";
  parameter Real fall_mps = 390 "Speed downwards at the start; negative: it climbs (m/s)";
  parameter Real brake_mps2 = 35 "Deceleration (m/s2)";
  parameter Real slowest_mps = 60 "Speed that it keeps then (m/s)";
  parameter Real beside_m = 800 "Camera beside the site (m)";
  parameter Real late_m = 0 "Camera further off in the first tenth of a second, as one that a script puts in its place (m)";
  parameter Real light_s = 3 "Engines light (s)";
  LunCo.Propulsion.UnsteadyCluster fire(engines = if time < light_s then 0 else 13, thrust_n = if time < light_s then 0 else 2.6e7);
  LunCo.Acoustics.RocketNoise sound(engines = fire.engines_out, thrust_n = fire.thrust_out_n, length_m = 71, place_y_m = y, listener_z_m = beside_m + (if time < 0.1 then late_m else 0));
  output Real noise_pa = sound.pressure_pa "Roar at the camera now (Pa)";
  output Real wave_pa = sound.wave_pa "Slow waves at the camera now (Pa)";
  output Real pitch = sound.pitch;
  output Real thrust_share = fire.thrust_out_n/2.6e7 "Thrust now against the steady one";
protected
  Real y(start = height_m, fixed = true) "Height (m)";
  Real v(start = fall_mps, fixed = true) "Fall (m/s)";
equation
  der(v) = if v > slowest_mps and y > 100 then -brake_mps2 else 0;
  der(y) = if y > 20 then -v else 0;
  annotation(experiment(StopTime = 20, Interval = 0.0166666666667));
end LandingBoom;
