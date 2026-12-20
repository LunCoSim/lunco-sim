within LunCo;
package Orbits "Orbital motion of a spacecraft around one central body"
  annotation(Documentation(info = "<html>
<p>Models that own a spacecraft's motion in orbit. Connect their state to a USD prim
with <code>LunCoOrbitStateAPI</code>, which supplies the celestial clock and places the
body. All vectors are body-centred in the body's inertial equatorial frame: +Z along
the pole, +X where the right ascension of the ascending node is counted from.</p>
</html>"));
end Orbits;
