within LunCo.Thermal;
// Lumped thermal capacitance (heat mass storage).
// Differential equation: c_th * der(port.T) = port.Q
model ThermalMass
  extends LunCo.Icons.ThermalMass;
  parameter Real c_th(unit="J/K") = 4000.0 "Thermal heat capacity, J/K";
  parameter Real T_init(unit="K") = 293.15 "Initial temperature at t=0, K";

  HeatPort port;
  Real T(unit="K", start = T_init, fixed = true) "Component temperature, K";
  output Real temp_k(unit="K") "Temperature output for telemetry";
  output Real heat_flow_w(unit="W") "Net heat flow into the thermal mass; positive warms the component";
equation
  port.T = T;
  c_th * der(T) = port.Q;
  temp_k = T;
  heat_flow_w = port.Q;
end ThermalMass;
