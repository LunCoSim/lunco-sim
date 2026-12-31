within LunCo.Acoustics;
model GroundShake "Shaking that a jet sends through the ground to a place some way off, and the gas that blows past it"
  // A jet that meets the ground presses on it with the ship's thrust. High up the push is spread over a wide, soft
  // patch; close to the ground over a small one, and then it can shake the soil fast. Waves slower than a patch's own
  // crossing time get out, faster ones cancel, so the shaking grows and quickens as the ship comes down.
  //
  // Near the push the ground moves as an elastic half-space under a point load (Boussinesq); beyond the length of a
  // wave the motion runs along the surface and falls with the root of the distance (Rayleigh wave). Not modelled:
  // layers and echoes in the ground, engines that hit it one by one, the touch of the legs.
  parameter Real shear_mps = 60 "Speed of shear waves in the top soil; default for the Moon: with the 104 to 114 m/s of pressure waves found by Apollo 14 and 16, and a Poisson ratio of 0.25. Wet sand on Earth: about 200 (m/s)";
  parameter Real soil_kgm3 = 1700 "Soil (kg/m3)";
  parameter Real poisson = 0.25;
  parameter Real quality = 50 "Waves lose 1/e of their strength over this number of cycles over pi; assumed";
  parameter Real rough = 0.05 "Unsteady part of the push on the ground, root mean square; assumed";
  parameter Real spread = 0.45 "Growth of the jet's radius with the distance: about 0.45 in vacuum for most of the push, 0.1 in air";
  parameter Real core_m = 1e9 "In air: length after which the jet mixes away (m). In vacuum it does not";
  parameter Real jet_m = 4 "Radius of the ring of engines (m)";
  parameter Real sheet = 0.15 "Thickness of the gas along the ground against the distance; assumed";
  parameter Real gas_rough = 0.15 "Unsteady part of that gas's push; assumed";
  parameter Integer places = 40 "Steps of the past that are kept";
  parameter Real step_s(unit = "s") = 0.25 "Time between them; with `places` it gives the longest travel time that is followed, 10 s";
  input Real thrust_n = 0 "Engines pointing down (N)";
  input Real height_m = 1000 "Nozzles above the ground (m)";
  input Real distance_m = 150 "From under the ship to the place, along the ground (m)";
  output Real patch_m "Radius of the ground pressed on (m)";
  output Real ground_pressure_pa "Mean pressure on it (Pa)";
  output Real shake_hz "Fastest shaking the patch sends out (Hz)";
  output Real travel_s "Time of the wave on its way (s)";
  output Real ground_m "Motion of the ground at the place, root mean square (m)";
  output Real ground_mps2 "Its acceleration, root mean square (m/s2)";
  output Real gas_pa "Unsteady push of the gas that blows past the place, root mean square (Pa)";
protected
  constant Real pi = 3.141592653589793;
  parameter Real wave_mps = 0.92*shear_mps "Surface wave";
  parameter Real stiff_pa = soil_kgm3*shear_mps^2;
  Real reach "Share of the push that arrives at the ground";
  Real sent "Motion for the distance and the wave now, before the way (m)";
  Real wave, r;
  discrete Real kept_m[places](each start = 0, each fixed = true) "Motion sent in the past";
  discrete Real kept_mps2[places](each start = 0, each fixed = true);
  discrete Integer newest(start = 0, fixed = true), filled(start = 0, fixed = true);
  discrete Real then_m(start = 0, fixed = true), then_mps2(start = 0, fixed = true);
  Real smooth_m(start = 0, fixed = true), smooth_mps2(start = 0, fixed = true);
algorithm
  when sample(0, step_s) then
    newest := if pre(newest) >= places then 1 else pre(newest) + 1;
    filled := min(places, pre(filled) + 1);
    for k in 1:places loop
      kept_m[k] := if k == newest then sent else pre(kept_m[k]);
      kept_mps2[k] := if k == newest then sent*(2*pi*shake_hz)^2 else pre(kept_mps2[k]);
    end for;
    // Before the start the ground is still. A wave that travels longer than is kept is the oldest that is.
    then_m := if filled < places and travel_s > (filled - 1)*step_s then 0 else LunCo.Acoustics.past(kept_m, newest, filled, travel_s/step_s);
    then_mps2 := if filled < places and travel_s > (filled - 1)*step_s then 0 else LunCo.Acoustics.past(kept_mps2, newest, filled, travel_s/step_s);
  end when;
equation
  patch_m = jet_m + spread*max(0, height_m);
  reach = 1/(1 + (max(0, height_m)/core_m)^2);
  ground_pressure_pa = reach*max(0, thrust_n)/(pi*patch_m^2);
  shake_hz = wave_mps/(2*pi*patch_m);
  r = max(patch_m, distance_m);
  wave = wave_mps/(2*pi*shake_hz) "Length of the wave over 2 pi: the patch's radius";
  sent = rough*reach*max(0, thrust_n)*(1 - poisson)/(2*pi*stiff_pa)/sqrt(r*min(r, wave))*exp(-pi*shake_hz*r/(quality*wave_mps));
  travel_s = distance_m/wave_mps;
  // Between two steps the shaking glides.
  der(smooth_m) = (then_m - smooth_m)/(0.5*step_s);
  der(smooth_mps2) = (then_mps2 - smooth_mps2)/(0.5*step_s);
  ground_m = smooth_m;
  ground_mps2 = smooth_mps2;
  // All the push turns outwards along the ground, in a sheet that thickens with the distance.
  gas_pa = gas_rough*reach*max(0, thrust_n)/(2*pi*r*sheet*r);
end GroundShake;
