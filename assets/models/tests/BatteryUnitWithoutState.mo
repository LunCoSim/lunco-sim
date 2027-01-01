// Offers the ports of a battery unit, but computes its charge instead of
// carrying it, so it cannot continue from the charge of another model.
model BatteryUnitWithoutState
  input Real load_current_a(unit="A") = 0.0;
  output Real soc(unit="1");
  output Real temperature_k(unit="K", start = 290.0, fixed = true);
  output Real terminal_voltage_v(unit="V");
  output Real heat_w(unit="W");
equation
  soc = 0.5;
  der(temperature_k) = 0.0;
  terminal_voltage_v = 28.0;
  heat_w = 0.0;
end BatteryUnitWithoutState;
