within LunCo.Aerodynamics;

// Air force on a long body of revolution at any angle to the flow. Body axes: +Y
// to the nose. The motion through the air is split along the nose and across it.
// Along: drag by a table over Mach number, on the hull's circle. Across: the drag
// of a cylinder in the cross-flow, on the side area (Allen and Perkins, NACA
// Report 1048, 1951), acting at the centre of pressure, which gives the torque.
model SlenderBodyDrag "Drag of a slender body: a Mach table along it, cross-flow across it"
  parameter Real diameter(unit = "m") = 9.0 "Hull diameter; the axial drag refers to its circle. Default: a large stage, assumption";
  parameter Real length(unit = "m") = 70.0 "Hull length. Default: a large stage, assumption";
  parameter Real side_area(unit = "m2") = diameter*length "Area shown broadside to the flow; add fins and flaps here";
  parameter Real crossflow_drag = 0.7 "Drag coefficient of the hull broadside: a smooth cylinder above a Reynolds number of 3.5e6 (Roshko 1961, J. Fluid Mech. 10, 345). 1.2 below 2e5";
  parameter Real pressure_centre(unit = "m") = 0.0 "Centre of the cross-flow pressure, ahead of the centre of mass along the nose. Default: at the centre of mass, assumption";
  parameter Real turning_damping = 1.0 "Factor on the torque that slows a turning body; 0 leaves it out";
  // The axial drag table: five rows of Mach number and drag coefficient, with
  // straight lines between them and the end values outside. Default: a stage that
  // descends engines first, read by eye to about 0.05 from the curve "Super Heavy
  // Descent" in figure 6 of Herberhold et al., CEAS Space Journal, 2025, doi
  // 10.1007/s12567-025-00625-8. That curve falls slowly above Mach 2, to about 1.4
  // at Mach 8, where the table stays at 1.52. An assumption for any other body.
  parameter Real mach_1 = 0.0 "Mach number of table row 1; the rows rise";
  parameter Real mach_2 = 0.5;
  parameter Real mach_3 = 0.8;
  parameter Real mach_4 = 1.25;
  parameter Real mach_5 = 2.0;
  parameter Real axial_drag_1 = 0.55 "Axial drag coefficient at table row 1";
  parameter Real axial_drag_2 = 0.55;
  parameter Real axial_drag_3 = 0.85;
  parameter Real axial_drag_4 = 1.47;
  parameter Real axial_drag_5 = 1.52;
  parameter Real wind_reference_height(unit = "m") = 10.0 "Height above the ground the wind input is given at. Default: ASCE/SEI 7-16, 10 m";
  parameter Real wind_exponent = 1/9.5 "Growth of the wind with height, a power law. Default: ASCE/SEI 7-16 exposure C, open terrain; 1/7 for suburbs and woods, 1/11.5 for open water; 0 for the same wind at every height";
  parameter Real wind_gradient_height(unit = "m") = 274.32 "Height above which the wind no longer grows. Default: ASCE/SEI 7-16 exposure C; 365.76 m for suburbs and woods, 213.36 m for open water";

  input Real density(unit = "kg/m3") = 0.0 "Air density at the body; 0 leaves the air out";
  input Real sound_speed(unit = "m/s") = 340.294 "Speed of sound at the body. Default: sea level of the U.S. Standard Atmosphere 1976";
  input Real quat_w = 1.0 "Attitude of the body in world axes, a unit quaternion: the rigid body's quat_w";
  input Real quat_x = 0.0;
  input Real quat_y = 0.0;
  input Real quat_z = 0.0;
  input Real velocity_x(unit = "m/s") = 0.0 "Velocity of the centre of mass in world axes: the rigid body's velocity_x";
  input Real velocity_y(unit = "m/s") = 0.0;
  input Real velocity_z(unit = "m/s") = 0.0;
  input Real rate_x(unit = "rad/s") = 0.0 "Turning rate in world axes: the rigid body's angular velocity. Left at zero, turning costs nothing";
  input Real rate_y(unit = "rad/s") = 0.0;
  input Real rate_z(unit = "rad/s") = 0.0;
  input Real wind_x(unit = "m/s") = 0.0 "Wind at the reference height in world axes, the way the air moves";
  input Real wind_y(unit = "m/s") = 0.0;
  input Real wind_z(unit = "m/s") = 0.0;
  input Real height_above_ground(unit = "m") = wind_reference_height "Height the wind is taken at. At the reference height the wind input is used as given";

  output Real force_x(unit = "N") "Air force in world axes: the rigid body's force_x";
  output Real force_y(unit = "N");
  output Real force_z(unit = "N");
  output Real torque_x(unit = "N.m") "Air torque about the centre of mass in world axes: the rigid body's torque_x";
  output Real torque_y(unit = "N.m");
  output Real torque_z(unit = "N.m");
  output Real airspeed(unit = "m/s") "Speed through the air";
  output Real mach "Speed through the air over the speed of sound";
  output Real dynamic_pressure(unit = "Pa");
  output Real dynamic_pressure_along(unit = "Pa") "Of the flow along the nose alone: what grid fins work in";
  output Real dynamic_pressure_across(unit = "Pa") "Of the flow across the body alone: what the flaps of a body that falls broadside work in";
  output Real angle_of_attack(unit = "deg") "Between the nose and the motion through the air: 0 nose first, 180 tail first. Without meaning while the air stands still against the body";
