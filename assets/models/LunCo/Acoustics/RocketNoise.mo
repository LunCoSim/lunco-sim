within LunCo.Acoustics;
model RocketNoise "Sound of a rocket's engines and body, and what of it reaches a listener"
  // The jet turns a small share of its power into sound (method of NASA SP-8072, Eldred 1971; efficiency, directivity
  // and spectrum from launches measured since). On its way the sound spreads, arrives late, is raised or lowered in
  // pitch by the motion, and loses its high tones to the air.
  //
  // Two more things push the air: the hot gas that the engines add to it, and the body that drives it aside. Such a push
  // is heard as it changes, `wave_pa`: density of air taken out, the pressure of a simple source is the change of its
  // flow over 4 pi times the distance (Lighthill 1952). Nothing in it knows of a bang or a boom. Engines that light
  // change the flow of gas at once: that is the ignition bang. A stage that slows down through the speed of sound on its
  // way to the listener has the push of a long time arrive in one moment: that is the sonic boom.
  //
  // Not modelled: echoes, wind and layers that bend sound, the flame trench and water at the pad, a front that gets
  // steeper on its way. Air absorption uses the air halfway between source and listener for the whole way. The peak
  // frequency and the height of the source are those of now.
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
  parameter Real gas_push = 7 "Air that a kilogram of exhaust drives aside at the air's pressure (kg): 370 J/(kg.K) and 1570 K after expansion to sea level, against 287 J/(kg.K) and 288 K";
  parameter Real length_m(unit = "m") = 0 "Vehicle, along its nose; 0: only its engines are heard";
  parameter Real drag_m2(unit = "m2") = 64 "Drag coefficient times cross-section; Super Heavy: 64 m2 across, coefficient 1 assumed";
  parameter Real body_push = 3.2 "Push of the body against drag over speed, which is what its wake carries; set so that a stage that falls as Super Heavy does gives the 340 Pa measured 9.7 km from its first catch (Gee et al. 2024)";
  parameter Real ground_gain = 2 "Pressure of `wave_pa` at hard ground against that in free air";
  parameter Integer places = 40 "Moments to come in each of the five parts of the ring that keeps them";
  parameter Real step_s(unit = "s") = 0.05 "Length of a moment; with five times `places` it gives the longest travel time that is followed, 10 s: 3.3 km. Sound from further away is not heard";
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
  output Real wave_pa "Slow pressure waves at the listener now: engines that start, stop or burn unevenly, and the body, with its boom (Pa)";
  output Real shaking_pa "What shakes things at the listener: low tones and slow waves together (Pa)";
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
  Real flow_kgs "Air that the engines' gas drives aside (kg/s)";
  discrete Real wake_kgs(start = 0, fixed = true) "Air that the body drives aside (kg/s)";
  Real along, carried;
  SoundOnItsWay part_1(places = places, before = 0, all = 5*places, step_s = step_s, now_at = now_at, from = from, to = to, along = body_steps, sends = sends, past = past, gas = flow_kgs/far_m, body = wake_kgs/far_m, noise = sent_pa2/far_m^2, distance_m = far_m);
  SoundOnItsWay part_2(places = places, before = 1*places, all = 5*places, step_s = step_s, now_at = now_at, from = from, to = to, along = body_steps, sends = sends, past = past, gas = flow_kgs/far_m, body = wake_kgs/far_m, noise = sent_pa2/far_m^2, distance_m = far_m);
  SoundOnItsWay part_3(places = places, before = 2*places, all = 5*places, step_s = step_s, now_at = now_at, from = from, to = to, along = body_steps, sends = sends, past = past, gas = flow_kgs/far_m, body = wake_kgs/far_m, noise = sent_pa2/far_m^2, distance_m = far_m);
  SoundOnItsWay part_4(places = places, before = 3*places, all = 5*places, step_s = step_s, now_at = now_at, from = from, to = to, along = body_steps, sends = sends, past = past, gas = flow_kgs/far_m, body = wake_kgs/far_m, noise = sent_pa2/far_m^2, distance_m = far_m);
  SoundOnItsWay part_5(places = places, before = 4*places, all = 5*places, step_s = step_s, now_at = now_at, from = from, to = to, along = body_steps, sends = sends, past = past, gas = flow_kgs/far_m, body = wake_kgs/far_m, noise = sent_pa2/far_m^2, distance_m = far_m);
  discrete Real now_at(start = 0, fixed = true) "Place in the ring of the moment that is heard now";
  discrete Real filled(start = 0, fixed = true);
  discrete Real travel(start = 0, fixed = true) "In steps";
  discrete Real sends(start = 0, fixed = true) "0 until the speeds are known, which is after a start and after source or listener was put elsewhere; then 1";
  discrete Real known(start = 0, fixed = true) "Steps since then, up to 20";
  discrete Real way(start = 0, fixed = true) "Travel without the jitter of places that come in ticks and pictures: line through the last steps";
  discrete Real long_now(start = 0, fixed = true), body_steps(start = 0, fixed = true) "Steps that sound needs along the body; now, and as a mean of ten steps";
  discrete Real seen(start = 0, fixed = true) "Mean travel of the last two steps";
  discrete Real off(start = 0, fixed = true) "The last places against that line";
  discrete Real far_m(start = 1, fixed = true) "Distance along that line (m)";
  discrete Real past(start = 0, fixed = true) "Moments of the time before the start that arrive in each moment; 0 but for one step";
  discrete Real closing(start = 0, fixed = true) "Speed at which the sound's way gets shorter, against that of sound";
  discrete Real step_x(start = 0, fixed = true), step_y(start = 0, fixed = true), step_z(start = 0, fixed = true);
  discrete Real from(start = 0, fixed = true) "First arrival of what was sent since the last step, in steps from now";
  discrete Real to(start = 1, fixed = true) "Last arrival";
  discrete Real sum_push(start = 0, fixed = true), sum_noise(start = 0, fixed = true), sum_time(start = 0, fixed = true), sum_way(start = 0, fixed = true);
  discrete Real was_x(start = 0, fixed = true), was_y(start = 0, fixed = true), was_z(start = 0, fixed = true);
  discrete Real vx(start = 0, fixed = true), vy(start = 0, fixed = true), vz(start = 0, fixed = true);
  discrete Real wave(start = 0, fixed = true);
  discrete Real distance_then(start = 1, fixed = true);
  discrete Real shift(start = 1, fixed = true), heard_hz(start = 1, fixed = true), bands_sum(start = 1, fixed = true), all_pa2(start = 0, fixed = true), ear_pa2(start = 0, fixed = true), low_pa2(start = 0, fixed = true);
  discrete Real band_share[bands](each start = 0, each fixed = true), band_pa2[bands](each start = 0, each fixed = true), air_half[3](each start = 1, each fixed = true);
  Real smooth_pa(start = 0, fixed = true), smooth_low_pa(start = 0, fixed = true), smooth_ear_pa(start = 0, fixed = true);
