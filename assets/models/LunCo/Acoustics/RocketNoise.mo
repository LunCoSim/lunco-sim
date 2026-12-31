within LunCo.Acoustics;
model RocketNoise "Sound of a cluster of rocket engines, and what of it reaches a listener"
  // The jet turns a small share of its power into sound (method of NASA SP-8072, Eldred 1971; efficiency, directivity
  // and spectrum from launches measured since). On its way the sound spreads, arrives late, is raised or lowered in
  // pitch by the motion, and loses its high tones to the air.
  //
  // Not modelled: echoes, wind and layers that bend sound, the flame trench and water at the pad, the shape of single
  // shocks; the vehicle's own is in SonicBoom. Air absorption uses the air halfway between source and listener for the whole way. Only distance and loudness are looked up in the past; the
  // peak frequency and the height of the source are those of now.
  parameter Integer bands = 13;
  parameter Real band_hz[bands] = {2, 4, 8, 16, 31.5, 63, 125, 250, 500, 1000, 2000, 4000, 8000} "Middles of the octave bands (Hz)";
  parameter Real efficiency = 0.0033 "Share of the jet's power that becomes sound: 0.29 to 0.37 % measured at Artemis I (Gee et al. 2023)";
  parameter Real strouhal = 0.02 "Peak frequency times diameter over exhaust speed: about 0.02 for liquid engines";
  parameter Real nozzle_m = 0.65 "Exit radius of one engine (m)";
  parameter Real loudest_deg = 65 "Angle from the jet at which it is loudest: 60 to 70 deg (Gee et al. 2023)";
  parameter Real lobe_deg = 40 "Width of that lobe at 3 dB below its top (Gee et al. 2023) (deg)";
  parameter Real quietest_db = -15 "Least level against the lobe's top, ahead of and behind the jet; assumed (dB)";
  parameter Real ground_db = 3 "Added by the ground at the listener: two paths of equal strength (dB)";
  parameter Real humidity = 60 "Relative humidity; assumed (%)";
  parameter Integer places = 40 "Steps of the past that are kept";
  parameter Real step_s(unit = "s") = 0.25 "Time between them; with `places` it gives the longest travel time that is followed, 10 s: 3.3 km. From further away the sound comes too early";
  input Real engines = 0 "Engines that burn";
  input Real thrust_n = 0 "Their thrust together (N)";
  input Real exhaust_mps = 3236 "Speed of the exhaust: specific impulse times 9.80665 (m/s)";
  input Real place_x_m = 0 "Nozzles (m)";
  input Real place_y_m = 0 "Up (m)";
  input Real place_z_m = 0;
  input Real nose_x = 0 "Direction of the thrust";
  input Real nose_y = 1;
  input Real nose_z = 0;
  input Real listener_x_m = 0;
  input Real listener_y_m = 2;
  input Real listener_z_m = 1000;
  input Real origin_height_m = 0 "Height of the axes' origin above the sea; for a listener that flies along, the vehicle's own height with the vehicle at 0 (m)";
  output Real source_db "Sound power as it leaves the jet (dB re 1 pW)";
  output Real peak_hz "Frequency of most power at the source (Hz)";
  output Real distance_m "To the listener now (m)";
  output Real travel_s "Time that the sound arriving now has travelled (s)";
  output Real pitch "Frequency heard over frequency sent";
  output Real level_db "Sound pressure at the listener, all bands (dB re 20 uPa)";
  output Real level_dba "The same as the ear weighs it (dB(A))";
  output Real pressure_pa "The same as a root mean square (Pa)";
  output Real low_pressure_pa "Of the bands up to 16 Hz, which shake rather than sound (Pa)";
  output Real band_db[bands] "Sound pressure at the listener in each band (dB re 20 uPa)";
protected
  constant Real pi = 3.141592653589793;
  // Mean of the directivity over all directions, so that the lobe does not add power; the sum is over 5 deg steps.
  parameter Real mean_share = sum((10^(max(quietest_db, -3*((5*k - 2.5 - loudest_deg)/(0.5*lobe_deg))^2)/10))*sin((5*k - 2.5)*pi/180) for k in 1:36)*0.5*5*pi/180;
  parameter Real ear_db[bands] = {20*log10(12194^2*band_hz[k]^4/((band_hz[k]^2 + 20.6^2)*sqrt((band_hz[k]^2 + 107.7^2)*(band_hz[k]^2 + 737.9^2))*(band_hz[k]^2 + 12194^2))) + 2 for k in 1:bands} "A weighting (IEC 61672-1)";
  Real air_there[3], air_here[3];
  Real sound_there, sound_here, sound_mps;
  Real power_w, dx, dy, dz, angle, turned;
  Real sent_pa2 "Mean square of pressure at 1 m, sent towards the listener now (Pa2)";
  discrete Real kept_m[places](each start = 1, each fixed = true) "Distances of the past";
  discrete Real kept_pa2[places](each start = 0, each fixed = true) "Sound sent in the past";
  discrete Integer newest(start = 0, fixed = true);
  discrete Integer filled(start = 0, fixed = true);
  discrete Real travel(start = 0, fixed = true), sent_then(start = 0, fixed = true), distance_then(start = 1, fixed = true);
  discrete Real shift(start = 1, fixed = true), heard_hz(start = 1, fixed = true), bands_sum(start = 1, fixed = true), all_pa2(start = 0, fixed = true), ear_pa2(start = 0, fixed = true), low_pa2(start = 0, fixed = true);
  discrete Real band_share[bands](each start = 0, each fixed = true), band_pa2[bands](each start = 0, each fixed = true), air_half[3](each start = 1, each fixed = true);
  Real smooth_pa(start = 0, fixed = true), smooth_low_pa(start = 0, fixed = true), smooth_ear_pa(start = 0, fixed = true);
