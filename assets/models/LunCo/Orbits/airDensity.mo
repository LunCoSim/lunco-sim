within LunCo.Orbits;
function airDensity "Density of Earth's air at quiet to moderate solar activity"
  input Real altitude(unit = "m") "Height above the ellipsoid";
  output Real density(unit = "kg/m3");
protected
  // Exponential atmosphere, Vallado, Fundamentals of Astrodynamics, table 8-4:
  // height of the layer in km, density there in kg/m3, scale height in km. Solar
  // maximum can make the air ten times denser above 400 km, and solar minimum
  // several times thinner.
  parameter Real layers[19, 3] = {
    {100, 5.297e-7, 5.877}, {110, 9.661e-8, 7.263}, {120, 2.438e-8, 9.473},
    {130, 8.484e-9, 12.636}, {140, 3.845e-9, 16.149}, {150, 2.070e-9, 22.523},
    {180, 5.464e-10, 29.740}, {200, 2.789e-10, 37.105}, {250, 7.248e-11, 45.546},
    {300, 2.418e-11, 53.628}, {350, 9.518e-12, 53.298}, {400, 3.725e-12, 58.515},
    {450, 1.585e-12, 60.828}, {500, 6.967e-13, 63.822}, {600, 1.454e-13, 71.835},
    {700, 3.614e-14, 88.667}, {800, 1.170e-14, 124.64}, {900, 5.245e-15, 181.05},
    {1000, 3.019e-15, 268.00}};
  Real height "Altitude in km, from the lowest layer up";
  Integer row;
algorithm
  height := max(altitude/1000, layers[1, 1]);
  row := 1;
  for k in 2:19 loop
    if height >= layers[k, 1] then
      row := k;
    end if;
  end for;
  density := layers[row, 2]*exp(-(height - layers[row, 1])/layers[row, 3]);
end airDensity;
