within LunCo;
package GNC "Guidance, Navigation, and Control (GNC) algorithm library for landers, rockets, and autonomous entry-descent-landing (EDL)."
  annotation(
    Documentation(info="<html>
<p>Reusable GNC algorithm models: powered descent, gravity turn, and the
three-axis <code>PositionPID3D</code> assembly built from reusable
<code>PIDAxis</code> blocks.</p>
<p><code>GatedLandingGuidance</code> flies a whole powered landing on a rigid body: a
braking burn over the landing point to a gate, a slower descent from there, and engine
cutoff on the ground. It gives a thrust and a torque, whatever engines provide them.
<code>Examples.GatedLandings</code> lands a small lander with it.</p>
</html>")
  );
end GNC;
