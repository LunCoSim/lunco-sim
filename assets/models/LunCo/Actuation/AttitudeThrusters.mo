within LunCo.Actuation;
model AttitudeThrusters "Which of a hull's attitude thrusters give a torque that is asked for: eight blow outwards to tilt the hull, two pairs sideways to roll it"
  // For hulls with four thrusters round an upper ring, four round a lower one, and pairs for roll. The hull's long axis
  // is its +Y. Each output opens the valve of one thruster, for its gas in the picture.
  // The model puts no force on anything: the torque itself acts where it is worked out, for example in
  // LunCo.Propulsion.GimballedCluster or a landing guidance. Real thrusters fire in pulses, and so do these; their mean
  // grows with the torque but is not an exact share of it. To share out a torque for the physics use WrenchAllocator.
  // Not modelled: a thruster that fails, propellant, and the sideways push of thrusters that do not cancel.
  // The defaults are round numbers for a small lander, as an example.
  parameter Real tilt_nm(unit = "N.m") = 1000 "Largest torque of the thrusters across the long axis; what is asked beyond it is left to the engines";
  parameter Real roll_nm(unit = "N.m") = 250 "Torque of one pair about the long axis";
  parameter Real arm_m(unit = "m") = 2 "Between the upper and the lower ring";
  parameter Real pulse_hz(unit = "Hz") = 3 "Pulses a second; assumed, slow enough to be seen";
  parameter Real u1(unit = "deg") = 45 "Places of the upper thrusters round the hull, from its +X towards its +Z";
  parameter Real u2(unit = "deg") = 135;
  parameter Real u3(unit = "deg") = 225;
  parameter Real u4(unit = "deg") = 315;
  parameter Real l1(unit = "deg") = 45 "Places of the lower ones";
  parameter Real l2(unit = "deg") = 135;
  parameter Real l3(unit = "deg") = 225;
  parameter Real l4(unit = "deg") = 315;
  constant Real deg = 0.0174532925;
  input Real torque_x(unit = "N.m") = 0 "Torque on the hull, world axes";
  input Real torque_y(unit = "N.m") = 0;
  input Real torque_z(unit = "N.m") = 0;
  input Real quat_w = 1 "Attitude of the hull: turns its own axes into the world's";
  input Real quat_x = 0;
  input Real quat_y = 0;
  input Real quat_z = 0;
  output Real up1(start = 0, fixed = true) "Upper thrusters, share of full thrust";
  output Real up2(start = 0, fixed = true);
  output Real up3(start = 0, fixed = true);
  output Real up4(start = 0, fixed = true);
  output Real low1(start = 0, fixed = true) "Lower thrusters";
  output Real low2(start = 0, fixed = true);
  output Real low3(start = 0, fixed = true);
  output Real low4(start = 0, fixed = true);
  output Real roll_plus(start = 0, fixed = true) "Pair that turns the hull about its +Y";
  output Real roll_minus(start = 0, fixed = true) "and back";
  output Real thruster_n(unit = "N") "Full thrust of one tilting thruster";
protected
  Real bx, by, bz, share, fx, fz, gate;
  Real c_up1, c_up2, c_up3, c_up4, c_low1, c_low2, c_low3, c_low4, c_roll_plus, c_roll_minus "What each valve is told; the gas follows, and thins out over a few tenths of a second";
equation
  assert(tilt_nm > 0 and roll_nm > 0 and arm_m > 0 and pulse_hz > 0, "AttitudeThrusters requires torques, an arm and a pulse rate above 0");
  // The torque in the hull's own axes, against the largest one.
  share = min(1, tilt_nm/sqrt(torque_x^2 + torque_y^2 + torque_z^2 + 1))/tilt_nm;
  bx = share*(torque_x*(1 - 2*(quat_y^2 + quat_z^2)) + torque_y*2*(quat_x*quat_y + quat_w*quat_z) + torque_z*2*(quat_x*quat_z - quat_w*quat_y));
  by = share*(torque_x*2*(quat_x*quat_y - quat_w*quat_z) + torque_y*(1 - 2*(quat_x^2 + quat_z^2)) + torque_z*2*(quat_y*quat_z + quat_w*quat_x));
  bz = share*(torque_x*2*(quat_x*quat_z + quat_w*quat_y) + torque_y*2*(quat_y*quat_z - quat_w*quat_x) + torque_z*(1 - 2*(quat_x^2 + quat_y^2)));
  thruster_n = tilt_nm/arm_m;
  // Push wanted at the top, as a share of one thruster; the bottom pushes the other way. Gas leaves against the push.
  fx = -bz;
  fz = bx;
  // A valve opens while its share is above a gate that swings from 0.05 to 0.5: a larger share holds it open longer.
  gate = 0.05 + 0.45*(0.5 + 0.5*sin(2*3.14159265*pulse_hz*time));
  der(up1) = 25*max(0, c_up1 - up1) - 10*max(0, up1 - c_up1);
  c_up1 = max(0, min(1, 8*(-(fx*cos(u1*deg) + fz*sin(u1*deg)) - gate)));
  der(up2) = 25*max(0, c_up2 - up2) - 10*max(0, up2 - c_up2);
  c_up2 = max(0, min(1, 8*(-(fx*cos(u2*deg) + fz*sin(u2*deg)) - gate)));
  der(up3) = 25*max(0, c_up3 - up3) - 10*max(0, up3 - c_up3);
  c_up3 = max(0, min(1, 8*(-(fx*cos(u3*deg) + fz*sin(u3*deg)) - gate)));
  der(up4) = 25*max(0, c_up4 - up4) - 10*max(0, up4 - c_up4);
  c_up4 = max(0, min(1, 8*(-(fx*cos(u4*deg) + fz*sin(u4*deg)) - gate)));
  der(low1) = 25*max(0, c_low1 - low1) - 10*max(0, low1 - c_low1);
  c_low1 = max(0, min(1, 8*((fx*cos(l1*deg) + fz*sin(l1*deg)) - gate)));
  der(low2) = 25*max(0, c_low2 - low2) - 10*max(0, low2 - c_low2);
  c_low2 = max(0, min(1, 8*((fx*cos(l2*deg) + fz*sin(l2*deg)) - gate)));
  der(low3) = 25*max(0, c_low3 - low3) - 10*max(0, low3 - c_low3);
  c_low3 = max(0, min(1, 8*((fx*cos(l3*deg) + fz*sin(l3*deg)) - gate)));
  der(low4) = 25*max(0, c_low4 - low4) - 10*max(0, low4 - c_low4);
  c_low4 = max(0, min(1, 8*((fx*cos(l4*deg) + fz*sin(l4*deg)) - gate)));
  der(roll_plus) = 25*max(0, c_roll_plus - roll_plus) - 10*max(0, roll_plus - c_roll_plus);
  c_roll_plus = max(0, min(1, 8*(by*tilt_nm/roll_nm - gate)));
  der(roll_minus) = 25*max(0, c_roll_minus - roll_minus) - 10*max(0, roll_minus - c_roll_minus);
  c_roll_minus = max(0, min(1, 8*(-by*tilt_nm/roll_nm - gate)));
end AttitudeThrusters;
