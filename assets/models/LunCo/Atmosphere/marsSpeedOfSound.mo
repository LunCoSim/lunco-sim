within LunCo.Atmosphere;
function marsSpeedOfSound "Speed of sound in the air of marsAtmosphere at one height"
  input Real height(unit = "m") "Height above the fit's surface, from 0 m to 60000 m";
  output Real speed(unit = "m/s");
protected
  // Assumption: the ratio of the specific heats of carbon dioxide at room
  // temperature. The source of marsAtmosphere gives none, and colder carbon
  // dioxide has a somewhat larger one.
  constant Real heat_ratio = 1.29;
  constant Real gas(unit = "J/(kg.K)") = 192.1 "The gas constant of marsAtmosphere";
  Real air[3] "Temperature in K, pressure in Pa, density in kg/m3";
algorithm
  air := LunCo.Atmosphere.marsAtmosphere(height);
  speed := sqrt(heat_ratio*gas*air[1]);
end marsSpeedOfSound;
