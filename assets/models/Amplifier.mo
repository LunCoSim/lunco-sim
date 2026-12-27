// Linear signal amplifier: the middle link of the cosim chain
// `Oscillator` -> `Amplifier` -> rigid body. It turns the oscillator's
// dimensionless signal into a force the body accepts on `force_y`.
model Amplifier
  parameter Real gain = 50.0 "Output force per unit of signal, N";
  input Real signal = 0.0 "Signal to amplify, dimensionless";
  output Real scaled "Amplified signal, N";
equation
  scaled = gain * signal;
end Amplifier;
