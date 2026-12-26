within LunCo;
package Atmosphere "The air a vehicle flies through"
  annotation(Documentation(info = "<html>
<p>Air temperature, pressure, density and speed of sound by height, and the growth of
wind with height. Functions only: a flight model calls them with its own height.</p>
<ul>
<li><code>standardAtmosphere1976</code>, <code>speedOfSound1976</code>: Earth, the U.S.
Standard Atmosphere 1976, from -5 km to 120 km of geometric height. Below 86 km it is
the standard's own layers, which up to 80 km are those of ISO 2533. From 86 km to
120 km pressure and density are rows of the standard's table with a straight line of
their logarithms between them, within 2.5 % of the standard.</li>
<li><code>marsAtmosphere</code>, <code>marsSpeedOfSound</code>: Mars, the curve fit of
NASA Glenn Research Center to Mars Global Surveyor measurements, from its surface to
60 km. One mean profile, without season, dust or place.</li>
<li><code>windPowerLaw</code>: wind at a height as a multiple of the wind at a reference
height, the power law of ASCE/SEI 7-16, for the lowest few hundred metres over even
ground.</li>
</ul>
<p>A height outside a function's range stops the run with that function's message; no
function continues its air beyond what its source covers. A flight that leaves the
range must leave the air out itself. Above 100 km over Earth
<code>LunCo.Orbits.airDensity</code> gives the density a satellite meets.</p>
</html>"));
end Atmosphere;
