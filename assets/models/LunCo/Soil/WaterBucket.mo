within LunCo.Soil;
model WaterBucket "Soil profile as one store (FAO-56 bucket)"
  extends LunCo.Soil.PartialSoil;
  parameter Real depth(unit="mm", min=1e-3) = 300 "Soil depth";
  parameter Real field_capacity(unit="m3/m3") = 0.311 "Water content it keeps after draining";
  parameter Real wilting_point(unit="m3/m3") = 0.207 "Water content below which plants take nothing";
  parameter Real saturation(unit="m3/m3") = 0.45 "Water content with every pore full";
  parameter Real initial_content(unit="m3/m3") = 0.27 "Water content at the start";
  parameter Real drainage_time(unit="s", min=1e-3) = 1800 "Time constant for drainage above field capacity";
  LunCo.Soil.SoilLayer layer(step_time=step_time, thickness=depth, field_capacity=field_capacity,
    wilting_point=wilting_point, saturation=saturation, initial_content=initial_content,
    drainage_time=drainage_time);
equation
  layer.top.water = entering;
  layer.top.demand = wanted;
  leaving = layer.bottom.water;
  missing = layer.bottom.demand;
  storage = layer.storage;
  water_content = layer.water_content;
  surface_content = layer.water_content;
  storage_start = initial_content*depth;
  available = max(0, layer.storage - wilting_point*depth);
  capacity = (field_capacity - wilting_point)*depth;
end WaterBucket;
