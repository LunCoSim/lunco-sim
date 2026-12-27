within LunCo.Effects;
function tileConductivity "Conductivity of LI-900 silica tile in thin air (0.01 atm)"
  input Real temperature(unit = "K");
  output Real conductivity(unit = "W/(m.K)");
algorithm
  // Assumption, no source: straight lines that meet at 117, 394, 811 and
  // 1228 K. Replace the coefficients when a published table is cited.
  conductivity := 0.02576 + 4.612e-5*max(0, temperature - 117) + 1.98e-5*max(0, temperature - 394)
    + 8.499e-5*max(0, temperature - 811) + 1.06e-4*max(0, temperature - 1228);
end tileConductivity;
