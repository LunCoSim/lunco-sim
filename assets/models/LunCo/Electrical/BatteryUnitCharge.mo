within LunCo.Electrical;
// The simple counterpart of BatteryUnit: the same ports, charge and temperature,
// with one resistance that holds after a load has lasted.
model BatteryUnitCharge "Battery that counts charge, with one resistance"
  extends LunCo.Icons.Battery;
  input Real load_current_a(unit="A") = 0.0 "Current drawn from the battery; negative charges it";
  parameter Real voltage_nom(unit="V") = 28.0 "Open-circuit voltage at half charge";
  parameter Real ocv_span_fraction(unit="1") = 0.25 "Open-circuit voltage rise from empty to full, as a fraction of voltage_nom";
  parameter Real capacity(unit="Ah") = 83.33 "Total capacity";
  parameter Real R_lasting(unit="Ohm") = 0.018 "Resistance under a lasting load";
  parameter Real heat_capacity(unit="J/K") = 45000.0 "Heat needed to warm the battery";
  parameter Real heat_loss(unit="W/K") = 1.5 "Heat flow to the surroundings";
  parameter Real ambient_temperature(unit="K") = 290.0 "Temperature of the surroundings";
  parameter Real soc_init(unit="1") = 0.8 "State of charge at the start, 0..1";
  output Real soc(unit="1", start = soc_init) "State of charge, 0..1";
  output Real temperature_k(unit="K", start = ambient_temperature) "Battery temperature";
  output Real terminal_voltage_v(unit="V") "Voltage at the terminals";
  output Real heat_w(unit="W") "Heat made inside the battery";
equation
  assert(capacity > 0.0 and heat_capacity > 0.0,
    "Battery unit requires positive capacity and heat capacity");
  der(soc) = -load_current_a / (capacity * 3600.0);
  terminal_voltage_v = voltage_nom * (1.0 + ocv_span_fraction * (soc - 0.5))
    - load_current_a * R_lasting;
  heat_w = load_current_a^2 * R_lasting;
  heat_capacity * der(temperature_k) = heat_w - heat_loss * (temperature_k - ambient_temperature);
end BatteryUnitCharge;
