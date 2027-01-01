within LunCo.Propulsion;
model ClusterPlume "Shape of the exhaust of a cluster of engines, from the gas at the nozzles and the air round it, for a picture of the flame"
  // All engines burn alike: the chamber's pressure follows from their mean thrust. The gas expands from the chamber
  // without loss; from there on these are textbook relations, each with its source below. In the air the jets of the
  // engines are taken to merge into one that carries the area of all. In space there is no such jet: use the gas at the
  // exit, `fan_power` and `veil_m`.
  // Wire `engines`, `thrust_n` and `thrust_full_n` to LunCo.Propulsion.UnsteadyCluster, and the flame flickers with the
  // sound and the shaking. PlumePhotometry has the light of one nozzle, from its thrust and flow.
  // The model puts no force on anything. Not modelled: burning of the exhaust with the air, engines of two kinds in one
  // cluster, and the shape of the ground under the flame.
  // The engine of the defaults is an example in round numbers, a large methane engine with a nozzle for sea level.
  parameter Real nozzle_below_m(unit = "m") = 0 "Nozzles below the point whose height is `ground_m`";
  parameter Real engine_vacuum_n(unit = "N") = 2.5e6 "Thrust of one engine at full throttle in vacuum; an example";
  parameter Real engine_sea_level_n(unit = "N") = 2.3e6 "The same at sea level; an example";
  parameter Real chamber_pa(unit = "Pa") = 3.0e7 "Pressure in the chamber at full throttle; an example";
  parameter Real gamma = 1.2 "Ratio of specific heats of the exhaust: usual for methane and oxygen";
  parameter Real exit_mach = 4.0 "Mach number at the nozzle's exit, which the exit's area over the throat's fixes (supersonicExitMach); an example";
  parameter Real chamber_k(unit = "K") = 3600 "Temperature in the chamber: usual for methane and oxygen";
  parameter Real gas_constant(unit = "J/(kg.K)") = 370 "Of the exhaust: 8314.5 over a mean molar mass of 22.5, for methane and oxygen";
  parameter Real nozzle_m(unit = "m") = 0.6 "Exit radius of one engine; an example";
  parameter Real stream_share = 0.5 "Share of the stream's dynamic pressure that presses on the plume, a mean over its side and front; assumed";
  parameter Real glow_lengths = 1.3 "Length of the flame that shows, in lengths of the supersonic core; by eye from films of launches";
  parameter Real burn_off_s(unit = "s") = 3 "Time for which gas left in the engines burns under them once the last has stopped; by eye from films of landings";
  parameter Real ground_share = 0.5 "Of the flame's length left where it meets the ground, the share that shows along the ground; by eye";
  parameter Real frozen = 0.01 "Share of the exhaust, nearly half of it water, that freezes to grains; assumed, the same as in ColdGasJet";
  parameter Real grain_m(unit = "m") = 1e-6 "Radius of a grain; assumed";
  input Real engines = 0 "Engines that burn";
  input Real thrust_n(unit = "N") = 0 "Their thrust together";
  input Real thrust_full_n(unit = "N") = 0 "Thrust that the grains' `veil_m` stands for";
  input Real air_pressure_pa(unit = "Pa") = 101325 "Pressure of the air round the engines";
  input Real stream_pa(unit = "Pa") = 0 "Dynamic pressure of the air that streams past: it presses on the plume too";
  input Real ground_m(unit = "m") = 1e6 "Height above the ground";
  output Real throttle "Chamber pressure against its full value, from 0.2 to 1.2";
  output Real pressure_ratio "Pressure of the gas at the exit against the air's: below 1 the air squeezes the jet, above 1 the jet spreads";
  output Real jet_mach "Mach number of the gas once it has the air's pressure";
  output Real widen "Radius of the jet at the air's pressure against its radius at the exit";
  output Real radius_m(unit = "m") "Radius of the merged jet at the air's pressure";
  output Real spread_deg(unit = "deg") "Turn of the jet's edge at the nozzle's lip, outwards positive";
  output Real cell_m(unit = "m") "Spacing of the shock diamonds in one engine's jet";
  output Real core_m(unit = "m") "Length of the merged jet's supersonic core";
  output Real length_m(unit = "m") "Length of the flame that shows";
  output Real exit_pa(unit = "Pa") "Pressure of the gas at an engine's exit";
  output Real exit_k(unit = "K") "Its temperature";
  output Real exit_mps(unit = "m/s") "Its speed";
  output Real exit_kgm3(unit = "kg/m3") "Its density";
  output Real fan_power "How the density falls beside the axis in free space: as this power of the cosine of the angle";
  output Real veil_m(unit = "m") "Light that the frozen part of the exhaust stops per metre on the axis, times the square of the distance: the law of grainVeil, as for gas jets";
  output Real shock_m(unit = "m") "Distance below the nozzles at which the air stops the free expansion of the merged jet";
  output Real barrel_m(unit = "m") "Largest radius of the merged jet before the air turns it back";
  output Real glow "Light of the gas at the exit against that at full throttle";
  output Real nozzle_height_m(unit = "m") "Height of the nozzles above the ground";
  output Real splash_m(unit = "m") "Radius of the flame that spreads over the ground";
  output Real burn_off "Fire of the gas left in the engines after the last has stopped: near 1 as it stops, fading to 0";
