within LunCo.Atmosphere;
function standardAtmosphere1976 "Air of the U.S. Standard Atmosphere 1976 at one height"
  input Real height(unit = "m") "Geometric height above mean sea level, from -5000 m to 120000 m";
  output Real air[3] "Temperature in K, pressure in Pa, density in kg/m3";
protected
  // U.S. Standard Atmosphere, 1976 (NOAA-S/T 76-1562), tables 4 and 3: the
  // layers below 86 km, as geopotential base heights and temperature gradients.
  // Up to 80 km of geopotential height they are the layers of ISO 2533:1975.
  constant Real base[8](each unit = "m") = {0, 11000, 20000, 32000, 47000, 51000, 71000, 84852};
  constant Real gradient[7](each unit = "K/m") = {-0.0065, 0, 0.001, 0.0028, 0, -0.0028, -0.002};
  constant Real earth_radius(unit = "m") = 6356766 "Radius the standard converts heights with";
  constant Real gas(unit = "J/(kg.K)") = 287.053 "8314.32 J/(kmol.K) / 28.9644 kg/kmol";
  constant Real g0(unit = "m/s2") = 9.80665;
  // Above 86 km the air changes its make-up and the standard integrates each gas
  // on its own, so pressure and density are rows of its table 1 by geometric
  // height. Between two rows they follow a straight line of their logarithms,
  // which stays within 2.5 % of the rows the table has in between.
  constant Real upper_height[8](each unit = "m") = {86000, 90000, 95000, 100000, 105000, 110000, 115000, 120000};
  constant Real upper_pressure[8](each unit = "Pa") = {0.37338, 0.18359, 0.075966, 0.032011, 0.014477, 0.0071042, 0.0040096, 0.0025382};
  constant Real upper_density[8](each unit = "kg/m3") = {6.958e-6, 3.416e-6, 1.393e-6, 5.604e-7, 2.325e-7, 9.708e-8, 4.289e-8, 2.222e-8};
  Real h "Geopotential height";
  Real top;
  Real temperature;
  Real pressure;
  Real density;
  Real next;
  Real fraction "Of the way from one table row to the next";
algorithm
  // The standard's tables begin at -5 km. Above 120 km its temperature climbs
  // toward 1000 K and this function has no rows, so it gives no air there.
  assert(height >= -5000.0 and height <= 120000.0,
    "standardAtmosphere1976 covers heights from -5000 m to 120000 m above mean sea level");
  h := height*earth_radius/(earth_radius + height);
  temperature := 288.15;
  pressure := 101325;
  if h < 0 then
    next := temperature + gradient[1]*h;
    pressure := pressure*(temperature/next)^(g0/(gas*gradient[1]));
    temperature := next;
  end if;
  for layer in 1:7 loop
    if h > base[layer] then
      top := min(h, base[layer + 1]);
      next := temperature + gradient[layer]*(top - base[layer]);
      pressure := if gradient[layer] == 0 then pressure*exp(-g0*(top - base[layer])/(gas*temperature))
        else pressure*(temperature/next)^(g0/(gas*gradient[layer]));
      temperature := next;
    end if;
  end for;
  // Up to 86 km this is the molecular-scale temperature. The standard's kinetic
  // temperature lies below it by at most 0.04 %, between 80 and 86 km.
  density := pressure/(gas*temperature);
  if height > upper_height[1] then
    for row in 1:7 loop
      if height >= upper_height[row] then
        fraction := (height - upper_height[row])/(upper_height[row + 1] - upper_height[row]);
        pressure := upper_pressure[row]*(upper_pressure[row + 1]/upper_pressure[row])^fraction;
        density := upper_density[row]*(upper_density[row + 1]/upper_density[row])^fraction;
      end if;
    end for;
    // Kinetic temperature by the standard's own formulas: constant to 91 km,
    // an arc of an ellipse to 110 km, then 12 K per km.
    if height <= 91000.0 then
      temperature := 186.8673;
    else
      if height <= 110000.0 then
        temperature := 263.1905 - 76.3232*sqrt(1 - ((height - 91000.0)/19942.9)^2);
      else
        temperature := 240.0 + 0.012*(height - 110000.0);
      end if;
    end if;
  end if;
  air := {temperature, pressure, density};
end standardAtmosphere1976;
