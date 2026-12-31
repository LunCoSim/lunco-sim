within LunCo.Acoustics.Examples;
model PublishedLimits "The hull model as a Falcon 9 and as a Starship, beside the limits that SpaceX's guides give for a payload"
  // Falcon User's Guide, September 2021: slow shaking along the hull up to 0.5 g at 5 Hz and 0.8 g at 20 Hz, across it 0.5 g
  // (figures 4-3 and 4-4); fast shaking 5.13 g root
  // mean square, sound 137.6 dB in a fairing without blankets. Starship Users Guide, revision 1.0, 2020: 137.7 dB.
  // The limits hold inside, at the payload, and cover every flight. This model gives one flight, on the outside.
  // Each vehicle twice: just after liftoff and at the largest air load. Falcon's hull is aluminium.
  model Vehicle
    extends HullVibration;
    output Real shaking_g(start = 0, fixed = true) "Largest slow shaking so far (g)";
  equation
    // The engines start at once here, which rings the hull: count only when that is over.
    der(shaking_g) = if time < 30 then 0 else max(0, hull_g - shaking_g)*200;
  end Vehicle;
  Vehicle falcon(length_m = 70, hull_radius_m = 1.83, wall_m = 0.005, stiffness_pa = 7e10, steel_kgm3 = 2700, camera_m = 55, nozzle_m = 0.46, engines = 9, thrust_n = 7.686e6, exhaust_mps = 2770, mass_kg = 540000);
  Vehicle falcon_q(length_m = 70, hull_radius_m = 1.83, wall_m = 0.005, stiffness_pa = 7e10, steel_kgm3 = 2700, camera_m = 55, nozzle_m = 0.46, engines = 9, thrust_n = 6.5e6, exhaust_mps = 2950, mass_kg = 380000, dynamic_pressure_pa = 30000, air_pressure_pa = 20000);
  Vehicle starship(length_m = 124.4, camera_m = 110, engines = 33, thrust_n = 6.36e7, mass_kg = 4329000);
  Vehicle starship_q(length_m = 124.4, camera_m = 110, engines = 33, thrust_n = 6.65e7, mass_kg = 3221000, dynamic_pressure_pa = 35800, air_pressure_pa = 24700);
  output Real falcon_shaking_g = max(falcon.shaking_g, falcon_q.shaking_g) "Guide: at most 0.5";
  output Real falcon_fast_g = max(falcon.vibration_g, falcon_q.vibration_g) "Guide: at most 5.13";
  output Real falcon_sound_db = max(falcon.wall_db, falcon_q.wall_db) "Guide: at most 137.6 inside";
  output Real starship_shaking_g = max(starship.shaking_g, starship_q.shaking_g);
  output Real starship_fast_g = max(starship.vibration_g, starship_q.vibration_g);
  output Real starship_sound_db = max(starship.wall_db, starship_q.wall_db) "Guide: at most 137.7 inside";
  annotation(experiment(StopTime = 60, Interval = 0.02));
end PublishedLimits;
