within LunCo.Atmosphere;
function speedOfSound1976 "Speed of sound in the U.S. Standard Atmosphere 1976 at one height"
  input Real height(unit = "m") "Geometric height above mean sea level, from -5000 m to 120000 m";
  output Real speed(unit = "m/s");
protected
  constant Real heat_ratio = 1.4 "Ratio of the specific heats of air, the standard's value";
  Real air[3] "Temperature in K, pressure in Pa, density in kg/m3";
algorithm
  // U.S. Standard Atmosphere, 1976: sqrt(1.4*R*T) with the molecular-scale
  // temperature, for which R*T is pressure over density. The standard tabulates
  // it to 86 km, where sound still travels as in dense air. Above, the same
  // expression only serves to form a Mach number.
  air := LunCo.Atmosphere.standardAtmosphere1976(height);
  speed := sqrt(heat_ratio*air[2]/air[3]);
end speedOfSound1976;
