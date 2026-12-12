within LunCo.Sensors.SoilProbe;
model ProbeFeed "Typed boundary for one ground probe, fed live or by the simulated probe"
  input Real simulated = 0 "0 takes the live bridge inputs below; 1 takes the simulated probe";
  input Real moisture = 0 "Live: relative wetness index in [0,1]";
  input Real sample_seq = 0 "Live: monotonic sample sequence within a cycle";
  input Real watering_seq = 0 "New value marks a watering event (live and simulated)";
  input Real feed_mode = 0 "Live: 0 unavailable, 1 synthetic replay, 2 live bench, 3 recorded, 4 field";
  input Real sample_valid = 0 "Live: 1 for a current valid sample";
  input Real sample_time_s = 0 "Live: sample UTC as Unix seconds";
  input Real epoch_unix_s(unit="s") = 0 "Simulated: UTC of simulation time zero, Unix seconds";
  input Real fault_missed = 0 "Simulated: 1 while frames arrive corrupted";
  input Real fault_stale = 0 "Simulated: 1 while no frames arrive";
  output Real wetness;
  output Real sequence;
  output Real watering;
  output Real mode;
  output Real valid;
  output Real source_time_s;
  output Real raw_counts = sketch.frame_counts "Simulated: last frame payload, ADC counts";
  LunCo.Sensors.SoilProbe.SoilWaterStore soil(watering_seq = watering_seq, active = simulated);
  LunCo.Sensors.SoilProbe.MoistureSensor sensor(wetness = soil.wetness);
  LunCo.Sensors.SoilProbe.AnalogProbeOutput probe(response = sensor.response);
  LunCo.Sensors.SoilProbe.AnalogReadSketch sketch(a0_volts = probe.a0_volts);
  LunCo.Sensors.SoilProbe.SerialFeed feed(frame_counts = sketch.frame_counts,
    frames_sent = sketch.frames_sent, epoch_unix_s = epoch_unix_s,
    fault_missed = fault_missed, fault_stale = fault_stale);
equation
  wetness = if simulated > 0.5 then feed.moisture else moisture;
  sequence = if simulated > 0.5 then feed.sample_seq else sample_seq;
  watering = watering_seq;
  mode = if simulated > 0.5 then 1 else feed_mode;
  valid = if simulated > 0.5 then feed.sample_valid else sample_valid;
  source_time_s = if simulated > 0.5 then feed.sample_time_s else sample_time_s;
end ProbeFeed;
