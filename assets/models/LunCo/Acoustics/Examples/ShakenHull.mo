within LunCo.Acoustics.Examples;
model ShakenHull "A hull at rest, with engines burning, and coasting in space"
  parameter Real mass_kg = 5e5;
  Real lit = if time < 2 or time > 12 then 0 else 1;
  LunCo.Acoustics.HullVibration hull(length_m = 71, engines = 13*lit, thrust_n = 3e7*lit, mass_kg = mass_kg, air_pressure_pa = 0);
  output Real shake_mm = 1000*sqrt(hull.shake_x_m^2 + hull.shake_y_m^2 + hull.shake_z_m^2);
  output Real shaken_mm(start = 0, fixed = true) "Mean shake while the engines burn, from 4 to 12 s";
  output Real quiet_mm(start = 0, fixed = true) "Mean shake while coasting, from 32 to 40 s";
  output Real before_mm(start = 0, fixed = true) "Before the start";
  output Real bend_hz = hull.bend_hz;
  output Real stretch_hz = hull.stretch_hz;
  // Worked out apart from the model: 4.73004^2/(2*pi*71^2)*sqrt(1.9e11*pi*4.5^3*0.004/(5e5/71)) and sqrt(1.9e11*2*pi*4.5*0.004/(5e5/71))/(2*71).
  output Real worst = max(abs(hull.bend_hz/3.9262 - 1), abs(hull.stretch_hz/12.302 - 1));
equation
  der(shaken_mm) = if time > 4 and time < 12 then shake_mm/8 else 0;
  der(quiet_mm) = if time > 32 and time < 40 then shake_mm/8 else 0;
  der(before_mm) = if time < 2 then shake_mm/2 else 0;
  annotation(experiment(StartTime = 0, StopTime = 40, Interval = 0.02));
end ShakenHull;
