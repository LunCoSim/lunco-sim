within LunCo.Propulsion;
model PlumeSurfaceInteraction
  "Reduced engine-plume erosion of regolith and the dust sheet it raises, for one engine"
  // A study surrogate, not a CFD or DSMC result. The plume footprint spreads
  // conically from the exit; its normal momentum flux sets the ground
  // pressure, and a fraction of that drives wall shear. Erosion follows the
  // momentum bound of Roberts' theory: shear above the critical value can at
  // most accelerate eroded mass to the ejecta speed, so
  //   mdot = efficiency * area * max(0, tau - tau_c) / v_ejecta.
  // Ejected dust is ballistic in vacuum and leaves the sensor's sight line
  // after a residence time; its optical depth uses geometric extinction of
  // spherical grains. Calibrate efficiency and critical shear against
  // landing imagery or test data before using absolute erosion numbers.
  parameter Real plume_half_angle_rad(unit="rad") = 0.35 "Conical spreading half-angle of the far plume";
  parameter Real exit_radius_m(unit="m") = 0.184;
  parameter Real shear_to_pressure_ratio = 0.1 "Wall shear stress over impingement pressure";
  parameter Real critical_shear_pa(unit="Pa") = 2.0
    "Shear that starts erosion of loose surface fines";
  parameter Real erosion_efficiency(min=0, max=1) = 0.1
    "Fraction of excess shear impulse that becomes ejecta momentum";
  parameter Real ejecta_speed_mps(unit="m/s") = 1000.0;
  parameter Real surface_density_kg_m3(unit="kg/m3") = 1300.0;
  parameter Real grain_radius_m(unit="m") = 3.5e-5;
  parameter Real grain_density_kg_m3(unit="kg/m3") = 3100.0;
  parameter Real extinction_efficiency = 2.0 "Geometric-optics limit for grains much larger than the wavelength";
  parameter Real dust_residence_s(unit="s") = 2.0
    "Time an ejected grain stays within the sight lines below the vehicle";
  parameter Real dust_sheet_radius_m(unit="m") = 20.0 "Radius over which the dust sheet spreads";
  input Real thrust_n(unit="N") = 0.0;
  input Real exit_height_m(unit="m") = 100.0 "Height of the nozzle exit above the ground";
  input Real plume_cos_from_vertical = 1.0 "Cosine of the plume axis angle from the local vertical";
  output Real impingement_pressure_pa(unit="Pa");
  output Real wall_shear_pa(unit="Pa");
  output Real footprint_radius_m(unit="m");
  output Real erosion_rate_kg_s(unit="kg/s");
  output Real eroded_mass_kg(unit="kg");
  output Real erosion_depth_m(unit="m") "Mean scour depth over the footprint";
  output Real dust_mass_kg(unit="kg") "Ejecta currently in flight below the vehicle";
  output Real dust_optical_depth "Vertical optical depth of the dust sheet";
  output Real sensor_transmission "Fraction of light passing the dust sheet along a slant of 60 degrees";
protected
  constant Real pi = 3.141592653589793;
  Real area(unit="m2");
  Real normal_force_n(unit="N");
  Real specific_extinction_m2_kg(unit="m2/kg");
equation
  assert(thrust_n >= 0 and plume_cos_from_vertical >= -1 and plume_cos_from_vertical <= 1,
    "Plume-surface interaction needs nonnegative thrust and a valid axis cosine");
  assert(plume_half_angle_rad > 0 and plume_half_angle_rad < 1.5 and exit_radius_m > 0,
    "Plume-surface interaction needs a positive spreading angle and exit radius");
  assert(ejecta_speed_mps > 0 and dust_residence_s > 0 and dust_sheet_radius_m > 0
      and grain_radius_m > 0 and grain_density_kg_m3 > 0 and surface_density_kg_m3 > 0,
    "Plume-surface interaction needs positive ejecta, grain and dust-sheet parameters");
  footprint_radius_m = exit_radius_m + max(0.0, exit_height_m)*tan(plume_half_angle_rad);
  area = pi*footprint_radius_m^2;
  // Only the downward momentum flux presses on the ground; a plume pointing
  // up or sideways leaves the surface alone.
  normal_force_n = thrust_n*max(0.0, plume_cos_from_vertical);
  impingement_pressure_pa = if noEvent(exit_height_m > 0) then normal_force_n/area else 0.0;
  wall_shear_pa = shear_to_pressure_ratio*impingement_pressure_pa;
  erosion_rate_kg_s = erosion_efficiency*area*max(0.0, wall_shear_pa - critical_shear_pa)/ejecta_speed_mps;
  der(eroded_mass_kg) = erosion_rate_kg_s;
  // The scour spreads over the current footprint; it is a mean, not a crater profile.
  der(erosion_depth_m) = erosion_rate_kg_s/(surface_density_kg_m3*area);
  der(dust_mass_kg) = erosion_rate_kg_s - dust_mass_kg/dust_residence_s;
  specific_extinction_m2_kg = 3*extinction_efficiency/(4*grain_density_kg_m3*grain_radius_m);
  dust_optical_depth = dust_mass_kg*specific_extinction_m2_kg/(pi*dust_sheet_radius_m^2);
  sensor_transmission = exp(-2*dust_optical_depth);
initial equation
  eroded_mass_kg = 0;
  erosion_depth_m = 0;
  dust_mass_kg = 0;
end PlumeSurfaceInteraction;
