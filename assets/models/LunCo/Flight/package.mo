within LunCo;
package Flight "Flight of a vehicle near a turning planet"
  annotation(Documentation(info = "<html>
<p>Motion in axes that turn with the planet: +Z along the pole, +X through the prime
meridian on the equator. The ground and the air stand still in these axes, so a launch,
an entry and a landing are flown in them; <code>LunCo.Orbits</code> flies in axes that
do not turn. <code>PlanetFixedFlight</code> gives both states, so one part of a flight
can hand over to the other.</p>
</html>"));
end Flight;
