within LunCo.Acoustics;
model TripodShake "Camera on legs that sound, gas and the ground shake"
  parameter Real mass_kg = 12 "Camera, lens and head (kg); assumed";
  parameter Real area_m2 = 0.06 "Side of the camera that sound and gas push (m2); assumed";
  parameter Real swing_hz = 6 "Camera on its legs (Hz); assumed: heavy legs on firm ground 5 to 10, light ones on loose soil 3 to 5";
  parameter Real damping = 0.04 "Of critical; assumed";
  parameter Real arm_m = 0.5 "Camera above the point it swings about (m); assumed";
  parameter Real seed = 7 "Start of the random row";
  parameter Real step_s(unit = "s") = 1/60 "Step of the random push";
  input Real sound_pa = 0 "Sound up to 16 Hz at the camera, root mean square: RocketNoise.low_pressure_pa (Pa)";
  input Real gas_pa = 0 "Unsteady push of gas: GroundShake.gas_pa (Pa)";
  input Real ground_mps2 = 0 "Acceleration of the ground, root mean square: GroundShake.ground_mps2 (m/s2)";
  output Real shake_x_m "Sideways (m)";
  output Real shake_y_m "Up (m)";
  output Real turn_x_deg "Nod (deg)";
  output Real turn_y_deg "Sideways (deg)";
protected
  constant Real pi = 3.141592653589793;
  parameter Real b = 2*pi*swing_hz;
  Real push "(m/s2)";
  discrete Real row(start = seed, fixed = true);
  discrete Real r[2](each start = 0, each fixed = true);
  Real c[2](each start = 0, each fixed = true), d[2](each start = 0, each fixed = true);
algorithm
  when sample(0, step_s) then
    row := pre(row);
    for k in 1:2 loop
      row := LunCo.Acoustics.nextRandom(row);
      r[k] := 3.4641016*(row/2147483647 - 0.5);
    end for;
  end when;
equation
  push = sqrt((sound_pa^2 + gas_pa^2)*(area_m2/mass_kg)^2 + ground_mps2^2);
  for k in 1:2 loop
    der(c[k]) = d[k];
    der(d[k]) = push*r[k] - 2*damping*b*d[k] - b^2*c[k];
  end for;
  shake_x_m = c[1];
  shake_y_m = 0.3*c[2];
  turn_x_deg = c[2]/arm_m*180/pi;
  turn_y_deg = c[1]/arm_m*180/pi;
end TripodShake;
