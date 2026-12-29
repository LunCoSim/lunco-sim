within LunCo.Effects;
model VacuumDust
  "What engines do to loose ground where there is no air: pressure, soil lifted, and the sheet of dust it leaves as"
  // Exhaust in vacuum spreads as from a point, its density falling with the square of the distance and as cos^k of
  // the angle (Roberts 1963). Where its momentum flux passes a threshold it lifts soil, in proportion to rho*v^2
  // (the form of Metzger 2024), but never more than the gas has push to carry away. Nothing holds the dust up or
  // back: when the engines stop, the sheet leaves from the middle outwards at the speed of its grains.
  //
  // Two groups of engines: `axis_*` on the vehicle's axis, and `ring_*` in a ring round it. Leave the group that a
  // vehicle has not at zero thrust. When a hull stands between a high ring and the ground below, the gas comes down in
  // a ring round the vehicle and a second cloud forms under it; ring_ground_m, ring_gain_m and ring_scale_m are fits to
  // a gas simulation of that vehicle. Left at 0 there is no such ring and no cloud.
  //
  // Assumed or fitted numbers, not measured here: threshold_pa (dust then starts at about 14 m under a lander with
  // 1.6 kN of thrust, for which NASA's cameras saw it at 14 to 17 m, NTRS 20250007176, and at about 40 m under 13 kN);
  // erosion_kg_s_n, carried and slowed. The mass of soil may be wrong by several times either way. No crater, no gas
  // soaking into the ground, no soil that hits the vehicle.
  constant Real pi = 3.14159265358979;
  parameter Real axis_above_m = 0.6 "Exit of the engines on the axis above the feet (m)";
  parameter Real ring_above_m = 0.6 "Exits of the ring of engines above the feet (m)";
  parameter Real threshold_pa = 8 "Pressure at which soil starts to move (Pa)";
  parameter Real erosion_kg_s_n = 0.053 "Soil lifted per newton of exhaust above the threshold (kg/(s.N))";
  parameter Real grain_radius_m = 35e-6 "Mean grain (m)";
  parameter Real grain_density = 3000 "(kg/m3)";
  parameter Real carried = 0.35 "Share of the thrust that ends as push of the dust along the ground: half of the gas's own";
  parameter Real slowed = 0.65 "Speed of the grains against that in gas which carries no load";
  parameter Real ring_ground_m = 0 "Radius of the ring where gas meets the ground, with the feet down (m)";
  parameter Real ring_gain_m = 0 "How much wider it is from high up (m)";
  parameter Real ring_scale_m = 10 "Height over which it widens (m)";
  parameter Real hull_above_m = 3 "Hull's base above the feet (m)";
  parameter Real cloud_from_m = 36 "Height below which gas swirls against the hull (m)";
  parameter Real settle_s = 0.9 "Time in which the cloud under the ship falls or leaves (s)";
  parameter Real grain_drag = 2 "Drag coefficient in thin gas";
  input Real axis_n = 0;
  input Real ring_n = 0;
  input Real axis_spread = 3;
  input Real ring_spread = 3;
  input Real exit_mps = 3200;
  input Real height_m = 1000 "Feet above the ground (m)";
  output Real pressure_pa "On the ground under the ship (Pa)";
  output Real source_m "Radius within which soil is lifted (m)";
  output Real erosion_kg_s "Soil leaving (kg/s)";
  output Real eroded_kg "Soil gone so far (kg)";
  output Real grain_mps "Speed at which the grains leave (m/s)";
  output Real sheet_kg_s "Soil flying off in the sheet (kg/s)";
  output Real cloud_kg_s "Soil feeding the cloud under the ship, dying away after the engines (kg/s)";
  output Real ring_m "Radius where the gas comes down and parts: outwards, and in under the ship (m)";
  output Real base_m "Hull's base above the ground (m)";
  output Real front_m "How far the first grains have come (m)";
  output Real tail_m "How far the last ones have (m)";
  output Real axis_height_m "Engines on the axis above the ground (m)";
  output Real ring_height_m "Ring of engines above the ground (m)";
  Real gone(start = 0, fixed = true);
  Real front(start = 0, fixed = true);
  Real tail(start = 0, fixed = true);
  Real sheet(start = 0, fixed = true);
  Real speed(start = 200, fixed = true);
  Real cloud(start = 0, fixed = true);
  Real ring(start = 0, fixed = true);
protected
  Real h, hr, hn, pr, pn, share, k, thick, x, push, free, under;
equation
  h = max(0, height_m);
  hr = h + axis_above_m;
  hn = h + ring_above_m;
  axis_height_m = hr;
  ring_height_m = hn;
  pr = max(0, axis_n)*(axis_spread + 2)/(2*pi*hr^2);
  pn = max(0, ring_n)*(ring_spread + 2)/(2*pi*hn^2);
  pressure_pa = pr + pn;
  k = (pr*axis_spread + pn*ring_spread)/(pressure_pa + 1e-6);
  thick = (pr*hr + pn*hn)/(pressure_pa + 1e-6);
  // cos of the angle at which the flux has fallen to the threshold, and the share of the exhaust inside it.
  share = (threshold_pa/max(threshold_pa, pressure_pa))^(1/(k + 4));
  source_m = thick*sqrt(max(0, 1/share^2 - 1));
  push = max(0, axis_n) + max(0, ring_n);
  free = erosion_kg_s_n*push*(1 - share^(k + 2));
  erosion_kg_s = free/(1 + free*speed/(carried*push + 1));
  der(gone) = erosion_kg_s;
  eroded_kg = gone;
  // Grains are dragged along over a path as long as the engine is high: v^2 = 2 a L, never past the gas.
  x = sqrt(0.75*grain_drag*pressure_pa/exit_mps^2*thick/(grain_density*grain_radius_m) + 1e-9);
  der(speed) = ((if erosion_kg_s > 0.01 then max(50, slowed*exit_mps*x/(1 + x)) else speed) - speed)/0.1;
  grain_mps = speed;
  // Under the ship gas from all sides meets, turns up and swirls against the hull's base, once that is within 35 m or so.
  base_m = h + hull_above_m;
  under = min(1, 1000*(ring_ground_m + ring_gain_m))*pn/(pressure_pa + 1e-6)*min(1, max(0, (cloud_from_m - h)/12))*min(1, 0.2 + 0.4*h);
  der(cloud) = if erosion_kg_s*under > cloud then (erosion_kg_s*under - cloud)/0.25 else (erosion_kg_s*under - cloud)/settle_s;
  cloud_kg_s = max(0, cloud);
  der(ring) = (pn/(pressure_pa + 1e-6)*(ring_ground_m + ring_gain_m*(1 - exp(-h/ring_scale_m))) - ring)/0.15;
  ring_m = ring;
  der(sheet) = if erosion_kg_s > 0.01 then (erosion_kg_s - sheet)/0.1 elseif tail > 940 then -sheet/0.1 else 0;
  der(front) = if erosion_kg_s > 0.01 then (if front < 1000 then speed else 0) elseif tail > 940 then -front/0.1 else 0;
  // Nothing holds the dust up or back: once the engines stop, the sheet leaves from the middle outwards.
  // Engines that light again fill the gap from the middle.
  der(tail) = if erosion_kg_s > 0.01 then -tail/0.05 elseif front > 1 and tail < 1000 then speed else 0;
  sheet_kg_s = max(0, sheet);
  front_m = front;
  tail_m = tail;
end VacuumDust;
