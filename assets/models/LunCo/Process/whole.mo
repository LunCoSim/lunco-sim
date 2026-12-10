within LunCo.Process;
function whole "Integer part of a value that is whole up to rounding"
  // Keep floor and mod of clocked values inside a function. Rumoca has kept a stale
  // integer part when such an expression stood directly in an equation.
  input Real a;
  output Real y;
algorithm
  y := floor(a + 1e-6);
end whole;
