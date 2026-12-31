within LunCo.Effects;
model CloudLumps "Lumps of a cloud at one place, as the shader function that smoke.wesl keeps in its grid"
  input Real x_m(unit = "m"), y_m(unit = "m"), z_m(unit = "m") "Place from the cloud's middle, at the scale of a bound of 420 m";
  input Real turns "Turns of the pattern's clock, 0 to 1";
  output Real lump "0 to 1";
protected
  constant Real period_s = 7;
  constant Real count = 64 "Swellings in one turn of the clock";
  Real swellings, first, second, half;
equation
  // The pattern swells for one period at a time, in two copies half a period apart that
  // fade into each other.
  swellings = turns*count;
  first = noEvent(floor(swellings));
  half = noEvent(floor(swellings + 0.5));
  second = noEvent(if half >= count then half - count else half);
  lump = (1 - abs(1 - 2*(swellings - first)))*cloudPuffs(x_m, y_m, z_m, (swellings - first)*period_s, first)
    + abs(1 - 2*(swellings - first))*cloudPuffs(x_m, y_m, z_m, (swellings + 0.5 - half)*period_s, second + 71);
end CloudLumps;
