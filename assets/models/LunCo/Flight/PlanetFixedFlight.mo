within LunCo.Flight;

// A point mass in axes that turn with the planet. Gravity is that of
// LunCo.Orbits.gravity; the turning adds the centrifugal and the Coriolis terms.
// Thrust, drag and lift come in as one acceleration, in the same axes.
model PlanetFixedFlight "Motion over a turning planet under gravity and applied acceleration"
  parameter Real mu(unit = "m3/s2") = 3.986004418e14 "Gravitational parameter, default Earth";
  parameter Real j2 = 1.08262668e-3 "Second zonal harmonic, default Earth; 0 for a point mass";
  parameter Real reference_radius(unit = "m") = 6378137.0 "Equatorial radius, of j2 and of the surface";
  parameter Real flattening = 1/298.257223563 "Of the surface that heights are counted from, default WGS 84";
  parameter Real spin(unit = "rad/s") = 7.292115e-5 "Turning rate of the planet, default Earth (WGS 84)";
  parameter Real latitude_deg(unit = "deg") = 0.0 "Start: latitude as seen from the centre";
  parameter Real longitude_deg(unit = "deg") = 0.0 "Start: longitude, east positive";
  parameter Real start_height(unit = "m") = 0.0 "Start: height above the surface";
  parameter Real start_east(unit = "m/s") = 0.0 "Start: velocity over the ground, east";
  parameter Real start_north(unit = "m/s") = 0.0 "Start: velocity over the ground, north";
  parameter Real start_up(unit = "m/s") = 0.0 "Start: velocity over the ground, up";

  input Real acceleration_x(unit = "m/s2") = 0.0 "Thrust, drag and lift per kg, planet-fixed X";
  input Real acceleration_y(unit = "m/s2") = 0.0 "Applied acceleration, planet-fixed Y";
  input Real acceleration_z(unit = "m/s2") = 0.0 "Applied acceleration, planet-fixed Z";
  input Real meridian_angle(unit = "rad") = spin*time "Angle of the prime meridian from the inertial +X";

  output Real position_x(unit = "m") "From the planet's centre, planet-fixed";
  output Real position_y(unit = "m");
  output Real position_z(unit = "m");
  output Real velocity_x(unit = "m/s") "Over the ground, planet-fixed";
  output Real velocity_y(unit = "m/s");
  output Real velocity_z(unit = "m/s");
  output Real radius(unit = "m") "Distance from the centre of the planet";
  output Real height(unit = "m") "Above the surface, along the radius";
  output Real latitude(unit = "deg") "As seen from the centre";
  output Real longitude(unit = "deg") "East positive, -180 to 180";
  output Real velocity_east(unit = "m/s") "Over the ground";
  output Real velocity_north(unit = "m/s");
  output Real velocity_up(unit = "m/s") "Along the radius";
  output Real speed(unit = "m/s") "Over the ground, which is the speed through still air";
  output Real inertial_x(unit = "m") "The same position in axes that do not turn";
  output Real inertial_y(unit = "m");
  output Real inertial_z(unit = "m");
  output Real inertial_velocity_x(unit = "m/s") "Velocity in axes that do not turn";
  output Real inertial_velocity_y(unit = "m/s");
  output Real inertial_velocity_z(unit = "m/s");
protected
  parameter Real deg = 3.141592653589793/180;
  parameter Real up0[3] = {cos(latitude_deg*deg)*cos(longitude_deg*deg), cos(latitude_deg*deg)*sin(longitude_deg*deg), sin(latitude_deg*deg)};
  parameter Real east0[3] = {-sin(longitude_deg*deg), cos(longitude_deg*deg), 0};
  parameter Real north0[3] = {-sin(latitude_deg*deg)*cos(longitude_deg*deg), -sin(latitude_deg*deg)*sin(longitude_deg*deg), cos(latitude_deg*deg)};
  parameter Real radius0 = reference_radius*(1 - flattening)/sqrt(((1 - flattening)*cos(latitude_deg*deg))^2 + sin(latitude_deg*deg)^2) + start_height;
  Real fall[3] "Acceleration of gravity, m/s2";
  Real level "Distance from the pole's axis, m";
  Real sin_lat;
  Real along_x "Velocity with the ground's own motion, planet-fixed axes, m/s";
  Real along_y;
initial equation
  position_x = radius0*up0[1];
  position_y = radius0*up0[2];
  position_z = radius0*up0[3];
  velocity_x = start_east*east0[1] + start_north*north0[1] + start_up*up0[1];
  velocity_y = start_east*east0[2] + start_north*north0[2] + start_up*up0[2];
  velocity_z = start_east*east0[3] + start_north*north0[3] + start_up*up0[3];
equation
  fall = LunCo.Orbits.gravity(mu, j2, reference_radius, position_x, position_y, position_z);
  der(position_x) = velocity_x;
  der(position_y) = velocity_y;
  der(position_z) = velocity_z;
  // Centrifugal: spin^2 times the distance from the axis. Coriolis: -2 spin x velocity.
  der(velocity_x) = fall[1] + acceleration_x + spin^2*position_x + 2*spin*velocity_y;
  der(velocity_y) = fall[2] + acceleration_y + spin^2*position_y - 2*spin*velocity_x;
  der(velocity_z) = fall[3] + acceleration_z;

  radius = sqrt(position_x^2 + position_y^2 + position_z^2);
  level = sqrt(position_x^2 + position_y^2);
  sin_lat = position_z/radius;
  height = radius - reference_radius*(1 - flattening)/sqrt(((1 - flattening)*level/radius)^2 + sin_lat^2);
  latitude = asin(sin_lat)/deg;
  longitude = atan2(position_y, position_x)/deg;
  velocity_up = (position_x*velocity_x + position_y*velocity_y + position_z*velocity_z)/radius;
  // East and north have no direction over a pole; both are then 0.
  velocity_east = if level > 1e-6*radius then (position_x*velocity_y - position_y*velocity_x)/level else 0;
  velocity_north = if level > 1e-6*radius then (velocity_z*level - sin_lat*(position_x*velocity_x + position_y*velocity_y)*radius/level)/radius else 0;
  speed = sqrt(velocity_x^2 + velocity_y^2 + velocity_z^2);

  along_x = velocity_x - spin*position_y;
  along_y = velocity_y + spin*position_x;
  inertial_x = cos(meridian_angle)*position_x - sin(meridian_angle)*position_y;
  inertial_y = sin(meridian_angle)*position_x + cos(meridian_angle)*position_y;
  inertial_z = position_z;
  inertial_velocity_x = cos(meridian_angle)*along_x - sin(meridian_angle)*along_y;
  inertial_velocity_y = sin(meridian_angle)*along_x + cos(meridian_angle)*along_y;
  inertial_velocity_z = velocity_z;
end PlanetFixedFlight;
