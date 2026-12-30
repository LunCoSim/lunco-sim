within LunCo.Propulsion;

// A stage's engines as one force. Frame: body axes, +Y to the nose, origin at the
// centre of mass; the engines' gimbals lie in one plane behind it. A group of
// engines comes and goes as one first-order lag, so the count that burns passes
// through fractions while a group starts. Thrust and specific impulse are those of
// one outside pressure: choose them for where the burn happens. The numbers are
// those of a small assumed lander; a vehicle authors its own.
model GimballedCluster "Engines that burn in groups with one throttle and one gimbal angle: thrust, torque, propellant, mass and inertia"
  extends LunCo.Icons.Propulsion;
  parameter Real engine_thrust_n = 400 "Full thrust of one engine (N)";
  parameter Real specific_impulse_s = 300 "Specific impulse (s)";
  parameter Real min_throttle = 0.2 "Lowest stable throttle, fraction of full thrust";
  parameter Real max_gimbal_rad = 0.2618 "Gimbal limit; the default is 15 deg (rad)";
  parameter Real start_tau_s = 0.25 "Time constant of a group's start and shutdown (s)";
  parameter Real throttle_tau_s = 0.15 "Time constant of the throttle (s)";
  parameter Real gimbal_tau_s = 0.10 "Time constant of the gimbal actuators (s)";
  parameter Real engine_arm_m = 0.8 "Distance from the gimbal plane up to the centre of mass (m)";
  parameter Real roll_arm_m = 0.4 "Radius at which the lit engines act for roll (m)";
  parameter Real roll_tilt_rad = 0.0523 "Tilt of every lit engine round the long axis at full roll demand; the default is 3 deg (rad)";
  parameter Real dry_mass_kg = 440 "Mass without this propellant (kg)";
  parameter Real initial_propellant_kg = 60 "Propellant at the start (kg)";
  parameter Real fade_propellant_kg = 0.5 "The thrust fades to zero over this last propellant (kg)";
  parameter Real gyration_long_m = 0.8 "Radius of gyration about a transverse axis (m)";
  parameter Real gyration_roll_m = 0.6 "Radius of gyration about the long axis (m)";
  constant Real g0 = 9.80665 "Standard gravity (m/s2)";
  input Real engines_cmd = 0 "Engines commanded to burn";
  input Real throttle_cmd = 0 "Throttle command, fraction of full thrust";
  input Real gimbal_x_cmd = 0 "Commanded thrust tilt toward body +X (rad)";
  input Real gimbal_z_cmd = 0 "Commanded thrust tilt toward body +Z (rad)";
  input Real roll_cmd = 0 "Roll torque demand, -1..1 of what the lit engines give";
  input Real failed_engines = 0 "Commanded engines that do not light";
  output Real force_x_n "Thrust along body X (N)";
  output Real force_y_n "Thrust along body Y (N)";
  output Real force_z_n "Thrust along body Z (N)";
  output Real torque_x_nm "Torque about body X (N.m)";
  output Real torque_y_nm "Torque about body Y (N.m)";
  output Real torque_z_nm "Torque about body Z (N.m)";
  output Real thrust_n "Total thrust (N)";
  output Real thrust_per_engine_n "Thrust of one burning engine (N)";
  output Real engines_lit "Engines burning";
  output Real flow_kgs "Propellant flow (kg/s)";
  output Real mass_kg "Vehicle mass (kg)";
  output Real inertia_long_kgm2 "Inertia about a transverse axis (kg.m2)";
  output Real inertia_roll_kgm2 "Inertia about the long axis (kg.m2)";
  output Real propellant_kg "Propellant left (kg)";
  output Real burnt_kg "Propellant burnt (kg)";
  output Real gimbal_deg "Gimbal angle (deg)";
  output Real gimbal_x_rad "Thrust tilt toward body +X (rad)";
  output Real gimbal_z_rad "Thrust tilt toward body +Z (rad)";
  output Real throttle_out "Delivered throttle, fraction of full thrust; 0 with the engines off";
  Real lit(start = 0, fixed = true) "Engines burning, with start-up and shutdown";
  Real throttle(start = min_throttle, fixed = true);
  Real gx(start = 0, fixed = true);
  Real gz(start = 0, fixed = true);
  Real used(start = 0, fixed = true);
protected
  Real available "Fades to zero with the last propellant";
  Real target;
  Real tilt "Size of the commanded tilt (rad)";
  Real fit "Scales the commanded tilt into the gimbal circle";
  Real roll_limit "Roll torque with every lit engine at roll_tilt_rad (N.m)";
equation
  assert(engine_thrust_n > 0 and specific_impulse_s > 0 and min_throttle >= 0 and min_throttle <= 1 and max_gimbal_rad >= 0,
    "GimballedCluster needs a positive thrust and specific impulse, a lowest throttle from 0 to 1 and a nonnegative gimbal limit");
  assert(start_tau_s > 0 and throttle_tau_s > 0 and gimbal_tau_s > 0 and dry_mass_kg > 0 and initial_propellant_kg >= 0 and fade_propellant_kg > 0,
    "GimballedCluster needs positive time constants, dry mass and fade_propellant_kg, and nonnegative propellant");
  propellant_kg = initial_propellant_kg - used;
  available = min(1, max(0, propellant_kg/fade_propellant_kg));
  target = max(0, engines_cmd - (if engines_cmd > 0.5 then failed_engines else 0));
  der(lit) = (target - lit)/start_tau_s;
  der(throttle) = (min(1, max(min_throttle, throttle_cmd)) - throttle)/throttle_tau_s;
  tilt = sqrt(gimbal_x_cmd^2 + gimbal_z_cmd^2 + 1e-12);
  fit = min(1, max_gimbal_rad/tilt);
  der(gx) = (gimbal_x_cmd*fit - gx)/gimbal_tau_s;
  der(gz) = (gimbal_z_cmd*fit - gz)/gimbal_tau_s;
  // Not below zero: rounding leaves the last of a shutdown a hair under it.
  engines_lit = max(0, lit)*available;
  thrust_per_engine_n = engine_thrust_n*throttle*available;
  thrust_n = engine_thrust_n*throttle*engines_lit;
  flow_kgs = thrust_n/(specific_impulse_s*g0);
  der(used) = flow_kgs;
  force_x_n = thrust_n*sin(gx);
  force_z_n = thrust_n*sin(gz);
  force_y_n = thrust_n*sqrt(max(0, 1 - sin(gx)^2 - sin(gz)^2));
  // The engines push at (0, -arm, 0): r x F = (-arm*Fz, 0, arm*Fx).
  torque_x_nm = -engine_arm_m*force_z_n;
  torque_z_nm = engine_arm_m*force_x_n;
  roll_limit = roll_tilt_rad*thrust_n*roll_arm_m;
  torque_y_nm = min(1, max(-1, roll_cmd))*roll_limit;
  burnt_kg = used;
  mass_kg = dry_mass_kg + propellant_kg;
  inertia_long_kgm2 = mass_kg*gyration_long_m^2;
  inertia_roll_kgm2 = mass_kg*gyration_roll_m^2;
  gimbal_deg = sqrt(gx^2 + gz^2 + 1e-12)*57.29578;
  gimbal_x_rad = gx;
  gimbal_z_rad = gz;
  throttle_out = if engines_lit > 0.5 then throttle else 0;
end GimballedCluster;
