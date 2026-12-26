within LunCo.Atmosphere.Examples;

// The source of marsAtmosphere prints equations, not a table. The reference values
// are those equations worked out by hand: at the surface -31 C is 242.1 K, the
// pressure is 699 Pa and the density 0.699/(0.1921*242.1) = 0.015030 kg/m3.
model MarsHeights "The Mars atmosphere against its source's equations worked out by hand"
  import LunCo.Atmosphere.marsAtmosphere;
  import LunCo.Atmosphere.marsSpeedOfSound;
  constant Real pi = 3.141592653589793;
  parameter Real air_0[3] = marsAtmosphere(0);
  parameter Real air_5[3] = marsAtmosphere(5000);
  parameter Real air_20[3] = marsAtmosphere(20000);
  parameter Real air_40[3] = marsAtmosphere(40000);
  parameter Real sound_0(unit = "m/s") = marsSpeedOfSound(0);
  output Real worst "Largest relative difference from the values worked out by hand";
  output Real height(unit = "m") = 30000*(1 - cos(pi*time/120)) "Height of the swept sample: the whole range, with its top at 120 s";
  output Real density(unit = "kg/m3") = swept[3];
  output Real pressure(unit = "Pa") = swept[2];
  output Real temperature(unit = "K") = swept[1];
  output Real sound_speed(unit = "m/s") = marsSpeedOfSound(height);
protected
  Real swept[3] = marsAtmosphere(height);
equation
  // The speed of sound at the surface is sqrt(1.29*192.1*242.1) = 244.94 m/s.
  worst = max({abs(air_0[1]/242.1 - 1), abs(air_0[2]/699.0 - 1), abs(air_0[3]/0.015030 - 1),
    abs(air_5[1]/237.11 - 1), abs(air_5[2]/445.70 - 1), abs(air_5[3]/9.7852e-3 - 1),
    abs(air_20[1]/205.3 - 1), abs(air_20[2]/115.54 - 1), abs(air_20[3]/2.9298e-3 - 1),
    abs(air_40[1]/160.9 - 1), abs(air_40[2]/19.099 - 1), abs(air_40[3]/6.1792e-4 - 1),
    abs(sound_0/244.94 - 1)});
  assert(worst < 1e-3, "marsAtmosphere differs from its source's equations");
  annotation(experiment(StartTime = 0, StopTime = 120, Interval = 1));
end MarsHeights;
