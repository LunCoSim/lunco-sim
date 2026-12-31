within LunCo.Electrical;
// A battery that stands on its own: the current is a signal, not a pin, so the
// unit runs as one program. Its simple counterpart is BatteryUnitCharge; both
// carry the charge and the temperature, which pass from one to the other. Their
// starts are not `fixed`, so that a model that takes over starts from the values
// of the other one.
model BatteryUnit "Battery with voltage recovery after a load and its own temperature"
  extends LunCo.Icons.Battery;
  input Real load_current_a(unit="A") = 0.0 "Current drawn from the battery; negative charges it";
  parameter Real voltage_nom(unit="V") = 28.0 "Open-circuit voltage at half charge";
  parameter Real ocv_span_fraction(unit="1") = 0.25 "Open-circuit voltage rise from empty to full, as a fraction of voltage_nom";
  parameter Real capacity(unit="Ah") = 83.33 "Total capacity";
  parameter Real R_internal(unit="Ohm") = 0.01 "Resistance that acts at once";
  parameter Real R_transient(unit="Ohm") = 0.008 "Resistance that builds up under load";
  parameter Real transient_time(unit="s") = 40.0 "Time in which it builds up";
  parameter Real heat_capacity(unit="J/K") = 45000.0 "Heat needed to warm the battery";
  parameter Real heat_loss(unit="W/K") = 1.5 "Heat flow to the surroundings";
  parameter Real ambient_temperature(unit="K") = 290.0 "Temperature of the surroundings";
  parameter Real soc_init(unit="1") = 0.8 "State of charge at the start, 0..1";
  output Real soc(unit="1", start = soc_init) "State of charge, 0..1";
  output Real temperature_k(unit="K", start = ambient_temperature) "Battery temperature";
  output Real terminal_voltage_v(unit="V") "Voltage at the terminals";
  output Real heat_w(unit="W") "Heat made inside the battery";
  Real transient_voltage_v(unit="V", start = 0.0, fixed = true) "Voltage lost to the resistance that builds up";
equation
  assert(capacity > 0.0 and heat_capacity > 0.0 and transient_time > 0.0,
    "Battery unit requires positive capacity, heat capacity and transient time");
  der(soc) = -load_current_a / (capacity * 3600.0);
  der(transient_voltage_v) = (load_current_a * R_transient - transient_voltage_v) / transient_time;
  terminal_voltage_v = voltage_nom * (1.0 + ocv_span_fraction * (soc - 0.5))
    - load_current_a * R_internal - transient_voltage_v;
  heat_w = load_current_a * (load_current_a * R_internal + transient_voltage_v);
  heat_capacity * der(temperature_k) = heat_w - heat_loss * (temperature_k - ambient_temperature);
end BatteryUnit;
