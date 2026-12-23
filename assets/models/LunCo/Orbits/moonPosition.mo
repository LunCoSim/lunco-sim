within LunCo.Orbits;
function moonPosition "The Moon from Earth, in Earth's equatorial frame of the date"
  input Real time_s(unit = "s") "Celestial time, seconds since J2000";
  output Real position[3](each unit = "m");
protected
  // Low-precision series of Montenbruck and Gill, Satellite Orbits, 3.3.2: good to
  // several arcminutes and 500 km, a few parts in a thousand of the Moon's pull.
  constant Real deg = 3.141592653589793/180;
  Real centuries;
  Real obliquity(unit = "rad");
  Real l(unit = "rad") "Mean anomaly of the Moon";
  Real s(unit = "rad") "Mean anomaly of the Sun";
  Real f(unit = "rad") "Moon's mean distance from its node";
  Real d(unit = "rad") "Moon's mean elongation from the Sun";
  Real longitude(unit = "rad") "Ecliptic longitude from the equinox of the date";
  Real latitude(unit = "rad") "Ecliptic latitude";
  Real distance(unit = "m");
  Real x, y, z "Ecliptic position";
algorithm
  centuries := time_s/86400/36525;
  obliquity := (23.43929 - 0.0130042*centuries)*deg;
  l := (134.96292 + 477198.86753*centuries)*deg;
  s := (357.52543 + 35999.04944*centuries)*deg;
  f := (93.27283 + 483202.01873*centuries)*deg;
  d := (297.85027 + 445267.11135*centuries)*deg;
  longitude := (218.31617 + 481269.27808*centuries + (22640*sin(l) + 769*sin(2*l)
    - 4586*sin(l - 2*d) + 2370*sin(2*d) - 668*sin(s) - 412*sin(2*f)
    - 212*sin(2*l - 2*d) - 206*sin(l + s - 2*d) + 192*sin(l + 2*d)
    - 165*sin(s - 2*d) + 148*sin(l - s) - 125*sin(d) - 110*sin(l + s)
    - 55*sin(2*f - 2*d))/3600)*deg;
  latitude := (18520*sin(longitude - (218.31617 + 481269.27808*centuries)*deg + f
    + (412*sin(2*f) + 541*sin(s))/3600*deg) - 526*sin(f - 2*d) + 44*sin(l + f - 2*d)
    - 31*sin(f - l - 2*d) - 25*sin(f - 2*l) - 23*sin(s + f - 2*d) + 21*sin(f - l)
    + 11*sin(f - s - 2*d))/3600*deg;
  distance := (385000 - 20905*cos(l) - 3699*cos(2*d - l) - 2956*cos(2*d) - 570*cos(2*l)
    + 246*cos(2*l - 2*d) - 205*cos(s - 2*d) - 171*cos(l + 2*d) - 152*cos(l + s - 2*d))*1000;
  x := distance*cos(latitude)*cos(longitude);
  y := distance*cos(latitude)*sin(longitude);
  z := distance*sin(latitude);
  position := {x, y*cos(obliquity) - z*sin(obliquity), y*sin(obliquity) + z*cos(obliquity)};
end moonPosition;
