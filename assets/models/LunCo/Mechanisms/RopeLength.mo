within LunCo.Mechanisms;
model RopeLength "Length of the ropes that a platform hangs from, to draw them"
  parameter Real rest_m = 1 "With the platform at the top (m)";
  input Real position = 0 "Measured travel of the platform, down negative (m)";
  output Real length "(m)";
equation
  length = max(0.01, rest_m - position);
end RopeLength;
