model LanderTank "Propellant left, read by the test through the lander's Twin"
  LanderEngine engine "A class of the file beside this one";
  output Real propellant(start = 300, fixed = true, unit = "kg");
equation
  der(propellant) = -engine.use_rate;
end LanderTank;