algorithm
  when sample(0, step_s) then
    newest := if pre(newest) >= places then 1 else pre(newest) + 1;
    filled := min(places, pre(filled) + 1);
    for k in 1:places loop
      kept_m[k] := if k == newest then distance_m else pre(kept_m[k]);
      kept_pa2[k] := if k == newest then sent_pa2 else pre(kept_pa2[k]);
    end for;
    // The sound heard now left when the source was where it was: two rounds of looking back find that moment. Behind a
    // supersonic vehicle's own sound the rounds do not close; what arrives there first is the boom: SonicBoom.
    travel := distance_m/sound_mps;
    travel := LunCo.Acoustics.past(kept_m, newest, filled, travel/step_s)/sound_mps;
    travel := LunCo.Acoustics.past(kept_m, newest, filled, travel/step_s)/sound_mps;
    // Before the start there is nothing to hear. Sound that travels longer than is kept is the oldest that is.
    sent_then := if filled < places and travel > (filled - 1)*step_s then 0 else LunCo.Acoustics.past(kept_pa2, newest, filled, travel/step_s);
    distance_then := max(1, LunCo.Acoustics.past(kept_m, newest, filled, travel/step_s));
    // The step before that moment gives the speed at which the source closed in.
    shift := 1/max(0.3, 1 - (if filled < 5 or travel < step_s then 0 else (distance_then - LunCo.Acoustics.past(kept_m, newest, filled, travel/step_s - 1))/step_s/sound_mps));
    heard_hz := max(0.1, peak_hz)*shift;
    air_half := LunCo.Atmosphere.standardAtmosphere1976(min(119000, max(0, origin_height_m + 0.5*(place_y_m + listener_y_m))));
    bands_sum := 0;
    for k in 1:bands loop
      band_share[k] := LunCo.Acoustics.octaveShare(band_hz[k]/heard_hz);
      bands_sum := bands_sum + band_share[k];
    end for;
    all_pa2 := 0;
    ear_pa2 := 0;
    for k in 1:bands loop
      // Below 1 Pa the path between molecules is longer than most waves here: no sound passes.
      band_pa2[k] := min(1, max(0, air_half[2] - 1)/100)*sent_then/distance_then^2*band_share[k]/bands_sum
        *10^((ground_db - distance_then*LunCo.Acoustics.airAbsorption(band_hz[k], air_half[1], air_half[2], humidity))/10);
      all_pa2 := all_pa2 + band_pa2[k];
      ear_pa2 := ear_pa2 + band_pa2[k]*10^(ear_db[k]/10);
    end for;
    low_pa2 := band_pa2[1] + band_pa2[2] + band_pa2[3] + band_pa2[4];
  end when;
equation
  air_there = LunCo.Atmosphere.standardAtmosphere1976(min(119000, max(0, origin_height_m + place_y_m)));
  air_here = LunCo.Atmosphere.standardAtmosphere1976(min(119000, max(0, origin_height_m + listener_y_m)));
  sound_there = sqrt(1.4*air_there[2]/air_there[3]);
  sound_here = sqrt(1.4*air_here[2]/air_here[3]);
  sound_mps = 0.5*(sound_there + sound_here);
  // Assumed: the share of the jet's power that becomes sound falls with the density of the air that takes it up, so a
  // jet in empty space is silent.
  power_w = efficiency*0.5*max(0, thrust_n)*exhaust_mps*air_there[3]/1.225;
  source_db = 120 + 10*log10(max(1e-12, power_w));
  // Jets that merge sound as one whose area is that of all.
  peak_hz = strouhal*exhaust_mps/(2*nozzle_m*sqrt(max(1, engines)));
  dx = listener_x_m - place_x_m;
  dy = listener_y_m - place_y_m;
  dz = listener_z_m - place_z_m;
  distance_m = max(1, sqrt(dx*dx + dy*dy + dz*dz));
  // The jet leaves against the nose.
  angle = acos(max(-1, min(1, -(dx*nose_x + dy*nose_y + dz*nose_z)/(distance_m*max(1e-9, sqrt(nose_x^2 + nose_y^2 + nose_z^2))))))*180/pi;
  turned = max(quietest_db, -3*((angle - loudest_deg)/(0.5*lobe_deg))^2);
  // Intensity times density and speed of sound at the listener: no air there, no pressure.
  sent_pa2 = power_w/(4*pi)*10^(turned/10)/mean_share*air_here[3]*sound_here;
  travel_s = travel;
  pitch = shift;
  // Between two steps the levels glide.
  der(smooth_pa) = (sqrt(all_pa2) - smooth_pa)/(0.5*step_s);
  der(smooth_low_pa) = (sqrt(low_pa2) - smooth_low_pa)/(0.5*step_s);
  der(smooth_ear_pa) = (sqrt(ear_pa2) - smooth_ear_pa)/(0.5*step_s);
  pressure_pa = smooth_pa;
  low_pressure_pa = smooth_low_pa;
  level_db = 20*log10(max(1e-3, smooth_pa/2e-5));
  level_dba = 20*log10(max(1e-3, smooth_ear_pa/2e-5));
  for k in 1:bands loop
    band_db[k] = 10*log10(max(1e-3, band_pa2[k]/4e-10));
  end for;
end RocketNoise;
