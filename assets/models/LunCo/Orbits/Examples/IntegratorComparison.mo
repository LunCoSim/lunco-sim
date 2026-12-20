within LunCo.Orbits.Examples;
model IntegratorComparison "Four integrators on one orbit, at one step"
  parameter Real step_s(unit = "s", min = 1e-3) = 10 "Orbit time per step, the same for every method";
  parameter Real time_scale(min = 1e-3) = 1 "Orbit seconds per simulation second";
  parameter Real eccentricity = 0.0;
  LunCo.Orbits.FixedStepOrbit euler(method = 1, step_s = step_s, time_scale = time_scale, eccentricity = eccentricity);
  LunCo.Orbits.FixedStepOrbit symplectic(method = 2, step_s = step_s, time_scale = time_scale, eccentricity = eccentricity);
  LunCo.Orbits.FixedStepOrbit verlet(method = 3, step_s = step_s, time_scale = time_scale, eccentricity = eccentricity);
  LunCo.Orbits.FixedStepOrbit rk4(method = 4, step_s = step_s, time_scale = time_scale, eccentricity = eccentricity);
  output Real euler_error_m(unit = "m") = euler.error_m;
  output Real euler_energy_drift = euler.energy_drift;
  output Real symplectic_error_m(unit = "m") = symplectic.error_m;
  output Real symplectic_energy_drift = symplectic.energy_drift;
  output Real verlet_error_m(unit = "m") = verlet.error_m;
  output Real verlet_energy_drift = verlet.energy_drift;
  output Real rk4_error_m(unit = "m") = rk4.error_m;
  output Real rk4_energy_drift = rk4.energy_drift;
  annotation(experiment(StartTime = 0, StopTime = 86400, Interval = 60));
end IntegratorComparison;
