within LunCo.Acoustics;
function airAbsorption "Sound that air swallows over a distance (ISO 9613-1)"
  input Real frequency(unit = "Hz");
  input Real temperature(unit = "K");
  input Real pressure(unit = "Pa");
  input Real humidity = 60 "Relative humidity (%)";
  output Real loss(unit = "dB/m");
protected
  constant Real triple(unit = "K") = 273.16;
  constant Real warm(unit = "K") = 293.15;
  Real p "Pressure against 101325 Pa";
  Real t "Temperature against 20 C";
  Real water "Molar concentration of water vapour (%)";
  Real oxygen(unit = "Hz") "Relaxation frequency of oxygen";
  Real nitrogen(unit = "Hz") "Relaxation frequency of nitrogen";
algorithm
  // Thinner air than 100 Pa carries no sound that matters, and the formula divides by the pressure.
  p := max(100, pressure)/101325;
  t := temperature/warm;
  water := humidity*10^(-6.8346*(triple/temperature)^1.261 + 4.6151)/p;
  oxygen := p*(24 + 4.04e4*water*(0.02 + water)/(0.391 + water));
  nitrogen := p*t^(-0.5)*(9 + 280*water*exp(-4.170*(t^(-1/3) - 1)));
  loss := 8.686*frequency^2*(1.84e-11/p*sqrt(t) + t^(-2.5)*(
    0.01275*exp(-2239.1/temperature)/(oxygen + frequency^2/oxygen)
    + 0.1068*exp(-3352.0/temperature)/(nitrogen + frequency^2/nitrogen)));
end airAbsorption;
