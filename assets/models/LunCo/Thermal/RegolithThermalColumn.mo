within LunCo.Thermal;
model RegolithThermalColumn
  "One-dimensional lunar regolith temperature below a sunlit or shadowed surface point"
  // Thermophysical model after Hayne et al. (2017), JGR Planets 122:2371,
  // fitted to Diviner data: density and contact conductivity rise with depth,
  // radiative conductivity grows as T^3, heat capacity is a quartic in T, and
  // albedo rises at high solar incidence. Layers thicken geometrically, so the
  // top layer resolves the diurnal skin and the column reaches well below
  // the annual-wave depth.
  parameter Integer n_layers = 14;
  parameter Real first_thickness_m(unit="m") = 0.002;
  parameter Real thickness_growth = 1.4 "Ratio between successive layer thicknesses";
  parameter Real surface_density_kg_m3(unit="kg/m3") = 1100.0;
  parameter Real deep_density_kg_m3(unit="kg/m3") = 1800.0;
  parameter Real density_scale_depth_m(unit="m") = 0.06 "H parameter; Hayne et al. global mean";
  parameter Real surface_conductivity_w_m_k(unit="W/(m.K)") = 7.4e-4;
  parameter Real deep_conductivity_w_m_k(unit="W/(m.K)") = 3.4e-3;
  parameter Real radiative_conductivity_ratio = 2.7 "chi: radiative to contact conductivity at 350 K";
  parameter Real emissivity = 0.95;
  parameter Real normal_albedo = 0.12 "A0, bolometric albedo at normal incidence";
  parameter Real albedo_coefficient_a = 0.06;
  parameter Real albedo_coefficient_b = 0.25;
  parameter Real geothermal_flux_w_m2(unit="W/m2") = 0.018;
  parameter Real initial_temperature_k(unit="K") = 100.0
    "Uniform start; spin up for a few lunar days before trusting the deep layers";
  parameter Real minimum_heat_capacity_j_kg_k(unit="J/(kg.K)") = 10.0
    "Floor that keeps the quartic fit positive below its valid range";
  input Real solar_irradiance_w_m2(unit="W/m2") = 1361.0 "Irradiance on a surface facing the Sun";
  input Real sun_cos_incidence = 0.0 "Cosine of the Sun's angle from the local surface normal";
  input Real sun_visibility = 1.0 "Visible fraction of the solar disc, 0..1";
  input Real extra_flux_w_m2(unit="W/m2") = 0.0
    "Other absorbed flux: earthshine, infrared and scattered light from surrounding terrain";
  output Real surface_temperature_k(unit="K");
  output Real bottom_temperature_k(unit="K");
  output Real absorbed_solar_w_m2(unit="W/m2");
  output Real infrared_emission_w_m2(unit="W/m2") "Thermal emission, for views of the ground from equipment";
  output Real albedo;
  output Real column_depth_m(unit="m");
protected
  constant Real pi = 3.141592653589793;
  constant Real stefan_boltzmann = 5.670374419e-8;
  Real dz[n_layers](each unit="m");
  Real z_mid[n_layers](each unit="m");
  Real rho[n_layers](each unit="kg/m3");
  Real k_contact[n_layers](each unit="W/(m.K)");
  Real k[n_layers](each unit="W/(m.K)");
  Real c[n_layers](each unit="J/(kg.K)");
  Real conductance[n_layers - 1](each unit="W/(m2.K)");
  Real flux_down[n_layers - 1](each unit="W/m2");
  Real T[n_layers](each unit="K", each start=initial_temperature_k, each fixed=true);
  Real incidence_deg;
equation
  assert(n_layers >= 3 and first_thickness_m > 0 and thickness_growth >= 1,
    "Regolith column needs at least three layers of positive, non-shrinking thickness");
  assert(surface_density_kg_m3 > 0 and deep_density_kg_m3 > surface_density_kg_m3
      and density_scale_depth_m > 0,
    "Regolith column needs a density that rises with depth");
  assert(surface_conductivity_w_m_k > 0 and deep_conductivity_w_m_k >= surface_conductivity_w_m_k,
    "Regolith column needs positive conductivity that does not fall with depth");
  assert(emissivity > 0 and emissivity <= 1 and sun_visibility >= 0 and sun_visibility <= 1,
    "Regolith column needs emissivity in (0,1] and Sun visibility in [0,1]");
  for i in 1:n_layers loop
    dz[i] = first_thickness_m*thickness_growth^(i - 1);
    z_mid[i] = first_thickness_m*(if thickness_growth > 1 then
        (thickness_growth^(i - 1) - 1)/(thickness_growth - 1) else i - 1.0) + dz[i]/2;
    rho[i] = deep_density_kg_m3 - (deep_density_kg_m3 - surface_density_kg_m3)
      *exp(-z_mid[i]/density_scale_depth_m);
    k_contact[i] = deep_conductivity_w_m_k - (deep_conductivity_w_m_k - surface_conductivity_w_m_k)
      *(deep_density_kg_m3 - rho[i])/(deep_density_kg_m3 - surface_density_kg_m3);
    k[i] = k_contact[i]*(1 + radiative_conductivity_ratio*(T[i]/350.0)^3);
    c[i] = max(minimum_heat_capacity_j_kg_k,
      -3.6125 + 2.7431*T[i] + 2.3616e-3*T[i]^2 - 1.2340e-5*T[i]^3 + 8.9093e-9*T[i]^4);
  end for;
  for i in 1:n_layers - 1 loop
    // Series resistance of the two half layers.
    conductance[i] = 1/(dz[i]/(2*k[i]) + dz[i + 1]/(2*k[i + 1]));
    flux_down[i] = conductance[i]*(T[i] - T[i + 1]);
  end for;
  incidence_deg = acos(min(1.0, max(-1.0, sun_cos_incidence)))*180/pi;
  albedo = min(1.0, normal_albedo + albedo_coefficient_a*(incidence_deg/45)^3
    + albedo_coefficient_b*(incidence_deg/90)^8);
  absorbed_solar_w_m2 = (1 - albedo)*solar_irradiance_w_m2*sun_visibility*max(0.0, sun_cos_incidence);
  infrared_emission_w_m2 = emissivity*stefan_boltzmann*T[1]^4;
  // The thin top layer stands in for the radiating surface.
  rho[1]*c[1]*dz[1]*der(T[1]) = absorbed_solar_w_m2 + extra_flux_w_m2 - infrared_emission_w_m2
    - flux_down[1];
  for i in 2:n_layers - 1 loop
    rho[i]*c[i]*dz[i]*der(T[i]) = flux_down[i - 1] - flux_down[i];
  end for;
  rho[n_layers]*c[n_layers]*dz[n_layers]*der(T[n_layers]) = flux_down[n_layers - 1]
    + geothermal_flux_w_m2;
  surface_temperature_k = T[1];
  bottom_temperature_k = T[n_layers];
  column_depth_m = z_mid[n_layers] + dz[n_layers]/2;
end RegolithThermalColumn;
