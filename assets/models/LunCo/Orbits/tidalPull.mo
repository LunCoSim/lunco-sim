within LunCo.Orbits;
function tidalPull "Acceleration a distant body gives a spacecraft relative to the central body"
  input Real mu(unit = "m3/s2") "Gravitational parameter of the distant body";
  input Real body[3](each unit = "m") "Distant body, from the central body";
  input Real craft[3](each unit = "m") "Spacecraft, from the central body";
  output Real acceleration[3](each unit = "m/s2");
protected
  Real q "Battin's variable";
  Real f "((body/apart)^3 - 1), without subtracting two nearly equal numbers";
  Real apart "Distance between spacecraft and body";
algorithm
  // The body pulls the spacecraft and the central body almost equally. Battin's
  // form gives the small difference without losing its digits.
  apart := sqrt((body[1] - craft[1])^2 + (body[2] - craft[2])^2 + (body[3] - craft[3])^2);
  q := (craft[1]*(craft[1] - 2*body[1]) + craft[2]*(craft[2] - 2*body[2])
    + craft[3]*(craft[3] - 2*body[3]))/(body[1]^2 + body[2]^2 + body[3]^2);
  f := q*(3 + q*(3 + q))/(1 + (1 + q)^1.5);
  acceleration := {-mu/apart^3*(craft[1] + f*body[1]), -mu/apart^3*(craft[2] + f*body[2]),
    -mu/apart^3*(craft[3] + f*body[3])};
end tidalPull;
