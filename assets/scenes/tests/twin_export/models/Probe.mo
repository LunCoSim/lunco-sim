model Probe "Shared with the Twin"
  Real x(start = 1, fixed = true);
equation
  der(x) = 0;
end Probe;
