within LunCo.Orbits;
function elementsFromState "Elements of the closed two-body orbit through one state"
  input Real mu(unit = "m3/s2") "Gravitational parameter of the central body";
  input Real state[6] "Position x, y, z in m, then velocity x, y, z in m/s";
  output Real elements[6] "Semi-major axis in m, eccentricity, then inclination, right ascension of the ascending node, argument of periapsis and mean anomaly in rad";
protected
  Real radius;
  Real speed2;
  Real h[3] "Angular momentum per kg";
  Real h_length;
  Real a;
  Real ev[3] "Eccentricity vector, toward periapsis";
  Real e;
  Real normal[3];
  Real node[3] "Unit vector to the ascending node";
  Real node_length;
  Real across[3] "In the orbit's plane, 90 deg ahead of the node";
  Real arg_periapsis;
  Real true_anomaly;
  Real anomaly "Eccentric anomaly";
algorithm
  radius := sqrt(state[1]^2 + state[2]^2 + state[3]^2);
  speed2 := state[4]^2 + state[5]^2 + state[6]^2;
  h := {state[2]*state[6] - state[3]*state[5],
    state[3]*state[4] - state[1]*state[6],
    state[1]*state[5] - state[2]*state[4]};
  h_length := sqrt(h[1]^2 + h[2]^2 + h[3]^2);
  assert(h_length > 1e-9*radius*sqrt(speed2), "elementsFromState: the motion is along the radius, so it has no orbit plane");
  a := 1/(2/radius - speed2/mu);
  ev := {(state[5]*h[3] - state[6]*h[2])/mu - state[1]/radius,
    (state[6]*h[1] - state[4]*h[3])/mu - state[2]/radius,
    (state[4]*h[2] - state[5]*h[1])/mu - state[3]/radius};
  e := sqrt(ev[1]^2 + ev[2]^2 + ev[3]^2);
  assert(a > 0 and e < 0.999999, "elementsFromState: the state is not on a closed orbit");
  normal := h/h_length;
  // An equatorial orbit has no node and a circular one no periapsis. Their
  // angles are then counted from +X and from the node.
  node_length := sqrt(normal[1]^2 + normal[2]^2);
  node := if node_length > 1e-12 then {-normal[2]/node_length, normal[1]/node_length, 0} else {1, 0, 0};
  across := {normal[2]*node[3] - normal[3]*node[2],
    normal[3]*node[1] - normal[1]*node[3],
    normal[1]*node[2] - normal[2]*node[1]};
  arg_periapsis := if e > 0 then atan2(ev[1]*across[1] + ev[2]*across[2] + ev[3]*across[3],
    ev[1]*node[1] + ev[2]*node[2] + ev[3]*node[3]) else 0;
  // The angle from the node fixes the position. Taking the anomaly as its
  // difference from the periapsis cancels the periapsis' own uncertainty,
  // which is large on a nearly circular orbit.
  true_anomaly := atan2(state[1]*across[1] + state[2]*across[2] + state[3]*across[3],
    state[1]*node[1] + state[2]*node[2] + state[3]*node[3]) - arg_periapsis;
  anomaly := 2*atan2(sqrt(1 - e)*sin(0.5*true_anomaly), sqrt(1 + e)*cos(0.5*true_anomaly));
  elements := {a, e, acos(max(-1, min(1, normal[3]))), atan2(node[2], node[1]),
    arg_periapsis, anomaly - e*sin(anomaly)};
end elementsFromState;
