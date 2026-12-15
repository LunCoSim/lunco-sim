model Tank "A tank filled by an inflow, drained through a valve, spilling over its brim"
  parameter Real area(unit = "m2") = 1 "Floor area";
  parameter Real height(unit = "m") = 1.5 "Height of the brim above the floor";
  parameter Real k(unit = "m3/s") = 0.1 "Flow through the fully open valve at the reference level";
  parameter Real levelRef(unit = "m") = 1 "Level at which the open valve passes k";
  parameter Real spillRate(unit = "m2/s") = 2 "Spill flow per metre of water above the brim";
  parameter Real level0(unit = "m") = 0.5 "Level at the start";
  input Real inflow(unit = "m3/s") = 0 "Inflow from the source";
  input Real valve = 0.5 "Valve opening, 0 closed to 1 open";
  output Real level(unit = "m") "Water level above the floor";
  output Real outflow(unit = "m3/s") "Flow through the valve";
  output Real spill(unit = "m3/s") "Flow over the brim";
  output Real overflowing "1 while water spills over the brim, else 0";
initial equation
  level = level0;
equation
  outflow = max(min(valve, 1), 0) * k * sqrt(max(level, 0) / levelRef);
  spill = spillRate * max(level - height, 0);
  area * der(level) = inflow - outflow - spill;
  overflowing = if level > height then 1 else 0;
end Tank;
