within LunCo.Propulsion;
model ColdGasJet "Cold gas that a small nozzle blows into space, and how much sunlight it stops"
  // Nothing holds the gas together in space: it opens into a wide fan and its density falls with the square of the
  // distance. It cools so much on the way out that a part of it freezes into fine grains. The grains show in sunlight;
  // the gas itself does not. The fan is that of Roberts (1963): density on the axis (k + 1) m'/(2 pi v r^2), and
  // cos^k of the angle beside it, with k = g(g - 1)M^2.
  // Not modelled: a jet that hits the hull, air round the jet, and how grains grow and vanish.
  parameter Real thrust_n(unit = "N") = 10000 "With the valve open";
  parameter Real isp_s(unit = "s") = 90 "Specific impulse";
  parameter Real gamma = 1.3 "Ratio of the gas's specific heats: methane";
  parameter Real exit_mach = 4 "At the nozzle's exit; assumed";
  parameter Real frozen = 0.05 "Share of the gas that freezes; assumed";
  parameter Real grain_m(unit = "m") = 1e-6 "Radius of a grain; assumed";
  parameter Real grain_kgm3(unit = "kg/m3") = 500 "Solid methane";
  parameter Real valve_s(unit = "s") = 0.05 "Time constant of the valve and of the gas that leaves the picture";
  input Real open = 0 "Valve, 0..1";
  output Real flow_kgs(unit = "kg/s") "Gas that leaves the nozzle";
  output Real veil_m(unit = "m") "Light lost per metre on the axis, times the square of the distance";
  output Real spread "k of the fan";
protected
  Real through(start = 0, fixed = true);
equation
  assert(thrust_n >= 0 and isp_s > 0 and gamma > 1 and exit_mach > 0 and grain_m > 0, "ColdGasJet requires a real nozzle and gas");
  der(through) = (max(0, min(1, open)) - through)/valve_s;
  flow_kgs = through*thrust_n/(isp_s*9.80665);
  spread = gamma*(gamma - 1)*exit_mach^2;
  // Grains larger than the light's wave stop twice the light of their own cross-section.
  veil_m = frozen*1.5/(grain_kgm3*grain_m)*flow_kgs*(spread + 1)/(2*3.141592653589793*isp_s*9.80665);
end ColdGasJet;
