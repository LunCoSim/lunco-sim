within LunCo.Orbits;
function sunPosition "The Sun from Earth, in Earth's equatorial frame of the date"
  input Real time_s(unit = "s") "Celestial time, seconds since J2000";
  output Real position[3](each unit = "m");
protected
  // Low-precision series of Montenbruck and Gill, Satellite Orbits, 3.3.2: good to
  // about one arcminute, which is far more than the pull on an orbit needs.
  constant Real deg = 3.141592653589793/180;
  Real centuries;
  Real obliquity(unit = "rad");
  Real anomaly(unit = "rad");
  Real longitude(unit = "rad") "Ecliptic longitude from the equinox of the date";
  Real distance(unit = "m");
algorithm
  centuries := time_s/86400/36525;
  obliquity := (23.43929 - 0.0130042*centuries)*deg;
  anomaly := (357.5256 + 35999.049*centuries)*deg;
  longitude := (280.460 + 36000.771*centuries
    + (6892*sin(anomaly) + 72*sin(2*anomaly))/3600)*deg;
  distance := (149.619 - 2.499*cos(anomaly) - 0.021*cos(2*anomaly))*1e9;
  position := {distance*cos(longitude), distance*sin(longitude)*cos(obliquity),
    distance*sin(longitude)*sin(obliquity)};
end sunPosition;
