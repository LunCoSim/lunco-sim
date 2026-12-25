within LunCo.Atmosphere;
function standardAtmosphere1976 "Air of the U.S. Standard Atmosphere 1976 at one height"
  input Real height(unit = "m") "Geometric height above mean sea level";
  output Real air[3] "Temperature in K, pressure in Pa, density in kg/m3";
protected
  // U.S. Standard Atmosphere, 1976 (NOAA-S/T 76-1562), tables 4 and 3: the
  // layers below 86 km, as geopotential base heights and temperature gradients.
  constant Real base[8](each unit = "m") = {0, 11000, 20000, 32000, 47000, 51000, 71000, 84852};
  constant Real gradient[7](each unit = "K/m") = {-0.0065, 0, 0.001, 0.0028, 0, -0.0028, -0.002};
  constant Real earth_radius(unit = "m") = 6356766 "Radius the standard converts heights with";
  constant Real gas(unit = "J/(kg.K)") = 287.053 "8314.32 J/(kmol.K) / 28.9644 kg/kmol";
  constant Real g0(unit = "m/s2") = 9.80665;
  Real h "Geopotential height";
  Real top;
  Real temperature;
  Real pressure;
  Real next;
algorithm
  h := max(0, height)*earth_radius/(earth_radius + max(0, height));
  temperature := 288.15;
  pressure := 101325;
  for layer in 1:7 loop
    if h > base[layer] then
      top := min(h, base[layer + 1]);
      next := temperature + gradient[layer]*(top - base[layer]);
      pressure := if gradient[layer] == 0 then pressure*exp(-g0*(top - base[layer])/(gas*temperature))
        else pressure*(temperature/next)^(g0/(gas*gradient[layer]));
      temperature := next;
    end if;
  end for;
  // Above 86 km the standard's air changes its make-up. This keeps the last
  // temperature, which gives a density of the right order to about 100 km and
  // one that keeps falling above. It is no model of the thermosphere.
  if h > base[8] then
    pressure := pressure*exp(-g0*(h - base[8])/(gas*temperature));
  end if;
  air := {temperature, pressure, pressure/(gas*temperature)};
end standardAtmosphere1976;
