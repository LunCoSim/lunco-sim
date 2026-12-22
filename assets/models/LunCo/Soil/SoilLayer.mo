within LunCo.Soil;
model SoilLayer "Water held in one soil layer"
  parameter Real step_time(unit="s", min=1e-3) = 86400 "Time between updates";
  parameter Real thickness(unit="mm", min=1e-3) = 300 "Layer thickness";
  parameter Real field_capacity(unit="m3/m3") = 0.311 "Water content it keeps after draining";
  parameter Real wilting_point(unit="m3/m3") = 0.207 "Water content below which plants take nothing";
  parameter Real saturation(unit="m3/m3") = 0.45 "Water content with every pore full";
  parameter Real initial_content(unit="m3/m3") = 0.27 "Water content at the start";
  parameter Real drainage_time(unit="s", min=1e-3) = 1800
    "Time constant for water above field capacity to drain; a longer step drains it all";
  LunCo.Soil.WaterInlet top "Water and demand from above";
  LunCo.Soil.WaterOutlet bottom "Drainage and unmet demand to the layer below";
  discrete Real storage(unit="mm", start=initial_content*thickness, fixed=true) "Water held";
  discrete Real taken(unit="mm", start=0, fixed=true) "Water plants took in the last step";
  output Real water_content(unit="m3/m3") = storage/thickness "Water content";
protected
  Real wet(unit="mm") "Water present before plants and drainage";
  Real used(unit="mm") "Water plants take this step";
  Real left(unit="mm") "Water present before drainage";
equation
  wet = pre(storage) + top.water;
  used = min(top.demand, max(0, wet - wilting_point*thickness));
  left = wet - used;
  // Pores hold no more than saturation; the rest above field capacity leaves over time.
  bottom.water = max(0, left - saturation*thickness)
    + max(0, min(left, saturation*thickness) - field_capacity*thickness)*min(1, step_time/drainage_time);
  bottom.demand = top.demand - used;
algorithm
  when sample(step_time, step_time) then
    storage := left - bottom.water;
    taken := used;
  end when;
end SoilLayer;
