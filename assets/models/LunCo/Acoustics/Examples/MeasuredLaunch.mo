within LunCo.Acoustics.Examples;
model MeasuredLaunch "A launch against what was measured at Artemis I, and its sound in space"
  // Artemis I, Kellison and Gee 2023 (JASA Express Letters 3, 113601) and Kellison et al. 2024 (AIAA 2024-3033):
  // sound power 202.4 dB; largest level 137 +- 2 dB at 1.43 km; bands peak between 10 and 20 Hz.
  parameter Real thrust_n = 39.1e6 "SLS at liftoff, 8.8 million pounds";
  parameter Real exhaust_mps = 2670 "Mean of its boosters and core engines, weighted by thrust; assumed";
  Real height_m(start = 5, fixed = true), climb(start = 0, fixed = true);
  LunCo.Acoustics.RocketNoise launch(nozzle_m = 3.0, engines = 1, thrust_n = if time < 1 then 0 else thrust_n, exhaust_mps = exhaust_mps,
    place_y_m = height_m, listener_z_m = 1430);
  LunCo.Acoustics.RocketNoise space(engines = 6, thrust_n = 1.5e7, exhaust_mps = 3600, place_y_m = 119000, listener_y_m = 119000, listener_z_m = 100);
  output Real source_db(start = 0, fixed = true) "Largest sound power so far";
  output Real loudest_db(start = 0, fixed = true) "Largest level at the listener so far";
  output Real level_db = launch.level_db;
  output Real level_dba = launch.level_dba;
  output Real peak_hz = launch.peak_hz;
  output Real travel_s = launch.travel_s;
  output Real space_db = space.level_db;
  output Real arrived_s(start = 0, fixed = true) "Time before the first sound arrived";
equation
  der(source_db) = max(0, launch.source_db - source_db)*20;
  der(height_m) = climb;
  der(climb) = if time < 1 then 0 else 4.5;
  der(loudest_db) = max(0, launch.level_db - loudest_db)*20;
  der(arrived_s) = if loudest_db < 60 then 1 else 0;
  annotation(experiment(StartTime = 0, StopTime = 40, Interval = 0.05));
end MeasuredLaunch;
