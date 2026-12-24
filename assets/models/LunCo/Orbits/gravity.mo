within LunCo.Orbits;
function gravity "Acceleration of gravity around an oblate body"
  input Real mu(unit = "m3/s2") "Gravitational parameter of the body";
  input Real j2 "Second zonal harmonic; 0 for a point mass";
  input Real reference_radius(unit = "m") "Equatorial radius j2 refers to";
  input Real x(unit = "m") "Position from the body's centre; +Z is the pole";
  input Real y(unit = "m");
  input Real z(unit = "m");
  output Real acceleration[3](each unit = "m/s2") "Along x, y and z";
protected
  Real radius;
  Real pull "Point-mass acceleration per metre of position, 1/s2";
  Real bulge "Strength of the j2 term, dimensionless";
  Real polar "(z/radius)^2";
algorithm
  // The axes may turn with the body or not: the field is the same about its pole.
  radius := sqrt(x*x + y*y + z*z);
  pull := mu/radius^3;
  bulge := 1.5*j2*(reference_radius/radius)^2;
  polar := (z/radius)^2;
  acceleration := {-pull*x*(1 + bulge*(1 - 5*polar)),
    -pull*y*(1 + bulge*(1 - 5*polar)),
    -pull*z*(1 + bulge*(3 - 5*polar))};
end gravity;