equation
  when sample(0, step_s) then
    now_at = if pre(now_at) > 5*places - 0.5 then 1 else pre(now_at) + 1;
    filled = min(20, pre(filled) + 1);
    step_x = if pre(filled) < 1 then 0 else (place_x_m - pre(was_x))/step_s;
    step_y = if pre(filled) < 1 then 0 else (place_y_m - pre(was_y))/step_s;
    step_z = if pre(filled) < 1 then 0 else (place_z_m - pre(was_z))/step_s;
    was_x = place_x_m;
    was_y = place_y_m;
    was_z = place_z_m;
    // What was sent since the last step arrives between the arrivals of its two ends, whichever comes first.
    travel = distance_m/sound_mps/step_s;
    // Nothing flies faster than 20 km/s here: a greater change is a camera or a vehicle that was put elsewhere.
    known = if filled < 1.5 or abs(travel - pre(travel))*sound_mps > 20000 or step_x^2 + step_y^2 + step_z^2 > 4e8 then 0 else min(20, pre(known) + 1);
    // Means of up to ten steps: the places come in the scene's ticks, two or three of them to a step.
    vx = if known < 0.5 then 0 else pre(vx) + (step_x - pre(vx))/min(10, known);
    vy = if known < 0.5 then 0 else pre(vy) + (step_y - pre(vy))/min(10, known);
    vz = if known < 0.5 then 0 else pre(vz) + (step_z - pre(vz))/min(10, known);
    long_now = along/step_s;
    body_steps = if known < 1.5 then long_now else pre(body_steps) + (0.5*(long_now + pre(long_now)) - pre(body_steps))/min(10, known);
    // At 30 pictures a second a camera that a script moves is late in every other step: the mean of two has none of it.
    seen = if known < 1.5 then travel else 0.5*(travel + pre(travel));
    // Least squares: how much a new place moves a line through n places, and how much it turns it.
    off = if known < 1.5 then 0 else seen - (pre(way) - pre(closing));
    way = if known < 1.5 then travel else seen - off + off*(4*known - 2)/(known*(known + 1));
    closing = if known < 1.5 then 0 else pre(closing) - off*6/(known*(known + 1));
    far_m = max(1, way*step_s*sound_mps);
    wake_kgs = if length_m > 0 then body_push*0.5*air_there[3]*sqrt(vx^2 + vy^2 + vz^2)*drag_m2 else 0;
    sends = if known < 9.5 then 0 else 1;
    // A scene that starts in flight does not start the flight: what it does then, it has done before.
    past = if known > 9.5 and known < 10.5 and filled < 18 and abs(closing) < 0.8 and way + length_m/sound_mps/step_s < 5*places - 2 then 1/(1 - closing) else 0;
    from = max(0, min(way, pre(way) - 1));
    to = max(max(way, pre(way) - 1), from + 1e-3);
    sum_push = part_1.push_now + part_2.push_now + part_3.push_now + part_4.push_now + part_5.push_now;
    sum_noise = part_1.noise_now + part_2.noise_now + part_3.noise_now + part_4.noise_now + part_5.noise_now;
    sum_time = part_1.sent_now + part_2.sent_now + part_3.sent_now + part_4.sent_now + part_5.sent_now;
    sum_way = part_1.way_now + part_2.way_now + part_3.way_now + part_4.way_now + part_5.way_now;
    wave = if known < 10.5 then 0 else ground_gain*carried*(sum_push - pre(sum_push))/(4*pi*step_s);
  end when;
  // Loudness and tones, from what the block above has added up.
  when sample(0, step_s) then
    // Seconds sent for each second heard is how much higher the sound is.
    shift = if sum_time > 0.01 then max(0.3, min(3.3, sum_time)) else 1;
    distance_then = if sum_time > 0.01 then max(1, sum_way/sum_time) else max(1, distance_m);
    heard_hz = max(0.1, peak_hz)*shift;
    air_half = LunCo.Atmosphere.standardAtmosphere1976(min(119000, max(0, origin_height_m + 0.5*(place_y_m + listener_y_m))));
    for k in 1:bands loop
      band_share[k] = LunCo.Acoustics.octaveShare(band_hz[k]/heard_hz);
      // Below 1 Pa the path between molecules is longer than most waves here: no sound passes.
      band_pa2[k] = min(1, max(0, air_half[2] - 1)/100)*sum_noise*band_share[k]/bands_sum
        *10^((ground_db - distance_then*LunCo.Acoustics.airAbsorption(band_hz[k], air_half[1], air_half[2], humidity))/10);
    end for;
    bands_sum = sum(band_share[k] for k in 1:bands);
    all_pa2 = sum(band_pa2[k] for k in 1:bands);
    ear_pa2 = sum(band_pa2[k]*10^(ear_db[k]/10) for k in 1:bands);
    low_pa2 = band_pa2[1] + band_pa2[2] + band_pa2[3] + band_pa2[4];
  end when;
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
  travel_s = distance_then/sound_mps;
  pitch = shift;
  // As with the noise, thin air takes up less of the push. On the way down into denser air the pressure of a wave grows
  // with the root of density times speed of sound.
  flow_kgs = gas_push*max(0, thrust_n)/exhaust_mps*air_there[3]/1.225;
  along = length_m*abs(dx*nose_x + dy*nose_y + dz*nose_z)/(distance_m*max(1e-9, sqrt(nose_x^2 + nose_y^2 + nose_z^2)))/sound_mps;
  carried = min(1, max(0, air_here[2] - 1)/100)*sqrt(air_here[3]*sound_here/max(1e-9, air_there[3]*sound_there));
  wave_pa = wave;
  shaking_pa = sqrt(smooth_low_pa^2 + wave^2);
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