protected
  constant Real pi = 3.141592653589793;
  constant Real still(unit = "m2/s2") = 1e-6 "A floor of 1 mm/s under each speed, which keeps the square roots smooth where the air stands still against the body";
  parameter Real frontal_area(unit = "m2") = pi*diameter^2/4;
  Real nose_x, nose_y, nose_z "Direction of the nose in world axes";
  Real wind_factor "Wind at the body over wind at the reference height";
  Real air_x, air_y, air_z "Velocity through the air, m/s";
  Real along "Its part along the nose, m/s";
  Real across_x, across_y, across_z "Its part across the body, m/s";
  Real across "Speed across the body, m/s";
  Real axial_drag "Axial drag coefficient at the Mach number now";
  Real axial_resistance "Axial force per speed along the nose, N.s/m";
  Real cross_resistance "Cross-flow force per speed across the body, N.s/m";
  Real cross_x, cross_y, cross_z "Cross-flow force, N";
  Real damping "Torque per turning rate across the nose, N.m.s";
  Real roll_rate "Turning rate about the nose, rad/s";
equation
  assert(diameter > 0.0 and length > 0.0 and side_area >= 0.0 and crossflow_drag >= 0.0 and turning_damping >= 0.0,
    "SlenderBodyDrag requires a positive diameter and length, and a nonnegative side area, cross-flow drag coefficient and turning damping");
  assert(mach_1 < mach_2 and mach_2 < mach_3 and mach_3 < mach_4 and mach_4 < mach_5,
    "SlenderBodyDrag requires rising Mach numbers in its axial drag table");
  assert(noEvent(density >= 0.0 and sound_speed > 0.0),
    "SlenderBodyDrag requires a nonnegative air density and a positive speed of sound");

  nose_x = 2*(quat_x*quat_y - quat_w*quat_z);
  nose_y = 1 - 2*(quat_x^2 + quat_z^2);
  nose_z = 2*(quat_y*quat_z + quat_w*quat_x);

  wind_factor = LunCo.Atmosphere.windPowerLaw(height_above_ground, wind_reference_height, wind_exponent, wind_gradient_height);
  air_x = velocity_x - wind_factor*wind_x;
  air_y = velocity_y - wind_factor*wind_y;
  air_z = velocity_z - wind_factor*wind_z;
  airspeed = sqrt(air_x^2 + air_y^2 + air_z^2 + still);
  mach = airspeed/sound_speed;
  dynamic_pressure = 0.5*density*airspeed^2;

  along = air_x*nose_x + air_y*nose_y + air_z*nose_z;
  across_x = air_x - along*nose_x;
  across_y = air_y - along*nose_y;
  across_z = air_z - along*nose_z;
  across = sqrt(across_x^2 + across_y^2 + across_z^2 + still);
  dynamic_pressure_along = 0.5*density*along^2;
  dynamic_pressure_across = 0.5*density*across^2;
  angle_of_attack = atan2(across, along)*180/pi;

  axial_drag = LunCo.Aerodynamics.tableValue({mach_1, mach_2, mach_3, mach_4, mach_5},
    {axial_drag_1, axial_drag_2, axial_drag_3, axial_drag_4, axial_drag_5}, mach);
  axial_resistance = 0.5*density*axial_drag*frontal_area*sqrt(along^2 + still);
  cross_resistance = 0.5*density*crossflow_drag*side_area*across;
  cross_x = -cross_resistance*across_x;
  cross_y = -cross_resistance*across_y;
  cross_z = -cross_resistance*across_z;
  force_x = -axial_resistance*along*nose_x + cross_x;
  force_y = -axial_resistance*along*nose_y + cross_y;
  force_z = -axial_resistance*along*nose_z + cross_z;
  // The axial force acts along the hull's axis, through the centre of mass. The
  // cross-flow force acts pressure_centre ahead of it: torque = arm x force.
  // The ends of a turning hull move through the air sideways, and the cross-flow on
  // them slows the turning. For a hull that flies broadside the sum over its length is
  // density*crossflow_drag*diameter*length^3/12*speed. At a small angle to the flow it
  // is smaller; a quarter of it at every angle, and a twentieth of that about the nose,
  // is an estimate.
  damping = turning_damping*0.25*density*crossflow_drag*diameter*length^3/12*airspeed;
  roll_rate = rate_x*nose_x + rate_y*nose_y + rate_z*nose_z;
  torque_x = pressure_centre*(nose_y*cross_z - nose_z*cross_y) - damping*(rate_x - 0.95*roll_rate*nose_x);
  torque_y = pressure_centre*(nose_z*cross_x - nose_x*cross_z) - damping*(rate_y - 0.95*roll_rate*nose_y);
  torque_z = pressure_centre*(nose_x*cross_y - nose_y*cross_x) - damping*(rate_z - 0.95*roll_rate*nose_z);
end SlenderBodyDrag;
