within LunCo.GNC.Examples;
model GatedLandings "Three landings: on the point below, on a point 100 m to the side, and with too little thrust"
  LunCo.GNC.Examples.LanderInFlight nominal;
  LunCo.GNC.Examples.LanderInFlight divert(pad_z = 100);
  // One engine of four gives 400 N against a weight of 810 N: this landing must end hard.
  LunCo.GNC.Examples.LanderInFlight weak(failed = 3);
  output Real nominal_phase = nominal.guidance.phase_out;
  output Real nominal_touch_mps = nominal.guidance.touch_speed_mps;
  output Real nominal_miss_m = nominal.guidance.miss_m;
  output Real nominal_tilt_deg = nominal.guidance.tilt_deg;
  output Real nominal_time_s = nominal.guidance.touch_time_s;
  output Real nominal_left_kg = nominal.engines.propellant_kg;
  output Real divert_phase = divert.guidance.phase_out;
  output Real divert_touch_mps = divert.guidance.touch_speed_mps;
  output Real divert_miss_m = divert.guidance.miss_m;
  output Real divert_tilt_deg = divert.guidance.tilt_deg;
  output Real divert_time_s = divert.guidance.touch_time_s;
  output Real weak_phase = weak.guidance.phase_out;
  output Real weak_touch_mps = weak.guidance.touch_speed_mps;
  annotation(experiment(StartTime = 0, StopTime = 80, Interval = 0.1));
end GatedLandings;
