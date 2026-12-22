within LunCo.Soil;
model LayeredColumn "Soil profile as layers that drain into each other"
  extends LunCo.Soil.PartialSoil;
  parameter Integer layers(min=1) = 3 "Number of layers";
  parameter Real thickness[layers](each unit="mm") = {50, 100, 150} "Layer thicknesses, top first";
  parameter Real field_capacity[layers](each unit="m3/m3") = {0.315, 0.313, 0.308}
    "Water content each layer keeps after draining";
  parameter Real wilting_point[layers](each unit="m3/m3") = {0.204, 0.208, 0.207}
    "Water content below which plants take nothing";
  parameter Real saturation(unit="m3/m3") = 0.45 "Water content with every pore full";
  parameter Real initial_content(unit="m3/m3") = 0.27 "Water content at the start";
  parameter Real drainage_time(unit="s", min=1e-3) = 1800 "Time constant for drainage above field capacity";
  LunCo.Soil.SoilLayer layer[layers](each step_time=step_time, thickness=thickness,
    field_capacity=field_capacity, wilting_point=wilting_point, each saturation=saturation,
    each initial_content=initial_content, each drainage_time=drainage_time);
equation
  layer[1].top.water = entering;
  layer[1].top.demand = wanted;
  for i in 2:layers loop
    connect(layer[i - 1].bottom, layer[i].top);
  end for;
  leaving = layer[layers].bottom.water;
  missing = layer[layers].bottom.demand;
  storage = sum(layer.storage);
  water_content = storage/sum(thickness);
  surface_content = layer[1].water_content;
  storage_start = initial_content*sum(thickness);
  available = sum(max(0, layer[i].storage - wilting_point[i]*thickness[i]) for i in 1:layers);
  capacity = sum((field_capacity[i] - wilting_point[i])*thickness[i] for i in 1:layers);
end LayeredColumn;
