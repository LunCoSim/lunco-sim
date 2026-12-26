within LunCo.Atmosphere;
function windPowerLaw "Wind at one height as a multiple of the wind at the reference height"
  input Real height(unit = "m") "Above the ground";
  input Real reference_height(unit = "m") "Height the reference wind is given at";
  input Real exponent "Of the power law; 0 gives the same wind at every height";
  input Real gradient_height(unit = "m") "Height above which the wind no longer grows";
  output Real factor "Wind at the height over wind at the reference height";
algorithm
  // Power law of the wind over flat ground, as ASCE/SEI 7-16 (table 26.11-1) uses it
  // for wind loads: speed grows as (height/reference)^exponent up to the gradient height
  // and stays the same above. It describes the lowest few hundred metres over
  // even terrain, not jet streams, gusts or the lee of hills. At and below the
  // ground the air stands still.
  assert(reference_height > 0.0 and gradient_height >= reference_height and exponent >= 0.0,
    "windPowerLaw requires a positive reference height, a gradient height at or above it and a nonnegative exponent");
  factor := (max(0.0, min(height, gradient_height))/reference_height)^exponent;
end windPowerLaw;