protected
  Real warm(start = 0, fixed = true) "Follows the burning engines up at once and down slowly";
  Real burning, chamber, air, area_exit, turn_exit, turn_jet;
  Real jet[4] "Mach number, radius, shock cell and core of one engine's jet, in exit radii";
equation
  assert(engine_vacuum_n > 0 and chamber_pa > 0 and nozzle_m > 0 and exit_mach > 1 and gamma > 1 and chamber_k > 0 and gas_constant > 0 and burn_off_s > 0 and grain_m > 0,
    "ClusterPlume requires an engine with a supersonic nozzle, gamma above 1, and times and sizes above 0");
  burning = max(0, engines);
  // Thrust is the chamber's pressure less the air's push on the exit: the difference between the two rated thrusts.
  throttle = if burning > 0.01 then max(0.2, min(1.2, (thrust_n/max(0.01, burning) + (engine_vacuum_n - engine_sea_level_n)*air_pressure_pa/101325)/engine_vacuum_n)) else 0.2;
  chamber = throttle*chamber_pa;
  // Thinner air than 0.1 Pa (some 95 km up on Earth) changes nothing that shows: the plume is then larger than any picture of it.
  air = max(0.1, air_pressure_pa + stream_share*max(0, stream_pa));
  exit_pa = chamber*(1 + 0.5*(gamma - 1)*exit_mach^2)^(-gamma/(gamma - 1));
  pressure_ratio = exit_pa/air;
  // Expansion without loss to the air's pressure, shock cells after Prandtl and Pack, core after Lau, Morris and Fisher.
  jet = LunCo.Propulsion.computeAdaptedJet(exit_mach, gamma, air/max(1e-9, exit_pa));
  jet_mach = jet[1];
  widen = jet[2];
  cell_m = nozzle_m*jet[3];
  // Jets that have merged carry the area of all of them.
  radius_m = nozzle_m*sqrt(max(burning, 0.01))*widen;
  core_m = nozzle_m*sqrt(max(burning, 0.01))*jet[4];
  length_m = glow_lengths*core_m;
  // Prandtl-Meyer turn from the exit's Mach number to the jet's.
  turn_exit = sqrt((gamma + 1)/(gamma - 1))*atan(sqrt((gamma - 1)/(gamma + 1)*(exit_mach^2 - 1))) - atan(sqrt(exit_mach^2 - 1));
  turn_jet = sqrt((gamma + 1)/(gamma - 1))*atan(sqrt((gamma - 1)/(gamma + 1)*(jet_mach^2 - 1))) - atan(sqrt(jet_mach^2 - 1));
  spread_deg = (turn_jet - turn_exit)*57.29578;
  // The gas as it leaves the nozzle, from the chamber without loss.
  exit_k = chamber_k/(1 + 0.5*(gamma - 1)*exit_mach^2);
  exit_kgm3 = exit_pa/(gas_constant*exit_k);
  exit_mps = exit_mach*sqrt(gamma*gas_constant*exit_k);
  // Free expansion (Roberts 1963): from the nozzle the gas flies straight on, and its density falls with the square of
  // the distance and with this power of the cosine of the angle. Frozen grains are ice, 917 kg/m3.
  fan_power = gamma*(gamma - 1)*exit_mach^2;
  veil_m = LunCo.Propulsion.grainVeil(max(0, thrust_full_n)/exit_mps, exit_mps, fan_power, frozen, grain_m, 917);
  // Ashkenas and Sherman (1966): a free jet ends at 0.67 throat diameters times the root of chamber over outer pressure.
  // Merged jets have the throat of all; the widest place of the barrel is about 0.4 of that distance (Crist et al. 1966).
  area_exit = (2/(gamma + 1)*(1 + 0.5*(gamma - 1)*exit_mach^2))^((gamma + 1)/(2*(gamma - 1)))/exit_mach "Against the throat's";
  shock_m = 0.67*2*nozzle_m*sqrt(max(burning, 0.01)/area_exit)*sqrt(chamber/air);
  barrel_m = 0.4*shock_m;
  // Light from molecules that meet goes with the square of the density.
  glow = if burning > 0.01 then throttle^2 else 0;
  nozzle_height_m = ground_m - nozzle_below_m;
  splash_m = if burning > 0.01 then ground_share*max(0, length_m - max(0, nozzle_height_m)) else 0;
  // What is left of `warm` with no engine burning is the gas that still burns off.
  der(warm) = (min(1, burning) - warm)*(if burning > warm then 10 else 1/burn_off_s);
  burn_off = max(0, warm - min(1, burning));
end ClusterPlume;
