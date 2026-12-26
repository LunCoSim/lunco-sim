within LunCo.Flight.Examples;

// A circular orbit 100 km over the Moon's equator, flown in axes that turn with
// the Moon and in axes that do not. Over the equator the pull of the bulge is
// along the radius, so the circle is exact with j2 as well: its speed is
// sqrt(mu/r*(1 + 1.5*j2*(R/r)^2)) and one turn takes 2 pi r over that speed,
// 7066.5 s with these constants (7067.5 s without j2).
//
// Constants: Moon Fact Sheet, NASA NSSDCA (D. R. Williams, 11 January 2024), for
// the mean radius 1737.4 km, J2 = 202.7e-6 and the sidereal rotation period
// 655.720 h. The gravitational parameter is the one LunCo.Orbits.EarthOrbitForces
// uses, 4902.800 km3/s2 of JPL's planetary ephemerides; the fact sheet rounds it
// to 4900.
model LowLunarOrbit "A circular orbit of the Moon in turning and in fixed axes, against its closed form"
  parameter Real mu(unit = "m3/s2") = 4.9028001e12 "Gravitational parameter of the Moon";
  parameter Real j2 = 202.7e-6 "Second zonal harmonic of the Moon";
  parameter Real moon_radius(unit = "m") = 1737400.0 "Mean radius; heights are counted from this sphere";
  parameter Real spin(unit = "rad/s") = 2.661699e-6 "Turning rate of the Moon: 2 pi over 655.720 h";
  parameter Real start_longitude(unit = "deg") = 30.0;
  parameter Real start_height(unit = "m") = 100000.0;

  LunCo.Flight.PlanetFixedFlight turning(mu = mu, j2 = j2, reference_radius = moon_radius, flattening = 0.0,
    spin = spin, latitude_deg = 0.0, longitude_deg = start_longitude, start_height = start_height,
    start_east = circular - spin*r0);
  LunCo.Orbits.OrbitDynamics fixed(mu = mu, j2 = j2, reference_radius = moon_radius,
    semi_major_axis = elements[1], eccentricity = elements[2],
    inclination_deg = elements[3]/deg, raan_deg = elements[4]/deg, arg_periapsis_deg = elements[5]/deg,
    mean_anomaly_deg = elements[6]/deg);

  output Real separation(unit = "m") = sqrt((turning.inertial_x - fixed.position_x)^2
    + (turning.inertial_y - fixed.position_y)^2 + (turning.inertial_z - fixed.position_z)^2) "Distance between the two solutions";
  output Real circle_error(unit = "m") = sqrt((turning.inertial_x - r0*cos(lon + rate*time))^2
    + (turning.inertial_y - r0*sin(lon + rate*time))^2 + turning.inertial_z^2) "Distance of the turning-axes solution from the closed-form circle";
  output Real period_s(unit = "s") = 2*pi*(turning.inertial_x^2 + turning.inertial_y^2)
    /(turning.inertial_x*turning.inertial_velocity_y - turning.inertial_y*turning.inertial_velocity_x) "Time of one turn at the angular rate flown now";
  output Real round_trip(unit = "m") = sqrt((again[1] - first[1])^2 + (again[2] - first[2])^2 + (again[3] - first[3])^2) "State to elements and back, distance";
  output Real height_km(unit = "km") = turning.height/1000;
  output Real longitude(unit = "deg") = turning.longitude "Of the vehicle over the turning ground";
protected
  constant Real pi = 3.141592653589793;
  parameter Real deg = 3.141592653589793/180;
  parameter Real lon = start_longitude*deg;
  parameter Real r0 = moon_radius + start_height;
  parameter Real circular = sqrt(mu/r0*(1 + 1.5*j2*(moon_radius/r0)^2)) "Speed of the circle in axes that do not turn, m/s";
  parameter Real rate = circular/r0 "Angular rate of the circle, rad/s";
  // At time 0 the two sets of axes coincide.
  parameter Real first[6] = {r0*cos(lon), r0*sin(lon), 0, -circular*sin(lon), circular*cos(lon), 0};
  parameter Real elements[6] = LunCo.Orbits.elementsFromState(mu, first);
  parameter Real again[6] = LunCo.Orbits.stateFromElements(mu, elements[1], elements[2], elements[3], elements[4], elements[5], elements[6]);
equation
  assert(round_trip < 1e-3, "elementsFromState and stateFromElements disagree");
  assert(separation < 5.0, "the turning and the fixed axes give different orbits");
  assert(circle_error < 10.0, "the flight leaves the closed-form circle");
  annotation(experiment(StartTime = 0, StopTime = 7200, Interval = 10, Tolerance = 1e-10));
end LowLunarOrbit;
