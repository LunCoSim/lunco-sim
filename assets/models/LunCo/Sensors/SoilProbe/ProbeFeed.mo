within LunCo.Sensors.SoilProbe;
model ProbeFeed "Typed boundary for one ground probe, fed by live serial frames or by the simulated probe"
  parameter Real dry_raw = 800 "Calibration count in dry soil";
  parameter Real wet_raw = 300 "Calibration count in saturated soil";
  input Real simulated = 0 "0 takes the live frames below; 1 takes the simulated probe's frames";
  input Real frame_counts = 0 "Live: payload of the last frame, ADC counts";
  input Real line_id = 0 "Live: identity of the bridge connection; a new value starts a new line";
  input Real line_frames = 0 "Live: frames taken off this line so far, readable or not";
  input Real frame_readable = 0 "Live: 1 when the last frame parsed as a decimal count";
  input Real frame_time_s(unit="s") = 0 "Live: UTC at which the last frame was received, Unix seconds";
  input Real feed_mode = 0 "Live: 0 unavailable, 2 live bench, 3 recorded, 4 field";
  input Real watering_seq = 0 "New value marks a watering event (live and simulated)";
  input Real epoch_unix_s(unit="s") = 0 "Simulated: UTC of simulation time zero, Unix seconds";
  input Real fault_missed = 0 "Simulated: 1 while frames arrive corrupted";
  input Real fault_stale = 0 "Simulated: 1 while the board prints no frames";
  output Real wetness = feed.moisture;
  output Real sequence = feed.sample_seq;
  output Real watering = watering_seq;
  output Real mode = if simulated > 0.5 then 1 else feed_mode;
  output Real valid = feed.sample_valid;
  output Real source_time_s = feed.sample_time_s;
  output Real raw_counts = feed.frame_counts "Payload of the last frame on the line, ADC counts";
  output Real frames_seen = feed.frames_seen "Line frame count at the bridge's last read";
  LunCo.Soil.WateringDose watered(watering = watering_seq, active = simulated);
  LunCo.Soil.LayeredColumn soil(step_time = 0.5, initial_content = 0.1017,
    irrigation = watered.irrigation) "Soil at the probe, dry at the start";
  LunCo.Soil.MoistureSensor sensor(water_content = soil.surface_content);
  LunCo.Sensors.SoilProbe.AnalogProbeOutput probe(response = sensor.response);
  LunCo.Sensors.SoilProbe.AnalogReadSketch sketch(a0_volts = probe.a0_volts,
    powered = 1 - fault_stale);
  LunCo.Sensors.SoilProbe.SerialFeed feed(dry_raw = dry_raw, wet_raw = wet_raw);
equation
  feed.frame_counts = if simulated > 0.5 then sketch.frame_counts else frame_counts;
  feed.line_frames = if simulated > 0.5 then sketch.frames_sent else line_frames;
  feed.frame_readable = if simulated > 0.5 then 1 - fault_missed else frame_readable;
  feed.frame_time_s = if simulated > 0.5 then epoch_unix_s + time else frame_time_s;
  feed.line_source = if simulated > 0.5 then -1 else line_id;
end ProbeFeed;
