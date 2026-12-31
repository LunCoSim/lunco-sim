within LunCo.Acoustics;
model HullVibration "Hull that engines and air shake, and the motion of a camera fixed to it"
  // The hull is a thin steel tube, free at both ends. It bends in its first two shapes, in two directions, and
  // stretches in its first. Shapes and frequencies are those of a uniform beam (Blevins 1979) with the mass the
  // vehicle has now, so they rise as the tanks empty. Engines push at the tail, unsteadily; the air pushes along
  // the side, unsteadily. Starting, stopping and throttling engines stretch the hull by themselves.
  //
  // Not modelled: sloshing, tanks as separate parts, the feed lines (pogo), the hull's own sheets as plates. Motion
  // faster than the steps of the scene is given as a strength, vibration_g, not as a movement.
  parameter Real length_m = 71 "Hull (m)";
  parameter Real hull_radius_m = 4.5;
  parameter Real wall_m = 0.004 "Steel wall (m)";
  parameter Real stiffness_pa = 1.9e11 "Young's modulus of stainless steel (Pa)";
  parameter Real steel_kgm3 = 7900;
  parameter Real camera_m = 33 "Camera above the hull's lower end (m)";
  parameter Real damping = 0.015 "Of critical, all shapes; 0.5 to 2 % is usual for launch vehicles";
  parameter Real rough = 0.03 "Unsteady part of one engine's thrust, root mean square; assumed; Examples.PublishedLimits compares the shaking with a launcher's guide";
  parameter Real own_rough = 1 "1: the hull is shaken along its length by `rough`; 0: thrust_n varies by itself, as that of LunCo.Propulsion.UnsteadyCluster does";
  parameter Real sideways = 0.1 "Of that, the share across the hull; assumed";
  parameter Real gust_share = 0.03 "Unsteady part of the air load, slow enough to bend the hull; assumed";
  parameter Real bracket_hz = 11 "Camera on its bracket (Hz); assumed";
  parameter Real bracket_damping = 0.08 "Assumed";
  parameter Real bracket_arm_m = 0.4 "Length of the bracket (m); assumed";
  parameter Real wall_noise = 0.006 "Pressure under the air's boundary layer against the air load (Bull 1996)";
  parameter Real nozzle_m = 0.65 "Exit radius of one engine (m)";
  parameter Real efficiency = 0.0033 "As in RocketNoise";
  parameter Real forward = 0.3 "Share of the average that goes ahead of the jet; set so that a Falcon 9 at liftoff gets 7 dB more outside than its guide states inside the fairing";
  parameter Real seed = 20261221 "Start of the random row";
  parameter Real step_s(unit = "s") = 1/60 "Step of the random push: one step of the scene";
  input Real engines = 0 "Engines that burn";
  input Real thrust_n = 0 "Their thrust together (N)";
  input Real exhaust_mps = 3236 "(m/s)";
  input Real mass_kg = 1e6 "Vehicle now (kg)";
  input Real dynamic_pressure_pa = 0 "Air load (Pa)";
  input Real air_pressure_pa = 101325 "Round the vehicle (Pa)";
  input Real angle_deg = 0 "Between the hull and the stream of air (deg)";
  output Real shake_x_m "Camera across the hull (m)";
  output Real shake_y_m "Along the hull (m)";
  output Real shake_z_m "Across the hull (m)";
  output Real turn_x_deg "Camera about the hull's cross axis x (deg)";
  output Real turn_z_deg "About the cross axis z (deg)";
  output Real bend_hz "First bending frequency (Hz)";
  output Real stretch_hz "First stretching frequency (Hz)";
  output Real vibration_g "Shaking of the hull's sheet at the camera, all frequencies, root mean square (g)";
  output Real hull_g "Slow shaking of the hull at the camera, along and across, now (g)";
  output Real wall_db "Sound pressure on the hull at the camera (dB re 20 uPa)";
  output Real jet_pa "Part of it from the jets (Pa)";
  output Real stream_pa "Part of it from the passing air (Pa)";
protected
  constant Real pi = 3.141592653589793;
  // First two bending shapes of a free beam: roots and the ratio in their formula.
  constant Real root[2] = {4.73004, 7.85320};
  constant Real mix[2] = {0.982502, 1.000777};
  parameter Real s = camera_m/length_m;
  parameter Real shape[2] = {cosh(root[k]*s) + cos(root[k]*s) - mix[k]*(sinh(root[k]*s) + sin(root[k]*s)) for k in 1:2};
  parameter Real slope[2] = {root[k]/length_m*(sinh(root[k]*s) - sin(root[k]*s) - mix[k]*(cosh(root[k]*s) + cos(root[k]*s))) for k in 1:2};
  parameter Real stretch_shape = cos(pi*s);
  parameter Real b = 2*pi*bracket_hz;
  discrete Real row(start = seed, fixed = true);
  discrete Real r[4](each start = 0, each fixed = true) "Random pushes, root mean square 1";
  Real q[4](each start = 0, each fixed = true) "Bending: first and second shape in x, then in z (m)";
  Real v[4](each start = 0, each fixed = true);
  Real u(start = 0, fixed = true) "Stretch (m)";
  Real w(start = 0, fixed = true);
  Real c[3](each start = 0, each fixed = true) "Camera against the hull (m)";
  Real d[3](each start = 0, each fixed = true);
  Real steady(start = 0, fixed = true) "Thrust the hull has settled to (N)";
  Real line, omega[2], stretch, m, engine_n, air_n, a[3], push[2], side;
