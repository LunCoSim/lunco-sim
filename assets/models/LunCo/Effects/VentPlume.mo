within LunCo.Effects;
model VentPlume "Cold gas that a vent blows into damp air: a jet that the passing air bends, white with fog until enough air is mixed in"
  // The gas is colder than the air can be without losing its water: where the two mix, fog forms, as ColdWallFog works
  // it out for a cold wall. In a jet the water has only a moment to gather, so its drops are finer than those of a
  // natural fog and stop more light for the same water: 3 water/(2 density of water x radius of a drop). A jet that takes in air grows by momentum first and by the stream that carries it away
  // later; both give the share of gas at a radius r: 1/(1 + push r + sweep r^2). The fog ends at the share `thin`.
  // The bend is that of a jet in a cross stream: height y = 1.6 bend^(2/3) x^(1/3) at the distance x downstream,
  // with bend = sqrt(momentum of the jet/(density speed^2)).
  //
  // Axes: Y out of the vent. A vent on the side of a hull with its long axis on Y can take the air in the hull's axes:
  // set `on_hull` and the place round the hull, and turn the component by (180 - around_deg, 0, 90) degrees.
  // Not modelled: droplets of propellant, the weight of the cold gas, and the hull's own wake.
  parameter Real speed_mps(unit = "m/s") = 250 "Speed of the gas at the vent: near that of sound in cold methane or oxygen";
  parameter Real gas_k(unit = "K") = 120 "Its temperature: a little above the boiling points of oxygen and methane";
  parameter Real drop_um(unit = "um") = 2 "Radius of a drop: assumed; a natural fog has some 10 um";
  parameter Real on_hull = 0 "1: the air is given in the axes of a hull; 0: in the vent's own";
  parameter Real around_deg(unit = "deg") = 0 "Place of the vent round the hull, from X towards Z";
  parameter Real valve_s(unit = "s") = 0.4 "Time in which the plume builds and dies";
  input Real flow_kgs(unit = "kg/s") = 0 "Gas that leaves the vent";
  input Real air_k(unit = "K") = 295.15;
  input Real humidity = 0.65 "Relative humidity of the air";
  input Real air_pressure_pa(unit = "Pa") = 101325;
  input Real stream_x(unit = "m/s") = 0 "Air that passes, the way it moves";
  input Real stream_y(unit = "m/s") = 0;
  input Real stream_z(unit = "m/s") = 0;
  output Real fog_per_m(unit = "1/m") "Light lost in each metre of the thickest fog";
  output Real thin "Share of gas in the mix below which there is no fog";
  output Real push_per_m(unit = "1/m") "Air that the jet's own momentum takes in";
  output Real sweep_per_m2(unit = "1/m2") "Air that the stream brings";
  output Real bend_m(unit = "m") "Length over which the stream bends the jet";
  output Real lee_x "Way of the stream along the surface round the vent, of length 1";
  output Real lee_z;
  output Real way_sin "Way of the pattern along the plume, as an angle that turns once in 1024 m";
  output Real way_cos;
protected
  constant Real pi = 3.141592653589793;
  LunCo.Effects.ColdWallFog mix(wall_k = gas_k, wetted = 1, air_k = air_k, humidity = humidity, air_pressure_pa = air_pressure_pa) "Fog of the same gas and air";
  Real leaving(unit = "kg/s", start = 0, fixed = true);
  Real way(unit = "m", start = 0, fixed = true);
  Real sx, sz, past, density, present;
equation
  assert(speed_mps > 0 and gas_k >= 20 and valve_s > 0 and drop_um > 0, "VentPlume requires a gas that moves, at 20 K or more, and a positive valve time and drop radius");
  der(leaving) = (max(0, flow_kgs) - leaving)/valve_s;
  present = noEvent(if leaving > 0.05 then 1 else 0);
  density = air_pressure_pa/(287.05*air_k);
  sx = if on_hull > 0.5 then stream_y else stream_x;
  sz = if on_hull > 0.5 then stream_x*sin(around_deg*pi/180) - stream_z*cos(around_deg*pi/180) else stream_z;
  past = sqrt(sx^2 + sz^2 + 0.01);
  lee_x = sx/past;
  lee_z = sz/past;
  fog_per_m = present*1.5*mix.water_g_m3/drop_um;
  thin = max(0.01, 1 - max(1e-9, mix.edge)^(1/7));
  push_per_m = sqrt(pi*max(1e-4, density)*speed_mps/max(0.05, leaving));
  sweep_per_m2 = pi*density*past/max(0.05, leaving);
  bend_m = min(200, sqrt(max(0.05, leaving)*speed_mps/(max(1e-4, density)*past^2)));
  der(way) = max(8, past);
  way_sin = sin(2*pi*way/1024);
  way_cos = cos(2*pi*way/1024);
end VentPlume;
