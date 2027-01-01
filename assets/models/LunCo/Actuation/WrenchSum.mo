within LunCo.Actuation;
model WrenchSum "Adds loads in a body's own axes and loads in world axes into the one force and torque that act on a rigid body"
  // Engines push along the body, so their models give a force in the body's axes. Air, arms, ropes and the ground
  // (LunCo.Aerodynamics.SlenderBodyDrag, for example) give theirs in world axes, which are the axes of the rigid
  // body's `force_*` and `torque_*` ports. All torques are about the centre of mass.
  // Gravity does not belong here: the physics engine adds it.
  input Real quat_w = 1 "Attitude of the body: turns its own axes into the world's. Unit length";
  input Real quat_x = 0;
  input Real quat_y = 0;
  input Real quat_z = 0;
  input Real body_force_x(unit = "N") = 0 "Load in the body's own axes";
  input Real body_force_y(unit = "N") = 0;
  input Real body_force_z(unit = "N") = 0;
  input Real body_torque_x(unit = "N.m") = 0;
  input Real body_torque_y(unit = "N.m") = 0;
  input Real body_torque_z(unit = "N.m") = 0;
  input Real world_force_x(unit = "N") = 0 "Load in world axes, for example of the air";
  input Real world_force_y(unit = "N") = 0;
  input Real world_force_z(unit = "N") = 0;
  input Real world_torque_x(unit = "N.m") = 0;
  input Real world_torque_y(unit = "N.m") = 0;
  input Real world_torque_z(unit = "N.m") = 0;
  input Real contact_force_x(unit = "N") = 0 "A second load in world axes, for example of whatever holds the body";
  input Real contact_force_y(unit = "N") = 0;
  input Real contact_force_z(unit = "N") = 0;
  input Real contact_torque_x(unit = "N.m") = 0;
  input Real contact_torque_y(unit = "N.m") = 0;
  input Real contact_torque_z(unit = "N.m") = 0;
  input Real mass_kg(unit = "kg") = 1 "Only for `load_factor`";
  output Real force_x(unit = "N") "Sum, world axes";
  output Real force_y(unit = "N");
  output Real force_z(unit = "N");
  output Real torque_x(unit = "N.m");
  output Real torque_y(unit = "N.m");
  output Real torque_z(unit = "N.m");
  output Real load_factor "Size of the summed force in standard weights of the body (9.80665 m/s2): what an accelerometer on board shows";
protected
  Real r11, r12, r13, r21, r22, r23, r31, r32, r33;
equation
  r11 = 1 - 2*(quat_y^2 + quat_z^2);
  r12 = 2*(quat_x*quat_y - quat_w*quat_z);
  r13 = 2*(quat_x*quat_z + quat_w*quat_y);
  r21 = 2*(quat_x*quat_y + quat_w*quat_z);
  r22 = 1 - 2*(quat_x^2 + quat_z^2);
  r23 = 2*(quat_y*quat_z - quat_w*quat_x);
  r31 = 2*(quat_x*quat_z - quat_w*quat_y);
  r32 = 2*(quat_y*quat_z + quat_w*quat_x);
  r33 = 1 - 2*(quat_x^2 + quat_y^2);
  force_x = r11*body_force_x + r12*body_force_y + r13*body_force_z + world_force_x + contact_force_x;
  force_y = r21*body_force_x + r22*body_force_y + r23*body_force_z + world_force_y + contact_force_y;
  force_z = r31*body_force_x + r32*body_force_y + r33*body_force_z + world_force_z + contact_force_z;
  torque_x = r11*body_torque_x + r12*body_torque_y + r13*body_torque_z + world_torque_x + contact_torque_x;
  torque_y = r21*body_torque_x + r22*body_torque_y + r23*body_torque_z + world_torque_y + contact_torque_y;
  torque_z = r31*body_torque_x + r32*body_torque_y + r33*body_torque_z + world_torque_z + contact_torque_z;
  // The small number keeps the root smooth where nothing pushes.
  load_factor = sqrt(force_x^2 + force_y^2 + force_z^2 + 1e-6)/(max(1e-6, mass_kg)*9.80665);
end WrenchSum;
