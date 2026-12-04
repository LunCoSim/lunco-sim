within LunCo.Electrical;
// A two-domain DC motor at the Modelica/engine mechanical boundary. The electrical
// Pin and measured shaft-speed input determine winding current, back-EMF, torque,
// heat, and power. The generic Torque member places that solved torque on the
// authored rotational network; the engine-side wheel owns the rotational state and
// its authored total inertia, so no state is integrated twice across the boundary.
model DCMotor
  extends LunCo.Icons.Motor;
  // Fleet default: the reusable USD motor component authors the same 0.9 N.m,
  // 2400 rad/s nameplate. Individual vehicle variants override these parameters
  // in USD; this source default remains physically consistent when used alone.
  parameter Real stall_torque(unit="N.m") = 0.9 "Motor-shaft stall torque, N.m";
  parameter Real no_load_speed(unit="rad/s") = 2400.0 "Motor-shaft no-load speed, rad/s";
  parameter Real rated_power(unit="W") = 500.0 "Continuous electrical nameplate rating, W; not stall power";
  parameter Real v_rated(unit="V") = 28.0 "Bus voltage the drive is rated at, V";
  parameter Real winding_current_limit(unit="A") = 0.0
    "Bidirectional drive current limit; zero specifies a voltage drive without current regulation";

  input Real demand "Normalized motor demand, -1..1";
  parameter Real coast_at_zero(unit="1") = 0.0
    "Zero preserves voltage drive; one opens the H-bridge at exactly zero demand";
  input Real speed(unit="rad/s") "Measured shaft speed from the mechanical engine";

  input Real resistance_scale(unit="1") = 1.0
    "Winding resistance / nameplate resistance, supplied by an authored temperature/material law";

  Pin p annotation(Placement(transformation(origin={-100,0}, extent={{-10,-10},{10,10}})));

  output Real electrical_power(unit="W") "Electrical power drawn by the motor drive";
  output Real heat(unit="W") "Electrical loss delivered to the thermal network";
  output Real terminal_voltage_v(unit="V") "Voltage supplied to the motor drive";
  output Real terminal_current_a(unit="A") "Current drawn by the motor drive";
  output Real mechanical_power_w(unit="W") "Solved shaft mechanical power";
  output Real shaft_torque(unit="N.m") "Solved torque delivered to the shaft";
  output Real shaft_speed(unit="rad/s") "Solved motor-shaft speed";

  Real winding_voltage(unit="V");
  Real requested_winding_voltage(unit="V");
  Real requested_winding_current(unit="A");
  Real limited_winding_current(unit="A") "Regulator current before the bus-voltage bound";
  Real winding_current(unit="A");
  Real back_emf(unit="V");
  Real resistance(unit="Ohm");
  Real torque_constant(unit="N.m/A");
  Real back_emf_constant(unit="V.s/rad");
equation
  assert(stall_torque > 0.0 and no_load_speed > 0.0 and v_rated > 0.0
    and rated_power > 0.0, "DCMotor requires positive nameplate parameters");
  // The nameplate derives the winding constants once. No battery or source is
  // named here: any authored electrical network determines p.v and p.i.
  // In SI, the torque and back-EMF constants are equal by energy conservation.
  // Stall torque and no-load speed determine the ideal winding resistance;
  // a continuous thermal nameplate rating does not specify stall current.
  back_emf_constant = v_rated / no_load_speed;
  torque_constant = back_emf_constant;
  assert(resistance_scale > 0.0, "DCMotor requires a positive resistance scale");
  assert(winding_current_limit >= 0.0, "DCMotor current limit must be nonnegative");
  resistance = torque_constant * v_rated / stall_torque * resistance_scale;

  shaft_speed = speed;
  // Open-circuit idle is distinct from the legacy zero-voltage short.
  // The open winding carries its back-EMF but no current, torque or heat.
  requested_winding_voltage = if noEvent(coast_at_zero > 0.5 and abs(demand) <= 0.0)
    then back_emf else demand * p.v;
  back_emf = back_emf_constant * shaft_speed;
  requested_winding_current = (requested_winding_voltage - back_emf) / resistance;
  // The regulator clamps current to the authored limit, but a bridge cannot
  // apply more than the bus voltage. When back-EMF exceeds the bus (overspeed),
  // the limited current would need a duty cycle above one; the winding then
  // sees the bus voltage and the resulting current follows from Ohm's law.
  limited_winding_current = noEvent(max(-winding_current_limit,
    min(winding_current_limit, requested_winding_current)));
  winding_current = if winding_current_limit > 0.0 then
    (if noEvent(abs(p.v) > 0.0) then
      (noEvent(max(-abs(p.v), min(abs(p.v),
        back_emf + resistance * limited_winding_current))) - back_emf) / resistance
    else 0.0) else requested_winding_current;
  winding_voltage = if winding_current_limit > 0.0 then
    back_emf + resistance * winding_current else requested_winding_voltage;

  // An ideal duty-controlled drive transforms bus current into winding
  // current. With a current regulator, use the realized winding power so
  // limit engagement preserves the power balance in both drive directions.
  p.i = if winding_current_limit > 0.0 then
    (if noEvent(abs(p.v) > 0.0) then winding_voltage * winding_current / p.v else 0.0)
    else demand * winding_current;
  shaft_torque = torque_constant * winding_current;

  electrical_power = p.i * p.v;
  heat = resistance * winding_current * winding_current;
  terminal_voltage_v = p.v;
  terminal_current_a = p.i;
  mechanical_power_w = shaft_torque * shaft_speed;
end DCMotor;
