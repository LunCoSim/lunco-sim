within LunCo.Orbits.Examples;

// A scene supplies the celestial clock through LunCoOrbitStateAPI. Here the model
// supplies it, so the orbit can be run as a batch experiment at any step.
model LowEarthOrbit "The same sun-synchronous orbit by formula and by integration"
  parameter Real celestial_rate = 1.0 "Celestial seconds per second of simulation time";
  parameter Real start_s(unit = "s") = 851126400.0 "Start, seconds since J2000; default 21 Dec 2026, noon TDB";

  LunCo.Orbits.SecularOrbit formula(epoch_s = start_s, celestial_time_s = clock_s);
  LunCo.Orbits.OrbitDynamics integrated(celestial_time_s = clock_s, celestial_rate = celestial_rate);

  output Real clock_s(unit = "s") = start_s + celestial_rate*time "Celestial time, seconds since J2000";
  output Real altitude_km(unit = "km") = (integrated.radius - 6371000)/1000 "Altitude of the integrated orbit above the mean radius";
  output Real separation_km(unit = "km") = sqrt(
    (formula.position_x - integrated.position_x)^2
    + (formula.position_y - integrated.position_y)^2
    + (formula.position_z - integrated.position_z)^2)/1000 "Distance between the two solutions";
  annotation(experiment(StartTime = 0, StopTime = 5740, Interval = 10, Tolerance = 1e-8));
end LowEarthOrbit;
