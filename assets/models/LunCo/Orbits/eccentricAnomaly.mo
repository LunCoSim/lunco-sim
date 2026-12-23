within LunCo.Orbits;
function eccentricAnomaly "Solve Kepler's equation M = E - e*sin(E) by Newton iteration"
  input Real mean_anomaly(unit = "rad");
  input Real eccentricity "0 <= e < 1";
  output Real anomaly(unit = "rad") "Eccentric anomaly";
algorithm
  // The starting point of Danby converges for every closed orbit.
  anomaly := mean_anomaly + 0.85*eccentricity*(if sin(mean_anomaly) >= 0 then 1 else -1);
  for k in 1:12 loop
    anomaly := anomaly - (anomaly - eccentricity*sin(anomaly) - mean_anomaly)
      /(1 - eccentricity*cos(anomaly));
  end for;
end eccentricAnomaly;
