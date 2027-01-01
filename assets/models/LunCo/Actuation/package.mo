within LunCo;
package Actuation
  "Reusable actuator-domain models composed from USD"
  annotation(Documentation(info = "<html>
<p>Actuation models contain reusable equations for converting a requested wrench
into scalar actuator commands. USD owns the actuator instances, transforms,
limits, and connections; this package owns the equations.</p>
<p><code>WrenchSum</code> adds loads in a body's axes and in world axes into the wrench on a
rigid body. <code>AttitudeThrusters</code> says which thrusters give a torque, for the
picture of their gas; it puts no force on anything.</p>
</html>"));
end Actuation;
