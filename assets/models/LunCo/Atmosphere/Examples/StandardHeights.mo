within LunCo.Atmosphere.Examples;

// The reference values are rows of table 1 of the U.S. Standard Atmosphere, 1976.
model StandardHeights "The standard atmosphere against rows of its own table"
  parameter Real air_0[3] = LunCo.Atmosphere.standardAtmosphere1976(0);
  parameter Real air_10[3] = LunCo.Atmosphere.standardAtmosphere1976(10000);
  parameter Real air_50[3] = LunCo.Atmosphere.standardAtmosphere1976(50000);
  parameter Real air_80[3] = LunCo.Atmosphere.standardAtmosphere1976(80000);
  output Real worst "Largest relative difference from the table";
  output Real height(unit = "m") = 1000*time "Height of the swept sample";
  output Real density(unit = "kg/m3") = swept[3];
  output Real pressure(unit = "Pa") = swept[2];
  output Real temperature(unit = "K") = swept[1];
protected
  Real swept[3] = LunCo.Atmosphere.standardAtmosphere1976(height);
equation
  worst = max({abs(air_0[1]/288.15 - 1), abs(air_0[2]/101325 - 1), abs(air_0[3]/1.2250 - 1),
    abs(air_10[1]/223.252 - 1), abs(air_10[2]/26499.9 - 1), abs(air_10[3]/0.41351 - 1),
    abs(air_50[1]/270.650 - 1), abs(air_50[2]/79.779 - 1), abs(air_50[3]/1.0269e-3 - 1),
    abs(air_80[1]/198.639 - 1), abs(air_80[2]/1.0524 - 1), abs(air_80[3]/1.8458e-5 - 1)});
  assert(worst < 1e-3, "standardAtmosphere1976 differs from the standard's table");
  annotation(experiment(StartTime = 0, StopTime = 120, Interval = 1));
end StandardHeights;
