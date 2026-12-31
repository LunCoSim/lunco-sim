within LunCo.Aerodynamics;
model Gusts "Restless air: wind that changes in three directions, as a vehicle meets it"
  // The first-order form of Dryden's turbulence (MIL-HDBK-1797): each direction is noise with one length. The faster a
  // vehicle crosses the eddies, the faster the wind changes for it. The random row is the same on every computer.
  parameter Real strength_mps = 1.5 "Root mean square: 1.5 light, 3 moderate (m/s)";
  parameter Real eddy_m = 533 "Length of the eddies: 1750 ft above 600 m in that handbook (m)";
  parameter Real seed = 43 "Start of the random row";
  parameter Real step_s(unit = "s") = 1/60 "Step of the noise";
  input Real airspeed = 0 "(m/s)";
  output Real gust_x "Wind (m/s)";
  output Real gust_y;
  output Real gust_z;
protected
  discrete Real row(start = seed, fixed = true);
  discrete Real r[3](each start = 0, each fixed = true);
  Real g[3](each start = 0, each fixed = true);
  Real fade(unit = "1/s") "How fast the vehicle leaves an eddy";
algorithm
  when sample(0, step_s) then
    row := pre(row);
    for k in 1:3 loop
      row := LunCo.Acoustics.nextRandom(row);
      r[k] := 3.4641016*(row/2147483647 - 0.5);
    end for;
  end when;
equation
  fade = max(5, airspeed)/eddy_m;
  for k in 1:3 loop
    der(g[k]) = -fade*g[k] + strength_mps*sqrt(2*fade/step_s)*r[k];
  end for;
  gust_x = g[1];
  gust_y = g[2];
  gust_z = g[3];
end Gusts;
