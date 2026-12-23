within LunCo.Orbits;

// The method and the step belong to the model, not to the solver running it, so
// several of these can be compared in one run. A point-mass orbit has an exact
// solution, which measures the error.
model FixedStepOrbit "A point-mass orbit integrated by a chosen method and step"
  extends LunCo.Icons.Orbit;

  parameter Integer method = 4 "1 Euler, 2 symplectic Euler, 3 velocity Verlet, 4 Runge-Kutta 4";
  parameter Real step_s(unit = "s", min = 1e-3) = 10 "Orbit time per step";
  parameter Real time_scale(min = 1e-3) = 1 "Orbit seconds per simulation second";
  parameter Real mu(unit = "m3/s2") = 3.986004418e14 "Gravitational parameter, default Earth";
  parameter Real semi_major_axis(unit = "m") = 6928137.0;
  parameter Real eccentricity = 0.0;

  discrete output Real position_x(unit = "m") "Toward periapsis";
  discrete output Real position_y(unit = "m") "In the orbit plane, 90 deg ahead of periapsis";
  discrete output Real velocity_x(unit = "m/s");
  discrete output Real velocity_y(unit = "m/s");
  discrete output Real error_m(unit = "m") "Distance from the exact orbit";
  discrete output Real energy_drift "Relative change of orbital energy since the start";
protected
  parameter Real mean_motion(unit = "rad/s") = sqrt(mu/semi_major_axis^3);
  discrete Integer steps "Steps taken";
  discrete Real exact[6] "Exact position, m, and velocity, m/s";
initial equation
  steps = 0;
  position_x = semi_major_axis*(1 - eccentricity);
  position_y = 0;
  velocity_x = 0;
  velocity_y = sqrt(mu/semi_major_axis*(1 + eccentricity)/(1 - eccentricity));
  error_m = 0;
  energy_drift = 0;
  exact = {semi_major_axis*(1 - eccentricity), 0, 0, 0,
    sqrt(mu/semi_major_axis*(1 + eccentricity)/(1 - eccentricity)), 0};
algorithm
  when sample(step_s/time_scale, step_s/time_scale) then
    steps := pre(steps) + 1;
    (position_x, position_y, velocity_x, velocity_y) := LunCo.Orbits.fixedStep(method, mu, step_s,
      pre(position_x), pre(position_y), pre(velocity_x), pre(velocity_y));
    exact := LunCo.Orbits.stateFromElements(mu, semi_major_axis, eccentricity, 0, 0, 0,
      mean_motion*step_s*steps);
    error_m := sqrt((position_x - exact[1])^2 + (position_y - exact[2])^2);
    // The exact energy is -mu/(2 a); a positive drift means a higher orbit.
    energy_drift := 1 + 2*semi_major_axis/mu*(0.5*(velocity_x^2 + velocity_y^2)
      - mu/sqrt(position_x^2 + position_y^2));
  end when;
end FixedStepOrbit;
