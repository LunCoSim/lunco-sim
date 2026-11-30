within LunCo.Sensors;

// Coarse sun sensor head. The environment probe on the sensor mount supplies
// the true Sun direction in the mount frame and the visible disc fraction;
// this model applies the detector's field of view and visibility threshold
// and reports what the head can actually measure. Outside its field of view,
// or with the disc hidden by terrain or vehicle structure, the measurement is
// zero and sun_valid is zero: consumers must not steer on an invalid reading.
//
// The boresight is mount +Z. Mount the head on the face it serves and orient
// the mount so +Z points along that face's normal.
model SunSensor
  extends LunCo.Icons.Sensor;

  parameter Real field_of_view_half_angle_deg = 85.0
    "Half-angle of the detector field of view about boresight +Z, deg";
  parameter Real visibility_threshold = 0.5
    "Minimum visible fraction of the solar disc for a valid measurement";
  parameter Real direction_epsilon = 1.0e-9
    "Norm floor for an unpublished or zero Sun direction";

  input Real sun_direction_x = 0.0 "True Sun direction, mount X";
  input Real sun_direction_y = 0.0 "True Sun direction, mount Y";
  input Real sun_direction_z = 0.0 "True Sun direction, mount Z (boresight)";
  input Real sun_visibility = 0.0 "Visible fraction of the solar disc, 0..1";

  output Real measured_x "Measured Sun direction, mount X; zero when invalid";
  output Real measured_y "Measured Sun direction, mount Y; zero when invalid";
  output Real measured_z "Measured Sun direction, mount Z; zero when invalid";
  output Real sun_valid "One while the Sun is inside the field of view and visible";
  output Real off_boresight_deg "Angle between boresight and the true Sun direction, deg";

protected
  constant Real pi = 3.141592653589793;
  Real direction_norm;
equation
  direction_norm = sqrt(max(direction_epsilon * direction_epsilon,
    sun_direction_x * sun_direction_x + sun_direction_y * sun_direction_y
      + sun_direction_z * sun_direction_z));
  off_boresight_deg = acos(max(-1.0, min(1.0, sun_direction_z / direction_norm)))
    * 180.0 / pi;
  sun_valid = noEvent(if direction_norm > direction_epsilon
    and off_boresight_deg <= field_of_view_half_angle_deg
    and sun_visibility >= visibility_threshold then 1.0 else 0.0);
  measured_x = sun_valid * sun_direction_x / direction_norm;
  measured_y = sun_valid * sun_direction_y / direction_norm;
  measured_z = sun_valid * sun_direction_z / direction_norm;
end SunSensor;
