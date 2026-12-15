model InflowRecording "Inflow recorded at the inlet, replayed offline"
  parameter Real t[6](each unit = "s") = {0, 10, 20, 30, 40, 60} "Recording times";
  parameter Real q[6](each unit = "m3/s") = {0.02, 0.05, 0.08, 0.06, 0.04, 0.03} "Recorded inflow";
  output Real inflow(unit = "m3/s") "Inflow at the current time; the last value holds after the recording";
algorithm
  inflow := q[6];
  for i in 1:5 loop
    if time >= t[i] and time < t[i + 1] then
      inflow := q[i] + (q[i + 1] - q[i]) * (time - t[i]) / (t[i + 1] - t[i]);
    end if;
  end for;
end InflowRecording;
