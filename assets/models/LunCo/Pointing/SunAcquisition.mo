within LunCo.Pointing;
model SunAcquisition "Pointing target from a sun sensor, with a search direction until it acquires."
  extends LunCo.Icons.Pointing;
  // A vehicle that must face the Sun can start at any heading, while its sun
  // sensor sees only part of the sky. Until the sensor reports a valid
  // measurement, this block supplies a fixed search direction in the same
  // frame, so a heading controller turns the vehicle steadily toward the
  // sensor's field of view. Once acquired, the measured direction is passed
  // through unchanged. The block holds no truth data: it consumes only the
  // sensor's measurement and validity.
  parameter Real search_x = 1.0 "Search direction, sensor frame X";
  parameter Real search_y = 0.0 "Search direction, sensor frame Y";
  parameter Real search_z = 0.0 "Search direction, sensor frame Z";

  input Real measured_x = 0.0 "Measured Sun direction, sensor frame X";
  input Real measured_y = 0.0 "Measured Sun direction, sensor frame Y";
  input Real measured_z = 0.0 "Measured Sun direction, sensor frame Z";
  input Real sun_valid = 0.0 "Sensor validity, one while the Sun is measured";

  output Real target_x "Pointing target, sensor frame X";
  output Real target_y "Pointing target, sensor frame Y";
  output Real target_z "Pointing target, sensor frame Z";
  output Real acquired "One while the target is the measured Sun direction";
equation
  acquired = noEvent(if sun_valid > 0.5 then 1.0 else 0.0);
  target_x = acquired * measured_x + (1.0 - acquired) * search_x;
  target_y = acquired * measured_y + (1.0 - acquired) * search_y;
  target_z = acquired * measured_z + (1.0 - acquired) * search_z;
end SunAcquisition;
