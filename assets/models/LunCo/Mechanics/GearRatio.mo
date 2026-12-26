within LunCo.Mechanics;
// Rigid, grounded transmission with imposed mesh efficiency in either power
// direction. Positive terminal power enters the gearbox; the sum leaves as heat.
// This reduced model has no backlash, slip, static friction, or stored energy.
// The torque rating is an operating-envelope measurement, not a slipping
// clutch: above it the model keeps its relations and publishes the overload.
model GearRatio
  extends LunCo.Icons.Mechanics;
  parameter Real ratio = 1200.0 "Signed fast/slow shaft speed ratio, nonzero";
  input Real eta(unit="1") = 0.85 "Mesh efficiency from an authored speed/temperature law, 0 < eta <= 1";
  parameter Real max_output_torque(unit="N.m") = 400.0 "Output-shaft torque rating";

  Flange flange_a "Fast side" annotation(Placement(transformation(origin={-100,0}, extent={{-10,-10},{10,10}})));
  Flange flange_b "Slow side" annotation(Placement(transformation(origin={100,0}, extent={{-10,-10},{10,10}})));
  output Real speed_a(unit="rad/s") "Fast-side shaft speed";
  output Real power_a_w(unit="W") "Mechanical power entering flange a";
  output Real power_b_w(unit="W") "Mechanical power entering flange b";
  output Real heat(unit="W") "Mesh loss available to a thermal HeatLoad";
  output Real overload_ratio(unit="1")
    "Zero within the torque rating; output torque divided by the rating above it";
equation
  assert(abs(ratio) > 0.0, "GearRatio requires a nonzero ratio");
  assert(eta > 0.0 and eta <= 1.0, "GearRatio requires 0 < eta <= 1");
  assert(max_output_torque > 0.0, "GearRatio requires a positive torque rating");
  flange_a.phi = ratio * flange_b.phi;
  speed_a = der(flange_a.phi);
  power_a_w = flange_a.tau * speed_a;
  // At rest the forward relation selects a stateless torque branch; no power
  // flows. A finite holding/stiction envelope requires a friction model.
  flange_b.tau = -ratio * flange_a.tau *
    (if noEvent(power_a_w >= 0.0) then eta else 1.0 / eta);
  power_b_w = flange_b.tau * der(flange_b.phi);
  heat = power_a_w + power_b_w;
  // The rating is a level comparison at every evaluated point. Its crossing is
  // not a physical event, so it is not monitored as a zero crossing; monitoring
  // it would re-solve the whole drive network at every root-scan sample.
  // A rating that is not positive is refused by the assert above; the division
  // is not evaluated for it, so that refusal is the reported failure.
  overload_ratio = noEvent(if max_output_torque > 0.0 and abs(flange_b.tau) > max_output_torque
    then abs(flange_b.tau) / max_output_torque else 0.0);
end GearRatio;
