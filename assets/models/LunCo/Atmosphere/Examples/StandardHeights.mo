within LunCo.Atmosphere.Examples;

// The reference values are rows of table 1 of the U.S. Standard Atmosphere, 1976,
// by geometric height: temperature, pressure, density and speed of sound. The row
// at -2 km is given to four digits. At 100 km and 120 km pressure and density are
// the rows the function itself holds, so there the check is of the lookup.
// A sweep_top above the function's range stops the run where the sweep leaves it.
model StandardHeights "The standard atmosphere against rows of its own table"
  import LunCo.Atmosphere.standardAtmosphere1976;
  import LunCo.Atmosphere.speedOfSound1976;
  constant Real pi = 3.141592653589793;
  parameter Real air_below[3] = standardAtmosphere1976(-2000);
  parameter Real air_0[3] = standardAtmosphere1976(0);
  parameter Real air_10[3] = standardAtmosphere1976(10000);
  parameter Real air_50[3] = standardAtmosphere1976(50000);
  parameter Real air_80[3] = standardAtmosphere1976(80000);
  parameter Real air_100[3] = standardAtmosphere1976(100000);
  parameter Real air_120[3] = standardAtmosphere1976(120000);
  parameter Real sound_0(unit = "m/s") = speedOfSound1976(0);
  parameter Real sound_10(unit = "m/s") = speedOfSound1976(10000);
  parameter Real sound_50(unit = "m/s") = speedOfSound1976(50000);
  parameter Real sound_80(unit = "m/s") = speedOfSound1976(80000);
  parameter Real sweep_top(unit = "m") = 120000 "Top of the swept heights; the function's range ends at 120 km";
  parameter Real sweep_time(unit = "s") = 120 "Time the sweep takes from the bottom, -5 km, to its top";
  output Real worst "Largest relative difference from the table";
  output Real height(unit = "m") = -5000 + 0.5*(sweep_top + 5000)*(1 - cos(pi*time/sweep_time)) "Height of the swept sample: up to the top, then down again";
  output Real density(unit = "kg/m3") = swept[3];
  output Real pressure(unit = "Pa") = swept[2];
  output Real temperature(unit = "K") = swept[1];
  output Real sound_speed(unit = "m/s") = speedOfSound1976(height);
protected
  Real swept[3] = standardAtmosphere1976(height);
equation
  worst = max({abs(air_below[1]/301.2 - 1), abs(air_below[2]/127800.0 - 1), abs(air_below[3]/1.478 - 1),
    abs(air_0[1]/288.15 - 1), abs(air_0[2]/101325 - 1), abs(air_0[3]/1.2250 - 1),
    abs(air_10[1]/223.252 - 1), abs(air_10[2]/26499.9 - 1), abs(air_10[3]/0.41351 - 1),
    abs(air_50[1]/270.650 - 1), abs(air_50[2]/79.779 - 1), abs(air_50[3]/1.0269e-3 - 1),
    abs(air_80[1]/198.639 - 1), abs(air_80[2]/1.0524 - 1), abs(air_80[3]/1.8458e-5 - 1),
    abs(air_100[1]/195.08 - 1), abs(air_100[2]/3.2011e-2 - 1), abs(air_100[3]/5.604e-7 - 1),
    abs(air_120[1]/360.00 - 1), abs(air_120[2]/2.5382e-3 - 1), abs(air_120[3]/2.222e-8 - 1),
    abs(sound_0/340.29 - 1), abs(sound_10/299.53 - 1), abs(sound_50/329.80 - 1), abs(sound_80/282.54 - 1)});
  assert(worst < 1e-3, "standardAtmosphere1976 differs from the standard's table");
  annotation(experiment(StartTime = 0, StopTime = 120, Interval = 1));
end StandardHeights;
