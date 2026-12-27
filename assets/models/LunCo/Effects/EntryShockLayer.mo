within LunCo.Effects;

// Convective heating at the stagnation point: Sutton and Graves, NASA TR R-376,
// 1971, for a cold wall in continuum flow. Radiation from the gas to the wall is
// left out; it matters above about 10 km/s. Body axes are those of the vehicle.
model EntryShockLayer "Heating, air stream and light of the hot air round a vehicle that enters an atmosphere"
  parameter Real nose_radius_m(unit = "m") = 4.5 "Radius of the surface that meets the stream head-on";
  parameter Real body_radius_m(unit = "m") = 4.5 "Half the vehicle's width, the length scale of the pattern in the gas";
  parameter Real heating_coefficient = 1.7415e-4 "Sutton and Graves, SI units: air 1.7415e-4, Mars 1.9027e-4";
  parameter Real standoff_ratio = 0.143 "Shock stand-off over nose radius: Billig 1967, a sphere at high Mach number";
  parameter Real luminous_start(unit = "m/s") = 2000 "Speed below which the air behind the shock gives no visible light. Assumption: about 2000 K there";
  parameter Real luminous_full(unit = "m/s") = 4000 "Speed above which the shares below hold in full. Assumption";
  parameter Real radiative_fraction = 0.0027 "Power the layer radiates over the convective heating. By eye: 180 kW/m2 looks as bright as a sunlit scene";
  parameter Real luminous_efficacy(unit = "lm/W") = 100 "Light in each watt radiated. Assumption: between a black body at 5000 K and line radiation";
  parameter Real cooling_time_s(unit = "s") = 0.0024 "Time in which gas in the wake loses its light, by eye";
  parameter Real pattern_share = 0.0075 "Speed at which the streaks are seen to move over the air speed, by eye: at full speed they are a blur";
  input Real density(unit = "kg/m3") = 0 "Air density at the vehicle; 0 leaves the air out";
  input Real velocity_x(unit = "m/s") = 0 "Velocity through the air in world axes";
  input Real velocity_y(unit = "m/s") = 0;
  input Real velocity_z(unit = "m/s") = 0;
  input Real quat_w = 1 "Attitude of the vehicle in world axes, a unit quaternion: the rigid body's quat_w";
  input Real quat_x = 0;
  input Real quat_y = 0;
  input Real quat_z = 0;
  output Real airspeed(unit = "m/s");
  output Real heating_w_m2(unit = "W/m2") "Heating of a cold wall at the stagnation point";
  output Real stream_x "The way the air moves past the vehicle, in its own axes; length one in flight, zero at rest";
  output Real stream_y;
  output Real stream_z;
  output Real layer_m(unit = "m") "Distance from the hull to the shock at the stagnation point";
  output Real layer_luminance_cd_m2(unit = "cd/m2") "Luminance of the layer seen head-on at the stagnation point";
  output Real wake_m(unit = "m") "Distance over which the wake loses its light";
  output Real flow_phase_sin "Way of the pattern, in body radii, as an angle that turns once in 1024 of them";
  output Real flow_phase_cos;
protected
  constant Real pi = 3.141592653589793;
  constant Real still(unit = "m2/s2") = 1e-6 "Floor of 1 mm/s that keeps the square root smooth at rest";
  Real pattern(start = 0, fixed = true) "Way of the pattern in body radii";
  Real luminous "Share of the light that the speed allows";
equation
  assert(nose_radius_m > 0 and body_radius_m > 0 and luminous_full > luminous_start,
    "EntryShockLayer requires positive radii and luminous_full above luminous_start");
  assert(noEvent(density >= 0), "EntryShockLayer requires a nonnegative air density");
  airspeed = sqrt(velocity_x^2 + velocity_y^2 + velocity_z^2 + still);
  heating_w_m2 = heating_coefficient*sqrt(density/nose_radius_m)*airspeed^3;
  // The air moves against the vehicle; the world vector turned into body axes.
  stream_x = -((1 - 2*(quat_y^2 + quat_z^2))*velocity_x + 2*(quat_x*quat_y + quat_w*quat_z)*velocity_y
    + 2*(quat_x*quat_z - quat_w*quat_y)*velocity_z)/airspeed;
  stream_y = -(2*(quat_x*quat_y - quat_w*quat_z)*velocity_x + (1 - 2*(quat_x^2 + quat_z^2))*velocity_y
    + 2*(quat_y*quat_z + quat_w*quat_x)*velocity_z)/airspeed;
  stream_z = -(2*(quat_x*quat_z + quat_w*quat_y)*velocity_x + 2*(quat_y*quat_z - quat_w*quat_x)*velocity_y
    + (1 - 2*(quat_x^2 + quat_y^2))*velocity_z)/airspeed;
  layer_m = standoff_ratio*nose_radius_m;
  luminous = max(0, min(1, (airspeed - luminous_start)/(luminous_full - luminous_start)));
  // A layer that radiates evenly to both sides has a luminance of 1/pi of its light.
  layer_luminance_cd_m2 = luminous*radiative_fraction*luminous_efficacy*heating_w_m2/pi;
  wake_m = cooling_time_s*airspeed;
  der(pattern) = pattern_share*airspeed/body_radius_m;
  flow_phase_sin = sin(2*pi*pattern/1024);
  flow_phase_cos = cos(2*pi*pattern/1024);
end EntryShockLayer;
