within LunCo.Soil;
connector WaterOutlet "Bottom face of a layer: what it passes down in one step"
  output Real water(unit="mm") "Water leaving in one step";
  output Real demand(unit="mm") "Plant demand this layer could not meet in one step";
end WaterOutlet;
