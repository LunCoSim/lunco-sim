model LanderTank "Propellant left, read by the test through the lander's Twin"
  output Real propellant(start = 300, fixed = true, unit = "kg");
equation
  der(propellant) = -0.5;
end LanderTank;
