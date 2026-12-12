within LunCo.Sensors.SoilProbe;
model AnalogProbeOutput "Voltage the probe drives onto the Arduino A0 pin"
  parameter Real dry_volts(unit="V") = 3.906 "Output in dry soil (raw 800 at a 5 V reference)";
  parameter Real wet_volts(unit="V") = 1.465 "Output in saturated soil (raw 300 at a 5 V reference)";
  input Real response "Normalised element response, 0 dry to 1 wet";
  output Real a0_volts(unit="V") = dry_volts + (wet_volts - dry_volts)*response "Voltage at A0";
end AnalogProbeOutput;
