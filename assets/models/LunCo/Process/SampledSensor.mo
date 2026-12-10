within LunCo.Process;
model SampledSensor "A reading taken at its own period and resolution, separate from the true value"
  parameter Real step_time(unit="s", min=1e-3) = 60 "Step of the plant";
  parameter Real period(unit="s", min=1e-3) = 60 "Time between readings, a multiple of step_time";
  parameter Real resolution = 0 "Smallest step of the reading, 0 for exact";
  parameter Real bias = 0 "Constant offset added to every reading";
  input Real value "What the process really does";
  input Real healthy = 1 "1 while the sensor works; 0 freezes the last reading";
  discrete Real reading(start=0, fixed=true) "Last reading";
  discrete Real age(unit="s", start=0, fixed=true) "Time since the last reading";
algorithm
  when sample(step_time, step_time) then
    age := if healthy > 0.5 and pre(age) + step_time >= period - 1e-6 then 0 else pre(age) + step_time;
    reading := if age > 0 then pre(reading)
      elseif resolution > 0 then resolution*LunCo.Process.whole((value + bias)/resolution + 0.5)
      else value + bias;
  end when;
  annotation(Documentation(info="<html><p>A reading never feeds back into the solved
state. Compare <code>reading</code> with <code>value</code> to see what an operator or a
controller would have known.</p></html>"));
end SampledSensor;
