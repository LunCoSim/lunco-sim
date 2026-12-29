within LunCo;
package Mechanisms "Motor-driven travels: hoists, doors, masts and ramps"
  annotation(
    Documentation(info="<html>
<p>A mechanism is bodies and joints that Avian solves, and a motor that is told where to go.
This package owns the motor: its speed profile, the effort it needs and the switch that stops it
when the effort is too much. The bodies and the drive of the joint are in
<code>assets/components/mechanisms</code>.</p>
</html>")
  );
end Mechanisms;
