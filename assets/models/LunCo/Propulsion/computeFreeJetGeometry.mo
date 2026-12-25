within LunCo.Propulsion;

function computeFreeJetGeometry
  "Compute fixed free-jet station radii and supersonic Mach numbers"
  input Real exit_radius_m;
  input Real exit_mach;
  input Real gas_gamma;
  input Real observation_length_m;
  input Real exit_lip_angle_rad;
  input Real ambient_to_exit_pressure_ratio = 0.0
    "p_ambient/p_exit; 0 for vacuum or a nozzle without flow";
  output Real geometry[10];
protected
  constant Real pi = 3.141592653589793;
  Real area_exit;
  Real area_mach_exit;
  Real radius;
  Real area;
  Real z;
  Real adapted[4];
  Real cap;
  Real growth;
algorithm
  assert(exit_radius_m > 0.0 and exit_mach > 1.0,
    "FreeJetGeometry requires a positive exit radius and supersonic Mach number");
  assert(gas_gamma > 1.0 and gas_gamma < 2.0 and observation_length_m > 0.0,
    "FreeJetGeometry requires gamma in (1,2) and a positive observation horizon");
  assert(exit_lip_angle_rad >= 0.0 and exit_lip_angle_rad < 0.5,
    "FreeJetGeometry lip angle must be in [0,0.5) radians");
  area_exit := pi*exit_radius_m^2;
  area_mach_exit := (2.0/(gas_gamma+1.0)*(1.0+(gas_gamma-1.0)*exit_mach^2/2.0))
    ^((gas_gamma+1.0)/(2.0*(gas_gamma-1.0)))/exit_mach;
  assert(ambient_to_exit_pressure_ratio >= 0.0,
    "FreeJetGeometry pressure ratio cannot be negative");
  if ambient_to_exit_pressure_ratio > 0.0 then
    adapted := computeAdaptedJet(exit_mach,gas_gamma,ambient_to_exit_pressure_ratio);
  else
    adapted := {0.0,0.0,0.0,0.0};
  end if;
  cap := (adapted[2]-1.0)*exit_radius_m;
  for i in 1:5 loop
    z := observation_length_m*((i-1)/4.0)^2;
    // Free expansion into vacuum.
    radius := sqrt(exit_radius_m^2+2.0*(z/(sqrt(gas_gamma)*exit_mach))^2)
      + z*tan(exit_lip_angle_rad);
    if ambient_to_exit_pressure_ratio > 0.0 then
      growth := radius-exit_radius_m;
      if cap >= 0.0 then
        // Underexpanded: the jet widens as into vacuum until the ambient
        // pressure holds it at the adapted radius. As the pressure falls the
        // adapted radius grows without bound and the vacuum shape returns.
        radius := exit_radius_m + (if growth > 0.0 and cap > 0.0
          then (growth^(-4)+cap^(-4))^(-0.25) else 0.0);
      else
        // Overexpanded: the ambient pressure narrows the jet to the adapted
        // radius within about one shock cell.
        radius := exit_radius_m
          + cap*(1.0-exp(-z/(adapted[3]*exit_radius_m)));
      end if;
    end if;
    area := pi*radius^2;
    geometry[i] := radius;
    geometry[5+i] := supersonicExitMach(area/area_exit*area_mach_exit,gas_gamma);
  end for;
end computeFreeJetGeometry;
