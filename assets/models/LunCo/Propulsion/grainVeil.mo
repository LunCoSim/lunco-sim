within LunCo.Propulsion;
function grainVeil "Light that the frozen part of a gas stops as it flies into empty space from a nozzle, small or large"
  // The same law for a gas jet and for a rocket engine, so that their sizes in a picture follow from their flows: gas that
  // flies straight on thins with the square of the distance r, and has (k + 1) m'/(2 pi v r^2) on the axis (Roberts 1963).
  // Grains larger than the light's wave stop twice the light of their own cross-section.
  input Real flow_kgs(unit = "kg/s") "Gas that leaves the nozzle";
  input Real grain_mps(unit = "m/s") "Speed of the grains";
  input Real spread "k of the fan";
  input Real share "Of the gas that freezes";
  input Real grain_m(unit = "m") "Radius of a grain";
  input Real grain_kgm3(unit = "kg/m3") "Frozen gas";
  output Real veil_m(unit = "m") "Light lost per metre on the axis, times the square of the distance";
algorithm
  veil_m := share*flow_kgs*(spread + 1)/(2*3.141592653589793*grain_mps)*1.5/(grain_kgm3*grain_m);
end grainVeil;
