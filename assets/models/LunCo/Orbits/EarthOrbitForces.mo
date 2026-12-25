within LunCo.Orbits;

// The small forces on a satellite of Earth, beside gravity with J2. Connect the
// outputs to the acceleration inputs of OrbitDynamics.
model EarthOrbitForces "Air drag and the pull of the Sun and the Moon on a satellite of Earth"
  extends LunCo.Icons.Orbit;

  parameter Real mass(unit = "kg", min = 1e-6) = 4.0;
  parameter Real drag_coefficient = 2.2 "2.2 suits flat plates in thin air; 0 leaves drag out";
  parameter Real drag_area(unit = "m2") = 0.03 "Mean area facing the flight direction";
  parameter Real density_factor(min = 0) = 1 "Multiplies the air density: about 0.3 at solar minimum to 10 at maximum";
  parameter Real sun_moon = 1 "1 with the pull of the Sun and the Moon, 0 without";

  input Real celestial_time_s(unit = "s") "Celestial time of the state, seconds since J2000";
  input Real position_x(unit = "m");
  input Real position_y(unit = "m");
  input Real position_z(unit = "m");
  input Real velocity_x(unit = "m/s");
  input Real velocity_y(unit = "m/s");
  input Real velocity_z(unit = "m/s");

  output Real acceleration_x(unit = "m/s2");
  output Real acceleration_y(unit = "m/s2");
  output Real acceleration_z(unit = "m/s2");
  output Real density(unit = "kg/m3") "Air density at the spacecraft";
  output Real drag(unit = "m/s2") "Size of the drag acceleration";
protected
  constant Real equator_radius = 6378137.0;
  constant Real flattening = 1/298.257223563;
  constant Real earth_spin = 7.292115e-5 "rad/s; the air turns with Earth";
  constant Real mu_sun = 1.32712440018e20;
  constant Real mu_moon = 4.9028001e12;
  Real radius(unit = "m");
  Real wind_x(unit = "m/s") "Speed through the air";
  Real wind_y(unit = "m/s");
  Real airspeed(unit = "m/s");
  Real resistance(unit = "1/s") "Drag acceleration per speed through the air";
  Real sun[3];
  Real moon[3];
equation
  radius = sqrt(position_x^2 + position_y^2 + position_z^2);
  density = density_factor*LunCo.Orbits.airDensity(
    radius - equator_radius*(1 - flattening*(position_z/radius)^2));
  wind_x = velocity_x + earth_spin*position_y;
  wind_y = velocity_y - earth_spin*position_x;
  airspeed = sqrt(wind_x^2 + wind_y^2 + velocity_z^2);
  resistance = 0.5*density*drag_coefficient*drag_area/mass*airspeed;
  drag = resistance*airspeed;
  sun = LunCo.Orbits.tidalPull(mu_sun, LunCo.Orbits.sunPosition(celestial_time_s),
    {position_x, position_y, position_z});
  moon = LunCo.Orbits.tidalPull(mu_moon, LunCo.Orbits.moonPosition(celestial_time_s),
    {position_x, position_y, position_z});
  acceleration_x = sun_moon*(sun[1] + moon[1]) - resistance*wind_x;
  acceleration_y = sun_moon*(sun[2] + moon[2]) - resistance*wind_y;
  acceleration_z = sun_moon*(sun[3] + moon[3]) - resistance*velocity_z;
end EarthOrbitForces;
