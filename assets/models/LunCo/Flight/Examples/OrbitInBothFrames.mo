within LunCo.Flight.Examples;

// One orbit flown twice: in axes that turn with the Earth, and in axes that do
// not. The two must agree; so must the elements taken from the first state and
// the state made from them again.
model OrbitInBothFrames "The same orbit in turning and in fixed axes"
  parameter Real mu(unit = "m3/s2") = 3.986004418e14;
  parameter Real spin(unit = "rad/s") = 7.292115e-5;
  parameter Real start_latitude(unit = "deg") = 25.0;
  parameter Real start_longitude(unit = "deg") = -97.0;
  parameter Real start_height(unit = "m") = 250000.0;
  parameter Real start_east(unit = "m/s") = 7250.0 "Over the ground";
  parameter Real start_north(unit = "m/s") = 1500.0;
  parameter Real start_up(unit = "m/s") = 20.0;

  LunCo.Flight.PlanetFixedFlight turning(mu = mu, spin = spin, latitude_deg = start_latitude,
    longitude_deg = start_longitude, start_height = start_height, start_east = start_east,
    start_north = start_north, start_up = start_up);
  LunCo.Orbits.OrbitDynamics fixed(mu = mu, semi_major_axis = elements[1], eccentricity = elements[2],
    inclination_deg = elements[3]/deg, raan_deg = elements[4]/deg, arg_periapsis_deg = elements[5]/deg,
    mean_anomaly_deg = elements[6]/deg);

  output Real separation(unit = "m") = sqrt((turning.inertial_x - fixed.position_x)^2
    + (turning.inertial_y - fixed.position_y)^2 + (turning.inertial_z - fixed.position_z)^2) "Distance between the two solutions";
  output Real round_trip(unit = "m") = sqrt((again[1] - first[1])^2 + (again[2] - first[2])^2 + (again[3] - first[3])^2) "State to elements and back, distance";
  output Real height_km(unit = "km") = turning.height/1000;
protected
  parameter Real deg = 3.141592653589793/180;
  parameter Real lat = start_latitude*deg;
  parameter Real lon = start_longitude*deg;
  parameter Real r0 = 6378137.0*(1 - 1/298.257223563)/sqrt(((1 - 1/298.257223563)*cos(lat))^2 + sin(lat)^2) + start_height;
  parameter Real up[3] = {cos(lat)*cos(lon), cos(lat)*sin(lon), sin(lat)};
  parameter Real east[3] = {-sin(lon), cos(lon), 0};
  parameter Real north[3] = {-sin(lat)*cos(lon), -sin(lat)*sin(lon), cos(lat)};
  parameter Real ground[3] = start_east*east + start_north*north + start_up*up "Velocity over the ground";
  // At time 0 the two sets of axes coincide; the ground itself moves east.
  parameter Real first[6] = {r0*up[1], r0*up[2], r0*up[3],
    ground[1] - spin*r0*up[2], ground[2] + spin*r0*up[1], ground[3]};
  parameter Real elements[6] = LunCo.Orbits.elementsFromState(mu, first);
  parameter Real again[6] = LunCo.Orbits.stateFromElements(mu, elements[1], elements[2], elements[3], elements[4], elements[5], elements[6]);
equation
  assert(round_trip < 1e-3, "elementsFromState and stateFromElements disagree");
  assert(separation < 5.0, "the turning and the fixed axes give different orbits");
  annotation(experiment(StartTime = 0, StopTime = 6000, Interval = 10, Tolerance = 1e-10));
end OrbitInBothFrames;
