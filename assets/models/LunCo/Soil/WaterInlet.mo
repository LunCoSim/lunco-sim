within LunCo.Soil;
connector WaterInlet "Top face of a layer: what comes down in one step"
  input Real water(unit="mm") "Water entering in one step";
  input Real demand(unit="mm") "Plant demand still to be met in one step";
end WaterInlet;
