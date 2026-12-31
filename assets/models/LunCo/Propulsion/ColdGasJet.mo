within LunCo.Propulsion;
model ColdGasJet "Cold gas that a small nozzle blows into space in pulses, and how much sunlight it stops"
  // Nothing holds the gas together in space: it opens into a wide fan and its density falls with the square of the
  // distance. It cools so much on the way out that a part of it freezes into fine grains. The grains show in sunlight;
  // the gas itself does not. The fan is that of Roberts (1963): density on the axis (k + 1) m'/(2 pi v r^2), and
  // cos^k of the angle beside it, with k = g(g - 1)M^2.
  // Nothing pushes the gas once it is out: what is r away now left the nozzle r/v ago, when the valve stood as it
  // stood then. So a pulse flies off as a puff with a gap behind it. `age_1` to `age_6` say how long ago the valve
  // last moved, `jump_1` to `jump_6` by how much, and `before` where it stood earlier; the shader looks up from them
  // what left when. The fine grains fly with the gas. Larger flakes, frozen in the feed line and at the nozzle's lip,
  // lag far behind it: they are the puffs that the eye can follow.
  // Not modelled: a jet that hits the hull, air round the jet, and how grains grow and vanish.
  parameter Real thrust_n(unit = "N") = 10000 "With the valve open";
  parameter Real isp_s(unit = "s") = 90 "Specific impulse";
  parameter Real gamma = 1.3 "Ratio of the gas's specific heats: methane";
  parameter Real exit_mach = 4 "At the nozzle's exit; assumed";
  parameter Real frozen = 0.05 "Share of the gas that freezes to grains; assumed";
  parameter Real grain_m(unit = "m") = 1e-6 "Radius of a grain; assumed";
  parameter Real flakes = 0.08 "Share of the gas that freezes to flakes; assumed";
  parameter Real flake_m(unit = "m") = 5e-6 "Radius of a flake; assumed";
  parameter Real flake_lag = 0.2 "Speed of the flakes over that of the gas; assumed";
  parameter Real grain_kgm3(unit = "kg/m3") = 500 "Solid methane";
  parameter Real valve_s(unit = "s") = 0.03 "Time constant of the valve";
  parameter Real stay_s(unit = "s") = 1.5 "Time after which the last flakes have left the picture";
  parameter Real step_s(unit = "s") = 1/60 "Time between two looks at the valve";
  input Real open = 0 "Valve, 0..1";
  output Real flow_kgs(unit = "kg/s") "Gas that leaves the nozzle";
  output Real veil_m(unit = "m") "Light lost to the grains per metre on the axis, times the square of the distance, for the gas that leaves now";
  output Real grain_veil_m(unit = "m") "The same with the valve open; 0 when all gas has left the picture";
  output Real flake_veil_m(unit = "m") "The same for the flakes, with the valve open";
  output Real spread "k of the fan";
  output Real gas_mps(unit = "m/s") "Speed of the gas and the grains";
  output Real flake_mps(unit = "m/s") "Speed of the flakes";
  output Real lag_s(unit = "s") "Time constant of the valve";
  output Real clock_s(unit = "s") "Time of the model: gives the gas that leaves now its own lumps";
  output Real before "Valve before the oldest move";
  output Real age_1(unit = "s") "Time since the valve last moved";
  output Real age_2(unit = "s");
  output Real age_3(unit = "s");
  output Real age_4(unit = "s");
  output Real age_5(unit = "s");
  output Real age_6(unit = "s");
  output Real jump_1 "How far it moved then";
  output Real jump_2;
  output Real jump_3;
  output Real jump_4;
  output Real jump_5;
  output Real jump_6;
protected
  Real through(start = 0, fixed = true);
  Real per_flow "Density on the axis times the square of the distance, for each kg/s and m/s";
  Real there "1 while gas is in the picture";
  discrete Real moved(start = 0, fixed = true);
  discrete Real level(start = 0, fixed = true) "Valve at the last look that found it moved";
  discrete Real at[6](each start = -1000, each fixed = true);
  discrete Real jump[6](each start = 0, each fixed = true);
algorithm
  when sample(0, step_s) then
    moved := if abs(max(0, min(1, open)) - pre(level)) > 0.02 then 1 else 0;
    at[6] := if moved > 0.5 then pre(at[5]) else pre(at[6]);
    jump[6] := if moved > 0.5 then pre(jump[5]) else pre(jump[6]);
    at[5] := if moved > 0.5 then pre(at[4]) else pre(at[5]);
    jump[5] := if moved > 0.5 then pre(jump[4]) else pre(jump[5]);
    at[4] := if moved > 0.5 then pre(at[3]) else pre(at[4]);
    jump[4] := if moved > 0.5 then pre(jump[3]) else pre(jump[4]);
    at[3] := if moved > 0.5 then pre(at[2]) else pre(at[3]);
    jump[3] := if moved > 0.5 then pre(jump[2]) else pre(jump[3]);
    at[2] := if moved > 0.5 then pre(at[1]) else pre(at[2]);
    jump[2] := if moved > 0.5 then pre(jump[1]) else pre(jump[2]);
    at[1] := if moved > 0.5 then time else pre(at[1]);
    jump[1] := if moved > 0.5 then max(0, min(1, open)) - pre(level) else pre(jump[1]);
    level := if moved > 0.5 then max(0, min(1, open)) else pre(level);
  end when;
equation
  assert(thrust_n >= 0 and isp_s > 0 and gamma > 1 and exit_mach > 0 and grain_m > 0 and flake_m > 0 and flake_lag > 0 and valve_s > 0, "ColdGasJet requires a real nozzle and gas");
  der(through) = (max(0, min(1, open)) - through)/valve_s;
  flow_kgs = through*thrust_n/(isp_s*9.80665);
  spread = gamma*(gamma - 1)*exit_mach^2;
  gas_mps = isp_s*9.80665;
  flake_mps = flake_lag*gas_mps;
  lag_s = valve_s;
  clock_s = time;
  there = if level > 0.01 or time - at[1] < stay_s then 1 else 0;
  // Grains larger than the light's wave stop twice the light of their own cross-section.
  per_flow = thrust_n/gas_mps*(spread + 1)/(2*3.141592653589793)*1.5/grain_kgm3;
  grain_veil_m = there*frozen/grain_m*per_flow/gas_mps;
  veil_m = through*frozen/grain_m*per_flow/gas_mps;
  flake_veil_m = there*flakes/flake_m*per_flow/flake_mps;
  before = level - (jump[1] + jump[2] + jump[3] + jump[4] + jump[5] + jump[6]);
  age_1 = time - at[1];
  age_2 = time - at[2];
  age_3 = time - at[3];
  age_4 = time - at[4];
  age_5 = time - at[5];
  age_6 = time - at[6];
  jump_1 = jump[1];
  jump_2 = jump[2];
  jump_3 = jump[3];
  jump_4 = jump[4];
  jump_5 = jump[5];
  jump_6 = jump[6];
end ColdGasJet;
