within LunCo.Orbits;

// Closed form: the state is a function of celestial time alone, so it is exact
// at any clock rate and after a jump of the clock. Use OrbitDynamics when
// thrust acts on the spacecraft or drag changes with its height.
model SecularOrbit "Keplerian orbit that drifts with the central body's oblateness"
  extends LunCo.Icons.Orbit;

  parameter Real mu(unit = "m3/s2") = 3.986004418e14 "Gravitational parameter, default Earth";
  parameter Real j2 = 1.08262668e-3 "Second zonal harmonic, default Earth; 0 for pure two-body motion";
  parameter Real reference_radius(unit = "m") = 6378137.0 "Equatorial radius j2 refers to";
  parameter Real semi_major_axis(unit = "m") = 6928137.0;
  parameter Real eccentricity = 0.0;
  parameter Real inclination_deg(unit = "deg") = 97.6;
  parameter Real raan_deg(unit = "deg") = 0.0 "Right ascension of the ascending node at the epoch";
  parameter Real arg_periapsis_deg(unit = "deg") = 0.0 "Argument of periapsis at the epoch";
  parameter Real mean_anomaly_deg(unit = "deg") = 0.0 "Mean anomaly at the epoch";
  parameter Real epoch_s(unit = "s") = 0.0 "Epoch of the elements, seconds since J2000";

  parameter Real decay_m_day(unit = "m/d") = 0.0 "Steady fall of the semi-major axis from drag; keep the total far below the air's scale height, about 60 km";

  input Real celestial_time_s(unit = "s") = 0.0 "Celestial time, seconds since J2000";

  output Real orbit_time_s(unit = "s") "Celestial time this state belongs to";
  output Real position_x(unit = "m");
  output Real position_y(unit = "m");
  output Real position_z(unit = "m");
  output Real velocity_x(unit = "m/s");
  output Real velocity_y(unit = "m/s");
  output Real velocity_z(unit = "m/s");
protected
  parameter Real deg = 3.141592653589793/180;
  parameter Real inclination = inclination_deg*deg;
  parameter Real n = sqrt(mu/semi_major_axis^3) "Mean motion, rad/s";
  parameter Real p = semi_major_axis*(1 - eccentricity^2);
  parameter Real k = 1.5*j2*(reference_radius/p)^2*n;
  parameter Real fall = decay_m_day/86400 "Fall of the semi-major axis, m/s";
  Real elapsed "Celestial time since the epoch of the elements, s";
  Real state[6] "Position, m, and velocity, m/s";
equation
  elapsed = celestial_time_s - epoch_s;
  orbit_time_s = celestial_time_s;
  state = LunCo.Orbits.stateFromElements(mu, semi_major_axis - fall*elapsed, eccentricity, inclination,
    raan_deg*deg - k*cos(inclination)*elapsed,
    arg_periapsis_deg*deg + k*(2 - 2.5*sin(inclination)^2)*elapsed,
    mean_anomaly_deg*deg
      + (n + k*sqrt(1 - eccentricity^2)*(1 - 1.5*sin(inclination)^2))*elapsed
      + 0.75*n/semi_major_axis*fall*elapsed^2);
  position_x = state[1];
  position_y = state[2];
  position_z = state[3];
  velocity_x = state[4];
  velocity_y = state[5];
  velocity_z = state[6];
end SecularOrbit;
