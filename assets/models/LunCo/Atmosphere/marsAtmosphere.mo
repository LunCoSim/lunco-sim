within LunCo.Atmosphere;
function marsAtmosphere "Air of Mars at one height, by NASA Glenn's curve fit"
  input Real height(unit = "m") "Height above the fit's surface, from 0 m to 60000 m";
  output Real air[3] "Temperature in K, pressure in Pa, density in kg/m3";
protected
  // NASA Glenn Research Center, "Mars Atmosphere Model - Metric Units"
  // (Beginner's Guide to Aeronautics, www.grc.nasa.gov/www/k-12/airplane/atmosmrm.html):
  // curve fits by D. Hiltner, 1999, to measurements of Mars Global Surveyor.
  //   to 7000 m:     T = -31 - 0.000998*h      degrees Celsius, h in m
  //   above 7000 m:  T = -23.4 - 0.00222*h
  //   p = 0.699*exp(-0.00009*h)                 kPa
  //   density = p/(0.1921*(T + 273.1))          kg/m3
  // The two temperature lines meet at 7000 m with a step of 1 K. It is one mean
  // profile: no season, no dust, no time of day, no place.
  constant Real gas(unit = "J/(kg.K)") = 192.1 "The fit's 0.1921 kPa.m3/(kg.K)";
  constant Real freezing(unit = "K") = 273.1 "The fit's own offset from Celsius";
  Real temperature;
  Real pressure;
algorithm
  // The fit starts at its surface and names no upper end. Its temperature line
  // reaches absolute zero at 112 km, and above about 60 km it is colder than
  // carbon dioxide stays a gas at the fit's own pressure. This function ends
  // there; the limit is this library's, not the source's.
  assert(height >= 0.0 and height <= 60000.0,
    "marsAtmosphere covers heights from 0 m to 60000 m above the surface of its curve fit");
  if height <= 7000.0 then
    temperature := freezing - 31.0 - 0.000998*height;
  else
    temperature := freezing - 23.4 - 0.00222*height;
  end if;
  pressure := 699.0*exp(-0.00009*height);
  air := {temperature, pressure, pressure/(gas*temperature)};
end marsAtmosphere;
