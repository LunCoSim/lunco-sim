// Lacks the load input of a battery unit, so it is not one of its models.
model BatteryUnitWithoutLoad
  output Real soc(unit="1", start = 0.5, fixed = true);
  output Real temperature_k(unit="K", start = 290.0, fixed = true);
  output Real terminal_voltage_v(unit="V");
  output Real heat_w(unit="W");
equation
  der(soc) = 0.0;
  der(temperature_k) = 0.0;
  terminal_voltage_v = 28.0;
  heat_w = 0.0;
end BatteryUnitWithoutLoad;
