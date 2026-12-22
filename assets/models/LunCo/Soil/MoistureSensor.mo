within LunCo.Soil;
model MoistureSensor "Sensing element: soil water content as the probe responds to it"
  parameter Real dry_content(unit="m3/m3") = 0 "Water content that reads fully dry";
  parameter Real wet_content(unit="m3/m3") = 0.45 "Water content that reads fully wet";
  parameter Real response_exponent(unit="1", min=0.1) = 1 "Shape of the dry-to-wet response; 1 is linear";
  parameter Real drift_per_hour(unit="1/h") = 0 "Calibration drift of the response per hour";
  input Real water_content(unit="m3/m3") "Water content of the soil around the probe";
  output Real wetness(unit="1") = max(0, min(1, (water_content - dry_content)/(wet_content - dry_content)))
    "Relative wetness, 0 dry to 1 wet";
  output Real response(unit="1") = max(0, min(1, wetness^response_exponent + drift_per_hour*time/3600))
    "Normalised element response, 0 dry to 1 wet";
end MoistureSensor;
