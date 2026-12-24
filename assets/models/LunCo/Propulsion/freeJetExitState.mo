within LunCo.Propulsion;

function freeJetExitState
  "Static pressure and gas speed in the nozzle exit plane from delivered thrust and flow"
  input Real mass_flow_kgs;
  input Real thrust_n;
  input Real exit_radius_m;
  input Real exit_mach;
  input Real gas_gamma;
  input Real ambient_pressure_pa;
  output Real exit_state[2] "{pressure (Pa), gas speed (m/s)}";
protected
  constant Real pi = 3.141592653589793;
  Real area_exit;
  Real speed_exit_mps;
algorithm
  area_exit := pi*exit_radius_m^2;
  // F = mdot*u_e + (p_e-p_a)*A_e; p_e = mdot*u_e/(gamma*M_e^2*A_e).
  // Effective Isp velocity includes pressure thrust and is not gas speed.
  speed_exit_mps := if mass_flow_kgs > 0.0 and thrust_n > 0.0 then
    (thrust_n + ambient_pressure_pa*area_exit)
      / (mass_flow_kgs*(1.0 + 1.0/(gas_gamma*exit_mach^2))) else 0.0;
  exit_state[1] := if speed_exit_mps > 0.0 then mass_flow_kgs*speed_exit_mps
    /(area_exit*gas_gamma*exit_mach^2) else 0.0;
  exit_state[2] := speed_exit_mps;
end freeJetExitState;
