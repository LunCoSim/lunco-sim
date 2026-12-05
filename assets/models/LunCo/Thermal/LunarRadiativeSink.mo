within LunCo.Thermal;
// Effective radiative sink seen by a surface radiator on the lunar surface.
// The radiator sees the regolith over `ground_view_factor` of its hemisphere
// and cold sky over the rest. Regolith temperature follows the local Sun
// elevation through the radiative-equilibrium law T = T_subsolar * sin(e)^(1/4),
// bounded below by the night temperature. Direct sunlight on the radiator face
// is excluded: flight radiators are shaded or use low-absorptance mirrors.
// Defaults are equatorial Diviner-class values, not a site calibration.
model LunarRadiativeSink
  extends LunCo.Icons.Radiator;
  parameter Real subsolar_temperature_k(unit="K") = 392.0
    "Regolith temperature with the Sun at zenith";
  parameter Real night_temperature_k(unit="K") = 95.0
    "Regolith temperature in darkness";
  parameter Real sky_temperature_k(unit="K") = 3.0 "Cold-sky background temperature";
  parameter Real ground_view_factor(unit="1") = 0.5
    "Fraction of the radiator hemisphere filled by regolith; 0.5 for a vertical face";
  input Real sun_elevation_sine(unit="1")
    "Sine of the Sun elevation above the local horizontal (Sun direction up component)";
  input Real sun_visibility(unit="1") "Direct Sun visibility, 0..1";
  output Real ground_temperature_k(unit="K") "Regolith temperature seen by the radiator";
  output Real sink_temperature_k(unit="K") "Effective radiative sink temperature";
equation
  assert(night_temperature_k > 0.0 and subsolar_temperature_k >= night_temperature_k
      and sky_temperature_k >= 0.0 and ground_view_factor >= 0.0 and ground_view_factor <= 1.0,
    "LunarRadiativeSink requires 0 < night <= subsolar temperature, nonnegative sky and view factor in [0,1]");
  ground_temperature_k = max(night_temperature_k, subsolar_temperature_k
    * (max(0.0, min(1.0, sun_elevation_sine)) * max(0.0, min(1.0, sun_visibility)))^0.25);
  sink_temperature_k = (ground_view_factor * ground_temperature_k^4
    + (1.0 - ground_view_factor) * sky_temperature_k^4)^0.25;
end LunarRadiativeSink;