algorithm
  when sample(0, step_s) then
    row := pre(row);
    for k in 1:4 loop
      row := LunCo.Acoustics.nextRandom(row);
      // An even spread from -sqrt(3) to sqrt(3).
      r[k] := 3.4641016*(row/2147483647 - 0.5);
    end for;
  end when;
equation
  m = max(1000, mass_kg);
  line = m/length_m;
  for k in 1:2 loop
    omega[k] = root[k]^2/length_m^2*sqrt(stiffness_pa*pi*hull_radius_m^3*wall_m/line);
  end for;
  stretch = pi/length_m*sqrt(stiffness_pa*2*pi*hull_radius_m*wall_m/line);
  bend_hz = omega[1]/(2*pi);
  stretch_hz = stretch/(2*pi);
  // Engines burn unsteadily each on its own, so together they grow with the root of their number.
  engine_n = rough*max(0, thrust_n)/sqrt(max(1, engines));
  // The hull's side in the stream, larger the more it lies across.
  side = abs(sin(angle_deg*pi/180));
  air_n = gust_share*dynamic_pressure_pa*2*hull_radius_m*length_m*(0.1 + 0.9*side);
  push[1] = sideways*engine_n*r[1]*2 + air_n*r[2]*0.5;
  push[2] = sideways*engine_n*r[3]*2 + air_n*r[4]*0.5;
  // Mass that moves in a shape: that of a uniform free beam is its whole mass in both, half of it in stretching. The
  // shapes are 2 at the tail.
  for k in 1:2 loop
    der(q[k]) = v[k];
    der(v[k]) = push[1]*(if k == 1 then 1 else -1)/m - 2*damping*omega[k]*v[k] - omega[k]^2*q[k];
    der(q[k + 2]) = v[k + 2];
    der(v[k + 2]) = push[2]*(if k == 1 then 1 else -1)/m - 2*damping*omega[k]*v[k + 2] - omega[k]^2*q[k + 2];
  end for;
  // A steady thrust squeezes the hull without shaking it: only its change does.
  der(steady) = (thrust_n - steady)/0.5;
  der(u) = w;
  der(w) = (thrust_n - steady + own_rough*engine_n*r[2])/(0.5*m) - 2*damping*stretch*w - stretch^2*u;
  a[1] = shape[1]*der(v[1]) + shape[2]*der(v[2]);
  a[2] = stretch_shape*der(w);
  a[3] = shape[1]*der(v[3]) + shape[2]*der(v[4]);
  // The bracket is a spring: it lags behind the hull and swings past it. The sheet under it shakes too.
  for k in 1:3 loop
    der(c[k]) = d[k];
    der(d[k]) = -a[k] - 0.15*9.80665*vibration_g*r[k] - 2*bracket_damping*b*d[k] - b^2*c[k];
  end for;
  hull_g = sqrt(a[1]^2 + a[2]^2 + a[3]^2)/9.80665;
  shake_x_m = shape[1]*q[1] + shape[2]*q[2] + c[1];
  shake_y_m = stretch_shape*u + c[2];
  shake_z_m = shape[1]*q[3] + shape[2]*q[4] + c[3];
  turn_x_deg = (slope[1]*q[3] + slope[2]*q[4] + (c[3] + 0.5*c[2])/bracket_arm_m)*180/pi;
  turn_z_deg = -(slope[1]*q[1] + slope[2]*q[2] + (c[1] + 0.5*c[2])/bracket_arm_m)*180/pi;
  // Sound of the jets at the hull, from 1.5 jet diameters behind the nozzles. Ahead of the jet it is quieter than on the average.
  // Density times speed of sound is 1.4 times the pressure over that speed, about 320 m/s on the way up.
  jet_pa = sqrt(efficiency*0.5*max(0, thrust_n)*exhaust_mps*air_pressure_pa/101325*forward/(4*pi*(camera_m + 3*nozzle_m*sqrt(max(1, engines)))^2)*1.4*air_pressure_pa/320);
  stream_pa = wall_noise*dynamic_pressure_pa;
  wall_db = 10*log10(max(1e-3, (jet_pa^2 + stream_pa^2)/4e-10));
  // Sheet pushed by the sound on it (its mass alone resists), and the engines' roughness that runs up the steel; the
  // tenth is assumed: joints and tanks take the rest.
  vibration_g = sqrt((jet_pa^2 + stream_pa^2)/(steel_kgm3*wall_m)^2 + (0.1*engine_n/(0.05*m))^2)/9.80665;
end HullVibration;
