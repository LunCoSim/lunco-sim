within LunCo.Orbits;
function stateFromElements "Position and velocity on a closed two-body orbit"
  input Real mu(unit = "m3/s2") "Gravitational parameter of the central body";
  input Real a(unit = "m") "Semi-major axis";
  input Real e "Eccentricity";
  input Real inclination(unit = "rad");
  input Real raan(unit = "rad") "Right ascension of the ascending node";
  input Real arg_periapsis(unit = "rad") "Argument of periapsis";
  input Real mean_anomaly(unit = "rad");
  output Real state[6] "Position x, y, z in m, then velocity x, y, z in m/s";
protected
  Real anomaly "Eccentric anomaly";
  Real along "Position toward periapsis";
  Real across "Position 90 deg ahead of periapsis";
  Real speed "Derivative of the eccentric anomaly times a";
  Real v_along;
  Real v_across;
  Real px, py, pz "Unit vector to periapsis";
  Real qx, qy, qz "Unit vector 90 deg ahead of periapsis";
algorithm
  anomaly := LunCo.Orbits.eccentricAnomaly(mean_anomaly, e);
  along := a*(cos(anomaly) - e);
  across := a*sqrt(1 - e*e)*sin(anomaly);
  speed := sqrt(mu/a)/(1 - e*cos(anomaly));
  v_along := -speed*sin(anomaly);
  v_across := speed*sqrt(1 - e*e)*cos(anomaly);
  px := cos(raan)*cos(arg_periapsis) - sin(raan)*sin(arg_periapsis)*cos(inclination);
  py := sin(raan)*cos(arg_periapsis) + cos(raan)*sin(arg_periapsis)*cos(inclination);
  pz := sin(arg_periapsis)*sin(inclination);
  qx := -cos(raan)*sin(arg_periapsis) - sin(raan)*cos(arg_periapsis)*cos(inclination);
  qy := -sin(raan)*sin(arg_periapsis) + cos(raan)*cos(arg_periapsis)*cos(inclination);
  qz := cos(arg_periapsis)*sin(inclination);
  state := {px*along + qx*across, py*along + qy*across, pz*along + qz*across,
    px*v_along + qx*v_across, py*v_along + qy*v_across, pz*v_along + qz*v_across};
end stateFromElements;
