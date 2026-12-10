within LunCo.Mobility;
model RegolithFootpadContact
  "Normal reaction of a circular landing footpad pressed into regolith: plate sinkage up to Terzaghi bearing failure, with no elastic rebound"
  extends LunCo.Icons.Mobility;
  parameter Real pad_radius_m(unit="m", min=0) = 0.455 "Footpad bearing radius";
  parameter Real pressure_gradient_pa_m(unit="Pa/m", min=0) = 980000.0
    "Plate pressure per unit sinkage, as LunCoSoilAPI pressureGradient";
  parameter Real cohesion_pa(unit="Pa", min=0) = 760.0;
  parameter Real friction_angle_rad(unit="rad") = 0.6719517620178169 "38.5 degrees";
  parameter Real unit_weight_n_m3(unit="N/m3", min=0) = 3110.4
    "Unit weight at depth (1.92 g/cm3 at lunar gravity)";
  parameter Real surface_unit_weight_n_m3(unit="N/m3", min=0) = 2106.0
    "Unit weight at the surface (1.30 g/cm3 at lunar gravity)";
  parameter Real density_transition_depth_m(unit="m", min=0) = 0.18
    "Depth scale b of Carrier's hyperbolic profile; zero for a uniform soil";
  parameter Real unloading_stiffness_ratio(min=1) = 50.0
    "Unloading stiffness as a multiple of the loading plate stiffness; regolith compaction does not spring back";
  parameter Real contact_velocity_floor_mps(unit="m/s", min=1e-6) = 1e-3
    "Regularization of the loading/unloading switch";
  input Real penetration_m(unit="m")
    "Depth of the pad's lowest point below the undisturbed surface; negative when clear of the ground";
  input Real penetration_velocity_mps(unit="m/s") "Rate of penetration; positive when pressing in";
  output Real normal_force_n(unit="N") "Soil reaction on the pad, along the surface normal";
  output Real bearing_capacity_n(unit="N") "Ultimate bearing force at the current depth";
  output Real plastic_penetration_m(unit="m") "Deepest penetration reached; the permanent imprint";
  output Real dissipated_power_w(unit="W") "Compaction work rate; zero while unloading";
  output Real bearing_utilization "Loading pressure divided by the ultimate bearing pressure";
protected
  constant Real pi = 3.141592653589793;
  Real area(unit="m2");
  Real depth(unit="m") "Penetration clamped at the surface";
  Real n_q;
  Real n_c;
  Real n_gamma;
  Real overburden_pa(unit="Pa") "Vertical stress of the displaced column above the pad";
  Real gamma_below(unit="N/m3") "Unit weight half a pad diameter below the pad";
  Real ultimate_pa(unit="Pa");
  Real loading_pa(unit="Pa") "Plate pressure on the virgin loading curve";
  Real envelope_pa(unit="Pa") "Virgin-curve pressure at the deepest point reached";
  Real reaction_pa(unit="Pa");
  Real loading;
  Real z_max(unit="m", start=0.0, fixed=true);
equation
  assert(pad_radius_m > 0 and pressure_gradient_pa_m > 0 and cohesion_pa >= 0,
    "Footpad contact requires a positive pad radius and plate stiffness and nonnegative cohesion");
  assert(friction_angle_rad > 0 and friction_angle_rad < 1.4,
    "Footpad contact requires a friction angle between 0 and 80 degrees");
  assert(surface_unit_weight_n_m3 > 0 and surface_unit_weight_n_m3 <= unit_weight_n_m3
      and density_transition_depth_m >= 0,
    "Footpad contact requires 0 < surface unit weight <= deep unit weight and a nonnegative transition depth");
  area = pi*pad_radius_m^2;
  depth = max(0.0, penetration_m);
  // Bearing capacity factors (Prandtl-Reissner Nq and Nc, Vesic N_gamma) with
  // Vesic's shape factors for a circular footing: s_c = 1 + Nq/Nc,
  // s_q = 1 + tan(phi), s_gamma = 0.6.
  n_q = exp(pi*tan(friction_angle_rad))*tan(pi/4 + friction_angle_rad/2)^2;
  n_c = (n_q - 1)/tan(friction_angle_rad);
  n_gamma = 2*(n_q + 1)*tan(friction_angle_rad);
  // Integral of Carrier's profile gamma(s) = gd*(1 - (b-a)/(s+b)) from 0 to
  // the pad depth, with gd*(b-a) = b*(gd-gs).
  overburden_pa = if density_transition_depth_m <= 0 then unit_weight_n_m3*depth
    else unit_weight_n_m3*depth - (unit_weight_n_m3 - surface_unit_weight_n_m3)
      *density_transition_depth_m*log(1 + depth/density_transition_depth_m);
  gamma_below = if density_transition_depth_m <= 0 then unit_weight_n_m3
    else unit_weight_n_m3 - (unit_weight_n_m3 - surface_unit_weight_n_m3)
      *density_transition_depth_m/(depth + pad_radius_m + density_transition_depth_m);
  ultimate_pa = cohesion_pa*n_c*(1 + n_q/n_c)
    + overburden_pa*n_q*(1 + tan(friction_angle_rad))
    + 0.5*gamma_below*(2*pad_radius_m)*n_gamma*0.6;
  bearing_capacity_n = area*ultimate_pa;
  // The virgin curve is the linear plate law until general shear failure.
  // Past failure the pad punches in at the bearing pressure.
  loading_pa = min(pressure_gradient_pa_m*depth, ultimate_pa);
  // The deepest point reached is the soil's only memory. It only grows.
  der(z_max) = if noEvent(depth >= z_max) then max(0.0, penetration_velocity_mps) else 0.0;
  plastic_penetration_m = z_max;
  envelope_pa = min(pressure_gradient_pa_m*z_max, ultimate_pa);
  // Unloading follows a stiff line down from the envelope, so a lifted pad
  // leaves its imprint and returns almost none of the compaction work.
  reaction_pa = if noEvent(depth >= z_max) then loading_pa
    else max(0.0, envelope_pa - unloading_stiffness_ratio*pressure_gradient_pa_m*(z_max - depth));
  normal_force_n = if noEvent(penetration_m > 0) then area*reaction_pa else 0.0;
  loading = if noEvent(depth >= z_max) then
    penetration_velocity_mps/sqrt(penetration_velocity_mps^2 + contact_velocity_floor_mps^2) else 0.0;
  dissipated_power_w = max(0.0, loading)*normal_force_n*max(0.0, penetration_velocity_mps)
    /max(contact_velocity_floor_mps, abs(penetration_velocity_mps))*abs(penetration_velocity_mps);
  bearing_utilization = if noEvent(ultimate_pa > 0) then reaction_pa/ultimate_pa else 0.0;
end RegolithFootpadContact;
