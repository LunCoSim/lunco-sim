within LunCo;
package Aerodynamics "The force of the air on a body that moves through it"
  annotation(Documentation(info = "<html>
<p>Air forces for launch, entry and landing. The models take the air at the body
(density and speed of sound, from <code>LunCo.Atmosphere</code> or any other source) and
the body's own motion and attitude, and give a force and a torque in world axes, as the
rigid body's <code>force_x/y/z</code> and <code>torque_x/y/z</code> ports take them.</p>
<ul>
<li><code>SlenderBodyDrag</code>: a long body of revolution at any angle to the flow.
Along the body the drag follows a table over Mach number; across it, the drag of a
cylinder in the cross-flow. Wind is an input and grows with height by
<code>LunCo.Atmosphere.windPowerLaw</code>.</li>
<li><code>tableValue</code>: a table read with straight lines between its rows.</li>
</ul>
<p>Not modelled: lift of wings and fins, control surfaces, the damping of a turning
body, heating, and the thin air where molecules no longer act as a fluid.</p>
</html>"));
end Aerodynamics;
