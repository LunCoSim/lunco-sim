within LunCo.Propulsion;

function computeAdaptedJet
  "Jet that the ambient pressure allows: Mach, radius and lengths in exit radii"
  input Real exit_mach;
  input Real gas_gamma;
  input Real ambient_to_exit_pressure_ratio
    "p_ambient/p_exit; above 1 the nozzle is overexpanded";
  output Real adapted[4]
    "{Mach, radius, shock-cell length, potential-core length}, lengths in exit radii";
protected
  Real stagnation_factor;
  Real mach;
  Real area_mach_exit;
  Real area_mach;
  Real radius;
  constant Real minimum_mach = 1.02
    "Sonic floor for a nozzle at very low flow, where no supersonic jet leaves it";
algorithm
  assert(exit_mach > 1.0 and gas_gamma > 1.0 and gas_gamma < 2.0,
    "AdaptedJet requires a supersonic exit Mach number and gamma in (1,2)");
  assert(ambient_to_exit_pressure_ratio > 0.0,
    "AdaptedJet requires an ambient pressure; a jet into vacuum has no adapted state");
  // The same gas, expanded or compressed without loss to the ambient pressure
  // ("fully expanded jet", Tam and Tanna 1982, J. Sound Vib. 81(3) 337):
  // p0/p = (1+(gamma-1)/2*M^2)^(gamma/(gamma-1)) at the exit and in the jet.
  stagnation_factor := (1.0 + (gas_gamma-1.0)*exit_mach^2/2.0)
    *ambient_to_exit_pressure_ratio^(-(gas_gamma-1.0)/gas_gamma);
  mach := max(minimum_mach,
    sqrt(max(0.0, 2.0/(gas_gamma-1.0)*(stagnation_factor-1.0))));
  // Mass conservation at constant stagnation state: A_j/A_e from the
  // area-Mach relation.
  area_mach_exit := (2.0/(gas_gamma+1.0)*(1.0+(gas_gamma-1.0)*exit_mach^2/2.0))
    ^((gas_gamma+1.0)/(2.0*(gas_gamma-1.0)))/exit_mach;
  area_mach := (2.0/(gas_gamma+1.0)*(1.0+(gas_gamma-1.0)*mach^2/2.0))
    ^((gas_gamma+1.0)/(2.0*(gas_gamma-1.0)))/mach;
  radius := sqrt(area_mach/area_mach_exit);
  adapted[1] := mach;
  adapted[2] := radius;
  // Shock-cell length of a slightly mismatched jet, Prandtl (1904) and Pack
  // (1950): L = pi/2.405*sqrt(M_j^2-1)*D_j = 1.306*sqrt(M_j^2-1)*D_j.
  adapted[3] := 1.306*sqrt(mach^2-1.0)*2.0*radius;
  // Potential core of a round jet in still air, Lau, Morris and Fisher (1979),
  // J. Fluid Mech. 93, 1: x_c/D_j = 4.2 + 1.1*M_j^2, from air jets at Mach
  // 0.28 to 1.37 and used here beyond that range.
  adapted[4] := (4.2 + 1.1*mach^2)*2.0*radius;
end computeAdaptedJet;
