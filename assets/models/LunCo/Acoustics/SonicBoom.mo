within LunCo.Acoustics;
model SonicBoom "The boom of a vehicle that has flown faster than sound, as a listener on the ground hears it"
  // A vehicle that comes closer faster than sound overtakes the sound that it makes. The moment at which it closes in at
  // just the speed of sound sends the sound that arrives first, and with it all that was made round then: the boom. Every
  // vehicle that slows down on its way to the listener has such a moment; one that flies away has none. RocketNoise is
  // what follows.
  //
  // Strength: Carlson's simplified method (NASA TP-1122, 1978), with a shape factor from measurements.
  // Not modelled: wind and layers that bend the way, a focused boom, echoes. Close to the speed of sound the shocks have
  // not fully formed; `nearest_m` stands for that.
  parameter Real length_m(unit = "m") = 71 "Of the vehicle: Super Heavy";
  parameter Real shape = 0.1375 "Carlson's shape factor; gives the 340 Pa measured 9.7 km from the first catch of Super Heavy (Gee et al. 2024)";
  parameter Real nearest_m(unit = "m") = 6000 "Closer than this the boom gets no stronger: measured ones level off near the pad (Anderson 2026); the distance is assumed";
  parameter Real ground_gain = 2 "Pressure at hard ground against that of the wave in free air: between 1.9 and 2";
  parameter Real stretch = 1.3 "Duration over the time in which the vehicle flies its own length; assumed. Measured booms of boosters do not get longer with distance (Anderson 2026)";
  parameter Real middle = 0.3 "Third shock, between the two at the ends, against them: boosters with grid fins have one (Gee et al. 2024); its strength is assumed";
  parameter Real middle_at = 0.5 "Its place in the signal, 0 to 1; assumed";
  parameter Real step_s(unit = "s") = 0.05 "Time between two looks at the distance";
  input Real place_x_m = 0 "Vehicle (m)";
  input Real place_y_m = 0 "Up (m)";
  input Real place_z_m = 0;
  input Real listener_x_m = 0;
  input Real listener_y_m = 2;
  input Real listener_z_m = 1000;
  input Real origin_height_m = 0 "Height of the axes' origin above the sea (m)";
  input Real noise_pa = 0 "Slow part of the engines' sound at the listener, for `shaking_pa` (Pa)";
  output Real closing_mach "Speed at which the vehicle comes closer over that of sound; above 1 its sound is overtaken";
  output Real peak_pa "Jump of the first shock at the listener, of the boom that is on its way or has passed; 0 before there is one (Pa)";
  output Real peak_db "The same as a level (dB re 20 uPa)";
  output Real duration_s "From the first shock to the last (s)";
  output Real arrives_s "Time until the boom arrives; 0 if none is on its way (s)";
  output Real heard "1 from the arrival of the boom on; a later boom takes its place";
  output Real since_s "Time since it arrived (s)";
  output Real pressure_pa "Pressure of the boom at the listener now (Pa)";
  output Real shaking_pa "What shakes things at the listener: noise and boom together (Pa)";
protected
  Real air_there[3], air_here[3], sound_there, sound_mps, distance_m;
  discrete Real was_m(start = 0, fixed = true), was_x(start = 0, fixed = true), was_y(start = 0, fixed = true), was_z(start = 0, fixed = true);
  discrete Real looks(start = 0, fixed = true), closing(start = 0, fixed = true), mach(start = 0, fixed = true);
  discrete Real made(start = 0, fixed = true) "1 at the look at which the boom sets out";
  discrete Real arrival(start = -1, fixed = true) "Time of arrival; -1: none";
  discrete Real jump(start = 0, fixed = true), lasts(start = 1, fixed = true);
  Real share "Part of the signal that has passed";
equation
  when sample(0, step_s) then
    looks = min(9, pre(looks) + 1);
    closing = if pre(looks) < 0.5 then 0 else (pre(was_m) - distance_m)/step_s/sound_mps;
    mach = if pre(looks) < 0.5 then 0 else sqrt((place_x_m - pre(was_x))^2 + (place_y_m - pre(was_y))^2 + (place_z_m - pre(was_z))^2)/step_s/sound_there;
    made = if pre(looks) > 1.5 and pre(closing) > 1 and closing <= 1 and air_there[2] > 1 then 1 else 0;
    arrival = if made > 0.5 then time + distance_m/sound_mps else pre(arrival);
    jump = if made > 0.5 then ground_gain*sqrt(air_there[2]*air_here[2])*max(0.02, mach^2 - 1)^0.125*(length_m/max(nearest_m, distance_m))^0.75*shape else pre(jump);
    lasts = if made > 0.5 then stretch*length_m/max(1, mach*sound_there) else pre(lasts);
    was_m = distance_m;
    was_x = place_x_m;
    was_y = place_y_m;
    was_z = place_z_m;
  end when;
  air_there = LunCo.Atmosphere.standardAtmosphere1976(min(119000, max(0, origin_height_m + place_y_m)));
  air_here = LunCo.Atmosphere.standardAtmosphere1976(min(119000, max(0, origin_height_m + listener_y_m)));
  sound_there = sqrt(1.4*air_there[2]/air_there[3]);
  sound_mps = 0.5*(sound_there + sqrt(1.4*air_here[2]/air_here[3]));
  distance_m = max(1, sqrt((listener_x_m - place_x_m)^2 + (listener_y_m - place_y_m)^2 + (listener_z_m - place_z_m)^2));
  closing_mach = closing;
  peak_pa = jump;
  peak_db = 20*log10(max(1e-3, jump/2e-5));
  duration_s = lasts;
  arrives_s = if arrival > time then arrival - time else 0;
  heard = if arrival >= 0 and time >= arrival then 1 else 0;
  since_s = if heard > 0.5 then time - arrival else 0;
  // The pressure jumps up, sinks evenly to as much below that of the air, and jumps back; a third shock stands between.
  share = since_s/lasts;
  pressure_pa = if heard > 0.5 and share < 1 then jump*(1 - (2 + middle)*share + (if share > middle_at then middle else 0)) else 0;
  shaking_pa = sqrt(noise_pa^2 + pressure_pa^2);
end SonicBoom;
