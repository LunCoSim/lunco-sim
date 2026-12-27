within LunCo.Effects;
partial model CloudGrowth "A cloud that a source feeds: it builds, drifts with the wind and thins"
  parameter Real rise_s(unit = "s") = 1.2 "Time in which the cloud builds, by eye";
  parameter Real settle_s(unit = "s") = 16 "Time in which it thins once the source is gone, by eye";
  input Real wind_x(unit = "m/s") = 0 "Wind in the cloud's own axes, the way the air moves";
  input Real wind_z(unit = "m/s") = 0;
  output Real level(start = 0, fixed = true) "0 clear air, 1 the full cloud";
  output Real drift_x_m(unit = "m", start = 0, fixed = true) "Way the cloud's middle has moved off its source";
  output Real drift_z_m(unit = "m", start = 0, fixed = true);
  output Real clock_sin "Age of the pattern in the cloud, as an angle that turns once in 448 s";
  output Real clock_cos;
protected
  constant Real pi = 3.141592653589793;
  Real target "Level that the source holds up";
  Real fresh(unit = "1/s") "Share of the cloud that the source renews each second";
  Real present "0 where there is no cloud to drift, 1 where there is";
equation
  assert(rise_s > 0 and settle_s > 0, "A cloud requires positive times to build and to thin");
  der(level) = noEvent(if target > level then (target - level)/rise_s else (target - level)/settle_s);
  // New dust starts at the source and pulls the middle of the cloud back to it.
  fresh = target/(rise_s*max(0.05, level));
  present = max(0, min(1, level/0.05));
  der(drift_x_m) = present*wind_x - fresh*drift_x_m;
  der(drift_z_m) = present*wind_z - fresh*drift_z_m;
  clock_sin = sin(2*pi*time/448);
  clock_cos = cos(2*pi*time/448);
end CloudGrowth;
