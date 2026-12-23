within LunCo.Orbits;

// Newton's law, integrated on the celestial clock. The solver runs on simulation
// time, so every derivative is multiplied by the celestial seconds that pass per
// simulation second. Use SecularOrbit for very fast clocks: one simulation tick at
// 100 000 times is a quarter of a low orbit.
//
// The elements here describe the first instant, while those of SecularOrbit are
// averages over an orbit. With j2 the same numbers give the same plane, but
// periods up to about ten seconds apart in low orbit.
//
// The nominal values tell the solver the size of a state, so its tolerance does not
// become finer than a floating-point metre where a coordinate passes through zero.
model OrbitDynamics "Motion under gravity, oblateness and applied acceleration"
  extends LunCo.Icons.Orbit;

  parameter Real mu(unit = "m3/s2") = 3.986004418e14 "Gravitational parameter, default Earth";
  parameter Real j2 = 1.08262668e-3 "Second zonal harmonic, default Earth; 0 for a point mass";
  parameter Real reference_radius(unit = "m") = 6378137.0 "Equatorial radius j2 refers to";
  parameter Real semi_major_axis(unit = "m") = 6928137.0;
  parameter Real eccentricity = 0.0;
  parameter Real inclination_deg(unit = "deg") = 97.6;
  parameter Real raan_deg(unit = "deg") = 0.0 "Right ascension of the ascending node at the start";
  parameter Real arg_periapsis_deg(unit = "deg") = 0.0 "Argument of periapsis at the start";
  parameter Real mean_anomaly_deg(unit = "deg") = 0.0 "Mean anomaly at the start";

  input Real celestial_time_s(unit = "s") = 0.0 "Celestial time, seconds since J2000; read once, at the start";
  input Real celestial_rate = 1.0 "Celestial seconds per simulation second";
  input Real acceleration_x(unit = "m/s2") = 0.0 "Thrust, drag or other acceleration, inertial X";
  input Real acceleration_y(unit = "m/s2") = 0.0 "Applied acceleration, inertial Y";
  input Real acceleration_z(unit = "m/s2") = 0.0 "Applied acceleration, inertial Z";

  output Real orbit_time_s(unit = "s") "Celestial time this state belongs to";
  output Real position_x(unit = "m", nominal = 1e7);
  output Real position_y(unit = "m", nominal = 1e7);
  output Real position_z(unit = "m", nominal = 1e7);
  output Real velocity_x(unit = "m/s", nominal = 1e4);
  output Real velocity_y(unit = "m/s", nominal = 1e4);
  output Real velocity_z(unit = "m/s", nominal = 1e4);
  output Real radius(unit = "m") "Distance from the centre of the body";
protected
  parameter Real deg = 3.141592653589793/180;
  Real start_time(nominal = 1e9) "Celestial time of the first state, s";
  Real elapsed(nominal = 1e4) "Celestial time integrated since then, s";
  Real pull "Point-mass acceleration per metre of position, 1/s2";
  Real bulge "Strength of the j2 term, dimensionless";
  Real polar "(z/radius)^2";
  Real first[6] "State the elements describe: position, m, and velocity, m/s";
initial equation
  start_time = celestial_time_s;
  elapsed = 0;
  position_x = first[1];
  position_y = first[2];
  position_z = first[3];
  velocity_x = first[4];
  velocity_y = first[5];
  velocity_z = first[6];
equation
  first = LunCo.Orbits.stateFromElements(mu, semi_major_axis, eccentricity,
    inclination_deg*deg, raan_deg*deg, arg_periapsis_deg*deg, mean_anomaly_deg*deg);
  der(start_time) = 0;
  der(elapsed) = celestial_rate;
  // Integrating the elapsed time keeps the solver's relative tolerance away from
  // the eight hundred million seconds since J2000.
  orbit_time_s = start_time + elapsed;
  radius = sqrt(position_x^2 + position_y^2 + position_z^2);
  pull = mu/radius^3;
  bulge = 1.5*j2*(reference_radius/radius)^2;
  polar = (position_z/radius)^2;
  der(position_x) = celestial_rate*velocity_x;
  der(position_y) = celestial_rate*velocity_y;
  der(position_z) = celestial_rate*velocity_z;
  der(velocity_x) = celestial_rate*(acceleration_x - pull*position_x*(1 + bulge*(1 - 5*polar)));
  der(velocity_y) = celestial_rate*(acceleration_y - pull*position_y*(1 + bulge*(1 - 5*polar)));
  der(velocity_z) = celestial_rate*(acceleration_z - pull*position_z*(1 + bulge*(3 - 5*polar)));
end OrbitDynamics;
