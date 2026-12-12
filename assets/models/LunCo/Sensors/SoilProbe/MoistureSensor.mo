within LunCo.Sensors.SoilProbe;
model MoistureSensor "Sensing element: soil wetness as the probe responds to it"
  parameter Real response_exponent(min=0.1) = 1 "Shape of the dry-to-wet response; 1 is linear";
  parameter Real drift_per_hour = 0 "Calibration drift of the response, wetness units per hour";
  input Real wetness "Soil wetness, 0 to 1";
  output Real response = max(0, min(1, max(0, min(1, wetness))^response_exponent + drift_per_hour*time/3600))
    "Normalised element response, 0 dry to 1 wet";
end MoistureSensor;
