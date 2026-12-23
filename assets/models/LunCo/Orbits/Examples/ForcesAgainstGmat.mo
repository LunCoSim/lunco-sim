within LunCo.Orbits.Examples;

// A 4 kg CubeSat at 550 km, started from the first state of a flight in NASA's GMAT
// R2026a with gravity to 20 x 20, Sun, Moon, light pressure and MSISE90 air. The
// positions are GMAT's after one, two and three days.
model ForcesAgainstGmat "One orbit with and without the small forces, beside GMAT"
  parameter Real time_scale(min = 1e-3) = 1 "Orbit seconds per simulation second";
  parameter Real start_s(unit = "s") = 851126400.0 "21 Dec 2026, noon TDB";
  parameter Real gmat[3, 3](each unit = "m") = {
    {-952176.217, 83778.172, -6864597.995},
    {-394133.646, 1516893.998, -6749545.369},
    {137119.045, 2896412.010, -6292104.423}} "One row a day";

  function separation
    input Real x;
    input Real y;
    input Real z;
    input Real other[3];
    output Real distance;
  algorithm
    distance := sqrt((x - other[1])^2 + (y - other[2])^2 + (z - other[3])^2);
  end separation;

  Real clock_s(unit = "s", start = 0, nominal = 1e4) "Orbit time since the start";
  LunCo.Orbits.OrbitDynamics bare(semi_major_axis = 6920050.312376,
    eccentricity = 0.002230474441, inclination_deg = 97.6044667949,
    raan_deg = 67.4973488849, arg_periapsis_deg = 42.6314260974,
    mean_anomaly_deg = -147.6024190256,
    celestial_time_s = start_s + clock_s, celestial_rate = time_scale);
  LunCo.Orbits.OrbitDynamics complete(semi_major_axis = 6920050.312376,
    eccentricity = 0.002230474441, inclination_deg = 97.6044667949,
    raan_deg = 67.4973488849, arg_periapsis_deg = 42.6314260974,
    mean_anomaly_deg = -147.6024190256,
    celestial_time_s = start_s + clock_s, celestial_rate = time_scale,
    acceleration_x = forces.acceleration_x, acceleration_y = forces.acceleration_y,
    acceleration_z = forces.acceleration_z);
  LunCo.Orbits.EarthOrbitForces forces(mass = 4.0, drag_area = 0.037,
    celestial_time_s = complete.orbit_time_s,
    position_x = complete.position_x, position_y = complete.position_y,
    position_z = complete.position_z, velocity_x = complete.velocity_x,
    velocity_y = complete.velocity_y, velocity_z = complete.velocity_z);

  output Real days "Orbit time since the start, days";
  output Real bare_day_1_km(unit = "km") = separation(bare.position_x, bare.position_y, bare.position_z, gmat[1, :])/1000 "Gravity and J2 only: distance to GMAT's position of day 1";
  output Real bare_day_2_km(unit = "km") = separation(bare.position_x, bare.position_y, bare.position_z, gmat[2, :])/1000 "Gravity and J2 only: distance to GMAT's position of day 2";
  output Real bare_day_3_km(unit = "km") = separation(bare.position_x, bare.position_y, bare.position_z, gmat[3, :])/1000 "Gravity and J2 only: distance to GMAT's position of day 3";
  output Real complete_day_1_km(unit = "km") = separation(complete.position_x, complete.position_y, complete.position_z, gmat[1, :])/1000 "With drag, Sun and Moon: distance to GMAT's position of day 1";
  output Real complete_day_2_km(unit = "km") = separation(complete.position_x, complete.position_y, complete.position_z, gmat[2, :])/1000 "With drag, Sun and Moon: distance to GMAT's position of day 2";
  output Real complete_day_3_km(unit = "km") = separation(complete.position_x, complete.position_y, complete.position_z, gmat[3, :])/1000 "With drag, Sun and Moon: distance to GMAT's position of day 3";
initial equation
  clock_s = 0;
equation
  der(clock_s) = time_scale;
  days = clock_s/86400;
  annotation(experiment(StartTime = 0, StopTime = 259200, Interval = 60, Tolerance = 1e-9));
end ForcesAgainstGmat;
