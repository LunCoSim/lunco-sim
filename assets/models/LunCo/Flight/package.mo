within LunCo;
package Flight "Flight of a vehicle near a turning planet"
  annotation(Documentation(info = "<html>
<p>Motion in axes that turn with the planet: +Z along the pole, +X through the prime
meridian on the equator. The ground and the air stand still in these axes, so a launch,
an entry and a landing are flown in them; <code>LunCo.Orbits</code> flies in axes that
do not turn. <code>PlanetFixedFlight</code> gives both states, so one part of a flight
can hand over to the other.</p>
<p>The planet is given by parameters: gravitational parameter, <code>j2</code>, radius,
flattening and turning rate. The defaults are the Earth's;
<code>Examples.LowLunarOrbit</code> has the Moon's and is checked against the closed
form of a circular orbit.</p>
<p>Limits. The vehicle is a point: it has no attitude, and thrust, drag and lift come in
as one acceleration. Gravity is that of a sphere and <code>j2</code>; higher harmonics,
the Sun and other bodies are left out. The Moon's field is uneven far beyond its
<code>j2</code>, so a low lunar orbit flown here holds for a few turns and does not show
how such an orbit drifts over weeks. The planet turns at a steady rate about a fixed
pole. Heights are counted from a smooth ellipsoid along the radius, not from the
terrain. On Earth, <code>LunCo.Atmosphere.standardAtmosphere1976</code> ends at 120 km;
over the Moon there is no air.</p>
</html>"));
end Flight;
