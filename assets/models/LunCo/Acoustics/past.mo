within LunCo.Acoustics;
function past "Value that was kept some steps ago, between two kept values if need be"
  input Real kept[:] "Values in a ring: the newest at `newest`, the one before it one place lower";
  input Integer newest;
  input Integer filled "How many places hold a value";
  input Real steps "How long ago, in steps";
  output Real value;
protected
  Integer n = size(kept, 1);
  Real back;
  Integer whole;
  Integer near;
  Integer far;
algorithm
  back := max(0.0, min(filled - 1.0, steps));
  whole := min(max(filled - 2, 0), integer(floor(back)));
  near := newest - whole;
  if near < 1 then
    near := near + n;
  end if;
  far := near - 1;
  if far < 1 then
    far := far + n;
  end if;
  value := if filled < 2 then kept[near] else kept[near] + (back - whole)*(kept[far] - kept[near]);
end past;
