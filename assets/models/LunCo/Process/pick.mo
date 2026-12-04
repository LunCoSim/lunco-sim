within LunCo.Process;
function pick "Value at a whole-number index held as a Real, 0 when the index is outside"
  // One loop per lookup. A nested sum over all pairs of an array costs the simulator
  // thousands of small functions; look values up with pick instead.
  input Real x[:];
  input Real index;
  output Real y;
algorithm
  y := 0;
  for i in 1:size(x, 1) loop
    if abs(index - i) < 0.5 then
      y := x[i];
    end if;
  end for;
end pick;
